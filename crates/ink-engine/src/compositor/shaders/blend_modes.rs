//! Complete 28-mode InkStudio / Photoshop / Clip Studio Paint WGSL blend mode library.
//!
//! Mode codes (`0..=27`) match `BLEND_MODE_MAP` in InkStudio identically:
//!   0: normal           10: difference       20: hard-mix
//!   1: multiply         11: exclusion        21: subtract
//!   2: screen           12: pass-through     22: darker-color
//!   3: overlay          13: linear-burn      23: lighter-color
//!   4: darken           14: add-glow         24: hue
//!   5: lighten          15: color-dodge-glow 25: saturation
//!   6: color-dodge      16: divide           26: color
//!   7: color-burn       17: vivid-light      27: luminosity
//!   8: hard-light       18: linear-light
//!   9: soft-light       19: pin-light

use crate::document::BlendMode;

/// Maps [`BlendMode`] to its exact WGSL shader integer code (`0..=27`).
#[inline]
pub const fn blend_mode_to_code(mode: BlendMode) -> u32 {
    match mode {
        BlendMode::Normal => 0,
        BlendMode::Multiply => 1,
        BlendMode::Screen => 2,
        BlendMode::Overlay => 3,
        BlendMode::Darken => 4,
        BlendMode::Lighten => 5,
        BlendMode::ColorDodge => 6,
        BlendMode::ColorBurn => 7,
        BlendMode::HardLight => 8,
        BlendMode::SoftLight => 9,
        BlendMode::Difference => 10,
        BlendMode::Exclusion => 11,
        BlendMode::PassThrough => 12,
        BlendMode::LinearBurn => 13,
        BlendMode::AddGlow => 14,
        BlendMode::ColorDodgeGlow => 15,
        BlendMode::Divide => 16,
        BlendMode::VividLight => 17,
        BlendMode::LinearLight => 18,
        BlendMode::PinLight => 19,
        BlendMode::HardMix => 20,
        BlendMode::Subtract => 21,
        BlendMode::DarkerColor => 22,
        BlendMode::LighterColor => 23,
        BlendMode::Hue => 24,
        BlendMode::Saturation => 25,
        BlendMode::Color => 26,
        BlendMode::Luminosity => 27,
    }
}

/// Returns true if `mode` requires reading the accumulated backdrop via ping-pong compositing.
#[inline]
pub const fn blend_mode_needs_backdrop(mode: BlendMode) -> bool {
    !matches!(mode, BlendMode::Normal | BlendMode::PassThrough)
}

/// CPU reference implementation matching `clip_color` in `BLEND_MODES_WGSL` (W3C/Photoshop spec).
pub fn clip_color_cpu(c_in: [f32; 3]) -> [f32; 3] {
    let mut c = c_in;
    let l = (0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]).clamp(0.0, 1.0);
    let n = c[0].min(c[1]).min(c[2]);
    if n < 0.0 {
        let denom = (l - n).max(0.0001);
        c = [
            l + ((c[0] - l) * l) / denom,
            l + ((c[1] - l) * l) / denom,
            l + ((c[2] - l) * l) / denom,
        ];
    }
    let x = c[0].max(c[1]).max(c[2]);
    if x > 1.0 {
        let denom = (x - l).max(0.0001);
        c = [
            l + ((c[0] - l) * (1.0 - l)) / denom,
            l + ((c[1] - l) * (1.0 - l)) / denom,
            l + ((c[2] - l) * (1.0 - l)) / denom,
        ];
    }
    [
        c[0].clamp(0.0, 1.0),
        c[1].clamp(0.0, 1.0),
        c[2].clamp(0.0, 1.0),
    ]
}

/// Shared WGSL routines for all 28 blend modes (`blend_lum`, `clip_color`, `set_lum`,
/// `blend_sat`, `set_sat`, `blend_channel`, `evaluate_blend_mode`).
pub const BLEND_MODES_WGSL: &str = r#"
fn blend_lum(c: vec3<f32>) -> f32 {
    return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}

fn clip_color(c_in: vec3<f32>) -> vec3<f32> {
    var c = c_in;
    let l = clamp(blend_lum(c), 0.0, 1.0);
    let n = min(min(c.r, c.g), c.b);
    if (n < 0.0) {
        c = vec3<f32>(l) + ((c - vec3<f32>(l)) * l) / max(0.0001, l - n);
    }
    let x = max(max(c.r, c.g), c.b);
    if (x > 1.0) {
        c = vec3<f32>(l) + ((c - vec3<f32>(l)) * (1.0 - l)) / max(0.0001, x - l);
    }
    return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn set_lum(c: vec3<f32>, l: f32) -> vec3<f32> {
    let d = l - blend_lum(c);
    return clip_color(c + vec3<f32>(d));
}

fn blend_sat(c: vec3<f32>) -> f32 {
    return max(max(c.r, c.g), c.b) - min(min(c.r, c.g), c.b);
}

fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let c_min = min(min(c.r, c.g), c.b);
    let c_max = max(max(c.r, c.g), c.b);
    let delta = c_max - c_min;
    if (delta <= 0.0001) {
        return vec3<f32>(0.0);
    }
    return ((c - vec3<f32>(c_min)) * s) / delta;
}

fn blend_channel(b: f32, s: f32, mode: u32) -> f32 {
    switch (mode) {
        case 1u: {
            // multiply
            return b * s;
        }
        case 2u: {
            // screen
            return b + s - b * s;
        }
        case 3u: {
            // overlay
            if (b < 0.5) {
                return 2.0 * b * s;
            }
            return 1.0 - 2.0 * (1.0 - b) * (1.0 - s);
        }
        case 4u: {
            // darken
            return min(b, s);
        }
        case 5u: {
            // lighten
            return max(b, s);
        }
        case 6u: {
            // color-dodge
            if (b <= 0.0) {
                return 0.0;
            }
            if (s >= 1.0) {
                return 1.0;
            }
            return min(1.0, b / max(0.0001, 1.0 - s));
        }
        case 7u: {
            // color-burn
            if (b >= 1.0) {
                return 1.0;
            }
            if (s <= 0.0) {
                return 0.0;
            }
            return 1.0 - min(1.0, (1.0 - b) / max(0.0001, s));
        }
        case 8u: {
            // hard-light
            if (s < 0.5) {
                return 2.0 * b * s;
            }
            return 1.0 - 2.0 * (1.0 - b) * (1.0 - s);
        }
        case 9u: {
            // soft-light (W3C / Photoshop)
            var d: f32;
            if (b <= 0.25) {
                d = ((16.0 * b - 12.0) * b + 4.0) * b;
            } else {
                d = sqrt(max(0.0, b));
            }
            if (s <= 0.5) {
                return b - (1.0 - 2.0 * s) * b * (1.0 - b);
            }
            return b + (2.0 * s - 1.0) * (d - b);
        }
        case 10u: {
            // difference
            return abs(b - s);
        }
        case 11u: {
            // exclusion
            return b + s - 2.0 * b * s;
        }
        case 13u: {
            // linear-burn
            return max(0.0, b + s - 1.0);
        }
        case 14u: {
            // add-glow
            return min(1.0, b + s);
        }
        case 15u: {
            // color-dodge-glow
            if (s >= 1.0) {
                return 1.0;
            }
            return min(1.0, b / max(0.0001, 1.0 - s));
        }
        case 16u: {
            // divide
            if (s <= 0.0001) {
                return 1.0;
            }
            return clamp(b / s, 0.0, 1.0);
        }
        case 17u: {
            // vivid-light
            if (s <= 0.5) {
                let s2 = 2.0 * s;
                if (s2 <= 0.0) {
                    return 0.0;
                }
                if (b >= 1.0) {
                    return 1.0;
                }
                return 1.0 - min(1.0, (1.0 - b) / max(0.0001, s2));
            } else {
                let s2 = 2.0 * (s - 0.5);
                if (s2 >= 1.0) {
                    return 1.0;
                }
                if (b <= 0.0) {
                    return 0.0;
                }
                return min(1.0, b / max(0.0001, 1.0 - s2));
            }
        }
        case 18u: {
            // linear-light
            return clamp(b + 2.0 * s - 1.0, 0.0, 1.0);
        }
        case 19u: {
            // pin-light
            if (s <= 0.5) {
                return min(b, 2.0 * s);
            }
            return max(b, 2.0 * (s - 0.5));
        }
        case 20u: {
            // hard-mix
            return step(1.0, b + s);
        }
        case 21u: {
            // subtract
            return max(0.0, b - s);
        }
        default: {
            return s;
        }
    }
}

fn evaluate_blend_mode(cb: vec3<f32>, cs: vec3<f32>, mode: u32) -> vec3<f32> {
    switch (mode) {
        case 22u: {
            // darker-color
            if (blend_lum(cs) < blend_lum(cb)) {
                return cs;
            }
            return cb;
        }
        case 23u: {
            // lighter-color
            if (blend_lum(cs) > blend_lum(cb)) {
                return cs;
            }
            return cb;
        }
        case 24u: {
            // hue
            return set_lum(set_sat(cs, blend_sat(cb)), blend_lum(cb));
        }
        case 25u: {
            // saturation
            return set_lum(set_sat(cb, blend_sat(cs)), blend_lum(cb));
        }
        case 26u: {
            // color
            return set_lum(cs, blend_lum(cb));
        }
        case 27u: {
            // luminosity
            return set_lum(cb, blend_lum(cs));
        }
        default: {
            return vec3<f32>(
                blend_channel(cb.r, cs.r, mode),
                blend_channel(cb.g, cs.g, mode),
                blend_channel(cb.b, cs.b, mode),
            );
        }
    }
}
"#;
