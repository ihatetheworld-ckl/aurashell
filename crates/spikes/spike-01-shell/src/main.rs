//! Phase 0 — Spike 1:
//! Taskbar hiding + non-persistent `SPI_SETWORKAREA` anti-overwrite guard +
//! `Shell_TrayWnd` tray proxy (`WM_COPYDATA` + `TaskbarCreated`) +
//! multi-monitor Per-Monitor DPI v2 AppBar + Watchdog heartbeat liveness.

#[cfg(windows)]
mod win_impl {
    use anyhow::Result;
    use aurashell_core::{MonitorWorkAreaRecord, StateJournal};
    use aurashell_win32::appbar::TopAppBarRegistration;
    use aurashell_win32::dpi::{
        DisplayMonitor, dto_to_rect, enable_per_monitor_dpi_v2, enumerate_monitors,
    };
    use aurashell_win32::taskbar::{
        find_explorer_primary_taskbar, set_explorer_taskbars_visible, set_work_area_non_persistent,
    };
    use aurashell_win32::tray_proxy::{TrayProxyWindow, show_native_tray_overflow_fallback};
    use clap::Parser;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use tracing::{info, warn};
    use windows::core::{PCWSTR, w};
    use windows::Win32::Foundation::{COLORREF, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Accessibility::{
        EVENT_OBJECT_SHOW, HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent, WINEVENT_OUTOFCONTEXT,
        WINEVENT_SKIPOWNPROCESS,
    };
    use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
        GetMessageW, GetWindowLongPtrW, HMENU, KillTimer, MSG, PostQuitMessage, RegisterClassExW,
        RegisterWindowMessageW, SPI_SETWORKAREA, SW_HIDE, SetTimer, SetWindowLongPtrW, ShowWindow,
        TranslateMessage, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_KEYDOWN, WM_PAINT,
        WM_SETTINGCHANGE, WM_TIMER, WM_USER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };

    const APPBAR_CALLBACK_MSG: u32 = WM_USER + 101;
    const HEARTBEAT_TIMER_ID: usize = 1;
    const FREEZE_TIMER_ID: usize = 2;

    static REAPPLYING_WORKAREA: AtomicBool = AtomicBool::new(false);
    static WORKAREA_REAPPLY_COUNT: AtomicU64 = AtomicU64::new(0);
    static TASKBAR_REHIDE_COUNT: AtomicU64 = AtomicU64::new(0);

    #[derive(Parser, Debug)]
    #[command(name = "spike-01-shell")]
    struct Args {
        /// Logical height of the top AppBar in pixels (scaled per monitor DPI).
        #[arg(long, default_value_t = 32)]
        topbar_height: i32,

        /// Keep native taskbar visible (dry-run mode to inspect monitors/DPI only).
        #[arg(long)]
        no_hide_taskbar: bool,

        /// Intentionally deadlock the main thread after N seconds to verify Watchdog freeze recovery.
        #[arg(long)]
        simulate_freeze_after_secs: Option<u64>,

        /// Run for N seconds then cleanly exit and restore everything (0 = run until ESC/Ctrl+C).
        #[arg(long, default_value_t = 0)]
        duration_secs: u64,
    }

    struct SpikeShellContext {
        topbar_height_logical: i32,
        hide_taskbar: bool,
        taskbar_created_msg: u32,
        heartbeat_path: PathBuf,
        started_at: Instant,
        duration_secs: u64,
        last_workarea_guard_at: Mutex<Instant>,
        monitors: Mutex<Vec<DisplayMonitor>>,
        appbars: Mutex<Vec<TopAppBarRegistration>>,
        tray_proxy: Mutex<Option<TrayProxyWindow>>,
        journal_path: PathBuf,
        journal: Mutex<StateJournal>,
    }

    fn default_heartbeat_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("AuraShell").join("heartbeat.ts")
    }

    fn write_heartbeat(path: &PathBuf) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(dur) = SystemTime::now().duration_since(UNIX_EPOCH) {
            let _ = fs::write(path, dur.as_millis().to_string());
        }
    }

    fn apply_reclaimed_workareas(monitors: &[DisplayMonitor], topbar_height_logical: i32) {
        if REAPPLYING_WORKAREA.swap(true, Ordering::SeqCst) {
            return;
        }
        for m in monitors {
            let top_px = ((topbar_height_logical as f32) * m.scale_factor()).round() as i32;
            let desired = RECT {
                left: m.monitor_rect.left,
                top: m.monitor_rect.top + top_px,
                right: m.monitor_rect.right,
                bottom: m.monitor_rect.bottom,
            };
            if let Err(e) = set_work_area_non_persistent(desired) {
                warn!("SPI_SETWORKAREA failed for {}: {e:#}", m.device_name);
            } else {
                let n = WORKAREA_REAPPLY_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                info!(
                    "WorkArea applied (#{}) on {} (DPI={}): ({},{},{},{})",
                    n, m.device_name, m.dpi_x, desired.left, desired.top, desired.right, desired.bottom
                );
            }
        }
        REAPPLYING_WORKAREA.store(false, Ordering::SeqCst);
    }

    unsafe extern "system" fn taskbar_show_event_proc(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        _id_object: i32,
        _id_child: i32,
        _thread_id: u32,
        _time: u32,
    ) {
        if event != EVENT_OBJECT_SHOW || hwnd.0.is_null() {
            return;
        }
        if let Some(real_tb) = find_explorer_primary_taskbar() {
            if real_tb == hwnd {
                let _ = ShowWindow(hwnd, SW_HIDE);
                let n = TASKBAR_REHIDE_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                info!("WinEventGuard: Explorer popped Shell_TrayWnd -> re-hid (#{})", n);
            }
        }
    }

    unsafe extern "system" fn topbar_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SpikeShellContext;

        if !ptr.is_null() {
            let ctx = &*ptr;

            if msg == ctx.taskbar_created_msg && ctx.taskbar_created_msg != 0 {
                info!("TopBar received TaskbarCreated (Explorer restarted)! Re-applying shell...");
                if let Ok(guard) = ctx.tray_proxy.lock() {
                    if let Some(proxy) = guard.as_ref() {
                        proxy.refresh_explorer_handle();
                    }
                }
                if ctx.hide_taskbar {
                    set_explorer_taskbars_visible(false);
                }
                if let Ok(monitors) = enumerate_monitors() {
                    if ctx.hide_taskbar {
                        apply_reclaimed_workareas(&monitors, ctx.topbar_height_logical);
                    }
                    if let Ok(mut m_guard) = ctx.monitors.lock() {
                        *m_guard = monitors;
                    }
                }
                return LRESULT(0);
            }

            match msg {
                WM_TIMER => {
                    if wparam.0 == HEARTBEAT_TIMER_ID {
                        write_heartbeat(&ctx.heartbeat_path);
                        if ctx.duration_secs > 0
                            && ctx.started_at.elapsed() >= Duration::from_secs(ctx.duration_secs)
                        {
                            info!("Duration elapsed ({}s); exiting cleanly.", ctx.duration_secs);
                            PostQuitMessage(0);
                        }
                    } else if wparam.0 == FREEZE_TIMER_ID {
                        warn!(
                            "SIMULATING DEADLOCK NOW! Heartbeat will stop; Watchdog should kill & recover in <3.5s."
                        );
                        loop {
                            std::thread::sleep(Duration::from_secs(60));
                        }
                    }
                    return LRESULT(0);
                }

                WM_SETTINGCHANGE => {
                    if wparam.0 as u32 == SPI_SETWORKAREA.0
                        && ctx.hide_taskbar
                        && !REAPPLYING_WORKAREA.load(Ordering::SeqCst)
                    {
                        let should_reapply = ctx
                            .last_workarea_guard_at
                            .lock()
                            .map(|mut last| {
                                if last.elapsed() >= Duration::from_millis(300) {
                                    *last = Instant::now();
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);

                        if should_reapply {
                            warn!("Detected external SPI_SETWORKAREA overwrite -> re-applying guard");
                            if let Ok(monitors) = ctx.monitors.lock() {
                                apply_reclaimed_workareas(&monitors, ctx.topbar_height_logical);
                            }
                        }
                    }
                }

                WM_DISPLAYCHANGE | WM_DPICHANGED => {
                    info!("Display/DPI changed -> refreshing monitor list & work areas");
                    if let Ok(monitors) = enumerate_monitors() {
                        if ctx.hide_taskbar {
                            apply_reclaimed_workareas(&monitors, ctx.topbar_height_logical);
                        }
                        if let Ok(mut m_guard) = ctx.monitors.lock() {
                            *m_guard = monitors;
                        }
                    }
                }

                APPBAR_CALLBACK_MSG => {
                    let notif = wparam.0 as u32;
                    if notif == ABN_FULLSCREENAPP {
                        let entering = lparam.0 != 0;
                        info!("AppBar received ABN_FULLSCREENAPP: entering={}", entering);
                    } else if notif == ABN_POSCHANGED {
                        info!("AppBar received ABN_POSCHANGED");
                    }
                    return LRESULT(0);
                }

                WM_KEYDOWN => {
                    // ESC exits cleanly; 'O' triggers native tray overflow fallback
                    if wparam.0 == 0x1B {
                        info!("ESC pressed -> exiting Spike 1 cleanly");
                        PostQuitMessage(0);
                        return LRESULT(0);
                    } else if wparam.0 == ('O' as usize) {
                        let shown = show_native_tray_overflow_fallback();
                        info!("Native tray overflow fallback triggered: shown={}", shown);
                        return LRESULT(0);
                    }
                }

                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    // Clean translucent-looking dark macOS-style bar placeholder for AppBar verification
                    let brush = CreateSolidBrush(COLORREF(0x0024201E));
                    FillRect(hdc, &ps.rcPaint, brush);
                    let _ = DeleteObject(brush);
                    let _ = EndPaint(hwnd, &ps);
                    return LRESULT(0);
                }

                WM_DESTROY => {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }

                _ => {}
            }
        }

        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub fn run() -> Result<()> {
        tracing_subscriber::fmt()
            .with_env_filter("info")
            .with_target(false)
            .init();

        enable_per_monitor_dpi_v2();
        let args = Args::parse();

        info!("=== AuraShell Phase 0 — Spike 1: Shell / AppBar / TrayProxy / Watchdog ===");
        let monitors = enumerate_monitors()?;
        for (i, m) in monitors.iter().enumerate() {
            info!(
                "Monitor #{}: {} primary={} DPI={} ({:.0}%) rect=({},{},{},{}) work=({},{},{},{})",
                i,
                m.device_name,
                m.is_primary,
                m.dpi_x,
                m.scale_factor() * 100.0,
                m.monitor_rect.left,
                m.monitor_rect.top,
                m.monitor_rect.right,
                m.monitor_rect.bottom,
                m.work_rect.left,
                m.work_rect.top,
                m.work_rect.right,
                m.work_rect.bottom
            );
        }

        let journal_path = StateJournal::default_path();
        let mut journal = StateJournal::load_or_default(&journal_path)?;
        journal.main_pid = Some(unsafe { GetCurrentProcessId() });
        journal.taskbar_hidden = !args.no_hide_taskbar;
        journal.original_work_areas = monitors
            .iter()
            .map(|m| MonitorWorkAreaRecord {
                device_name: m.device_name.clone(),
                monitor_rect: m.monitor_rect_dto(),
                original_work_area: m.work_rect_dto(),
            })
            .collect();
        journal.save_atomic(&journal_path)?;

        let tray_proxy = TrayProxyWindow::create()?;
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let heartbeat_path = default_heartbeat_path();
        write_heartbeat(&heartbeat_path);

        let ctx = Arc::new(SpikeShellContext {
            topbar_height_logical: args.topbar_height,
            hide_taskbar: !args.no_hide_taskbar,
            taskbar_created_msg,
            heartbeat_path,
            started_at: Instant::now(),
            duration_secs: args.duration_secs,
            last_workarea_guard_at: Mutex::new(Instant::now() - Duration::from_secs(10)),
            monitors: Mutex::new(monitors.clone()),
            appbars: Mutex::new(Vec::new()),
            tray_proxy: Mutex::new(Some(tray_proxy)),
            journal_path: journal_path.clone(),
            journal: Mutex::new(journal),
        });

        let hinstance = unsafe { GetModuleHandleW(PCWSTR::null())? };
        let class_name = w!("AuraShellSpike01TopBar");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(topbar_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassExW(&wc);
        }

        // Create one Top Bar AppBar window per monitor (mixed-DPI verified).
        let mut topbar_hwnds = Vec::new();
        for m in &monitors {
            let height_px = ((args.topbar_height as f32) * m.scale_factor()).round() as i32;
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class_name,
                    w!("AuraShell Spike01 TopBar"),
                    WS_POPUP | WS_VISIBLE,
                    m.monitor_rect.left,
                    m.monitor_rect.top,
                    m.monitor_rect.right - m.monitor_rect.left,
                    height_px,
                    HWND::default(),
                    HMENU::default(),
                    hinstance.into(),
                    None,
                )?
            };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Arc::as_ptr(&ctx) as isize);
            }
            let reg = TopAppBarRegistration::register(
                hwnd,
                APPBAR_CALLBACK_MSG,
                m.monitor_rect,
                height_px,
            )?;
            info!(
                "Registered AppBar on {} -> allocated=({},{},{},{})",
                m.device_name,
                reg.allocated_rect.left,
                reg.allocated_rect.top,
                reg.allocated_rect.right,
                reg.allocated_rect.bottom
            );
            ctx.appbars.lock().unwrap().push(reg);
            topbar_hwnds.push(hwnd);
        }

        // Hide Explorer taskbars & reclaim work area (non-persistent).
        let mut win_event_hook = HWINEVENTHOOK::default();
        if !args.no_hide_taskbar {
            let hidden = set_explorer_taskbars_visible(false);
            info!("Hidden {} Explorer taskbar window(s)", hidden);
            apply_reclaimed_workareas(&monitors, args.topbar_height);

            win_event_hook = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_SHOW,
                    EVENT_OBJECT_SHOW,
                    HMODULE::default(),
                    Some(taskbar_show_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
        }

        // Start heartbeat timer (500ms) on primary topbar window.
        let primary_hwnd = topbar_hwnds[0];
        unsafe {
            SetTimer(primary_hwnd, HEARTBEAT_TIMER_ID, 500, None);
            if let Some(freeze_secs) = args.simulate_freeze_after_secs {
                info!("Will simulate deadlock in {} seconds...", freeze_secs);
                SetTimer(primary_hwnd, FREEZE_TIMER_ID, (freeze_secs * 1000) as u32, None);
            }
        }

        info!("Spike 1 running! Focus TopBar and press 'O' for native tray overflow fallback, ESC or Ctrl+C to exit.");
        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Clean shutdown & restoration.
        info!("Shutting down Spike 1 and restoring native desktop state...");
        unsafe {
            let _ = KillTimer(primary_hwnd, HEARTBEAT_TIMER_ID);
            if !win_event_hook.0.is_null() {
                let _ = UnhookWinEvent(win_event_hook);
            }
        }

        if let Ok(mut bars) = ctx.appbars.lock() {
            for reg in bars.drain(..) {
                reg.unregister();
            }
        }
        for hwnd in topbar_hwnds {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        if let Ok(mut proxy) = ctx.tray_proxy.lock() {
            if let Some(p) = proxy.take() {
                if let Ok(st) = p.state.lock() {
                    info!(
                        "TrayProxy summary: forwarded_copydata={}, tracked_icons={}, explorer_restarts={}",
                        st.forwarded_copydata_count,
                        st.icons.len(),
                        st.explorer_restart_count
                    );
                }
            }
        }

        if !args.no_hide_taskbar {
            set_explorer_taskbars_visible(true);
            if let Ok(mut j) = ctx.journal.lock() {
                for rec in &j.original_work_areas {
                    let _ = set_work_area_non_persistent(dto_to_rect(rec.original_work_area));
                }
                j.mark_simple_state_recovered();
                let _ = j.save_atomic(&ctx.journal_path);
            }
        }

        info!(
            "Spike 1 exited cleanly. workarea_reapplies={}, taskbar_rehides={}",
            WORKAREA_REAPPLY_COUNT.load(Ordering::Relaxed),
            TASKBAR_REHIDE_COUNT.load(Ordering::Relaxed)
        );
        Ok(())
    }
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    win_impl::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("spike-01-shell targets Windows 11 x64.");
}
