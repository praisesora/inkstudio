//! `.sut` fields that used to be lost between the TS bridge and the engine: the main
//! `angleSensor`, spray particle direction (sensor + random amount) and deviation, the
//! color-jitter sensors and `ribbonRepeatMode`. The TS half of the chain is covered by
//! `src/utils/__tests__/sutFieldParity.test.ts`.

use crate::brush::{
    apply_color_dynamics, apply_color_dynamics_scaled, BrushDynamics, CspAngleDynamicsMode,
    CspSensorConfig, CspSpraySettings, GpuBrushDab, NativeBrushConfig, RibbonRepeatMode,
    StrokeDabEmitter,
};
use crate::stroke::{centripetal_catmull_rom_to_bezier, StrokePoint};
use serde_json::{json, Value};

fn line_points(pressure: f32) -> Vec<StrokePoint> {
    (0..4)
        .map(|i| StrokePoint {
            x: 20.0 + 40.0 * i as f64,
            y: 40.0,
            pressure,
            width: 20.0,
            tilt_x: 0.0,
            tilt_y: 0.0,
            twist: 0.0,
            velocity: 0.5,
            timestamp_ms: i as f64 * 4.0,
            is_corner: false,
        })
        .collect()
}

fn emit(config: NativeBrushConfig, pressure: f32) -> Vec<GpuBrushDab> {
    let mut emitter = StrokeDabEmitter::new(config, 4242, 1, 1.0);
    let pts = line_points(pressure);
    let seg = centripetal_catmull_rom_to_bezier(pts[0], pts[1], pts[2], pts[3], 0.0);
    let mut dabs = Vec::new();
    emitter.emit_segment(&seg, None, 0.0, &mut dabs);
    assert!(dabs.len() >= 3, "expected several dabs, got {}", dabs.len());
    dabs
}

fn pressure_sensor() -> CspSensorConfig {
    serde_json::from_value(json!({ "usePressure": true, "pressureMin": 0.0 })).unwrap()
}

fn max_color_shift(dabs: &[GpuBrushDab], fg: [f32; 3]) -> f32 {
    dabs.iter()
        .map(|d| {
            (0..3)
                .map(|c| (d.color_rgba[c] - fg[c]).abs())
                .fold(0.0f32, f32::max)
        })
        .fold(0.0f32, f32::max)
}

fn merged_config(overrides: Value) -> NativeBrushConfig {
    let mut base = serde_json::to_value(NativeBrushConfig::default()).unwrap();
    fn merge(dst: &mut Value, src: Value) {
        match (dst, src) {
            (Value::Object(d), Value::Object(s)) => {
                for (k, v) in s {
                    merge(d.entry(k).or_insert(Value::Null), v);
                }
            }
            (d, s) => *d = s,
        }
    }
    merge(&mut base, overrides);
    serde_json::from_value(base).expect("bridge payload must deserialize")
}

#[test]
fn bridge_payload_fields_reach_native_brush_config() {
    // Same camelCase shape `buildNativeBrushConfigPayload` sends.
    let cfg = merged_config(json!({
        "angleSensor": { "usePressure": true },
        "isRibbon": true,
        "ribbonRepeatMode": "reverse",
        "dynamics": {
            "colorJitterEnabled": true,
            "colorJitterPerDab": true,
            "hueJitter": 0.5,
            "hueJitterSensor": { "usePressure": true },
            "saturationJitterSensor": null,
            "luminanceJitterSensor": { "useVelocity": true },
            "fgBgJitterSensor": { "useTilt": true }
        },
        "spray": {
            "enabled": true,
            "particleSize": 150.0,
            "linkSize": true,
            "density": 2.0,
            "deviation": -0.5,
            "direction": 30.0,
            "directionDynamics": "random",
            "directionSensor": { "usePressure": true },
            "directionRandom": 0.0
        }
    }));

    assert!(cfg.angle_sensor.as_ref().is_some_and(|s| s.use_pressure));
    assert_eq!(cfg.ribbon_repeat_mode, RibbonRepeatMode::Reverse);
    assert!(cfg.dynamics.hue_jitter_sensor.as_ref().is_some_and(|s| s.use_pressure));
    assert!(cfg.dynamics.saturation_jitter_sensor.is_none());
    assert!(cfg.dynamics.luminance_jitter_sensor.as_ref().is_some_and(|s| s.use_velocity));
    assert!(cfg.dynamics.fg_bg_jitter_sensor.as_ref().is_some_and(|s| s.use_tilt));
    let spray = cfg.spray.as_ref().expect("spray");
    assert_eq!(spray.particle_size, 150.0);
    assert_eq!(spray.deviation, -0.5);
    assert_eq!(spray.direction_dynamics, CspAngleDynamicsMode::Random);
    assert!(spray.direction_sensor.as_ref().is_some_and(|s| s.use_pressure));
    assert_eq!(spray.direction_random, Some(0.0));

    // Older payloads without the new keys still deserialize to the previous behaviour.
    let legacy = merged_config(json!({ "spray": { "enabled": true } }));
    let legacy_spray = legacy.spray.as_ref().unwrap();
    assert!(legacy_spray.direction_sensor.is_none());
    assert_eq!(legacy_spray.direction_random, None);
    assert!(legacy.dynamics.hue_jitter_sensor.is_none());
}

#[test]
fn hue_sensor_multiplier_scales_only_the_hue() {
    let dyn_cfg = BrushDynamics {
        color_jitter_enabled: true,
        color_jitter_per_dab: true,
        hue_jitter: 0.5,
        ..Default::default()
    };
    let fg = [0.9, 0.2, 0.2];
    let full = apply_color_dynamics(fg, fg, &dyn_cfg, 0.0, 0.8, 0.0, 0.0, 0.0);
    let hue_off = [1.0, 0.0, 1.0, 1.0];
    let off = apply_color_dynamics_scaled(fg, fg, &dyn_cfg, hue_off, 0.0, 0.8, 0.0, 0.0, 0.0);
    assert!((full[0] - fg[0]).abs() + (full[1] - fg[1]).abs() + (full[2] - fg[2]).abs() > 0.1);
    for c in 0..3 {
        assert!((off[c] - fg[c]).abs() < 1e-5, "hue multiplier 0 must keep the color");
    }
}

#[test]
fn hue_pressure_sensor_limits_color_change_at_light_pressure() {
    let fg = [0.9, 0.2, 0.2];
    let make = |sensor: Option<CspSensorConfig>| NativeBrushConfig {
        size: 20.0,
        spacing: 0.1,
        use_pressure: true,
        fg_color: fg,
        dynamics: BrushDynamics {
            color_jitter_enabled: true,
            color_jitter_per_dab: true,
            hue_jitter: 0.5,
            hue_jitter_sensor: sensor,
            ..Default::default()
        },
        ..Default::default()
    };

    let light = max_color_shift(&emit(make(Some(pressure_sensor())), 0.02), fg);
    let heavy = max_color_shift(&emit(make(Some(pressure_sensor())), 1.0), fg);
    assert!(light < 0.05, "light pressure should barely change the hue, max shift {light}");
    assert!(heavy > 0.1, "full pressure should keep the full hue range, max shift {heavy}");
}

#[test]
fn random_only_color_sensor_keeps_the_plain_jitter() {
    // Real CSP color effectors are "Random" with a -100% minimum: that random is the jitter itself.
    let fg = [0.9, 0.2, 0.2];
    let make = |sensor: Option<CspSensorConfig>| NativeBrushConfig {
        size: 20.0,
        spacing: 0.1,
        fg_color: fg,
        dynamics: BrushDynamics {
            color_jitter_enabled: true,
            color_jitter_per_dab: true,
            hue_jitter: 0.5,
            hue_jitter_sensor: sensor,
            ..Default::default()
        },
        ..Default::default()
    };
    let random_sensor: CspSensorConfig =
        serde_json::from_value(json!({ "useRandom": true, "randomMin": 0.0 })).unwrap();
    let plain = emit(make(None), 0.8);
    let with_random = emit(make(Some(random_sensor)), 0.8);
    assert_eq!(plain.len(), with_random.len());
    for (a, b) in plain.iter().zip(&with_random) {
        assert_eq!(a.color_rgba, b.color_rgba);
        assert_eq!(a.pos_size, b.pos_size);
    }
}

fn spray_config(spray: CspSpraySettings) -> NativeBrushConfig {
    NativeBrushConfig {
        size: 40.0,
        spacing: 0.25,
        use_pressure: true,
        spray: Some(spray),
        ..Default::default()
    }
}

fn particle_angles(dabs: &[GpuBrushDab]) -> Vec<f32> {
    dabs.iter().map(|d| d.rot_tip[1].atan2(d.rot_tip[0])).collect()
}

#[test]
fn spray_random_direction_with_zero_amount_is_fixed() {
    let base = CspSpraySettings {
        enabled: true,
        particle_size: 8.0,
        density: 5.0,
        direction: 30.0,
        direction_dynamics: CspAngleDynamicsMode::Random,
        ..Default::default()
    };
    let fixed = emit(
        spray_config(CspSpraySettings { direction_random: Some(0.0), ..base.clone() }),
        0.8,
    );
    let expected = 30f32.to_radians();
    for a in particle_angles(&fixed) {
        assert!((a - expected).abs() < 1e-3, "particle angle {a} != {expected}");
    }

    let legacy = emit(spray_config(CspSpraySettings { direction_random: None, ..base }), 0.8);
    let angles = particle_angles(&legacy);
    let spread = angles.iter().cloned().fold(f32::MIN, f32::max)
        - angles.iter().cloned().fold(f32::MAX, f32::min);
    assert!(spread > 1.0, "payloads without directionRandom keep the full random turn");
}

#[test]
fn spray_direction_sensor_turns_particles_with_pressure() {
    let dabs = emit(
        spray_config(CspSpraySettings {
            enabled: true,
            particle_size: 8.0,
            density: 3.0,
            direction: 0.0,
            direction_dynamics: CspAngleDynamicsMode::None,
            direction_sensor: Some(pressure_sensor()),
            ..Default::default()
        }),
        0.25,
    );
    // 25% pressure → a quarter turn.
    for d in &dabs {
        let quarter_turn = d.rot_tip[0].abs() < 1e-2 && (d.rot_tip[1] - 1.0).abs() < 1e-2;
        assert!(quarter_turn, "rot {:?}", d.rot_tip);
    }
}
