use anyhow::{Result, bail};
use std::mem::size_of;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Shell::{
    ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos,
};

#[derive(Debug, Clone)]
pub struct TopAppBarRegistration {
    pub hwnd: HWND,
    pub callback_message: u32,
    pub allocated_rect: RECT,
}

impl TopAppBarRegistration {
    /// Registers a top-edge AppBar for a specific monitor using physical pixel coordinates
    /// and validates the resulting rect against the monitor bounds (mixed-DPI safe).
    pub fn register(
        hwnd: HWND,
        callback_message: u32,
        monitor_rect: RECT,
        height_px: i32,
    ) -> Result<Self> {
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uCallbackMessage: callback_message,
            uEdge: ABE_TOP,
            rc: RECT {
                left: monitor_rect.left,
                top: monitor_rect.top,
                right: monitor_rect.right,
                bottom: monitor_rect.top + height_px,
            },
            ..Default::default()
        };

        unsafe {
            if SHAppBarMessage(ABM_NEW, &mut abd) == 0 {
                bail!("SHAppBarMessage(ABM_NEW) returned 0 for hwnd {:?}", hwnd);
            }

            SHAppBarMessage(ABM_QUERYPOS, &mut abd);

            // Clamp against known physical monitor bounds to guard against mixed-DPI drift.
            abd.rc.left = monitor_rect.left;
            abd.rc.right = monitor_rect.right;
            if abd.rc.top < monitor_rect.top {
                abd.rc.top = monitor_rect.top;
            }
            abd.rc.bottom = abd.rc.top + height_px;

            SHAppBarMessage(ABM_SETPOS, &mut abd);

            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                abd.rc.left,
                abd.rc.top,
                abd.rc.right - abd.rc.left,
                abd.rc.bottom - abd.rc.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }

        Ok(Self {
            hwnd,
            callback_message,
            allocated_rect: abd.rc,
        })
    }

    pub fn unregister(&self) {
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            ..Default::default()
        };
        unsafe {
            let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
        }
    }
}
