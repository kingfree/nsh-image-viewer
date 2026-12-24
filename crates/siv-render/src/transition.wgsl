// SPDX-License-Identifier: GPL-3.0-only
// Two-texture transition shader for the NSH canvas view.
//
// nsh-image-viewer: follows upstream `src/app/rendering/transitions.rs` and
// `src/app/rendering/standard/transitions.rs` (GPL-3.0-only, Simple Image
// Viewer contributors): cross-fade, zoom & fade, slide, push, page flip
// (clip + 40 pt shadow), ripple (circle reveal + 4 rings), curtain (two
// moving halves + 30 pt split shadows). Upstream built egui meshes / clip
// rects per style; here one fullscreen pass classifies each pixel and
// composites the two premultiplied-sRGB textures in linear light, then
// re-encodes to sRGB for the 8-bit UNORM target.
//
// Uniform is an array of vec4 slots (see `TransitionUniform` in renderer.rs):
//   [0]  canvas_w, canvas_h, progress, flags
//        flags is a small integer-valued float (no f32 bit tricks: denormals
//        can be flushed to zero on the GPU): style + has_from*16 + has_to*32
//        + forward*64; style 0..6 = fade, zoom_fade, slide, push, page_flip,
//        ripple, curtain.
//   [1]  alpha_from, alpha_to, clip_x, ease
//   [2]  union_rect (min_x, min_y, max_x, max_y)
//   [3]  ripple (center_x, center_y, radius_px, max_radius_px)
//        or curtain splits (split_left, split_right, 0, 0)
//   [4]  from_left  screen->uv row 1 (m00, m01, m02, 0)
//   [5]  from_left  screen->uv row 2 (m10, m11, m12, 0)
//   [6]  from_right screen->uv row 1
//   [7]  from_right screen->uv row 2
//   [8]  to         screen->uv row 1
//   [9]  to         screen->uv row 2
//   [10] pixels_per_point, 0, 0, 0

@group(0) @binding(0) var from_tex: texture_2d<f32>;
@group(0) @binding(1) var from_samp: sampler;
@group(1) @binding(0) var to_tex: texture_2d<f32>;
@group(1) @binding(1) var to_samp: sampler;
@group(2) @binding(0) var<uniform> u: array<vec4<f32>, 11>;

struct VsOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: VsOut;
    out.position = vec4<f32>(positions[vertex_index], 0.0, 1.0);
    return out;
}

fn linear_to_srgb(linear: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(linear, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = clamped * 12.92;
    let hi = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, clamped <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(rgb: vec3<f32>) -> vec3<f32> {
    let low = rgb / vec3<f32>(12.92);
    let high = pow((rgb + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(high, low, rgb <= vec3<f32>(0.04045));
}

// Premultiplied "source over destination".
fn over(src: vec4<f32>, dst: vec4<f32>) -> vec4<f32> {
    return src + dst * (1.0 - clamp(src.a, 0.0, 1.0));
}

fn uv_of(row1: vec4<f32>, row2: vec4<f32>, px: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(row1.x * px.x + row1.y * px.y + row1.z, row2.x * px.x + row2.y * px.y + row2.z);
}

fn inside(uv: vec2<f32>) -> bool {
    return uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let px = in.position.xy;
    let progress = u[0].z;
    let bits = u32(clamp(u[0].w, 0.0, 255.0) + 0.5);
    let style = bits & 0x0Fu;
    let has_from = (bits & 16u) != 0u;
    let has_to = (bits & 32u) != 0u;
    let forward = (bits & 64u) != 0u;
    let alpha_from = u[1].x;
    let alpha_to = u[1].y;
    let clip_x = u[1].z;
    let ease = u[1].w;
    let union_rect = u[2];
    let ripple = u[3];
    let ppp = max(u[10].x, 0.0001);

    var col = vec4<f32>(0.0);

    if style == 0u || style == 1u {
        // Cross-fade / zoom & fade: outgoing underneath fading out, incoming on top.
        if has_from && alpha_from > 0.0 {
            let uv = uv_of(u[4], u[5], px);
            if inside(uv) {
                col = over(textureSample(from_tex, from_samp, uv) * alpha_from, col);
            }
        }
        if has_to && alpha_to > 0.0 {
            let uv = uv_of(u[8], u[9], px);
            if inside(uv) {
                col = over(textureSample(to_tex, to_samp, uv) * alpha_to, col);
            }
        }
    } else if style == 2u || style == 3u {
        // Slide / push: both layers already carry their animated offsets in the matrices.
        if has_from {
            let uv = uv_of(u[4], u[5], px);
            if inside(uv) {
                col = over(textureSample(from_tex, from_samp, uv), col);
            }
        }
        if has_to {
            let uv = uv_of(u[8], u[9], px);
            if inside(uv) {
                col = over(textureSample(to_tex, to_samp, uv), col);
            }
        }
    } else if style == 4u {
        // Page flip: a vertical wipe across the union of both destinations.
        let old_visible = select(px.x >= clip_x, px.x <= clip_x, forward);
        let new_visible = select(px.x <= clip_x, px.x >= clip_x, forward);
        if has_from && old_visible {
            let uv = uv_of(u[4], u[5], px);
            if inside(uv) {
                col = over(textureSample(from_tex, from_samp, uv), col);
            }
        }
        if has_to && new_visible {
            let uv = uv_of(u[8], u[9], px);
            if inside(uv) {
                col = over(textureSample(to_tex, to_samp, uv), col);
            }
        }
        let shadow_w = 40.0 * ppp;
        if px.y >= union_rect.y && px.y <= union_rect.w && shadow_w > 0.0 {
            var shadow = 0.0;
            if forward {
                if px.x >= clip_x - shadow_w && px.x <= clip_x {
                    shadow = (1.0 - ease) * 0.4 * ((px.x - (clip_x - shadow_w)) / shadow_w);
                }
            } else {
                if px.x >= clip_x && px.x <= clip_x + shadow_w {
                    shadow = (1.0 - ease) * 0.4 * (1.0 - (px.x - clip_x) / shadow_w);
                }
            }
            if shadow > 0.0 {
                col = over(vec4<f32>(0.0, 0.0, 0.0, shadow), col);
            }
        }
    } else if style == 5u {
        // Ripple: incoming image revealed by an expanding circle, with rings.
        let center = ripple.xy;
        let radius = ripple.z;
        let d = distance(px, center);
        if has_from && d > radius {
            let uv = uv_of(u[4], u[5], px);
            if inside(uv) {
                col = over(textureSample(from_tex, from_samp, uv), col);
            }
        }
        if has_to && d <= radius {
            let uv = uv_of(u[8], u[9], px);
            if inside(uv) {
                col = over(textureSample(to_tex, to_samp, uv), col);
            }
        }
        for (var ring = 0u; ring < 4u; ring = ring + 1u) {
            let ring_r = radius - f32(ring) * 14.0 * ppp;
            if ring_r > 2.0 * ppp {
                let ring_w = (2.5 - 0.5 * f32(ring)) * ppp;
                if abs(d - ring_r) <= ring_w * 0.5 {
                    let ring_a = max(0.35 - 0.09 * f32(ring), 0.0);
                    let ring_rgb = srgb_to_linear(vec3<f32>(180.0 / 255.0, 215.0 / 255.0, 255.0 / 255.0)) * ring_a;
                    col = over(vec4<f32>(ring_rgb, ring_a), col);
                }
            }
        }
    } else {
        // Curtain: incoming image opens from the centre; outgoing halves slide apart.
        let split_left = ripple.x;
        let split_right = ripple.y;
        if has_from {
            if px.x <= split_left {
                let uv = uv_of(u[4], u[5], px);
                if inside(uv) {
                    col = over(textureSample(from_tex, from_samp, uv), col);
                }
            } else if px.x >= split_right {
                let uv = uv_of(u[6], u[7], px);
                if inside(uv) {
                    col = over(textureSample(from_tex, from_samp, uv), col);
                }
            }
        }
        if has_to && px.x >= split_left && px.x <= split_right {
            let uv = uv_of(u[8], u[9], px);
            if inside(uv) {
                col = over(textureSample(to_tex, to_samp, uv), col);
            }
        }
        let shadow_w = 30.0 * ppp;
        let shadow_a = (1.0 - ease) * 0.45;
        if px.y >= union_rect.y && px.y <= union_rect.w && shadow_a > 0.0 && shadow_w > 0.0 {
            var shadow = 0.0;
            if px.x >= split_left - shadow_w && px.x <= split_left {
                shadow = shadow_a * ((px.x - (split_left - shadow_w)) / shadow_w);
            } else if px.x >= split_right && px.x <= split_right + shadow_w {
                shadow = shadow_a * (1.0 - (px.x - split_right) / shadow_w);
            }
            if shadow > 0.0 {
                col = over(vec4<f32>(0.0, 0.0, 0.0, shadow), col);
            }
        }
    }

    return vec4<f32>(linear_to_srgb(col.rgb), clamp(col.a, 0.0, 1.0));
}