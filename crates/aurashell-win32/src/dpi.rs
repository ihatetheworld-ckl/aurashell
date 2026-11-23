use anyhow::Result;
use aurashell_core::RectDto;
use std::mem::size_of;
use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};

#[derive(Debug, Clone)]
pub struct DisplayMonitor {
    pub handle: HMONITOR,
    pub device_name: String,
    pub is_primary: bool,
    pub monitor_rect: RECT,
    pub work_rect: RECT,
    pub dpi_x: u32,
    pub dpi_y: u32,
}

impl DisplayMonitor {
    pub fn scale_factor(&self) -> f32 {
        self.dpi_x as f32 / 96.0
    }

    pub fn monitor_rect_dto(&self) -> RectDto {
        rect_to_dto(self.monitor_rect)
    }

    pub fn work_rect_dto(&self) -> RectDto {
        rect_to_dto(self.work_rect)
    }
}

pub fn rect_to_dto(r: RECT) -> RectDto {
    RectDto {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

pub fn dto_to_rect(d: RectDto) -> RECT {
    RECT {
        left: d.left,
        top: d.top,
        right: d.right,
        bottom: d.bottom,
    }
}

/// Enables Per-Monitor DPI Awareness v2 at process startup.
pub fn enable_per_monitor_dpi_v2() {
    unsafe {
        // Ignore error if already configured by manifest.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn enumerate_monitors() -> Result<Vec<DisplayMonitor>> {
    let mut monitors: Vec<DisplayMonitor> = Vec::new();
    let ptr = &mut monitors as *mut Vec<DisplayMonitor> as isize;
    unsafe {
        let _ = EnumDisplayMonitors(HDC::default(), None, Some(monitor_enum_proc), LPARAM(ptr));
    }
    Ok(monitors)
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<DisplayMonitor>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;

    if GetMonitorInfoW(hmonitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

        let nul_pos = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let device_name = String::from_utf16_lossy(&info.szDevice[..nul_pos]);

        list.push(DisplayMonitor {
            handle: hmonitor,
            device_name,
            is_primary: (info.monitorInfo.dwFlags & 1) != 0,
            monitor_rect: info.monitorInfo.rcMonitor,
            work_rect: info.monitorInfo.rcWork,
            dpi_x,
            dpi_y,
        });
    }
    BOOL(1)
}
