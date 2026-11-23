use crate::taskbar::find_explorer_primary_taskbar;
use anyhow::Result;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tracing::{info, warn};
use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GWLP_USERDATA, GetWindowLongPtrW,
    HMENU, RegisterClassExW, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SW_SHOW,
    SendMessageTimeoutW, SetWindowLongPtrW, ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

/// Minimal header of Explorer's undocumented `SHELLTRAYDATA` passed in `WM_COPYDATA` (dwData == 1).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct ShellTrayDataHeader {
    signature: u32, // 0x34753423
    nim_message: u32,
    cb_size: u32,
    hwnd: u32, // Truncated 32-bit HWND in NOTIFYICONDATA wire format
    uid: u32,
    u_flags: u32,
    u_callback_message: u32,
}

#[derive(Debug, Clone)]
pub struct TrackedTrayIcon {
    pub owner_hwnd_raw: u32,
    pub uid: u32,
    pub callback_msg: u32,
    pub update_count: u64,
}

#[derive(Debug, Default)]
pub struct TrayProxyState {
    pub real_explorer_tray: Option<HWND>,
    pub taskbar_created_msg: u32,
    pub explorer_restart_count: u64,
    pub forwarded_copydata_count: u64,
    pub icons: HashMap<(u32, u32), TrackedTrayIcon>,
}

pub struct TrayProxyWindow {
    pub hwnd: HWND,
    pub state: Arc<Mutex<TrayProxyState>>,
}

impl TrayProxyWindow {
    /// Creates a proxy window registered with class `Shell_TrayWnd` to intercept
    /// `Shell_NotifyIcon` `WM_COPYDATA` messages and transparently forward them to
    /// Explorer's real `Shell_TrayWnd`.
    pub fn create() -> Result<Self> {
        let real_explorer = find_explorer_primary_taskbar();
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

        let state = Arc::new(Mutex::new(TrayProxyState {
            real_explorer_tray: real_explorer,
            taskbar_created_msg,
            ..Default::default()
        }));

        let hinstance = unsafe { GetModuleHandleW(PCWSTR::null())? };
        let class_name = w!("Shell_TrayWnd");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_proxy_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };

        unsafe {
            // Class registration may return 0 if already registered in this process; ignore harmless duplicate.
            let _ = RegisterClassExW(&wc);
        }

        let state_ptr = Arc::into_raw(state.clone()) as *const std::ffi::c_void;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WINDOW_EX_STYLE(0),
                class_name,
                w!("AuraShellTrayProxy"),
                WS_POPUP | WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND::default(),
                HMENU::default(),
                hinstance.into(),
                Some(state_ptr),
            )?
        };

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        }

        info!(
            "TrayProxyWindow created (hwnd={:?}, real_explorer={:?}, TaskbarCreated_msg={})",
            hwnd, real_explorer, taskbar_created_msg
        );

        Ok(Self { hwnd, state })
    }

    /// Refreshes the target real Explorer `Shell_TrayWnd` handle (e.g. after Explorer restart).
    pub fn refresh_explorer_handle(&self) -> Option<HWND> {
        let real = find_explorer_primary_taskbar();
        if let Ok(mut guard) = self.state.lock() {
            guard.real_explorer_tray = real;
        }
        real
    }
}

impl Drop for TrayProxyWindow {
    fn drop(&mut self) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *const Mutex<TrayProxyState>;
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            if !ptr.is_null() {
                drop(Arc::from_raw(ptr));
            }
        }
    }
}

/// Fallback helper: reveals Windows' native `NotifyIconOverflowWindow` so users can
/// always interact with edge-case tray apps during Phase 0/1.
pub fn show_native_tray_overflow_fallback() -> bool {
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("NotifyIconOverflowWindow"), PCWSTR::null()) {
            let _ = ShowWindow(hwnd, SW_SHOW);
            return true;
        }
    }
    false
}

unsafe extern "system" fn tray_proxy_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Mutex<TrayProxyState>;
    if !ptr.is_null() {
        let state_mutex = &*ptr;

        if msg == WM_COPYDATA {
            let cds = &*(lparam.0 as *const COPYDATASTRUCT);
            let mut forward_target = None;

            if let Ok(mut st) = state_mutex.lock() {
                if st.real_explorer_tray.is_none() {
                    st.real_explorer_tray = find_explorer_primary_taskbar();
                }
                forward_target = st.real_explorer_tray;
                st.forwarded_copydata_count += 1;

                // dwData == 1 corresponds to Shell_NotifyIcon (SHELLTRAYDATA)
                if cds.dwData == 1
                    && !cds.lpData.is_null()
                    && cds.cbData as usize >= std::mem::size_of::<ShellTrayDataHeader>()
                {
                    let hdr = &*(cds.lpData as *const ShellTrayDataHeader);
                    let key = (hdr.hwnd, hdr.uid);
                    match hdr.nim_message {
                        0 => {
                            // NIM_ADD
                            st.icons.insert(
                                key,
                                TrackedTrayIcon {
                                    owner_hwnd_raw: hdr.hwnd,
                                    uid: hdr.uid,
                                    callback_msg: hdr.u_callback_message,
                                    update_count: 1,
                                },
                            );
                            info!(
                                "TrayProxy: NIM_ADD owner=0x{:X} uid={} (tracked={})",
                                hdr.hwnd,
                                hdr.uid,
                                st.icons.len()
                            );
                        }
                        1 => {
                            // NIM_MODIFY
                            let entry = st.icons.entry(key).or_insert(TrackedTrayIcon {
                                owner_hwnd_raw: hdr.hwnd,
                                uid: hdr.uid,
                                callback_msg: hdr.u_callback_message,
                                update_count: 0,
                            });
                            entry.update_count += 1;
                        }
                        2 => {
                            // NIM_DELETE
                            st.icons.remove(&key);
                            info!(
                                "TrayProxy: NIM_DELETE owner=0x{:X} uid={} (tracked={})",
                                hdr.hwnd,
                                hdr.uid,
                                st.icons.len()
                            );
                        }
                        _ => {}
                    }
                }
            }

            // Always forward WM_COPYDATA to real Explorer so native tray stays synchronized.
            if let Some(real_hwnd) = forward_target {
                let mut result = 0usize;
                let ok = SendMessageTimeoutW(
                    real_hwnd,
                    WM_COPYDATA,
                    wparam,
                    lparam,
                    SMTO_ABORTIFHUNG,
                    500,
                    Some(&mut result),
                );
                if ok.0 != 0 {
                    return LRESULT(result as isize);
                } else {
                    warn!("TrayProxy: forwarding WM_COPYDATA to Explorer timed out or failed");
                }
            }
            return LRESULT(1);
        }

        if let Ok(mut st) = state_mutex.lock() {
            if st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg {
                st.explorer_restart_count += 1;
                st.real_explorer_tray = find_explorer_primary_taskbar();
                info!(
                    "TrayProxy: TaskbarCreated received (#{}), refreshed real Explorer={:?}",
                    st.explorer_restart_count, st.real_explorer_tray
                );
            }
        }
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}
