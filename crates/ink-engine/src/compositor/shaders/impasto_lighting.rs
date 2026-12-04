//! Live 120+ FPS Impasto 3D Heightfield Projection & Directional Relief Lighting WGSL Shaders.
//!
//! 1. `IMPASTO_HEIGHT_PROJECT_WGSL`: Projects sparse `256×256` `R16Float` impasto heightfield
//!    tiles (from `GpuTilePool::impasto_atlas` and/or an active live stroke's height tiles)
//!    into a viewport-space `R16Float` heightfield target.
//! 2. `IMPASTO_LIGHTING_WGSL`: Sculptural 3D impasto relief shader:
//!    - Bilinear pre-smoothed heightfield interpreted as physical paint thickness (document px)
//!    - Document-space-invariant normalized 3×3 Sobel slopes (normals never saturate)
//!    - Flat-normalized Lambert diffuse, soft ray-marched self shadows and groove AO
//!    - Two-lobe oil sheen (satin + crisp wet catchlights on bristle crests)
//!    - Soft drop shadows onto bare canvas / lower layers & semi-transparent paint edges

/// Projects sparse `256×256` `R16Float` height tiles (from both base layer atlas and optional live
/// stroke atlas) into a viewport `R16Float` surface with seamless cross-tile 3×3 neighbor bilinear
/// sampling (zero 256×256 tile-edge Sobel seams) and strict document-bounds clipping.
pub const IMPASTO_HEIGHT_PROJECT_WGSL: &str = r#"
struct ImpastoProjUniforms {
    viewport_size_phys: vec2<f32>,
    doc_size: vec2<f32>,
    pan_css: vec2<f32>,
    zoom: f32,
    rotation_rad: f32,
    flip: vec2<f32>,
    dpr: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> u: ImpastoProjUniforms;
@group(0) @binding(1) var base_height_atlas: texture_2d_array<f32>;
@group(0) @binding(2) var live_height_atlas: texture_2d_array<f32>;

// Encoded slot convention:
//   0  => empty/unallocated tile (height = 0.0)
//  >0  => base_height_atlas slice (val - 1)
//  <0  => live_height_atlas slice ((-val) - 1)
struct ImpastoTileInst {
    @location(0) doc_origin: vec2<f32>,
    @location(1) tile_span: f32,
    @location(2) slot_center: i32,
    @location(3) neighbors_cardinal: vec4<i32>, // (L, R, T, B)
    @location(4) neighbors_diag: vec4<i32>,     // (TL, TR, BL, BR)
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) doc_coord: vec2<f32>,
    @location(2) @interpolate(flat) slot_center: i32,
    @location(3) @interpolate(flat) neighbors_cardinal: vec4<i32>,
    @location(4) @interpolate(flat) neighbors_diag: vec4<i32>,
};

fn doc_to_ndc(doc_px: vec2<f32>) -> vec2<f32> {
    let centered = (doc_px - u.doc_size * 0.5) * u.flip;
    let c = cos(u.rotation_rad);
    let s = sin(u.rotation_rad);
    let rot = vec2<f32>(
        centered.x * c - centered.y * s,
        centered.x * s + centered.y * c,
    );
    let screen_phys = (rot * u.zoom + u.pan_css) * u.dpr;
    let ndc_x = (screen_phys.x / max(u.viewport_size_phys.x, 1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_phys.y / max(u.viewport_size_phys.y, 1.0)) * 2.0;
    return vec2<f32>(ndc_x, ndc_y);
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: ImpastoTileInst) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let uv = corners[vid];
    let doc_px = inst.doc_origin + uv * inst.tile_span;
    var out: VsOut;
    out.clip_pos = vec4<f32>(doc_to_ndc(doc_px), 0.0, 1.0);
    out.uv = uv;
    out.doc_coord = doc_px;
    out.slot_center = inst.slot_center;
    out.neighbors_cardinal = inst.neighbors_cardinal;
    out.neighbors_diag = inst.neighbors_diag;
    return out;
}

fn load_encoded_slot(enc: i32, local_px: vec2<i32>) -> f32 {
    if (enc == 0) {
        return 0.0;
    }
    if (enc > 0) {
        return max(textureLoad(base_height_atlas, local_px, enc - 1, 0).r, 0.0);
    }
    return max(textureLoad(live_height_atlas, local_px, (-enc) - 1, 0).r, 0.0);
}

fn sample_local_with_neighbors(
    lx: i32,
    ly: i32,
    slot_c: i32,
    card: vec4<i32>,
    diag: vec4<i32>,
) -> f32 {
    var enc = slot_c;
    var px = lx;
    var py = ly;
    if (lx < 0) {
        px = lx + 256;
        if (ly < 0) {
            py = ly + 256;
            enc = diag.x; // TL
        } else if (ly >= 256) {
            py = ly - 256;
            enc = diag.z; // BL
        } else {
            enc = card.x; // L
        }
    } else if (lx >= 256) {
        px = lx - 256;
        if (ly < 0) {
            py = ly + 256;
            enc = diag.y; // TR
        } else if (ly >= 256) {
            py = ly - 256;
            enc = diag.w; // BR
        } else {
            enc = card.y; // R
        }
    } else if (ly < 0) {
        py = ly + 256;
        enc = card.z; // T
    } else if (ly >= 256) {
        py = ly - 256;
        enc = card.w; // B
    }
    return load_encoded_slot(enc, clamp(vec2<i32>(px, py), vec2<i32>(0), vec2<i32>(255)));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if (
        in.doc_coord.x < 0.0 ||
        in.doc_coord.y < 0.0 ||
        in.doc_coord.x >= u.doc_size.x ||
        in.doc_coord.y >= u.doc_size.y
    ) {
        discard;
    }

    let p = in.uv * 256.0 - vec2<f32>(0.5);
    let p_floor = floor(p);
    let i0 = vec2<i32>(p_floor);
    let i1 = i0 + vec2<i32>(1, 1);
    let f = clamp(p - p_floor, vec2<f32>(0.0), vec2<f32>(1.0));

    let h00 = sample_local_with_neighbors(i0.x, i0.y, in.slot_center, in.neighbors_cardinal, in.neighbors_diag);
    let h10 = sample_local_with_neighbors(i1.x, i0.y, in.slot_center, in.neighbors_cardinal, in.neighbors_diag);
    let h01 = sample_local_with_neighbors(i0.x, i1.y, in.slot_center, in.neighbors_cardinal, in.neighbors_diag);
    let h11 = sample_local_with_neighbors(i1.x, i1.y, in.slot_center, in.neighbors_cardinal, in.neighbors_diag);

    let h = mix(mix(h00, h10, f.x), mix(h01, h11, f.x), f.y);
    return vec4<f32>(max(h, 0.0), 0.0, 0.0, 1.0);
}
"#;

/// Fullscreen scissored Impasto 3D Relief Lighting + Spatial Cast Shadows pass
/// (`Rgba16Float` premultiplied color + `R16Float` height -> lit `Rgba16Float`).
///
/// Height is interpreted as physical paint thickness: `h * depth_px` document pixels. All slopes are
/// true `dh/dx` derivatives (normalized Sobel), so normals never saturate and the relief keeps smooth,
/// continuous gradients at every zoom level. Shading model:
/// - Lambert diffuse normalized to flat paint (flat paint keeps its exact pigment color)
/// - Two-lobe Blinn-Phong oil sheen (soft satin + crisp wet catchlights on bristle crests)
/// - Soft ray-marched self-shadowing along the light direction + gentle groove ambient occlusion
/// - Subtle drop shadows cast by thick ridges onto bare canvas / thin paint edges
pub const IMPASTO_LIGHTING_WGSL: &str = r#"
struct ImpastoLightUniforms {
    viewport_size_phys: vec2<f32>,
    inv_viewport_size: vec2<f32>,
    // Pre-normalized directional light vector transformed into screen space (x right, y down, z up).
    light_dir: vec4<f32>,
    // params0: (depth, gloss, relief_contrast, zoom_scale)
    params0: vec4<f32>,
    // params1: (ao_strength, shadow_strength, step_px, enable_flag)
    params1: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: ImpastoLightUniforms;
@group(0) @binding(1) var color_tex: texture_2d<f32>;
@group(0) @binding(2) var height_tex: texture_2d<f32>;
@group(0) @binding(3) var lin_sampler: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pos[vid];
    var out: VsOut;
    out.clip_pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn sample_raw_h(uv: vec2<f32>, min_uv: vec2<f32>, max_uv: vec2<f32>) -> f32 {
    return max(textureSampleLevel(height_tex, lin_sampler, clamp(uv, min_uv, max_uv), 0.0).r, 0.0);
}

// 4-tap bilinear box (~[1 2 1] tent at document scale): removes single-texel stair steps so paint
// crests stay buttery while every bristle groove survives.
fn sample_smooth_h(uv: vec2<f32>, doc_step: vec2<f32>, min_uv: vec2<f32>, max_uv: vec2<f32>) -> f32 {
    let o = doc_step * 0.5;
    let a = sample_raw_h(uv + vec2<f32>(-o.x, -o.y), min_uv, max_uv);
    let b = sample_raw_h(uv + vec2<f32>( o.x, -o.y), min_uv, max_uv);
    let c = sample_raw_h(uv + vec2<f32>(-o.x,  o.y), min_uv, max_uv);
    let d = sample_raw_h(uv + vec2<f32>( o.x,  o.y), min_uv, max_uv);
    return (a + b + c + d) * 0.25;
}

// Soft heightfield shadow: marches toward the light and measures how far nearby paint rises above
// the light ray (in document px of paint thickness). Returns occlusion in [0, 1].
fn eval_shadow(
    uv: vec2<f32>,
    h0_px: f32,
    dl_uv: vec2<f32>,
    tan_elev: f32,
    depth_px: f32,
    doc_step: vec2<f32>,
    min_uv: vec2<f32>,
    max_uv: vec2<f32>,
) -> f32 {
    var occ = 0.0;
    var d = 1.0;
    for (var i: i32 = 0; i < 7; i = i + 1) {
        let h_s = sample_smooth_h(uv + dl_uv * d, doc_step, min_uv, max_uv) * depth_px;
        let above = h_s - (h0_px + d * tan_elev);
        // Penumbra widens with distance -> soft, physically plausible contact shadows
        let pen = 0.22 + d * 0.11;
        let falloff = 1.0 - d / 13.0;
        occ = max(occ, clamp(above / pen, 0.0, 1.0) * falloff);
        d = d + 1.0 + f32(i) * 0.35;
    }
    return occ;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let coord = vec2<i32>(in.clip_pos.xy);
    let base = textureLoad(color_tex, coord, 0);
    if (u.params1.w < 0.5) {
        return base;
    }

    let imp_depth = clamp(u.params0.x, 0.0, 2.5);
    if (imp_depth <= 0.01) {
        return base;
    }
    let imp_gloss = clamp(u.params0.y, 0.0, 1.5);
    let imp_contrast = clamp(u.params0.z, 0.0, 3.0);
    let zoom_scale = clamp(u.params0.w, 0.25, 32.0);

    let tex_dims = max(vec2<f32>(1.0), vec2<f32>(textureDimensions(height_tex)));
    let inv_tex = vec2<f32>(1.0) / tex_dims;
    let min_uv = vec2<f32>(0.5) * inv_tex;
    let max_uv = max(min_uv, (u.viewport_size_phys - vec2<f32>(0.5)) * inv_tex);
    let uv = in.clip_pos.xy * inv_tex;

    // One document pixel in UV space -> relief stays locked to the artwork at every zoom level.
    let doc_step = inv_tex * zoom_scale;
    // Paint thickness scale: stored height 1.0 == `depth_px` document pixels of oil.
    let depth_px = 0.45 + imp_depth * 3.1;

    let l = normalize(u.light_dir.xyz);
    let horiz_len = max(length(l.xy), 1e-4);
    let dl_uv = (l.xy / horiz_len) * doc_step;
    let tan_elev = l.z / horiz_len;
    let shadow_rgb = vec3<f32>(0.075, 0.066, 0.095);

    // 1. Bare canvas / lower-layer pixel: thick ridges cast soft drop shadows onto the support.
    if (base.a <= 0.003) {
        if (imp_depth > 0.2) {
            let s = eval_shadow(uv, 0.0, dl_uv, tan_elev, depth_px, doc_step, min_uv, max_uv);
            let shadow_a = s * (0.08 + imp_contrast * 0.10) * min(1.0, imp_depth);
            if (shadow_a > 0.004) {
                return vec4<f32>(shadow_rgb * shadow_a, shadow_a);
            }
        }
        return base;
    }

    // 2. Painted pixel: normalized Sobel slope (true dh/dx in px/px)
    let dx = doc_step.x;
    let dy = doc_step.y;
    let h_tl = sample_smooth_h(uv + vec2<f32>(-dx, -dy), doc_step, min_uv, max_uv);
    let h_t  = sample_smooth_h(uv + vec2<f32>(0.0, -dy), doc_step, min_uv, max_uv);
    let h_tr = sample_smooth_h(uv + vec2<f32>( dx, -dy), doc_step, min_uv, max_uv);
    let h_l  = sample_smooth_h(uv + vec2<f32>(-dx, 0.0), doc_step, min_uv, max_uv);
    let h_c  = sample_smooth_h(uv,                        doc_step, min_uv, max_uv);
    let h_r  = sample_smooth_h(uv + vec2<f32>( dx, 0.0), doc_step, min_uv, max_uv);
    let h_bl = sample_smooth_h(uv + vec2<f32>(-dx,  dy), doc_step, min_uv, max_uv);
    let h_b  = sample_smooth_h(uv + vec2<f32>(0.0,  dy), doc_step, min_uv, max_uv);
    let h_br = sample_smooth_h(uv + vec2<f32>( dx,  dy), doc_step, min_uv, max_uv);

    let gx = ((h_tr + 2.0 * h_r + h_br) - (h_tl + 2.0 * h_l + h_bl)) * (0.125 * depth_px);
    let gy = ((h_bl + 2.0 * h_b + h_br) - (h_tl + 2.0 * h_t + h_tr)) * (0.125 * depth_px);

    if (h_c < 1e-4 && abs(gx) + abs(gy) < 1e-4) {
        return base;
    }

    // Unpremultiply base color (straight sRGB 0..1)
    let alpha_in = clamp(base.a, 0.0, 1.0);
    var rgb = clamp(base.rgb / max(alpha_in, 1e-5), vec3<f32>(0.0), vec3<f32>(1.0));
    let base_lum = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));

    // Relief contrast exaggerates perceived slope without ever saturating the normal
    let slope_gain = 0.85 + imp_contrast * 0.55;
    let n = normalize(vec3<f32>(-gx * slope_gain, -gy * slope_gain, 1.0));
    let n_dot_l = dot(n, l);

    // Lambert relative to flat paint: flat == 1.0 (keeps true pigment hue), lit flanks brighten,
    // flanks turned away from the light fall into soft shade.
    let lambert = max(n_dot_l, 0.0) / max(l.z, 0.05);
    let diff_amp = 0.48 + imp_contrast * 0.30;
    var shade = 1.0 + (lambert - 1.0) * diff_amp;

    // Soft self-shadow from taller neighboring ridges
    let h_c_px = h_c * depth_px;
    let shadow = eval_shadow(uv, h_c_px, dl_uv, tan_elev, depth_px, doc_step, min_uv, max_uv);
    shade = shade * (1.0 - shadow * (0.24 + imp_contrast * 0.18));

    // Groove ambient occlusion (concavity in px of paint)
    let ring = (h_t + h_b + h_l + h_r) * 0.25 * 0.6 + (h_tl + h_tr + h_bl + h_br) * 0.25 * 0.4;
    let concavity = max(0.0, ring - h_c) * depth_px;
    shade = shade * (1.0 - min(0.22, concavity * (0.45 + imp_contrast * 0.35)));

    // Translucent oil keeps luminous shadows (never crushes to black)
    shade = clamp(shade, 0.50 + base_lum * 0.14, 1.45);

    // Slightly richer chroma inside shadows instead of muddy gray
    let shadow_amt = clamp(1.0 - shade, 0.0, 1.0);
    if (shadow_amt > 0.01) {
        rgb = clamp(vec3<f32>(base_lum) + (rgb - vec3<f32>(base_lum)) * (1.0 + shadow_amt * 0.35), vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Matte-satin to wet oil sheen: scales cleanly to zero at matte gloss=0 (no plastic spikes
    // on matte gouache/alla-prima oil), stays velvety satin in 0.15..0.38, and adds crisp
    // wet linseed catchlights only at higher gloss!
    let h_vec = normalize(l + vec3<f32>(0.0, 0.0, 1.0));
    let n_dot_h = max(dot(n, h_vec), 0.0);
    let body = smoothstep(0.02, 0.30, h_c_px / max(depth_px, 0.001) + 0.08) * smoothstep(0.05, 0.6, alpha_in);
    let lit_vis = (1.0 - shadow * 0.9) * smoothstep(-0.05, 0.25, n_dot_l);
    let gloss_norm = clamp(imp_gloss, 0.0, 1.5);
    let satin_exp = 8.0 + gloss_norm * 12.0;
    let gloss_exp = 24.0 + gloss_norm * 42.0;
    let satin_amp = smoothstep(0.02, 0.45, gloss_norm) * (0.04 + gloss_norm * 0.16);
    let wet_amp = pow(clamp(gloss_norm, 0.0, 1.3), 1.85) * 0.92;
    let satin = pow(n_dot_h, satin_exp) * satin_amp;
    let catch_light = pow(n_dot_h, gloss_exp) * wet_amp;
    // Flat paint facing the viewer shows only a faint satin haze; crests catch subtle highlights
    let flat_h = pow(h_vec.z, satin_exp) * satin_amp;
    let spec = max(0.0, satin - flat_h * 0.85 + catch_light) * body * lit_vis * min(1.0, 0.45 + imp_depth * 0.65);

    // Lit flanks of saturated paint cannot brighten by scaling alone (channels clip): real paint
    // turned toward the light reads lighter and slightly toward the light's color.
    let lift = max(shade - 1.0, 0.0);
    let warm_tint = vec3<f32>(1.0, 0.985, 0.955);
    let spec_tint = mix(rgb, warm_tint, 0.84);
    let diffuse = rgb * shade + (warm_tint - rgb) * clamp(lift * 0.38, 0.0, 0.35);
    var lit = clamp(diffuse + spec_tint * spec, vec3<f32>(0.0), vec3<f32>(1.0));
    var out_a = alpha_in;

    // Drop shadow under thin / semi-transparent paint edges next to thick ridges
    if (out_a < 0.98 && imp_depth > 0.2) {
        let s_under = eval_shadow(uv, 0.0, dl_uv, tan_elev, depth_px, doc_step, min_uv, max_uv);
        let under_a = s_under * (0.08 + imp_contrast * 0.10) * min(1.0, imp_depth);
        if (under_a > 0.004) {
            let comb_a = out_a + under_a * (1.0 - out_a);
            let bg_w = under_a * (1.0 - out_a);
            lit = clamp((lit * out_a + shadow_rgb * bg_w) / max(comb_a, 1e-5), vec3<f32>(0.0), vec3<f32>(1.0));
            out_a = comb_a;
        }
    }

    return vec4<f32>(lit * out_a, out_a);
}
"#;
