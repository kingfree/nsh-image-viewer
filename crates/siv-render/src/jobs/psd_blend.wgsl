// SPDX-License-Identifier: GPL-3.0-only
// adapted from upstream crates/siv-core/src/psb_blend_gpu_shaders.rs (PSD_SEPARABLE_BLEND_SHADER); GPL-3.0-only
struct BlendParams {
    canvas_w: u32,
    canvas_h: u32,
    layer_w: u32,
    layer_h: u32,
    layer_left: i32,
    layer_top: i32,
    mode: u32,
    _pad0: u32,
};

@group(0) @binding(0) var canvas_target: texture_storage_2d<rgba8unorm, read_write>;
@group(0) @binding(1) var layer_tex: texture_2d<f32>;
@group(0) @binding(2) var<uniform> params: BlendParams;

// ── Blend helper (shared by all separable entry points) ───────────────────

fn blend_store(dst_coord: vec2<i32>, src: vec4<f32>, dst: vec4<f32>,
               blended: vec3<f32>) {
    let sa = src.a;
    let da = dst.a;
    let out_a = sa + da * (1.0 - sa);
    if (out_a <= 0.0) {
        textureStore(canvas_target, dst_coord, vec4<f32>(0.0));
        return;
    }
    let co = sa * (1.0 - da) * src.rgb + sa * da * blended + da * (1.0 - sa) * dst.rgb;
    let out_rgb = co / max(out_a, 1e-20);
    // Explicit SDR clamp: the current `rgba8unorm` texture format implicitly
    // clamps to [0, 1] on `textureStore`, but writing the clamp here defends
    // against any future switch to float-format textures (where negatives
    // would write through unmodified and corrupt downstream blending / tone
    // mapping).  Blended values above 1.0 *are* meaningful in HDR, but the
    // current SDR compositor never preserves headroom, so clamping to 1.0 is
    // correct.  A future HDR GPU path should differentiate its clamping
    // strategy per mode.
    // nsh-image-viewer: renamed to avoid WGSL shadowing (upstream reused the name).
    let out_rgb_clamped = clamp(out_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    textureStore(canvas_target, dst_coord, vec4<f32>(out_rgb_clamped, out_a));
}

// ── Separable blend entry points ──────────────────────────────────────────

@compute @workgroup_size(16, 16, 1)
fn cs_blend_normal(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    if (sa >= 1.0) {
        // Opaque source: PDF/ISO 32000-1 porter-duff "over" with B(Cb,Cs) = Cs
        // simplifies to co = Cs, out_a = 1.0.  This is exactly what blend_store
        // would compute, but the direct store avoids the extra texture read of
        // `dst` (the destination is fully overwritten).
        textureStore(canvas_target, dst_coord, vec4<f32>(src.rgb, 1.0));
        return;
    }
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = src.rgb;
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_screen(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);

    let blended = dst.rgb + src.rgb - dst.rgb * src.rgb;
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_linear_dodge(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = min(dst.rgb + src.rgb, vec3<f32>(1.0));
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_multiply(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = dst.rgb * src.rgb;
    blend_store(dst_coord, src, dst, blended);
}

// ── Overlay / Soft Light / Hard Light (GPU, scalar path on CPU) ───────────

@compute @workgroup_size(16, 16, 1)
fn cs_blend_overlay(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    // overlay(cb, cs) = 2*cb*cs when cb <= 0.5, else 1 - 2*(1-cb)*(1-cs)
    let blended = select(
        1.0 - 2.0 * (1.0 - dst.rgb) * (1.0 - src.rgb),
        2.0 * dst.rgb * src.rgb,
        dst.rgb <= vec3<f32>(0.5)
    );
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_soft_light(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    // PDF soft-light: cs <= 0.5 => cb - (1-2*cs)*cb*(1-cb)
    //                cs >  0.5 => cb + (2*cs-1)*(D(cb)-cb) where D(cb)=((16*cb-12)*cb+4)*cb or sqrt(cb)
    let cb = dst.rgb;
    let cs = src.rgb;
    let d = select(sqrt(cb), ((16.0 * cb - 12.0) * cb + 4.0) * cb, cb <= vec3<f32>(0.25));
    let lo = cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    let hi = cb + (2.0 * cs - 1.0) * (d - cb);
    let blended = select(hi, lo, cs <= vec3<f32>(0.5));
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_hard_light(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    // hard-light(cb, cs) = 2*cb*cs when cs <= 0.5, else 1 - 2*(1-cb)*(1-cs)
    let blended = select(
        1.0 - 2.0 * (1.0 - dst.rgb) * (1.0 - src.rgb),
        2.0 * dst.rgb * src.rgb,
        src.rgb <= vec3<f32>(0.5)
    );
    blend_store(dst_coord, src, dst, blended);
}

// ── Darken group ──────────────────────────────────────────────────────────

@compute @workgroup_size(16, 16, 1)
fn cs_blend_darken(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = min(dst.rgb, src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_color_burn(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    // 1 - min(1, (1-cb)/cs) when cs > 0, else 0
    let cb = dst.rgb;
    let cs = src.rgb;
    let blended = 1.0 - min(vec3<f32>(1.0), (1.0 - cb) / max(cs, vec3<f32>(1e-20)));
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_linear_burn(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = max(vec3<f32>(0.0), dst.rgb + src.rgb - 1.0);
    blend_store(dst_coord, src, dst, blended);
}

// ── Lighten group ─────────────────────────────────────────────────────────

@compute @workgroup_size(16, 16, 1)
fn cs_blend_lighten(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = max(dst.rgb, src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_color_dodge(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    // min(1, cb/(1-cs)) when cs < 1, else 1
    let cb = dst.rgb;
    let cs = src.rgb;
    let blended = min(vec3<f32>(1.0), cb / max(1.0 - cs, vec3<f32>(1e-20)));
    blend_store(dst_coord, src, dst, blended);
}

// ── Contrast group ────────────────────────────────────────────────────────

@compute @workgroup_size(16, 16, 1)
fn cs_blend_vivid_light(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let cb = dst.rgb;
    let cs = src.rgb;
    // cs <= 0.5: 1 - (1-cb)/(2*cs); cs > 0.5: cb/(2*(1-cs))
    let burn = 1.0 - min((1.0 - cb) / max(2.0 * cs, vec3<f32>(1e-20)), vec3<f32>(1.0));
    let dodge = min(cb / max(2.0 * (1.0 - cs), vec3<f32>(1e-20)), vec3<f32>(1.0));
    let blended = select(dodge, burn, cs <= vec3<f32>(0.5));
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_linear_light(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = max(vec3<f32>(0.0), dst.rgb + 2.0 * src.rgb - 1.0);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_pin_light(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let cb = dst.rgb;
    let cs = src.rgb;
    // cs <= 0.5: min(cb, 2*cs); else max(cb, 2*cs-1)
    let lo = min(cb, 2.0 * cs);
    let hi = max(cb, 2.0 * cs - 1.0);
    let blended = select(hi, lo, cs <= vec3<f32>(0.5));
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_hard_mix(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    // Per-channel: cb + cs >= 1.0 ? 1.0 : 0.0
    let blended = select(vec3<f32>(0.0), vec3<f32>(1.0), dst.rgb + src.rgb >= vec3<f32>(1.0));
    blend_store(dst_coord, src, dst, blended);
}

// ── Comparative group ─────────────────────────────────────────────────────

@compute @workgroup_size(16, 16, 1)
fn cs_blend_difference(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = abs(dst.rgb - src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_exclusion(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = dst.rgb + src.rgb - 2.0 * dst.rgb * src.rgb;
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_subtract(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = max(vec3<f32>(0.0), dst.rgb - src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_divide(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    let sa = src.a;
    if (sa <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    // cs > 0 ? min(1, cb / cs) : 1
    let blended = min(vec3<f32>(1.0), dst.rgb / max(src.rgb, vec3<f32>(1e-20)));
    blend_store(dst_coord, src, dst, blended);
}

// ── Clip-group helpers (unchanged) ────────────────────────────────────────

@compute @workgroup_size(16, 16, 1)
fn cs_capture_base_alpha(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let base = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    textureStore(canvas_target, vec2<i32>(dx, dy), vec4<f32>(base.a, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(16, 16, 1)
fn cs_apply_base_alpha_mask(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.canvas_w || gid.y >= params.canvas_h) { return; }
    let coord = vec2<i32>(i32(gid.x), i32(gid.y));
    let mask = textureLoad(layer_tex, coord, 0).r;
    if (mask <= 0.0) { textureStore(canvas_target, coord, vec4<f32>(0.0)); return; }
    if (mask >= 1.0) { return; }
    let group = textureLoad(canvas_target, coord);
    let a_u = u32(floor(group.a * 255.0 + 0.5));
    let m_u = u32(floor(mask * 255.0 + 0.5));
    let out_a_u = (a_u * m_u) / 255u;
    if (out_a_u == 0u) { textureStore(canvas_target, coord, vec4<f32>(0.0)); return; }
    textureStore(canvas_target, coord, vec4<f32>(group.rgb, f32(out_a_u) / 255.0));
}

@compute @workgroup_size(16, 16, 1)
fn cs_clear_storage(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.canvas_w || gid.y >= params.canvas_h) { return; }
    textureStore(canvas_target, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(0.0));
}

// ── Non-separable / per-pixel blend modes ─────────────────────────────────
// nsh-image-viewer: added for the GPU jobs port. Formulas follow ISO 32000-1
// (PDF) and upstream crates/siv-core/src/psb_blend_nonseparable*.rs
// (Hue, Saturation, Color, Luminosity, Darker Color, Lighter Color).

fn ns_lum(c: vec3<f32>) -> f32 {
    return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}

fn ns_clip_color(c_in: vec3<f32>) -> vec3<f32> {
    var c = c_in;
    let l = ns_lum(c);
    let n = min(c.r, min(c.g, c.b));
    let x = max(c.r, max(c.g, c.b));
    if (n < 0.0) {
        let denom = l - n;
        if (denom != 0.0) {
            c = vec3<f32>(l) + (c - vec3<f32>(l, l, l)) * (l / denom);
        }
    }
    if (x > 1.0) {
        let denom = x - l;
        if (denom != 0.0) {
            c = vec3<f32>(l) + (c - vec3<f32>(l, l, l)) * ((1.0 - l) / denom);
        }
    }
    return c;
}

fn ns_set_lum(c: vec3<f32>, target_lum: f32) -> vec3<f32> {
    let d = target_lum - ns_lum(c);
    return ns_clip_color(c + vec3<f32>(d, d, d));
}

fn ns_sat(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

fn ns_set_sat(c: vec3<f32>, target_sat: f32) -> vec3<f32> {
    let c_min = min(c.r, min(c.g, c.b));
    let c_max = max(c.r, max(c.g, c.b));
    let current = c_max - c_min;
    if (current <= 0.0 || target_sat <= 0.0) {
        return vec3<f32>(c_min, c_min, c_min);
    }
    let scale = target_sat / current;
    return vec3<f32>(c_min, c_min, c_min) + (c - vec3<f32>(c_min, c_min, c_min)) * scale;
}

fn blend_hue_rgb(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    return ns_set_lum(ns_set_sat(cs, ns_sat(cb)), ns_lum(cb));
}

fn blend_saturation_rgb(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    return ns_set_lum(ns_set_sat(cb, ns_sat(cs)), ns_lum(cb));
}

fn blend_color_rgb(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    return ns_set_lum(cs, ns_lum(cb));
}

fn blend_luminosity_rgb(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    return ns_set_lum(cb, ns_lum(cs));
}

fn blend_darker_color_rgb(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    if (ns_lum(cb) <= ns_lum(cs)) { return cb; }
    return cs;
}

fn blend_lighter_color_rgb(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    if (ns_lum(cb) >= ns_lum(cs)) { return cb; }
    return cs;
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_hue(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    if (src.a <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = blend_hue_rgb(dst.rgb, src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_saturation(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    if (src.a <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = blend_saturation_rgb(dst.rgb, src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_color(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    if (src.a <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = blend_color_rgb(dst.rgb, src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_luminosity(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    if (src.a <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = blend_luminosity_rgb(dst.rgb, src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_darker_color(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    if (src.a <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = blend_darker_color_rgb(dst.rgb, src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

@compute @workgroup_size(16, 16, 1)
fn cs_blend_lighter_color(@builtin(global_invocation_id) gid: vec3<u32>) {
    let sx = i32(gid.x);
    let sy = i32(gid.y);
    if (sx >= i32(params.layer_w) || sy >= i32(params.layer_h)) { return; }
    let dx = params.layer_left + sx;
    let dy = params.layer_top + sy;
    if (dx < 0 || dy < 0 || dx >= i32(params.canvas_w) || dy >= i32(params.canvas_h)) { return; }
    let src = textureLoad(layer_tex, vec2<i32>(sx, sy), 0);
    if (src.a <= 0.0) { return; }
    let dst_coord = vec2<i32>(dx, dy);
    let dst = textureLoad(canvas_target, dst_coord);
    let blended = blend_lighter_color_rgb(dst.rgb, src.rgb);
    blend_store(dst_coord, src, dst, blended);
}

// Final pass: straight-alpha RGBA8 canvas -> premultiplied sRGB bytes for the
// renderer's SDR upload texture (canvas_target). Destination is a different texture
// bound to canvas_target; source is the finished canvas bound to layer_tex.
@compute @workgroup_size(16, 16, 1)
fn cs_premultiply(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.canvas_w || gid.y >= params.canvas_h) { return; }
    let coord = vec2<i32>(i32(gid.x), i32(gid.y));
    let src = textureLoad(layer_tex, coord, 0);
    let a = clamp(src.a, 0.0, 1.0);
    let rgb = clamp(src.rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * a;
    textureStore(canvas_target, coord, vec4<f32>(rgb, a));
}
