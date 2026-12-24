// SPDX-License-Identifier: GPL-3.0-only
// HDR float-plane tone-map shader for the NSH canvas view (SDR output).
//
// nsh-image-viewer: adapted from upstream `src/hdr/renderer/shader_source.rs`
// (`HDR_IMAGE_PLANE_SHADER`) and `src/hdr/wgsl_color.rs`
// (`hdr_wgsl_color_helpers!`), GPL-3.0-only, Simple Image Viewer contributors.
// Only the `HdrOutputMode::SdrToneMap` branch is kept: the fragment shader
// samples an Rgba32Float plane (manual bilinear / footprint downsampling,
// since Rgba32Float is not filterable), decodes the input transfer function
// and colour space, applies exposure + upstream's SDR tone map (Reinhard when
// scene-linear, or piecewise sRGB encode for display-referred sRGB), and
// writes IEC 61966-2-1 / gamma 2.2 codes into the 8-bit UNORM target. Rotation,
// zoom, pan and clipping are done by the vertex layout, so the uniform has no
// rotation/ripple/native-HDR fields.

const MAX_FINITE_HDR_VALUE: f32 = 65504.0;
const INVERSE_DISPLAY_GAMMA: f32 = 1.0 / 2.2;
const MAX_UV_CLAMP: f32 = 0.999999;
const HDR_DOWNSCALE_LIGHT_SAMPLE_GRID: u32 = 2u;
const HDR_DOWNSCALE_HEAVY_SAMPLE_GRID: u32 = 4u;
const HDR_DOWNSCALE_HEAVY_FOOTPRINT: f32 = 2.25;
const HDR_DOWNSCALE_MAX_FOOTPRINT: f32 = 8.0;

// Must stay aligned with `HdrReference` discriminants.
const INPUT_REFERENCE_SCENE_LINEAR: u32 = 0u;

// ---- upstream `src/hdr/wgsl_color.rs` helpers (discriminants match Rust enums) ----
const INPUT_COLOR_SPACE_REC2020_LINEAR: u32 = 2u;
const INPUT_COLOR_SPACE_ACES2065_1: u32 = 3u;
const INPUT_COLOR_SPACE_XYZ: u32 = 4u;
/// Must match HdrColorSpace::DisplayP3Linear as u32.
const INPUT_COLOR_SPACE_DISPLAY_P3_LINEAR: u32 = 6u;
const INPUT_TRANSFER_LINEAR: u32 = 0u;
const INPUT_TRANSFER_SRGB: u32 = 1u;
const INPUT_TRANSFER_PQ: u32 = 2u;
const INPUT_TRANSFER_HLG: u32 = 3u;
/// Must match HdrTransferFunction::Bt709 as u32; Gamma/Unknown omit dedicated WGSL branches.
const INPUT_TRANSFER_BT709: u32 = 6u;
const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = 2523.0 / 32.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = 2413.0 / 128.0;
const PQ_C3: f32 = 2392.0 / 128.0;

// Must stay aligned with the Rust `HdrToneMapUniform` (48 bytes).
struct ToneMapSettings {
    exposure_ev: f32,
    sdr_white_nits: f32,
    max_display_nits: f32,
    alpha: f32,
    input_color_space: u32,
    input_transfer_function: u32,
    input_reference: u32,
    sdr_grade_clamp: u32,
    uv_min: vec2<f32>,
    uv_max: vec2<f32>,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var hdr_texture: texture_2d<f32>;
@group(0) @binding(1) var<uniform> tone_map: ToneMapSettings;

fn rec2020_to_linear_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        1.6605 * rgb.r - 0.5876 * rgb.g - 0.0728 * rgb.b,
        -0.1246 * rgb.r + 1.1329 * rgb.g - 0.0083 * rgb.b,
        -0.0182 * rgb.r - 0.1006 * rgb.g + 1.1187 * rgb.b,
    );
}

fn display_p3_linear_to_linear_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        1.2249401 * rgb.r - 0.2249402 * rgb.g,
        -0.0420569 * rgb.r + 1.0420571 * rgb.g,
        -0.0196376 * rgb.r - 0.0786507 * rgb.g + 1.0982884 * rgb.b,
    );
}

fn aces2065_1_to_linear_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        2.5216 * rgb.r - 1.1369 * rgb.g - 0.3849 * rgb.b,
        -0.2762 * rgb.r + 1.3697 * rgb.g - 0.0935 * rgb.b,
        -0.0159 * rgb.r - 0.1478 * rgb.g + 1.1638 * rgb.b,
    );
}

fn xyz_to_linear_srgb(xyz: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        3.2404 * xyz.x - 1.5371 * xyz.y - 0.4985 * xyz.z,
        -0.9692 * xyz.x + 1.8760 * xyz.y + 0.0415 * xyz.z,
        0.0556 * xyz.x - 0.2040 * xyz.y + 1.0572 * xyz.z,
    );
}

fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    let low = rgb / vec3<f32>(12.92);
    let high = pow((rgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(high, low, rgb <= vec3<f32>(0.04045));
}

// BT.709 / SMPTE 170-style nonlinear code -> nominal linear-light (ITU-R BT.709 annex 1 OETF inverse).
fn bt709_nonlinear_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    let low = rgb / vec3<f32>(4.5);
    let high = pow((rgb + vec3<f32>(0.099)) / vec3<f32>(1.099), vec3<f32>(1.0 / 0.45));
    return select(high, low, rgb < vec3<f32>(0.081));
}

fn pq_to_display_linear(rgb: vec3<f32>, settings: ToneMapSettings) -> vec3<f32> {
    let code = pow(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / PQ_M2));
    let numerator = max(code - vec3<f32>(PQ_C1), vec3<f32>(0.0));
    let denominator = max(vec3<f32>(PQ_C2) - vec3<f32>(PQ_C3) * code, vec3<f32>(0.000001));
    let absolute_nits = vec3<f32>(10000.0) * pow(numerator / denominator, vec3<f32>(1.0 / PQ_M1));
    return absolute_nits / max(settings.sdr_white_nits, 1.0);
}

// BT.2100 HLG EOTF inverse (input decode only).
fn hlg_to_scene_linear(rgb: vec3<f32>) -> vec3<f32> {
    let a = 0.17883277;
    let b = 0.28466892;
    let c = 0.55991073;
    let low = (rgb * rgb) / vec3<f32>(3.0);
    let high = (exp((rgb - vec3<f32>(c)) / vec3<f32>(a)) + vec3<f32>(b)) / vec3<f32>(12.0);
    return select(high, low, rgb <= vec3<f32>(0.5));
}

fn decode_input_transfer(rgb: vec3<f32>, input_transfer_function: u32, settings: ToneMapSettings) -> vec3<f32> {
    if input_transfer_function == INPUT_TRANSFER_SRGB {
        return srgb_to_linear(rgb);
    }
    if input_transfer_function == INPUT_TRANSFER_BT709 {
        return bt709_nonlinear_to_linear(rgb);
    }
    if input_transfer_function == INPUT_TRANSFER_PQ {
        return pq_to_display_linear(rgb, settings);
    }
    if input_transfer_function == INPUT_TRANSFER_HLG {
        return hlg_to_scene_linear(rgb);
    }
    return rgb;
}

fn convert_input_to_linear_srgb(rgb: vec3<f32>, input_color_space: u32) -> vec3<f32> {
    if input_color_space == INPUT_COLOR_SPACE_REC2020_LINEAR {
        return rec2020_to_linear_srgb(rgb);
    }
    if input_color_space == INPUT_COLOR_SPACE_DISPLAY_P3_LINEAR {
        return display_p3_linear_to_linear_srgb(rgb);
    }
    if input_color_space == INPUT_COLOR_SPACE_ACES2065_1 {
        return aces2065_1_to_linear_srgb(rgb);
    }
    if input_color_space == INPUT_COLOR_SPACE_XYZ {
        return xyz_to_linear_srgb(rgb);
    }
    return rgb;
}

// ---- upstream `src/hdr/renderer/shader_source.rs` (SDR tone-map branch) ----

fn reinhard_tone_map(rgb: vec3<f32>) -> vec3<f32> {
    return rgb / (vec3<f32>(1.0) + rgb);
}

fn sanitize_hdr_rgb(rgb: vec3<f32>) -> vec3<f32> {
    // NaN is the only value where `c != c`; clamp finite range (±Inf → ±MAX_FINITE_HDR_VALUE).
    var safe = rgb;
    if (safe.r != safe.r) {
        safe.r = 0.0;
    }
    if (safe.g != safe.g) {
        safe.g = 0.0;
    }
    if (safe.b != safe.b) {
        safe.b = 0.0;
    }
    return clamp(
        safe,
        vec3<f32>(-MAX_FINITE_HDR_VALUE),
        vec3<f32>(MAX_FINITE_HDR_VALUE),
    );
}

fn load_hdr_texel(texel: vec2<i32>, texture_size: vec2<i32>) -> vec4<f32> {
    return textureLoad(
        hdr_texture,
        clamp(texel, vec2<i32>(0), texture_size - vec2<i32>(1)),
        0,
    );
}

fn premultiply_hdr_rgba(rgba: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(rgba.rgb * rgba.a, rgba.a);
}

fn unpremultiply_hdr_rgba(premul: vec4<f32>) -> vec4<f32> {
    if premul.a <= 0.0 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(premul.rgb / premul.a, premul.a);
}

// Rgba32Float is not filterable in WebGPU; emulate bilinear in shader (4 loads).
// Premultiplied interpolation avoids RGB halos on alpha edges.
fn bilinear_load_hdr(uv: vec2<f32>, texture_size_i: vec2<i32>) -> vec4<f32> {
    let texel_f = uv * vec2<f32>(texture_size_i) - vec2<f32>(0.5);
    let base = vec2<i32>(i32(floor(texel_f.x)), i32(floor(texel_f.y)));
    let frac = texel_f - vec2<f32>(base);
    let p00 = premultiply_hdr_rgba(load_hdr_texel(base, texture_size_i));
    let p10 = premultiply_hdr_rgba(load_hdr_texel(vec2<i32>(base.x + 1, base.y), texture_size_i));
    let p01 = premultiply_hdr_rgba(load_hdr_texel(vec2<i32>(base.x, base.y + 1), texture_size_i));
    let p11 = premultiply_hdr_rgba(load_hdr_texel(vec2<i32>(base.x + 1, base.y + 1), texture_size_i));
    let top = mix(p00, p10, frac.x);
    let bot = mix(p01, p11, frac.x);
    return unpremultiply_hdr_rgba(mix(top, bot, frac.y));
}

fn downsample_grid_hdr(
    uv: vec2<f32>,
    texture_size: vec2<f32>,
    texture_size_i: vec2<i32>,
    footprint: vec2<f32>,
    sample_grid: u32,
) -> vec4<f32> {
    var sum = vec4<f32>(0.0);
    for (var y = 0u; y < sample_grid; y = y + 1u) {
        for (var x = 0u; x < sample_grid; x = x + 1u) {
            let sample_uv = (vec2<f32>(f32(x), f32(y)) + vec2<f32>(0.5)) / f32(sample_grid);
            let offset = (sample_uv - vec2<f32>(0.5)) * footprint;
            sum += premultiply_hdr_rgba(load_hdr_texel(vec2<i32>(uv * texture_size + offset), texture_size_i));
        }
    }
    return unpremultiply_hdr_rgba(sum / f32(sample_grid * sample_grid));
}

fn sample_hdr_for_display(uv: vec2<f32>) -> vec4<f32> {
    let texture_size_u = textureDimensions(hdr_texture);
    let texture_size = vec2<f32>(texture_size_u);
    let texture_size_i = vec2<i32>(texture_size_u);
    let footprint = min(
        max(
            max(abs(dpdx(uv)) * texture_size, abs(dpdy(uv)) * texture_size),
            vec2<f32>(1.0),
        ),
        vec2<f32>(HDR_DOWNSCALE_MAX_FOOTPRINT),
    );

    if max(footprint.x, footprint.y) <= 1.25 {
        return bilinear_load_hdr(uv, texture_size_i);
    }

    if max(footprint.x, footprint.y) <= HDR_DOWNSCALE_HEAVY_FOOTPRINT {
        return downsample_grid_hdr(uv, texture_size, texture_size_i, footprint, HDR_DOWNSCALE_LIGHT_SAMPLE_GRID);
    }
    return downsample_grid_hdr(uv, texture_size, texture_size_i, footprint, HDR_DOWNSCALE_HEAVY_SAMPLE_GRID);
}

// IEC 61966-2-1 sRGB opto-electronic transfer function (scalar, output 0..1).
fn linear_srgb_scalar_to_encoded_srgb(linear: f32) -> f32 {
    let c = clamp(linear, 0.0, 1.0);
    if c <= 0.0031308 {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

fn sanitize_scalar_for_linear_srgb_encode(value: f32) -> f32 {
    if value != value {
        return 0.0;
    }
    if value <= 0.0 {
        return 0.0;
    }
    return min(value, MAX_FINITE_HDR_VALUE);
}

// SDR tone map of upstream `encode_sdr` with `sdr_manual_srgb_encode = 1`
// (the 8-bit UNORM target needs the OETF applied in the shader).
fn encode_sdr(rgb: vec3<f32>, settings: ToneMapSettings) -> vec3<f32> {
    let exposure_scale = exp2(settings.exposure_ev);
    let use_piecewise_srgb = settings.input_transfer_function == INPUT_TRANSFER_SRGB &&
        settings.input_reference != INPUT_REFERENCE_SCENE_LINEAR;

    if (use_piecewise_srgb) {
        let lr = sanitize_scalar_for_linear_srgb_encode(rgb.r * exposure_scale);
        let lg = sanitize_scalar_for_linear_srgb_encode(rgb.g * exposure_scale);
        let lb = sanitize_scalar_for_linear_srgb_encode(rgb.b * exposure_scale);
        let linear_clamped = clamp(vec3<f32>(lr, lg, lb), vec3<f32>(0.0), vec3<f32>(1.0));
        return vec3<f32>(
            linear_srgb_scalar_to_encoded_srgb(linear_clamped.r),
            linear_srgb_scalar_to_encoded_srgb(linear_clamped.g),
            linear_srgb_scalar_to_encoded_srgb(linear_clamped.b),
        );
    }

    let display_scale = settings.sdr_white_nits / max(settings.max_display_nits, settings.sdr_white_nits);
    let exposed = sanitize_hdr_rgb(rgb * exposure_scale * display_scale);
    let mapped = reinhard_tone_map(exposed);
    let clamped = clamp(mapped, vec3<f32>(0.0), vec3<f32>(1.0));
    return pow(clamped, vec3<f32>(INVERSE_DISPLAY_GAMMA));
}

@vertex
fn vs_main(@location(0) position: vec2<f32>, @location(1) uv: vec2<f32>) -> VsOut {
    var out: VsOut;
    out.position = vec4<f32>(position, 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fs_main(input: VsOut) -> @location(0) vec4<f32> {
    let sampled_uv = tone_map.uv_min + input.uv * (tone_map.uv_max - tone_map.uv_min);
    let clamped_uv = clamp(sampled_uv, vec2<f32>(0.0), vec2<f32>(MAX_UV_CLAMP));
    let hdr = sample_hdr_for_display(clamped_uv);
    let src_a = clamp(hdr.a, 0.0, 1.0);
    // Viewer policy for SDR-grade (intensity_target / mastering peak <= 255):
    // 1) Clamp RGB to [0,1] before EOTF (match the 8-bit reference ceiling).
    // 2) Premultiply in encoded space before EOTF, un-premultiply after, so
    //    alpha blending yields lin(enc*a) instead of lin(enc)*a. EV applies after.
    var src_rgb = hdr.rgb;
    if (tone_map.sdr_grade_clamp != 0u) {
        src_rgb = clamp(src_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        src_rgb = src_rgb * src_a;
    }
    let decoded_rgb = decode_input_transfer(src_rgb, tone_map.input_transfer_function, tone_map);
    var source_rgb = convert_input_to_linear_srgb(decoded_rgb, tone_map.input_color_space);
    if (src_a <= 0.0) {
        source_rgb = vec3<f32>(0.0);
    } else if (tone_map.sdr_grade_clamp != 0u) {
        source_rgb = source_rgb / src_a;
    }
    let rgb = encode_sdr(source_rgb, tone_map);
    let a_out = src_a;
    return vec4<f32>(rgb, a_out * tone_map.alpha);
}