//! Opt-in raw pen recording for diagnosing stroke feel on real hardware.
//!
//! Disabled unless the `INK_PEN_TRACE` environment variable names a writable directory, or the
//! folder `%LOCALAPPDATA%/com.inkstudio.app/pen_trace` already exists; then every stroke's raw pipeline input and committed points are written to `stroke_<n>.csv`.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

fn trace_dir() -> Option<&'static str> {
    if cfg!(test) {
        return None;
    }
    static DIR: OnceLock<Option<String>> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("INK_PEN_TRACE")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let base = std::env::var("LOCALAPPDATA").ok()?;
                let dir = std::path::Path::new(&base).join("com.inkstudio.app").join("pen_trace");
                dir.is_dir().then(|| dir.to_string_lossy().into_owned())
            })
    })
    .as_deref()
}

pub(crate) fn start(header: std::fmt::Arguments<'_>) -> Option<String> {
    trace_dir()?;
    let mut s = String::with_capacity(16 * 1024);
    let _ = writeln!(s, "#{header}");
    Some(s)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sample(
    buf: &mut Option<String>,
    kind: char,
    x: f64,
    y: f64,
    raw_p: f32,
    global_p: f32,
    tilt_x: f32,
    tilt_y: f32,
    twist: f32,
    t: f64,
) {
    if let Some(s) = buf.as_mut() {
        let _ = writeln!(
            s,
            "{kind},{x:.3},{y:.3},{raw_p:.5},{global_p:.5},{tilt_x:.4},{tilt_y:.4},{twist:.3},{t:.3}"
        );
    }
}

pub(crate) fn finish(buf: &mut Option<String>, points: &[super::StrokePoint]) {
    let Some(mut s) = buf.take() else { return };
    let Some(dir) = trace_dir() else { return };
    for p in points {
        let _ = writeln!(
            s,
            "P,{:.3},{:.3},{:.5},{:.4},{:.4},{:.4},{:.3},{:.3}",
            p.x, p.y, p.pressure, p.width, p.tilt_x, p.tilt_y, p.velocity, p.timestamp_ms
        );
    }
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = std::path::Path::new(dir).join(format!("stroke_{stamp}_{n:04}.csv"));
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(path, s);
}
