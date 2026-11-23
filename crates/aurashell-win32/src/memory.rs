use anyhow::{Context, Result};
use std::mem::{size_of, zeroed};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::GetCurrentProcess;

#[derive(Debug, Clone, Copy)]
pub struct MemorySample {
    pub working_set_bytes: usize,
    pub peak_working_set_bytes: usize,
    pub private_commit_bytes: usize,
}

impl MemorySample {
    pub fn working_set_mb(&self) -> f64 {
        self.working_set_bytes as f64 / (1024.0 * 1024.0)
    }

    pub fn private_commit_mb(&self) -> f64 {
        self.private_commit_bytes as f64 / (1024.0 * 1024.0)
    }
}

pub fn sample_current_process_memory() -> Result<MemorySample> {
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            pmc.cb,
        )
        .context("GetProcessMemoryInfo failed")?;

        Ok(MemorySample {
            working_set_bytes: pmc.WorkingSetSize,
            peak_working_set_bytes: pmc.PeakWorkingSetSize,
            private_commit_bytes: pmc.PrivateUsage,
        })
    }
}
