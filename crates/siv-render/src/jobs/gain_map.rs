// SPDX-License-Identifier: GPL-3.0-only
//! ISO 21496-1 / Ultra HDR JPEG gain-map compose job.
//!
//! Adapted from upstream `src/hdr/jpeg_compose_gpu.rs`
//! (`JPEG_GAIN_COMPOSE_SHADER` / `encode_compose_compute_pass`): baseline SDR
//! texture + gain-map texture + 128-byte settings uniform → linear
//! `Rgba32Float` HDR storage texture, registered as an HDR plane.

use nsh_gpu::wgpu;

use crate::bridge::GainMapComposeJob;

/// Must match the `@workgroup_size(16, 16, 1)` in `gain_map_compose.wgsl`.
pub(crate) const COMPOSE_WORKGROUP_SIZE: u32 = 16;

/// Must match `JpegGainMapComposeSettings` in `gain_map_compose.wgsl`
/// (128 bytes, fields in upstream order).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GainMapComposeUniform {
    pub gain_map_min: [f32; 3],
    pub _pad0: f32,
    pub gain_map_max: [f32; 3],
    pub _pad1: f32,
    pub gamma: [f32; 3],
    pub _pad2: f32,
    pub offset_sdr: [f32; 3],
    pub _pad3: f32,
    pub offset_hdr: [f32; 3],
    pub gain_weight: f32,
    pub gain_width: u32,
    pub gain_height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub tile_origin_x: u32,
    pub tile_origin_y: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub orientation: u32,
    pub _pad4: u32,
    pub _pad5: u32,
    pub _pad6: u32,
}

const _: () = assert!(std::mem::size_of::<GainMapComposeUniform>() == 128);

impl GainMapComposeUniform {
    /// Pack a full-frame compose job into the shader uniform (upstream
    /// `compose_uniform_fields`: no tile origin/orientation).
    pub fn from_job(job: &GainMapComposeJob) -> Self {
        Self {
            gain_map_min: job.gain_map_min,
            _pad0: 0.0,
            gain_map_max: job.gain_map_max,
            _pad1: 0.0,
            gamma: job.gamma,
            _pad2: 0.0,
            offset_sdr: job.offset_sdr,
            _pad3: 0.0,
            offset_hdr: job.offset_hdr,
            gain_weight: job.gain_weight(),
            gain_width: job.gain_width,
            gain_height: job.gain_height,
            physical_width: job.width,
            physical_height: job.height,
            tile_origin_x: 0,
            tile_origin_y: 0,
            tile_width: 0,
            tile_height: 0,
            orientation: 0,
            _pad4: 0,
            _pad5: 0,
            _pad6: 0,
        }
    }
}

/// Compute pipelines, bind layout and uniform buffer for gain-map compose.
pub(crate) struct GainMapComposeGpu {
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    tile_pipeline: wgpu::ComputePipeline,
    uniform_buf: wgpu::Buffer,
}

impl GainMapComposeGpu {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("siv-jobs-gain-map-compose"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "gain_map_compose.wgsl"
            ))),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("siv-jobs-gain-map-compose-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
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
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba32Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("siv-jobs-gain-map-compose-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("siv-jobs-gain-map-compose-pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("cs_compose_jpeg_gain"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let tile_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("siv-jobs-gain-map-compose-tile-pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("cs_compose_jpeg_gain_tile"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-jobs-gain-map-compose-uniform"),
            size: std::mem::size_of::<GainMapComposeUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            bind_group_layout,
            pipeline,
            tile_pipeline,
            uniform_buf,
        }
    }

    /// Encode the full-frame compose pass into `encoder` and return the
    /// output `Rgba32Float` texture (linear scene-referred HDR).
    pub fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        job: &GainMapComposeJob,
        sdr_view: &wgpu::TextureView,
        gain_view: &wgpu::TextureView,
    ) -> wgpu::Texture {
        let uniform = GainMapComposeUniform::from_job(job);
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniform));

        let output_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("siv-jobs-gain-map-compose-output"),
            size: wgpu::Extent3d {
                width: job.width,
                height: job.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let output_view = output_tex.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("siv-jobs-gain-map-compose-bind"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(sdr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(gain_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&output_view),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("siv-jobs-gain-map-compose-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(
                job.width.div_ceil(COMPOSE_WORKGROUP_SIZE),
                job.height.div_ceil(COMPOSE_WORKGROUP_SIZE),
                1,
            );
        }
        // Keep the tile pipeline alive for parity with upstream (the full-frame
        // entry above is what this job uses).
        let _ = &self.tile_pipeline;
        output_tex
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn sample_job() -> GainMapComposeJob {
        GainMapComposeJob::new(
            3,
            4,
            2,
            Arc::from(vec![128u8; 32]),
            2,
            1,
            Arc::from(vec![255u8; 8]),
        )
        .with_gain_map_min([0.0, -1.0, 0.25])
        .with_gain_map_max([2.0, 3.0, 4.25])
        .with_gamma([1.0, 1.5, 2.0])
        .with_offset_sdr([1.0 / 64.0, 0.0, 0.5])
        .with_offset_hdr([0.0, 1.0 / 32.0, 0.0])
        .with_hdr_capacity(1.0, 4.0)
        .with_target_hdr_capacity(2.0)
    }

    #[test]
    fn uniform_packs_metadata_and_computed_gain_weight() {
        let job = sample_job();
        let u = GainMapComposeUniform::from_job(&job);
        assert_eq!(u.gain_map_min, [0.0, -1.0, 0.25]);
        assert_eq!(u.gain_map_max, [2.0, 3.0, 4.25]);
        assert_eq!(u.gamma, [1.0, 1.5, 2.0]);
        assert_eq!(u.offset_sdr, [1.0 / 64.0, 0.0, 0.5]);
        assert_eq!(u.offset_hdr, [0.0, 1.0 / 32.0, 0.0]);
        // log2(1)=0, log2(4)=2, log2(2)=1 -> weight 0.5.
        assert!((u.gain_weight - 0.5).abs() < 1e-6);
        assert_eq!(u.gain_width, 2);
        assert_eq!(u.gain_height, 1);
        assert_eq!(u.physical_width, 4);
        assert_eq!(u.physical_height, 2);
        assert_eq!(u.tile_origin_x, 0);
        assert_eq!(u.tile_origin_y, 0);
        assert_eq!(u.tile_width, 0);
        assert_eq!(u.tile_height, 0);
        assert_eq!(u.orientation, 0);
        assert_eq!(u._pad0, 0.0);
        assert_eq!(u._pad6, 0);
        let bytes = bytemuck::bytes_of(&u);
        assert_eq!(bytes.len(), 128);
        // gain_width/gain_height start at byte 80 after the five vec4 slots.
        assert_eq!(&bytes[80..84], &2u32.to_le_bytes());
        assert_eq!(&bytes[84..88], &1u32.to_le_bytes());
        assert_eq!(&bytes[88..92], &4u32.to_le_bytes());
        assert_eq!(&bytes[92..96], &2u32.to_le_bytes());
    }

    #[test]
    fn gain_weight_interpolates_capacity_log2() {
        // Unchanged capacity range -> 0 (no boost).
        assert_eq!(
            GainMapComposeJob::new(
                1,
                1,
                1,
                Arc::from(vec![0u8; 4]),
                1,
                1,
                Arc::from(vec![0u8; 4])
            )
            .gain_weight(),
            0.0
        );
        // Target below min clamps to 0, above max clamps to 1.
        assert_eq!(crate::bridge::gain_map_weight(1.0, 4.0, 0.5), 0.0);
        assert_eq!(crate::bridge::gain_map_weight(1.0, 4.0, 16.0), 1.0);
        // Descending capacity range gives a negative weight (alt < base).
        assert_eq!(crate::bridge::gain_map_weight(4.0, 1.0, 2.0), -0.5);
        // Non-finite / non-positive capacities never panic.
        let w = crate::bridge::gain_map_weight(0.0, f32::NAN, -1.0);
        assert!(w.is_finite());
    }

    #[test]
    fn shader_has_compose_entry_points() {
        let src = include_str!("gain_map_compose.wgsl");
        assert!(src.contains("fn cs_compose_jpeg_gain("));
        assert!(src.contains("fn cs_compose_jpeg_gain_tile("));
        assert!(src.contains("fn recover_hdr_rgb("));
        assert!(src.contains("fn srgb_to_linear("));
        assert_eq!(COMPOSE_WORKGROUP_SIZE, 16);
    }
}
