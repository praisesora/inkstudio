//! Late frame start: reads the pen as close to the next screen refresh as is safe.
//!
//! With a one-frame queue the swapchain frees its buffer right after a refresh. Drawing at once
//! leaves the finished frame waiting for the next refresh, and the line trails the pen by that
//! wait (about 10 ms at 60 Hz). [`FramePacer`] spends the wait BEFORE the last input drain
//! instead, leaving room for the measured CPU + GPU time of a frame and a safety margin. A late
//! frame costs a whole refresh, so every one of them widens the margin at once and it narrows
//! again only slowly.

/// Last refresh of the display the swapchain is on, in [`crate::clock::now_ms`] time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RefreshSample {
    pub at_ms: f64,
    /// Running number of that refresh.
    pub count: u32,
}

/// The swapchain had to be waited for at least this long, so frames follow each other.
const BLOCKED_MS: f64 = 0.5;
const MIN_PERIOD_MS: f64 = 2.0;
const MAX_PERIOD_MS: f64 = 50.0;
/// Refreshes older than this say nothing about the next one.
const MAX_SAMPLE_AGE_MS: f64 = 250.0;
const MIN_MARGIN_MS: f64 = 2.5;
/// A frame shown later than this after its refresh says nothing about the margin.
#[cfg(target_os = "linux")]
const MAX_MISSED_REFRESHES: f64 = 4.5;
/// A Wayland compositor picks up the frame some time before the refresh.
#[cfg(target_os = "linux")]
const COMPOSITOR_MIN_MARGIN_MS: f64 = 4.0;
const MAX_MARGIN_MS: f64 = 12.0;
const LATE_MARGIN_STEP_MS: f64 = 2.0;
/// Margin given back per frame that was on time.
const MARGIN_DECAY_MS: f64 = 0.004;
/// Waits shorter than this are not worth a sleep.
const MIN_DELAY_MS: f64 = 1.0;
/// The slowest of this many last measurements counts, so one hitch is soon forgotten.
const COST_HISTORY: usize = 8;
/// Frames between two GPU time measurements once the cost is known.
const MEASURE_EVERY: u32 = 6;
/// The same while frames overlap: waiting for the GPU then holds up the next frame.
#[cfg(target_os = "linux")]
const MEASURE_OVERLAPPING_EVERY: u32 = 30;

/// Whether a swapchain that was waited for this long shows that frames follow each other.
pub fn blocked(blocked_ms: f64) -> bool {
    blocked_ms >= BLOCKED_MS
}

#[derive(Debug, Clone)]
pub struct FramePacer {
    last_refresh: Option<RefreshSample>,
    period_ms: f64,
    min_margin_ms: f64,
    max_margin_ms: f64,
    margin_ms: f64,
    costs_ms: [f64; COST_HISTORY],
    costs_known: usize,
    frames_since_measure: u32,
    /// When the buffer of the previous frame became free, if that frame was started late.
    delayed_from_ms: Option<f64>,
    /// The refresh the previous frame was meant for.
    #[cfg(target_os = "linux")]
    target_ms: Option<f64>,
    late_frames: u64,
}

impl Default for FramePacer {
    fn default() -> Self {
        Self {
            last_refresh: None,
            period_ms: 0.0,
            min_margin_ms: MIN_MARGIN_MS,
            max_margin_ms: MAX_MARGIN_MS,
            margin_ms: MIN_MARGIN_MS,
            costs_ms: [0.0; COST_HISTORY],
            costs_known: 0,
            frames_since_measure: MEASURE_EVERY,
            delayed_from_ms: None,
            #[cfg(target_os = "linux")]
            target_ms: None,
            late_frames: 0,
        }
    }
}

impl FramePacer {
    /// How long to wait before reading the input of this frame. `blocked_ms` is the time the
    /// swapchain buffer was waited for, `refresh` the newest known refresh.
    pub fn delay_ms(&mut self, now_ms: f64, blocked_ms: f64, refresh: Option<RefreshSample>) -> f64 {
        let delayed_from = self.delayed_from_ms.take();
        if let Some(sample) = refresh {
            self.observe_refresh(sample);
        }
        if !blocked(blocked_ms) {
            return 0.0;
        }
        if let Some(from) = delayed_from {
            self.note_aimed_frame(self.period_ms > 0.0 && now_ms - from > self.period_ms * 1.5);
        }
        let delay = self.delay_to_next_refresh(now_ms, refresh);
        if delay > 0.0 {
            self.delayed_from_ms = Some(now_ms);
        }
        delay
    }

    /// [`Self::delay_ms`] for a swapchain that never blocks but reports when each frame was shown.
    /// `follows_frame` tells that the previous frame has only just been shown, `last_shown` when.
    #[cfg(target_os = "linux")]
    pub fn delay_after_shown_ms(&mut self, now_ms: f64, follows_frame: bool, last_shown: Option<RefreshSample>) -> f64 {
        let target = self.target_ms.take();
        let Some(shown) = last_shown else {
            self.period_ms = 0.0;
            return 0.0;
        };
        self.observe_refresh(shown);
        // However early the compositor picks frames up, the margin must be able to grow until
        // frames overlap; a fixed limit could leave every one of them a refresh late.
        self.max_margin_ms = self.period_ms.max(self.min_margin_ms);
        self.margin_ms = self.margin_ms.min(self.max_margin_ms);
        if let Some(target) = target {
            let missed_by = (shown.at_ms - target) / self.period_ms;
            // An older refresh means the frame was dropped or is still on its way, a much newer
            // one belongs to another frame.
            if (-0.5..MAX_MISSED_REFRESHES).contains(&missed_by) {
                self.note_aimed_frame(missed_by > 0.5);
            }
        }
        if !follows_frame {
            return 0.0;
        }
        if !self.fits_one_refresh() {
            // Overlapping frames aim at no refresh; the margin must not stay wide because of it.
            self.note_aimed_frame(false);
            return 0.0;
        }
        // A frame too heavy to be delayed can miss as well, so it is aimed too. One that starts
        // right after a refresh must make the next; if it cannot, frames have to overlap.
        let since_refresh = (now_ms - shown.at_ms) % self.period_ms;
        let to_next = self.period_ms - since_refresh;
        let has_room = to_next > self.slowest_cost_ms() + self.margin_ms;
        if self.costs_known == COST_HISTORY && (has_room || since_refresh < self.period_ms * 0.25) {
            self.target_ms = Some(now_ms + to_next);
        }
        self.delay_to_next_refresh(now_ms, last_shown)
    }

    /// Whether a frame is fast enough to start after a refresh and be ready for the next one.
    /// True until the cost is known, false while the refresh rate is not.
    #[cfg(target_os = "linux")]
    pub fn fits_one_refresh(&self) -> bool {
        self.slowest_cost_ms() + self.margin_ms < self.period_ms
    }

    fn slowest_cost_ms(&self) -> f64 {
        self.costs_ms.iter().fold(0.0, |a: f64, &b| a.max(b))
    }

    fn note_aimed_frame(&mut self, missed: bool) {
        if missed {
            self.late_frames += 1;
            self.margin_ms = (self.margin_ms + LATE_MARGIN_STEP_MS).min(self.max_margin_ms);
        } else {
            self.margin_ms = (self.margin_ms - MARGIN_DECAY_MS).max(self.min_margin_ms);
        }
    }

    fn delay_to_next_refresh(&self, now_ms: f64, refresh: Option<RefreshSample>) -> f64 {
        let Some(last) = refresh else { return 0.0 };
        let age = now_ms - last.at_ms;
        if self.period_ms <= 0.0 || self.costs_known < COST_HISTORY || !(0.0..MAX_SAMPLE_AGE_MS).contains(&age) {
            return 0.0;
        }
        let to_next = self.period_ms - age % self.period_ms;
        let delay = to_next - self.slowest_cost_ms() * 1.25 - self.margin_ms;
        if delay < MIN_DELAY_MS {
            return 0.0;
        }
        delay
    }

    fn observe_refresh(&mut self, sample: RefreshSample) {
        if let Some(prev) = self.last_refresh {
            let refreshes = sample.count.wrapping_sub(prev.count);
            if (1..=30).contains(&refreshes) {
                let period = (sample.at_ms - prev.at_ms) / f64::from(refreshes);
                if (MIN_PERIOD_MS..=MAX_PERIOD_MS).contains(&period) {
                    let moved = (period - self.period_ms).abs() > self.period_ms * 0.1;
                    // Another display or mode: take its rate at once.
                    self.period_ms = if moved { period } else { self.period_ms * 0.9 + period * 0.1 };
                } else if period < MIN_PERIOD_MS {
                    // Too fast a display to delay frames for; the old rate no longer holds.
                    self.period_ms = 0.0;
                }
            }
        }
        self.last_refresh = Some(sample);
    }

    /// Whether the GPU time of the frame just shown should be measured (the caller waits for it).
    /// `follows_frame` tells that it closely followed another one.
    pub fn wants_cost(&mut self, follows_frame: bool) -> bool {
        // Without refresh times (X11, macOS) no frame is delayed, so there is nothing to measure.
        if !follows_frame || self.last_refresh.is_none() {
            return false;
        }
        self.frames_since_measure += 1;
        self.frames_since_measure > self.measure_every() || self.costs_known < COST_HISTORY
    }

    fn measure_every(&self) -> u32 {
        // By the newest cost alone, so a lighter brush is noticed after one measurement.
        #[cfg(target_os = "linux")]
        if self.costs_ms[0] + self.margin_ms >= self.period_ms {
            return MEASURE_OVERLAPPING_EVERY;
        }
        MEASURE_EVERY
    }

    /// Time from the input drain of a frame until the GPU finished it.
    pub fn note_cost(&mut self, cost_ms: f64) {
        self.frames_since_measure = 0;
        if cost_ms.is_finite() && cost_ms > 0.0 {
            self.costs_ms.rotate_right(1);
            self.costs_ms[0] = cost_ms;
            self.costs_known = (self.costs_known + 1).min(COST_HISTORY);
        }
    }

    /// Frames that were timed for a refresh (usually by starting late) and missed it.
    pub fn late_frames(&self) -> u64 {
        self.late_frames
    }

    /// Forgets the display (new swapchain or device).
    pub fn reset(&mut self) {
        *self = Self {
            min_margin_ms: self.min_margin_ms,
            margin_ms: self.margin_ms,
            late_frames: self.late_frames,
            ..Self::default()
        };
    }

    /// Pacer for frames that reach the display through a Wayland compositor.
    #[cfg(target_os = "linux")]
    pub fn for_compositor() -> Self {
        Self { min_margin_ms: COMPOSITOR_MIN_MARGIN_MS, margin_ms: COMPOSITOR_MIN_MARGIN_MS, ..Self::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P60: f64 = 1000.0 / 60.0;

    /// Runs `frames` back-to-back frames that take `cost` ms; returns the delays and the number
    /// of frames that missed their refresh.
    fn run(pacer: &mut FramePacer, period: f64, cost: impl Fn(u32) -> f64, frames: u32) -> (Vec<f64>, u32) {
        let (mut refresh, mut missed, mut delays) = (1000u32, 0, Vec::new());
        for i in 0..frames {
            let at = f64::from(refresh) * period;
            let now = at + 0.2;
            let delay = pacer.delay_ms(now, 5.0, Some(RefreshSample { at_ms: at, count: refresh }));
            let c = cost(i);
            if pacer.wants_cost(true) {
                pacer.note_cost(c);
            }
            let refreshes = ((0.2 + delay + c) / period).ceil().max(1.0) as u32;
            missed += u32::from(delay > 0.0 && refreshes > 1);
            refresh += refreshes;
            delays.push(delay);
        }
        (delays, missed)
    }

    #[test]
    fn light_frames_start_late_and_never_miss() {
        let (delays, missed) = run(&mut FramePacer::default(), P60, |_| 3.0, 300);
        assert_eq!(missed, 0);
        assert!(delays[299] > 9.0, "{}", delays[299]);
        assert_eq!(delays[0], 0.0, "nothing is known on the first frame");
    }

    #[test]
    fn heavy_frames_and_fast_displays_are_not_delayed() {
        let (delays, _) = run(&mut FramePacer::default(), P60, |_| 12.0, 50);
        assert!(delays.iter().all(|&d| d == 0.0));
        let (delays, _) = run(&mut FramePacer::default(), 1000.0 / 240.0, |_| 1.5, 50);
        assert!(delays.iter().all(|&d| d == 0.0));
    }

    #[test]
    fn misses_widen_the_margin_and_die_out() {
        // Every 5th frame is far heavier than the measured ones.
        let mut pacer = FramePacer::default();
        let (_, first) = run(&mut pacer, P60, |i| if i % 5 == 4 { 8.0 } else { 2.0 }, 200);
        let (_, later) = run(&mut pacer, P60, |i| if i % 5 == 4 { 8.0 } else { 2.0 }, 400);
        assert!(first <= 6, "{first}");
        assert!(later <= 3, "{later}");
    }

    #[test]
    fn one_hitch_is_soon_forgotten() {
        let mut pacer = FramePacer::default();
        let (delays, _) = run(&mut pacer, P60, |i| if i == 2 { 320.0 } else { 3.0 }, 90);
        assert_eq!(delays[10], 0.0);
        assert!(delays[89] > 9.0, "{}", delays[89]);
    }

    #[test]
    fn a_single_frame_after_a_pause_is_drawn_at_once() {
        let mut pacer = FramePacer::default();
        run(&mut pacer, P60, |_| 3.0, 60);
        let r = RefreshSample { at_ms: 1060.0 * P60, count: 1060 };
        assert_eq!(pacer.delay_ms(r.at_ms + 1.0, 0.0, Some(r)), 0.0);
        assert_eq!(pacer.delay_ms(r.at_ms + 900.0, 5.0, Some(r)), 0.0, "old refresh");
        assert_eq!(pacer.delay_ms(r.at_ms + 1.0, 5.0, None), 0.0, "no refresh known");
    }

    #[test]
    fn follows_the_window_to_another_display() {
        let mut pacer = FramePacer::default();
        run(&mut pacer, P60, |_| 3.0, 60);
        let (delays, missed) = run(&mut pacer, 1000.0 / 90.0, |_| 3.0, 60);
        assert!(missed <= 1, "{missed}");
        assert!(delays[59] > 2.0 && delays[59] < 6.0, "{}", delays[59]);
    }

    /// A compositor that shows one queued frame per refresh and an acquire that never blocks.
    /// `gaps` is how long after the previous frame was shown the next one is asked for, `latch` how
    /// long before the refresh the compositor picks the frame up. Returns the delays and the number
    /// of refreshes left without a new frame.
    #[cfg(target_os = "linux")]
    fn run_latched(
        pacer: &mut FramePacer,
        cost: f64,
        latch: f64,
        gaps: impl Fn(u32) -> f64,
        frames: u32,
    ) -> (Vec<f64>, u32) {
        let (mut shown, mut skipped, mut delays) = (RefreshSample { at_ms: 1000.0 * P60, count: 1000 }, 0, Vec::new());
        for i in 0..frames {
            let now = shown.at_ms + gaps(i);
            let follows = gaps(i) < P60 * 1.5;
            // Like the engine, which decides this before it waits for the previous frame.
            let waits_for_previous = pacer.fits_one_refresh();
            let delay = pacer.delay_after_shown_ms(now, follows, Some(shown));
            if pacer.wants_cost(follows) {
                pacer.note_cost(cost);
            }
            // Overlapping frames keep up with the display as long as each takes less than a refresh.
            let time = if waits_for_previous { gaps(i) + delay + cost + latch } else { cost };
            let refreshes = (time / P60).ceil().max(1.0) as u32;
            skipped += refreshes - 1;
            shown = RefreshSample { at_ms: shown.at_ms + f64::from(refreshes) * P60, count: shown.count + refreshes };
            delays.push(delay);
        }
        (delays, skipped)
    }

    #[cfg(target_os = "linux")]
    fn run_reported(pacer: &mut FramePacer, cost: f64, gaps: impl Fn(u32) -> f64, frames: u32) -> (Vec<f64>, u32) {
        run_latched(pacer, cost, 0.0, gaps, frames)
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_compositor_that_picks_frames_up_early_is_learned() {
        // Light frames learn the margin; frames too heavy to wait go back to overlapping instead of
        // missing every refresh.
        // With the longest latch the margin takes six misses to grow from 4 ms to the whole refresh.
        for (cost, latch, most) in [(3.0, 6.0, 6), (11.0, 6.0, 6), (3.0, 15.0, 12)] {
            let mut pacer = FramePacer::for_compositor();
            // The cost is learned first, no frame is aimed yet.
            run_latched(&mut pacer, cost, latch, |_| 0.2, COST_HISTORY as u32 + 1);
            let (_, skipped) = run_latched(&mut pacer, cost, latch, |_| 0.2, 600);
            // The margin has shrunk enough for a new try after 0, 83 and 583 frames; a try costs two
            // refreshes, as the miss is only known once the next frame has waited too.
            assert!(skipped <= most, "cost {cost}, latch {latch}: {skipped}");
        }
    }

    #[test]
    fn a_display_too_fast_to_pace_forgets_the_old_rate() {
        let mut pacer = FramePacer::default();
        run(&mut pacer, P60, |_| 3.0, 60);
        let (delays, _) = run(&mut pacer, 1000.0 / 540.0, |_| 1.0, 20);
        assert!(delays[2..].iter().all(|&d| d == 0.0), "{delays:?}");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn overlapping_frames_are_rarely_measured() {
        let measured = |pacer: &mut FramePacer, cost: f64| {
            (0..62).filter(|_| pacer.wants_cost(true).then(|| pacer.note_cost(cost)).is_some()).count()
        };
        let mut pacer = FramePacer::for_compositor();
        run_reported(&mut pacer, 20.0, |_| 0.2, 60);
        assert!(measured(&mut pacer, 20.0) <= 2);
        // A lighter brush: one measurement notices it, the next ones replace the history.
        measured(&mut pacer, 3.0);
        measured(&mut pacer, 3.0);
        assert!(pacer.fits_one_refresh());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn reported_frames_start_late_without_a_blocking_acquire() {
        let mut pacer = FramePacer::for_compositor();
        // Some frames are asked for right after the refresh, some when a pen sample comes in.
        let (delays, skipped) = run_reported(&mut pacer, 3.0, |i| if i % 2 == 0 { 0.2 } else { 5.0 }, 300);
        assert_eq!((skipped, pacer.late_frames()), (0, 0));
        assert!(delays[298] > 8.0 && delays[299] > 3.0, "{} {}", delays[298], delays[299]);
        let r = RefreshSample { at_ms: 2000.0 * P60, count: 2000 };
        assert_eq!(pacer.delay_after_shown_ms(r.at_ms + 200.0, false, Some(r)), 0.0, "after a pause");
        assert_eq!(pacer.delay_after_shown_ms(r.at_ms + 1.0, true, None), 0.0, "unknown refresh rate");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_reported_miss_widens_the_margin() {
        let mut pacer = FramePacer::for_compositor();
        run_reported(&mut pacer, 3.0, |_| 0.2, 60);
        let at = |count: u32| RefreshSample { at_ms: f64::from(count) * P60, count };
        let before = pacer.delay_after_shown_ms(at(1100).at_ms + 0.2, true, Some(at(1100)));
        assert_eq!(pacer.late_frames(), 0, "a frame after a pause is not the one that was aimed");
        // Aimed at refresh 1101, shown at 1102.
        let after = pacer.delay_after_shown_ms(at(1102).at_ms + 0.2, true, Some(at(1102)));
        assert_eq!(pacer.late_frames(), 1);
        assert!(after < before - 1.5, "{before} {after}");
        // Dropped by the compositor: the newest refresh is still the old one.
        pacer.delay_after_shown_ms(at(1102).at_ms + 9.0, true, Some(at(1102)));
        assert_eq!(pacer.late_frames(), 1);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn heavy_frames_may_overlap() {
        let mut pacer = FramePacer::for_compositor();
        run_reported(&mut pacer, 3.0, |_| 0.2, 2);
        assert!(pacer.fits_one_refresh(), "the cost is not known yet");
        run_reported(&mut pacer, 3.0, |_| 0.2, 60);
        assert!(pacer.fits_one_refresh());
        let (delays, _) = run_reported(&mut pacer, 14.0, |_| 0.2, 60);
        assert!(!pacer.fits_one_refresh());
        assert_eq!(delays[59], 0.0);
        let mut pacer = FramePacer::for_compositor();
        run_reported(&mut pacer, 3.0, |_| 0.2, 60);
        pacer.delay_after_shown_ms(3000.0 * P60, true, None);
        assert!(!pacer.fits_one_refresh(), "the refresh rate is no longer known");
    }
}
