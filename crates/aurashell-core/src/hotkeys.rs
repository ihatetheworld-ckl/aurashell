use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct HotkeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Hotkey {
    pub modifiers: HotkeyModifiers,
    /// Canonical uppercase key name, e.g. "SPACE", "F", "LEFT", "RIGHT", "TAB", "X".
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyConflict {
    NoModifier,
    ReservedByWindows { reason: &'static str },
    HighFrequencyEditingConflict { reason: &'static str },
}

/// Validates a user-configured hotkey against Windows 11 Shell reserved shortcuts
/// and high-frequency text-editing shortcuts that `RegisterHotKey` cannot detect alone.
pub fn validate_hotkey(hotkey: &Hotkey) -> Result<(), HotkeyConflict> {
    let m = hotkey.modifiers;
    let key = hotkey.key.to_ascii_uppercase();

    if !m.ctrl && !m.alt && !m.shift && !m.win {
        return Err(HotkeyConflict::NoModifier);
    }

    // Input method & keyboard layout switchers (critical for CJK users!).
    if m.win && !m.ctrl && !m.alt && key == "SPACE" {
        return Err(HotkeyConflict::ReservedByWindows {
            reason: "Win+Space / Win+Shift+Space is reserved by Windows for IME & keyboard layout switching",
        });
    }

    // Text editing word navigation — MUST NEVER hijack.
    if m.ctrl && !m.alt && !m.win && (key == "LEFT" || key == "RIGHT") {
        return Err(HotkeyConflict::HighFrequencyEditingConflict {
            reason: "Ctrl+Left/Right is standard text word navigation across Windows apps",
        });
    }

    // Windows 11 native Virtual Desktop & system shell shortcuts.
    if m.ctrl && m.win && !m.alt && !m.shift {
        match key.as_str() {
            "LEFT" | "RIGHT" => {
                return Err(HotkeyConflict::ReservedByWindows {
                    reason: "Ctrl+Win+Left/Right is Windows native virtual desktop switching",
                });
            }
            "D" | "F4" => {
                return Err(HotkeyConflict::ReservedByWindows {
                    reason: "Ctrl+Win+D / Ctrl+Win+F4 is native virtual desktop create/close",
                });
            }
            "F" => {
                return Err(HotkeyConflict::ReservedByWindows {
                    reason: "Ctrl+Win+F is reserved by Windows Shell",
                });
            }
            _ => {}
        }
    }

    // Single Win + common shell letters/keys.
    if m.win && !m.ctrl && !m.alt && !m.shift {
        match key.as_str() {
            "D" | "E" | "I" | "L" | "M" | "N" | "P" | "R" | "S" | "V" | "W" | "X" | "A" | "TAB" => {
                return Err(HotkeyConflict::ReservedByWindows {
                    reason: "Common Win+<Key> shell shortcut reserved by Windows Explorer",
                });
            }
            _ => {}
        }
    }

    // Alt+Space (system window menu / PowerToys Run) and Alt+Tab / Alt+F4.
    if m.alt && !m.ctrl && !m.win && !m.shift {
        match key.as_str() {
            "SPACE" => {
                return Err(HotkeyConflict::ReservedByWindows {
                    reason: "Alt+Space opens the standard Win32 window system menu (and PowerToys Run)",
                });
            }
            "TAB" | "F4" => {
                return Err(HotkeyConflict::ReservedByWindows {
                    reason: "Alt+Tab / Alt+F4 is core Windows window management",
                });
            }
            _ => {}
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_win_shift_space_and_ctrl_arrows() {
        let win_shift_space = Hotkey {
            modifiers: HotkeyModifiers {
                win: true,
                shift: true,
                ..Default::default()
            },
            key: "SPACE".into(),
        };
        assert!(matches!(
            validate_hotkey(&win_shift_space),
            Err(HotkeyConflict::ReservedByWindows { .. })
        ));

        let ctrl_left = Hotkey {
            modifiers: HotkeyModifiers {
                ctrl: true,
                ..Default::default()
            },
            key: "LEFT".into(),
        };
        assert!(matches!(
            validate_hotkey(&ctrl_left),
            Err(HotkeyConflict::HighFrequencyEditingConflict { .. })
        ));
    }

    #[test]
    fn allows_safe_custom_combinations() {
        let alt_ctrl_space = Hotkey {
            modifiers: HotkeyModifiers {
                ctrl: true,
                alt: true,
                ..Default::default()
            },
            key: "SPACE".into(),
        };
        assert!(validate_hotkey(&alt_ctrl_space).is_ok());

        let alt_win_f = Hotkey {
            modifiers: HotkeyModifiers {
                alt: true,
                win: true,
                ..Default::default()
            },
            key: "F".into(),
        };
        assert!(validate_hotkey(&alt_win_f).is_ok());
    }
}
