// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: CPU reference/calibration helpers extracted verbatim from upstream
//! `src/hdr/raw_demosaic_gpu.rs` (lines 779-1237) so siv-core stays wgpu-free.
//! The wgpu PPG compute pipeline (`create_raw_demosaic_compute_resources`,
//! `encode_raw_demosaic_compute_pass`) is ported to siv-render.

use crate::hdr::types::RawGpuSource;

/// Workgroup size of the upstream RAW demosaic compute pipeline (also used by the
/// app to gate `GPU_DEMOSAIC_SUPPORTED` on device limits).
pub const RAW_DEMOSAIC_WORKGROUP_SIZE: u32 = 16;

// Extracted from upstream RAW16_MAX in `raw_demosaic_gpu.rs`.
const RAW16_MAX: f32 = 65535.0;

fn cpu_ppg_helpers(source: &RawGpuSource) -> impl Fn(i32, i32) -> f32 + '_ {
    let w = source.width as usize;
    let raw = source.raw_pixels.as_slice();
    let color_at = |col: i32, row: i32| -> u32 {
        let x = col.rem_euclid(2);
        let y = row.rem_euclid(2);
        source.bayer_pattern[(y * 2 + x) as usize]
    };
    move |col: i32, row: i32| -> f32 {
        let mut x = col;
        if x < 0 {
            x = -x;
        }
        if x >= source.width as i32 {
            let w_minus_1 = source.width as i32 - 1;
            let diff = x - w_minus_1;
            x = w_minus_1 - diff;
        }
        let mut y = row;
        if y < 0 {
            y = -y;
        }
        if y >= source.height as i32 {
            let h_minus_1 = source.height as i32 - 1;
            let diff = y - h_minus_1;
            y = h_minus_1 - diff;
        }
        x = x.clamp(0, source.width as i32 - 1);
        y = y.clamp(0, source.height as i32 - 1);
        let raw_val = raw[y as usize * w + x as usize] as f32;
        let ch = color_at(x, y) as usize;
        let black = source.black_level[ch];
        let scale = source.cfa_scale[ch];
        (raw_val - black).max(0.0) * scale
    }
}

fn cpu_fc(source: &RawGpuSource, col: i32, row: i32) -> u32 {
    let x = col.rem_euclid(2);
    let y = row.rem_euclid(2);
    source.bayer_pattern[(y * 2 + x) as usize]
}

fn cpu_read_green_plane(
    source: &RawGpuSource,
    read_cfa: &impl Fn(i32, i32) -> f32,
    col: i32,
    row: i32,
) -> f32 {
    let fc = cpu_fc(source, col, row);
    if fc == 1 || fc == 3 {
        return read_cfa(col, row);
    }
    0.0
}

fn cpu_ppg_green_at(
    source: &RawGpuSource,
    read_cfa: &impl Fn(i32, i32) -> f32,
    col: i32,
    row: i32,
) -> f32 {
    let read_gp = |c: i32, r: i32| cpu_read_green_plane(source, read_cfa, c, r);
    let x = read_cfa(col, row);
    let h_guess = (read_gp(col - 1, row) + x + read_gp(col + 1, row)) * 2.0
        - read_cfa(col - 2, row)
        - read_cfa(col + 2, row);
    let h_diff = ((read_cfa(col - 2, row) - x).abs()
        + (read_cfa(col + 2, row) - x).abs()
        + (read_gp(col - 1, row) - read_gp(col + 1, row)).abs())
        * 3.0
        + ((read_gp(col + 3, row) - read_gp(col + 1, row)).abs()
            + (read_gp(col - 3, row) - read_gp(col - 1, row)).abs())
            * 2.0;
    let v_guess = (read_gp(col, row - 1) + x + read_gp(col, row + 1)) * 2.0
        - read_cfa(col, row - 2)
        - read_cfa(col, row + 2);
    let v_diff = ((read_cfa(col, row - 2) - x).abs()
        + (read_cfa(col, row + 2) - x).abs()
        + (read_gp(col, row - 1) - read_gp(col, row + 1)).abs())
        * 3.0
        + ((read_gp(col, row + 3) - read_gp(col, row + 1)).abs()
            + (read_gp(col, row - 3) - read_gp(col, row - 1)).abs())
            * 2.0;
    if h_diff > v_diff {
        let lo = read_gp(col, row + 1);
        let hi = read_gp(col, row - 1);
        return (v_guess / 4.0).clamp(lo.min(hi), lo.max(hi));
    }
    let lo = read_gp(col + 1, row);
    let hi = read_gp(col - 1, row);
    (h_guess / 4.0).clamp(lo.min(hi), lo.max(hi))
}

fn cpu_build_green_plane(source: &RawGpuSource, read_cfa: &impl Fn(i32, i32) -> f32) -> Vec<f32> {
    let w = source.width as usize;
    let h = source.height as usize;
    let mut plane = vec![0.0f32; w * h];
    for row in 0..source.height as i32 {
        for col in 0..source.width as i32 {
            let fc = cpu_fc(source, col, row);
            let green = if fc == 1 || fc == 3 {
                read_cfa(col, row)
            } else {
                cpu_ppg_green_at(source, read_cfa, col, row)
            };
            plane[row as usize * w + col as usize] = green;
        }
    }
    plane
}

fn cpu_read_green_stored(plane: &[f32], source: &RawGpuSource, col: i32, row: i32) -> f32 {
    let w = source.width as usize;
    let x = col.clamp(0, source.width as i32 - 1) as usize;
    let y = row.clamp(0, source.height as i32 - 1) as usize;
    plane[y * w + x]
}

fn cpu_read_channel_stored(
    source: &RawGpuSource,
    read_cfa: &impl Fn(i32, i32) -> f32,
    green_plane: &[f32],
    rb_plane: &[(f32, f32)],
    col: i32,
    row: i32,
    ch: u32,
) -> f32 {
    let fc = cpu_fc(source, col, row);
    if fc == ch {
        return read_cfa(col, row);
    }
    if ch == 1 {
        return cpu_read_green_stored(green_plane, source, col, row);
    }
    if fc == 1 || fc == 3 {
        let w = source.width as usize;
        let x = col.clamp(0, source.width as i32 - 1) as usize;
        let y = row.clamp(0, source.height as i32 - 1) as usize;
        let (r, b) = rb_plane[y * w + x];
        if ch == 0 {
            return r;
        }
        if ch == 2 {
            return b;
        }
    }
    0.0
}

fn cpu_build_rb_at_green_plane(
    source: &RawGpuSource,
    read_cfa: &impl Fn(i32, i32) -> f32,
    green_plane: &[f32],
) -> Vec<(f32, f32)> {
    let w = source.width as usize;
    let h = source.height as usize;
    let mut plane = vec![(0.0f32, 0.0f32); w * h];
    for row in 0..source.height as i32 {
        for col in 0..source.width as i32 {
            let fc = cpu_fc(source, col, row);
            if fc != 1 && fc != 3 {
                continue;
            }
            let green = cpu_read_green_stored(green_plane, source, col, row);
            let rgb = cpu_ppg_green_site_rgb(source, read_cfa, green_plane, col, row, green);
            plane[row as usize * w + col as usize] = (rgb[0], rgb[2]);
        }
    }
    plane
}

fn cpu_ppg_green_site_rgb(
    source: &RawGpuSource,
    read_cfa: &impl Fn(i32, i32) -> f32,
    green_plane: &[f32],
    col: i32,
    row: i32,
    green: f32,
) -> [f32; 3] {
    let mut rgb = [0.0f32, green, 0.0];
    let mut c = cpu_fc(source, col + 1, row);
    let mut v = (cpu_read_channel_stored(source, read_cfa, green_plane, &[], col - 1, row, c)
        + cpu_read_channel_stored(source, read_cfa, green_plane, &[], col + 1, row, c)
        + 2.0 * green
        - cpu_read_channel_stored(source, read_cfa, green_plane, &[], col - 1, row, 1)
        - cpu_read_channel_stored(source, read_cfa, green_plane, &[], col + 1, row, 1))
        * 0.5;
    if c == 0 {
        rgb[0] = v;
    } else {
        rgb[2] = v;
    }
    c = 2 - c;
    v = (cpu_read_channel_stored(source, read_cfa, green_plane, &[], col, row - 1, c)
        + cpu_read_channel_stored(source, read_cfa, green_plane, &[], col, row + 1, c)
        + 2.0 * green
        - cpu_read_channel_stored(source, read_cfa, green_plane, &[], col, row - 1, 1)
        - cpu_read_channel_stored(source, read_cfa, green_plane, &[], col, row + 1, 1))
        * 0.5;
    if c == 0 {
        rgb[0] = v;
    } else {
        rgb[2] = v;
    }
    rgb
}

#[derive(Clone, Copy)]
struct PpgChromaSample {
    col: i32,
    row: i32,
    fc: u32,
    green: f32,
}

fn cpu_ppg_chroma_at_rb(
    source: &RawGpuSource,
    read_cfa: &impl Fn(i32, i32) -> f32,
    green_plane: &[f32],
    rb_plane: &[(f32, f32)],
    sample: PpgChromaSample,
) -> f32 {
    let PpgChromaSample {
        col,
        row,
        fc,
        green,
    } = sample;
    let c = 2 - fc;
    let nd_c =
        cpu_read_channel_stored(source, read_cfa, green_plane, rb_plane, col - 1, row - 1, c);
    let pd_c =
        cpu_read_channel_stored(source, read_cfa, green_plane, rb_plane, col + 1, row + 1, c);
    let nd_g =
        cpu_read_channel_stored(source, read_cfa, green_plane, rb_plane, col - 1, row - 1, 1);
    let pd_g =
        cpu_read_channel_stored(source, read_cfa, green_plane, rb_plane, col + 1, row + 1, 1);
    let diff0 = (nd_c - pd_c).abs() + (nd_g - green).abs() + (pd_g - green).abs();
    let guess0 = nd_c + pd_c + 2.0 * green - nd_g - pd_g;

    let nw_c =
        cpu_read_channel_stored(source, read_cfa, green_plane, rb_plane, col + 1, row - 1, c);
    let se_c =
        cpu_read_channel_stored(source, read_cfa, green_plane, rb_plane, col - 1, row + 1, c);
    let nw_g =
        cpu_read_channel_stored(source, read_cfa, green_plane, rb_plane, col + 1, row - 1, 1);
    let se_g =
        cpu_read_channel_stored(source, read_cfa, green_plane, rb_plane, col - 1, row + 1, 1);
    let diff1 = (nw_c - se_c).abs() + (nw_g - green).abs() + (se_g - green).abs();
    let guess1 = nw_c + se_c + 2.0 * green - nw_g - se_g;

    if diff0 != diff1 {
        if diff0 > diff1 {
            return guess1 * 0.5;
        }
        return guess0 * 0.5;
    }
    (guess0 + guess1) * 0.25
}

fn cpu_ppg_camera_rgb_at(
    source: &RawGpuSource,
    read_cfa: &impl Fn(i32, i32) -> f32,
    green_plane: &[f32],
    rb_plane: &[(f32, f32)],
    col: i32,
    row: i32,
) -> [f32; 3] {
    let fc = cpu_fc(source, col, row);
    let green = cpu_read_green_stored(green_plane, source, col, row);
    if fc == 0 {
        [
            read_cfa(col, row),
            green,
            cpu_ppg_chroma_at_rb(
                source,
                read_cfa,
                green_plane,
                rb_plane,
                PpgChromaSample {
                    col,
                    row,
                    fc,
                    green,
                },
            ),
        ]
    } else if fc == 2 {
        [
            cpu_ppg_chroma_at_rb(
                source,
                read_cfa,
                green_plane,
                rb_plane,
                PpgChromaSample {
                    col,
                    row,
                    fc,
                    green,
                },
            ),
            green,
            read_cfa(col, row),
        ]
    } else {
        let w = source.width as usize;
        let (r, b) = rb_plane[row as usize * w + col as usize];
        [r, green, b]
    }
}

#[cfg(test)]
#[cfg(test)]
pub(crate) fn cpu_demosaic_ppg_camera_counts(source: &RawGpuSource) -> Vec<f32> {
    let w = source.width as usize;
    let read_cfa = cpu_ppg_helpers(source);
    let green_plane = cpu_build_green_plane(source, &read_cfa);
    let rb_plane = cpu_build_rb_at_green_plane(source, &read_cfa, &green_plane);
    let mut out = vec![0.0f32; w * source.height as usize * 3];
    for row in 0..source.height as i32 {
        for col in 0..source.width as i32 {
            let rgb = cpu_ppg_camera_rgb_at(source, &read_cfa, &green_plane, &rb_plane, col, row);
            let i = (row as usize * w + col as usize) * 3;
            out[i..i + 3].copy_from_slice(&rgb);
        }
    }
    out
}

/// CPU mirror of the GPU PPG demosaic + LibRaw color path (tests / calibration).
pub(crate) fn cpu_demosaic_ppg_scene_linear(source: &RawGpuSource) -> Vec<f32> {
    let w = source.width as usize;
    let scene_scale = [
        source.scene_color_scale[0] / RAW16_MAX,
        source.scene_color_scale[1] / RAW16_MAX,
        source.scene_color_scale[2] / RAW16_MAX,
    ];
    let read_cfa = cpu_ppg_helpers(source);
    let green_plane = cpu_build_green_plane(source, &read_cfa);
    let rb_plane = cpu_build_rb_at_green_plane(source, &read_cfa, &green_plane);
    let mut out = vec![0.0f32; w * source.height as usize * 4];
    let apply_rgb_cam = |rgb: [f32; 3]| -> [f32; 3] {
        let m = &source.rgb_cam;
        [
            m[0] * rgb[0] + m[1] * rgb[1] + m[2] * rgb[2],
            m[4] * rgb[0] + m[5] * rgb[1] + m[6] * rgb[2],
            m[8] * rgb[0] + m[9] * rgb[1] + m[10] * rgb[2],
        ]
    };
    let clip = |v: f32| (v as i32).clamp(0, 65535) as f32;
    for row in 0..source.height as i32 {
        for col in 0..source.width as i32 {
            let rgb = cpu_ppg_camera_rgb_at(source, &read_cfa, &green_plane, &rb_plane, col, row);
            let linear = apply_rgb_cam(rgb);
            let i = (row as usize * w + col as usize) * 4;
            out[i] = clip(linear[0]) * scene_scale[0];
            out[i + 1] = clip(linear[1]) * scene_scale[1];
            out[i + 2] = clip(linear[2]) * scene_scale[2];
            out[i + 3] = 1.0;
        }
    }
    out
}

pub(crate) fn scene_linear_center_luma_from_source(source: &RawGpuSource) -> f64 {
    const HALO: i32 = 32;
    let w = source.width as i32;
    let h = source.height as i32;
    if w == 0 || h == 0 {
        return 0.0;
    }
    let cx = w / 2;
    let cy = h / 2;
    let mut x0 = cx - 32 - HALO;
    let mut y0 = cy - 32 - HALO;
    let mut x1 = cx + 32 + HALO;
    let mut y1 = cy + 32 + HALO;
    x0 = (x0 & !1).max(0);
    y0 = (y0 & !1).max(0);
    x1 = x1.min(w - 1);
    y1 = y1.min(h - 1);
    let crop_w = ((x1 - x0 + 1) / 2) * 2;
    let crop_h = ((y1 - y0 + 1) / 2) * 2;
    let crop = crop_raw_gpu_source(source, x0 as u32, y0 as u32, crop_w as u32, crop_h as u32);
    let mut unit = crop;
    unit.scene_color_scale = [1.0, 1.0, 1.0];
    let rgba = cpu_demosaic_ppg_scene_linear(&unit);
    let crop_cx = cx - x0;
    let crop_cy = cy - y0;
    scene_linear_center_luma_sum_at(
        &rgba,
        unit.width,
        unit.height,
        crop_cx as usize,
        crop_cy as usize,
    )
}

fn scene_linear_center_luma_sum_at(
    rgba: &[f32],
    width: u32,
    height: u32,
    center_x: usize,
    center_y: usize,
) -> f64 {
    let w = width as usize;
    let h = height as usize;
    let mut sum = 0.0f64;
    for dy in 0..64 {
        for dx in 0..64 {
            let x = center_x as i32 + dx - 32;
            let y = center_y as i32 + dy - 32;
            if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
                continue;
            }
            let i = (y as usize * w + x as usize) * 4;
            if i + 2 >= rgba.len() {
                continue;
            }
            sum += rgba[i] as f64 + rgba[i + 1] as f64 + rgba[i + 2] as f64;
        }
    }
    sum
}

fn crop_raw_gpu_source(
    source: &RawGpuSource,
    x0: u32,
    y0: u32,
    crop_w: u32,
    crop_h: u32,
) -> RawGpuSource {
    let src_w = source.width as usize;
    let mut pixels = Vec::with_capacity(crop_w as usize * crop_h as usize);
    for y in 0..crop_h {
        let sy = y0 + y;
        for x in 0..crop_w {
            let sx = x0 + x;
            pixels.push(source.raw_pixels[sy as usize * src_w + sx as usize]);
        }
    }
    RawGpuSource {
        raw_width: source.raw_width,
        raw_height: source.raw_height,
        width: crop_w,
        height: crop_h,
        raw_pixels: std::sync::Arc::new(pixels),
        black_level: source.black_level,
        cfa_scale: source.cfa_scale,
        rgb_cam: source.rgb_cam,
        maximum: source.maximum,
        bayer_pattern: source.bayer_pattern,
        demosaic_method: source.demosaic_method,
        scene_color_scale: [1.0, 1.0, 1.0],
        bootstrap_preview: None,
    }
}

