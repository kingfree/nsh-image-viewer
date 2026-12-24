// SPDX-License-Identifier: GPL-3.0-only
// SDR textured-quad shader for the NSH canvas view.
//
// The bound texture is `Rgba8UnormSrgb` holding sRGB-encoded, premultiplied
// pixels: the sampler decodes to linear light (and filters there), then this
// shader re-encodes to sRGB for the view's 8-bit UNORM target (BGRA or RGBA),
// which expects sRGB-encoded, premultiplied colours. For opaque pixels the
// round trip is the identity, matching upstream egui-wgpu's texture path.

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

@vertex
fn vs_main(@location(0) position: vec2<f32>, @location(1) uv: vec2<f32>) -> VsOut {
    var out: VsOut;
    out.position = vec4<f32>(position, 0.0, 1.0);
    out.uv = uv;
    return out;
}

// IEC 61966-2-1 sRGB opto-electronic transfer function (linear -> encoded).
fn linear_to_srgb(linear: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(linear, vec3<f32>(0.0), vec3<f32>(1.0));
    let lo = clamped * 12.92;
    let hi = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, clamped <= vec3<f32>(0.0031308));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let sample = textureSample(tex, samp, in.uv);
    // Alpha stays linear; RGB is premultiplied so it is simply re-encoded.
    return vec4<f32>(linear_to_srgb(sample.rgb), clamp(sample.a, 0.0, 1.0));
}