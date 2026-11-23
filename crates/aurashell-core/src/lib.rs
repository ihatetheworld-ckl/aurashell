pub mod game_guard;
pub mod hotkeys;
pub mod journal;

pub use game_guard::{
    ForegroundSnapshot, GameGuardAction, GameGuardConfig, GameGuardState, GameModeGuard,
};
pub use hotkeys::{Hotkey, HotkeyConflict, HotkeyModifiers, validate_hotkey};
pub use journal::{
    MonitorWorkAreaRecord, PinnedWindowRecord, RectDto, StateJournal, VirtualDesktopRecord,
};
