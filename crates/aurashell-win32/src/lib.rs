//! Windows 11 native platform primitives for AuraShell (zero DLL injection).

#[cfg(windows)]
pub mod appbar;
#[cfg(windows)]
pub mod dpi;
#[cfg(windows)]
pub mod memory;
#[cfg(windows)]
pub mod taskbar;
#[cfg(windows)]
pub mod tray_proxy;

#[cfg(not(windows))]
pub fn unsupported_platform_notice() -> &'static str {
    "aurashell-win32 targets Windows 11 x64; compile via GitHub Actions windows-latest."
}
