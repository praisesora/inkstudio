//! System memory probes used to keep optional allocations from pushing small machines into
//! paging or out-of-memory device loss.

/// Returns `true` when at least `bytes` of physical RAM are currently available.
///
/// Fails open: if the OS query fails, callers proceed as before.
#[cfg(target_os = "windows")]
pub fn has_available_physical_memory(bytes: u64) -> bool {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return true;
    }
    status.ullAvailPhys >= bytes
}

#[cfg(not(target_os = "windows"))]
pub fn has_available_physical_memory(_bytes: u64) -> bool {
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn tiny_request_is_always_available() {
        assert!(super::has_available_physical_memory(1));
    }

    #[test]
    fn absurd_request_is_never_available() {
        assert!(!super::has_available_physical_memory(u64::MAX) || !cfg!(target_os = "windows"));
    }
}
