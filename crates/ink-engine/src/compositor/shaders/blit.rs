//! Fullscreen `Rgba16Float` surface blit / folder composite / live-stroke merge WGSL shader.
//!
//! Handles:
//! - Isolated folder & comic frame-folder compositing onto parent target (all 28 blend modes)
//! - Baked 3-slice stack cache compositing (`below_active_cache`, `active_unit_surface`, `above_active_cache`)
//! - Optional full-doc `R8Unorm` folder mask evaluation via exact inverse camera projection
//! - Optional continuous-alpha `clip_mask_tex` clipping (for clipping-mask chains and comic frame polygon masks)
//! - Live stroke in-stack compositing onto an active layer (`combine_op`: normal / erase / alpha-lock)

use super::blend_modes::BLEND_MODES_WGSL;

pub fn build_blit_shader_wgsl() -> String {
    build_blit_shader_wgsl_impl(true)
}

/// Fast-path fullscreen blit shader for `BlendMode::Normal` (used for stack caches & normal folders).
pub fn build_blit_normal_shader_wgsl() -> String {
    build_blit_shader_wgsl_impl(false)
}

fn build_blit_shader_wgsl_impl(include_blend_modes: bool) -> String {
    let blend_defs = if include_blend_modes {
        BLEND_MODES_WGSL
    } else {
        ""
    };
    let blend_eval_block = if include_blend_modes {
        r#"    let blend_mode = u.flags.x;
    let has_backdrop = u.flags.y;
    if (has_backdrop != 0u && blend_mode != 0u && blend_mode != 12u) {
        let dst_premul = textureLoad(backdrop_tex, px_coord, 0);
        var cb = vec3<f32>(1.0);
        if (dst_premul.a > 0.0005) {
            cb = clamp(dst_premul.rgb / dst_premul.a, vec3<f32>(0.0), vec3<f32>(1.0));
        }
        let blended = evaluate_blend_mode(cb, cs, blend_mode);
        if (clip_mode == 2u) {
            // Hardware source-atop multiplies output RGB by dst_a, so no src-outside-dst mix!
            cs = blended;
        } else {
            let dst_a = clamp(dst_premul.a, 0.0, 1.0);
            cs = mix(cs, blended, dst_a);
        }
    }"#
    } else {
        ""
    };
    format!(
        r#"
struct BlitUniforms {{
    viewport_size_phys: vec2<f32>,
    doc_size: vec2<f32>,
    pan_css: vec2<f32>,
    zoom: f32,
    rotation_rad: f32,
    flip: vec2<f32>,
    dpr: f32,
    opacity: f32,
    // flags = [blend_mode, has_backdrop, mask_enabled, clip_enabled]
    flags: vec4<u32>,
}};

@group(0) @binding(0) var<uniform> u: BlitUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var backdrop_tex: texture_2d<f32>;
@group(0) @binding(3) var clip_mask_tex: texture_2d<f32>;
@group(0) @binding(4) var doc_mask_tex: texture_2d<f32>;
@group(0) @binding(5) var linear_sampler: sampler;

struct VsOut {{
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {{
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.uv = vec2<f32>(x, y);
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return out;
}}

{blend_defs}

fn phys_to_doc(phys: vec2<f32>) -> vec2<f32> {{
    let safe_dpr = max(0.05, u.dpr);
    let safe_zoom = max(0.0001, u.zoom);
    let css = phys / safe_dpr;
    let rel = (css - u.pan_css) / safe_zoom;
    let c = cos(u.rotation_rad);
    let s = sin(u.rotation_rad);
    let unrot = vec2<f32>(
        rel.x * c + rel.y * s,
        -rel.x * s + rel.y * c,
    );
    return unrot * u.flip + u.doc_size * 0.5;
}}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {{
    let px_coord = clamp(
        vec2<i32>(in.pos.xy),
        vec2<i32>(0),
        max(vec2<i32>(0), vec2<i32>(u.viewport_size_phys) - vec2<i32>(1)),
    );
    let src_premul = textureLoad(src_tex, px_coord, 0);
    var src_a = src_premul.a * u.opacity;
    if (src_a < 0.0005) {{
        discard;
    }}

    // Optional folder/layer viewport-resolution R8Unorm mask
    if (u.flags.z != 0u) {{
        let doc_coord = phys_to_doc(in.pos.xy);
        if (
            doc_coord.x < 0.0 ||
            doc_coord.y < 0.0 ||
            doc_coord.x > u.doc_size.x ||
            doc_coord.y > u.doc_size.y
        ) {{
            discard;
        }}
        let mask_uv = clamp(in.pos.xy / max(vec2<f32>(1.0), u.viewport_size_phys), vec2<f32>(0.0), vec2<f32>(1.0));
        let mask_val = textureSampleLevel(doc_mask_tex, linear_sampler, mask_uv, 0.0).r;
        src_a *= mask_val;
        if (src_a < 0.0005) {{
            discard;
        }}
    }}

    // Optional continuous-alpha clip mask (flags.w == 1u: comic frame mask; 2u: hardware source-atop)
    let clip_mode = u.flags.w;
    if (clip_mode == 1u) {{
        let clip_a = textureLoad(clip_mask_tex, px_coord, 0).a;
        src_a *= clamp(clip_a, 0.0, 1.0);
        if (src_a < 0.0005) {{
            discard;
        }}
    }}

    var cs = vec3<f32>(0.0);
    if (src_premul.a > 0.0005) {{
        cs = clamp(src_premul.rgb / src_premul.a, vec3<f32>(0.0), vec3<f32>(1.0));
    }}

{blend_eval_block}

    return vec4<f32>(cs * src_a, src_a);
}}
"#
    )
}
