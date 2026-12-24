// SPDX-License-Identifier: GPL-3.0-only
//! PSD/PSB layer stack blend job: straight RGBA8 canvas + layers composited
//! on the GPU (separable and non-separable blend modes, clipping groups).
//!
//! Adapted from upstream `src/psb_layer_blend_gpu.rs` (`blend_layers_gpu_inner`,
//! uniform ring, clip-group scratch) and `crates/siv-core/src/psb_blend_gpu_shaders.rs`
//! (shader source, mode constants). The final canvas is premultiplied by a
//! compute pass and copied into an `Rgba8UnormSrgb` texture, so the renderer
//! draws it through its normal SDR path without a CPU readback.

use std::num::NonZeroU64;

use nsh_gpu::wgpu;

use crate::bridge::{PsdBlendLayer, PsdLayerBlendJob};

pub(crate) const WORKGROUP: u32 = 16;
/// `BlendParamsUniform` bytes (must match WGSL `BlendParams`).
pub(crate) const BLEND_PARAMS_BYTES: u64 = 32;
/// Upper bound on uniform dispatches per layer (clip clear/capture/apply/flush).
const UNIFORM_SLOTS_PER_LAYER: u32 = 8;
/// Floor on ring slots so tiny stacks still have headroom for clip clears.
const UNIFORM_RING_MIN_SLOTS: u32 = 16;

/// WGSL `mode` uniform values (must match shader entry points). 0..=19 are the
/// upstream separable modes; 20..=25 are the non-separable / per-pixel modes
/// added by this port (entry points at the end of `psd_blend.wgsl`).
pub(crate) const BLEND_MODE_NORMAL: u32 = 0;
pub(crate) const BLEND_MODE_SCREEN: u32 = 1;
pub(crate) const BLEND_MODE_LINEAR_DODGE: u32 = 2;
pub(crate) const BLEND_MODE_MULTIPLY: u32 = 3;
pub(crate) const BLEND_MODE_OVERLAY: u32 = 4;
pub(crate) const BLEND_MODE_SOFT_LIGHT: u32 = 5;
pub(crate) const BLEND_MODE_HARD_LIGHT: u32 = 6;
pub(crate) const BLEND_MODE_DARKEN: u32 = 7;
pub(crate) const BLEND_MODE_COLOR_BURN: u32 = 8;
pub(crate) const BLEND_MODE_LINEAR_BURN: u32 = 9;
pub(crate) const BLEND_MODE_LIGHTEN: u32 = 10;
pub(crate) const BLEND_MODE_COLOR_DODGE: u32 = 11;
pub(crate) const BLEND_MODE_VIVID_LIGHT: u32 = 12;
pub(crate) const BLEND_MODE_LINEAR_LIGHT: u32 = 13;
pub(crate) const BLEND_MODE_PIN_LIGHT: u32 = 14;
pub(crate) const BLEND_MODE_HARD_MIX: u32 = 15;
pub(crate) const BLEND_MODE_DIFFERENCE: u32 = 16;
pub(crate) const BLEND_MODE_EXCLUSION: u32 = 17;
pub(crate) const BLEND_MODE_SUBTRACT: u32 = 18;
pub(crate) const BLEND_MODE_DIVIDE: u32 = 19;
pub(crate) const BLEND_MODE_HUE: u32 = 20;
pub(crate) const BLEND_MODE_SATURATION: u32 = 21;
pub(crate) const BLEND_MODE_COLOR: u32 = 22;
pub(crate) const BLEND_MODE_LUMINOSITY: u32 = 23;
pub(crate) const BLEND_MODE_DARKER_COLOR: u32 = 24;
pub(crate) const BLEND_MODE_LIGHTER_COLOR: u32 = 25;
/// Number of blend-mode pipelines (indices 0..=25).
pub(crate) const BLEND_MODE_COUNT: usize = 26;

/// Entry point in `psd_blend.wgsl` for each blend mode constant (index = mode).
pub(crate) const BLEND_ENTRY_POINTS: [&str; BLEND_MODE_COUNT] = [
    "cs_blend_normal",
    "cs_blend_screen",
    "cs_blend_linear_dodge",
    "cs_blend_multiply",
    "cs_blend_overlay",
    "cs_blend_soft_light",
    "cs_blend_hard_light",
    "cs_blend_darken",
    "cs_blend_color_burn",
    "cs_blend_linear_burn",
    "cs_blend_lighten",
    "cs_blend_color_dodge",
    "cs_blend_vivid_light",
    "cs_blend_linear_light",
    "cs_blend_pin_light",
    "cs_blend_hard_mix",
    "cs_blend_difference",
    "cs_blend_exclusion",
    "cs_blend_subtract",
    "cs_blend_divide",
    "cs_blend_hue",
    "cs_blend_saturation",
    "cs_blend_color",
    "cs_blend_luminosity",
    "cs_blend_darker_color",
    "cs_blend_lighter_color",
];

/// Map a PSD 4-byte blend key to the WGSL `mode` uniform value.
///
/// All blend keys are accepted: the 20 upstream separable modes map to the same
/// constants as `psb_blend_gpu_shaders::separable_blend_mode_u32`; the six
/// non-separable / per-pixel modes (`hue `, `sat `, `colr`, `lum `, `dkCl`,
/// `lgCl`) map to the added entry points; `pass` / `diss` and unknown keys map
/// to Normal, matching upstream's CPU compositor (`Dissolve | PassThrough =>
/// Normal`, unknown keys normal).
pub(crate) fn blend_mode_u32(blend: &[u8; 4]) -> u32 {
    match blend {
        b"scrn" => BLEND_MODE_SCREEN,
        b"lddg" => BLEND_MODE_LINEAR_DODGE,
        b"mul " => BLEND_MODE_MULTIPLY,
        b"dark" => BLEND_MODE_DARKEN,
        b"idiv" => BLEND_MODE_COLOR_BURN,
        b"lbrn" => BLEND_MODE_LINEAR_BURN,
        b"lite" => BLEND_MODE_LIGHTEN,
        b"div " => BLEND_MODE_COLOR_DODGE,
        b"vLit" => BLEND_MODE_VIVID_LIGHT,
        b"lLit" => BLEND_MODE_LINEAR_LIGHT,
        b"pLit" => BLEND_MODE_PIN_LIGHT,
        b"hMix" => BLEND_MODE_HARD_MIX,
        b"over" => BLEND_MODE_OVERLAY,
        b"sLit" => BLEND_MODE_SOFT_LIGHT,
        b"hLit" => BLEND_MODE_HARD_LIGHT,
        b"diff" => BLEND_MODE_DIFFERENCE,
        b"excl" => BLEND_MODE_EXCLUSION,
        b"subt" => BLEND_MODE_SUBTRACT,
        b"fdiv" => BLEND_MODE_DIVIDE,
        b"hue " => BLEND_MODE_HUE,
        b"sat " => BLEND_MODE_SATURATION,
        b"colr" => BLEND_MODE_COLOR,
        b"lum " => BLEND_MODE_LUMINOSITY,
        b"dkCl" => BLEND_MODE_DARKER_COLOR,
        b"lgCl" => BLEND_MODE_LIGHTER_COLOR,
        // "norm", "pass", "diss" and unknown keys → Normal (0).
        _ => BLEND_MODE_NORMAL,
    }
}

/// Must match `BlendParams` in `psd_blend.wgsl` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct BlendParamsUniform {
    pub canvas_w: u32,
    pub canvas_h: u32,
    pub layer_w: u32,
    pub layer_h: u32,
    pub layer_left: i32,
    pub layer_top: i32,
    pub mode: u32,
    pub _pad0: u32,
}

const _: () = assert!(std::mem::size_of::<BlendParamsUniform>() as u64 == BLEND_PARAMS_BYTES);

/// Single UNIFORM+COPY_DST ring; each dispatch writes one aligned slot and
/// binds it via a dynamic offset (avoids per-op `create_buffer_init`).
struct UniformRing {
    buffer: wgpu::Buffer,
    stride: u64,
    slot_count: u32,
    next_slot: u32,
}

impl UniformRing {
    fn with_slots(device: &wgpu::Device, slot_count: u32) -> Self {
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment.max(1));
        let stride = BLEND_PARAMS_BYTES
            .div_ceil(align)
            .saturating_mul(align)
            .max(align);
        let slot_count = slot_count.max(UNIFORM_RING_MIN_SLOTS);
        let size = stride.saturating_mul(u64::from(slot_count)).max(stride);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-jobs-psd-blend-uniform-ring"),
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            stride,
            slot_count,
            next_slot: 0,
        }
    }

    fn push(
        &mut self,
        queue: &wgpu::Queue,
        params: &BlendParamsUniform,
    ) -> Result<u32, &'static str> {
        if self.next_slot >= self.slot_count {
            return Err("uniform_ring_exhausted");
        }
        let offset = u64::from(self.next_slot).saturating_mul(self.stride);
        queue.write_buffer(&self.buffer, offset, bytemuck::bytes_of(params));
        let dyn_offset = u32::try_from(offset).map_err(|_| "uniform_ring_offset_overflow")?;
        self.next_slot += 1;
        Ok(dyn_offset)
    }

    fn binding(&self) -> wgpu::BindingResource<'_> {
        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &self.buffer,
            offset: 0,
            size: NonZeroU64::new(BLEND_PARAMS_BYTES),
        })
    }
}

/// Slots needed for a stack of `layer_count` layers (upstream formula) plus a
/// small reserve for the canvas clear/premultiply passes.
pub(crate) fn uniform_ring_slots_for_layers(layer_count: usize) -> u32 {
    u32::try_from(layer_count)
        .unwrap_or(u32::MAX)
        .saturating_mul(UNIFORM_SLOTS_PER_LAYER)
        .saturating_add(UNIFORM_RING_MIN_SLOTS)
        .max(UNIFORM_RING_MIN_SLOTS)
        .saturating_add(8)
}

/// One uploaded layer ready for dispatch: its GPU texture view and the job's
/// layer description (position, blend key, clipping flag).
pub(crate) struct PsdLayerInput<'a> {
    pub view: &'a wgpu::TextureView,
    pub layer: &'a PsdBlendLayer,
}

/// Compute pipelines, dummy layer texture and bind layout for the PSD blend
/// job. Created once per device in `GpuRenderer::prepare`.
pub(crate) struct PsdBlendGpu {
    bind_group_layout: wgpu::BindGroupLayout,
    /// Pipeline per blend mode constant (index = mode, see `BLEND_ENTRY_POINTS`).
    blend_pipelines: Vec<wgpu::ComputePipeline>,
    capture_base_alpha_pipeline: wgpu::ComputePipeline,
    apply_base_alpha_mask_pipeline: wgpu::ComputePipeline,
    clear_storage_pipeline: wgpu::ComputePipeline,
    premultiply_pipeline: wgpu::ComputePipeline,
    /// 1x1 zero layer bound as `layer_tex` by storage-clearing dispatches.
    _dummy_layer_tex: wgpu::Texture,
    dummy_layer_view: wgpu::TextureView,
}

impl PsdBlendGpu {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("siv-jobs-psd-blend"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "psd_blend.wgsl"
            ))),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("siv-jobs-psd-blend-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::ReadWrite,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: NonZeroU64::new(BLEND_PARAMS_BYTES),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("siv-jobs-psd-blend-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let create = |entry: &'static str, label: &'static str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        let blend_pipelines = BLEND_ENTRY_POINTS
            .iter()
            .map(|entry| create(entry, "siv-jobs-psd-blend-pipeline"))
            .collect();
        let capture_base_alpha_pipeline =
            create("cs_capture_base_alpha", "siv-jobs-psd-capture-base-alpha");
        let apply_base_alpha_mask_pipeline = create(
            "cs_apply_base_alpha_mask",
            "siv-jobs-psd-apply-base-alpha-mask",
        );
        let clear_storage_pipeline = create("cs_clear_storage", "siv-jobs-psd-clear-storage");
        let premultiply_pipeline = create("cs_premultiply", "siv-jobs-psd-premultiply");

        let dummy_layer_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("siv-jobs-psd-dummy-layer"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            dummy_layer_tex.as_image_copy(),
            &[0u8, 0, 0, 0],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let dummy_layer_view = dummy_layer_tex.create_view(&Default::default());
        Self {
            bind_group_layout,
            blend_pipelines,
            capture_base_alpha_pipeline,
            apply_base_alpha_mask_pipeline,
            clear_storage_pipeline,
            premultiply_pipeline,
            _dummy_layer_tex: dummy_layer_tex,
            dummy_layer_view,
        }
    }

    fn blend_pipeline_for(&self, mode: u32) -> &wgpu::ComputePipeline {
        &self.blend_pipelines[(mode as usize).min(self.blend_pipelines.len() - 1)]
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_params_dispatch<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'a>,
        resources: &mut PsdJobResources,
        ring: &mut UniformRing,
        pipeline: &wgpu::ComputePipeline,
        label: &'static str,
        target_view: &wgpu::TextureView,
        source_view: &wgpu::TextureView,
        params: BlendParamsUniform,
        dispatch_w: u32,
        dispatch_h: u32,
    ) -> Result<(), &'static str> {
        if dispatch_w == 0 || dispatch_h == 0 {
            return Ok(());
        }
        let dyn_offset = ring.push(queue, &params)?;
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(target_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: ring.binding(),
                },
            ],
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind_group, &[dyn_offset]);
        pass.dispatch_workgroups(
            dispatch_w.div_ceil(WORKGROUP),
            dispatch_h.div_ceil(WORKGROUP),
            1,
        );
        resources.bind_groups.push(bind_group);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_clear_storage<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'a>,
        resources: &mut PsdJobResources,
        ring: &mut UniformRing,
        target_view: &wgpu::TextureView,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Result<(), &'static str> {
        let params = BlendParamsUniform {
            canvas_w,
            canvas_h,
            layer_w: canvas_w,
            layer_h: canvas_h,
            layer_left: 0,
            layer_top: 0,
            mode: BLEND_MODE_NORMAL,
            _pad0: 0,
        };
        self.encode_params_dispatch(
            device,
            queue,
            pass,
            resources,
            ring,
            &self.clear_storage_pipeline,
            "siv-jobs-psd-clear-storage",
            target_view,
            &self.dummy_layer_view,
            params,
            canvas_w,
            canvas_h,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_blend_texture<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'a>,
        resources: &mut PsdJobResources,
        ring: &mut UniformRing,
        target_view: &wgpu::TextureView,
        source_view: &wgpu::TextureView,
        canvas_w: u32,
        canvas_h: u32,
        layer_w: u32,
        layer_h: u32,
        layer_left: i32,
        layer_top: i32,
        mode: u32,
    ) -> Result<(), &'static str> {
        if layer_w == 0 || layer_h == 0 {
            return Ok(());
        }
        let params = BlendParamsUniform {
            canvas_w,
            canvas_h,
            layer_w,
            layer_h,
            layer_left,
            layer_top,
            mode,
            _pad0: 0,
        };
        self.encode_params_dispatch(
            device,
            queue,
            pass,
            resources,
            ring,
            self.blend_pipeline_for(mode),
            "siv-jobs-psd-blend",
            target_view,
            source_view,
            params,
            layer_w,
            layer_h,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_blend_layer<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'a>,
        resources: &mut PsdJobResources,
        ring: &mut UniformRing,
        target_view: &wgpu::TextureView,
        canvas_w: u32,
        canvas_h: u32,
        layer: &PsdLayerInput<'_>,
        mode: u32,
    ) -> Result<(), &'static str> {
        self.encode_blend_texture(
            device,
            queue,
            pass,
            resources,
            ring,
            target_view,
            layer.view,
            canvas_w,
            canvas_h,
            layer.layer.width,
            layer.layer.height,
            layer.layer.left,
            layer.layer.top,
            mode,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_capture_base_alpha<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'a>,
        resources: &mut PsdJobResources,
        ring: &mut UniformRing,
        base_alpha_view: &wgpu::TextureView,
        canvas_w: u32,
        canvas_h: u32,
        base: &PsdLayerInput<'_>,
    ) -> Result<(), &'static str> {
        if base.layer.width == 0 || base.layer.height == 0 {
            return Ok(());
        }
        let params = BlendParamsUniform {
            canvas_w,
            canvas_h,
            layer_w: base.layer.width,
            layer_h: base.layer.height,
            layer_left: base.layer.left,
            layer_top: base.layer.top,
            mode: BLEND_MODE_NORMAL,
            _pad0: 0,
        };
        self.encode_params_dispatch(
            device,
            queue,
            pass,
            resources,
            ring,
            &self.capture_base_alpha_pipeline,
            "siv-jobs-psd-capture-base-alpha",
            base_alpha_view,
            base.view,
            params,
            base.layer.width,
            base.layer.height,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_apply_base_alpha_mask<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'a>,
        resources: &mut PsdJobResources,
        ring: &mut UniformRing,
        group_view: &wgpu::TextureView,
        base_alpha_view: &wgpu::TextureView,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Result<(), &'static str> {
        let params = BlendParamsUniform {
            canvas_w,
            canvas_h,
            layer_w: canvas_w,
            layer_h: canvas_h,
            layer_left: 0,
            layer_top: 0,
            mode: BLEND_MODE_NORMAL,
            _pad0: 0,
        };
        self.encode_params_dispatch(
            device,
            queue,
            pass,
            resources,
            ring,
            &self.apply_base_alpha_mask_pipeline,
            "siv-jobs-psd-apply-base-alpha-mask",
            group_view,
            base_alpha_view,
            params,
            canvas_w,
            canvas_h,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn materialize_clip_group<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'a>,
        resources: &mut PsdJobResources,
        ring: &mut UniformRing,
        scratch: &mut ClipGroupScratch,
        canvas_w: u32,
        canvas_h: u32,
        base: &PsdLayerInput<'_>,
    ) -> Result<MaterializedClipGroup, &'static str> {
        if scratch.dirty {
            self.encode_clear_storage(
                device,
                queue,
                pass,
                resources,
                ring,
                &scratch.group_view,
                canvas_w,
                canvas_h,
            )?;
            self.encode_clear_storage(
                device,
                queue,
                pass,
                resources,
                ring,
                &scratch.base_alpha_view,
                canvas_w,
                canvas_h,
            )?;
        }
        if base.layer.width != 0 && base.layer.height != 0 {
            self.encode_blend_layer(
                device,
                queue,
                pass,
                resources,
                ring,
                &scratch.group_view,
                canvas_w,
                canvas_h,
                base,
                BLEND_MODE_NORMAL,
            )?;
            self.encode_capture_base_alpha(
                device,
                queue,
                pass,
                resources,
                ring,
                &scratch.base_alpha_view,
                canvas_w,
                canvas_h,
                base,
            )?;
        }
        scratch.dirty = true;
        Ok(MaterializedClipGroup {
            group_view: scratch.group_view.clone(),
            base_alpha_view: scratch.base_alpha_view.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_open_clip_group<'a>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pass: &mut wgpu::ComputePass<'a>,
        resources: &mut PsdJobResources,
        ring: &mut UniformRing,
        main_canvas_view: &wgpu::TextureView,
        canvas_w: u32,
        canvas_h: u32,
        open_base: Option<&PsdLayerInput<'_>>,
        materialized_group: Option<MaterializedClipGroup>,
    ) -> Result<(), &'static str> {
        let Some(base) = open_base else {
            return Ok(());
        };
        if let Some(group) = materialized_group {
            self.encode_apply_base_alpha_mask(
                device,
                queue,
                pass,
                resources,
                ring,
                &group.group_view,
                &group.base_alpha_view,
                canvas_w,
                canvas_h,
            )?;
            self.encode_blend_texture(
                device,
                queue,
                pass,
                resources,
                ring,
                main_canvas_view,
                &group.group_view,
                canvas_w,
                canvas_h,
                canvas_w,
                canvas_h,
                0,
                0,
                blend_mode_u32(&base.layer.blend),
            )?;
            return Ok(());
        }
        self.encode_blend_layer(
            device,
            queue,
            pass,
            resources,
            ring,
            main_canvas_view,
            canvas_w,
            canvas_h,
            base,
            blend_mode_u32(&base.layer.blend),
        )
    }

    /// Encode the whole layer stack, the premultiply pass and the copy into an
    /// `Rgba8UnormSrgb` output texture returned for registration as an SDR
    /// image. `canvas_view` is the uploaded straight RGBA8 initial canvas
    /// (storage texture); when `clear_canvas` is true it is cleared first.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        job: &PsdLayerBlendJob,
        canvas_view: &wgpu::TextureView,
        clear_canvas: bool,
        layers: &[PsdLayerInput<'_>],
    ) -> Result<wgpu::Texture, &'static str> {
        let canvas_w = job.width;
        let canvas_h = job.height;

        let (premul_tex, premul_view) = create_full_canvas_storage_texture(
            device,
            "siv-jobs-psd-premultiplied",
            canvas_w,
            canvas_h,
        );
        let output_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("siv-jobs-psd-output"),
            size: wgpu::Extent3d {
                width: canvas_w,
                height: canvas_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // Premultiplied sRGB-encoded bytes, drawn by the SDR pass.
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let mut resources = PsdJobResources::with_capacity(layers.len());
        let mut clip_scratch: Option<ClipGroupScratch> = None;
        let mut uniform_ring =
            UniformRing::with_slots(device, uniform_ring_slots_for_layers(layers.len()));

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("siv-jobs-psd-blend-pass"),
                timestamp_writes: None,
            });
            if clear_canvas {
                self.encode_clear_storage(
                    device,
                    queue,
                    &mut pass,
                    &mut resources,
                    &mut uniform_ring,
                    canvas_view,
                    canvas_w,
                    canvas_h,
                )?;
            }

            let mut open_base: Option<&PsdLayerInput<'_>> = None;
            let mut materialized_group: Option<MaterializedClipGroup> = None;

            for layer in layers {
                if layer.layer.clipping != 0 {
                    let Some(base) = open_base else {
                        continue;
                    };
                    if materialized_group.is_none() {
                        let scratch = ensure_clip_group_scratch(
                            device,
                            canvas_w,
                            canvas_h,
                            &mut clip_scratch,
                        );
                        materialized_group = Some(self.materialize_clip_group(
                            device,
                            queue,
                            &mut pass,
                            &mut resources,
                            &mut uniform_ring,
                            scratch,
                            canvas_w,
                            canvas_h,
                            base,
                        )?);
                    }
                    let Some(group) = materialized_group.as_ref() else {
                        return Err("clip_group_missing");
                    };
                    self.encode_blend_layer(
                        device,
                        queue,
                        &mut pass,
                        &mut resources,
                        &mut uniform_ring,
                        &group.group_view,
                        canvas_w,
                        canvas_h,
                        layer,
                        blend_mode_u32(&layer.layer.blend),
                    )?;
                    continue;
                }

                self.flush_open_clip_group(
                    device,
                    queue,
                    &mut pass,
                    &mut resources,
                    &mut uniform_ring,
                    canvas_view,
                    canvas_w,
                    canvas_h,
                    open_base.take(),
                    materialized_group.take(),
                )?;
                open_base = Some(layer);
            }

            self.flush_open_clip_group(
                device,
                queue,
                &mut pass,
                &mut resources,
                &mut uniform_ring,
                canvas_view,
                canvas_w,
                canvas_h,
                open_base.take(),
                materialized_group.take(),
            )?;

            // Straight canvas → premultiplied sRGB bytes (same rounding as
            // egui's ColorImage::from_rgba_unmultiplied).
            let premul_params = BlendParamsUniform {
                canvas_w,
                canvas_h,
                layer_w: canvas_w,
                layer_h: canvas_h,
                layer_left: 0,
                layer_top: 0,
                mode: BLEND_MODE_NORMAL,
                _pad0: 0,
            };
            self.encode_params_dispatch(
                device,
                queue,
                &mut pass,
                &mut resources,
                &mut uniform_ring,
                &self.premultiply_pipeline,
                "siv-jobs-psd-premultiply",
                &premul_view,
                canvas_view,
                premul_params,
                canvas_w,
                canvas_h,
            )?;
        }

        // Rgba8Unorm and Rgba8UnormSrgb are copy-compatible (differ only in
        // srgb-ness), so the premultiplied bytes can be copied straight into the
        // sRGB-format texture the SDR render pass samples.
        encoder.copy_texture_to_texture(
            premul_tex.as_image_copy(),
            output_tex.as_image_copy(),
            wgpu::Extent3d {
                width: canvas_w,
                height: canvas_h,
                depth_or_array_layers: 1,
            },
        );
        Ok(output_tex)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separable_mode_constants_match_upstream() {
        // Same mapping as crates/siv-core/src/psb_blend_gpu_shaders.rs.
        assert_eq!(blend_mode_u32(b"norm"), 0);
        assert_eq!(blend_mode_u32(b"scrn"), 1);
        assert_eq!(blend_mode_u32(b"lddg"), 2);
        assert_eq!(blend_mode_u32(b"mul "), 3);
        assert_eq!(blend_mode_u32(b"over"), 4);
        assert_eq!(blend_mode_u32(b"sLit"), 5);
        assert_eq!(blend_mode_u32(b"hLit"), 6);
        assert_eq!(blend_mode_u32(b"dark"), 7);
        assert_eq!(blend_mode_u32(b"idiv"), 8);
        assert_eq!(blend_mode_u32(b"lbrn"), 9);
        assert_eq!(blend_mode_u32(b"lite"), 10);
        assert_eq!(blend_mode_u32(b"div "), 11);
        assert_eq!(blend_mode_u32(b"vLit"), 12);
        assert_eq!(blend_mode_u32(b"lLit"), 13);
        assert_eq!(blend_mode_u32(b"pLit"), 14);
        assert_eq!(blend_mode_u32(b"hMix"), 15);
        assert_eq!(blend_mode_u32(b"diff"), 16);
        assert_eq!(blend_mode_u32(b"excl"), 17);
        assert_eq!(blend_mode_u32(b"subt"), 18);
        assert_eq!(blend_mode_u32(b"fdiv"), 19);
    }

    #[test]
    fn nonseparable_modes_map_to_added_entry_points() {
        assert_eq!(blend_mode_u32(b"hue "), BLEND_MODE_HUE);
        assert_eq!(blend_mode_u32(b"sat "), BLEND_MODE_SATURATION);
        assert_eq!(blend_mode_u32(b"colr"), BLEND_MODE_COLOR);
        assert_eq!(blend_mode_u32(b"lum "), BLEND_MODE_LUMINOSITY);
        assert_eq!(blend_mode_u32(b"dkCl"), BLEND_MODE_DARKER_COLOR);
        assert_eq!(blend_mode_u32(b"lgCl"), BLEND_MODE_LIGHTER_COLOR);
        // Pass-through / dissolve / unknown keys are Normal, like the CPU path.
        assert_eq!(blend_mode_u32(b"pass"), BLEND_MODE_NORMAL);
        assert_eq!(blend_mode_u32(b"diss"), BLEND_MODE_NORMAL);
        assert_eq!(blend_mode_u32(b"????"), BLEND_MODE_NORMAL);
        assert_eq!(blend_mode_u32(b"    "), BLEND_MODE_NORMAL);
    }

    #[test]
    fn every_mode_has_a_distinct_shader_entry_point() {
        assert_eq!(BLEND_ENTRY_POINTS.len(), BLEND_MODE_COUNT);
        let mut names: Vec<&str> = BLEND_ENTRY_POINTS.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), BLEND_MODE_COUNT);
        let shader = include_str!("psd_blend.wgsl");
        for entry in BLEND_ENTRY_POINTS {
            assert!(
                shader.contains(&format!("fn {entry}(")),
                "psd_blend.wgsl is missing {entry}"
            );
        }
        assert!(shader.contains("fn cs_premultiply("));
        assert!(shader.contains("fn cs_capture_base_alpha("));
        assert!(shader.contains("fn cs_apply_base_alpha_mask("));
        assert!(shader.contains("fn cs_clear_storage("));
        // Constants fit the pipeline table (20 separable + 6 non-separable).
        assert_eq!(BLEND_MODE_DIVIDE as usize, 19);
        assert_eq!(BLEND_MODE_HUE as usize, 20);
        assert_eq!(BLEND_MODE_LIGHTER_COLOR as usize, BLEND_MODE_COUNT - 1);
    }

    #[test]
    fn blend_params_layout_and_ring_planning() {
        assert_eq!(
            std::mem::size_of::<BlendParamsUniform>() as u64,
            BLEND_PARAMS_BYTES
        );
        let p = BlendParamsUniform {
            canvas_w: 100,
            canvas_h: 50,
            layer_w: 10,
            layer_h: 5,
            layer_left: -3,
            layer_top: 7,
            mode: BLEND_MODE_MULTIPLY,
            _pad0: 0,
        };
        let bytes = bytemuck::bytes_of(&p);
        assert_eq!(bytes.len(), 32);
        assert_eq!(&bytes[0..4], &100u32.to_le_bytes());
        assert_eq!(&bytes[16..20], &(-3i32).to_le_bytes());
        assert_eq!(&bytes[20..24], &7i32.to_le_bytes());
        assert_eq!(&bytes[24..28], &BLEND_MODE_MULTIPLY.to_le_bytes());
        // Ring planning: 8 slots per layer + at least the floor + premultiply reserve.
        let s = uniform_ring_slots_for_layers(0);
        assert!(s >= UNIFORM_RING_MIN_SLOTS + 8);
        assert_eq!(uniform_ring_slots_for_layers(10), 10 * 8 + 16 + 8);
        assert!(uniform_ring_slots_for_layers(usize::MAX) >= u32::MAX - 1);
    }
}

struct PsdJobResources {
    bind_groups: Vec<wgpu::BindGroup>,
    _textures: Vec<wgpu::Texture>,
}

impl PsdJobResources {
    fn with_capacity(layer_count: usize) -> Self {
        Self {
            bind_groups: Vec::with_capacity(layer_count.saturating_mul(2)),
            _textures: Vec::new(),
        }
    }
}

/// Document-scoped scratch for clipping groups. Sequential groups reuse the same
/// pair of full-canvas textures (O(1) VRAM); `dirty` forces a clear before the
/// next materialize.
struct ClipGroupScratch {
    _group_texture: wgpu::Texture,
    group_view: wgpu::TextureView,
    _base_alpha_texture: wgpu::Texture,
    base_alpha_view: wgpu::TextureView,
    dirty: bool,
}

/// Soft handle while a clip group is open; textures live in `ClipGroupScratch`.
struct MaterializedClipGroup {
    group_view: wgpu::TextureView,
    base_alpha_view: wgpu::TextureView,
}

fn ensure_clip_group_scratch<'a>(
    device: &wgpu::Device,
    canvas_w: u32,
    canvas_h: u32,
    slot: &'a mut Option<ClipGroupScratch>,
) -> &'a mut ClipGroupScratch {
    slot.get_or_insert_with(|| {
        let (group_texture, group_view) = create_full_canvas_storage_texture(
            device,
            "siv-jobs-psd-clip-group",
            canvas_w,
            canvas_h,
        );
        let (base_alpha_texture, base_alpha_view) = create_full_canvas_storage_texture(
            device,
            "siv-jobs-psd-clip-base-alpha",
            canvas_w,
            canvas_h,
        );
        ClipGroupScratch {
            _group_texture: group_texture,
            group_view,
            _base_alpha_texture: base_alpha_texture,
            base_alpha_view,
            dirty: false,
        }
    })
}

fn create_full_canvas_storage_texture(
    device: &wgpu::Device,
    label: &'static str,
    canvas_w: u32,
    canvas_h: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: canvas_w,
            height: canvas_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}
