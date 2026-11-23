# AuraShell — Phase 0 Technical Spikes & Core Engine

AuraShell is a zero-DLL-injection, game-first macOS-inspired desktop shell for Windows 11 x64.

> **Important**: Initialize your Git repository inside this pure-ASCII `aurashell/` directory so GitHub Actions (`.github/workflows/build-windows.yml`) and Windows toolchains never encounter non-ASCII path issues.

## Included in Phase 0

| Binary / Crate | Purpose |
| :--- | :--- |
| `aurashell-core` | Platform-independent State Journal, GameModeGuard (windowed + multi-monitor hysteresis), and Windows 11 reserved hotkey blacklist |
| `aurashell-win32` | Per-Monitor DPI v2 enumeration, Taskbar hide/show, `SPI_SETWORKAREA` non-persistent work-area guard, AppBar (`ABN_FULLSCREENAPP`), `Shell_TrayWnd` proxy, and memory baseline probe |
| `aurashell-watchdog.exe` | Zero-COM detached launcher & heartbeat watchdog (`ShellExecuteExW`, handle + heartbeat monitoring, `<500ms` taskbar/workarea restoration) |
| `aurashell-recover.exe` | Standalone emergency recovery tool to restore the native taskbar and monitor work areas |
| `spike-01-shell.exe` | **Spike 1**: Taskbar hide + `SPI_SETWORKAREA` anti-overwrite guard + `Shell_TrayWnd` tray proxy + multi-monitor AppBar + Explorer restart (`TaskbarCreated`) + Watchdog heartbeat |
| `spike-02-dock.exe` | **Spike 2**: Dock Route A (`Windows.UI.Composition` `CreateHostBackdropBrush` + compositor animated rounded capsule + click-through) vs Route B (`WM_NCACTIVATE` Acrylic), plus transparency fallback & memory reporting |
| `spike-03-spaces.exe` | **Spike 3**: `winvd` cross-process virtual desktop lifecycle (`create` -> `move` -> `switch` -> `remove`), multi-monitor `PinWindow`/`UnpinWindow`, and State Journal recovery |

## Building via GitHub Actions (`windows-latest`)

1. Push the `aurashell/` folder to a GitHub repository.
2. Open the **Actions** tab -> **Build Windows 11 Phase 0 Spikes** -> download the `aurashell-phase0-win11-x64` artifact zip.
3. Extract on a physical **Windows 11 x64** machine and follow `docs/PHASE0_TEST_GUIDE.md`.
