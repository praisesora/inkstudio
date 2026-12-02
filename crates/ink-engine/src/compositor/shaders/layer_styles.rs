//! Non-destructive GPU Layer Styles WGSL shaders:
//! 1. `SEPARABLE_ALPHA_BLUR_WGSL`: Two-pass separable Gaussian blur (Horizontal + Vertical)
//!    for smooth, artifact-free Drop Shadow and Outer Glow alpha halos.
//! 2. `LAYER_STYLES_COMPOSITE_WGSL`: Evaluates `stroke` (`outside` / `inside` / `center`),
//!    `dropShadow`, and `outerGlow` in exact Photoshop/InkStudio stacking order.

pub const SEPARABLE_ALPHA_BLUR_WGSL: &str = r#"
struct BlurUniforms {
    viewport_size_phys: vec2<f32>,
    direction: vec2<f32>, // (1, 0) for horizontal pass, (0, 1) for vertical pass
    params: vec4<f32>,    // x = radius_px
};

@group(0) @binding(0) var<uniform> u: BlurUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.uv = vec2<f32>(x, y);
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = vec2<f32>(1.0) / max(vec2<f32>(1.0), u.viewport_size_phys);
    let radius = max(0.0, u.params.x);
    if (radius <= 0.25) {
        let a = textureSampleLevel(src_tex, linear_sampler, in.uv, 0.0).a;
        return vec4<f32>(0.0, 0.0, 0.0, a);
    }

    // Clamp tap count to 16 symmetric pairs (33 taps) with adaptive stride for huge blur radii
    let sigma = max(0.5, radius * 0.45);
    let inv_two_sigma2 = 0.5 / (sigma * sigma);
    let max_taps = 16;
    let step_px = max(1.0, radius / f32(max_taps));
    let dir_uv = u.direction * texel;

    var sum_a = textureSampleLevel(src_tex, linear_sampler, in.uv, 0.0).a;
    var sum_w = 1.0;

    for (var i: i32 = 1; i <= max_taps; i = i + 1) {
        let dist = f32(i) * step_px;
        if (dist > radius + step_px * 0.5) {
            break;
        }
        let w = exp(-(dist * dist) * inv_two_sigma2);
        let off = dir_uv * dist;
        let a_pos = textureSampleLevel(src_tex, linear_sampler, in.uv + off, 0.0).a;
        let a_neg = textureSampleLevel(src_tex, linear_sampler, in.uv - off, 0.0).a;
        sum_a += (a_pos + a_neg) * w;
        sum_w += 2.0 * w;
    }

    let blurred_a = clamp(sum_a / max(0.0001, sum_w), 0.0, 1.0);
    return vec4<f32>(0.0, 0.0, 0.0, blurred_a);
}
"#;

pub const LAYER_STYLES_COMPOSITE_WGSL: &str = r#"
struct LayerStylesUniforms {
    viewport_size_phys: vec2<f32>,
    shadow_offset_px: vec2<f32>,
    // params0 = [layer_opacity, stroke_size_px, glow_blur_px, glow_spread]
    params0: vec4<f32>,
    // params1 = [shadow_blur_px, shadow_spread, _pad, _pad]
    params1: vec4<f32>,
    // flags = [stroke_enabled, stroke_position (0=out,1=in,2=center), glow_enabled, shadow_enabled]
    flags: vec4<u32>,
    stroke_color: vec4<f32>, // rgb + stroke opacity
    glow_color: vec4<f32>,   // rgb + glow opacity
    shadow_color: vec4<f32>, // rgb + shadow opacity
};

@group(0) @binding(0) var<uniform> u: LayerStylesUniforms;
@group(0) @binding(1) var layer_tex: texture_2d<f32>;
@group(0) @binding(2) var shadow_blur_tex: texture_2d<f32>;
@group(0) @binding(3) var glow_blur_tex: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.uv = vec2<f32>(x, y);
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return out;
}

fn compute_stroke_coverage(
    uv: vec2<f32>,
    center_alpha: f32,
    radius_px: f32,
    position: u32,
    texel: vec2<f32>,
) -> f32 {
    if (radius_px <= 0.0) {
        return 0.0;
    }

    // 24 angular directions * 6 radial steps gives smooth circular outlines with clean AA
    let angle_step = 0.26179939; // 2*PI / 24

    // Outside stroke (0)
    if (position == 0u) {
        if (center_alpha >= 0.99) {
            return 0.0;
        }
        var min_inside_dist = radius_px + 1.0;
        for (var i: i32 = 0; i < 24; i = i + 1) {
            let ang = f32(i) * angle_step;
            let dir = vec2<f32>(cos(ang), sin(ang));
            for (var j: i32 = 1; j <= 6; j = j + 1) {
                let dist = radius_px * (f32(j) / 6.0);
                let s_uv = uv + dir * (dist * texel);
                if (textureSampleLevel(layer_tex, linear_sampler, s_uv, 0.0).a > 0.5) {
                    if (dist < min_inside_dist) {
                        min_inside_dist = dist;
                    }
                    break;
                }
            }
        }
        if (min_inside_dist <= radius_px) {
            return clamp(radius_px - min_inside_dist + 1.0, 0.0, 1.0) * (1.0 - center_alpha);
        }
        return 0.0;
    }

    // Inside stroke (1)
    if (position == 1u) {
        if (center_alpha < 0.01) {
            return 0.0;
        }
        var min_outside_dist = radius_px + 1.0;
        for (var i: i32 = 0; i < 24; i = i + 1) {
            let ang = f32(i) * angle_step;
            let dir = vec2<f32>(cos(ang), sin(ang));
            for (var j: i32 = 1; j <= 6; j = j + 1) {
                let dist = radius_px * (f32(j) / 6.0);
                let s_uv = uv + dir * (dist * texel);
                if (textureSampleLevel(layer_tex, linear_sampler, s_uv, 0.0).a < 0.5) {
                    if (dist < min_outside_dist) {
                        min_outside_dist = dist;
                    }
                    break;
                }
            }
        }
        if (min_outside_dist <= radius_px) {
            return clamp(radius_px - min_outside_dist + 1.0, 0.0, 1.0) * center_alpha;
        }
        return 0.0;
    }

    // Center stroke (2): half outside, half inside
    let half_r = max(0.5, radius_px * 0.5);
    if (center_alpha < 0.5) {
        var min_inside_dist = half_r + 1.0;
        for (var i: i32 = 0; i < 24; i = i + 1) {
            let ang = f32(i) * angle_step;
            let dir = vec2<f32>(cos(ang), sin(ang));
            for (var j: i32 = 1; j <= 6; j = j + 1) {
                let dist = half_r * (f32(j) / 6.0);
                let s_uv = uv + dir * (dist * texel);
                if (textureSampleLevel(layer_tex, linear_sampler, s_uv, 0.0).a >= 0.5) {
                    if (dist < min_inside_dist) {
                        min_inside_dist = dist;
                    }
                    break;
                }
            }
        }
        if (min_inside_dist <= half_r) {
            return clamp(half_r - min_inside_dist + 1.0, 0.0, 1.0);
        }
        return 0.0;
    } else {
        var min_outside_dist = half_r + 1.0;
        for (var i: i32 = 0; i < 24; i = i + 1) {
            let ang = f32(i) * angle_step;
            let dir = vec2<f32>(cos(ang), sin(ang));
            for (var j: i32 = 1; j <= 6; j = j + 1) {
                let dist = half_r * (f32(j) / 6.0);
                let s_uv = uv + dir * (dist * texel);
                if (textureSampleLevel(layer_tex, linear_sampler, s_uv, 0.0).a < 0.5) {
                    if (dist < min_outside_dist) {
                        min_outside_dist = dist;
                    }
                    break;
                }
            }
        }
        if (min_outside_dist <= half_r) {
            return clamp(half_r - min_outside_dist + 1.0, 0.0, 1.0);
        }
        return 0.0;
    }
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = vec2<f32>(1.0) / max(vec2<f32>(1.0), u.viewport_size_phys);
    let px_coord = clamp(
        vec2<i32>(in.pos.xy),
        vec2<i32>(0),
        max(vec2<i32>(0), vec2<i32>(u.viewport_size_phys) - vec2<i32>(1)),
    );
    let center_sample = textureLoad(layer_tex, px_coord, 0);
    let center_alpha = clamp(center_sample.a, 0.0, 1.0);

    // 1. Drop Shadow (sampled from separable Gaussian blur pass shifted by shadow_offset_px)
    var shadow_alpha = 0.0;
    if (u.flags.w != 0u) {
        let shadow_uv = in.uv - u.shadow_offset_px * texel;
        if (
            shadow_uv.x >= 0.0 && shadow_uv.x <= 1.0 &&
            shadow_uv.y >= 0.0 && shadow_uv.y <= 1.0
        ) {
            var raw_a: f32;
            if (u.params1.x <= 0.5) {
                raw_a = textureSampleLevel(layer_tex, linear_sampler, shadow_uv, 0.0).a;
            } else {
                raw_a = textureSampleLevel(shadow_blur_tex, linear_sampler, shadow_uv, 0.0).a;
            }
            let spread_factor = max(0.01, 1.0 - u.params1.y * 0.95);
            shadow_alpha = clamp(raw_a / spread_factor, 0.0, 1.0) * u.shadow_color.a;
        }
    }

    // 2. Outer Glow (sampled from separable Gaussian blur pass)
    var glow_alpha = 0.0;
    if (u.flags.z != 0u && center_alpha < 0.99) {
        let raw_g = textureSampleLevel(glow_blur_tex, linear_sampler, in.uv, 0.0).a;
        let spread_factor = max(0.01, 1.0 - u.params0.w * 0.95);
        let glow_val = clamp(raw_g / spread_factor, 0.0, 1.0);
        glow_alpha = glow_val * (1.0 - center_alpha) * u.glow_color.a;
    }

    // 3. Stroke
    var stroke_cov = 0.0;
    if (u.flags.x != 0u) {
        stroke_cov = compute_stroke_coverage(in.uv, center_alpha, u.params0.y, u.flags.y, texel);
    }

    // Standard Photoshop / InkStudio stacking order:
    // Drop Shadow -> Outer Glow -> Outside/Outer-Center Stroke -> Layer Body -> Inside/Inner-Center Stroke
    var composite = vec4<f32>(0.0);

    if (u.flags.w != 0u && shadow_alpha > 0.001) {
        composite = vec4<f32>(u.shadow_color.rgb * shadow_alpha, shadow_alpha);
    }

    if (u.flags.z != 0u && glow_alpha > 0.001) {
        let glow = vec4<f32>(u.glow_color.rgb * glow_alpha, glow_alpha);
        composite = glow + composite * (1.0 - glow.a);
    }

    let is_outside_or_center = (u.flags.y == 0u) || (u.flags.y == 2u && center_alpha < 0.5);
    if (u.flags.x != 0u && is_outside_or_center && stroke_cov > 0.001) {
        let s_a = stroke_cov * u.stroke_color.a;
        let strk = vec4<f32>(u.stroke_color.rgb * s_a, s_a);
        composite = strk + composite * (1.0 - strk.a);
    }

    if (center_sample.a > 0.001) {
        composite = center_sample + composite * (1.0 - center_sample.a);
    }

    let is_inside_or_center = (u.flags.y == 1u) || (u.flags.y == 2u && center_alpha >= 0.5);
    if (u.flags.x != 0u && is_inside_or_center && stroke_cov > 0.001) {
        let s_a = stroke_cov * u.stroke_color.a;
        let strk = vec4<f32>(u.stroke_color.rgb * s_a, s_a);
        composite = strk + composite * (1.0 - strk.a);
    }

    composite *= u.params0.x;
    if (composite.a < 0.0005) {
        discard;
    }
    return composite;
}
"#;
