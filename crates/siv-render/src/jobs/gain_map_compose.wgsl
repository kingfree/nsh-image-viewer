// SPDX-License-Identifier: GPL-3.0-only
// adapted from upstream src/hdr/jpeg_compose_gpu.rs (JPEG_GAIN_COMPOSE_SHADER); GPL-3.0-only
struct JpegGainMapComposeSettings {
    gain_map_min: vec3<f32>,
    _pad0: f32,
    gain_map_max: vec3<f32>,
    _pad1: f32,
    gamma: vec3<f32>,
    _pad2: f32,
    offset_sdr: vec3<f32>,
    _pad3: f32,
    offset_hdr: vec3<f32>,
    gain_weight: f32,
    gain_width: u32,
    gain_height: u32,
    physical_width: u32,
    physical_height: u32,
    tile_origin_x: u32,
    tile_origin_y: u32,
    tile_width: u32,
    tile_height: u32,
    orientation: u32,
    _pad4: u32,
    _pad5: u32,
    _pad6: u32,
};

@group(0) @binding(0) var sdr_texture: texture_2d<f32>;
@group(0) @binding(1) var gain_map_texture: texture_2d<f32>;
@group(0) @binding(2) var<uniform> settings: JpegGainMapComposeSettings;
@group(0) @binding(3) var compose_output: texture_storage_2d<rgba32float, write>;

fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    let c = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = c / vec3<f32>(12.92);
    let high = pow((c + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

fn sample_gain_map_rgb(px: i32, py: i32) -> vec3<f32> {
    let gain_dims_f = vec2<f32>(f32(settings.gain_width), f32(settings.gain_height));
    let primary_dims_f = vec2<f32>(f32(settings.physical_width), f32(settings.physical_height));
    let p_coord = vec2<f32>(f32(px), f32(py));
    let g_coord = clamp(
        (p_coord + vec2<f32>(0.5)) * gain_dims_f / primary_dims_f - vec2<f32>(0.5),
        vec2<f32>(0.0),
        gain_dims_f - vec2<f32>(1.0),
    );
    let xy0 = vec2<i32>(i32(floor(g_coord.x)), i32(floor(g_coord.y)));
    let xy1 = min(
        xy0 + vec2<i32>(1, 1),
        vec2<i32>(i32(settings.gain_width) - 1, i32(settings.gain_height) - 1),
    );
    let t = g_coord - vec2<f32>(xy0);

    let p00 = textureLoad(gain_map_texture, xy0, 0).rgb;
    let p10 = textureLoad(gain_map_texture, vec2<i32>(xy1.x, xy0.y), 0).rgb;
    let p01 = textureLoad(gain_map_texture, vec2<i32>(xy0.x, xy1.y), 0).rgb;
    let p11 = textureLoad(gain_map_texture, xy1, 0).rgb;
    let mix_x0 = mix(p00, p10, t.x);
    let mix_x1 = mix(p01, p11, t.x);
    return mix(mix_x0, mix_x1, t.y);
}

fn recover_hdr_rgb(sdr_rgb: vec3<f32>, gain_rgb: vec3<f32>) -> vec3<f32> {
    let gamma = max(settings.gamma, vec3<f32>(1e-20));
    let log_boost = settings.gain_map_min
        + (settings.gain_map_max - settings.gain_map_min)
            * pow(gain_rgb, vec3<f32>(1.0) / gamma)
            * settings.gain_weight;
    let boost = pow(vec3<f32>(2.0), log_boost);
    let linear_sdr = srgb_to_linear(sdr_rgb);
    return max((linear_sdr + settings.offset_sdr) * boost - settings.offset_hdr, vec3<f32>(0.0));
}

fn compose_at_primary_pixel(px: i32, py: i32) -> vec4<f32> {
    let sdr = textureLoad(sdr_texture, vec2<i32>(px, py), 0);
    let gain = sample_gain_map_rgb(px, py);
    let rgb = recover_hdr_rgb(sdr.rgb, gain);
    return vec4<f32>(rgb, sdr.a);
}

fn display_to_physical_pixel(
    display_x: u32,
    display_y: u32,
    physical_width: u32,
    physical_height: u32,
    orientation: u32,
) -> vec2<i32> {
    switch orientation {
        case 2u: {
            return vec2<i32>(i32(physical_width - 1u - display_x), i32(display_y));
        }
        case 3u: {
            return vec2<i32>(
                i32(physical_width - 1u - display_x),
                i32(physical_height - 1u - display_y),
            );
        }
        case 4u: {
            return vec2<i32>(i32(display_x), i32(physical_height - 1u - display_y));
        }
        case 5u: {
            return vec2<i32>(i32(display_y), i32(display_x));
        }
        case 6u: {
            return vec2<i32>(i32(display_y), i32(physical_height - 1u - display_x));
        }
        case 7u: {
            return vec2<i32>(
                i32(physical_width - 1u - display_y),
                i32(physical_height - 1u - display_x),
            );
        }
        case 8u: {
            return vec2<i32>(i32(physical_width - 1u - display_y), i32(display_x));
        }
        default: {
            return vec2<i32>(i32(display_x), i32(display_y));
        }
    }
}

// NOTE: The compose compute shader is run ONLY ONCE when the image is first loaded or when
// target display capacity changes, rather than run every frame during transition.
// Therefore, we must compose the ENTIRE primary image including pixels outside the ripple circle.
// If we were to skip compose for pixels outside the ripple radius here, those pixels would remain
// uncomposed/empty when the ripple radius expands in subsequent frames of the transition animation.
// Discarding fragments outside the circle is instead handled efficiently in the fragment shader `fs_main`.
@compute @workgroup_size(16, 16, 1)
fn cs_compose_jpeg_gain(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= settings.physical_width || gid.y >= settings.physical_height {
        return;
    }
    let px = i32(gid.x);
    let py = i32(gid.y);
    let out = compose_at_primary_pixel(px, py);
    textureStore(compose_output, vec2<i32>(px, py), out);
}

@compute @workgroup_size(16, 16, 1)
fn cs_compose_jpeg_gain_tile(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= settings.tile_width || gid.y >= settings.tile_height {
        return;
    }
    let display_x = settings.tile_origin_x + gid.x;
    let display_y = settings.tile_origin_y + gid.y;
    let physical = display_to_physical_pixel(
        display_x,
        display_y,
        settings.physical_width,
        settings.physical_height,
        settings.orientation,
    );
    let out = compose_at_primary_pixel(physical.x, physical.y);
    textureStore(compose_output, vec2<i32>(i32(gid.x), i32(gid.y)), out);
}
