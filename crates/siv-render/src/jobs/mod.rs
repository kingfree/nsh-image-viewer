// SPDX-License-Identifier: GPL-3.0-only
//! GPU compute jobs for the canvas renderer: submission validation, bounded
//! per-frame input upload and dispatch, and the three ported pipelines
//! (RAW demosaic, PSD/PSB layer blend, ISO gain-map compose).
//!
//! Jobs run on the render thread at the start of `CanvasRenderer::render`,
//! after commands are drained and before the frame is drawn. All pipelines,
//! layouts and uniform buffers are created in `GpuRenderer::prepare`
//! ([`JobGpu::new`]); per-job input/output textures are created here and
//! dropped when the job completes (the frame encoder keeps them alive until
//! submission).

mod gain_map;
mod psd_blend;
mod raw_demosaic;

use std::collections::VecDeque;

use nsh_gpu::wgpu;

use crate::bridge::{
    GainMapComposeJob, GpuJob, GpuJobKind, ImageId, PsdLayerBlendJob, RawDemosaicJob,
};

use self::gain_map::GainMapComposeGpu;
use self::psd_blend::{PsdBlendGpu, PsdLayerInput};
use self::raw_demosaic::RawDemosaicGpu;

/// Default per-frame job work budget in bytes (input uploads plus output
/// texture reservation). Mirrors the 16 MiB upload tier: a large job's inputs
/// upload in row bands over several frames so the render thread stays
/// responsive, and one frame still always makes progress (at least one band or
/// one dispatch).
pub const DEFAULT_JOB_BUDGET: usize = 16 << 20;

/// A validated job waiting to run, in submission order. `seq` is a
/// monotonically increasing renderer-local id so GPU staging resources are
/// dropped when the queue changes (cancelled jobs).
pub(crate) struct PendingJob {
    pub seq: u64,
    pub job: GpuJob,
}

/// Output texture produced by a completed job, ready to be registered in the
/// renderer's image table (bind groups + HDR uniform are made there).
pub(crate) struct CompletedJob {
    pub id: ImageId,
    pub kind: GpuJobKind,
    pub width: u32,
    pub height: u32,
    pub texture: wgpu::Texture,
    /// `true`: linear scene-referred HDR plane (`Rgba32Float`); `false`:
    /// premultiplied sRGB SDR image (`Rgba8UnormSrgb`).
    pub hdr: bool,
}

/// A job that failed while executing (after passing validation).
pub(crate) struct FailedJob {
    pub id: ImageId,
    pub kind: GpuJobKind,
    pub reason: &'static str,
}

/// What one `render()` call did with the job queue.
#[derive(Default)]
pub(crate) struct JobStep {
    pub completed: Vec<CompletedJob>,
    pub failed: Vec<FailedJob>,
    /// Row-band uploads written this frame.
    pub chunks: u32,
    /// Upload bytes written plus output bytes reserved for dispatches.
    pub bytes: usize,
    /// Jobs still queued after this frame (excluding completed/failed ones).
    pub pending: usize,
}

/// Validate a job at submission time. Rejections are reported with
/// `job_failed { image, kind, reason }`; reasons match the upload events
/// (`"empty"`, `"size_mismatch"`, `"too_large"`).
pub(crate) fn validate_job(job: &GpuJob, max_texture_side: u32) -> Result<(), &'static str> {
    match job {
        GpuJob::RawDemosaic(j) => validate_raw_demosaic(j, max_texture_side),
        GpuJob::PsdLayerBlend(j) => validate_psd_layer_blend(j, max_texture_side),
        GpuJob::GainMapCompose(j) => validate_gain_map_compose(j, max_texture_side),
    }
}

fn validate_raw_demosaic(job: &RawDemosaicJob, max_texture_side: u32) -> Result<(), &'static str> {
    if job.width == 0 || job.height == 0 {
        return Err("empty");
    }
    let expected = (job.width as usize).checked_mul(job.height as usize);
    if expected != Some(job.raw_pixels.len()) {
        return Err("size_mismatch");
    }
    if job.width > max_texture_side || job.height > max_texture_side {
        return Err("too_large");
    }
    Ok(())
}

fn validate_psd_layer_blend(
    job: &PsdLayerBlendJob,
    max_texture_side: u32,
) -> Result<(), &'static str> {
    if job.width == 0 || job.height == 0 {
        return Err("empty");
    }
    if job.width > max_texture_side || job.height > max_texture_side {
        return Err("too_large");
    }
    let canvas_bytes = (job.width as usize)
        .checked_mul(job.height as usize)
        .and_then(|n| n.checked_mul(4));
    if let Some(initial) = &job.initial_canvas
        && canvas_bytes != Some(initial.len())
    {
        return Err("size_mismatch");
    }
    for layer in &job.layers {
        let layer_bytes = (layer.width as usize)
            .checked_mul(layer.height as usize)
            .and_then(|n| n.checked_mul(4));
        if layer_bytes != Some(layer.pixels.len()) {
            return Err("size_mismatch");
        }
        if layer.width > max_texture_side || layer.height > max_texture_side {
            return Err("too_large");
        }
    }
    Ok(())
}

fn validate_gain_map_compose(
    job: &GainMapComposeJob,
    max_texture_side: u32,
) -> Result<(), &'static str> {
    if job.width == 0 || job.height == 0 || job.gain_width == 0 || job.gain_height == 0 {
        return Err("empty");
    }
    let sdr_bytes = (job.width as usize)
        .checked_mul(job.height as usize)
        .and_then(|n| n.checked_mul(4));
    if sdr_bytes != Some(job.sdr_pixels.len()) {
        return Err("size_mismatch");
    }
    let gain_bytes = (job.gain_width as usize)
        .checked_mul(job.gain_height as usize)
        .and_then(|n| n.checked_mul(4));
    if gain_bytes != Some(job.gain_pixels.len()) {
        return Err("size_mismatch");
    }
    if job.width > max_texture_side
        || job.height > max_texture_side
        || job.gain_width > max_texture_side
        || job.gain_height > max_texture_side
    {
        return Err("too_large");
    }
    Ok(())
}

/// Bytes of `queue.write_texture` data the job needs to upload inputs.
#[cfg(test)]
fn input_bytes(job: &GpuJob) -> usize {
    match job {
        GpuJob::RawDemosaic(j) => j.raw_pixels.len().saturating_mul(2),
        GpuJob::PsdLayerBlend(j) => {
            let canvas = j.initial_canvas.as_ref().map_or(0, |p| p.len());
            let layers: usize = j
                .layers
                .iter()
                .filter(|l| l.width != 0 && l.height != 0)
                .map(|l| l.pixels.len())
                .sum();
            canvas + layers
        }
        GpuJob::GainMapCompose(j) => j.sdr_pixels.len() + j.gain_pixels.len(),
    }
}

/// Output texture bytes (reserved against the per-frame budget on dispatch).
pub(crate) fn output_bytes(job: &GpuJob) -> usize {
    let pixels = |w: u32, h: u32, bpp: usize| -> usize {
        (w as usize).saturating_mul(h as usize).saturating_mul(bpp)
    };
    match job {
        GpuJob::RawDemosaic(j) => pixels(j.width, j.height, 16),
        GpuJob::PsdLayerBlend(j) => pixels(j.width, j.height, 4),
        GpuJob::GainMapCompose(j) => pixels(j.width, j.height, 16),
    }
}

/// One input texture being filled row band by row band.
struct UploadTexture {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
    next_row: u32,
}

impl UploadTexture {
    fn new(
        device: &wgpu::Device,
        label: &'static str,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        extra_usage: wgpu::TextureUsages,
        bytes_per_pixel: u32,
        already_uploaded: bool,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | extra_usage,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self {
            _texture: texture,
            view,
            width,
            height,
            bytes_per_pixel,
            next_row: if already_uploaded { height } else { 0 },
        }
    }

    fn is_done(&self) -> bool {
        self.next_row >= self.height
    }
}

/// Per-job GPU staging: the input textures for the front job. Recreated when
/// the front job changes (new submission after a cancel, or device rebuild).
struct Staging {
    seq: u64,
    state: StagingState,
}

enum StagingState {
    Raw {
        raw: UploadTexture,
    },
    Psd {
        canvas: UploadTexture,
        clear_canvas: bool,
        /// One optional upload per job layer (empty 0-sized layers are `None`).
        layers: Vec<Option<UploadTexture>>,
    },
    Gain {
        sdr: UploadTexture,
        gain: UploadTexture,
    },
}

impl StagingState {
    fn all_uploaded(&self) -> bool {
        match self {
            StagingState::Raw { raw } => raw.is_done(),
            StagingState::Psd { canvas, layers, .. } => {
                canvas.is_done() && layers.iter().flatten().all(UploadTexture::is_done)
            }
            StagingState::Gain { sdr, gain } => sdr.is_done() && gain.is_done(),
        }
    }
}

impl Staging {
    fn new(device: &wgpu::Device, seq: u64, job: &GpuJob) -> Self {
        let state = match job {
            GpuJob::RawDemosaic(j) => StagingState::Raw {
                raw: UploadTexture::new(
                    device,
                    "siv-jobs-raw-pixels",
                    wgpu::TextureFormat::R16Uint,
                    j.width,
                    j.height,
                    wgpu::TextureUsages::empty(),
                    2,
                    false,
                ),
            },
            GpuJob::PsdLayerBlend(j) => {
                let clear_canvas = j.initial_canvas.is_none();
                let canvas = UploadTexture::new(
                    device,
                    "siv-jobs-psd-canvas",
                    wgpu::TextureFormat::Rgba8Unorm,
                    j.width,
                    j.height,
                    wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
                    4,
                    clear_canvas,
                );
                let layers = j
                    .layers
                    .iter()
                    .map(|layer| {
                        (layer.width != 0 && layer.height != 0).then(|| {
                            UploadTexture::new(
                                device,
                                "siv-jobs-psd-layer",
                                wgpu::TextureFormat::Rgba8Unorm,
                                layer.width,
                                layer.height,
                                wgpu::TextureUsages::empty(),
                                4,
                                false,
                            )
                        })
                    })
                    .collect();
                StagingState::Psd {
                    canvas,
                    clear_canvas,
                    layers,
                }
            }
            GpuJob::GainMapCompose(j) => StagingState::Gain {
                sdr: UploadTexture::new(
                    device,
                    "siv-jobs-gain-sdr",
                    wgpu::TextureFormat::Rgba8Unorm,
                    j.width,
                    j.height,
                    wgpu::TextureUsages::empty(),
                    4,
                    false,
                ),
                gain: UploadTexture::new(
                    device,
                    "siv-jobs-gain-map",
                    wgpu::TextureFormat::Rgba8Unorm,
                    j.gain_width,
                    j.gain_height,
                    wgpu::TextureUsages::empty(),
                    4,
                    false,
                ),
            },
        };
        Self { seq, state }
    }
}

/// Upload one row band of `tex` from a tightly packed source slice. Returns
/// `true` when the texture is fully uploaded.
fn upload_rows(
    queue: &wgpu::Queue,
    tex: &mut UploadTexture,
    data: &[u8],
    remaining: &mut usize,
    spent: &mut usize,
    chunks: &mut u32,
) -> bool {
    if tex.is_done() || *remaining == 0 {
        return tex.is_done();
    }
    let row_bytes = tex.width as usize * tex.bytes_per_pixel as usize;
    let rows_left = tex.height - tex.next_row;
    let rows_this = rows_left.min((*remaining / row_bytes).max(1) as u32);
    let start = tex.next_row as usize * row_bytes;
    let len = rows_this as usize * row_bytes;
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex._texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: 0,
                y: tex.next_row,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        &data[start..start + len],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(row_bytes as u32),
            rows_per_image: Some(rows_this),
        },
        wgpu::Extent3d {
            width: tex.width,
            height: rows_this,
            depth_or_array_layers: 1,
        },
    );
    tex.next_row += rows_this;
    *remaining = remaining.saturating_sub(len);
    *spent += len;
    *chunks += 1;
    tex.is_done()
}

/// Upload fitting input bands for `job` into `staging` until `remaining` is
/// exhausted. Returns the number of bytes uploaded this call.
fn upload_inputs(
    queue: &wgpu::Queue,
    job: &GpuJob,
    state: &mut StagingState,
    remaining: &mut usize,
    chunks: &mut u32,
) -> usize {
    let mut uploaded = 0usize;
    match (state, job) {
        (StagingState::Raw { raw }, GpuJob::RawDemosaic(j)) => {
            if !raw.is_done() && *remaining > 0 {
                let data: &[u8] = bytemuck::cast_slice(&j.raw_pixels[..]);
                upload_rows(queue, raw, data, remaining, &mut uploaded, chunks);
            }
        }
        (StagingState::Psd { canvas, layers, .. }, GpuJob::PsdLayerBlend(j)) => {
            if !canvas.is_done()
                && *remaining > 0
                && let Some(initial) = &j.initial_canvas
            {
                upload_rows(queue, canvas, initial, remaining, &mut uploaded, chunks);
            }
            for (slot, layer) in layers.iter_mut().zip(j.layers.iter()) {
                if *remaining == 0 {
                    break;
                }
                if let Some(tex) = slot
                    && !tex.is_done()
                {
                    upload_rows(queue, tex, &layer.pixels, remaining, &mut uploaded, chunks);
                }
            }
        }
        (StagingState::Gain { sdr, gain }, GpuJob::GainMapCompose(j)) => {
            if !sdr.is_done() && *remaining > 0 {
                upload_rows(queue, sdr, &j.sdr_pixels, remaining, &mut uploaded, chunks);
            }
            if !gain.is_done() && *remaining > 0 {
                upload_rows(
                    queue,
                    gain,
                    &j.gain_pixels,
                    remaining,
                    &mut uploaded,
                    chunks,
                );
            }
        }
        _ => unreachable!("staging kind always matches the front job"),
    }
    uploaded
}

/// Encode the compute passes for a fully uploaded job and return its output.
fn dispatch_job(
    gpu: &mut JobGpu,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    job: &GpuJob,
    state: &StagingState,
) -> Result<CompletedJob, &'static str> {
    match (state, job) {
        (StagingState::Raw { raw }, GpuJob::RawDemosaic(j)) => {
            // Compute pipelines are compiled the first time their job kind is
            // actually dispatched, never at startup (they are expensive DXC
            // compiles that most launches never need).
            let raw_gpu = gpu
                .raw
                .get_or_insert_with(|| RawDemosaicGpu::new(device));
            let texture = raw_gpu.encode(device, queue, encoder, j, &raw.view);
            Ok(CompletedJob {
                id: j.output,
                kind: GpuJobKind::RawDemosaic,
                width: j.width,
                height: j.height,
                texture,
                hdr: true,
            })
        }
        (StagingState::Gain { sdr, gain }, GpuJob::GainMapCompose(j)) => {
            let gain_gpu = gpu
                .gain
                .get_or_insert_with(|| GainMapComposeGpu::new(device));
            let texture = gain_gpu.encode(device, queue, encoder, j, &sdr.view, &gain.view);
            Ok(CompletedJob {
                id: j.output,
                kind: GpuJobKind::GainMapCompose,
                width: j.width,
                height: j.height,
                texture,
                hdr: true,
            })
        }
        (
            StagingState::Psd {
                canvas,
                clear_canvas,
                layers,
            },
            GpuJob::PsdLayerBlend(j),
        ) => {
            let mut inputs: Vec<PsdLayerInput<'_>> = Vec::with_capacity(layers.len());
            for (slot, layer) in layers.iter().zip(j.layers.iter()) {
                if let Some(tex) = slot {
                    inputs.push(PsdLayerInput {
                        view: &tex.view,
                        layer,
                    });
                }
            }
            let psd_gpu = gpu
                .psd
                .get_or_insert_with(|| PsdBlendGpu::new(device, queue));
            let texture = psd_gpu.encode(
                device,
                queue,
                encoder,
                j,
                &canvas.view,
                *clear_canvas,
                &inputs,
            )?;
            Ok(CompletedJob {
                id: j.output,
                kind: GpuJobKind::PsdLayerBlend,
                width: j.width,
                height: j.height,
                texture,
                hdr: false,
            })
        }
        _ => unreachable!("staging kind always matches the front job"),
    }
}

/// Compute pipelines per job kind (built lazily on first dispatch) plus the
/// staging of the front job.
pub(crate) struct JobGpu {
    raw: Option<RawDemosaicGpu>,
    psd: Option<PsdBlendGpu>,
    gain: Option<GainMapComposeGpu>,
    staging: Option<Staging>,
}

impl JobGpu {
    /// No pipelines are compiled yet: each job kind's pipelines are built the
    /// first time a job of that kind is dispatched (called in
    /// `GpuRenderer::prepare`, one set per device).
    pub fn new(_device: &wgpu::Device, _queue: &wgpu::Queue) -> Self {
        Self {
            raw: None,
            psd: None,
            gain: None,
            staging: None,
        }
    }

    /// Advance the job queue for one frame within `budget` bytes of work.
    ///
    /// Jobs run strictly in submission order. A job's inputs are uploaded in
    /// row bands (`queue.write_texture`), then its compute passes are encoded
    /// into `encoder`; a frame always makes progress (at least one band when
    /// inputs remain, or one dispatch) even if the job alone exceeds `budget`.
    /// Further jobs start in the same frame only while budget remains.
    pub fn run(
        &mut self,
        jobs: &mut VecDeque<PendingJob>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        budget: usize,
    ) -> JobStep {
        let mut step = JobStep::default();
        // Drop staging that belongs to a cancelled/replaced job.
        if let Some(staging) = &self.staging
            && jobs.front().map(|front| front.seq) != Some(staging.seq)
        {
            self.staging = None;
        }
        let mut remaining = budget.max(1);
        while let Some(front) = jobs.front() {
            if remaining == 0 {
                break;
            }
            if self.staging.as_ref().map(|s| s.seq) != Some(front.seq) {
                self.staging = Some(Staging::new(device, front.seq, &front.job));
            }
            let uploaded_this_frame = {
                let staging = self.staging.as_mut().expect("staging created above");
                upload_inputs(
                    queue,
                    &front.job,
                    &mut staging.state,
                    &mut remaining,
                    &mut step.chunks,
                )
            };
            let staging = self.staging.as_ref().expect("staging exists");
            if !staging.state.all_uploaded() {
                // More input bands are needed next frame.
                break;
            }
            let out_bytes = output_bytes(&front.job);
            // Dispatch now if it fits the remaining budget, or if nothing was
            // done this frame yet (guarantees progress for huge outputs).
            if uploaded_this_frame > 0 && out_bytes > remaining {
                break;
            }
            let entry = jobs.pop_front().expect("front job exists");
            let staging = self.staging.take().expect("staging exists");
            step.bytes += uploaded_this_frame;
            remaining = remaining.saturating_sub(out_bytes);
            step.bytes += out_bytes;
            match dispatch_job(self, device, queue, encoder, &entry.job, &staging.state) {
                Ok(completed) => step.completed.push(completed),
                Err(reason) => step.failed.push(FailedJob {
                    id: entry.job.output(),
                    kind: entry.job.kind(),
                    reason,
                }),
            }
        }
        step.pending = jobs.len();
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::bridge::{GainMapComposeJob, PsdBlendLayer};

    #[test]
    fn job_shaders_parse_and_validate_as_wgsl() {
        for (name, src) in [
            ("raw_demosaic.wgsl", include_str!("raw_demosaic.wgsl")),
            ("psd_blend.wgsl", include_str!("psd_blend.wgsl")),
            (
                "gain_map_compose.wgsl",
                include_str!("gain_map_compose.wgsl"),
            ),
        ] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{name} parses: {e:?}"));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} validates: {e:?}"));
        }
    }

    #[test]
    fn raw_demosaic_entry_points_and_storage_formats() {
        let module = naga::front::wgsl::parse_str(include_str!("raw_demosaic.wgsl")).unwrap();
        let entries: Vec<&str> = module
            .entry_points
            .iter()
            .filter(|e| e.stage == naga::ShaderStage::Compute)
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(entries, vec!["cs_ppg_green", "cs_ppg_rgb"]);
    }

    #[test]
    fn gain_map_entry_points_present() {
        let module = naga::front::wgsl::parse_str(include_str!("gain_map_compose.wgsl")).unwrap();
        let entries: Vec<&str> = module
            .entry_points
            .iter()
            .filter(|e| e.stage == naga::ShaderStage::Compute)
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(
            entries,
            vec!["cs_compose_jpeg_gain", "cs_compose_jpeg_gain_tile"]
        );
    }

    #[test]
    fn psd_entry_points_cover_every_mode_and_helper() {
        let module = naga::front::wgsl::parse_str(include_str!("psd_blend.wgsl")).unwrap();
        let entries: Vec<&str> = module
            .entry_points
            .iter()
            .filter(|e| e.stage == naga::ShaderStage::Compute)
            .map(|e| e.name.as_str())
            .collect();
        for entry in psd_blend::BLEND_ENTRY_POINTS {
            assert!(entries.contains(&entry), "missing entry point {entry}");
        }
        for helper in [
            "cs_capture_base_alpha",
            "cs_apply_base_alpha_mask",
            "cs_clear_storage",
            "cs_premultiply",
        ] {
            assert!(entries.contains(&helper), "missing entry point {helper}");
        }
        assert_eq!(entries.len(), psd_blend::BLEND_MODE_COUNT + 4);
    }

    #[test]
    fn job_kind_names_and_default_budget() {
        assert_eq!(GpuJobKind::RawDemosaic.name(), "raw_demosaic");
        assert_eq!(GpuJobKind::PsdLayerBlend.name(), "psd_layer_blend");
        assert_eq!(GpuJobKind::GainMapCompose.name(), "gain_map_compose");
        assert_eq!(DEFAULT_JOB_BUDGET, 16 << 20);
    }

    #[test]
    fn validates_raw_demosaic_inputs() {
        let good = GpuJob::RawDemosaic(RawDemosaicJob::new(1, 4, 2, Arc::from(vec![0u16; 8])));
        assert_eq!(validate_job(&good, 8192), Ok(()));
        let short = GpuJob::RawDemosaic(RawDemosaicJob::new(1, 4, 2, Arc::from(vec![0u16; 7])));
        assert_eq!(validate_job(&short, 8192), Err("size_mismatch"));
        let empty = GpuJob::RawDemosaic(RawDemosaicJob::new(1, 0, 2, Arc::from(Vec::<u16>::new())));
        assert_eq!(validate_job(&empty, 8192), Err("empty"));
        let huge =
            GpuJob::RawDemosaic(RawDemosaicJob::new(1, 8193, 1, Arc::from(vec![0u16; 8193])));
        assert_eq!(validate_job(&huge, 8192), Err("too_large"));
    }

    #[test]
    fn validates_psd_layer_stack() {
        let layer = |w, h, len| PsdBlendLayer::new(0, 0, w, h, *b"norm", Arc::from(vec![0u8; len]));
        let good = GpuJob::PsdLayerBlend(
            PsdLayerBlendJob::new(2, 2, 2)
                .with_initial_canvas(Arc::from(vec![0u8; 16]))
                .with_layer(layer(2, 2, 16))
                .with_layer(layer(0, 0, 0)),
        );
        assert_eq!(validate_job(&good, 8192), Ok(()));
        let bad_canvas = GpuJob::PsdLayerBlend(
            PsdLayerBlendJob::new(2, 2, 2).with_initial_canvas(Arc::from(vec![0u8; 15])),
        );
        assert_eq!(validate_job(&bad_canvas, 8192), Err("size_mismatch"));
        let bad_layer =
            GpuJob::PsdLayerBlend(PsdLayerBlendJob::new(2, 2, 2).with_layer(layer(2, 2, 12)));
        assert_eq!(validate_job(&bad_layer, 8192), Err("size_mismatch"));
        let too_large = GpuJob::PsdLayerBlend(PsdLayerBlendJob::new(1, 8193, 2));
        assert_eq!(validate_job(&too_large, 8192), Err("too_large"));
        let empty = GpuJob::PsdLayerBlend(PsdLayerBlendJob::new(2, 0, 2));
        assert_eq!(validate_job(&empty, 8192), Err("empty"));
    }

    #[test]
    fn validates_gain_map_compose_inputs() {
        let good = GpuJob::GainMapCompose(GainMapComposeJob::new(
            1,
            4,
            2,
            Arc::from(vec![0u8; 32]),
            2,
            1,
            Arc::from(vec![0u8; 8]),
        ));
        assert_eq!(validate_job(&good, 8192), Ok(()));
        let bad_sdr = GpuJob::GainMapCompose(GainMapComposeJob::new(
            1,
            4,
            2,
            Arc::from(vec![0u8; 31]),
            2,
            1,
            Arc::from(vec![0u8; 8]),
        ));
        assert_eq!(validate_job(&bad_sdr, 8192), Err("size_mismatch"));
        let bad_gain = GpuJob::GainMapCompose(GainMapComposeJob::new(
            1,
            4,
            2,
            Arc::from(vec![0u8; 32]),
            2,
            1,
            Arc::from(vec![0u8; 7]),
        ));
        assert_eq!(validate_job(&bad_gain, 8192), Err("size_mismatch"));
        let empty_gain = GpuJob::GainMapCompose(GainMapComposeJob::new(
            1,
            4,
            2,
            Arc::from(vec![0u8; 32]),
            0,
            1,
            Arc::from(Vec::<u8>::new()),
        ));
        assert_eq!(validate_job(&empty_gain, 8192), Err("empty"));
        let huge = GpuJob::GainMapCompose(GainMapComposeJob::new(
            1,
            1,
            1,
            Arc::from(vec![0u8; 4]),
            8193,
            1,
            Arc::from(vec![0u8; 8193 * 4]),
        ));
        assert_eq!(validate_job(&huge, 8192), Err("too_large"));
    }

    #[test]
    fn output_size_is_counted_from_job_dimensions() {
        let raw = GpuJob::RawDemosaic(RawDemosaicJob::new(1, 4, 2, Arc::from(vec![0u16; 8])));
        assert_eq!(output_bytes(&raw), 4 * 2 * 16);
        let psd = GpuJob::PsdLayerBlend(PsdLayerBlendJob::new(1, 4, 2));
        assert_eq!(output_bytes(&psd), 4 * 2 * 4);
        let gain = GpuJob::GainMapCompose(GainMapComposeJob::new(
            1,
            4,
            2,
            Arc::from(vec![0u8; 32]),
            2,
            1,
            Arc::from(vec![0u8; 8]),
        ));
        assert_eq!(output_bytes(&gain), 4 * 2 * 16);
    }

    #[test]
    fn input_bytes_counts_canvas_and_nonempty_layers_only() {
        let layer = |w, h, len| PsdBlendLayer::new(0, 0, w, h, *b"norm", Arc::from(vec![0u8; len]));
        let job = GpuJob::PsdLayerBlend(
            PsdLayerBlendJob::new(1, 4, 2)
                .with_initial_canvas(Arc::from(vec![0u8; 32]))
                .with_layer(layer(4, 2, 32))
                .with_layer(layer(0, 0, 0)),
        );
        assert_eq!(input_bytes(&job), 64);
        let job = GpuJob::PsdLayerBlend(PsdLayerBlendJob::new(1, 4, 2).with_layer(layer(4, 2, 32)));
        assert_eq!(input_bytes(&job), 32);
    }
}
