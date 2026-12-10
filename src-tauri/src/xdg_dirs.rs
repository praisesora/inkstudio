//! XDG base directories on Linux, so per-user state never lands in the shared `/tmp`.
//!
//! On many distributions `/tmp` is a RAM-backed `tmpfs` that is wiped at reboot and shared by
//! every user. Long-lived files (logs, the GPU crash guard, downloaded tools) go to
//! `$XDG_DATA_HOME`; large disposable files (scratch tiles, undo cache) go to `$XDG_CACHE_HOME`.
//!
//! The `resolve_*` functions are pure (environment passed in) so they are tested on every OS.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::path::{Path, PathBuf};

/// Folder name under the XDG base directories; equals the Tauri bundle identifier.
pub const APP_DIR_NAME: &str = "com.inkstudio.app";

/// An XDG base variable counts only when it is set to an absolute path (XDG spec: relative
/// values are invalid and must be ignored).
fn absolute_env_path(raw: Option<&str>) -> Option<PathBuf> {
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

fn resolve_base(xdg_value: Option<&str>, home: Option<&str>, home_suffix: &[&str]) -> Option<PathBuf> {
    if let Some(base) = absolute_env_path(xdg_value) {
        return Some(base.join(APP_DIR_NAME));
    }
    let mut base = absolute_env_path(home)?;
    for part in home_suffix {
        base.push(part);
    }
    Some(base.join(APP_DIR_NAME))
}

/// `$XDG_DATA_HOME/com.inkstudio.app`, else `$HOME/.local/share/com.inkstudio.app`.
pub fn resolve_data_dir(xdg_data_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    resolve_base(xdg_data_home, home, &[".local", "share"])
}

/// `$XDG_CACHE_HOME/com.inkstudio.app`, else `$HOME/.cache/com.inkstudio.app`.
pub fn resolve_cache_dir(xdg_cache_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    resolve_base(xdg_cache_home, home, &[".cache"])
}

/// Per-user folder on the disk-backed `/var/tmp`, for a session without `$HOME`.
pub fn var_tmp_user_dir(uid: u32) -> PathBuf {
    Path::new("/var/tmp").join(format!("inkstudio_{uid}"))
}

fn env_string(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// The app's XDG data folder for the current user.
pub fn app_data_dir() -> Option<PathBuf> {
    resolve_data_dir(env_string("XDG_DATA_HOME").as_deref(), env_string("HOME").as_deref())
}

/// The app's XDG cache folder for the current user.
pub fn app_cache_dir() -> Option<PathBuf> {
    resolve_cache_dir(env_string("XDG_CACHE_HOME").as_deref(), env_string("HOME").as_deref())
}

/// True when `dir` can serve as a private per-user folder in a world-writable parent: it does
/// not exist yet (and is then created with mode 0700), or it is a real directory (not a symlink)
/// owned by `uid`.
#[cfg(unix)]
pub fn ensure_private_dir(dir: &Path, uid: u32) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => meta.file_type().is_dir() && meta.uid() == uid,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let created = std::fs::DirBuilder::new().mode(0o700).create(dir).is_ok();
            // Re-check: another process may have raced us to the name.
            created
                && std::fs::symlink_metadata(dir)
                    .map(|m| m.file_type().is_dir() && m.uid() == uid)
                    .unwrap_or(false)
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute path on the host OS (Windows needs a drive letter).
    fn abs(p: &str) -> String {
        if cfg!(windows) {
            format!("C:{p}")
        } else {
            p.to_string()
        }
    }

    #[test]
    fn data_dir_prefers_absolute_xdg_data_home() {
        assert_eq!(
            resolve_data_dir(Some(abs("/data/xdg").as_str()), Some(abs("/home/u").as_str())),
            Some(PathBuf::from(abs("/data/xdg")).join(APP_DIR_NAME))
        );
    }

    #[test]
    fn data_dir_falls_back_to_home_local_share() {
        let expected = PathBuf::from(abs("/home/u")).join(".local").join("share").join(APP_DIR_NAME);
        assert_eq!(resolve_data_dir(None, Some(abs("/home/u").as_str())), Some(expected.clone()));
        assert_eq!(resolve_data_dir(Some(""), Some(abs("/home/u").as_str())), Some(expected.clone()));
        assert_eq!(resolve_data_dir(Some("   "), Some(abs("/home/u").as_str())), Some(expected.clone()));
        // Relative XDG values are invalid per the spec and ignored.
        assert_eq!(resolve_data_dir(Some("relative/dir"), Some(abs("/home/u").as_str())), Some(expected));
    }

    #[test]
    fn cache_dir_prefers_xdg_cache_home_then_home_cache() {
        assert_eq!(
            resolve_cache_dir(Some(abs("/fast/cache").as_str()), Some(abs("/home/u").as_str())),
            Some(PathBuf::from(abs("/fast/cache")).join(APP_DIR_NAME))
        );
        assert_eq!(
            resolve_cache_dir(None, Some(abs("/home/u").as_str())),
            Some(PathBuf::from(abs("/home/u")).join(".cache").join(APP_DIR_NAME))
        );
    }

    #[test]
    fn no_home_and_no_xdg_yields_none() {
        assert_eq!(resolve_data_dir(None, None), None);
        assert_eq!(resolve_cache_dir(Some("rel"), Some("also-rel")), None);
    }

    #[test]
    fn var_tmp_user_dir_is_per_uid_and_not_in_tmp() {
        let dir = var_tmp_user_dir(1000);
        assert_eq!(dir, Path::new("/var/tmp").join("inkstudio_1000"));
        assert_ne!(dir, var_tmp_user_dir(1001));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn app_dirs_resolve_outside_tmp_when_home_is_set() {
        if std::env::var_os("HOME").is_none() {
            return;
        }
        let tmp = std::env::temp_dir();
        let data = app_data_dir().expect("data dir with HOME set");
        let cache = app_cache_dir().expect("cache dir with HOME set");
        assert!(!data.starts_with(&tmp), "data dir {data:?} is under {tmp:?}");
        assert!(!cache.starts_with(&tmp), "cache dir {cache:?} is under {tmp:?}");
        assert!(data.ends_with(APP_DIR_NAME) && cache.ends_with(APP_DIR_NAME));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ensure_private_dir_creates_0700_and_rejects_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let uid = unsafe { libc::getuid() };
        let root = std::env::temp_dir().join(format!("ink_xdg_private_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let fresh = root.join("fresh");
        assert!(ensure_private_dir(&fresh, uid));
        let mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        // An existing dir owned by us is accepted again.
        assert!(ensure_private_dir(&fresh, uid));
        // Owned by someone else → rejected.
        assert!(!ensure_private_dir(&fresh, uid.wrapping_add(1)));

        let link = root.join("link");
        std::os::unix::fs::symlink(&fresh, &link).unwrap();
        assert!(!ensure_private_dir(&link, uid), "a symlink must never be trusted");

        let _ = std::fs::remove_dir_all(&root);
    }
}
