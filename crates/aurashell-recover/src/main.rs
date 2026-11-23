#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use aurashell_core::StateJournal;
    use aurashell_win32::dpi::{dto_to_rect, enable_per_monitor_dpi_v2, enumerate_monitors};
    use aurashell_win32::taskbar::{set_explorer_taskbars_visible, set_work_area_non_persistent};
    use std::time::Instant;
    use tracing::{info, warn};

    tracing_subscriber::fmt()
        .with_env_filter("info")
        .with_target(false)
        .init();

    enable_per_monitor_dpi_v2();
    let started = Instant::now();
    info!("AuraShell Emergency Recovery (zero-COM, non-persistent)");

    let restored_bars = set_explorer_taskbars_visible(true);
    info!("Restored {} Explorer taskbar window(s)", restored_bars);

    let journal_path = StateJournal::default_path();
    let mut journal = StateJournal::load_or_default(&journal_path)?;

    if !journal.original_work_areas.is_empty() {
        for rec in &journal.original_work_areas {
            let rect = dto_to_rect(rec.original_work_area);
            match set_work_area_non_persistent(rect) {
                Ok(()) => info!(
                    "Restored work area for {} -> ({}, {}, {}, {})",
                    rec.device_name, rect.left, rect.top, rect.right, rect.bottom
                ),
                Err(e) => warn!("Failed to restore work area for {}: {e:#}", rec.device_name),
            }
        }
    } else {
        // No saved journal work areas: reset primary monitor work area to full monitor minus 48px safe default
        // only if needed, or simply report current monitor rects.
        let monitors = enumerate_monitors()?;
        info!(
            "No saved work areas in journal; detected {} monitor(s). Explorer taskbar is visible.",
            monitors.len()
        );
    }

    if journal.has_pending_com_rollback() {
        warn!(
            "Journal still contains {} virtual desktop(s) and {} pinned window(s). \
             Run `spike-03-spaces --recover-journal` or restart AuraShell to replay COM rollback.",
            journal.created_virtual_desktops.len(),
            journal.pinned_windows.len()
        );
    }

    journal.mark_simple_state_recovered();
    journal.save_atomic(&journal_path)?;

    info!(
        "Recovery finished in {} ms. If any shell state still looks off, restart explorer.exe.",
        started.elapsed().as_millis()
    );
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("aurashell-recover targets Windows 11 x64.");
}
