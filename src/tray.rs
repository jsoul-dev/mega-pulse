//! Native Windows system tray controller (`Shell_NotifyIconW`) for MegaPulse.
//!
//! Spawns a lightweight hidden Win32 message window on a dedicated background thread
//! with zero external crate dependencies:
//! - Shows the embedded Pulse Cloud icon (resource ID `1`) in the notification area
//!   ONLY when `Close to System Tray` is enabled.
//! - Left-click or double-click restores/focuses the MegaPulse window while keeping
//!   the tray icon visible.
//! - Right-click opens a native menu: Open MegaPulse, Refresh Due / All Accounts, Quit MegaPulse.
//! - Automatically re-registers the tray icon if `explorer.exe` restarts (`TaskbarCreated`).
//! - Uses non-aliasing `&TrayWindowState` + `Cell<bool>` interior mutability and `WM_NCDESTROY`
//!   reclamation so nested modal loops (`TrackPopupMenu`) never cause `&mut` aliasing UB.
//! - Synchronously removes the tray icon (`NIM_DELETE`) on shutdown so no ghost icon lingers.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Open,
    RefreshDue,
    Quit,
}

#[derive(Clone)]
pub struct TrayController {
    close_to_tray: Arc<AtomicBool>,
    force_quit: Arc<AtomicBool>,
    visible_desired: Arc<AtomicBool>,
    tray_hwnd: Arc<AtomicUsize>,
}

impl TrayController {
    /// Starts the background Win32 tray host thread. The tray icon is shown immediately
    /// if and only if `initial_enabled` is `true`.
    pub fn start(
        initial_enabled: bool,
        on_command: impl Fn(TrayCommand) + Send + Sync + 'static,
    ) -> Self {
        let close_to_tray = Arc::new(AtomicBool::new(initial_enabled));
        let force_quit = Arc::new(AtomicBool::new(false));
        let visible_desired = Arc::new(AtomicBool::new(initial_enabled));
        let tray_hwnd = Arc::new(AtomicUsize::new(0));

        #[cfg(windows)]
        {
            let visible_clone = Arc::clone(&visible_desired);
            let hwnd_clone = Arc::clone(&tray_hwnd);
            let force_quit_clone = Arc::clone(&force_quit);
            let cb: Arc<dyn Fn(TrayCommand) + Send + Sync> = Arc::new(on_command);
            let _ = std::thread::Builder::new()
                .name("megapulse-tray".into())
                .spawn(move || {
                    win32_tray::run_tray_loop(visible_clone, hwnd_clone, force_quit_clone, cb);
                });
        }

        #[cfg(not(windows))]
        let _ = on_command;

        Self {
            close_to_tray,
            force_quit,
            visible_desired,
            tray_hwnd,
        }
    }

    /// Updates the Close-to-Tray preference and immediately shows or hides the tray icon.
    pub fn set_enabled(&self, enabled: bool) {
        self.close_to_tray.store(enabled, Ordering::SeqCst);
        self.visible_desired.store(enabled, Ordering::SeqCst);
        #[cfg(windows)]
        {
            let hwnd = self.tray_hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                win32_tray::post_sync_visible(hwnd);
            }
        }
    }

    pub fn is_close_to_tray_enabled(&self) -> bool {
        self.close_to_tray.load(Ordering::SeqCst)
    }

    pub fn is_force_quit(&self) -> bool {
        self.force_quit.load(Ordering::SeqCst)
    }

    /// Marks the app for genuine shutdown and synchronously removes the tray icon
    /// (with a bounded timeout so shutdown can never hang) before `cx.quit()`.
    pub fn prepare_quit(&self) {
        self.force_quit.store(true, Ordering::SeqCst);
        self.visible_desired.store(false, Ordering::SeqCst);
        #[cfg(windows)]
        {
            let hwnd = self.tray_hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                win32_tray::send_shutdown_sync(hwnd);
            }
        }
    }

    /// Hides the primary MegaPulse window to the system tray (no-op on non-Windows).
    pub fn hide_main_window(&self) {
        #[cfg(windows)]
        win32_tray::hide_main_window();
    }

    /// Restores and focuses the primary MegaPulse window (keeping tray icon visible if enabled).
    pub fn show_main_window(&self) {
        #[cfg(windows)]
        win32_tray::show_main_window();
    }
}

#[cfg(windows)]
mod win32_tray {
    use super::TrayCommand;
    use crate::single_instance::WINDOW_TITLE;
    use core::cell::Cell;
    use core::ffi::c_void;
    use std::ptr;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    const TRAY_CLASS_NAME: &str = "MegaPulseTrayHostClass";
    const TRAY_WINDOW_TITLE: &str = "MegaPulse_TrayHost";
    const TRAY_ICON_UID: u32 = 1;

    const WM_DESTROY: u32 = 0x0002;
    const WM_NCDESTROY: u32 = 0x0082;
    const WM_NULL: u32 = 0x0000;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_CONTEXTMENU: u32 = 0x007B;
    const WM_APP: u32 = 0x8000;
    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_APP_SYNC_VISIBLE: u32 = WM_APP + 2;
    const WM_APP_SHUTDOWN: u32 = WM_APP + 3;

    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_DELETE: u32 = 0x0000_0002;
    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;

    const IMAGE_ICON: u32 = 1;
    const LR_DEFAULTCOLOR: u32 = 0x0000_0000;
    const LR_SHARED: u32 = 0x0000_8000;
    const SM_CXSMICON: i32 = 49;
    const SM_CYSMICON: i32 = 50;
    const IDI_APPLICATION: usize = 32512;

    const MF_STRING: u32 = 0x0000_0000;
    const MF_SEPARATOR: u32 = 0x0000_0800;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const TPM_NONOTIFY: u32 = 0x0080;
    const TPM_RETURNCMD: u32 = 0x0100;

    const MENU_ID_OPEN: u32 = 1001;
    const MENU_ID_REFRESH: u32 = 1002;
    const MENU_ID_QUIT: u32 = 1003;

    const GWLP_USERDATA: i32 = -21;
    const SW_HIDE: i32 = 0;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;

    type WndProc = unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize;
    type EnumWindowsProc = unsafe extern "system" fn(*mut c_void, isize) -> i32;

    #[repr(C)]
    #[derive(Default)]
    pub(super) struct Guid {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    #[repr(C)]
    pub(super) struct NotifyIconDataW {
        pub cb_size: u32,
        pub h_wnd: *mut c_void,
        pub u_id: u32,
        pub u_flags: u32,
        pub u_callback_message: u32,
        pub h_icon: *mut c_void,
        pub sz_tip: [u16; 128],
        pub dw_state: u32,
        pub dw_state_mask: u32,
        pub sz_info: [u16; 256],
        pub u_timeout_or_version: u32,
        pub sz_info_title: [u16; 64],
        pub dw_info_flags: u32,
        pub guid_item: Guid,
        pub h_balloon_icon: *mut c_void,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: WndProc,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: *mut c_void,
        h_icon: *mut c_void,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: *mut c_void,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(dw_message: u32, lp_data: *mut NotifyIconDataW) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn RegisterWindowMessageW(lp_string: *const u16) -> u32;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: *mut c_void,
            h_menu: *mut c_void,
            h_instance: *mut c_void,
            lp_param: *mut c_void,
        ) -> *mut c_void;
        fn DestroyWindow(h_wnd: *mut c_void) -> i32;
        fn DefWindowProcW(h_wnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
        fn GetMessageW(
            lp_msg: *mut Msg,
            h_wnd: *mut c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
        fn PostMessageW(h_wnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> i32;
        fn SendMessageTimeoutW(
            h_wnd: *mut c_void,
            msg: u32,
            w_param: usize,
            l_param: isize,
            fu_flags: u32,
            u_timeout: u32,
            lpdw_result: *mut usize,
        ) -> isize;
        fn PostQuitMessage(n_exit_code: i32);
        fn SetWindowLongPtrW(h_wnd: *mut c_void, n_index: i32, dw_new_long: isize) -> isize;
        fn GetWindowLongPtrW(h_wnd: *mut c_void, n_index: i32) -> isize;
        fn LoadImageW(
            h_inst: *mut c_void,
            name: *const u16,
            img_type: u32,
            cx: i32,
            cy: i32,
            fu_load: u32,
        ) -> *mut c_void;
        fn LoadIconW(h_instance: *mut c_void, lp_icon_name: *const u16) -> *mut c_void;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn CreatePopupMenu() -> *mut c_void;
        fn AppendMenuW(
            h_menu: *mut c_void,
            u_flags: u32,
            u_id_new_item: usize,
            lp_new_item: *const u16,
        ) -> i32;
        fn SetMenuDefaultItem(h_menu: *mut c_void, u_item: u32, f_by_pos: u32) -> i32;
        fn TrackPopupMenu(
            h_menu: *mut c_void,
            u_flags: u32,
            x: i32,
            y: i32,
            n_reserved: i32,
            h_wnd: *mut c_void,
            prc_rect: *const c_void,
        ) -> i32;
        fn DestroyMenu(h_menu: *mut c_void) -> i32;
        fn GetCursorPos(lp_point: *mut Point) -> i32;
        fn SetForegroundWindow(h_wnd: *mut c_void) -> i32;
        fn EnumWindows(lp_enum_func: EnumWindowsProc, l_param: isize) -> i32;
        fn GetWindowTextW(h_wnd: *mut c_void, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowThreadProcessId(h_wnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn IsIconic(h_wnd: *mut c_void) -> i32;
        fn ShowWindow(h_wnd: *mut c_void, n_cmd_show: i32) -> i32;
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Stored via `Box::into_raw` in `GWLP_USERDATA` and accessed strictly through shared
    /// `&TrayWindowState` references (`Cell<bool>` for thread-local mutable flags) so nested
    /// modal message loops inside `TrackPopupMenu` never create aliased `&mut` references.
    struct TrayWindowState {
        visible_desired: Arc<AtomicBool>,
        force_quit: Arc<AtomicBool>,
        tray_hwnd_slot: Arc<AtomicUsize>,
        icon_added: Cell<bool>,
        menu_open: Cell<bool>,
        h_icon: *mut c_void,
        taskbar_created_msg: u32,
        on_command: Arc<dyn Fn(TrayCommand) + Send + Sync>,
    }

    impl TrayWindowState {
        fn make_nid(&self, hwnd: *mut c_void) -> NotifyIconDataW {
            let mut tip = [0u16; 128];
            for (dst, src) in tip
                .iter_mut()
                .zip("MEGA Pulse — MEGA Keepalive & Manager".encode_utf16())
            {
                *dst = src;
            }
            NotifyIconDataW {
                cb_size: core::mem::size_of::<NotifyIconDataW>() as u32,
                h_wnd: hwnd,
                u_id: TRAY_ICON_UID,
                u_flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                u_callback_message: WM_TRAY_CALLBACK,
                h_icon: self.h_icon,
                sz_tip: tip,
                dw_state: 0,
                dw_state_mask: 0,
                sz_info: [0; 256],
                u_timeout_or_version: 0,
                sz_info_title: [0; 64],
                dw_info_flags: 0,
                guid_item: Guid::default(),
                h_balloon_icon: ptr::null_mut(),
            }
        }

        fn apply_visibility(&self, hwnd: *mut c_void, show: bool) {
            let effective_show = show && !self.force_quit.load(Ordering::SeqCst);
            if effective_show && !self.icon_added.get() {
                let mut nid = self.make_nid(hwnd);
                if unsafe { Shell_NotifyIconW(NIM_ADD, &mut nid) } != 0 {
                    self.icon_added.set(true);
                }
            } else if !effective_show && self.icon_added.get() {
                let mut nid = self.make_nid(hwnd);
                unsafe {
                    Shell_NotifyIconW(NIM_DELETE, &mut nid);
                }
                self.icon_added.set(false);
            }
        }

        fn sync_visibility(&self, hwnd: *mut c_void) {
            let desired = self.visible_desired.load(Ordering::SeqCst);
            self.apply_visibility(hwnd, desired);
        }

        fn show_context_menu(&self, hwnd: *mut c_void) {
            if self.menu_open.replace(true) {
                return;
            }
            let cmd = unsafe {
                let menu = CreatePopupMenu();
                if menu.is_null() {
                    self.menu_open.set(false);
                    return;
                }
                let open_lbl = to_wide_null("Open MEGA Pulse");
                let refresh_lbl = to_wide_null("Refresh Due / All Accounts");
                let quit_lbl = to_wide_null("Quit MEGA Pulse");

                AppendMenuW(menu, MF_STRING, MENU_ID_OPEN as usize, open_lbl.as_ptr());
                AppendMenuW(
                    menu,
                    MF_STRING,
                    MENU_ID_REFRESH as usize,
                    refresh_lbl.as_ptr(),
                );
                AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                AppendMenuW(menu, MF_STRING, MENU_ID_QUIT as usize, quit_lbl.as_ptr());
                SetMenuDefaultItem(menu, MENU_ID_OPEN, 0);

                let mut pt = Point::default();
                GetCursorPos(&mut pt);
                // Required by Win32 Shell tray guidelines so clicking outside dismisses the menu.
                SetForegroundWindow(hwnd);
                let chosen = TrackPopupMenu(
                    menu,
                    TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    ptr::null(),
                ) as u32;
                PostMessageW(hwnd, WM_NULL, 0, 0);
                DestroyMenu(menu);
                chosen
            };
            self.menu_open.set(false);
            if self.force_quit.load(Ordering::SeqCst) {
                return;
            }

            match cmd {
                MENU_ID_OPEN => {
                    (self.on_command)(TrayCommand::Open);
                }
                MENU_ID_REFRESH => {
                    (self.on_command)(TrayCommand::RefreshDue);
                }
                MENU_ID_QUIT => {
                    // Defer `force_quit` and tray teardown to `TrayController::prepare_quit()`
                    // so `MegaManagerApp::prepare_exit_or_apply_update` can stage silent updates first.
                    (self.on_command)(TrayCommand::Quit);
                }
                _ => {}
            }
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: *mut c_void,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayWindowState;
        if !state_ptr.is_null() {
            if msg == WM_NCDESTROY {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let state = Rc::from_raw(state_ptr);
                state.tray_hwnd_slot.store(0, Ordering::SeqCst);
                state.apply_visibility(hwnd, false);
                drop(state);
                return DefWindowProcW(hwnd, msg, w_param, l_param);
            }

            // Hold a strong `Rc` clone for the duration of this wndproc frame so re-entrant
            // `DestroyWindow` / `WM_NCDESTROY` (including inside `TrackPopupMenu`) can never
            // free `TrayWindowState` while an outer frame still references it.
            Rc::increment_strong_count(state_ptr);
            let state = Rc::from_raw(state_ptr);
            if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                state.icon_added.set(false);
                state.sync_visibility(hwnd);
                return 0;
            }
            match msg {
                WM_TRAY_CALLBACK => {
                    let event = (l_param as u32) & 0xFFFF;
                    match event {
                        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                            (state.on_command)(TrayCommand::Open);
                        }
                        WM_RBUTTONUP | WM_CONTEXTMENU => {
                            state.show_context_menu(hwnd);
                        }
                        _ => {}
                    }
                    return 0;
                }
                WM_APP_SYNC_VISIBLE => {
                    state.sync_visibility(hwnd);
                    return 0;
                }
                WM_APP_SHUTDOWN => {
                    state.apply_visibility(hwnd, false);
                    state.tray_hwnd_slot.store(0, Ordering::SeqCst);
                    DestroyWindow(hwnd);
                    return 0;
                }
                WM_DESTROY => {
                    state.apply_visibility(hwnd, false);
                    PostQuitMessage(0);
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, w_param, l_param)
    }

    fn load_embedded_app_icon(h_instance: *mut c_void) -> *mut c_void {
        unsafe {
            let cx = GetSystemMetrics(SM_CXSMICON).max(16);
            let cy = GetSystemMetrics(SM_CYSMICON).max(16);
            // Resource ID 1 matches `1 ICON "app.ico"` in `assets/app.rc` (`MAKEINTRESOURCEW(1)`).
            let icon = LoadImageW(
                h_instance,
                core::ptr::without_provenance::<u16>(1),
                IMAGE_ICON,
                cx,
                cy,
                LR_DEFAULTCOLOR | LR_SHARED,
            );
            if !icon.is_null() {
                icon
            } else {
                LoadIconW(
                    ptr::null_mut(),
                    core::ptr::without_provenance::<u16>(IDI_APPLICATION),
                )
            }
        }
    }

    pub fn run_tray_loop(
        visible_desired: Arc<AtomicBool>,
        tray_hwnd_slot: Arc<AtomicUsize>,
        force_quit: Arc<AtomicBool>,
        on_command: Arc<dyn Fn(TrayCommand) + Send + Sync>,
    ) {
        unsafe {
            let h_instance = GetModuleHandleW(ptr::null());
            let class_name = to_wide_null(TRAY_CLASS_NAME);
            let win_title = to_wide_null(TRAY_WINDOW_TITLE);

            let wc = WndClassExW {
                cb_size: core::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: tray_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance,
                h_icon: ptr::null_mut(),
                h_cursor: ptr::null_mut(),
                hbr_background: ptr::null_mut(),
                lpsz_menu_name: ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: ptr::null_mut(),
            };
            RegisterClassExW(&wc);

            // Standard hidden top-level window (NOT HWND_MESSAGE) so we receive TaskbarCreated.
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                win_title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                h_instance,
                ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }

            let taskbar_msg_name = to_wide_null("TaskbarCreated");
            let taskbar_created_msg = RegisterWindowMessageW(taskbar_msg_name.as_ptr());
            let h_icon = load_embedded_app_icon(h_instance);

            let state_raw = Rc::into_raw(Rc::new(TrayWindowState {
                visible_desired: Arc::clone(&visible_desired),
                force_quit: Arc::clone(&force_quit),
                tray_hwnd_slot: Arc::clone(&tray_hwnd_slot),
                icon_added: Cell::new(false),
                menu_open: Cell::new(false),
                h_icon,
                taskbar_created_msg,
                on_command,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_raw as isize);
            tray_hwnd_slot.store(hwnd as usize, Ordering::SeqCst);

            // Sync initial visibility via the window's own message queue.
            if force_quit.load(Ordering::SeqCst) {
                PostMessageW(hwnd, WM_APP_SHUTDOWN, 0, 0);
            } else {
                PostMessageW(hwnd, WM_APP_SYNC_VISIBLE, 0, 0);
            }

            let mut msg: Msg = core::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            tray_hwnd_slot.store(0, Ordering::SeqCst);
        }
    }

    pub fn post_sync_visible(hwnd: usize) {
        unsafe {
            PostMessageW(hwnd as *mut c_void, WM_APP_SYNC_VISIBLE, 0, 0);
        }
    }

    pub fn send_shutdown_sync(hwnd: usize) {
        unsafe {
            let mut result: usize = 0;
            let ok = SendMessageTimeoutW(
                hwnd as *mut c_void,
                WM_APP_SHUTDOWN,
                0,
                0,
                SMTO_ABORTIFHUNG,
                300,
                &mut result,
            );
            if ok == 0 {
                PostMessageW(hwnd as *mut c_void, WM_APP_SHUTDOWN, 0, 0);
            }
        }
    }

    struct OwnWindowSearch {
        pid: u32,
        found: *mut c_void,
    }

    unsafe extern "system" fn find_own_main_window_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
        let search = &mut *(lparam as *mut OwnWindowSearch);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != search.pid {
            return 1;
        }
        let mut buf = [0u16; 128];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if title == WINDOW_TITLE {
            search.found = hwnd;
            return 0;
        }
        1
    }

    fn find_own_main_window() -> *mut c_void {
        let mut search = OwnWindowSearch {
            pid: std::process::id(),
            found: ptr::null_mut(),
        };
        unsafe {
            EnumWindows(
                find_own_main_window_cb,
                (&mut search as *mut OwnWindowSearch) as isize,
            );
        }
        search.found
    }

    pub fn hide_main_window() {
        let hwnd = find_own_main_window();
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    pub fn show_main_window() {
        let hwnd = find_own_main_window();
        if !hwnd.is_null() {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                } else {
                    ShowWindow(hwnd, SW_SHOW);
                }
                SetForegroundWindow(hwnd);
            }
        }
    }
}

#[cfg(all(test, windows, target_pointer_width = "64"))]
mod tests {
    use super::win32_tray::NotifyIconDataW;

    #[test]
    fn notify_icon_data_w_matches_win64_abi_size() {
        // Exact Win64 `sizeof(NOTIFYICONDATAW)` (Windows Vista+ V4 struct).
        assert_eq!(core::mem::size_of::<NotifyIconDataW>(), 976);
    }
}
