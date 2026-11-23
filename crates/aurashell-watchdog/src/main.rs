#[cfg(windows)]
mod win_impl {
    use anyhow::{Context, Result, bail};
    use aurashell_core::StateJournal;
    use aurashell_win32::dpi::{dto_to_rect, enable_per_monitor_dpi_v2};
    use aurashell_win32::taskbar::{set_explorer_taskbars_visible, set_work_area_non_persistent};
    use clap::Parser;
    use std::ffi::OsStr;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use tracing::{error, info, warn};
    use windows::core::{PCWSTR, w};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    /// Zero-COM external supervisor & heartbeat watchdog for AuraShell.
    ///
    /// Launches the main process via `ShellExecuteExW` (compatible with `uiAccess="true"`),
    /// monitors both process handle exit AND heartbeat liveness, and restores Explorer taskbars
    /// + non-persistent monitor work areas in <500ms if the main process crashes or freezes.
    #[derive(Parser, Debug)]
    #[command(name = "aurashell-watchdog")]
    struct Args {
        /// Executable path to launch via ShellExecuteExW (recommended: keeps Watchdog outside main process tree).
        #[arg(long)]
        launch: Option<PathBuf>,

        /// Arguments passed to the launched executable.
        #[arg(long, default_value = "")]
        args: String,

        /// Alternatively, attach to an already-running process ID.
        #[arg(long)]
        attach_pid: Option<u32>,

        /// Heartbeat file updated by the monitored process.
        #[arg(long)]
        heartbeat_file: Option<PathBuf>,

        /// Freeze timeout in milliseconds before Watchdog kills and recovers the desktop.
        #[arg(long, default_value_t = 3000)]
        freeze_timeout_ms: u64,

        /// Initial grace period in milliseconds before enforcing heartbeat checks.
        #[arg(long, default_value_t = 4000)]
        startup_grace_ms: u64,
    }

    fn to_wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn default_heartbeat_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("AuraShell").join("heartbeat.ts")
    }

    fn read_heartbeat_age_ms(path: &Path) -> Option<u64> {
        let raw = fs::read_to_string(path).ok()?;
        let ts_ms: u128 = raw.trim().parse().ok()?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis();
        Some(now_ms.saturating_sub(ts_ms) as u64)
    }

    fn launch_via_shellexecute(exe: &Path, args: &str) -> Result<HANDLE> {
        let exe_w = to_wide_null(exe.as_os_str());
        let args_w = to_wide_null(OsStr::new(args));

        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("open"),
            lpFile: PCWSTR(exe_w.as_ptr()),
            lpParameters: if args.is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(args_w.as_ptr())
            },
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };

        unsafe {
            ShellExecuteExW(&mut sei)
                .with_context(|| format!("ShellExecuteExW failed for {}", exe.display()))?;
        }

        if sei.hProcess.is_invalid() {
            bail!("ShellExecuteExW succeeded but did not return a process handle");
        }
        Ok(sei.hProcess)
    }

    fn recover_desktop_simple_state(reason: &str) {
        let started = Instant::now();
        warn!("Watchdog triggered desktop recovery (reason: {})", reason);

        let restored = set_explorer_taskbars_visible(true);
        info!("Restored {} Explorer taskbar window(s)", restored);

        let journal_path = StateJournal::default_path();
        match StateJournal::load_or_default(&journal_path) {
            Ok(mut journal) => {
                for rec in &journal.original_work_areas {
                    let rect = dto_to_rect(rec.original_work_area);
                    if let Err(e) = set_work_area_non_persistent(rect) {
                        error!("Failed to restore work area for {}: {e:#}", rec.device_name);
                    }
                }
                journal.mark_simple_state_recovered();
                if let Err(e) = journal.save_atomic(&journal_path) {
                    error!("Failed to update journal after recovery: {e:#}");
                }
            }
            Err(e) => error!("Failed to load journal during recovery: {e:#}"),
        }

        info!(
            "Desktop recovery completed in {} ms",
            started.elapsed().as_millis()
        );
    }

    pub fn run() -> Result<()> {
        tracing_subscriber::fmt()
            .with_env_filter("info")
            .with_target(false)
            .init();

        enable_per_monitor_dpi_v2();
        let args = Args::parse();
        let heartbeat_path = args.heartbeat_file.unwrap_or_else(default_heartbeat_path);

        let process_handle = if let Some(exe) = &args.launch {
            info!(
                "Launching {} via ShellExecuteExW (args='{}')",
                exe.display(),
                args.args
            );
            launch_via_shellexecute(exe, &args.args)?
        } else if let Some(pid) = args.attach_pid {
            info!("Attaching to PID {}", pid);
            unsafe {
                OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid)
                    .with_context(|| format!("OpenProcess failed for PID {}", pid))?
            }
        } else {
            bail!("Must specify either --launch <EXE> or --attach-pid <PID>");
        };

        let start = Instant::now();
        let grace = Duration::from_millis(args.startup_grace_ms);
        info!(
            "Watchdog active (heartbeat={}, freeze_timeout={}ms, grace={}ms)",
            heartbeat_path.display(),
            args.freeze_timeout_ms,
            args.startup_grace_ms
        );

        loop {
            let wait = unsafe { WaitForSingleObject(process_handle, 250) };
            if wait == WAIT_OBJECT_0 {
                recover_desktop_simple_state("monitored process exited");
                break;
            } else if wait != WAIT_TIMEOUT {
                recover_desktop_simple_state("WaitForSingleObject returned unexpected status");
                break;
            }

            if start.elapsed() >= grace {
                if let Some(age_ms) = read_heartbeat_age_ms(&heartbeat_path) {
                    if age_ms > args.freeze_timeout_ms {
                        error!(
                            "Heartbeat stale ({}ms > {}ms) — terminating frozen process!",
                            age_ms, args.freeze_timeout_ms
                        );
                        unsafe {
                            let _ = TerminateProcess(process_handle, 0xDEAD);
                        }
                        recover_desktop_simple_state("heartbeat freeze timeout");
                        break;
                    }
                }
            }
        }

        unsafe {
            let _ = CloseHandle(process_handle);
        }
        Ok(())
    }
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    win_impl::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("aurashell-watchdog targets Windows 11 x64.");
}
