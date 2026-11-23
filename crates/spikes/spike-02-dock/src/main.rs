//! Phase 0 — Spike 2 (Highest Go/No-Go Visual Risk):
//! Compares two real Windows 11 Dock backdrop + magnification + click-through architectures:
//!   - `--route a` (Recommended): Single fixed-size window (never resized!),
//!     `Windows.UI.Composition` `CreateHostBackdropBrush` + compositor-driven
//!     `CompositionRoundedRectangleGeometry` capsule clip + 120Hz icon magnification +
//!     dynamic `WS_EX_TRANSPARENT` hit-tested click-through.
//!   - `--route b` (Control): Frameless window with `DWMWA_SYSTEMBACKDROP_TYPE` (Acrylic) +
//!     `WM_NCACTIVATE(TRUE)` activation spoof + HWND resize on hover to observe DWM lag.
//!
//! Also validates system transparency-disabled solid fallback and logs live process memory.

#[cfg(windows)]
mod win_impl {
    use anyhow::Result;
    use aurashell_win32::dpi::{enable_per_monitor_dpi_v2, enumerate_monitors};
    use aurashell_win32::memory::sample_current_process_memory;
    use aurashell_win32::taskbar::is_system_transparency_enabled;
    use clap::{Parser, ValueEnum};
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::time::Instant;
    use tracing::info;
    use windows::Foundation::Numerics::{Vector2, Vector3};
    use windows::System::DispatcherQueueController;
    use windows::UI::Color;
    use windows::UI::Composition::Desktop::DesktopWindowTarget;
    use windows::UI::Composition::{
        CompositionBrush, CompositionClip, CompositionGeometry,
        CompositionRoundedRectangleGeometry, Compositor, ContainerVisual, SpriteVisual,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_TRANSIENTWINDOW,
        DWMWCP_ROUND, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
    use windows::Win32::System::WinRT::{
        CreateDispatcherQueueController, DQTAT_COM_ASTA, DQTYPE_THREAD_CURRENT,
        DispatcherQueueOptions, RO_INIT_SINGLETHREADED, RoInitialize,
    };
    use windows::Win32::UI::Controls::MARGINS;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE,
        GetCursorPos, GetMessageW, GetWindowLongPtrW, GetWindowRect, HMENU, KillTimer, MSG,
        PostQuitMessage, RegisterClassExW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetTimer,
        SetWindowLongPtrW, SetWindowPos, TranslateMessage, WINDOW_EX_STYLE, WM_DESTROY, WM_KEYDOWN,
        WM_NCACTIVATE, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::{Interface, PCWSTR, w};

    const ANIM_TIMER_ID: usize = 10;
    const MEM_TIMER_ID: usize = 11;
    const ICON_COUNT: usize = 7;

    #[derive(Clone, Copy, Debug, ValueEnum, PartialEq, Eq)]
    enum Route {
        /// Single fixed-size window with Windows.UI.Composition HostBackdrop + animated clip.
        A,
        /// Control: DWM Acrylic + WM_NCACTIVATE(TRUE) + HWND resize on hover.
        B,
    }

    #[derive(Parser, Debug)]
    #[command(name = "spike-02-dock")]
    struct Args {
        /// Architecture route to benchmark (`a` = Composition HostBackdrop, `b` = DWM Acrylic).
        #[arg(long, value_enum, default_value_t = Route::A)]
        route: Route,

        /// Force opaque solid-color fallback (simulates Windows transparency off / battery saver).
        #[arg(long)]
        force_solid_fallback: bool,

        /// Auto-exit after N seconds (0 = run until ESC or Ctrl+C).
        #[arg(long, default_value_t = 0)]
        duration_secs: u64,
    }

    struct RouteAVisuals {
        _dq: DispatcherQueueController,
        _compositor: Compositor,
        _target: DesktopWindowTarget,
        _root: ContainerVisual,
        capsule_geo: CompositionRoundedRectangleGeometry,
        icons: Vec<SpriteVisual>,
        window_width: f32,
        window_height: f32,
        scale: f32,
        base_icon_size: f32,
        max_icon_size: f32,
        icon_gap: f32,
        capsule_pad_x: f32,
        capsule_height: f32,
        last_hit_rect: RECT,
        is_click_through: bool,
    }

    struct RouteBState {
        monitor_center_x: i32,
        bottom_y: i32,
        base_w: i32,
        hover_w: i32,
        height: i32,
        current_w: f32,
    }

    enum DockRuntime {
        RouteA(RouteAVisuals),
        RouteB(RouteBState),
    }

    struct AppContext {
        runtime: DockRuntime,
        started_at: Instant,
        duration_secs: u64,
        frame_count: u64,
        last_fps_log: Instant,
    }

    thread_local! {
        static APP_CTX: RefCell<Option<AppContext>> = const { RefCell::new(None) };
    }

    fn update_route_a(hwnd: HWND, state: &mut RouteAVisuals) {
        let mut cursor = POINT::default();
        let mut win_rect = RECT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
            let _ = GetWindowRect(hwnd, &mut win_rect);
        }

        let local_x = (cursor.x - win_rect.left) as f32;
        let local_y = (cursor.y - win_rect.top) as f32;

        // Check if cursor is inside the current interactive hit region (capsule + magnified icons).
        let in_interactive_zone = cursor.x >= state.last_hit_rect.left
            && cursor.x <= state.last_hit_rect.right
            && cursor.y >= state.last_hit_rect.top
            && cursor.y <= state.last_hit_rect.bottom;

        // Dynamically toggle WS_EX_TRANSPARENT so transparent envelope passes 100% of clicks through!
        let want_click_through = !in_interactive_zone;
        if want_click_through != state.is_click_through {
            unsafe {
                let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
                let next_ex = if want_click_through {
                    ex | WS_EX_TRANSPARENT
                } else {
                    WINDOW_EX_STYLE(ex.0 & !WS_EX_TRANSPARENT.0)
                };
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex.0 as isize);
            }
            state.is_click_through = want_click_through;
        }

        // Compute cosine magnification curve for all icons.
        let radius = 150.0 * state.scale;
        let hover_active = in_interactive_zone
            && local_y >= (state.window_height - state.capsule_height - 56.0 * state.scale)
            && local_y <= state.window_height;

        let mut sizes = [state.base_icon_size; ICON_COUNT];
        let approx_total_w =
            ICON_COUNT as f32 * state.base_icon_size + (ICON_COUNT - 1) as f32 * state.icon_gap;
        let approx_start_x = (state.window_width - approx_total_w) * 0.5;

        for (i, sz) in sizes.iter_mut().enumerate() {
            if hover_active {
                let approx_center_x = approx_start_x
                    + i as f32 * (state.base_icon_size + state.icon_gap)
                    + state.base_icon_size * 0.5;
                let dist = (local_x - approx_center_x).abs();
                if dist < radius {
                    let t = ((dist / radius) * std::f32::consts::PI).cos() * 0.5 + 0.5;
                    *sz = state.base_icon_size + (state.max_icon_size - state.base_icon_size) * t;
                }
            }
        }

        let total_icons_w: f32 =
            sizes.iter().sum::<f32>() + (ICON_COUNT - 1) as f32 * state.icon_gap;
        let capsule_w = total_icons_w + state.capsule_pad_x * 2.0;
        let capsule_x = (state.window_width - capsule_w) * 0.5;
        let bottom_margin = 10.0 * state.scale;
        let capsule_y = state.window_height - state.capsule_height - bottom_margin;

        // Animate capsule clip directly inside Windows.UI.Composition — ZERO HWND resize!
        let _ = state.capsule_geo.SetOffset(Vector2 {
            X: capsule_x,
            Y: capsule_y,
        });
        let _ = state.capsule_geo.SetSize(Vector2 {
            X: capsule_w,
            Y: state.capsule_height,
        });
        let _ = state.capsule_geo.SetCornerRadius(Vector2 {
            X: 20.0 * state.scale,
            Y: 20.0 * state.scale,
        });

        let mut cursor_x = capsule_x + state.capsule_pad_x;
        let icon_base_bottom = state.window_height - bottom_margin - 10.0 * state.scale;
        let mut min_icon_top = capsule_y;

        for (i, icon) in state.icons.iter().enumerate() {
            let sz = sizes[i];
            let icon_y = icon_base_bottom - sz;
            if icon_y < min_icon_top {
                min_icon_top = icon_y;
            }
            let _ = icon.SetSize(Vector2 { X: sz, Y: sz });
            let _ = icon.SetOffset(Vector3 {
                X: cursor_x,
                Y: icon_y,
                Z: 0.0,
            });
            cursor_x += sz + state.icon_gap;
        }

        // Update screen-space hit rect for next click-through evaluation.
        state.last_hit_rect = RECT {
            left: win_rect.left + capsule_x as i32 - 8,
            top: win_rect.top + min_icon_top as i32 - 8,
            right: win_rect.left + (capsule_x + capsule_w) as i32 + 8,
            bottom: win_rect.top + (capsule_y + state.capsule_height) as i32 + 8,
        };
    }

    fn update_route_b(hwnd: HWND, state: &mut RouteBState) {
        let mut cursor = POINT::default();
        let mut win_rect = RECT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
            let _ = GetWindowRect(hwnd, &mut win_rect);
        }
        let hovering = cursor.x >= win_rect.left
            && cursor.x <= win_rect.right
            && cursor.y >= win_rect.top
            && cursor.y <= win_rect.bottom;

        let target_w = if hovering {
            state.hover_w as f32
        } else {
            state.base_w as f32
        };
        state.current_w += (target_w - state.current_w) * 0.2;
        let w = state.current_w.round() as i32;
        let x = state.monitor_center_x - w / 2;
        let y = state.bottom_y - state.height - 10;

        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                x,
                y,
                w,
                state.height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    unsafe extern "system" fn dock_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_NCACTIVATE => {
                // Force DWM to paint Acrylic/Mica in active state even on WS_EX_NOACTIVATE windows.
                return DefWindowProcW(hwnd, WM_NCACTIVATE, WPARAM(1), lparam);
            }
            WM_TIMER => {
                APP_CTX.with(|cell| {
                    if let Some(ctx) = cell.borrow_mut().as_mut() {
                        if wparam.0 == ANIM_TIMER_ID {
                            ctx.frame_count += 1;
                            match &mut ctx.runtime {
                                DockRuntime::RouteA(st) => update_route_a(hwnd, st),
                                DockRuntime::RouteB(st) => update_route_b(hwnd, st),
                            }
                            if ctx.duration_secs > 0
                                && ctx.started_at.elapsed().as_secs() >= ctx.duration_secs
                            {
                                PostQuitMessage(0);
                            }
                        } else if wparam.0 == MEM_TIMER_ID {
                            let elapsed = ctx.last_fps_log.elapsed().as_secs_f64().max(0.001);
                            let fps = ctx.frame_count as f64 / elapsed;
                            ctx.frame_count = 0;
                            ctx.last_fps_log = Instant::now();
                            if let Ok(mem) = sample_current_process_memory() {
                                info!(
                                    "Metrics: cadence={:.1} Hz | WorkingSet={:.2} MB | PrivateCommit={:.2} MB",
                                    fps,
                                    mem.working_set_mb(),
                                    mem.private_commit_mb()
                                );
                            }
                        }
                    }
                });
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if wparam.0 == 0x1B {
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn setup_route_a(
        hwnd: HWND,
        width: f32,
        height: f32,
        scale: f32,
        use_backdrop: bool,
    ) -> Result<RouteAVisuals> {
        unsafe {
            let _ = RoInitialize(RO_INIT_SINGLETHREADED);
        }

        let dq = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_ASTA,
            })?
        };

        let compositor = Compositor::new()?;
        let interop: ICompositorDesktopInterop = compositor.cast()?;
        let target: DesktopWindowTarget = unsafe { interop.CreateDesktopWindowTarget(hwnd, true)? };

        let root = compositor.CreateContainerVisual()?;
        root.SetSize(Vector2 {
            X: width,
            Y: height,
        })?;
        target.SetRoot(&root)?;

        // Capsule container clipped by CompositionRoundedRectangleGeometry (animated without HWND resize!)
        let capsule_container = compositor.CreateContainerVisual()?;
        capsule_container.SetSize(Vector2 {
            X: width,
            Y: height,
        })?;

        let capsule_geo = compositor.CreateRoundedRectangleGeometry()?;
        let clip = compositor.CreateGeometricClip()?;
        clip.SetGeometry(&capsule_geo.cast::<CompositionGeometry>()?)?;
        capsule_container.SetClip(&clip.cast::<CompositionClip>()?)?;

        if use_backdrop {
            // Layer 1: Real Windows HostBackdropBrush sampling wallpaper & windows beneath the Dock!
            let backdrop_sprite = compositor.CreateSpriteVisual()?;
            backdrop_sprite.SetSize(Vector2 {
                X: width,
                Y: height,
            })?;
            let host_backdrop = compositor.CreateHostBackdropBrush()?;
            backdrop_sprite.SetBrush(&host_backdrop.cast::<CompositionBrush>()?)?;
            capsule_container
                .Children()?
                .InsertAtBottom(&backdrop_sprite)?;

            // Layer 2: Subtle dark macOS glass tint overlay
            let tint_sprite = compositor.CreateSpriteVisual()?;
            tint_sprite.SetSize(Vector2 {
                X: width,
                Y: height,
            })?;
            let tint_brush = compositor.CreateColorBrushWithColor(Color {
                A: 96,
                R: 28,
                G: 28,
                B: 34,
            })?;
            tint_sprite.SetBrush(&tint_brush.cast::<CompositionBrush>()?)?;
            capsule_container.Children()?.InsertAtTop(&tint_sprite)?;
        } else {
            // High-contrast solid fallback when Windows Transparency is OFF or Battery Saver active
            let solid_sprite = compositor.CreateSpriteVisual()?;
            solid_sprite.SetSize(Vector2 {
                X: width,
                Y: height,
            })?;
            let solid_brush = compositor.CreateColorBrushWithColor(Color {
                A: 245,
                R: 36,
                G: 36,
                B: 42,
            })?;
            solid_sprite.SetBrush(&solid_brush.cast::<CompositionBrush>()?)?;
            capsule_container.Children()?.InsertAtTop(&solid_sprite)?;
        }

        root.Children()?.InsertAtBottom(&capsule_container)?;

        // 7 rounded Dock icon tiles above the capsule (pop out cleanly beyond the capsule top edge!)
        let palette = [
            Color { A: 255, R: 46, G: 148, B: 255 },  // Finder-blue
            Color { A: 255, R: 68, G: 214, B: 112 },  // Messages-green
            Color { A: 255, R: 255, G: 92, B: 92 },   // Music-coral
            Color { A: 255, R: 255, G: 184, B: 46 },  // Notes-amber
            Color { A: 255, R: 168, G: 108, B: 255 }, // Dev-purple
            Color { A: 255, R: 70, G: 196, B: 224 },  // Browser-cyan
            Color { A: 255, R: 142, G: 142, B: 152 }, // Trash-slate
        ];

        let mut icons = Vec::with_capacity(ICON_COUNT);
        for color in palette {
            let icon = compositor.CreateSpriteVisual()?;
            let brush = compositor.CreateColorBrushWithColor(color)?;
            icon.SetBrush(&brush.cast::<CompositionBrush>()?)?;
            root.Children()?.InsertAtTop(&icon)?;
            icons.push(icon);
        }

        Ok(RouteAVisuals {
            _dq: dq,
            _compositor: compositor,
            _target: target,
            _root: root,
            capsule_geo,
            icons,
            window_width: width,
            window_height: height,
            scale,
            base_icon_size: 48.0 * scale,
            max_icon_size: 82.0 * scale,
            icon_gap: 12.0 * scale,
            capsule_pad_x: 16.0 * scale,
            capsule_height: 68.0 * scale,
            last_hit_rect: RECT::default(),
            is_click_through: false,
        })
    }

    pub fn run() -> Result<()> {
        tracing_subscriber::fmt()
            .with_env_filter("info")
            .with_target(false)
            .init();

        enable_per_monitor_dpi_v2();
        let args = Args::parse();

        let monitors = enumerate_monitors()?;
        let primary = monitors
            .iter()
            .find(|m| m.is_primary)
            .unwrap_or(&monitors[0]);
        let scale = primary.scale_factor();
        let transparency_on = is_system_transparency_enabled() && !args.force_solid_fallback;

        info!(
            "=== AuraShell Phase 0 — Spike 2: Dock Backdrop & Click-Through (route={:?}, scale={:.2}, transparency={}) ===",
            args.route, scale, transparency_on
        );

        let hinstance = unsafe { GetModuleHandleW(PCWSTR::null())? };
        let class_name = w!("AuraShellSpike02Dock");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(dock_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassExW(&wc);
        }

        let monitor_center_x = (primary.monitor_rect.left + primary.monitor_rect.right) / 2;
        let bottom_y = primary.monitor_rect.bottom;

        let (hwnd, runtime) = match args.route {
            Route::A => {
                let win_w = (920.0 * scale).round() as i32;
                let win_h = (150.0 * scale).round() as i32;
                let x = monitor_center_x - win_w / 2;
                let y = bottom_y - win_h;

                let hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_TOPMOST
                            | WS_EX_TOOLWINDOW
                            | WS_EX_NOACTIVATE
                            | WS_EX_NOREDIRECTIONBITMAP,
                        class_name,
                        w!("AuraShell Spike02 Dock (Route A - Composition)"),
                        WS_POPUP | WS_VISIBLE,
                        x,
                        y,
                        win_w,
                        win_h,
                        HWND::default(),
                        HMENU::default(),
                        hinstance.into(),
                        None,
                    )?
                };

                let mut state =
                    setup_route_a(hwnd, win_w as f32, win_h as f32, scale, transparency_on)?;
                update_route_a(hwnd, &mut state);
                info!(
                    "Route A active: fixed HWND ({}x{}), never resized. Hover icons to test magnification & click above capsule to verify 100% click-through.",
                    win_w, win_h
                );
                (hwnd, DockRuntime::RouteA(state))
            }
            Route::B => {
                let base_w = (460.0 * scale).round() as i32;
                let hover_w = (680.0 * scale).round() as i32;
                let h = (70.0 * scale).round() as i32;
                let x = monitor_center_x - base_w / 2;
                let y = bottom_y - h - 10;

                let hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                        class_name,
                        w!("AuraShell Spike02 Dock (Route B - DWM Acrylic)"),
                        WS_POPUP | WS_VISIBLE,
                        x,
                        y,
                        base_w,
                        h,
                        HWND::default(),
                        HMENU::default(),
                        hinstance.into(),
                        None,
                    )?
                };

                unsafe {
                    let margins = MARGINS {
                        cxLeftWidth: -1,
                        cxRightWidth: -1,
                        cyTopHeight: -1,
                        cyBottomHeight: -1,
                    };
                    let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

                    let dark: i32 = 1;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE,
                        &dark as *const _ as *const c_void,
                        size_of::<i32>() as u32,
                    );

                    if transparency_on {
                        let backdrop = DWMSBT_TRANSIENTWINDOW;
                        let _ = DwmSetWindowAttribute(
                            hwnd,
                            DWMWA_SYSTEMBACKDROP_TYPE,
                            &backdrop as *const _ as *const c_void,
                            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
                        );
                    }

                    let corner = DWMWCP_ROUND;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_WINDOW_CORNER_PREFERENCE,
                        &corner as *const _ as *const c_void,
                        size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
                    );

                    // Force non-client frame refresh
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER,
                    );
                }

                info!(
                    "Route B active: DWM Acrylic + WM_NCACTIVATE(TRUE). Hover dock to compare HWND resize backdrop lag against Route A."
                );
                (
                    hwnd,
                    DockRuntime::RouteB(RouteBState {
                        monitor_center_x,
                        bottom_y,
                        base_w,
                        hover_w,
                        height: h,
                        current_w: base_w as f32,
                    }),
                )
            }
        };

        APP_CTX.with(|cell| {
            *cell.borrow_mut() = Some(AppContext {
                runtime,
                started_at: Instant::now(),
                duration_secs: args.duration_secs,
                frame_count: 0,
                last_fps_log: Instant::now(),
            });
        });

        unsafe {
            SetTimer(hwnd, ANIM_TIMER_ID, 8, None);
            SetTimer(hwnd, MEM_TIMER_ID, 3000, None);
        }

        info!("Spike 2 running! Press Ctrl+C in terminal (or focus & press ESC) to exit.");
        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = KillTimer(hwnd, ANIM_TIMER_ID);
            let _ = KillTimer(hwnd, MEM_TIMER_ID);
            let _ = DestroyWindow(hwnd);
        }

        APP_CTX.with(|cell| {
            *cell.borrow_mut() = None;
        });

        Ok(())
    }
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    win_impl::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("spike-02-dock targets Windows 11 x64.");
}
