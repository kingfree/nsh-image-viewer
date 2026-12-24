// SPDX-License-Identifier: GPL-3.0-only
//! GPU RAW demosaic job: two-pass PPG demosaic + LibRaw colour step.
//!
//! Adapted from upstream `src/hdr/raw_demosaic_gpu.rs`
//! (`RAW_DEMOSAIC_COMPUTE_SHADER` / `encode_raw_demosaic_compute_pass`).
//! Pass 1 writes the interpolated green plane (`R32Float` storage texture);
//! pass 2 interpolates R/B, applies `rgb_cam`, clips and scales into a
//! scene-linear `Rgba32Float` texture that is registered as an HDR plane.

use nsh_gpu::wgpu;

use crate::bridge::RawDemosaicJob;

/// Must match `WG_SIZE` in `raw_demosaic.wgsl`.
pub(crate) const RAW_DEMOSAIC_WORKGROUP_SIZE: u32 = 16;

/// Must match `DemosaicUniforms` in `raw_demosaic.wgsl` (128 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct RawDemosaicUniform {
    pub width: u32,
    pub height: u32,
    pub _pad0: u32,
    pub _pad1: u32,
    pub black_level: [f32; 4],
    pub cfa_scale: [f32; 4],
    pub bayer_pattern: [u32; 4],
    pub rgb_cam0: [f32; 4],
    pub rgb_cam1: [f32; 4],
    pub rgb_cam2: [f32; 4],
    pub scene_color_scale: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<RawDemosaicUniform>() == 128);

impl RawDemosaicUniform {
    /// Pack a job into the shader uniform (same packing as upstream
    /// `RawDemosaicUniform::new`: `scene_color_scale / 65535`).
    pub fn from_job(job: &RawDemosaicJob) -> Self {
        let output_scale = 1.0 / 65535.0;
        Self {
            width: job.width,
            height: job.height,
            _pad0: 0,
            _pad1: 0,
            black_level: job.black_level,
            cfa_scale: job.cfa_scale,
            bayer_pattern: job.bayer_pattern,
            rgb_cam0: job.rgb_cam[0..4].try_into().expect("rgb_cam row 0"),
            rgb_cam1: job.rgb_cam[4..8].try_into().expect("rgb_cam row 1"),
            rgb_cam2: job.rgb_cam[8..12].try_into().expect("rgb_cam row 2"),
            scene_color_scale: [
                job.scene_color_scale[0] * output_scale,
                job.scene_color_scale[1] * output_scale,
                job.scene_color_scale[2] * output_scale,
                0.0,
            ],
        }
    }
}

/// Compute pipelines, layouts and uniform buffer for the RAW demosaic job.
/// Every resource is created in `GpuRenderer::prepare` (one per device).
pub(crate) struct RawDemosaicGpu {
    green_bind_group_layout: wgpu::BindGroupLayout,
    rgb_bind_group_layout: wgpu::BindGroupLayout,
    green_pipeline: wgpu::ComputePipeline,
    rgb_pipeline: wgpu::ComputePipeline,
    uniform_buf: wgpu::Buffer,
}

impl RawDemosaicGpu {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("siv-jobs-raw-demosaic"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "raw_demosaic.wgsl"
            ))),
        });
        let green_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("siv-jobs-raw-demosaic-green-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            sample_type: wgpu::TextureSampleType::Uint,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: wgpu::TextureFormat::R32Float,
                            view_dimension: wgpu::TextureViewDimension::D2,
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
        let rgb_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("siv-jobs-raw-demosaic-rgb-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            sample_type: wgpu::TextureSampleType::Uint,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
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
        let green_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("siv-jobs-raw-demosaic-green-pipeline-layout"),
                bind_group_layouts: &[Some(&green_bind_group_layout)],
                immediate_size: 0,
            });
        let rgb_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("siv-jobs-raw-demosaic-rgb-pipeline-layout"),
            bind_group_layouts: &[Some(&rgb_bind_group_layout)],
            immediate_size: 0,
        });
        let green_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("siv-jobs-raw-demosaic-green-pipeline"),
            layout: Some(&green_pipeline_layout),
            module: &shader,
            entry_point: Some("cs_ppg_green"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let rgb_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("siv-jobs-raw-demosaic-rgb-pipeline"),
            layout: Some(&rgb_pipeline_layout),
            module: &shader,
            entry_point: Some("cs_ppg_rgb"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-jobs-raw-demosaic-uniforms"),
            size: std::mem::size_of::<RawDemosaicUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            green_bind_group_layout,
            rgb_bind_group_layout,
            green_pipeline,
            rgb_pipeline,
            uniform_buf,
        }
    }

    /// Encode both compute passes into `encoder` and return the output
    /// `Rgba32Float` texture (usage: storage + sampled + copy source).
    pub fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        job: &RawDemosaicJob,
        raw_view: &wgpu::TextureView,
    ) -> wgpu::Texture {
        let uniform = RawDemosaicUniform::from_job(job);
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniform));

        let green_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("siv-jobs-raw-demosaic-green-plane"),
            size: wgpu::Extent3d {
                width: job.width,
                height: job.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let green_view = green_tex.create_view(&Default::default());

        let output_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("siv-jobs-raw-demosaic-output"),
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

        let green_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("siv-jobs-raw-demosaic-green-bind"),
            layout: &self.green_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(raw_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&green_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&output_view),
                },
            ],
        });
        let rgb_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("siv-jobs-raw-demosaic-rgb-bind"),
            layout: &self.rgb_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(raw_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&green_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&output_view),
                },
            ],
        });

        let workgroups_x = job.width.div_ceil(RAW_DEMOSAIC_WORKGROUP_SIZE);
        let workgroups_y = job.height.div_ceil(RAW_DEMOSAIC_WORKGROUP_SIZE);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("siv-jobs-raw-demosaic-green-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.green_pipeline);
            pass.set_bind_group(0, &green_bind, &[]);
            pass.dispatch_workgroups(workgroups_x, workgroups_y, 1);
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("siv-jobs-raw-demosaic-rgb-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.rgb_pipeline);
            pass.set_bind_group(0, &rgb_bind, &[]);
            pass.dispatch_workgroups(workgroups_x, workgroups_y, 1);
        }
        output_tex
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn uniform_packing_matches_shader_layout() {
        let job = RawDemosaicJob::new(9, 6, 5, Arc::from(vec![100u16; 30]))
            .with_black_level([1.0, 2.0, 3.0, 4.0])
            .with_cfa_scale([1.5, 1.25, 0.5, 0.75])
            .with_bayer_pattern([1, 0, 2, 3])
            .with_rgb_cam([
                0.5, 0.25, 0.125, 7.0, // 4th column ignored by the shader
                0.1, 0.2, 0.3, 0.0, 0.9, 0.8, 0.7, 0.0,
            ])
            .with_scene_color_scale([65535.0, 32767.5, 1.0]);
        let u = RawDemosaicUniform::from_job(&job);
        assert_eq!(u.width, 6);
        assert_eq!(u.height, 5);
        assert_eq!(u._pad0, 0);
        assert_eq!(u._pad1, 0);
        assert_eq!(u.black_level, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(u.cfa_scale, [1.5, 1.25, 0.5, 0.75]);
        assert_eq!(u.bayer_pattern, [1, 0, 2, 3]);
        assert_eq!(u.rgb_cam0, [0.5, 0.25, 0.125, 7.0]);
        assert_eq!(u.rgb_cam1, [0.1, 0.2, 0.3, 0.0]);
        assert_eq!(u.rgb_cam2, [0.9, 0.8, 0.7, 0.0]);
        // scene_color_scale is divided by RAW16_MAX (65535) like upstream.
        assert_eq!(u.scene_color_scale[0], 1.0);
        assert!((u.scene_color_scale[1] - 0.5).abs() < 1e-6);
        assert!((u.scene_color_scale[2] - 1.0 / 65535.0).abs() < 1e-9);
        assert_eq!(u.scene_color_scale[3], 0.0);
        let bytes = bytemuck::bytes_of(&u);
        assert_eq!(bytes.len(), 128);
        // width/height are the first two little-endian u32 words.
        assert_eq!(&bytes[0..4], &6u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &5u32.to_le_bytes());
    }

    #[test]
    fn default_job_is_identity_rggb() {
        let job = RawDemosaicJob::new(1, 2, 2, Arc::from(vec![0u16; 4]));
        assert_eq!(job.bayer_pattern, [0, 1, 1, 2]);
        assert_eq!(job.rgb_cam[0], 1.0);
        assert_eq!(job.rgb_cam[5], 1.0);
        assert_eq!(job.rgb_cam[10], 1.0);
        assert_eq!(job.scene_color_scale, [1.0, 1.0, 1.0]);
        let u = RawDemosaicUniform::from_job(&job);
        assert_eq!(u.rgb_cam0, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(u.rgb_cam1, [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(u.rgb_cam2, [0.0, 0.0, 1.0, 0.0]);
        assert!(
            u.scene_color_scale[..3]
                .iter()
                .all(|&v| (v - 1.0 / 65535.0).abs() < 1e-9)
        );
    }

    #[test]
    fn shader_has_both_ppg_entry_points_and_workgroup_matches() {
        let src = include_str!("raw_demosaic.wgsl");
        assert!(src.contains("fn cs_ppg_green("));
        assert!(src.contains("fn cs_ppg_rgb("));
        assert!(src.contains(&format!("@workgroup_size(WG_SIZE, WG_SIZE, 1)")));
        assert_eq!(RAW_DEMOSAIC_WORKGROUP_SIZE, 16);
    }
}
