//! Phase 0 — Spike 3:
//! Validates Windows 11 24H2/25H2 private COM virtual desktop operations via `winvd`:
//!   - Create virtual desktop -> move foreign-process window -> switch -> maximize
//!     (NEVER stripping WS_CAPTION/WS_THICKFRAME!)
//!   - Optional multi-monitor secondary-window `PinWindow` + mandatory `UnpinWindow`
//!   - State Journal recording & startup COM rollback replay (`--recover-journal`)
//!   - Clean graceful degradation if COM GUIDs mismatch on an unsupported Windows build.

#[cfg(windows)]
mod win_impl {
    use anyhow::{Result, bail};
    use aurashell_core::StateJournal;
    use aurashell_win32::dpi::enable_per_monitor_dpi_v2;
    use aurashell_win32::taskbar::query_process_exe_name_limited;
    use clap::{Parser, Subcommand};
    use std::io::{self, Write};
    use std::time::Duration;
    use tracing::{error, info, warn};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
        IsWindow, SW_MAXIMIZE, SW_RESTORE, ShowWindow,
    };

    #[derive(Parser, Debug)]
    #[command(name = "spike-03-spaces")]
    struct Args {
        #[command(subcommand)]
        command: Command,
    }

    #[derive(Subcommand, Debug)]
    enum Command {
        /// Lists all virtual desktops & the currently focused window's desktop.
        List,
        /// Full macOS-style Fullscreen Space lifecycle demo on a foreign window.
        Demo {
            /// Seconds to wait so you can focus any third-party app (e.g. Notepad / VS Code).
            #[arg(long, default_value_t = 5)]
            wait_secs: u64,

            /// Also pin a second window (e.g. on a secondary monitor) across desktops, then unpin on exit.
            #[arg(long)]
            pin_hwnd: Option<isize>,

            /// Intentionally exit mid-flight WITHOUT cleanup to test `recover-journal` replay!
            #[arg(long)]
            simulate_crash_before_cleanup: bool,
        },
        /// Replays pending COM rollbacks (UnpinWindow + remove orphaned virtual desktops) from StateJournal.
        RecoverJournal,
    }

    fn window_title(hwnd: HWND) -> String {
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return "<untitled>".to_string();
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            let copied = GetWindowTextW(hwnd, &mut buf);
            String::from_utf16_lossy(&buf[..copied as usize])
        }
    }

    fn cmd_list() -> Result<()> {
        let desktops = match winvd::get_desktops() {
            Ok(d) => d,
            Err(e) => {
                error!(
                    "Private COM VirtualDesktop API failed ({e:?}). \
                     Honest degradation: Fullscreen Spaces MUST be disabled on this Windows build until GUID table is updated."
                );
                return Err(anyhow::anyhow!("winvd::get_desktops failed: {e:?}"));
            }
        };

        let current = winvd::get_current_desktop().ok();
        info!("Detected {} virtual desktop(s):", desktops.len());
        for (idx, d) in desktops.iter().enumerate() {
            let name = d.get_name().unwrap_or_else(|_| "<unnamed>".into());
            let is_cur = current.map(|c| c == *d).unwrap_or(false);
            info!(
                "  [{}] {:?} name='{}'{}",
                idx,
                d,
                name,
                if is_cur { "  <-- CURRENT" } else { "" }
            );
        }

        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() {
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(fg, Some(&mut pid));
            }
            let exe = query_process_exe_name_limited(pid).unwrap_or_else(|| "<unknown>".into());
            let title = window_title(fg);
            let pinned = winvd::is_pinned_window(fg).unwrap_or(false);
            let win_desk = winvd::get_desktop_by_window(fg).ok();
            info!(
                "Foreground window: hwnd=0x{:X} pid={} exe='{}' title='{}' pinned={} desktop={:?}",
                fg.0 as isize, pid, exe, title, pinned, win_desk
            );
        }

        Ok(())
    }

    fn cmd_demo(wait_secs: u64, pin_hwnd: Option<isize>, simulate_crash: bool) -> Result<()> {
        info!(
            "Switch focus to any third-party window (e.g. Notepad / Explorer / VS Code) within {} seconds...",
            wait_secs
        );
        for rem in (1..=wait_secs).rev() {
            info!("  Capturing foreground window in {}s...", rem);
            std::thread::sleep(Duration::from_secs(1));
        }

        let target_hwnd = unsafe { GetForegroundWindow() };
        if target_hwnd.0.is_null() {
            bail!("No foreground window detected");
        }

        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(target_hwnd, Some(&mut pid));
        }
        let exe = query_process_exe_name_limited(pid).unwrap_or_else(|| "<unknown>".into());
        let title = window_title(target_hwnd);
        info!(
            "Target foreign window: hwnd=0x{:X} pid={} exe='{}' title='{}'",
            target_hwnd.0 as isize, pid, exe, title
        );

        let orig_desktop = winvd::get_current_desktop()
            .map_err(|e| anyhow::anyhow!("get_current_desktop failed (unsupported build?): {e:?}"))?;

        let new_desktop = winvd::create_desktop()
            .map_err(|e| anyhow::anyhow!("create_desktop failed (unsupported build?): {e:?}"))?;
        let new_desktop_tag = format!("{:?}", new_desktop);
        let orig_desktop_tag = format!("{:?}", orig_desktop);

        // Persist mutation into State Journal BEFORE moving/pinning so crashes can replay rollback!
        let journal_path = StateJournal::default_path();
        let mut journal = StateJournal::load_or_default(&journal_path)?;
        journal.record_virtual_desktop(
            new_desktop_tag.clone(),
            target_hwnd.0 as isize,
            Some(orig_desktop_tag.clone()),
        );

        let pinned_target = pin_hwnd.map(|raw| HWND(raw as *mut std::ffi::c_void));
        if let Some(phwnd) = pinned_target {
            journal.record_pinned_window(phwnd.0 as isize, "spike-03-secondary-monitor-test");
        }
        journal.save_atomic(&journal_path)?;

        if let Some(phwnd) = pinned_target {
            info!("Pinning secondary window 0x{:X} across all desktops...", phwnd.0 as isize);
            if let Err(e) = winvd::pin_window(phwnd) {
                warn!("pin_window failed: {e:?}");
            }
        }

        info!("Moving foreign window to new virtual desktop {}...", new_desktop_tag);
        winvd::move_window_to_desktop(new_desktop, &target_hwnd)
            .map_err(|e| anyhow::anyhow!("move_window_to_desktop failed: {e:?}"))?;

        info!("Switching to new virtual desktop...");
        winvd::switch_desktop(new_desktop)
            .map_err(|e| anyhow::anyhow!("switch_desktop failed: {e:?}"))?;

        // Maximize WITHOUT stripping WS_CAPTION/WS_THICKFRAME (preserves Chromium/UWP stability).
        unsafe {
            let _ = ShowWindow(target_hwnd, SW_MAXIMIZE);
        }
        info!("SUCCESS: Foreign window is now maximized on its dedicated virtual desktop!");

        if simulate_crash {
            warn!(
                "SIMULATING CRASH BEFORE CLEANUP! Run `spike-03-spaces recover-journal` to test rollback."
            );
            return Ok(());
        }

        print!("Press ENTER in this console to exit Fullscreen Space and clean up...");
        let _ = io::stdout().flush();
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);

        // Clean exit sequence
        info!("Restoring window & moving back to original desktop {}...", orig_desktop_tag);
        unsafe {
            if IsWindow(target_hwnd).as_bool() {
                let _ = ShowWindow(target_hwnd, SW_RESTORE);
                let _ = winvd::move_window_to_desktop(orig_desktop, &target_hwnd);
            }
        }

        if let Some(phwnd) = pinned_target {
            info!("Unpinning secondary window 0x{:X}...", phwnd.0 as isize);
            let _ = winvd::unpin_window(phwnd);
            journal.remove_pinned_window(phwnd.0 as isize);
        }

        let _ = winvd::switch_desktop(orig_desktop);
        let _ = winvd::remove_desktop(new_desktop, orig_desktop);
        journal.remove_virtual_desktop(&new_desktop_tag);
        journal.save_atomic(&journal_path)?;

        info!("Fullscreen Space exited cleanly and State Journal cleared!");
        Ok(())
    }

    fn cmd_recover_journal() -> Result<()> {
        let journal_path = StateJournal::default_path();
        let mut journal = StateJournal::load_or_default(&journal_path)?;
        info!(
            "Loaded journal: {} pinned window(s), {} created virtual desktop(s)",
            journal.pinned_windows.len(),
            journal.created_virtual_desktops.len()
        );

        let pinned_copy = journal.pinned_windows.clone();
        for rec in pinned_copy {
            let hwnd = HWND(rec.hwnd as *mut std::ffi::c_void);
            if unsafe { IsWindow(hwnd).as_bool() } {
                match winvd::unpin_window(hwnd) {
                    Ok(()) => info!("Unpinned window 0x{:X} (reason={})", rec.hwnd, rec.reason),
                    Err(e) => warn!("Failed to unpin window 0x{:X}: {e:?}", rec.hwnd),
                }
            }
            journal.remove_pinned_window(rec.hwnd);
        }

        // Remove any lingering virtual desktops whose Debug tag matches recorded entries.
        if let Ok(desktops) = winvd::get_desktops() {
            if let Some(&fallback_desktop) = desktops.first() {
                let created_copy = journal.created_virtual_desktops.clone();
                for rec in created_copy {
                    if let Some(&found) = desktops
                        .iter()
                        .find(|d| format!("{:?}", d) == rec.desktop_guid)
                    {
                        if found == fallback_desktop {
                            journal.remove_virtual_desktop(&rec.desktop_guid);
                            continue;
                        }
                        let hwnd = HWND(rec.managed_hwnd as *mut std::ffi::c_void);
                        if unsafe { IsWindow(hwnd).as_bool() } {
                            unsafe {
                                let _ = ShowWindow(hwnd, SW_RESTORE);
                            }
                            let _ = winvd::move_window_to_desktop(fallback_desktop, &hwnd);
                        }
                        let _ = winvd::switch_desktop(fallback_desktop);
                        match winvd::remove_desktop(found, fallback_desktop) {
                            Ok(()) => info!("Removed orphaned virtual desktop {}", rec.desktop_guid),
                            Err(e) => warn!("Failed to remove desktop {}: {e:?}", rec.desktop_guid),
                        }
                    }
                    journal.remove_virtual_desktop(&rec.desktop_guid);
                }
            }
        }

        journal.save_atomic(&journal_path)?;
        info!("Journal COM rollback complete.");
        Ok(())
    }

    pub fn run() -> Result<()> {
        tracing_subscriber::fmt()
            .with_env_filter("info")
            .with_target(false)
            .init();

        enable_per_monitor_dpi_v2();
        let args = Args::parse();

        match args.command {
            Command::List => cmd_list(),
            Command::Demo {
                wait_secs,
                pin_hwnd,
                simulate_crash_before_cleanup,
            } => cmd_demo(wait_secs, pin_hwnd, simulate_crash_before_cleanup),
            Command::RecoverJournal => cmd_recover_journal(),
        }
    }
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    win_impl::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("spike-03-spaces targets Windows 11 x64.");
}
