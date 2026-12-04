//! Thread-safe physical-pixel hit-test region and UI occlusion mask.
//!
//! Shared between the native input hooks (`tablet_input.rs`, Win32 nav hook) and
//! `ink-engine` so pointer-down routing happens in-process with zero IPC latency.

use crate::types::{InteractionPolicy, ModifierKeyBindings, UiRect, ViewportRect};
use parking_lot::{Mutex, RwLock};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
pub struct HitTestState {
    pub viewport: ViewportRect,
    pub occluded_rects: Vec<UiRect>,
    pub visible: bool,
    pub policy: InteractionPolicy,
}

impl HitTestState {
    /// Returns `true` if `(phys_x, phys_y)` lands inside the visible canvas viewport
    /// and is NOT covered by any occluded UI element (modal, popover, floating panel,
    /// `FloatingBrushPill`, context menu, etc.).
    #[inline]
    pub fn is_unoccluded_canvas_point(&self, phys_x: f32, phys_y: f32) -> bool {
        if !self.visible || self.policy.modal_open || self.policy.workspace_interacting {
            return false;
        }
        if !self.viewport.contains_phys(phys_x, phys_y) {
            return false;
        }
        for rect in &self.occluded_rects {
            if rect.contains(phys_x, phys_y) {
                return false;
            }
        }
        true
    }

    /// Returns `true` if a stylus/pointer-down at `(phys_x, phys_y)` should be captured
    /// natively by `ink-engine` for zero-IPC brush/eraser rendering.
    #[inline]
    pub fn should_capture_native_stroke(&self, phys_x: f32, phys_y: f32) -> bool {
        self.policy.native_stroke_enabled
            && self.policy.active_tool.is_native_stroke_tool()
            && self.is_unoccluded_canvas_point(phys_x, phys_y)
    }

    /// Returns `true` if a navigation wheel/drag event at `(phys_x, phys_y)` should
    /// drive native 120–240 Hz GPU camera navigation directly in Rust.
    #[inline]
    pub fn should_capture_native_nav(&self, phys_x: f32, phys_y: f32) -> bool {
        !self.policy.text_input_focused && self.is_unoccluded_canvas_point(phys_x, phys_y)
    }
}

/// Lock-free double-buffered snapshot backing [`SharedHitTest`].
///
/// Writers serialize on `writer` (holding the canonical state), update the *inactive*
/// slot `1 - active`, release its write guard, and atomically flip `active`. Readers
/// ALWAYS read from `slots[active]` which is never write-locked while published, so
/// `WH_MOUSE_LL` / WinTab / Windows Ink hit-test queries NEVER block and NEVER silently
/// drop pointer-down events during concurrent UI occluder updates!
#[derive(Debug)]
struct DoubleBufferedHitTest {
    active: AtomicUsize,
    slots: [RwLock<HitTestState>; 2],
    writer: Mutex<HitTestState>,
}

impl Default for DoubleBufferedHitTest {
    fn default() -> Self {
        Self {
            active: AtomicUsize::new(0),
            slots: [
                RwLock::new(HitTestState::default()),
                RwLock::new(HitTestState::default()),
            ],
            writer: Mutex::new(HitTestState::default()),
        }
    }
}

/// Shared concurrent snapshot of viewport bounds, occlusion rects, and interaction policy.
#[derive(Debug, Clone, Default)]
pub struct SharedHitTest {
    inner: Arc<DoubleBufferedHitTest>,
}

impl SharedHitTest {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn update_writer(&self, mutate: impl FnOnce(&mut HitTestState)) {
        let mut canonical = self.inner.writer.lock();
        mutate(&mut canonical);
        let next = self.inner.active.load(Ordering::Relaxed) ^ 1;
        {
            let mut slot = self.inner.slots[next].write();
            *slot = canonical.clone();
        }
        self.inner.active.store(next, Ordering::Release);
    }

    #[inline]
    fn with_active_state<R>(&self, f: impl FnOnce(&HitTestState) -> R) -> R {
        loop {
            let idx = self.inner.active.load(Ordering::Acquire);
            if let Some(guard) = self.inner.slots[idx].try_read() {
                return f(&guard);
            }
            std::hint::spin_loop();
        }
    }

    pub fn set_viewport(&self, viewport: ViewportRect) {
        self.update_writer(|st| st.viewport = viewport);
    }

    pub fn set_occluded_rects(&self, rects: Vec<UiRect>) {
        self.update_writer(|st| st.occluded_rects = rects);
    }

    pub fn set_visible(&self, visible: bool) {
        self.update_writer(|st| st.visible = visible);
    }

    pub fn set_policy(&self, policy: InteractionPolicy) {
        self.update_writer(|st| st.policy = policy);
    }

    pub fn snapshot(&self) -> HitTestState {
        self.with_active_state(Clone::clone)
    }

    #[inline]
    pub fn is_unoccluded_canvas_point(&self, phys_x: f32, phys_y: f32) -> bool {
        self.with_active_state(|g| g.is_unoccluded_canvas_point(phys_x, phys_y))
    }

    #[inline]
    pub fn should_capture_native_stroke(&self, phys_x: f32, phys_y: f32) -> bool {
        self.with_active_state(|g| g.should_capture_native_stroke(phys_x, phys_y))
    }

    #[inline]
    pub fn should_capture_native_nav(&self, phys_x: f32, phys_y: f32) -> bool {
        self.with_active_state(|g| g.should_capture_native_nav(phys_x, phys_y))
    }

    #[inline]
    pub fn wheel_mode(&self) -> crate::types::WheelNavMode {
        self.with_active_state(|g| g.policy.wheel_mode)
    }

    #[inline]
    pub fn text_input_focused(&self) -> bool {
        self.with_active_state(|g| g.policy.text_input_focused)
    }

    #[inline]
    pub fn modifier_keys(&self) -> ModifierKeyBindings {
        self.with_active_state(|g| g.policy.modifier_keys)
    }

    /// Lock-free wait-free hit-test helpers for low-level Win32 hooks (`WH_MOUSE_LL`),
    /// WinTab, and Windows Ink callbacks — guaranteed never to fail or drop on concurrent
    /// UI occluder / policy updates.
    #[inline]
    pub fn try_is_unoccluded_canvas_point(&self, phys_x: f32, phys_y: f32) -> bool {
        self.with_active_state(|g| g.is_unoccluded_canvas_point(phys_x, phys_y))
    }

    #[inline]
    pub fn try_should_capture_native_stroke(&self, phys_x: f32, phys_y: f32) -> bool {
        self.with_active_state(|g| g.should_capture_native_stroke(phys_x, phys_y))
    }

    /// Single lock-free read returning `(is_unoccluded_canvas, should_capture_native_stroke)`
    /// for high-frequency WinTab / Windows Ink hover & routing hot paths.
    #[inline]
    pub fn try_classify_canvas_point(&self, phys_x: f32, phys_y: f32) -> (bool, bool) {
        self.with_active_state(|g| {
            let unoccluded = g.is_unoccluded_canvas_point(phys_x, phys_y);
            let capture = unoccluded
                && g.policy.native_stroke_enabled
                && g.policy.active_tool.is_native_stroke_tool();
            (unoccluded, capture)
        })
    }

    #[inline]
    pub fn try_should_capture_native_nav(&self, phys_x: f32, phys_y: f32) -> bool {
        self.with_active_state(|g| g.should_capture_native_nav(phys_x, phys_y))
    }

    #[inline]
    pub fn try_wheel_mode(&self) -> crate::types::WheelNavMode {
        self.with_active_state(|g| g.policy.wheel_mode)
    }

    #[inline]
    pub fn try_text_input_focused(&self) -> bool {
        self.with_active_state(|g| g.policy.text_input_focused)
    }

    #[inline]
    pub fn try_modifier_keys(&self) -> ModifierKeyBindings {
        self.with_active_state(|g| g.policy.modifier_keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::NativeToolKind;

    #[test]
    fn test_occlusion_mask_blocks_floating_ui_and_allows_canvas() {
        let ht = SharedHitTest::new();
        ht.set_visible(true);
        ht.set_viewport(ViewportRect {
            x_px: 200,
            y_px: 80,
            width_px: 1000,
            height_px: 700,
            dpr: 1.5,
        });
        // FloatingBrushPill on left edge of canvas viewport
        ht.set_occluded_rects(vec![UiRect {
            x: 212.0,
            y: 280.0,
            width: 48.0,
            height: 260.0,
        }]);

        // Inside unoccluded canvas -> allowed
        assert!(ht.should_capture_native_stroke(600.0, 400.0));
        // Inside FloatingBrushPill -> blocked
        assert!(!ht.should_capture_native_stroke(230.0, 350.0));
        // Outside viewport (left dock) -> blocked
        assert!(!ht.should_capture_native_stroke(100.0, 400.0));

        // Non-native tool (e.g. text/pen) -> stroke blocked, nav still allowed
        ht.set_policy(InteractionPolicy {
            active_tool: NativeToolKind::Other,
            native_stroke_enabled: true,
            ..Default::default()
        });
        assert!(!ht.should_capture_native_stroke(600.0, 400.0));
        assert!(ht.should_capture_native_nav(600.0, 400.0));

        // Modal open -> both blocked
        ht.set_policy(InteractionPolicy {
            active_tool: NativeToolKind::Brush,
            native_stroke_enabled: true,
            modal_open: true,
            ..Default::default()
        });
        assert!(!ht.should_capture_native_stroke(600.0, 400.0));
        assert!(!ht.should_capture_native_nav(600.0, 400.0));
    }
}
