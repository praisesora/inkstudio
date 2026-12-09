//! Opt-in GPU pass timer for profiling (`INK_PROF_GPU_PASSES=1`).
//!
//! When the variable is set and the adapter supports `TIMESTAMP_QUERY` +
//! `TIMESTAMP_QUERY_INSIDE_ENCODERS`, the device is created with those features and the engine
//! thread writes a timestamp pair around each compositor section. Durations are summed per label
//! in a process-wide table that profiling tests read with [`take_report`]. With the variable unset
//! every call is a cheap thread-local `None` check and the device features are unchanged.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Mutex;

const ENV_VAR: &str = "INK_PROF_GPU_PASSES";
/// Timestamps per frame (pairs = half). Scopes past the limit are silently not timed.
const MAX_QUERIES: u32 = 128;

/// `true` when GPU pass profiling was requested for this process.
pub fn env_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os(ENV_VAR).is_some())
}

/// Installs the timer on first use when profiling was requested (no-op otherwise).
pub fn ensure_installed(device: &wgpu::Device, queue: &wgpu::Queue) {
    if env_enabled() && !is_active() {
        install(device, queue);
    }
}

/// Extra device features to request: the timestamp features when profiling was requested and the
/// adapter has them, otherwise none.
pub fn required_features(adapter_features: wgpu::Features) -> wgpu::Features {
    let want = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    if env_enabled() && adapter_features.contains(want) {
        want
    } else {
        wgpu::Features::empty()
    }
}

struct Timer {
    query_set: wgpu::QuerySet,
    resolve_buf: wgpu::Buffer,
    read_buf: wgpu::Buffer,
    period_ns: f64,
    next_index: u32,
    /// `(label, start_index, end_index)` scopes written this frame.
    scopes: Vec<(&'static str, u32, u32)>,
    open: Vec<u32>,
    resolved: bool,
}

thread_local! {
    static TIMER: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Totals {
    by_label: BTreeMap<&'static str, (u64, u64, u64)>,
    frames: u64,
}

static TOTALS: Mutex<Option<Totals>> = Mutex::new(None);

/// Installs the timer for the calling (engine) thread when the device has the timestamp features.
pub fn install(device: &wgpu::Device, queue: &wgpu::Queue) {
    let want = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    if !env_enabled() || !device.features().contains(want) {
        TIMER.with(|t| *t.borrow_mut() = None);
        return;
    }
    let bytes = u64::from(MAX_QUERIES) * wgpu::QUERY_SIZE as u64;
    let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("ink-prof-gpu-passes"),
        ty: wgpu::QueryType::Timestamp,
        count: MAX_QUERIES,
    });
    let resolve_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ink-prof-gpu-passes-resolve"),
        size: bytes,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ink-prof-gpu-passes-read"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let period_ns = f64::from(queue.get_timestamp_period());
    TIMER.with(|t| {
        *t.borrow_mut() = Some(Timer {
            query_set,
            resolve_buf,
            read_buf,
            period_ns,
            next_index: 0,
            scopes: Vec::new(),
            open: Vec::new(),
            resolved: false,
        })
    });
}

/// `true` when this thread has a timer (profiling on and supported).
pub fn is_active() -> bool {
    TIMER.with(|t| t.borrow().is_some())
}

/// Opens a timed scope; pair with [`end`] in the same or a later encoder of the same frame.
pub fn begin(encoder: &mut wgpu::CommandEncoder) {
    TIMER.with(|t| {
        if let Some(timer) = t.borrow_mut().as_mut() {
            if timer.next_index + 2 > MAX_QUERIES {
                timer.open.push(u32::MAX);
                return;
            }
            let idx = timer.next_index;
            timer.next_index += 1;
            encoder.write_timestamp(&timer.query_set, idx);
            timer.open.push(idx);
        }
    });
}

/// Closes the innermost open scope and attributes its GPU time to `label`.
pub fn end(encoder: &mut wgpu::CommandEncoder, label: &'static str) {
    TIMER.with(|t| {
        if let Some(timer) = t.borrow_mut().as_mut() {
            let Some(start) = timer.open.pop() else {
                return;
            };
            if start == u32::MAX || timer.next_index >= MAX_QUERIES {
                return;
            }
            let idx = timer.next_index;
            timer.next_index += 1;
            encoder.write_timestamp(&timer.query_set, idx);
            timer.scopes.push((label, start, idx));
        }
    });
}

/// Resolves this frame's timestamps; call on the frame's last encoder before it is submitted.
pub fn resolve(encoder: &mut wgpu::CommandEncoder) {
    TIMER.with(|t| {
        if let Some(timer) = t.borrow_mut().as_mut() {
            if timer.next_index == 0 {
                return;
            }
            encoder.resolve_query_set(&timer.query_set, 0..timer.next_index, &timer.resolve_buf, 0);
            let bytes = u64::from(timer.next_index) * wgpu::QUERY_SIZE as u64;
            encoder.copy_buffer_to_buffer(&timer.resolve_buf, 0, &timer.read_buf, 0, bytes);
            timer.resolved = true;
        }
    });
}

/// Reads back the resolved timestamps (blocking) after the frame was submitted, adds them to the
/// totals and resets the per-frame state. Frames without a resolve are dropped.
pub fn collect(device: &wgpu::Device) {
    TIMER.with(|t| {
        let mut guard = t.borrow_mut();
        let Some(timer) = guard.as_mut() else {
            return;
        };
        if timer.resolved && !timer.scopes.is_empty() {
            let n = timer.next_index;
            let slice = timer.read_buf.slice(0..u64::from(n) * wgpu::QUERY_SIZE as u64);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r.is_ok());
            });
            let _ = device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(2)),
            });
            if rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or(false) {
                let ticks: Vec<u64> = match slice.get_mapped_range() {
                    Ok(data) => data
                        .chunks_exact(8)
                        .map(|c| u64::from_le_bytes(c.try_into().unwrap_or([0; 8])))
                        .collect(),
                    Err(_) => Vec::new(),
                };
                timer.read_buf.unmap();
                // `INK_PROF_GPU_SLOW_MS=<ms>` prints the scopes of every frame whose scopes
                // add up to more than that.
                if let Some(slow_ms) = std::env::var("INK_PROF_GPU_SLOW_MS")
                    .ok()
                    .and_then(|v| v.parse::<f64>().ok())
                {
                    let parts: Vec<(&str, f64)> = timer
                        .scopes
                        .iter()
                        .filter_map(|&(label, s, e)| {
                            let a = *ticks.get(s as usize)?;
                            let b = *ticks.get(e as usize)?;
                            Some((label, b.saturating_sub(a) as f64 * timer.period_ns / 1e6))
                        })
                        .collect();
                    let frame_ms: f64 = parts
                        .iter()
                        .filter(|(l, _)| *l == "frame (all passes)" || l.starts_with("stamp"))
                        .map(|(_, ms)| ms)
                        .sum();
                    if frame_ms > slow_ms {
                        let detail: Vec<String> =
                            parts.iter().map(|(l, ms)| format!("{l}={ms:.2}")).collect();
                        println!("[gpu-slow] {frame_ms:.2} ms: {}", detail.join(" | "));
                    }
                }
                let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
                let totals = totals.get_or_insert_with(Totals::default);
                totals.frames += 1;
                for &(label, s, e) in &timer.scopes {
                    let (Some(&a), Some(&b)) = (ticks.get(s as usize), ticks.get(e as usize)) else {
                        continue;
                    };
                    let ns = (b.saturating_sub(a) as f64 * timer.period_ns) as u64;
                    let entry = totals.by_label.entry(label).or_insert((0, 0, 0));
                    entry.0 += ns;
                    entry.1 += 1;
                    entry.2 = entry.2.max(ns);
                }
            } else {
                timer.read_buf.unmap();
            }
        }
        timer.next_index = 0;
        timer.scopes.clear();
        timer.open.clear();
        timer.resolved = false;
    });
}

/// One label's GPU time since the last [`take_report`].
#[derive(Debug, Clone, Copy)]
pub struct PassTime {
    pub label: &'static str,
    pub total_ns: u64,
    pub scopes: u64,
    pub max_ns: u64,
}

/// Summed GPU time per label since the last call plus the number of frames collected.
/// Clears the totals.
pub fn take_report() -> (Vec<PassTime>, u64) {
    let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = totals.take() else {
        return (Vec::new(), 0);
    };
    (
        t.by_label
            .into_iter()
            .map(|(label, (total_ns, scopes, max_ns))| PassTime {
                label,
                total_ns,
                scopes,
                max_ns,
            })
            .collect(),
        t.frames,
    )
}

/// Prints a [`take_report`] table to stdout (profiling tests).
pub fn print_report(tag: &str) {
    let (rows, frames) = take_report();
    if rows.is_empty() {
        return;
    }
    let f = frames.max(1) as f64;
    for r in rows {
        println!(
            "[gpu-passes] {tag} {:<34} per-frame={:>6.3} ms  per-scope={:>6.3} ms  max={:>6.2} ms  scopes={}",
            r.label,
            r.total_ns as f64 / 1e6 / f,
            r.total_ns as f64 / 1e6 / r.scopes.max(1) as f64,
            r.max_ns as f64 / 1e6,
            r.scopes
        );
    }
    println!("[gpu-passes] {tag} frames={frames}");
}
