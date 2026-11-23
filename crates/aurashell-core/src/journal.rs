use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RectDto {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorWorkAreaRecord {
    pub device_name: String,
    pub monitor_rect: RectDto,
    pub original_work_area: RectDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualDesktopRecord {
    pub desktop_guid: String,
    pub managed_hwnd: isize,
    pub source_desktop_guid: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedWindowRecord {
    pub hwnd: isize,
    pub reason: String,
    pub pinned_at: DateTime<Utc>,
}

/// Persistent crash-recovery journal for all system mutations performed by AuraShell.
///
/// Split-responsibility recovery design:
/// - `aurashell-watchdog` (zero COM dependency) restores simple Win32 state:
///   `taskbar_hidden` and `original_work_areas`.
/// - Main process on next startup replays COM-dependent rollbacks:
///   `created_virtual_desktops` and `pinned_windows` (unpinning globally pinned windows).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StateJournal {
    pub schema_version: u32,
    pub updated_at: Option<DateTime<Utc>>,
    pub main_pid: Option<u32>,
    pub taskbar_hidden: bool,
    pub original_work_areas: Vec<MonitorWorkAreaRecord>,
    pub created_virtual_desktops: Vec<VirtualDesktopRecord>,
    pub pinned_windows: Vec<PinnedWindowRecord>,
}

impl StateJournal {
    pub const CURRENT_SCHEMA: u32 = 1;

    pub fn new() -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA,
            updated_at: Some(Utc::now()),
            ..Default::default()
        }
    }

    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("AuraShell").join("state-journal.json")
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::new());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read state journal at {}", path.display()))?;
        let parsed: Self = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse state journal at {}", path.display()))?;
        Ok(parsed)
    }

    /// Atomically persists the journal via temp file + rename so crashes never corrupt JSON.
    pub fn save_atomic(&mut self, path: &Path) -> Result<()> {
        self.schema_version = Self::CURRENT_SCHEMA;
        self.updated_at = Some(Utc::now());

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create journal directory {}", parent.display())
            })?;
        }

        let tmp_path = path.with_extension("json.tmp");
        let serialized = serde_json::to_string_pretty(self)?;
        fs::write(&tmp_path, serialized)
            .with_context(|| format!("failed to write temp journal {}", tmp_path.display()))?;

        // On Windows `fs::rename` fails if destination exists; remove destination first if needed.
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp_path, path)
            .with_context(|| format!("failed to finalize journal {}", path.display()))?;
        Ok(())
    }

    pub fn record_pinned_window(&mut self, hwnd: isize, reason: impl Into<String>) {
        if !self.pinned_windows.iter().any(|p| p.hwnd == hwnd) {
            self.pinned_windows.push(PinnedWindowRecord {
                hwnd,
                reason: reason.into(),
                pinned_at: Utc::now(),
            });
        }
    }

    pub fn remove_pinned_window(&mut self, hwnd: isize) {
        self.pinned_windows.retain(|p| p.hwnd != hwnd);
    }

    pub fn record_virtual_desktop(
        &mut self,
        desktop_guid: impl Into<String>,
        managed_hwnd: isize,
        source_desktop_guid: Option<String>,
    ) {
        let guid = desktop_guid.into();
        if !self
            .created_virtual_desktops
            .iter()
            .any(|d| d.desktop_guid == guid)
        {
            self.created_virtual_desktops.push(VirtualDesktopRecord {
                desktop_guid: guid,
                managed_hwnd,
                source_desktop_guid,
                created_at: Utc::now(),
            });
        }
    }

    pub fn remove_virtual_desktop(&mut self, desktop_guid: &str) {
        self.created_virtual_desktops
            .retain(|d| d.desktop_guid != desktop_guid);
    }

    /// Clears only simple Win32 fields after Watchdog completes recovery.
    pub fn mark_simple_state_recovered(&mut self) {
        self.taskbar_hidden = false;
        self.original_work_areas.clear();
        self.main_pid = None;
    }

    /// Returns true if COM-level state (virtual desktops / pinned windows) still needs replay.
    pub fn has_pending_com_rollback(&self) -> bool {
        !self.created_virtual_desktops.is_empty() || !self.pinned_windows.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_roundtrip_and_split_recovery() {
        let dir = std::env::temp_dir().join(format!("aurashell-test-{}", std::process::id()));
        let path = dir.join("journal.json");

        let mut j = StateJournal::new();
        j.main_pid = Some(1234);
        j.taskbar_hidden = true;
        j.original_work_areas.push(MonitorWorkAreaRecord {
            device_name: r"\\.\DISPLAY1".to_string(),
            monitor_rect: RectDto {
                left: 0,
                top: 0,
                right: 2560,
                bottom: 1440,
            },
            original_work_area: RectDto {
                left: 0,
                top: 0,
                right: 2560,
                bottom: 1392,
            },
        });
        j.record_pinned_window(0x1234, "fullscreen-space-secondary-monitor");
        j.record_virtual_desktop("{GUID-TEST-1}", 0x5678, Some("{GUID-ORIG}".into()));
        j.save_atomic(&path).unwrap();

        let mut loaded = StateJournal::load_or_default(&path).unwrap();
        assert!(loaded.taskbar_hidden);
        assert_eq!(loaded.original_work_areas.len(), 1);
        assert!(loaded.has_pending_com_rollback());

        // Watchdog recovers simple Win32 state only; COM records remain for main app replay.
        loaded.mark_simple_state_recovered();
        assert!(!loaded.taskbar_hidden);
        assert!(loaded.original_work_areas.is_empty());
        assert!(loaded.has_pending_com_rollback());

        let _ = fs::remove_dir_all(dir);
    }
}
