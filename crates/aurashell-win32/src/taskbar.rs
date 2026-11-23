use anyhow::{Context, Result};
use std::ffi::c_void;
use std::path::Path;
use windows::core::{PCWSTR, PWSTR, w};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HWND, RECT};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, SPI_SETWORKAREA, SPIF_SENDCHANGE, SW_HIDE, SW_SHOW,
    ShowWindow, SystemParametersInfoW,
};

/// Locates Explorer's real primary taskbar (`Shell_TrayWnd`), explicitly skipping
/// any proxy `Shell_TrayWnd` created inside our own process.
pub fn find_explorer_primary_taskbar() -> Option<HWND> {
    let my_pid = unsafe { GetCurrentProcessId() };
    let mut prev = HWND::default();
    unsafe {
        while let Ok(hwnd) = FindWindowExW(
            HWND::default(),
            prev,
            w!("Shell_TrayWnd"),
            PCWSTR::null(),
        ) {
            if hwnd.0.is_null() {
                break;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != my_pid {
                return Some(hwnd);
            }
            prev = hwnd;
        }
    }
    None
}

/// Locates all Explorer secondary monitor taskbars (`Shell_SecondaryTrayWnd`).
pub fn find_secondary_taskbars() -> Vec<HWND> {
    let mut result = Vec::new();
    let mut prev = HWND::default();
    unsafe {
        while let Ok(hwnd) = FindWindowExW(
            HWND::default(),
            prev,
            w!("Shell_SecondaryTrayWnd"),
            PCWSTR::null(),
        ) {
            if hwnd.0.is_null() {
                break;
            }
            result.push(hwnd);
            prev = hwnd;
        }
    }
    result
}

/// Hides or restores Explorer's primary and all secondary taskbars.
/// Returns the count of taskbar windows updated.
pub fn set_explorer_taskbars_visible(visible: bool) -> usize {
    let cmd = if visible { SW_SHOW } else { SW_HIDE };
    let mut count = 0usize;

    if let Some(primary) = find_explorer_primary_taskbar() {
        unsafe {
            let _ = ShowWindow(primary, cmd);
        }
        count += 1;
    }

    for secondary in find_secondary_taskbars() {
        unsafe {
            let _ = ShowWindow(secondary, cmd);
        }
        count += 1;
    }

    count
}

/// Updates the work area using `SPI_SETWORKAREA` WITHOUT `SPIF_UPDATEINIFILE`.
///
/// Hard policy: never persist work-area mutations to the registry so a reboot
/// or Explorer restart guarantees a clean desktop recovery.
pub fn set_work_area_non_persistent(rect: RECT) -> Result<()> {
    unsafe {
        SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&rect as *const RECT as *mut c_void),
            SPIF_SENDCHANGE,
        )
        .context("SystemParametersInfoW(SPI_SETWORKAREA) failed")?;
    }
    Ok(())
}

/// Reads Windows Personalize `EnableTransparency` setting for solid-color fallback.
pub fn is_system_transparency_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            0,
            KEY_READ,
            &mut hkey,
        );
        if status != ERROR_SUCCESS {
            return true;
        }

        let mut value = 1u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut reg_type = REG_VALUE_TYPE::default();
        let query = RegQueryValueExW(
            hkey,
            w!("EnableTransparency"),
            None,
            Some(&mut reg_type),
            Some(&mut value as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);

        if query == ERROR_SUCCESS {
            value != 0
        } else {
            true
        }
    }
}

/// Retrieves a process executable name using ONLY `PROCESS_QUERY_LIMITED_INFORMATION`.
///
/// Hard anti-cheat policy: never request `PROCESS_VM_READ` or enumerate modules.
pub fn query_process_exe_name_limited(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);

        if !ok || len == 0 {
            return None;
        }
        let full_path = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&full_path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    }
}
