//! Live 120+ FPS Impasto 3D Heightfield Projection & Directional Relief Lighting WGSL Shaders.
//!
//! 1. `IMPASTO_HEIGHT_PROJECT_WGSL`: Projects sparse `256×256` `R16Float` impasto heightfield
//!    tiles (from `GpuTilePool::impasto_atlas` and/or an active live stroke's height tiles)
//!    into a viewport-space `R16Float` heightfield target.
//! 2. `IMPASTO_LIGHTING_WGSL`: Computes 3×3 smoothed Sobel normals from `R16Float`, directional
//!    diffuse lighting, 5-tap directional cast shadows, local concavity micro-AO, chromatic
//!    trough deepening, and 2-lobe Blinn-Phong gloss specular over the layer's `Rgba16Float`
//!    color surface.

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

/// Fullscreen scissored Impasto 3D Relief Lighting pass (`Rgba16Float` color + `R16Float` height -> lit `Rgba16Float`).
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

fn sample_height(uv: vec2<f32>, min_uv: vec2<f32>, max_uv: vec2<f32>) -> f32 {
    return max(textureSampleLevel(height_tex, lin_sampler, clamp(uv, min_uv, max_uv), 0.0).r, 0.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let coord = vec2<i32>(in.clip_pos.xy);
    let base = textureLoad(color_tex, coord, 0);
    if (base.a <= 1e-4 || u.params1.w < 0.5) {
        return base;
    }

    let tex_dims = max(vec2<f32>(1.0), vec2<f32>(textureDimensions(height_tex)));
    let inv_tex = vec2<f32>(1.0) / tex_dims;
    let min_uv = vec2<f32>(0.5) * inv_tex;
    let max_uv = max(min_uv, (u.viewport_size_phys - vec2<f32>(0.5)) * inv_tex);

    let depth = max(u.params0.x, 0.0);
    let gloss = clamp(u.params0.y, 0.0, 1.5);
    let contrast = clamp(u.params0.z, 0.0, 3.0);
    let step_px = clamp(u.params1.z, 1.0, 2.5);
    let dx = inv_tex.x * step_px;
    let dy = inv_tex.y * step_px;

    let uv = in.clip_pos.xy * inv_tex;
    // 3x3 height neighborhood for Sobel normal & concavity micro-AO
    let h00 = sample_height(uv + vec2<f32>(-dx, -dy), min_uv, max_uv);
    let h10 = sample_height(uv + vec2<f32>(0.0, -dy), min_uv, max_uv);
    let h20 = sample_height(uv + vec2<f32>( dx, -dy), min_uv, max_uv);
    let h01 = sample_height(uv + vec2<f32>(-dx, 0.0), min_uv, max_uv);
    let h11 = sample_height(uv, min_uv, max_uv);
    let h21 = sample_height(uv + vec2<f32>( dx, 0.0), min_uv, max_uv);
    let h02 = sample_height(uv + vec2<f32>(-dx,  dy), min_uv, max_uv);
    let h12 = sample_height(uv + vec2<f32>(0.0,  dy), min_uv, max_uv);
    let h22 = sample_height(uv + vec2<f32>( dx,  dy), min_uv, max_uv);

    let gx = (h20 + 2.0 * h21 + h22) - (h00 + 2.0 * h01 + h02);
    let gy = (h02 + 2.0 * h12 + h22) - (h00 + 2.0 * h10 + h20);

    if (h11 < 1e-4 && abs(gx) + abs(gy) < 1e-4) {
        return base;
    }

    // Lightly smoothed center height for stability against single-pixel quantization
    let h_avg = (h00 + h10 + h20 + h01 + h21 + h02 + h12 + h22) * 0.125;
    let h_smooth = h11 * 0.5 + h_avg * 0.5;

    let slope_scale = 3.8 * depth * contrast;
    let n = normalize(vec3<f32>(-gx * slope_scale, -gy * slope_scale, 1.0));
    let l = normalize(u.light_dir.xyz);
    let v = vec3<f32>(0.0, 0.0, 1.0);
    let h_vec = normalize(l + v);

    let ndotl = clamp(dot(n, l), 0.0, 1.0);
    let ndotl_flat = max(l.z, 0.15);
    // Relative directional shading normalized around flat canvas response (so flat pixels stay true to base color!)
    let rel_diff = (ndotl - ndotl_flat) / max(ndotl_flat, 0.25);

    // 5-tap directional cast shadow march toward light source
    let l_xy_len = max(length(l.xy), 1e-4);
    let march_dir = (l.xy / l_xy_len) * inv_tex * (1.8 * step_px);
    let slope_rise = max(l.z / l_xy_len, 0.25) * (0.28 / max(depth, 0.15));
    var shadow_occ = 0.0;
    for (var s: i32 = 1; s <= 5; s = s + 1) {
        let sf = f32(s);
        let h_tap = sample_height(uv + march_dir * sf, min_uv, max_uv);
        let excess = h_tap - (h_smooth + slope_rise * sf * 0.22);
        shadow_occ = max(shadow_occ, clamp(excess * 1.65, 0.0, 1.0));
    }
    let cast_shadow = 1.0 - shadow_occ * clamp(u.params1.y, 0.0, 0.65);

    // Micro-AO from local valley concavity
    let concavity = clamp((h_avg - h11) * 2.6, 0.0, 1.0);
    let micro_ao = 1.0 - concavity * clamp(u.params1.x, 0.0, 0.6) * 0.5;

    // Unpremultiply base color
    let inv_a = 1.0 / max(base.a, 1e-5);
    let straight = clamp(base.rgb * inv_a, vec3<f32>(0.0), vec3<f32>(1.0));

    // Diffuse relief modulation with subtle warm/cool oil shading & chromatic shadow richness
    let shade = clamp(1.0 + rel_diff * 0.54 * clamp(contrast, 0.2, 2.0), 0.48, 1.45) * cast_shadow * micro_ao;
    var lit = straight * shade;

    // Subtle chromatic saturation boost in recessed troughs (oil paint subsurface scattering)
    if (shade < 0.98) {
        let luma = dot(lit, vec3<f32>(0.2126, 0.7152, 0.0722));
        let shadow_amt = clamp((0.98 - shade) * 0.55, 0.0, 0.25);
        lit = mix(vec3<f32>(luma), lit, 1.0 + shadow_amt);
    }

    // 2-lobe Blinn-Phong specular highlight (broad satin oil sheen + tight ridge glint)
    let relief_mask = smoothstep(0.015, 0.22, h_smooth) * smoothstep(0.0, 0.18, abs(gx) + abs(gy) + h_smooth * 0.35);
    let ndoth = max(dot(n, h_vec), 0.0);
    let sheen = pow(ndoth, 14.0) * 0.12 * gloss;
    let glint = pow(ndoth, 56.0) * 0.42 * gloss;
    let spec = (sheen + glint) * relief_mask * cast_shadow * clamp(contrast, 0.2, 2.2);
    // Warm tungsten-daylight specular slightly tinted toward paint color for satin oil realism
    let spec_tint = mix(vec3<f32>(1.0, 0.99, 0.97), straight, 0.15);
    lit = clamp(lit + spec_tint * spec, vec3<f32>(0.0), vec3<f32>(1.0));

    return vec4<f32>(lit * base.a, base.a);
}
"#;
