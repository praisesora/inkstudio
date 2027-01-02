//! The Navigator in a window of its own, for a second monitor. The page (`navigator.html`) gets
//! everything it shows from the main window, which stays in charge of the canvas.

use tauri::{Emitter, Manager};

pub const NAVIGATOR_WINDOW_LABEL: &str = "navigator";
const EVENT_CLOSED: &str = "navigator-window://closed";
const DEFAULT_SIZE: (f64, f64) = (520.0, 640.0);
/// How much of the window must be on a monitor for its old place to be used again.
const MIN_VISIBLE_PX: i32 = 80;

/// Where the window was, in physical pixels.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigatorWindowBounds {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    #[serde(default)]
    maximized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl From<&tauri::Monitor> for Area {
    fn from(monitor: &tauri::Monitor) -> Self {
        let (at, size) = (monitor.position(), monitor.size());
        Area { x: at.x, y: at.y, width: size.width, height: size.height }
    }
}

/// True when the title bar can still be reached on one of the monitors.
fn is_reachable(bounds: &NavigatorWindowBounds, monitors: &[Area]) -> bool {
    monitors.iter().any(|m| {
        let left = bounds.x.max(m.x);
        let right = (bounds.x + bounds.width as i32).min(m.x + m.width as i32);
        let is_top_inside = bounds.y >= m.y - 16 && bounds.y + 32 <= m.y + m.height as i32;
        right - left >= MIN_VISIBLE_PX && is_top_inside
    })
}

fn centered(area: Area, width: u32, height: u32) -> (i32, i32) {
    (
        area.x + (area.width as i32 - width as i32) / 2,
        area.y + (area.height as i32 - height as i32) / 2,
    )
}

/// Opens the window, or brings it to the front. Without `bounds` that are still on a monitor it goes
/// to a monitor the main window is not on, if there is one. Async: creating a web view in a
/// synchronous command deadlocks on Windows.
#[tauri::command]
pub async fn open_navigator_window(
    app: tauri::AppHandle,
    title: String,
    dark: bool,
    bounds: Option<NavigatorWindowBounds>,
) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(NAVIGATOR_WINDOW_LABEL) {
        let _ = window.unminimize();
        return window.set_focus().map_err(|e| e.to_string());
    }
    let main = app.get_webview_window(crate::MAIN_WINDOW_LABEL).ok_or("No main window")?;

    // Web views that share a profile must be started with the same browser arguments
    let mut config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == crate::MAIN_WINDOW_LABEL)
        .cloned()
        .ok_or("No main window in the config")?;
    config.label = NAVIGATOR_WINDOW_LABEL.into();
    config.title = title;
    config.url = tauri::WebviewUrl::App("navigator.html".into());
    config.width = DEFAULT_SIZE.0;
    config.height = DEFAULT_SIZE.1;
    config.min_width = Some(220.0);
    config.min_height = Some(220.0);
    config.maximized = false;
    config.decorations = true;
    config.transparent = false;
    config.background_color = Some(if dark {
        tauri::window::Color(22, 22, 22, 255)
    } else {
        tauri::window::Color(240, 240, 240, 255)
    });
    config.theme = Some(if dark { tauri::Theme::Dark } else { tauri::Theme::Light });
    config.visible = false;

    let builder = tauri::WebviewWindowBuilder::from_config(&app, &config).map_err(|e| e.to_string())?;
    // Stays over the main window and is minimized with it, as the other palettes are. A child window
    // on macOS would also move with it, so there it is on its own.
    #[cfg(target_os = "windows")]
    let builder = builder.owner(&main).map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    let builder = builder.transient_for(&main).map_err(|e| e.to_string())?;
    let window = builder.build().map_err(|e| e.to_string())?;

    let monitors: Vec<Area> =
        main.available_monitors().unwrap_or_default().iter().map(Area::from).collect();
    match bounds.filter(|b| is_reachable(b, &monitors)) {
        Some(b) => {
            // The size again after the move: another monitor may have another scale
            let _ = window.set_position(tauri::PhysicalPosition::new(b.x, b.y));
            let _ = window.set_size(tauri::PhysicalSize::new(b.width, b.height));
            if b.maximized {
                let _ = window.maximize();
            }
        }
        None => {
            let current = main.current_monitor().ok().flatten().map(|m| Area::from(&m));
            let other = monitors.iter().copied().find(|m| Some(*m) != current);
            if let Some(area) = other.or(current) {
                let size = window.outer_size().unwrap_or_default();
                let (x, y) = centered(area, size.width, size.height);
                let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
            }
        }
    }
    window.show().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn close_navigator_window(app: tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(NAVIGATOR_WINDOW_LABEL) {
        let _ = window.destroy();
    }
}

/// Gives the keyboard back to the main window after a click in the Navigator, so that shortcuts
/// keep working.
#[tauri::command]
pub async fn focus_main_from_navigator(app: tauri::AppHandle) {
    if let Some(main) = app.get_webview_window(crate::MAIN_WINDOW_LABEL) {
        let _ = main.set_focus();
    }
}

pub fn on_destroyed(app: &tauri::AppHandle) {
    let _ = app.emit_to(crate::MAIN_WINDOW_LABEL, EVENT_CLOSED, ());
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Area = Area { x: -1920, y: 0, width: 1920, height: 1080 };
    const MAIN: Area = Area { x: 0, y: 0, width: 2560, height: 1440 };

    fn at(x: i32, y: i32) -> NavigatorWindowBounds {
        NavigatorWindowBounds { x, y, width: 500, height: 600, maximized: false }
    }

    #[test]
    fn a_window_left_on_an_unplugged_monitor_is_not_reachable() {
        assert!(is_reachable(&at(-1500, 100), &[MAIN, LEFT]));
        assert!(!is_reachable(&at(-1500, 100), &[MAIN]));
        assert!(!is_reachable(&at(100, 1430), &[MAIN]));
        // Maximized windows hang over the edges a little
        assert!(is_reachable(&at(-8, -8), &[MAIN]));
    }

    #[test]
    fn a_new_window_is_centered_on_its_monitor() {
        assert_eq!(centered(LEFT, 520, 680), (-1220, 200));
    }
}
