// SPDX-License-Identifier: GPL-3.0-only
// adapted from upstream src/hdr/raw_demosaic_gpu.rs (RAW_DEMOSAIC_COMPUTE_SHADER); GPL-3.0-only
struct DemosaicUniforms {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    black_level: vec4<f32>,
    cfa_scale: vec4<f32>,
    bayer_pattern: vec4<u32>,
    rgb_cam0: vec4<f32>,
    rgb_cam1: vec4<f32>,
    rgb_cam2: vec4<f32>,
    scene_color_scale: vec4<f32>,
};

@group(0) @binding(0) var raw_pixels_texture: texture_2d<u32>;
@group(0) @binding(1) var<uniform> uniforms: DemosaicUniforms;
@group(0) @binding(2) var green_plane_write: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var green_plane_read: texture_2d<f32>;
@group(0) @binding(3) var output_texture: texture_storage_2d<rgba32float, write>;

const RAW16_MAX: i32 = 65535;
const WG_SIZE: u32 = 16u;
const WG_TOTAL: u32 = WG_SIZE * WG_SIZE;
const CFA_HALO: u32 = 3u;
// 22x22 tile: WG_SIZE + 2*CFA_HALO halo for PPG +/-3 neighborhood.
const CFA_TILE: u32 = WG_SIZE + 2u * CFA_HALO;
const CFA_TILE_ELS: u32 = CFA_TILE * CFA_TILE;

var<workgroup> wg_tile_origin: vec2<i32>;
var<workgroup> wg_cfa_tile: array<f32, 484>;
var<workgroup> wg_green_tile: array<f32, 484>;

fn load_cfa_pixel(x: i32, y: i32) -> f32 {
    return f32(textureLoad(raw_pixels_texture, vec2<i32>(x, y), 0).r);
}

fn mirror_coord(c: i32, limit: i32) -> i32 {
    var x = c;
    if (x < 0) {
        x = -x;
    }
    if (x >= limit) {
        let limit_minus_1 = limit - 1;
        let diff = x - limit_minus_1;
        x = limit_minus_1 - diff;
    }
    return clamp(x, 0, limit - 1);
}

fn scaled_cfa_at(x: i32, y: i32) -> f32 {
    // Host CFA extract already applied black-level subtract and CFA scale.
    return load_cfa_pixel(x, y);
}

fn get_bayer_color(phase: i32) -> u32 {
    return uniforms.bayer_pattern[phase];
}

fn get_black_level(color_idx: u32) -> f32 {
    return uniforms.black_level[color_idx];
}

fn get_cfa_scale(color_idx: u32) -> f32 {
    return uniforms.cfa_scale[color_idx];
}

fn read_cfa(c: i32, r: i32) -> f32 {
    let w = i32(uniforms.width);
    let h = i32(uniforms.height);
    let x = mirror_coord(c, w);
    let y = mirror_coord(r, h);
    return scaled_cfa_at(x, y);
}

fn read_cfa_wg(c: i32, r: i32) -> f32 {
    let origin = wg_tile_origin;
    let tx = u32(c - origin.x);
    let ty = u32(r - origin.y);
    return wg_cfa_tile[ty * CFA_TILE + tx];
}

fn coop_load_cfa_tile(wg: vec2<i32>, lane: u32) {
    let tile_origin = wg * i32(WG_SIZE) - i32(CFA_HALO);
    if (lane == 0u) {
        wg_tile_origin = tile_origin;
    }
    let w = i32(uniforms.width);
    let h = i32(uniforms.height);
    var i = lane;
    while (i < CFA_TILE_ELS) {
        let ty = i32(i / CFA_TILE);
        let tx = i32(i % CFA_TILE);
        let gx = mirror_coord(tile_origin.x + tx, w);
        let gy = mirror_coord(tile_origin.y + ty, h);
        wg_cfa_tile[i] = load_cfa_pixel(gx, gy);
        i += WG_TOTAL;
    }
    workgroupBarrier();
}

fn read_green_stored_wg(c: i32, r: i32) -> f32 {
    let origin = wg_tile_origin;
    let tx = u32(c - origin.x);
    let ty = u32(r - origin.y);
    return wg_green_tile[ty * CFA_TILE + tx];
}

fn coop_load_green_tile(lane: u32) {
    let tile_origin = wg_tile_origin;
    let w = i32(uniforms.width);
    let h = i32(uniforms.height);
    var i = lane;
    while (i < CFA_TILE_ELS) {
        let ty = i32(i / CFA_TILE);
        let tx = i32(i % CFA_TILE);
        let gx = clamp(tile_origin.x + tx, 0, w - 1);
        let gy = clamp(tile_origin.y + ty, 0, h - 1);
        wg_green_tile[i] = textureLoad(green_plane_read, vec2<i32>(gx, gy), 0).r;
        i += WG_TOTAL;
    }
    workgroupBarrier();
}

fn get_color_channel(c: i32, r: i32) -> u32 {
    let x = c & 1;
    let y = r & 1;
    return get_bayer_color(y * 2 + x);
}

fn abs_f(v: f32) -> f32 {
    return max(v, -v);
}

fn ulim(v: f32, lo: f32, hi: f32) -> f32 {
    return clamp(v, min(lo, hi), max(lo, hi));
}

// LibRaw pre_interpolate: G2 copied into green plane [1] at G2 sites.
fn read_green_plane(c: i32, r: i32) -> f32 {
    let fc = get_color_channel(c, r);
    if (fc == 1u || fc == 3u) {
        return read_cfa(c, r);
    }
    return 0.0;
}

fn apply_rgb_cam(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        uniforms.rgb_cam0.x * rgb.r + uniforms.rgb_cam0.y * rgb.g + uniforms.rgb_cam0.z * rgb.b,
        uniforms.rgb_cam1.x * rgb.r + uniforms.rgb_cam1.y * rgb.g + uniforms.rgb_cam1.z * rgb.b,
        uniforms.rgb_cam2.x * rgb.r + uniforms.rgb_cam2.y * rgb.g + uniforms.rgb_cam2.z * rgb.b,
    );
}

fn libraw_clip_channel(v: f32) -> f32 {
    return f32(clamp(i32(v), 0, RAW16_MAX));
}

// LibRaw ppg pass 1: fill green plane [1].
fn ppg_green_at(col: i32, row: i32, c: u32) -> f32 {
    let x = read_cfa(col, row);
    let h_guess = (read_green_plane(col - 1, row) + x + read_green_plane(col + 1, row)) * 2.0
        - read_cfa(col - 2, row) - read_cfa(col + 2, row);
    let h_diff = (abs_f(read_cfa(col - 2, row) - x) + abs_f(read_cfa(col + 2, row) - x)
        + abs_f(read_green_plane(col - 1, row) - read_green_plane(col + 1, row))) * 3.0
        + (abs_f(read_green_plane(col + 3, row) - read_green_plane(col + 1, row))
        + abs_f(read_green_plane(col - 3, row) - read_green_plane(col - 1, row))) * 2.0;
    let v_guess = (read_green_plane(col, row - 1) + x + read_green_plane(col, row + 1)) * 2.0
        - read_cfa(col, row - 2) - read_cfa(col, row + 2);
    let v_diff = (abs_f(read_cfa(col, row - 2) - x) + abs_f(read_cfa(col, row + 2) - x)
        + abs_f(read_green_plane(col, row - 1) - read_green_plane(col, row + 1))) * 3.0
        + (abs_f(read_green_plane(col, row + 3) - read_green_plane(col, row + 1))
        + abs_f(read_green_plane(col, row - 3) - read_green_plane(col, row - 1))) * 2.0;

    let use_vertical = h_diff > v_diff;
    let v_result = ulim(
        v_guess / 4.0,
        read_green_plane(col, row + 1),
        read_green_plane(col, row - 1),
    );
    let h_result = ulim(
        h_guess / 4.0,
        read_green_plane(col + 1, row),
        read_green_plane(col - 1, row),
    );
    return select(h_result, v_result, use_vertical);
}

fn read_green_plane_wg(c: i32, r: i32) -> f32 {
    let fc = get_color_channel(c, r);
    if (fc == 1u || fc == 3u) {
        return read_cfa_wg(c, r);
    }
    return 0.0;
}

fn ppg_green_at_wg(col: i32, row: i32, c: u32) -> f32 {
    let x = read_cfa_wg(col, row);
    let g_l1 = read_green_plane_wg(col - 1, row);
    let g_r1 = read_green_plane_wg(col + 1, row);
    let g_l3 = read_green_plane_wg(col - 3, row);
    let g_r3 = read_green_plane_wg(col + 3, row);
    let c_l2 = read_cfa_wg(col - 2, row);
    let c_r2 = read_cfa_wg(col + 2, row);
    let g_u1 = read_green_plane_wg(col, row - 1);
    let g_d1 = read_green_plane_wg(col, row + 1);
    let g_u3 = read_green_plane_wg(col, row - 3);
    let g_d3 = read_green_plane_wg(col, row + 3);
    let c_u2 = read_cfa_wg(col, row - 2);
    let c_d2 = read_cfa_wg(col, row + 2);

    let h_guess = (g_l1 + x + g_r1) * 2.0 - c_l2 - c_r2;
    let h_diff = (abs_f(c_l2 - x) + abs_f(c_r2 - x) + abs_f(g_l1 - g_r1)) * 3.0
        + (abs_f(g_r3 - g_r1) + abs_f(g_l3 - g_l1)) * 2.0;
    let v_guess = (g_u1 + x + g_d1) * 2.0 - c_u2 - c_d2;
    let v_diff = (abs_f(c_u2 - x) + abs_f(c_d2 - x) + abs_f(g_u1 - g_d1)) * 3.0
        + (abs_f(g_d3 - g_d1) + abs_f(g_u3 - g_u1)) * 2.0;

    let use_vertical = h_diff > v_diff;
    let v_result = ulim(v_guess / 4.0, g_d1, g_u1);
    let h_result = ulim(h_guess / 4.0, g_r1, g_l1);
    return select(h_result, v_result, use_vertical);
}

fn read_green_stored(c: i32, r: i32) -> f32 {
    let x = clamp(c, 0, i32(uniforms.width) - 1);
    let y = clamp(r, 0, i32(uniforms.height) - 1);
    return textureLoad(green_plane_read, vec2<i32>(x, y), 0).r;
}

fn read_channel_stored_base(c: i32, r: i32, ch: u32) -> f32 {
    let fc = get_color_channel(c, r);
    if (fc == ch) {
        return read_cfa(c, r);
    }
    if (ch == 1u) {
        return read_green_stored(c, r);
    }
    return 0.0;
}

fn read_channel_stored_base_wg(c: i32, r: i32, ch: u32) -> f32 {
    let fc = get_color_channel(c, r);
    if (fc == ch) {
        return read_cfa_wg(c, r);
    }
    if (ch == 1u) {
        return read_green_stored_wg(c, r);
    }
    return 0.0;
}

fn read_channel_stored_wg(c: i32, r: i32, ch: u32) -> f32 {
    let fc = get_color_channel(c, r);
    if (fc == ch) {
        return read_cfa_wg(c, r);
    }
    if (ch == 1u) {
        return read_green_stored_wg(c, r);
    }
    if (fc == 1u || fc == 3u) {
        let green = read_green_stored_wg(c, r);
        let rgb = ppg_green_site_rgb_wg(c, r, green);
        if (ch == 0u) {
            return rgb.r;
        }
        return rgb.b;
    }
    return 0.0;
}

fn read_channel_stored(c: i32, r: i32, ch: u32) -> f32 {
    let fc = get_color_channel(c, r);
    if (fc == ch) {
        return read_cfa(c, r);
    }
    if (ch == 1u) {
        return read_green_stored(c, r);
    }
    // Inline LibRaw PPG pass 2 at green sites (avoids extra full-frame pass + textures).
    if (fc == 1u || fc == 3u) {
        let green = read_green_stored(c, r);
        let rgb = ppg_green_site_rgb(c, r, green);
        if (ch == 0u) {
            return rgb.r;
        }
        return rgb.b;
    }
    return 0.0;
}

// Pass 1 (LibRaw ppg): write interpolated green plane.
@compute @workgroup_size(WG_SIZE, WG_SIZE, 1)
fn cs_ppg_green(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
    @builtin(global_invocation_id) gid: vec3<u32>,
) {
    let wg = vec2<i32>(i32(wg_id.x), i32(wg_id.y));
    coop_load_cfa_tile(wg, lane);
    let col = i32(gid.x);
    let row = i32(gid.y);
    if (col >= i32(uniforms.width) || row >= i32(uniforms.height)) {
        return;
    }
    let fc = get_color_channel(col, row);
    var green: f32;
    if (fc == 1u || fc == 3u) {
        green = read_cfa_wg(col, row);
    } else {
        green = ppg_green_at_wg(col, row, fc);
    }
    textureStore(green_plane_write, vec2<i32>(col, row), vec4<f32>(green));
}

// Pass 2: R/B interpolation using stored green (no recursive green recompute).
fn ppg_green_site_rgb(col: i32, row: i32, green: f32) -> vec3<f32> {
    var rgb = vec3<f32>(0.0, green, 0.0);
    var c = get_color_channel(col + 1, row);
    var v = (read_channel_stored_base(col - 1, row, c) + read_channel_stored_base(col + 1, row, c) + 2.0 * green
        - read_channel_stored_base(col - 1, row, 1u) - read_channel_stored_base(col + 1, row, 1u)) * 0.5;
    if (c == 0u) {
        rgb.r = v;
    } else {
        rgb.b = v;
    }
    c = 2u - c;
    v = (read_channel_stored_base(col, row - 1, c) + read_channel_stored_base(col, row + 1, c) + 2.0 * green
        - read_channel_stored_base(col, row - 1, 1u) - read_channel_stored_base(col, row + 1, 1u)) * 0.5;
    if (c == 0u) {
        rgb.r = v;
    } else {
        rgb.b = v;
    }
    return rgb;
}

fn ppg_green_site_rgb_wg(col: i32, row: i32, green: f32) -> vec3<f32> {
    var rgb = vec3<f32>(0.0, green, 0.0);
    var c = get_color_channel(col + 1, row);
    var v = (read_channel_stored_base_wg(col - 1, row, c) + read_channel_stored_base_wg(col + 1, row, c) + 2.0 * green
        - read_channel_stored_base_wg(col - 1, row, 1u) - read_channel_stored_base_wg(col + 1, row, 1u)) * 0.5;
    if (c == 0u) {
        rgb.r = v;
    } else {
        rgb.b = v;
    }
    c = 2u - c;
    v = (read_channel_stored_base_wg(col, row - 1, c) + read_channel_stored_base_wg(col, row + 1, c) + 2.0 * green
        - read_channel_stored_base_wg(col, row - 1, 1u) - read_channel_stored_base_wg(col, row + 1, 1u)) * 0.5;
    if (c == 0u) {
        rgb.r = v;
    } else {
        rgb.b = v;
    }
    return rgb;
}

// LibRaw ppg pass 3: missing chroma at R/B sites.
fn ppg_chroma_at_rb_wg(col: i32, row: i32, fc: u32, green: f32) -> f32 {
    let c = 2u - fc;
    let nd_c = read_channel_stored_wg(col - 1, row - 1, c);
    let pd_c = read_channel_stored_wg(col + 1, row + 1, c);
    let nd_g = read_channel_stored_wg(col - 1, row - 1, 1u);
    let pd_g = read_channel_stored_wg(col + 1, row + 1, 1u);
    let diff0 = abs_f(nd_c - pd_c) + abs_f(nd_g - green) + abs_f(pd_g - green);
    let guess0 = nd_c + pd_c + 2.0 * green - nd_g - pd_g;

    let nw_c = read_channel_stored_wg(col + 1, row - 1, c);
    let se_c = read_channel_stored_wg(col - 1, row + 1, c);
    let nw_g = read_channel_stored_wg(col + 1, row - 1, 1u);
    let se_g = read_channel_stored_wg(col - 1, row + 1, 1u);
    let diff1 = abs_f(nw_c - se_c) + abs_f(nw_g - green) + abs_f(se_g - green);
    let guess1 = nw_c + se_c + 2.0 * green - nw_g - se_g;

    let diff_equal = diff0 == diff1;
    let use_guess1 = diff0 > diff1;
    let result0 = guess0 * 0.5;
    let result1 = guess1 * 0.5;
    let result_equal = (guess0 + guess1) * 0.25;
    return select(select(result1, result0, use_guess1), result_equal, diff_equal);
}

@compute @workgroup_size(WG_SIZE, WG_SIZE, 1)
fn cs_ppg_rgb(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
    @builtin(global_invocation_id) gid: vec3<u32>,
) {
    let wg = vec2<i32>(i32(wg_id.x), i32(wg_id.y));
    coop_load_cfa_tile(wg, lane);
    coop_load_green_tile(lane);
    let col = i32(gid.x);
    let row = i32(gid.y);
    if (col >= i32(uniforms.width) || row >= i32(uniforms.height)) {
        return;
    }

    let fc = get_color_channel(col, row);
    let green = read_green_stored_wg(col, row);
    var rgb: vec3<f32>;
    rgb.g = green;

    if (fc == 1u || fc == 3u) {
        let green_site = ppg_green_site_rgb_wg(col, row, green);
        rgb.r = green_site.r;
        rgb.b = green_site.b;
    } else if (fc == 0u) {
        rgb.r = read_cfa_wg(col, row);
        rgb.b = ppg_chroma_at_rb_wg(col, row, fc, green);
    } else {
        rgb.r = ppg_chroma_at_rb_wg(col, row, fc, green);
        rgb.b = read_cfa_wg(col, row);
    }

    rgb = apply_rgb_cam(rgb);
    rgb = vec3<f32>(
        libraw_clip_channel(rgb.r),
        libraw_clip_channel(rgb.g),
        libraw_clip_channel(rgb.b),
    );
    rgb = rgb * uniforms.scene_color_scale.xyz;
    // Scene-linear HDR: no clamp to 1.0; scene_color_scale is identity (auto_bright disabled on CPU develop too).

    textureStore(output_texture, vec2<i32>(col, row), vec4<f32>(rgb, 1.0));
}
