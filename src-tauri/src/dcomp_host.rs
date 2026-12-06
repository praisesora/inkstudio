//! Windows DirectComposition visual host for InkStudio's hybrid DX12 + WebView2 layering.
//!
//! # Visual Tree Architecture (`wry 0.58.x` / `tauri 2.13.x` on Windows 10/11)
//!
//! `wry` creates a child container HWND (`WRY_WEBVIEW`) inside the top-level `main_hwnd`
//! and hosts WebView2 via `ICoreWebView2Controller`. The top-level `main` window is kept
//! strictly **opaque** (`"transparent": false, "backgroundColor": "#16161600"`):
//! - `tao` does **not** activate legacy Vista `DwmEnableBlurBehindWindow`, so desktop
//!   windows behind Ink Studio can never bleed through `<main>`.
//! - `tauri-runtime-wry` does **not** allocate a GDI `softbuffer::Surface` or blit
//!   `0x00000000` onto `main_hwnd` on `WM_PAINT` / `RedrawRequested`.
//! - `wry` still receives `A = 0` (`#16161600`) for WebView2 (`ICoreWebView2ControllerOptions3`
//!   before creation + `ICoreWebView2Controller2` after creation), so WebView2's transparent
//!   `<main>` cutout composites cleanly over `canvas_visual` with zero white flash.
//!
//! We bind an `IDCompositionTarget` directly to `main_hwnd` with `topmost = false`:
//! - **Layer 1 (Opaque Window Backing):** `main_hwnd` filled with `#161616` matte (never
//!   transparent to underlying desktop applications).
//! - **Layer 2 (Bottom visual — `canvas_visual`):** Receives `wgpu` DX12 flip-model composition
//!   swapchain (`CreateSwapChainForComposition`, `DXGI_SWAP_EFFECT_FLIP_DISCARD`,
//!   `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`, `SetMaximumFrameLatency(1)`),
//!   offset and clipped in physical client pixels to the transparent `<main>` viewport cutout,
//!   and committed atomically strictly **after** `queue.present()`.
//! - **Layer 3 (Top layer — WebView2 UI):** Because `CreateTargetForHwnd(main_hwnd, false)`
//!   places our visual tree strictly beneath child HWNDs (`WRY_WEBVIEW`) in DWM, the transparent
//!   WebView2 UI renders cleanly on top with ZERO opaque canvas child HWND and ZERO clipping
//!   of dropdowns, tooltips, floating dock panels, modals, or `FloatingBrushPill`.
//! - If a future `wry` switches to `ICoreWebView2CompositionController`, `configure_webview2_controller`
//!   also opportunistically attaches a top `webview_visual` above `canvas_visual` via
//!   `SetRootVisualTarget`.
//!
//! # Lifecycle & Drop Order Invariant
//! `EngineHandle::shutdown()` MUST join the render thread (dropping `wgpu::Surface` and the
//! DXGI swapchain) strictly BEFORE `DCompHost::clear_content()` and dropping `DCompHost`.

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::sync::{Mutex, Once};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2CompositionController, ICoreWebView2Controller, ICoreWebView2Controller2,
        COREWEBVIEW2_COLOR,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
    use windows::Win32::Graphics::DirectComposition::{
        DCompositionCreateDevice2, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
        DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, DCOMPOSITION_BORDER_MODE_HARD,
    };
    use windows_core::{IUnknown, Interface};
    use windows_sys::Win32::Foundation::HWND as SysHwnd;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowThreadProcessId, IsWindow,
        RegisterClassW, SetWindowPos, ShowWindowAsync, HWND_BOTTOM, SWP_ASYNCWINDOWPOS,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SW_HIDE, WNDCLASSW, WS_CHILD,
        WS_CLIPSIBLINGS, WS_DISABLED, WS_EX_NOPARENTNOTIFY, WS_EX_NOREDIRECTIONBITMAP,
        WS_EX_TRANSPARENT, WS_VISIBLE,
    };

    struct FallbackChildHwnd(isize);

    impl Drop for FallbackChildHwnd {
        fn drop(&mut self) {
            if self.0 == 0 {
                return;
            }
            unsafe {
                let hwnd = self.0 as SysHwnd;
                if IsWindow(hwnd) == 0 {
                    return;
                }
                let mut pid = 0u32;
                let owner_tid = GetWindowThreadProcessId(hwnd, &mut pid);
                if owner_tid == GetCurrentThreadId() {
                    let _ = DestroyWindow(hwnd);
                } else {
                    // Destroying a window created on another thread is disallowed in Win32;
                    // hide it asynchronously and let parent window teardown destroy it cleanly.
                    let _ = ShowWindowAsync(hwnd, SW_HIDE);
                }
            }
        }
    }

    fn create_fallback_underlay_child_hwnd(parent_raw: isize) -> Result<isize, String> {
        static REGISTER_CLASS: Once = Once::new();
        let class_name: Vec<u16> = "InkStudioDCompUnderlayChild\0".encode_utf16().collect();
        REGISTER_CLASS.call_once(|| unsafe {
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(DefWindowProcW),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: std::ptr::null_mut(),
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            let _ = RegisterClassW(&wc);
        });

        unsafe {
            let child = CreateWindowExW(
                WS_EX_NOPARENTNOTIFY | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP,
                class_name.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_DISABLED | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                parent_raw as SysHwnd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if child.is_null() {
                return Err(
                    "CreateWindowExW failed for DirectComposition fallback child HWND".to_string(),
                );
            }
            // Place strictly at HWND_BOTTOM beneath WRY_WEBVIEW so transparent WebView2 UI stays on top.
            let _ = SetWindowPos(
                child,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
            );
            Ok(child as isize)
        }
    }

    struct DCompInner {
        canvas_visual: IDCompositionVisual,
        root_visual: IDCompositionVisual,
        webview_visual: Option<IDCompositionVisual>,
        _target: IDCompositionTarget,
        device: IDCompositionDevice,
        last_rect: (i32, i32, u32, u32, bool),
        staged_rect: Option<(i32, i32, u32, u32, bool)>,
        force_reapply: bool,
        // Declared LAST so COM visuals/target/device drop strictly before destroying the child HWND.
        fallback_child_hwnd: Option<FallbackChildHwnd>,
    }

    pub struct DCompHost {
        inner: Mutex<DCompInner>,
    }

    // SAFETY: DirectComposition COM interfaces are agile/MTA-safe when access is serialized.
    // Every method acquires `self.inner: Mutex<DCompInner>` before touching any COM pointer.
    unsafe impl Send for DCompHost {}
    unsafe impl Sync for DCompHost {}

    impl DCompHost {
        /// Creates a DirectComposition device, non-topmost target bound to `main_hwnd`,
        /// and bottom `canvas_visual` ready to receive `wgpu`'s DX12 composition swapchain.
        pub fn new(main_hwnd_raw: isize) -> Result<Self, String> {
            if main_hwnd_raw == 0 {
                return Err("Cannot initialize DirectComposition with null HWND".to_string());
            }
            let hwnd = HWND(main_hwnd_raw as *mut c_void);

            unsafe {
                let device: IDCompositionDevice =
                    DCompositionCreateDevice2(None::<&IUnknown>).map_err(|e| {
                        format!("DCompositionCreateDevice2 failed: {e}")
                    })?;

                // `topmost = false` layers the DirectComposition tree strictly BENEATH
                // child HWNDs (`WRY_WEBVIEW` / WebView2) so transparent UI chrome, modals,
                // tooltips, and floating panels composite cleanly on top without clipping.
                // If a third-party Windows 11 overlay/mod (e.g. Discord Overlay, RTSS,
                // MicaForEveryone) already bound a non-topmost DComp target to `main_hwnd`
                // (`DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED`), fall back seamlessly to a
                // click-through `WS_CHILD | WS_DISABLED` underlay HWND at `HWND_BOTTOM`!
                let (target, fallback_child_hwnd) = match device.CreateTargetForHwnd(hwnd, false) {
                    Ok(t) => (t, None),
                    Err(primary_err) => {
                        let child_raw = create_fallback_underlay_child_hwnd(main_hwnd_raw)
                            .map_err(|child_err| {
                                format!(
                                    "IDCompositionDevice::CreateTargetForHwnd failed ({primary_err}); child fallback also failed: {child_err}"
                                )
                            })?;
                        let child_guard = FallbackChildHwnd(child_raw);
                        let child_target = device
                            .CreateTargetForHwnd(HWND(child_raw as *mut c_void), false)
                            .map_err(|child_err| {
                                format!(
                                    "IDCompositionDevice::CreateTargetForHwnd failed on main HWND ({primary_err}) and fallback child HWND ({child_err})"
                                )
                            })?;
                        (child_target, Some(child_guard))
                    }
                };

                let root_visual = device
                    .CreateVisual()
                    .map_err(|e| format!("CreateVisual(root) failed: {e}"))?;
                let canvas_visual = device
                    .CreateVisual()
                    .map_err(|e| format!("CreateVisual(canvas) failed: {e}"))?;

                target
                    .SetRoot(&root_visual)
                    .map_err(|e| format!("IDCompositionTarget::SetRoot failed: {e}"))?;
                root_visual
                    .AddVisual(&canvas_visual, false, None)
                    .map_err(|e| format!("AddVisual(canvas) failed: {e}"))?;

                // Enforce hard clip edges and 1:1 physical-pixel presentation with zero
                // soft-border antialiasing seams or bilinear resampling blur.
                let _ = canvas_visual.SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD);
                let _ = canvas_visual.SetBitmapInterpolationMode(
                    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                );

                // Start hidden/clipped to 0x0 until React reports an active document viewport.
                let empty_clip = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                };
                let _ = canvas_visual.SetOffsetX2(0.0);
                let _ = canvas_visual.SetOffsetY2(0.0);
                let _ = canvas_visual.SetClip2(&empty_clip);
                device
                    .Commit()
                    .map_err(|e| format!("Initial IDCompositionDevice::Commit failed: {e}"))?;

                Ok(Self {
                    inner: Mutex::new(DCompInner {
                        canvas_visual,
                        root_visual,
                        webview_visual: None,
                        _target: target,
                        device,
                        last_rect: (0, 0, 0, 0, false),
                        staged_rect: None,
                        force_reapply: false,
                        fallback_child_hwnd,
                    }),
                })
            }
        }

        /// Returns true if DirectComposition fell back to a dedicated click-through underlay child HWND
        /// because another process/overlay already bound a DirectComposition target to `main_hwnd`.
        pub fn using_child_hwnd_fallback(&self) -> bool {
            self.inner
                .lock()
                .map(|g| g.fallback_child_hwnd.is_some())
                .unwrap_or(false)
        }

        /// Enforces transparent WebView2 default background (`ARGB = 0,0,0,0`) and, if the
        /// WebView2 controller exposes `ICoreWebView2CompositionController`, attaches a top
        /// visual strictly above `canvas_visual`.
        pub fn configure_webview2_controller(
            &self,
            controller: &ICoreWebView2Controller,
        ) -> String {
            unsafe {
                if let Ok(controller2) = controller.cast::<ICoreWebView2Controller2>() {
                    let _ = controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                        A: 0,
                        R: 0,
                        G: 0,
                        B: 0,
                    });
                }

                // Future-proof: if wry ever uses ICoreWebView2CompositionController, place
                // WebView2's visual directly above canvas_visual in our single visual tree.
                if let Ok(comp_controller) = controller.cast::<ICoreWebView2CompositionController>()
                {
                    if let Ok(mut guard) = self.inner.lock() {
                        if guard.webview_visual.is_none() {
                            if let Ok(wv_visual) = guard.device.CreateVisual() {
                                let canvas_ref = guard.canvas_visual.clone();
                                if guard
                                    .root_visual
                                    .AddVisual(&wv_visual, true, Some(&canvas_ref))
                                    .is_ok()
                                    && comp_controller.SetRootVisualTarget(&wv_visual).is_ok()
                                {
                                    let _ = guard.device.Commit();
                                    guard.webview_visual = Some(wv_visual);
                                    return "DirectComposition (Dual Visual)".to_string();
                                }
                            }
                        }
                    }
                }
            }

            if self.using_child_hwnd_fallback() {
                "DirectComposition (Child HWND Underlay)".to_string()
            } else {
                "DirectComposition (Underlay)".to_string()
            }
        }

        /// Returns the raw `IDCompositionVisual` COM pointer for `wgpu`'s
        /// `SurfaceTargetUnsafe::CompositionVisual`.
        ///
        /// `wgpu-hal` calls `IDCompositionVisual::from_raw_borrowed` + `.to_owned()` (AddRef)
        /// immediately during `create_surface_unsafe`.
        pub fn canvas_visual_raw(&self) -> Result<*mut c_void, String> {
            let guard = self
                .inner
                .lock()
                .map_err(|_| "DirectComposition host mutex poisoned".to_string())?;
            Ok(guard.canvas_visual.as_raw())
        }

        /// Stages a canvas viewport offset/clip update to be applied and committed atomically
        /// on the render thread when `commit()` runs strictly **after** `queue.present()`, so the
        /// DirectComposition clip rect never updates ahead of DXGI swapchain buffers.
        /// Hiding (`visible == false` or empty rect) is committed immediately.
        ///
        /// Returns `Ok(true)` if the visual rect changed or a re-apply/commit is pending,
        /// or `Ok(false)` if the rect is identical to the already-committed visual state.
        pub fn stage_canvas_viewport(
            &self,
            x_px: i32,
            y_px: i32,
            width_px: u32,
            height_px: u32,
            visible: bool,
        ) -> Result<bool, String> {
            if !visible || width_px == 0 || height_px == 0 {
                let changed = self.set_canvas_viewport_inner(0, 0, 0, 0, false)?;
                return Ok(changed);
            }
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "DirectComposition host mutex poisoned".to_string())?;
            let next = (x_px, y_px, width_px, height_px, visible);
            if guard.last_rect == next && !guard.force_reapply {
                guard.staged_rect = None;
                return Ok(false);
            }
            guard.staged_rect = Some(next);
            Ok(true)
        }

        /// Marks the visual offset/clip for unconditional re-application on the next atomic
        /// post-present `commit()` (used on window show, restore, display change, and DWM reset).
        pub fn reassert_viewport(&self) {
            if let Ok(mut guard) = self.inner.lock() {
                guard.force_reapply = true;
            }
        }

        /// Positions and clips `canvas_visual` to the physical client-pixel viewport cutout
        /// and commits the DirectComposition batch immediately.
        pub fn set_canvas_viewport(
            &self,
            x_px: i32,
            y_px: i32,
            width_px: u32,
            height_px: u32,
            visible: bool,
        ) -> Result<(), String> {
            let _ = self.set_canvas_viewport_inner(x_px, y_px, width_px, height_px, visible)?;
            Ok(())
        }

        fn set_canvas_viewport_inner(
            &self,
            x_px: i32,
            y_px: i32,
            width_px: u32,
            height_px: u32,
            visible: bool,
        ) -> Result<bool, String> {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "DirectComposition host mutex poisoned".to_string())?;
            guard.staged_rect = None;

            let next = (x_px, y_px, width_px, height_px, visible);
            if guard.last_rect == next && !guard.force_reapply {
                return Ok(false);
            }

            Self::apply_rect_locked(&mut guard, next)?;
            guard.force_reapply = false;
            unsafe {
                guard
                    .device
                    .Commit()
                    .map_err(|e| format!("IDCompositionDevice::Commit failed: {e}"))?;
            }
            Ok(true)
        }

        fn apply_rect_locked(
            guard: &mut DCompInner,
            next: (i32, i32, u32, u32, bool),
        ) -> Result<(), String> {
            let (x_px, y_px, width_px, height_px, visible) = next;
            let clip = if visible && width_px > 0 && height_px > 0 {
                D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: width_px as f32,
                    bottom: height_px as f32,
                }
            } else {
                D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                }
            };

            unsafe {
                if let Some(ref child) = guard.fallback_child_hwnd {
                    let child_hwnd = child.0 as SysHwnd;
                    let (cx, cy, cw, ch) = if visible && width_px > 0 && height_px > 0 {
                        (x_px, y_px, width_px as i32, height_px as i32)
                    } else {
                        (0, 0, 0, 0)
                    };
                    let _ = SetWindowPos(
                        child_hwnd,
                        HWND_BOTTOM,
                        cx,
                        cy,
                        cw,
                        ch,
                        SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
                    );
                    guard
                        .canvas_visual
                        .SetOffsetX2(0.0)
                        .map_err(|e| format!("SetOffsetX2 failed: {e}"))?;
                    guard
                        .canvas_visual
                        .SetOffsetY2(0.0)
                        .map_err(|e| format!("SetOffsetY2 failed: {e}"))?;
                    guard
                        .canvas_visual
                        .SetClip2(&clip)
                        .map_err(|e| format!("SetClip2 failed: {e}"))?;
                } else {
                    guard
                        .canvas_visual
                        .SetOffsetX2(x_px as f32)
                        .map_err(|e| format!("SetOffsetX2 failed: {e}"))?;
                    guard
                        .canvas_visual
                        .SetOffsetY2(y_px as f32)
                        .map_err(|e| format!("SetOffsetY2 failed: {e}"))?;
                    guard
                        .canvas_visual
                        .SetClip2(&clip)
                        .map_err(|e| format!("SetClip2 failed: {e}"))?;
                }
            }
            guard.last_rect = next;
            Ok(())
        }

        /// Applies any staged viewport offset/clip and commits pending DirectComposition updates
        /// strictly **after** `queue.present()` (required after `wgpu::Surface::configure`, because
        /// `wgpu-hal` calls `IDCompositionVisual::SetContent` without committing the caller's
        /// `IDCompositionDevice`).
        pub fn commit(&self) {
            if let Ok(mut guard) = self.inner.lock() {
                if let Some(staged) = guard.staged_rect.take() {
                    if guard.last_rect != staged || guard.force_reapply {
                        let _ = Self::apply_rect_locked(&mut guard, staged);
                    }
                    guard.force_reapply = false;
                } else if guard.force_reapply {
                    let current = guard.last_rect;
                    let _ = Self::apply_rect_locked(&mut guard, current);
                    guard.force_reapply = false;
                }
                unsafe {
                    let _ = guard.device.Commit();
                }
            }
        }

        /// Detaches swapchain content from `canvas_visual` and commits.
        /// Call strictly AFTER `EngineHandle::shutdown()` joins the GPU thread.
        pub fn clear_content(&self) {
            if let Ok(mut guard) = self.inner.lock() {
                guard.staged_rect = None;
                guard.force_reapply = false;
                unsafe {
                    let _ = guard.canvas_visual.SetContent(None::<&IUnknown>);
                    let empty_clip = D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: 0.0,
                        bottom: 0.0,
                    };
                    let _ = guard.canvas_visual.SetClip2(&empty_clip);
                    let _ = guard.device.Commit();
                }
                guard.last_rect = (0, 0, 0, 0, false);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use ink_engine::{
            CameraState, EngineCommand, EngineConfig, EngineHandle, NativeInputSample,
            SurfaceTarget, ViewportRect,
        };
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW, WS_POPUP,
        };

        #[test]
        fn test_direct_composition_wgpu_dx12_swapchain_configure_and_present() {
            unsafe {
                let class_name: Vec<u16> =
                    "InkStudioDCompTestWindow\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(DefWindowProcW),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: std::ptr::null_mut(),
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                // Create a hidden top-level WS_POPUP window (never shown on screen) to exercise
                // real IDCompositionTarget + DXGI CreateSwapChainForComposition + latency=1.
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    320,
                    240,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                assert!(!hwnd.is_null(), "CreateWindowExW for test window failed");

                let dcomp = Arc::new(
                    DCompHost::new(hwnd as isize).expect("DCompHost::new failed on test HWND"),
                );
                let visual_raw = dcomp.canvas_visual_raw().expect("canvas_visual_raw");
                let dcomp_commit = Arc::clone(&dcomp);
                let target = SurfaceTarget::from_composition_visual(
                    visual_raw,
                    Arc::new(move || {
                        dcomp_commit.commit();
                    }),
                );

                let spawned = EngineHandle::spawn(
                    target,
                    EngineConfig {
                        doc_width: 512,
                        doc_height: 512,
                        show_checkerboard: true,
                        matte_color: [0.086, 0.086, 0.086, 1.0],
                        ..Default::default()
                    },
                );

                let (handle, mut producers) = match spawned {
                    Ok(pair) => pair,
                    Err(err) => {
                        eprintln!(
                            "Skipping live DirectComposition DX12 test (no DX12 adapter): {err}"
                        );
                        dcomp.clear_content();
                        drop(dcomp);
                        DestroyWindow(hwnd);
                        return;
                    }
                };

                dcomp
                    .set_canvas_viewport(16, 16, 288, 208, true)
                    .expect("set_canvas_viewport");
                handle.send_command(EngineCommand::SetVisible(true));
                handle.send_command(EngineCommand::SetViewport(ViewportRect {
                    x_px: 16,
                    y_px: 16,
                    width_px: 288,
                    height_px: 208,
                    dpr: 1.0,
                }));
                handle.send_command(EngineCommand::SetCamera(CameraState {
                    pan_x: 144.0,
                    pan_y: 104.0,
                    zoom: 0.4,
                    rotation: 0.0,
                    flip_x: false,
                    flip_y: false,
                }));

                let now = ink_engine::clock::now_ms();
                producers.wintab.push_batch(&[
                    NativeInputSample {
                        phys_x: 100.0,
                        phys_y: 100.0,
                        pressure: 0.5,
                        tilt_x: 0.0,
                        tilt_y: 0.0,
                        twist: 0.0,
                        timestamp_ms: now,
                        buttons: 1,
                        phase: 1,
                        backend: 1,
                    },
                    NativeInputSample {
                        phys_x: 200.0,
                        phys_y: 140.0,
                        pressure: 0.85,
                        tilt_x: 0.0,
                        tilt_y: 0.0,
                        twist: 0.0,
                        timestamp_ms: now + 4.0,
                        buttons: 1,
                        phase: 2,
                        backend: 1,
                    },
                    NativeInputSample {
                        phys_x: 200.0,
                        phys_y: 140.0,
                        pressure: 0.0,
                        tilt_x: 0.0,
                        tilt_y: 0.0,
                        twist: 0.0,
                        timestamp_ms: now + 8.0,
                        buttons: 0,
                        phase: 3,
                        backend: 1,
                    },
                ]);

                let deadline = Instant::now() + Duration::from_secs(4);
                while Instant::now() < deadline {
                    if handle.diagnostics().total_frames_rendered >= 1 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }

                let diag = handle.diagnostics();
                assert!(diag.ready, "DX12 DirectComposition engine should be ready");
                assert_eq!(diag.backend, "DX12");
                assert_eq!(diag.max_frame_latency, 1);
                assert!(
                    diag.total_frames_rendered >= 1,
                    "Expected at least 1 presented DirectComposition frame, got {}",
                    diag.total_frames_rendered
                );

                // Exercise DPI changes (1.0, 1.25, 1.5, 2.0), resize, 0x0 minimize guard,
                // restore, and hide/show transitions without panic or device loss.
                let transitions: &[(i32, i32, u32, u32, f32, bool)] = &[
                    (16, 16, 288, 208, 1.25, true),
                    (24, 18, 260, 190, 1.5, true),
                    (0, 0, 0, 0, 1.5, false),       // Minimize / 0x0 guard
                    (20, 12, 300, 220, 2.0, true),  // Restore at 2.0x DPR
                    (20, 12, 300, 220, 1.0, false), // WelcomeScreen / Home hide
                    (12, 12, 296, 216, 1.0, true),  // Return to workspace
                ];
                let frames_before = handle.diagnostics().total_frames_rendered;
                for &(x, y, w, h, dpr, vis) in transitions {
                    dcomp
                        .set_canvas_viewport(x, y, w, h, vis)
                        .expect("set_canvas_viewport transition");
                    handle.send_command(EngineCommand::SetViewport(ViewportRect {
                        x_px: x,
                        y_px: y,
                        width_px: w,
                        height_px: h,
                        dpr,
                    }));
                    handle.send_command(EngineCommand::SetVisible(vis));
                    std::thread::sleep(Duration::from_millis(25));
                }
                let settle_deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < settle_deadline {
                    let d = handle.diagnostics();
                    if d.total_frames_rendered > frames_before
                        && d.swapchain_width == 296
                        && d.swapchain_height == 216
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let after = handle.diagnostics();
                assert_eq!(after.device_lost_recoveries, 0);
                assert_eq!(after.swapchain_width, 296);
                assert_eq!(after.swapchain_height, 216);

                // Verify strict ordered shutdown: engine stops & drops Surface BEFORE DCompHost drops.
                handle.shutdown();
                assert!(!handle.is_running());
                dcomp.clear_content();
                drop(dcomp);
                DestroyWindow(hwnd);
            }
        }

        #[test]
        fn test_dcomp_stage_viewport_dedup_and_reassert_viewport() {
            unsafe {
                let class_name: Vec<u16> =
                    "InkStudioDCompDedupTestWindow\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(DefWindowProcW),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: std::ptr::null_mut(),
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    320,
                    240,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                assert!(!hwnd.is_null(), "CreateWindowExW for dedup test window failed");

                let dcomp =
                    DCompHost::new(hwnd as isize).expect("DCompHost::new failed on test HWND");

                // Initial stage returns changed=true; once committed, identical rect is a no-op.
                assert!(
                    dcomp
                        .stage_canvas_viewport(16, 16, 288, 208, true)
                        .expect("initial stage"),
                    "Initial viewport stage should report changed=true"
                );
                dcomp.commit();
                assert!(
                    !dcomp
                        .stage_canvas_viewport(16, 16, 288, 208, true)
                        .expect("unchanged stage"),
                    "Unchanged viewport rect should report changed=false"
                );

                // Moving offset reports changed=true until committed.
                assert!(
                    dcomp
                        .stage_canvas_viewport(24, 16, 288, 208, true)
                        .expect("moved stage"),
                    "Moved viewport rect should report changed=true"
                );
                dcomp.commit();
                assert!(
                    !dcomp
                        .stage_canvas_viewport(24, 16, 288, 208, true)
                        .expect("unchanged after move"),
                    "Identical moved viewport rect should report changed=false"
                );

                // reassert_viewport() forces the next stage/commit to reapply offset+clip even if
                // coordinates did not change (used on WM_DWMCOMPOSITIONCHANGED / resume / restore).
                dcomp.reassert_viewport();
                assert!(
                    dcomp
                        .stage_canvas_viewport(24, 16, 288, 208, true)
                        .expect("reasserted stage"),
                    "reassert_viewport() must mark the next viewport stage as changed=true"
                );
                dcomp.commit();
                assert!(
                    !dcomp
                        .stage_canvas_viewport(24, 16, 288, 208, true)
                        .expect("settled after reassert"),
                    "After commit(), force_reapply must clear so unchanged rects become no-ops again"
                );

                dcomp.clear_content();
                drop(dcomp);
                DestroyWindow(hwnd);
            }
        }

        #[test]
        fn test_dcomp_commit_atomic_after_present_and_request_repaint() {
            use std::sync::atomic::{AtomicUsize, Ordering};

            unsafe {
                let class_name: Vec<u16> =
                    "InkStudioDCompAtomicCommitTestWindow\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(DefWindowProcW),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: std::ptr::null_mut(),
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    320,
                    240,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                assert!(!hwnd.is_null(), "CreateWindowExW failed");

                let dcomp = Arc::new(
                    DCompHost::new(hwnd as isize).expect("DCompHost::new failed on test HWND"),
                );
                let visual_raw = dcomp.canvas_visual_raw().expect("canvas_visual_raw");
                let commit_count = Arc::new(AtomicUsize::new(0));
                let commit_count_cb = Arc::clone(&commit_count);
                let dcomp_commit = Arc::clone(&dcomp);
                let target = SurfaceTarget::from_composition_visual(
                    visual_raw,
                    Arc::new(move || {
                        commit_count_cb.fetch_add(1, Ordering::SeqCst);
                        dcomp_commit.commit();
                    }),
                );

                let (handle, _producers) = match EngineHandle::spawn(
                    target,
                    EngineConfig {
                        doc_width: 256,
                        doc_height: 256,
                        show_checkerboard: true,
                        matte_color: [0.086, 0.086, 0.086, 1.0],
                        ..Default::default()
                    },
                ) {
                    Ok(pair) => pair,
                    Err(err) => {
                        eprintln!("Skipping atomic commit DX12 test (no DX12 adapter): {err}");
                        dcomp.clear_content();
                        drop(dcomp);
                        DestroyWindow(hwnd);
                        return;
                    }
                };

                dcomp
                    .stage_canvas_viewport(12, 12, 280, 200, true)
                    .expect("stage initial viewport");
                handle.send_command(EngineCommand::SetVisible(true));
                handle.send_command(EngineCommand::SetViewport(ViewportRect {
                    x_px: 12,
                    y_px: 12,
                    width_px: 280,
                    height_px: 200,
                    dpr: 1.0,
                }));

                let deadline = Instant::now() + Duration::from_secs(4);
                while Instant::now() < deadline {
                    if handle.diagnostics().total_frames_rendered >= 1 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }

                let diag1 = handle.diagnostics();
                let commits1 = commit_count.load(Ordering::SeqCst);
                assert!(diag1.total_frames_rendered >= 1, "Initial frame must present");
                assert!(
                    commits1 >= 1 && commits1 <= diag1.total_frames_rendered as usize,
                    "DComp commit ({commits1}) must happen strictly once after present(), never prematurely before present (frames={})",
                    diag1.total_frames_rendered
                );

                // RequestRepaint presents a fresh frame without swapchain reconfiguration or extra DComp commits.
                let frames_before_repaint = diag1.total_frames_rendered;
                let commits_before_repaint = commit_count.load(Ordering::SeqCst);
                handle.send_command(EngineCommand::RequestRepaint);
                let repaint_deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < repaint_deadline {
                    if handle.diagnostics().total_frames_rendered > frames_before_repaint {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let diag2 = handle.diagnostics();
                assert!(
                    diag2.total_frames_rendered > frames_before_repaint,
                    "EngineCommand::RequestRepaint must present a fresh frame"
                );
                assert_eq!(
                    commit_count.load(Ordering::SeqCst),
                    commits_before_repaint,
                    "RequestRepaint should not trigger redundant DComp commits when viewport did not change"
                );
                assert_eq!(diag2.device_lost_recoveries, 0);

                // NotifySurfaceInvalidated reconfigures + commits strictly once after present().
                let frames_before_inv = diag2.total_frames_rendered;
                let commits_before_inv = commit_count.load(Ordering::SeqCst);
                dcomp.reassert_viewport();
                handle.send_command(EngineCommand::NotifySurfaceInvalidated);
                let inv_deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < inv_deadline {
                    if handle.diagnostics().total_frames_rendered > frames_before_inv {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let commits_after_inv = commit_count.load(Ordering::SeqCst);
                assert_eq!(
                    commits_after_inv,
                    commits_before_inv + 1,
                    "NotifySurfaceInvalidated must perform exactly one post-present DComp commit"
                );

                handle.shutdown();
                dcomp.clear_content();
                drop(dcomp);
                DestroyWindow(hwnd);
            }
        }

        #[test]
        fn test_tauri_conf_opaque_hwnd_with_transparent_webview2_background() {
            let raw = include_str!("../tauri.conf.json");
            let conf: serde_json::Value =
                serde_json::from_str(raw).expect("tauri.conf.json must be valid JSON");
            let windows = conf["app"]["windows"]
                .as_array()
                .expect("app.windows must be an array");
            let main = windows
                .iter()
                .find(|w| w["label"].as_str() == Some("main"))
                .expect("main window must exist in tauri.conf.json");

            assert_eq!(
                main["transparent"].as_bool(),
                Some(false),
                "main window must keep transparent=false so tao does not call DwmEnableBlurBehindWindow \
                 and tauri-runtime-wry does not run GDI softbuffer BitBlt(0x00000000) on main_hwnd"
            );

            let bg = main["backgroundColor"]
                .as_str()
                .expect("main window must declare an explicit 8-digit RGBA backgroundColor");
            assert!(
                bg.starts_with('#') && bg.len() == 9 && bg.ends_with("00"),
                "main backgroundColor ({bg}) must have A=00 so WebView2 SetDefaultBackgroundColor stays \
                 transparent over Layer 2 DirectComposition while Win32 main_hwnd paints opaque RGB"
            );
        }

        #[test]
        fn test_direct_composition_child_hwnd_fallback_when_hwnd_already_composed() {
            unsafe {
                let class_name: Vec<u16> =
                    "InkStudioDCompFallbackTestWindow\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(DefWindowProcW),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: std::ptr::null_mut(),
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    320,
                    240,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                assert!(!hwnd.is_null(), "CreateWindowExW for test window failed");

                // Bind a first DComp target directly to `hwnd` (simulating a third-party overlay
                // such as Discord Overlay / RTSS / MicaForEveryone holding the non-topmost target).
                let primary = DCompHost::new(hwnd as isize)
                    .expect("Primary DCompHost::new failed on clean test HWND");
                assert!(!primary.using_child_hwnd_fallback());

                // Second DCompHost on the SAME HWND must automatically recover via the click-through
                // child-HWND underlay instead of returning DCOMPOSITION_ERROR_WINDOW_ALREADY_COMPOSED!
                let fallback = DCompHost::new(hwnd as isize)
                    .expect("Fallback DCompHost::new should succeed via child HWND when already composed");
                assert!(
                    fallback.using_child_hwnd_fallback(),
                    "Expected child-HWND fallback mode when main HWND already has a DComp target"
                );
                fallback
                    .set_canvas_viewport(12, 16, 200, 150, true)
                    .expect("set_canvas_viewport on fallback child HWND should succeed");
                fallback.clear_content();

                drop(fallback);
                primary.clear_content();
                drop(primary);
                DestroyWindow(hwnd);
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::DCompHost;
