use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Snapshot of the current foreground application & system fullscreen signals.
///
/// Hard policy: for suspected game processes, callers MUST ONLY use
/// `PROCESS_QUERY_LIMITED_INFORMATION` to obtain `exe_name` / `exe_path`.
/// Never inspect memory, modules, UIA, or WGC on game processes.
#[derive(Debug, Clone)]
pub struct ForegroundSnapshot {
    pub hwnd: isize,
    pub pid: u32,
    pub exe_name: String,
    pub monitor_id: String,
    /// True if `exe_name` or path matches Windows `GameConfigStore` or known game launchers.
    pub in_game_config_store: bool,
    /// AppBar `ABN_FULLSCREENAPP` state.
    pub abn_fullscreen_active: bool,
    /// `SHQueryUserNotificationState == QUNS_RUNNING_D3D_FULL_SCREEN`.
    pub quns_d3d_fullscreen: bool,
    /// True if this window is managed by AuraShell Fullscreen Spaces (must be excluded!).
    pub is_aurashell_managed_space: bool,
    /// Whether the previously active game PID is still alive.
    pub active_game_pid_alive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameGuardConfig {
    /// Additional game executable names (lowercase, e.g. "valorant-win64-shipping.exe").
    pub game_allowlist: HashSet<String>,
    /// Executables excluded from generic fullscreen fallback (browsers, video players).
    pub non_game_exclusions: HashSet<String>,
    /// Delay before restoring overlays when Alt-Tabbing out while game process is still alive.
    pub alt_tab_hysteresis_ms: u64,
    /// If true, only hide overlays on the monitor hosting the game (secondary monitors stay active).
    pub hide_game_monitor_only: bool,
}

impl Default for GameGuardConfig {
    fn default() -> Self {
        let non_game_exclusions = [
            "chrome.exe",
            "msedge.exe",
            "firefox.exe",
            "brave.exe",
            "vivaldi.exe",
            "arc.exe",
            "mpv.exe",
            "vlc.exe",
            "potplayermini64.exe",
            "potplayermini.exe",
            "mpc-hc64.exe",
            "code.exe",
            "windowsterminal.exe",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        Self {
            game_allowlist: HashSet::new(),
            non_game_exclusions,
            alt_tab_hysteresis_ms: 1500,
            hide_game_monitor_only: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameGuardState {
    Inactive,
    Active {
        game_pid: u32,
        game_exe: String,
        game_monitor_id: String,
    },
    /// Player Alt-Tabbed to another app while the game process is still running.
    HysteresisCooldown {
        game_pid: u32,
        game_exe: String,
        game_monitor_id: String,
        since: Instant,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameGuardAction {
    NoChange,
    EnterGameMode {
        game_pid: u32,
        game_exe: String,
        /// `Some(monitor)` hides only that display; `None` hides all displays.
        target_monitor_only: Option<String>,
        unhook_ll_hooks: bool,
        unregister_global_hotkeys: bool,
        suspend_webviews: bool,
    },
    ExitGameMode {
        restore_overlays: bool,
        reinstall_ll_hooks: bool,
        reregister_global_hotkeys: bool,
        resume_webviews: bool,
    },
}

pub struct GameModeGuard {
    config: GameGuardConfig,
    state: GameGuardState,
}

impl GameModeGuard {
    pub fn new(config: GameGuardConfig) -> Self {
        Self {
            config,
            state: GameGuardState::Inactive,
        }
    }

    pub fn state(&self) -> &GameGuardState {
        &self.state
    }

    pub fn is_game_mode_active(&self) -> bool {
        !matches!(self.state, GameGuardState::Inactive)
    }

    /// Evaluates whether the current foreground snapshot represents a game
    /// (covering BOTH fullscreen AND windowed games via GameConfigStore/allowlist).
    pub fn is_foreground_game(&self, snap: &ForegroundSnapshot) -> bool {
        if snap.is_aurashell_managed_space {
            return false;
        }
        let exe_lower = snap.exe_name.to_ascii_lowercase();

        // Rule 1: Explicit allowlist or Windows GameConfigStore -> ALWAYS game mode,
        // even when windowed (Win11 Optimizations for Windowed Games uses Independent Flip).
        if self.config.game_allowlist.contains(&exe_lower) || snap.in_game_config_store {
            return true;
        }

        // Rule 2: Excluded non-game apps (browsers F11, video players) never trip fallback.
        if self.config.non_game_exclusions.contains(&exe_lower) {
            return false;
        }

        // Rule 3: Supplemental fullscreen signals for unlisted games.
        snap.abn_fullscreen_active || snap.quns_d3d_fullscreen
    }

    pub fn update(&mut self, snap: &ForegroundSnapshot, now: Instant) -> GameGuardAction {
        let fg_is_game = self.is_foreground_game(snap);
        let hysteresis = Duration::from_millis(self.config.alt_tab_hysteresis_ms);

        match self.state.clone() {
            GameGuardState::Inactive => {
                if fg_is_game {
                    self.state = GameGuardState::Active {
                        game_pid: snap.pid,
                        game_exe: snap.exe_name.clone(),
                        game_monitor_id: snap.monitor_id.clone(),
                    };
                    GameGuardAction::EnterGameMode {
                        game_pid: snap.pid,
                        game_exe: snap.exe_name.clone(),
                        target_monitor_only: if self.config.hide_game_monitor_only {
                            Some(snap.monitor_id.clone())
                        } else {
                            None
                        },
                        unhook_ll_hooks: true,
                        unregister_global_hotkeys: true,
                        suspend_webviews: true,
                    }
                } else {
                    GameGuardAction::NoChange
                }
            }

            GameGuardState::Active {
                game_pid,
                game_exe,
                game_monitor_id,
            } => {
                if fg_is_game {
                    // Still in a game (possibly switched monitor or child window).
                    if snap.pid != game_pid || snap.monitor_id != game_monitor_id {
                        self.state = GameGuardState::Active {
                            game_pid: snap.pid,
                            game_exe: snap.exe_name.clone(),
                            game_monitor_id: snap.monitor_id.clone(),
                        };
                    }
                    GameGuardAction::NoChange
                } else if !snap.active_game_pid_alive {
                    // Game process exited cleanly -> exit game mode immediately.
                    self.state = GameGuardState::Inactive;
                    GameGuardAction::ExitGameMode {
                        restore_overlays: true,
                        reinstall_ll_hooks: true,
                        reregister_global_hotkeys: true,
                        resume_webviews: true,
                    }
                } else {
                    // Game process still alive (e.g. Alt-Tab to Discord on secondary screen).
                    // Enter hysteresis cooldown to prevent rapid hook/WebView thrashing.
                    self.state = GameGuardState::HysteresisCooldown {
                        game_pid,
                        game_exe,
                        game_monitor_id,
                        since: now,
                    };
                    GameGuardAction::NoChange
                }
            }

            GameGuardState::HysteresisCooldown {
                game_pid,
                game_exe,
                game_monitor_id,
                since,
            } => {
                if fg_is_game {
                    // Returned to game before hysteresis expired -> stay in Active, zero thrashing!
                    self.state = GameGuardState::Active {
                        game_pid: snap.pid,
                        game_exe: snap.exe_name.clone(),
                        game_monitor_id: snap.monitor_id.clone(),
                    };
                    GameGuardAction::NoChange
                } else if !snap.active_game_pid_alive || now.duration_since(since) >= hysteresis {
                    self.state = GameGuardState::Inactive;
                    GameGuardAction::ExitGameMode {
                        restore_overlays: true,
                        reinstall_ll_hooks: true,
                        reregister_global_hotkeys: true,
                        resume_webviews: true,
                    }
                } else {
                    // Keep waiting during cooldown window.
                    let _ = (game_pid, game_exe, game_monitor_id);
                    GameGuardAction::NoChange
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_snap(exe: &str) -> ForegroundSnapshot {
        ForegroundSnapshot {
            hwnd: 1,
            pid: 100,
            exe_name: exe.to_string(),
            monitor_id: "DISPLAY1".to_string(),
            in_game_config_store: false,
            abn_fullscreen_active: false,
            quns_d3d_fullscreen: false,
            is_aurashell_managed_space: false,
            active_game_pid_alive: true,
        }
    }

    #[test]
    fn windowed_game_in_game_config_store_triggers_game_mode() {
        let mut guard = GameModeGuard::new(GameGuardConfig::default());
        let mut snap = base_snap("cs2.exe");
        snap.in_game_config_store = true;
        // Not fullscreen!
        snap.abn_fullscreen_active = false;
        snap.quns_d3d_fullscreen = false;

        let action = guard.update(&snap, Instant::now());
        assert!(matches!(action, GameGuardAction::EnterGameMode { .. }));
    }

    #[test]
    fn browser_f11_and_managed_space_do_not_trigger_game_mode() {
        let mut guard = GameModeGuard::new(GameGuardConfig::default());

        let mut chrome = base_snap("chrome.exe");
        chrome.abn_fullscreen_active = true;
        assert_eq!(
            guard.update(&chrome, Instant::now()),
            GameGuardAction::NoChange
        );

        let mut managed = base_snap("notepad.exe");
        managed.abn_fullscreen_active = true;
        managed.is_aurashell_managed_space = true;
        assert_eq!(
            guard.update(&managed, Instant::now()),
            GameGuardAction::NoChange
        );
    }

    #[test]
    fn multi_monitor_alt_tab_hysteresis_prevents_thrashing() {
        let mut guard = GameModeGuard::new(GameGuardConfig {
            alt_tab_hysteresis_ms: 1500,
            ..Default::default()
        });
        let t0 = Instant::now();

        let mut game = base_snap("valorant-win64-shipping.exe");
        game.in_game_config_store = true;
        assert!(matches!(
            guard.update(&game, t0),
            GameGuardAction::EnterGameMode { .. }
        ));

        // Alt-Tab to Discord while game is still running: stays in cooldown for <1500ms.
        let discord = base_snap("discord.exe");
        assert_eq!(
            guard.update(&discord, t0 + Duration::from_millis(200)),
            GameGuardAction::NoChange
        );
        assert_eq!(
            guard.update(&discord, t0 + Duration::from_millis(1000)),
            GameGuardAction::NoChange
        );

        // Return to game before 1500ms: never exited game mode!
        assert_eq!(
            guard.update(&game, t0 + Duration::from_millis(1200)),
            GameGuardAction::NoChange
        );
        assert!(matches!(guard.state(), GameGuardState::Active { .. }));

        // Now Alt-Tab for >1500ms: exits cleanly.
        assert_eq!(
            guard.update(&discord, t0 + Duration::from_millis(2000)),
            GameGuardAction::NoChange
        );
        assert!(matches!(
            guard.update(&discord, t0 + Duration::from_millis(3600)),
            GameGuardAction::ExitGameMode { .. }
        ));
    }
}
