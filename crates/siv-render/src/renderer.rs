// SPDX-License-Identifier: GPL-3.0-only
//! The canvas `GpuRenderer`: drains [`RenderCmd`]s, uploads SDR textures on
//! the render thread, and draws the image quad into `GpuFrame::target()`.
//!
//! Everything wgpu-side lives in [`GpuState`], rebuilt in `prepare` whenever
//! NSH opens a device (each window has its own device, and a surface's device
//! closes when it has no GPU views for a while). The CPU-side state (scene,
//! background, queued uploads) lives on [`CanvasRenderer`] and is only ever
//! touched on the render thread.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nsh_core::JsonValue;
use nsh_gpu::{GpuContext, GpuFrame, GpuRenderer, wgpu};
use serde_json::json;

use crate::bridge::{CanvasBridge, FilterMode, ImageId, ImageUpload, RenderCmd, Scene};
use crate::geometry::{self, QUAD_INDICES, Vec2};

/// Per-frame `queue.write_texture` budgets, mirroring upstream's 16/32/64 MiB
/// upload tiers (see `src/tile_cache.rs` / `src/hdr/renderer/upload.rs`). The
/// renderer starts at the lowest tier so one frame never blocks the render
/// thread for long; larger images upload in row bands over several frames.
pub const SDR_UPLOAD_BUDGET_TIERS: [usize; 3] = [16 << 20, 32 << 20, 64 << 20];

/// Default per-frame upload budget (16 MiB).
pub const DEFAULT_UPLOAD_BUDGET: usize = SDR_UPLOAD_BUDGET_TIERS[0];

/// Default canvas clear colour (sRGB-encoded), a neutral dark grey.
pub const DEFAULT_BACKGROUND: [f32; 4] = [0.09, 0.09, 0.11, 1.0];

static NEXT_RENDERER_ID: AtomicU64 = AtomicU64::new(1);

/// The image canvas renderer (one per GPU view; rebuilt whenever NSH opens a
/// new device, so every GPU resource is created in `prepare`).
pub struct CanvasRenderer {
    bridge: CanvasBridge,
    /// Identifies this renderer instance in emitted events.
    instance_id: u64,

    // ---- CPU-side state (device independent) ----
    background: [f32; 4],
    scene: Scene,
    /// Images waiting to be uploaded (or partially uploaded) in row bands.
    pending_uploads: VecDeque<UploadJob>,
    /// Per-frame upload byte budget.
    upload_budget: usize,
    /// Counts rendered frames (including the first).
    frame_index: u64,
    /// `renderer_ready` has been emitted for the current device.
    ready: bool,
    /// Unsupported target format we already warned about.
    warned_format: Option<wgpu::TextureFormat>,

    // ---- GPU resources, rebuilt in `prepare` ----
    gpu: Option<GpuState>,
}

impl CanvasRenderer {
    pub fn new(bridge: CanvasBridge) -> Self {
        Self {
            bridge,
            instance_id: NEXT_RENDERER_ID.fetch_add(1, Ordering::Relaxed),
            background: DEFAULT_BACKGROUND,
            scene: Scene::default(),
            pending_uploads: VecDeque::new(),
            upload_budget: DEFAULT_UPLOAD_BUDGET,
            frame_index: 0,
            ready: false,
            warned_format: None,
            gpu: None,
        }
    }

    /// Override the per-frame upload byte budget (useful for tests and to
    /// probe the larger [`SDR_UPLOAD_BUDGET_TIERS`]).
    pub fn with_upload_budget(mut self, bytes: usize) -> Self {
        self.upload_budget = bytes.max(1);
        self
    }

    /// The bridge this renderer drains.
    pub fn bridge(&self) -> &CanvasBridge {
        &self.bridge
    }

    /// Handle that schedules a frame from any thread (same as the bridge).
    pub fn request_redraw(&self) {
        self.bridge.wake();
    }

}

/// Process drained commands against the CPU state and the GPU registry;
/// rejected uploads are reported in `rejected`. A free function so the
/// renderer can lend its disjoint fields while keeping `gpu` mutably borrowed.
fn apply_commands(
    cmds: Vec<RenderCmd>,
    background: &mut [f32; 4],
    scene: &mut Scene,
    pending_uploads: &mut VecDeque<UploadJob>,
    gpu: &mut GpuState,
    rejected: &mut Vec<(ImageId, &'static str)>,
) {
    for cmd in cmds {
        match cmd {
            RenderCmd::SetBackground(color) => {
                *background = [
                    sanitize_unit(color[0], DEFAULT_BACKGROUND[0]),
                    sanitize_unit(color[1], DEFAULT_BACKGROUND[1]),
                    sanitize_unit(color[2], DEFAULT_BACKGROUND[2]),
                    sanitize_unit(color[3], DEFAULT_BACKGROUND[3]),
                ];
            }
            RenderCmd::SetScene(next) => *scene = sanitize_scene(next),
            RenderCmd::Redraw => {}
            RenderCmd::UploadImage(upload) => {
                match validate_upload(&upload, gpu.max_texture_side) {
                    Ok(()) => {
                        // A newer upload for the same id supersedes any
                        // queued one; the old GPU texture (if any) stays
                        // drawn until the new upload completes.
                        pending_uploads.retain(|job| job.id != upload.id);
                        pending_uploads.push_back(UploadJob::new(upload));
                    }
                    Err(reason) => rejected.push((upload.id, reason)),
                }
            }
            RenderCmd::DropImage(id) => {
                pending_uploads.retain(|job| job.id != id);
                gpu.images.remove(&id);
            }
            RenderCmd::ClearImages => {
                pending_uploads.clear();
                gpu.images.clear();
            }
        }
    }
}

impl GpuRenderer for CanvasRenderer {
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        self.gpu = Some(GpuState::new(cx.device()));
        // Whatever was uploaded before belonged to the previous device (or
        // this is a fresh renderer): the engine must resend its state.
        self.ready = false;
        self.warned_format = None;
        self.bridge.set_waker(cx.waker());
    }

    fn animating(&self) -> bool {
        // Static SDR scenes only change when commands arrive or the view is
        // resized; they never need per-display-frame renders.
        false
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let width = frame.width();
        let height = frame.height();
        if width == 0 || height == 0 {
            // Nothing to draw into; NSH does not normally call render for a
            // collapsed view, but never panic on a zero-size frame.
            return;
        }
        let scale = frame.scale();
        let format = frame.format();
        self.frame_index = self.frame_index.wrapping_add(1);

        // Lazily build GPU state if `prepare` never ran (defensive only:
        // NSH always calls `prepare` before the first frame).
        if self.gpu.is_none() {
            self.gpu = Some(GpuState::new(frame.device()));
            self.ready = false;
        }

        // ---- 1. Drain commands ----
        let cmds = self.bridge.take_pending();
        let mut rejected: Vec<(ImageId, &'static str)> = Vec::new();
        let gpu = self.gpu.as_mut().expect("GPU state initialised above");
        gpu.ensure_pipeline(frame.device(), format);
        apply_commands(
            cmds,
            &mut self.background,
            &mut self.scene,
            &mut self.pending_uploads,
            gpu,
            &mut rejected,
        );

        // ---- 2. Upload pending images within this frame's byte budget ----
        let budget = self.upload_budget.max(1);
        let upload_stats = drain_uploads(
            gpu,
            &mut self.pending_uploads,
            frame.device(),
            frame.queue(),
            budget,
        );
        let pending_uploads = self.pending_uploads.len();
        let pending_upload_bytes: usize = self
            .pending_uploads
            .iter()
            .map(|job| (job.height - job.next_row) as usize * job.width as usize * 4)
            .sum();

        // ---- 3. Compute the image quad ----
        let canvas_px = Vec2::new(width as f32, height as f32);
        let filter_index = filter_index(self.scene.filter);
        let scene_image = self.scene.image;
        let mut drawn = false;
        {
            let gpu = self.gpu.as_ref().expect("GPU state present");
            if let Some(id) = scene_image
                && let Some(image) = gpu.images.get(&id)
                && let Some(layout) = geometry::compute_plane_layout(
                    Vec2::new(image.width as f32, image.height as f32),
                    self.scene.rotation,
                    self.scene.scale_mode,
                    self.scene.zoom,
                    self.scene.pan,
                    canvas_px,
                    scale,
                )
                && let Some(verts) = geometry::quad_vertices(&layout, canvas_px)
            {
                // Queue write lands before the frame's command buffer.
                frame
                    .queue()
                    .write_buffer(&gpu.vertex_buf, 0, bytemuck::bytes_of(&verts));
                drawn = true;
            }
        }

        // ---- 4. Clear + draw into the frame target ----
        let target = frame.target().clone();
        let bg = self.background;
        let pipeline_ready = self
            .gpu
            .as_ref()
            .is_some_and(|gpu| gpu.pipelines.contains_key(&format));
        if !pipeline_ready && self.warned_format != Some(format) {
            self.warned_format = Some(format);
            log::warn!(
                "siv-render: unsupported target format {format:?}; clearing only"
            );
        }
        {
            let gpu = self.gpu.as_ref().expect("GPU state present");
            let mut pass = frame.encoder().begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("siv-canvas"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: bg[0] as f64,
                            g: bg[1] as f64,
                            b: bg[2] as f64,
                            a: bg[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if drawn
                && let Some(pipeline) = gpu.pipelines.get(&format)
                && let Some(id) = scene_image
                && let Some(image) = gpu.images.get(&id)
            {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &image.bind_groups[filter_index], &[]);
                pass.set_vertex_buffer(0, gpu.vertex_buf.slice(..));
                pass.set_index_buffer(gpu.index_buf.slice(..), wgpu::IndexFormat::Uint16);
                pass.draw_indexed(0..QUAD_INDICES.len() as u32, 0, 0..1);
            }
        }

        // ---- 5. Events ----
        let format_label = format!("{format:?}");
        if !self.ready {
            self.ready = true;
            frame.emit(
                "renderer_ready",
                json!({
                    "renderer": self.instance_id,
                    "width": width,
                    "height": height,
                    "scale": scale,
                    "format": format_label,
                    "upload_budget": self.upload_budget,
                }),
            );
        }
        for &(id, reason) in &rejected {
            frame.emit("upload_rejected", json!({ "image": id, "reason": reason }));
        }
        {
            let gpu = self.gpu.as_ref().expect("GPU state present");
            for &id in &upload_stats.completed {
                if let Some(image) = gpu.images.get(&id) {
                    frame.emit(
                        "image_uploaded",
                        json!({ "image": id, "width": image.width, "height": image.height }),
                    );
                }
            }
        }
        let image_json = match scene_image {
            Some(id) => json!(id),
            None => JsonValue::Null,
        };
        let drawn_image = drawn
            && scene_image.is_some_and(|id| {
                self.gpu
                    .as_ref()
                    .is_some_and(|gpu| gpu.images.contains_key(&id))
            });
        frame.emit(
            "frame_stats",
            json!({
                "frame": self.frame_index,
                "renderer": self.instance_id,
                "width": width,
                "height": height,
                "scale": scale,
                "format": format_label,
                "image": image_json,
                "drawn": drawn_image,
                "uploads": upload_stats.completed.len(),
                "upload_chunks": upload_stats.chunks,
                "upload_bytes": upload_stats.bytes as u64,
                "pending_uploads": pending_uploads,
                "pending_upload_bytes": pending_upload_bytes as u64,
                "zoom": self.scene.zoom,
                "rotation": self.scene.rotation,
                "animating": false,
            }),
        );

        // ---- 6. More bands to upload: ask for another frame ----
        if pending_uploads > 0 {
            self.bridge.wake();
        }
    }
}

fn sanitize_unit(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

fn sanitize_scene(scene: Scene) -> Scene {
    let scale_mode = scene.scale_mode;
    let image = scene.image;
    let filter = scene.filter;
    Scene {
        image,
        scale_mode,
        zoom: if scene.zoom.is_finite() && scene.zoom > 0.0 {
            scene.zoom
        } else {
            1.0
        },
        pan: [
            if scene.pan[0].is_finite() { scene.pan[0] } else { 0.0 },
            if scene.pan[1].is_finite() { scene.pan[1] } else { 0.0 },
        ],
        rotation: scene.rotation % 4,
        filter,
    }
}

fn validate_upload(upload: &ImageUpload, max_texture_side: u32) -> Result<(), &'static str> {
    if upload.width == 0 || upload.height == 0 {
        return Err("empty");
    }
    let expected = (upload.width as usize)
        .checked_mul(upload.height as usize)
        .and_then(|n| n.checked_mul(4));
    if expected != Some(upload.pixels.len()) {
        return Err("size_mismatch");
    }
    if upload.width > max_texture_side || upload.height > max_texture_side {
        return Err("too_large");
    }
    Ok(())
}

fn filter_index(filter: FilterMode) -> usize {
    match filter {
        FilterMode::Linear => 0,
        FilterMode::Nearest => 1,
    }
}

// ---------------------------------------------------------------------------
// GPU state (everything here dies with the device)
// ---------------------------------------------------------------------------

struct GpuState {
    bind_group_layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    /// Pipelines per target format (Bgra8Unorm on Windows, Rgba8Unorm elsewhere).
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    /// `[0]` = linear, `[1]` = nearest.
    samplers: [wgpu::Sampler; 2],
    vertex_buf: wgpu::Buffer,
    index_buf: wgpu::Buffer,
    images: HashMap<ImageId, GpuImage>,
    max_texture_side: u32,
}

struct GpuImage {
    width: u32,
    height: u32,
    /// Keeps the texture alive; bind groups hold views of it.
    _texture: wgpu::Texture,
    /// `[0]` = linear bind group, `[1]` = nearest bind group.
    bind_groups: [wgpu::BindGroup; 2],
}

impl GpuState {
    fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("siv-canvas-sdr"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("sdr.wgsl"))),
        });
        let bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("siv-canvas-sdr"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("siv-canvas-sdr"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let mut pipelines = HashMap::new();
        for format in [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
        ] {
            pipelines.insert(
                format,
                create_pipeline(device, &pipeline_layout, &shader, format),
            );
        }
        let sampler = |label: &str, filter: wgpu::FilterMode| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            })
        };
        let samplers = [
            sampler("siv-canvas-linear", wgpu::FilterMode::Linear),
            sampler("siv-canvas-nearest", wgpu::FilterMode::Nearest),
        ];

        let vertex_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-canvas-quad-vertices"),
            size: (4 * std::mem::size_of::<[f32; 4]>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let index_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-canvas-quad-indices"),
            size: std::mem::size_of_val(&QUAD_INDICES) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: true,
        });
        {
            let mut view = index_buf
                .slice(..)
                .get_mapped_range_mut()
                .expect("a buffer mapped at creation maps its whole range");
            view.copy_from_slice(bytemuck::cast_slice(&QUAD_INDICES));
        }
        index_buf.unmap();

        Self {
            bind_group_layout,
            shader,
            pipeline_layout,
            pipelines,
            samplers,
            vertex_buf,
            index_buf,
            images: HashMap::new(),
            max_texture_side: device.limits().max_texture_dimension_2d,
        }
    }

    /// Build the pipeline for `format` if it is one of the two 8-bit UNORM
    /// formats NSH's frames use (BGRA on Windows, RGBA elsewhere).
    fn ensure_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> bool {
        if self.pipelines.contains_key(&format) {
            return true;
        }
        match format {
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm => {
                let pipeline = create_pipeline(device, &self.pipeline_layout, &self.shader, format);
                self.pipelines.insert(format, pipeline);
                true
            }
            _ => false,
        }
    }

    fn make_bind_group(&self, device: &wgpu::Device, view: &wgpu::TextureView, sampler_index: usize) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("siv-canvas-sdr"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.samplers[sampler_index]),
                },
            ],
        })
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    const VERTEX_ATTRS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("siv-canvas-sdr"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<[f32; 4]>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &VERTEX_ATTRS,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                // Premultiplied-alpha "over": the target already holds the
                // sRGB-encoded background, and the shader outputs sRGB-encoded
                // premultiplied colour (same blend space as upstream egui).
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

// ---------------------------------------------------------------------------
// Banded SDR upload
// ---------------------------------------------------------------------------

struct UploadJob {
    id: ImageId,
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
    /// Next row to upload.
    next_row: u32,
    /// Created on the first band; turned into a [`GpuImage`] on completion.
    texture: Option<wgpu::Texture>,
}

impl UploadJob {
    fn new(upload: ImageUpload) -> Self {
        Self {
            id: upload.id,
            width: upload.width,
            height: upload.height,
            pixels: upload.pixels,
            next_row: 0,
            texture: None,
        }
    }
}

#[derive(Default)]
struct UploadStats {
    completed: Vec<ImageId>,
    chunks: u32,
    bytes: usize,
}

/// Upload queued images row-band by row-band until `budget` bytes were
/// written (always at least one band per frame so progress is guaranteed).
/// Completed images replace any previous GPU image with the same id.
fn drain_uploads(
    gpu: &mut GpuState,
    jobs: &mut VecDeque<UploadJob>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    budget: usize,
) -> UploadStats {
    let mut stats = UploadStats::default();
    let mut remaining = budget;
    while remaining > 0 {
        let Some(job) = jobs.front_mut() else {
            break;
        };
        if job.texture.is_none() {
            job.texture = Some(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("siv-canvas-sdr-image"),
                size: wgpu::Extent3d {
                    width: job.width,
                    height: job.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // Premultiplied sRGB bytes: the sampler decodes to linear.
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            }));
        }
        let row_bytes = job.width as usize * 4;
        let rows_left = job.height - job.next_row;
        let rows_this = rows_left.min((remaining / row_bytes).max(1) as u32);
        let start = job.next_row as usize * row_bytes;
        let len = rows_this as usize * row_bytes;
        {
            let texture = job.texture.as_ref().expect("texture created above");
            let data = &job.pixels[start..start + len];
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: job.next_row,
                        z: 0,
                    },
                    ..texture.as_image_copy()
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes as u32),
                    rows_per_image: Some(rows_this),
                },
                wgpu::Extent3d {
                    width: job.width,
                    height: rows_this,
                    depth_or_array_layers: 1,
                },
            );
        }
        job.next_row += rows_this;
        stats.chunks += 1;
        stats.bytes += len;
        remaining = remaining.saturating_sub(len);

        if job.next_row >= job.height {
            let job = jobs.pop_front().expect("front job exists");
            let texture = job.texture.expect("texture created above");
            let view = texture.create_view(&Default::default());
            let linear = gpu.make_bind_group(device, &view, 0);
            let nearest = gpu.make_bind_group(device, &view, 1);
            gpu.images.insert(
                job.id,
                GpuImage {
                    width: job.width,
                    height: job.height,
                    _texture: texture,
                    bind_groups: [linear, nearest],
                },
            );
            stats.completed.push(job.id);
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_validation_rejects_bad_sizes() {
        let good = ImageUpload::new(1, 2, 2, Arc::from(vec![0u8; 16]));
        assert_eq!(validate_upload(&good, 8192), Ok(()));
        let short = ImageUpload::new(2, 2, 2, Arc::from(vec![0u8; 15]));
        assert_eq!(validate_upload(&short, 8192), Err("size_mismatch"));
        let empty = ImageUpload::new(3, 0, 2, Arc::from(Vec::<u8>::new()));
        assert_eq!(validate_upload(&empty, 8192), Err("empty"));
        let huge = ImageUpload::new(4, 8193, 1, Arc::from(vec![0u8; 8193 * 4]));
        assert_eq!(validate_upload(&huge, 8192), Err("too_large"));
    }

    #[test]
    fn scene_sanitising_clamps_bad_values() {
        let scene = sanitize_scene(
            Scene::new(Some(9))
                .with_zoom(f32::NAN)
                .with_pan([f32::INFINITY, 2.0])
                .with_rotation(6),
        );
        assert_eq!(scene.zoom, 1.0);
        assert_eq!(scene.pan, [0.0, 2.0]);
        assert_eq!(scene.rotation, 2);
        assert_eq!(scene.image, Some(9));
        assert_eq!(sanitize_scene(Scene::new(None).with_zoom(-3.0)).zoom, 1.0);
        assert_eq!(sanitize_scene(Scene::new(None).with_rotation(200)).rotation, 0);
    }

    #[test]
    fn background_sanitising() {
        assert_eq!(sanitize_unit(f32::NAN, 0.5), 0.5);
        assert_eq!(sanitize_unit(-1.0, 0.5), 0.0);
        assert_eq!(sanitize_unit(2.0, 0.5), 1.0);
        assert_eq!(sanitize_unit(0.25, 0.5), 0.25);
    }

    #[test]
    fn filter_indices_match_sampler_order() {
        assert_eq!(filter_index(FilterMode::Linear), 0);
        assert_eq!(filter_index(FilterMode::Nearest), 1);
    }

    #[test]
    fn default_budget_is_the_lowest_upstream_tier() {
        assert_eq!(DEFAULT_UPLOAD_BUDGET, SDR_UPLOAD_BUDGET_TIERS[0]);
        assert_eq!(SDR_UPLOAD_BUDGET_TIERS, [16 << 20, 32 << 20, 64 << 20]);
    }
}