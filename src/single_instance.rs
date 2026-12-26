use crate::state::StateStore;
use std::path::{Path, PathBuf};

pub const DEFAULT_GUI_MUTEX: &str = "Local\\MegaPulse_SingleInstance";
pub const WINDOW_TITLE: &str = "MegaPulse";

fn normalize_path_key(path: &Path) -> String {
    let resolved: PathBuf = if let Ok(canon) = std::fs::canonicalize(path) {
        canon
    } else if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) {
        if let Ok(canon_parent) = std::fs::canonicalize(parent) {
            canon_parent.join(file_name)
        } else {
            path.to_path_buf()
        }
    } else {
        path.to_path_buf()
    };
    let raw = resolved.to_string_lossy().replace('/', "\\");
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.to_ascii_lowercase()
}

/// Computes the named mutex key for a GUI launch from the resolved `StateStore` path.
/// Launches targeting the default `%APPDATA%\mega-keepalive\state.json` (whether implicitly
/// or via `--state-path`) share `Local\MegaManager_SingleInstance`; isolated custom state
/// paths receive a deterministic normalized mutex name.
pub fn mutex_name_for_state_path(store_path: &Path) -> String {
    if let Ok(default_store) = StateStore::default_location() {
        if normalize_path_key(store_path) == normalize_path_key(default_store.path()) {
            return DEFAULT_GUI_MUTEX.to_string();
        }
    }
    let norm = normalize_path_key(store_path);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in norm.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{DEFAULT_GUI_MUTEX}_{hash:016x}")
}

/// RAII guard holding a Windows named mutex for the lifetime of the desktop GUI.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: *mut core::ffi::c_void,
}

#[cfg(windows)]
mod win32 {
    use core::ffi::c_void;

    pub const ERROR_ACCESS_DENIED: u32 = 5;
    pub const ERROR_ALREADY_EXISTS: u32 = 183;
    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    pub const SW_SHOW: i32 = 5;
    pub const SW_RESTORE: i32 = 9;

    pub type EnumWindowsProc = unsafe extern "system" fn(*mut c_void, isize) -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateMutexW(
            lp_mutex_attributes: *mut c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        pub fn GetLastError() -> u32;
        pub fn CloseHandle(h_object: *mut c_void) -> i32;
        pub fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut c_void;
        pub fn QueryFullProcessImageNameW(
            h_process: *mut c_void,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        pub fn EnumWindows(lp_enum_func: EnumWindowsProc, l_param: isize) -> i32;
        pub fn GetWindowTextW(h_wnd: *mut c_void, lp_string: *mut u16, n_max_count: i32) -> i32;
        pub fn GetWindowThreadProcessId(h_wnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        pub fn IsIconic(h_wnd: *mut c_void) -> i32;
        pub fn ShowWindow(h_wnd: *mut c_void, n_cmd_show: i32) -> i32;
        pub fn SetForegroundWindow(h_wnd: *mut c_void) -> i32;
    }
}

#[cfg(windows)]
impl SingleInstanceGuard {
    /// Attempts to claim the named single-instance mutex.
    /// Returns `Ok(Some(guard))` if this process is the primary GUI instance, or
    /// `Ok(None)` if another instance already holds it (including an elevated instance
    /// returning `ERROR_ACCESS_DENIED`), after restoring/focusing the verified window.
    pub fn try_acquire(mutex_name: &str, focus_existing: bool) -> std::io::Result<Option<Self>> {
        if mutex_name.is_empty() || mutex_name.contains('\0') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "mutex name must be non-empty and contain no interior NUL bytes",
            ));
        }

        let wide: Vec<u16> = mutex_name.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe { win32::CreateMutexW(core::ptr::null_mut(), 0, wide.as_ptr()) };
        if handle.is_null() {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(win32::ERROR_ACCESS_DENIED as i32) {
                if focus_existing {
                    focus_existing_verified_window(WINDOW_TITLE);
                }
                return Ok(None);
            }
            return Err(err);
        }

        let last_err = unsafe { win32::GetLastError() };
        if last_err == win32::ERROR_ALREADY_EXISTS {
            unsafe {
                win32::CloseHandle(handle);
            }
            if focus_existing {
                focus_existing_verified_window(WINDOW_TITLE);
            }
            return Ok(None);
        }

        Ok(Some(Self { handle }))
    }
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                win32::CloseHandle(self.handle);
            }
            self.handle = core::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
struct FocusSearchCtx {
    expected_title: String,
    expected_exe_key: String,
    current_pid: u32,
}

#[cfg(windows)]
unsafe extern "system" fn enum_windows_cb(hwnd: *mut core::ffi::c_void, lparam: isize) -> i32 {
    // Do NOT filter out hidden windows: when Close-to-Tray is enabled, MegaPulse hides its
    // main window via SW_HIDE. Exact title + owning exe verification below prevents matching
    // any helper window (tray host uses title "MegaPulse_TrayHost") or foreign process.
    let ctx = &*(lparam as *const FocusSearchCtx);

    let mut title_buf = [0u16; 256];
    let len = win32::GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
    if len <= 0 {
        return 1;
    }
    let title = String::from_utf16_lossy(&title_buf[..len as usize]);
    if title != ctx.expected_title {
        return 1;
    }

    let mut pid: u32 = 0;
    win32::GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 || pid == ctx.current_pid {
        return 1;
    }

    // Verify owning process executable matches our own executable image (prevents title spoofing).
    let proc_handle = win32::OpenProcess(win32::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if proc_handle.is_null() {
        return 1;
    }
    let mut exe_buf = [0u16; 1024];
    let mut exe_len = exe_buf.len() as u32;
    let ok = win32::QueryFullProcessImageNameW(proc_handle, 0, exe_buf.as_mut_ptr(), &mut exe_len);
    win32::CloseHandle(proc_handle);
    if ok == 0 || exe_len == 0 {
        return 1;
    }

    let proc_exe = String::from_utf16_lossy(&exe_buf[..exe_len as usize]);
    if normalize_path_key(Path::new(&proc_exe)) != ctx.expected_exe_key {
        return 1;
    }

    if win32::IsIconic(hwnd) != 0 {
        win32::ShowWindow(hwnd, win32::SW_RESTORE);
    } else {
        win32::ShowWindow(hwnd, win32::SW_SHOW);
    }
    win32::SetForegroundWindow(hwnd);
    0 // stop enumeration after focusing verified window
}

#[cfg(windows)]
fn focus_existing_verified_window(title: &str) {
    let Ok(cur_exe) = std::env::current_exe() else {
        return;
    };
    let ctx = FocusSearchCtx {
        expected_title: title.to_string(),
        expected_exe_key: normalize_path_key(&cur_exe),
        current_pid: std::process::id(),
    };
    unsafe {
        win32::EnumWindows(enum_windows_cb, (&ctx as *const FocusSearchCtx) as isize);
    }
}

#[cfg(not(windows))]
impl SingleInstanceGuard {
    pub fn try_acquire(mutex_name: &str, _focus_existing: bool) -> std::io::Result<Option<Self>> {
        if mutex_name.is_empty() || mutex_name.contains('\0') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "mutex name must be non-empty and contain no interior NUL bytes",
            ));
        }
        Ok(Some(Self {}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn single_instance_mutex_blocks_second_acquire_until_dropped() {
        let name = format!("Local\\MegaManager_Test_{}", Uuid::new_v4().simple());
        let first = SingleInstanceGuard::try_acquire(&name, false)
            .expect("first acquire should succeed");
        assert!(first.is_some());

        let second = SingleInstanceGuard::try_acquire(&name, false)
            .expect("second acquire should not error");
        assert!(second.is_none());

        drop(first);

        let third = SingleInstanceGuard::try_acquire(&name, false)
            .expect("acquire after drop should succeed");
        assert!(third.is_some());
    }

    #[test]
    fn rejects_interior_nul_in_mutex_name() {
        assert!(SingleInstanceGuard::try_acquire("Local\\bad\0name", false).is_err());
        assert!(SingleInstanceGuard::try_acquire("", false).is_err());
    }

    #[test]
    fn normalizes_custom_state_paths_consistently() {
        let a = mutex_name_for_state_path(Path::new("C:/Temp/MegaTest/state.json"));
        let b = mutex_name_for_state_path(Path::new(r"c:\temp\megatest\state.json"));
        assert_eq!(a, b);
    }
}
