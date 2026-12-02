//! Clip Studio Paint style 1-bit rational-lattice screentone halftone WGSL evaluator.
//!
//! Ported 1:1 from `src/utils/compositor/shaders/screentoneGlsl.ts` with Euclidean `glsl_mod`
//! (critical because WGSL `%` is truncated remainder and returns negative values for negative `x`)
//! and explicit precomputed derivatives (`d_doc_x`, `d_doc_y`) so calls stay in uniform control flow.

pub const SCREENTONE_WGSL: &str = r#"
fn glsl_mod(x: f32, y: f32) -> f32 {
    return x - y * floor(x / y);
}

fn eval_screentone_ink_at_pixel(
    doc_px: vec2<f32>,
    density: f32,
    a: f32,
    b: f32,
    denom: f32,
    dot_shape: u32,
) -> f32 {
    let xr = doc_px.x * a - doc_px.y * b;
    let yr = doc_px.x * b + doc_px.y * a;
    let u = (glsl_mod(xr, denom) / denom) - 0.5;
    let v = (glsl_mod(yr, denom) / denom) - 0.5;

    if (dot_shape == 2u) {
        // Line (parallel manga hatching)
        if ((1.0 - 2.0 * abs(u)) >= (1.0 - density)) {
            return 1.0;
        }
        return 0.0;
    } else if (dot_shape == 3u) {
        // Diamond (area-calibrated)
        var d_thresh: f32;
        if (density <= 0.5) {
            d_thresh = 1.0 - sqrt(0.5 * density);
        } else {
            d_thresh = sqrt(0.5 * (1.0 - density));
        }
        if ((1.0 - (abs(u) + abs(v))) >= d_thresh) {
            return 1.0;
        }
        return 0.0;
    } else if (dot_shape == 1u) {
        // Smooth continuous Euclidean dot (area-calibrated cosine spot)
        let spot = 0.5 + 0.25 * (cos(6.2831853 * u) + cos(6.2831853 * v));
        var eu: f32;
        if (density <= 0.5) {
            eu = 2.0 * density;
        } else {
            eu = 2.0 * (1.0 - density);
        }
        let e_off = 0.78539816 * eu - 0.28539816 * eu * eu;
        var e_thresh: f32;
        if (density <= 0.5) {
            e_thresh = 1.0 - e_off;
        } else {
            e_thresh = e_off;
        }
        if (spot >= e_thresh) {
            return 1.0;
        }
        return 0.0;
    } else {
        // Clip Studio Paint standard Circle dot (exact geometric round dot)
        var r_dot: f32;
        if (density <= 0.78539816) {
            r_dot = sqrt(density * 0.31830989);
        } else {
            r_dot = 0.70710678 - 0.20710678 * pow(max(0.0, (1.0 - density) / 0.21460184), 0.43);
        }
        if ((u * u + v * v) <= (r_dot * r_dot + 0.000001)) {
            return 1.0;
        }
        return 0.0;
    }
}

fn evaluate_screentone(
    src_color: vec4<f32>,
    doc_coord: vec2<f32>,
    d_doc_x: vec2<f32>,
    d_doc_y: vec2<f32>,
    tone_frequency: f32,
    tone_angle_rad: f32,
    tone_dpi: f32,
    tone_dot_shape: u32,
    tone_density: f32,
    tone_density_type: u32,
    zoom: f32,
) -> vec4<f32> {
    if (src_color.a < 0.0039) {
        return vec4<f32>(0.0);
    }

    var density: f32;
    if (tone_density_type == 0u) {
        // Specified density (dedicated CSP tone layer)
        density = clamp(tone_density * src_color.a, 0.0, 1.0);
    } else {
        // Image brightness luminance mode
        let lum = dot(src_color.rgb, vec3<f32>(0.299, 0.587, 0.114));
        density = clamp((1.0 - lum) * src_color.a, 0.0, 1.0);
    }

    if (density <= 0.001) {
        return vec4<f32>(0.0);
    }
    if (density >= 0.999) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }

    let cell_size = max(3.5, tone_dpi / max(1.0, tone_frequency));
    let cos_a = cos(tone_angle_rad);
    let sin_a = sin(tone_angle_rad);

    var a = floor(cell_size * cos_a + 0.5);
    var b = floor(cell_size * sin_a + 0.5);
    var denom = a * a + b * b;
    if (denom < 4.0) {
        let fb = max(2.0, floor(cell_size + 0.5));
        if (abs(cos_a) >= abs(sin_a)) {
            if (cos_a >= 0.0) { a = fb; } else { a = -fb; }
            b = 0.0;
        } else {
            a = 0.0;
            if (sin_a >= 0.0) { b = fb; } else { b = -fb; }
        }
        denom = a * a + b * b;
    }

    // At 100%+ zoom (and 1:1 GPU export), emit strictly 1-bit binary CSP pixels
    if (zoom >= 0.99) {
        let ink = eval_screentone_ink_at_pixel(floor(doc_coord), density, a, b, denom, tone_dot_shape);
        return vec4<f32>(0.0, 0.0, 0.0, ink);
    }

    // Below 100% zoom: anti-moiré 2x2 supersampling converging smoothly to continuous density
    let cell_px = sqrt(denom);
    let footprint = max(length(d_doc_x), length(d_doc_y));
    let moire_blend = 1.0 - smoothstep(cell_px * 0.35, cell_px * 0.85, footprint);
    if (moire_blend <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, density);
    }

    let s0 = eval_screentone_ink_at_pixel(floor(doc_coord - 0.25 * d_doc_x - 0.25 * d_doc_y), density, a, b, denom, tone_dot_shape);
    let s1 = eval_screentone_ink_at_pixel(floor(doc_coord + 0.25 * d_doc_x - 0.25 * d_doc_y), density, a, b, denom, tone_dot_shape);
    let s2 = eval_screentone_ink_at_pixel(floor(doc_coord - 0.25 * d_doc_x + 0.25 * d_doc_y), density, a, b, denom, tone_dot_shape);
    let s3 = eval_screentone_ink_at_pixel(floor(doc_coord + 0.25 * d_doc_x + 0.25 * d_doc_y), density, a, b, denom, tone_dot_shape);
    let ss_cov = 0.25 * (s0 + s1 + s2 + s3);

    return vec4<f32>(0.0, 0.0, 0.0, mix(density, ss_cov, moire_blend));
}
"#;
