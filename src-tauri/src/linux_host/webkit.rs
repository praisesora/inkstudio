//! WebKitGTK environment and settings for the main window.

/// Decides whether to set `WEBKIT_DISABLE_DMABUF_RENDERER=1` before any web view exists.
/// The DMA-BUF renderer shows blank or flickering windows on NVIDIA's proprietary driver
/// under Wayland, and after a crash at GPU start-up (the CPU fallback launch) it is not
/// worth the risk either. `setting_disables` is the Performance setting
/// (`webkitDmabuf: "disable"`). A value the user set in the environment is always kept.
pub fn should_disable_dmabuf(
    user_value: Option<&str>,
    setting_disables: bool,
    nvidia_driver: bool,
    wayland_session: bool,
    gpu_crash_fallback: bool,
) -> bool {
    if user_value.is_some() {
        return false;
    }
    setting_disables || (nvidia_driver && wayland_session) || gpu_crash_fallback
}

/// `WAYLAND_DISPLAY` set (or `XDG_SESSION_TYPE=wayland`) and not forced to X11 via
/// `GDK_BACKEND=x11`.
pub fn is_wayland_session(wayland_display: Option<&str>, session_type: Option<&str>, gdk_backend: Option<&str>) -> bool {
    if gdk_backend.is_some_and(|b| {
        let b = b.trim().to_ascii_lowercase();
        b.starts_with("x11") && !b.contains("wayland")
    }) {
        return false;
    }
    wayland_display.is_some_and(|d| !d.trim().is_empty())
        || session_type.is_some_and(|t| t.trim().eq_ignore_ascii_case("wayland"))
}

/// Returns `true` when an environment value disables the DMA-BUF renderer (`"1"`, `"true"`,
/// etc. — any non-empty value other than `"0"` / `"false"`).
pub fn is_dmabuf_disabled_env(val: Option<&str>) -> bool {
    let Some(v) = val.map(str::trim).filter(|v| !v.is_empty()) else {
        return false;
    };
    v != "0" && !v.eq_ignore_ascii_case("false")
}

/// Applies the DMA-BUF decision to the process environment. Call before `tauri::Builder`
/// (no threads, no web views yet). `webkit_dmabuf` is the persisted Performance setting.
pub fn prepare_environment(gpu_crash_fallback: bool, webkit_dmabuf: &str) {
    let var = |k: &str| std::env::var(k).ok();
    let nvidia = std::path::Path::new("/proc/driver/nvidia/version").exists();
    let wayland = is_wayland_session(
        var("WAYLAND_DISPLAY").as_deref(),
        var("XDG_SESSION_TYPE").as_deref(),
        var("GDK_BACKEND").as_deref(),
    );
    if should_disable_dmabuf(
        var("WEBKIT_DISABLE_DMABUF_RENDERER").as_deref(),
        webkit_dmabuf == "disable",
        nvidia,
        wayland,
        gpu_crash_fallback,
    ) {
        // Main thread, before any other thread or web view exists.
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
}

/// Disables WebKitGTK 2.42+'s `UseDamagingInformationForCompositing` feature on `settings`.
///
/// Modern WebKitGTK (2.46+, Skia compositor) tracks per-buffer partial damage rectangles to
/// skip repainting unchanged areas. On a transparent `WebKitWebView` (like Ink Studio's canvas
/// cutout, especially with `WEBKIT_DISABLE_DMABUF_RENDERER=1` on NVIDIA Wayland), partial
/// damage leaves previously painted transparent pixels uncleared — producing drag trails,
/// concentric brush-size preview rings, accumulated black box-shadows, ghosted menus, and
/// stale Home screen frames over the canvas. Turning damage-driven compositing off forces a
/// clean full-frame clear and composite.
///
/// Resolved dynamically via `dlsym` so builds linked against WebKitGTK 2.40 (Ubuntu 22.04)
/// still compile and run cleanly without requiring 2.42 link-time symbols.
fn disable_damage_compositing(settings: &webkit2gtk::Settings) -> bool {
    use gtk::glib::translate::ToGlibPtr;
    use std::ffi::{c_char, c_int, c_void, CStr};

    type GetAllFeaturesFn = unsafe extern "C" fn() -> *mut c_void;
    type ListLenFn = unsafe extern "C" fn(*mut c_void) -> usize;
    type ListGetFn = unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void;
    type FeatureIdFn = unsafe extern "C" fn(*mut c_void) -> *const c_char;
    type SetFeatureFn = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int);
    type ListUnrefFn = unsafe extern "C" fn(*mut c_void);

    unsafe fn sym(name: &[u8]) -> Option<*mut c_void> {
        let p = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr() as *const c_char);
        if p.is_null() { None } else { Some(p) }
    }

    // SAFETY: Each symbol belongs to the already-loaded `libwebkit2gtk-4.1` matching the
    // WebKitGTK 2.42+ C ABI; null checks guard older versions and missing features.
    unsafe {
        let (Some(p_all), Some(p_len), Some(p_get), Some(p_id), Some(p_set), Some(p_unref)) = (
            sym(b"webkit_settings_get_all_features\0"),
            sym(b"webkit_feature_list_get_length\0"),
            sym(b"webkit_feature_list_get\0"),
            sym(b"webkit_feature_get_identifier\0"),
            sym(b"webkit_settings_set_feature_enabled\0"),
            sym(b"webkit_feature_list_unref\0"),
        ) else {
            return false;
        };

        let get_all: GetAllFeaturesFn = std::mem::transmute(p_all);
        let list_len: ListLenFn = std::mem::transmute(p_len);
        let list_get: ListGetFn = std::mem::transmute(p_get);
        let feature_id: FeatureIdFn = std::mem::transmute(p_id);
        let set_enabled: SetFeatureFn = std::mem::transmute(p_set);
        let list_unref: ListUnrefFn = std::mem::transmute(p_unref);

        let list = get_all();
        if list.is_null() {
            return false;
        }
        let mut disabled = false;
        let len = list_len(list);
        let settings_ptr: *mut webkit2gtk::ffi::WebKitSettings = settings.to_glib_none().0;
        let settings_ptr = settings_ptr as *mut c_void;
        for i in 0..len {
            let feature = list_get(list, i);
            if feature.is_null() {
                continue;
            }
            let ident = feature_id(feature);
            if ident.is_null() {
                continue;
            }
            if CStr::from_ptr(ident).to_bytes() == b"UseDamagingInformationForCompositing" {
                set_enabled(settings_ptr, feature, 0);
                disabled = true;
                break;
            }
        }
        list_unref(list);
        disabled
    }
}

/// Main-window web view settings: WebGL on, swipe navigation off, partial-damage compositing
/// off (prevents transparent-cutout ghosting), and `OnDemand` hardware acceleration when the
/// DMA-BUF renderer is disabled so 2D UI painting avoids the non-DMABUF transparent AC path
/// while still allowing WebGL (3D reference studio). Main thread only.
pub fn configure_webview(webview: &webkit2gtk::WebView) {
    use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};
    let dmabuf_disabled =
        is_dmabuf_disabled_env(std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").ok().as_deref());
    let policy = if dmabuf_disabled {
        HardwareAccelerationPolicy::OnDemand
    } else {
        HardwareAccelerationPolicy::Always
    };
    let mut damage_disabled = false;
    if let Some(settings) = WebViewExt::settings(webview) {
        settings.set_hardware_acceleration_policy(policy);
        settings.set_enable_webgl(true);
        settings.set_enable_back_forward_navigation_gestures(false);
        settings.set_enable_developer_extras(cfg!(debug_assertions));
        damage_disabled = disable_damage_compositing(&settings);
    }
    super::log_engine_line(&format!(
        "WebKitGTK configured (dmabuf_disabled={}, hw_accel={:?}, damage_compositing_disabled={})",
        dmabuf_disabled, policy, damage_disabled
    ));
    if !cfg!(debug_assertions) {
        // `true` = handled: no native menu (the app draws its own).
        webview.connect_context_menu(|_, _, _, _| true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dmabuf_renderer_is_disabled_only_for_nvidia_wayland_or_the_crash_fallback() {
        assert!(should_disable_dmabuf(None, false, true, true, false));
        assert!(!should_disable_dmabuf(None, false, true, false, false), "NVIDIA on X11 is fine");
        assert!(!should_disable_dmabuf(None, false, false, true, false), "Mesa on Wayland is fine");
        assert!(should_disable_dmabuf(None, false, false, false, true), "crash fallback launch");
        assert!(!should_disable_dmabuf(Some("0"), false, true, true, true), "the user's value wins");
        assert!(!should_disable_dmabuf(Some(""), false, true, true, true));
    }

    #[test]
    fn dmabuf_setting_disables_the_renderer_unless_the_environment_says_otherwise() {
        assert!(should_disable_dmabuf(None, true, false, false, false), "setting alone");
        assert!(!should_disable_dmabuf(Some("0"), true, false, false, false), "env var wins over the setting");
    }

    #[test]
    fn dmabuf_disabled_env_parses_truthy_and_falsy_values() {
        assert!(!is_dmabuf_disabled_env(None));
        assert!(!is_dmabuf_disabled_env(Some("")));
        assert!(!is_dmabuf_disabled_env(Some("  ")));
        assert!(!is_dmabuf_disabled_env(Some("0")));
        assert!(!is_dmabuf_disabled_env(Some("false")));
        assert!(!is_dmabuf_disabled_env(Some("FALSE")));
        assert!(is_dmabuf_disabled_env(Some("1")));
        assert!(is_dmabuf_disabled_env(Some("true")));
    }

    #[test]
    fn wayland_session_detection_honours_gdk_backend() {
        assert!(is_wayland_session(Some("wayland-0"), None, None));
        assert!(is_wayland_session(None, Some("Wayland"), None));
        assert!(!is_wayland_session(Some(" "), Some("x11"), None));
        assert!(!is_wayland_session(Some("wayland-0"), None, Some("x11")));
        assert!(is_wayland_session(Some("wayland-0"), None, Some("wayland,x11")));
        assert!(!is_wayland_session(None, None, None));
    }
}
