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

/// Main-window web view settings: GPU compositing and WebGL on, swipe navigation off,
/// inspector and the native context menu only in debug builds. Main thread only.
pub fn configure_webview(webview: &webkit2gtk::WebView) {
    use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};
    if let Some(settings) = WebViewExt::settings(webview) {
        settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Always);
        settings.set_enable_webgl(true);
        settings.set_enable_back_forward_navigation_gestures(false);
        settings.set_enable_developer_extras(cfg!(debug_assertions));
    }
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
    fn wayland_session_detection_honours_gdk_backend() {
        assert!(is_wayland_session(Some("wayland-0"), None, None));
        assert!(is_wayland_session(None, Some("Wayland"), None));
        assert!(!is_wayland_session(Some(" "), Some("x11"), None));
        assert!(!is_wayland_session(Some("wayland-0"), None, Some("x11")));
        assert!(is_wayland_session(Some("wayland-0"), None, Some("wayland,x11")));
        assert!(!is_wayland_session(None, None, None));
    }
}
