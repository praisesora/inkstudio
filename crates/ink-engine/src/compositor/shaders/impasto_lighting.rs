//! Live 120+ FPS Impasto 3D Heightfield Projection & Directional Relief Lighting WGSL Shaders.
//!
//! 1. `IMPASTO_HEIGHT_PROJECT_WGSL`: Projects sparse `256×256` `R16Float` impasto heightfield
//!    tiles (from `GpuTilePool::impasto_atlas` and/or an active live stroke's height tiles)
//!    into a viewport-space `R16Float` heightfield target.
//! 2. `IMPASTO_LIGHTING_WGSL`: Exact GPU port of InkStudio's sculptural 3D impasto relief shader
//!    (`NaturalPaintRenderer.ts`):
//!    - Hardware-bilinear 2D separable `[0.22, 0.56, 0.22]` pre-smoothed heightfield (silky oil crests!)
//!    - Document-space-invariant 3×3 Sobel normal derivation + centered directional diffuse
//!    - 5-tap directional 3D ray-marched cast self-shadows on paint ridges AND spatial cast drop
//!      shadows onto bare canvas / lower layers & semi-transparent paint edges
//!    - Bristle-valley micro-AO, subsurface scattering shadow floor, and chromatic shadow deepening
//!    - Specular shadow suppression, adaptive dark-pigment oil sheen + warm studio key lift, and
//!      two-lobe oil gloss (broad satin wrap + crisp glossy crest catchlights).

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
/// (`Rgba16Float` color + `R16Float` height -> lit `Rgba16Float`).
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

// Exact hardware-bilinear 2D separable Gaussian smoothing in 4 taps!
// Eliminates single-pixel stair-stepping so oil crests look buttery, liquid, and sculptural.
fn sample_smooth_h(
    uv: vec2<f32>,
    doc_step: vec2<f32>,
    min_uv: vec2<f32>,
    max_uv: vec2<f32>,
    depth_scale: f32,
) -> f32 {
    let o = doc_step * 0.52;
    let a = sample_raw_h(uv + vec2<f32>(-o.x, -o.y), min_uv, max_uv);
    let b = sample_raw_h(uv + vec2<f32>( o.x, -o.y), min_uv, max_uv);
    let c = sample_raw_h(uv + vec2<f32>(-o.x,  o.y), min_uv, max_uv);
    let d = sample_raw_h(uv + vec2<f32>( o.x,  o.y), min_uv, max_uv);
    return (a + b + c + d) * 0.25 * depth_scale;
}

// 6-tap directional 3D heightfield cast-shadow raymarcher with soft physical penumbra
fn eval_cast_shadow(
    uv: vec2<f32>,
    h_origin: f32,
    dl_uv: vec2<f32>,
    ray_slope: f32,
    shadow_scale: f32,
    doc_step: vec2<f32>,
    min_uv: vec2<f32>,
    max_uv: vec2<f32>,
    depth_scale: f32,
) -> f32 {
    var max_occ = 0.0;

    // Tap 0: 1.2 doc px (tight contact occlusion right next to thick ridge walls)
    var occ = sample_smooth_h(uv + dl_uv * 1.2, doc_step, min_uv, max_uv, depth_scale) - (h_origin + ray_slope * 1.2);
    if (occ > 0.0) {
        max_occ = max(max_occ, occ * 0.94);
    }
    // Tap 1: 2.5 doc px
    occ = sample_smooth_h(uv + dl_uv * 2.5, doc_step, min_uv, max_uv, depth_scale) - (h_origin + ray_slope * 2.5);
    if (occ > 0.0) {
        max_occ = max(max_occ, occ * 0.72);
    }
    // Tap 2: 4.1 doc px
    occ = sample_smooth_h(uv + dl_uv * 4.1, doc_step, min_uv, max_uv, depth_scale) - (h_origin + ray_slope * 4.1);
    if (occ > 0.0) {
        max_occ = max(max_occ, occ * 0.48);
    }
    // Tap 3: 5.9 doc px
    occ = sample_smooth_h(uv + dl_uv * 5.9, doc_step, min_uv, max_uv, depth_scale) - (h_origin + ray_slope * 5.9);
    if (occ > 0.0) {
        max_occ = max(max_occ, occ * 0.26);
    }
    // Tap 4: 7.8 doc px
    occ = sample_smooth_h(uv + dl_uv * 7.8, doc_step, min_uv, max_uv, depth_scale) - (h_origin + ray_slope * 7.8);
    if (occ > 0.0) {
        max_occ = max(max_occ, occ * 0.11);
    }
    // Tap 5: 9.6 doc px (soft far penumbra tail for tall palette-knife & impasto walls)
    occ = sample_smooth_h(uv + dl_uv * 9.6, doc_step, min_uv, max_uv, depth_scale) - (h_origin + ray_slope * 9.6);
    if (occ > 0.0) {
        max_occ = max(max_occ, occ * 0.035);
    }

    return clamp(max_occ * shadow_scale, 0.0, 1.0);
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
    let zoom_scale = clamp(u.params0.w, 0.25, 4.0);

    let tex_dims = max(vec2<f32>(1.0), vec2<f32>(textureDimensions(height_tex)));
    let inv_tex = vec2<f32>(1.0) / tex_dims;
    let min_uv = vec2<f32>(0.5) * inv_tex;
    let max_uv = max(min_uv, (u.viewport_size_phys - vec2<f32>(0.5)) * inv_tex);
    let uv = in.clip_pos.xy * inv_tex;

    // Document-space 1px step in UV space so normals & spatial cast shadows stay locked to artwork at every zoom!
    let doc_step = inv_tex * zoom_scale;
    let depth_scale = imp_depth * 1.75;

    let l = normalize(u.light_dir.xyz);
    let horiz_len = max(length(l.xy), 1e-4);
    let dl = l.xy / horiz_len;
    let dl_uv = dl * doc_step;
    let ray_slope = (l.z / horiz_len) * 0.088;

    let shadow_scale = 1.65 + imp_contrast * 1.50;
    let under_shadow_scale = 0.14 + imp_depth * 0.22;
    let shadow_rgb = vec3<f32>(24.0 / 255.0, 21.0 / 255.0, 32.0 / 255.0);

    // 1. Bare canvas / lower-layer pixel: thick impasto ridges cast real 3D spatial drop shadows!
    if (base.a <= 0.003) {
        if (imp_depth > 0.22) {
            let cast_s = eval_cast_shadow(
                uv,
                0.0,
                dl_uv,
                ray_slope,
                shadow_scale,
                doc_step,
                min_uv,
                max_uv,
                depth_scale,
            );
            if (cast_s > 0.05) {
                let shadow_a = min(0.28, pow(cast_s, 1.25) * under_shadow_scale);
                return vec4<f32>(shadow_rgb * shadow_a, shadow_a);
            }
        }
        return base;
    }

    // 2. Painted pixel: 3x3 smoothed Sobel normals + centered diffuse + 5-tap self-shadow +
    //    micro-AO + chromatic shadow deepening + adaptive dark-oil satin sheen & 2-lobe gloss!
    let dx = doc_step.x;
    let dy = doc_step.y;
    let h_tl = sample_smooth_h(uv + vec2<f32>(-dx, -dy), doc_step, min_uv, max_uv, depth_scale);
    let h_t  = sample_smooth_h(uv + vec2<f32>(0.0, -dy), doc_step, min_uv, max_uv, depth_scale);
    let h_tr = sample_smooth_h(uv + vec2<f32>( dx, -dy), doc_step, min_uv, max_uv, depth_scale);
    let h_l  = sample_smooth_h(uv + vec2<f32>(-dx, 0.0), doc_step, min_uv, max_uv, depth_scale);
    let h_c  = sample_smooth_h(uv,                        doc_step, min_uv, max_uv, depth_scale);
    let h_r  = sample_smooth_h(uv + vec2<f32>( dx, 0.0), doc_step, min_uv, max_uv, depth_scale);
    let h_bl = sample_smooth_h(uv + vec2<f32>(-dx,  dy), doc_step, min_uv, max_uv, depth_scale);
    let h_b  = sample_smooth_h(uv + vec2<f32>(0.0,  dy), doc_step, min_uv, max_uv, depth_scale);
    let h_br = sample_smooth_h(uv + vec2<f32>( dx,  dy), doc_step, min_uv, max_uv, depth_scale);

    let gx_paint = (h_tr + 2.0 * h_r + h_br) - (h_tl + 2.0 * h_l + h_bl);
    let gy_paint = (h_bl + 2.0 * h_b + h_br) - (h_tl + 2.0 * h_t + h_tr);

    if (h_c < 1e-4 && abs(gx_paint) + abs(gy_paint) < 1e-4) {
        return base;
    }

    let hp_raw = sample_raw_h(uv, min_uv, max_uv);
    let relief_scale = 4.0 + imp_depth * 8.0;
    let nx = -(gx_paint * relief_scale);
    let ny = -(gy_paint * relief_scale);
    let inv_nlen = inverseSqrt(nx * nx + ny * ny + 1.0);
    let n = vec3<f32>(nx * inv_nlen, ny * inv_nlen, inv_nlen);

    let grad_mag = sqrt(gx_paint * gx_paint + gy_paint * gy_paint);
    let slope_mask = min(1.0, grad_mag * 2.8);

    // Centered directional diffuse: flat paint (0,0,1) produces delta=0 (preserves true pigment hue!)
    let n_dot_l = dot(n, l);
    let raw_diff = n_dot_l - l.z;
    let diff_amp = 0.36 + imp_contrast * 0.52;
    let diffuse_delta = raw_diff * diff_amp;

    // Real directional 3D cast self-shadow from neighboring taller bristle ridges
    let cast_shadow = eval_cast_shadow(
        uv,
        h_c,
        dl_uv,
        ray_slope,
        shadow_scale,
        doc_step,
        min_uv,
        max_uv,
        depth_scale,
    );
    let cast_darken_scale = 0.30 + imp_contrast * 0.26;
    let cast_darken = cast_shadow * cast_darken_scale;

    // Deep bristle-valley micro-AO
    let avg_h = (h_t + h_b + h_l + h_r + (h_tl + h_tr + h_bl + h_br) * 0.5) * (1.0 / 6.0);
    let concavity = max(0.0, avg_h - h_c);
    let ao_scale = 1.0 + imp_contrast * 1.5;
    let ao = min(0.28, concavity * ao_scale);

    // Unpremultiply base color (straight sRGB 0..1)
    let alpha_in = clamp(base.a, 0.0, 1.0);
    let inv_a = 1.0 / max(alpha_in, 1e-5);
    var rgb = clamp(base.rgb * inv_a, vec3<f32>(0.0), vec3<f32>(1.0));
    let base_lum = dot(rgb, vec3<f32>(0.299, 0.587, 0.114));

    // Physical oil subsurface scattering floor: light translucent pigments hold rich luminous shadows!
    let sss_floor = 0.44 + base_lum * 0.18;
    let shade_mult = clamp(1.0 + diffuse_delta - ao - cast_darken, sss_floor, 1.28);

    // Chromatic richness in shadows: real oil crevices & cast shadows deepen in chroma instead of muddying!
    let shadow_amt = 1.0 - shade_mult;
    if (shadow_amt > 0.02) {
        let sat_boost = 1.0 + shadow_amt * 0.50;
        rgb = clamp(vec3<f32>(base_lum) + (rgb - vec3<f32>(base_lum)) * sat_boost, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Physically suppress specular reflections inside real directional cast shadows!
    let spec_vis = max(0.06, 1.0 - cast_shadow * 0.88);
    let oil_thickness_mask = min(1.0, 0.24 + hp_raw * 1.15) * spec_vis;

    // Adaptive sheen: dark/Prussian oil gets crisp sculptural studio sheen; bright oil gets soft creamy luster!
    let dark_sheen_boost = 1.55 - base_lum * 0.94;
    let spec_factor = slope_mask * oil_thickness_mask * dark_sheen_boost;
    let key_lift_base = (0.20 + imp_gloss * 0.30) * (0.45 + imp_contrast * 0.55) * (110.0 / 255.0);
    let key_lift = max(0.0, raw_diff) * spec_factor * key_lift_base;

    // Two-lobe oil sheen (broad satin wrap + crisp glossy crest catchlights)
    let h_vec = normalize(l + vec3<f32>(0.0, 0.0, 1.0));
    let n_dot_h = max(0.0, dot(n, h_vec));
    var total_spec = key_lift;
    if (n_dot_h > 0.0) {
        let satin_amp = (0.12 + imp_gloss * 0.24) * (0.45 + imp_depth * 0.60);
        let gloss_amp = imp_gloss * (0.24 + imp_depth * 0.44);
        let satin_exp = 10.0 + imp_gloss * 11.0;
        let gloss_exp = 30.0 + imp_gloss * 46.0;
        let s_pow = pow(n_dot_h, satin_exp);
        let g_pow = pow(n_dot_h, gloss_exp);
        total_spec = total_spec + (s_pow * satin_amp * (124.0 / 255.0) + g_pow * gloss_amp * (195.0 / 255.0)) * spec_factor;
    }

    // Warm studio highlight tint (#fffbf2) + rich sculpted shadows
    let warm_tint = vec3<f32>(1.0, 0.985, 0.955);
    var lit = clamp(rgb * shade_mult + warm_tint * total_spec, vec3<f32>(0.0), vec3<f32>(1.0));
    var out_a = alpha_in;

    // Subtle under-edge spatial cast shadow behind thick impasto edges (never darkens thin blended edges!)
    if (out_a < 0.98 && imp_depth > 0.22 && cast_shadow > 0.06) {
        let under_a = min(0.24, pow(cast_shadow, 1.25) * under_shadow_scale);
        let comb_a = out_a + under_a * (1.0 - out_a);
        if (comb_a > 0.001) {
            let bg_w = under_a * (1.0 - out_a);
            lit = clamp((lit * out_a + shadow_rgb * bg_w) / comb_a, vec3<f32>(0.0), vec3<f32>(1.0));
            out_a = comb_a;
        }
    }

    return vec4<f32>(lit * out_a, out_a);
}
"#;
