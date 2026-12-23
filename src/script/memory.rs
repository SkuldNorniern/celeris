//! The memory a page may use, read from the operating system.
//!
//! Liora does not free garbage yet, so a page that keeps allocating grows the process without
//! bound, and the engine's own byte count does not see all of it. The watchdog therefore reads
//! the process's private (committed) bytes and stops the page's scripts once they pass the limit.
//! Only one process is measured, so every page of one browser shares the budget.

use std::sync::OnceLock;

/// The limit when nothing else is configured: 4 GB.
const DEFAULT_LIMIT: u64 = 4 << 30;

/// The page memory limit: `CELERIS_MEMORY_LIMIT_MB` when set to a positive number, else 4 GB or half
/// of the physical memory available at first use, whichever is less.
pub fn default_limit() -> u64 {
    static LIMIT: OnceLock<u64> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        if let Some(mb) = std::env::var("CELERIS_MEMORY_LIMIT_MB").ok().and_then(|s| s.trim().parse::<u64>().ok()).filter(|mb| *mb > 0) {
            return mb << 20;
        }
        match available_physical_bytes() {
            Some(available) => DEFAULT_LIMIT.min(available / 2),
            None => DEFAULT_LIMIT,
        }
    })
}

/// The bytes this process has committed (private memory), when the platform reports them.
pub fn private_bytes() -> Option<u64> {
    sys::private_bytes()
}

/// The physical memory that is free now, when the platform reports it.
pub fn available_physical_bytes() -> Option<u64> {
    sys::available_physical_bytes()
}

#[cfg(windows)]
mod sys {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
        PrivateUsage: usize,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct MemoryStatusEx {
        dwLength: u32,
        dwMemoryLoad: u32,
        ullTotalPhys: u64,
        ullAvailPhys: u64,
        ullTotalPageFile: u64,
        ullAvailPageFile: u64,
        ullTotalVirtual: u64,
        ullAvailVirtual: u64,
        ullAvailExtendedVirtual: u64,
    }

    #[allow(non_snake_case)]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut ProcessMemoryCountersEx, cb: u32) -> i32;
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }

    pub fn private_bytes() -> Option<u64> {
        let mut counters = ProcessMemoryCountersEx {
            cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
            PageFaultCount: 0,
            PeakWorkingSetSize: 0,
            WorkingSetSize: 0,
            QuotaPeakPagedPoolUsage: 0,
            QuotaPagedPoolUsage: 0,
            QuotaPeakNonPagedPoolUsage: 0,
            QuotaNonPagedPoolUsage: 0,
            PagefileUsage: 0,
            PeakPagefileUsage: 0,
            PrivateUsage: 0,
        };
        // SAFETY: the buffer is a valid, initialised ProcessMemoryCountersEx whose size is passed in `cb`.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
        (ok != 0).then_some(counters.PrivateUsage as u64)
    }

    pub fn available_physical_bytes() -> Option<u64> {
        let mut status = MemoryStatusEx {
            dwLength: std::mem::size_of::<MemoryStatusEx>() as u32,
            dwMemoryLoad: 0,
            ullTotalPhys: 0,
            ullAvailPhys: 0,
            ullTotalPageFile: 0,
            ullAvailPageFile: 0,
            ullTotalVirtual: 0,
            ullAvailVirtual: 0,
            ullAvailExtendedVirtual: 0,
        };
        // SAFETY: the buffer is a valid MEMORYSTATUSEX with `dwLength` set to its size.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        (ok != 0).then_some(status.ullAvailPhys)
    }
}

#[cfg(not(windows))]
mod sys {
    /// Resident bytes from /proc (Linux); other platforms report nothing, and no limit applies.
    pub fn private_bytes() -> Option<u64> {
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let resident: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        Some(resident * 4096)
    }

    pub fn available_physical_bytes() -> Option<u64> {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = info.lines().find(|l| l.starts_with("MemAvailable:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_process_reports_its_memory_and_a_limit() {
        assert!(super::private_bytes().is_some_and(|bytes| bytes > 0));
        assert!(super::default_limit() >= 64 << 20);
    }
}
