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

// ---------------------------------------------------------------------------------------
// Linux: `x-scheme-handler/inkstudio` for AppImage, unpacked and dev builds. `.deb` / `.rpm`
// packages register it with their own `.desktop` file in /usr/share/applications, which is
// never touched here.
// ---------------------------------------------------------------------------------------

/// File name of the per-user handler (the app identifier; the packaged one is `Ink Studio.desktop`).
#[cfg(any(target_os = "linux", test))]
const LINUX_DESKTOP_FILE_NAME: &str = "com.inkstudio.app.desktop";
#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_SCHEME_MIME: &str = "x-scheme-handler/inkstudio";
/// Marks a `.desktop` file this code wrote, so only those are ever rewritten.
#[cfg(any(target_os = "linux", test))]
const LINUX_GENERATED_MARKER: &str = "X-InkStudio-Generated=true";

/// `true` for an AppImage (`APPIMAGE` set) or a binary that is not the packaged `/usr/bin` one.
#[cfg(any(target_os = "linux", test))]
fn linux_needs_user_handler(appimage: Option<&str>, exe: &str) -> bool {
    if appimage.is_some_and(|p| !p.trim().is_empty()) {
        return true;
    }
    !exe.starts_with("/usr/bin/")
}

/// Quotes `path` as one `Exec=` argument (Desktop Entry spec): `"`, `` ` ``, `$` and `\` are
/// backslash-escaped inside the quotes, then the string-level escape doubles every `\`, and
/// `%` becomes `%%`. `None` for paths that cannot be written safely (control characters).
#[cfg(any(target_os = "linux", test))]
fn linux_exec_quote(path: &str) -> Option<String> {
    if path.is_empty() || path.chars().any(|c| c.is_control()) {
        return None;
    }
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => {
                out.push_str("\\\\");
                out.push(c);
            }
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    Some(out)
}

/// Inverse of [`linux_exec_quote`] for the first `Exec=` argument of a `.desktop` file.
#[cfg(any(target_os = "linux", test))]
fn linux_exec_target(desktop_entry: &str) -> Option<String> {
    let exec = desktop_entry
        .lines()
        .find_map(|l| l.trim_start().strip_prefix("Exec="))?
        .trim();
    // String-level unescape first (`\\` -> `\`), then the quoting rules.
    let mut unescaped = String::new();
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'\\') {
            chars.next();
        }
        unescaped.push(c);
    }
    let mut chars = unescaped.chars();
    let mut out = String::new();
    if unescaped.starts_with('"') {
        chars.next();
        loop {
            match chars.next()? {
                '"' => break,
                '\\' => out.push(chars.next()?),
                '%' => {
                    chars.next();
                    out.push('%');
                }
                c => out.push(c),
            }
        }
    } else {
        out = unescaped.split_whitespace().next()?.replace("%%", "%");
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(any(target_os = "linux", test))]
fn linux_desktop_entry(exec_quoted: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Ink Studio\n\
         Comment=Opens Ink Studio collaboration links\n\
         Exec={exec_quoted} %U\n\
         Terminal=false\n\
         NoDisplay=true\n\
         MimeType={LINUX_SCHEME_MIME};\n\
         Categories=Graphics;\n\
         {LINUX_GENERATED_MARKER}\n"
    )
}

/// What to do about the handler, given what is there now.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, PartialEq, Eq)]
enum LinuxHandlerAction {
    Nothing,
    /// Write (or replace our own) user `.desktop` file and make it the default handler.
    InstallAndSetDefault,
    /// Our file is the default but its `Exec=` target is gone (moved / updated AppImage).
    RewriteExec,
}

/// `current_default`: `xdg-mime query default` output. `user_file`: contents of our name in
/// the user's applications folder, if it exists. `target_exists`: whether a path exists.
#[cfg(any(target_os = "linux", test))]
fn linux_handler_action(
    current_default: Option<&str>,
    user_file: Option<&str>,
    target_exists: impl Fn(&str) -> bool,
) -> LinuxHandlerAction {
    let ours = user_file.map(|c| c.contains(LINUX_GENERATED_MARKER));
    match current_default.map(str::trim).filter(|d| !d.is_empty()) {
        // Never replace a file of the user's (or anyone's) own making.
        None => match ours {
            None | Some(true) => LinuxHandlerAction::InstallAndSetDefault,
            Some(false) => LinuxHandlerAction::Nothing,
        },
        // The default is our name: only our generated user file may be updated. Without one,
        // that name is a system (.deb / .rpm) file, which stays as it is.
        Some(d) if d == LINUX_DESKTOP_FILE_NAME && ours == Some(true) => {
            match user_file.and_then(linux_exec_target) {
                Some(target) if target_exists(&target) => LinuxHandlerAction::Nothing,
                _ => LinuxHandlerAction::RewriteExec,
            }
        }
        Some(_) => LinuxHandlerAction::Nothing,
    }
}

/// Registers `inkstudio://` for the current user when running as an AppImage or from outside
/// `/usr/bin`, and no handler is set (or ours points at a binary that is gone). Runs
/// `xdg-mime`, so call it on a background thread.
#[cfg(target_os = "linux")]
pub fn register_linux_url_protocol() -> Result<(), String> {
    use std::process::Command;
    let appimage = std::env::var("APPIMAGE").ok().filter(|p| !p.trim().is_empty());
    let exe = std::env::current_exe().map_err(|e| format!("Failed to resolve current_exe: {e}"))?;
    let exe = exe.to_string_lossy().into_owned();
    if !linux_needs_user_handler(appimage.as_deref(), &exe) {
        return Ok(());
    }
    let target = appimage.unwrap_or(exe);
    let exec = linux_exec_quote(&target).ok_or("Invalid executable path for protocol registration")?;

    let query = Command::new("xdg-mime")
        .args(["query", "default", LINUX_SCHEME_MIME])
        .output()
        .map_err(|e| format!("xdg-mime is not available: {e}"))?;
    let current_default = String::from_utf8_lossy(&query.stdout).into_owned();

    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share")))
        .ok_or("Neither XDG_DATA_HOME nor HOME is set")?;
    let apps_dir = data_home.join("applications");
    let file_path = apps_dir.join(LINUX_DESKTOP_FILE_NAME);
    let user_file = std::fs::read_to_string(&file_path).ok();

    let action = linux_handler_action(Some(&current_default), user_file.as_deref(), |p| {
        std::path::Path::new(p).exists()
    });
    if action == LinuxHandlerAction::Nothing {
        return Ok(());
    }
    std::fs::create_dir_all(&apps_dir).map_err(|e| format!("Failed to create {}: {e}", apps_dir.display()))?;
    let tmp = apps_dir.join(format!(".{LINUX_DESKTOP_FILE_NAME}.tmp"));
    std::fs::write(&tmp, linux_desktop_entry(&exec)).map_err(|e| format!("Failed to write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &file_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Failed to write {}: {e}", file_path.display())
    })?;
    if action == LinuxHandlerAction::InstallAndSetDefault {
        let status = Command::new("xdg-mime")
            .args(["default", LINUX_DESKTOP_FILE_NAME, LINUX_SCHEME_MIME])
            .status()
            .map_err(|e| format!("xdg-mime default failed: {e}"))?;
        if !status.success() {
            return Err(format!("xdg-mime default exited with {status}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_handler_is_needed_for_appimages_and_local_builds_only() {
        assert!(linux_needs_user_handler(Some("/home/u/Apps/Ink.AppImage"), "/tmp/.mount_ink/usr/bin/ink-studio"));
        assert!(linux_needs_user_handler(None, "/home/u/src/inkstudio/target/debug/ink-studio"));
        assert!(!linux_needs_user_handler(None, "/usr/bin/ink-studio"));
        assert!(!linux_needs_user_handler(Some("  "), "/usr/bin/ink-studio"));
    }

    #[test]
    fn linux_exec_quoting_round_trips_and_rejects_control_characters() {
        for path in [
            "/home/u/Apps/Ink Studio.AppImage",
            "/home/u/we$ird `dir`/\"q\"/back\\slash/100%/ink",
        ] {
            let quoted = linux_exec_quote(path).unwrap();
            let entry = linux_desktop_entry(&quoted);
            assert_eq!(linux_exec_target(&entry).as_deref(), Some(path), "{entry}");
        }
        assert_eq!(linux_exec_quote("/a b/c%d").unwrap(), "\"/a b/c%%d\"");
        assert_eq!(linux_exec_quote("/a$b").unwrap(), "\"/a\\\\$b\"");
        assert_eq!(linux_exec_quote("/bad\npath"), None);
        assert_eq!(linux_exec_quote(""), None);
        // Unquoted Exec lines (hand-written files) still parse.
        assert_eq!(linux_exec_target("Exec=/opt/ink/ink-studio %U").as_deref(), Some("/opt/ink/ink-studio"));
    }

    #[test]
    fn linux_desktop_entry_is_hidden_and_registers_the_scheme() {
        let entry = linux_desktop_entry("\"/x/ink\"");
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("\nExec=\"/x/ink\" %U\n"));
        assert!(entry.contains("\nNoDisplay=true\n"));
        assert!(entry.contains("\nMimeType=x-scheme-handler/inkstudio;\n"));
        assert!(entry.contains(LINUX_GENERATED_MARKER));
    }

    #[test]
    fn linux_handler_action_installs_once_repairs_ours_and_leaves_others_alone() {
        let ours = linux_desktop_entry("\"/home/u/Ink.AppImage\"");
        let exists = |p: &str| p == "/home/u/Ink.AppImage";
        let gone = |_: &str| false;
        // Nothing registered yet.
        assert_eq!(linux_handler_action(Some(""), None, exists), LinuxHandlerAction::InstallAndSetDefault);
        assert_eq!(linux_handler_action(Some("\n"), Some(&ours), exists), LinuxHandlerAction::InstallAndSetDefault);
        // A file of the same name the user wrote is never replaced.
        assert_eq!(
            linux_handler_action(None, Some("[Desktop Entry]\nExec=/x %U\n"), exists),
            LinuxHandlerAction::Nothing
        );
        // Ours is the default: kept while its target exists, rewritten once it is gone.
        assert_eq!(linux_handler_action(Some("com.inkstudio.app.desktop\n"), Some(&ours), exists), LinuxHandlerAction::Nothing);
        assert_eq!(linux_handler_action(Some("com.inkstudio.app.desktop\n"), Some(&ours), gone), LinuxHandlerAction::RewriteExec);
        // The default is the packaged (system) file of that name: no user file, untouched.
        assert_eq!(linux_handler_action(Some("com.inkstudio.app.desktop"), None, gone), LinuxHandlerAction::Nothing);
        // Another application handles the scheme.
        assert_eq!(linux_handler_action(Some("other.desktop"), Some(&ours), gone), LinuxHandlerAction::Nothing);
    }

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
