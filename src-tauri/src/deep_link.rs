use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

pub const DEEP_LINK_EVENT: &str = "inkstudio://deep-link";
pub const DEEP_LINK_SCHEME: &str = "inkstudio";
const DEEP_LINK_PREFIX: &str = "inkstudio://";
const MAX_DEEP_LINK_BYTES: usize = 4096;

#[derive(Default)]
struct DeepLinkQueueState {
    frontend_ready: bool,
    pending: Vec<String>,
}

static DEEP_LINK_QUEUE: LazyLock<Mutex<DeepLinkQueueState>> =
    LazyLock::new(|| Mutex::new(DeepLinkQueueState::default()));

/// Validates and normalizes a raw CLI argument or OS `RunEvent::Opened` URL as an
/// `inkstudio://` collaboration deep link (`inkstudio://join?...` or `inkstudio://p2p?...`).
pub fn parse_deep_link_arg(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DEEP_LINK_BYTES {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }

    let prefix = trimmed.get(..DEEP_LINK_PREFIX.len())?;
    if !prefix.eq_ignore_ascii_case(DEEP_LINK_PREFIX) {
        return None;
    }
    let rest = &trimmed[DEEP_LINK_PREFIX.len()..];
    if rest.is_empty() {
        return None;
    }

    // Extract authority/action segment before '/', '?', or '#'
    let action_end = rest
        .find(|c| matches!(c, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    let action = &rest[..action_end];
    if !action.eq_ignore_ascii_case("join") && !action.eq_ignore_ascii_case("p2p") {
        return None;
    }

    Some(format!(
        "{}{}{}",
        DEEP_LINK_PREFIX,
        action.to_ascii_lowercase(),
        &rest[action_end..]
    ))
}

/// Filters and deduplicates valid `inkstudio://` deep links from OS launch arguments or URLs.
pub fn extract_deep_links<I, S>(args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for raw in args {
        if let Some(normalized) = parse_deep_link_arg(raw.as_ref()) {
            if seen.insert(normalized.clone()) {
                out.push(normalized);
            }
        }
    }

    out
}

/// Queues deep links before the frontend mounts its listener, or returns them immediately
/// for event emission once the frontend has signaled readiness.
pub fn enqueue_or_take_for_emit(urls: Vec<String>) -> Option<Vec<String>> {
    if urls.is_empty() {
        return None;
    }
    let Ok(mut state) = DEEP_LINK_QUEUE.lock() else {
        return Some(urls);
    };
    if state.frontend_ready {
        return Some(urls);
    }

    let mut existing: HashSet<String> = state.pending.iter().cloned().collect();
    for url in urls {
        if existing.insert(url.clone()) {
            state.pending.push(url);
        }
    }
    None
}

/// Called once by the frontend after registering its `inkstudio://deep-link` event listener.
/// Marks the frontend ready and atomically drains any deep links queued during cold launch.
pub fn mark_frontend_ready_and_take_pending() -> Vec<String> {
    let Ok(mut state) = DEEP_LINK_QUEUE.lock() else {
        return Vec::new();
    };
    state.frontend_ready = true;
    std::mem::take(&mut state.pending)
}

#[cfg(target_os = "windows")]
fn encode_utf16_nul(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn write_hkcu_reg_sz(subkey: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
    };

    let subkey_w = encode_utf16_nul(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr(), &mut hkey) };
    if status != ERROR_SUCCESS {
        return Err(format!(
            "RegCreateKeyW failed for HKCU\\{} (code {})",
            subkey, status
        ));
    }

    let value_name_w = value_name.map(encode_utf16_nul);
    let value_ptr = value_name_w
        .as_ref()
        .map_or(std::ptr::null(), |v| v.as_ptr());
    let data_w = encode_utf16_nul(data);
    let data_bytes = (data_w.len() * std::mem::size_of::<u16>()) as u32;

    let set_status = unsafe {
        RegSetValueExW(
            hkey,
            value_ptr,
            0,
            REG_SZ,
            data_w.as_ptr() as *const u8,
            data_bytes,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }

    if set_status != ERROR_SUCCESS {
        return Err(format!(
            "RegSetValueExW failed for HKCU\\{} (code {})",
            subkey, set_status
        ));
    }
    Ok(())
}

/// Registers the `inkstudio://` custom URL protocol for the current Windows user under
/// `HKCU\Software\Classes\inkstudio` pointing to the currently running executable.
/// Works without administrator privileges for NSIS, MSI, Portable ZIP, and dev builds.
#[cfg(target_os = "windows")]
pub fn register_windows_url_protocol() -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let exe_path =
        std::env::current_exe().map_err(|e| format!("Failed to resolve current_exe: {}", e))?;
    let exe_display = crate::file_open::normalize_display_path(&exe_path);
    if exe_display.is_empty() || exe_display.contains('"') || exe_display.contains('\0') {
        return Err("Invalid executable path for protocol registration".to_string());
    }

    let root_key = format!("Software\\Classes\\{}", DEEP_LINK_SCHEME);
    let icon_key = format!("{}\\DefaultIcon", root_key);
    let cmd_key = format!("{}\\shell\\open\\command", root_key);

    write_hkcu_reg_sz(&root_key, None, "URL:Ink Studio Protocol")?;
    write_hkcu_reg_sz(&root_key, Some("URL Protocol"), "")?;
    write_hkcu_reg_sz(&icon_key, None, &format!("\"{}\",0", exe_display))?;
    write_hkcu_reg_sz(&cmd_key, None, &format!("\"{}\" \"%1\"", exe_display))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_join_and_p2p_deep_links_and_rejects_invalid_args() {
        assert_eq!(
            parse_deep_link_arg(
                "inkstudio://join?host=calm-brush.trycloudflare.com&port=443&room=Studio&token=abc&protocol=https"
            ),
            Some(
                "inkstudio://join?host=calm-brush.trycloudflare.com&port=443&room=Studio&token=abc&protocol=https"
                    .to_string()
            )
        );
        assert_eq!(
            parse_deep_link_arg("\"INKSTUDIO://JOIN?host=192.168.1.5&port=30303&room=Art\""),
            Some("inkstudio://join?host=192.168.1.5&port=30303&room=Art".to_string())
        );
        assert_eq!(
            parse_deep_link_arg("inkstudio://p2p?code=INK-7429&secret=K8P2M9"),
            Some("inkstudio://p2p?code=INK-7429&secret=K8P2M9".to_string())
        );

        // Reject unsupported actions, other schemes, files, whitespace, and control chars
        assert_eq!(parse_deep_link_arg("inkstudio://unknown?foo=bar"), None);
        assert_eq!(parse_deep_link_arg("inkstudio://"), None);
        assert_eq!(parse_deep_link_arg("https://example.com/?room=Studio"), None);
        assert_eq!(parse_deep_link_arg("C:\\art\\sketch.ink"), None);
        assert_eq!(parse_deep_link_arg("inkstudio://join?room=has space"), None);
        assert_eq!(parse_deep_link_arg("inkstudio://join?room=bad\nline"), None);
        assert_eq!(parse_deep_link_arg(""), None);
    }

    #[test]
    fn extracts_and_deduplicates_deep_links_from_cli_args() {
        let args = vec![
            "--flag".to_string(),
            "C:\\art\\file.ink".to_string(),
            "inkstudio://join?host=a.trycloudflare.com&port=443&room=One".to_string(),
            "INKSTUDIO://JOIN?host=a.trycloudflare.com&port=443&room=One".to_string(),
            "inkstudio://p2p?code=INK-7429".to_string(),
        ];
        let extracted = extract_deep_links(&args);
        assert_eq!(
            extracted,
            vec![
                "inkstudio://join?host=a.trycloudflare.com&port=443&room=One".to_string(),
                "inkstudio://p2p?code=INK-7429".to_string(),
            ]
        );
    }

    #[test]
    fn queue_buffers_before_ready_and_emits_after_ready() {
        {
            let mut state = DEEP_LINK_QUEUE.lock().unwrap();
            state.frontend_ready = false;
            state.pending.clear();
        }

        let u1 = "inkstudio://join?host=one.trycloudflare.com&port=443&room=One".to_string();
        let u2 = "inkstudio://join?host=two.trycloudflare.com&port=443&room=Two".to_string();
        let u3 = "inkstudio://p2p?code=INK-7429".to_string();

        assert_eq!(enqueue_or_take_for_emit(vec![u1.clone()]), None);
        assert_eq!(enqueue_or_take_for_emit(vec![u1.clone(), u2.clone()]), None);

        let drained = mark_frontend_ready_and_take_pending();
        assert_eq!(drained, vec![u1, u2]);
        assert!(mark_frontend_ready_and_take_pending().is_empty());

        assert_eq!(
            enqueue_or_take_for_emit(vec![u3.clone()]),
            Some(vec![u3])
        );
    }
}
