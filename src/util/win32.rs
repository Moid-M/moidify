//! Win32 counterparts of the Linux `/proc` + `statvfs` readers used by the
//! admin resource meters (compiled only on Windows; Linux builds use the
//! `#[cfg(unix)]` readers in `services::resources` directly).
//!
//! Units follow the Win32 APIs: CPU/uptime counters are 100 ns ticks
//! (`CLK_TCK`), memory and rss are bytes.

use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, GetSystemTimes,
};

/// Windows tick rate: FILETIME/`GetProcessTimes` count in 100 ns units
/// (Linux's `/proc` jiffies run at `SC_CLK_TCK` = 100/s).
pub const CLK_TCK: f64 = 10_000_000.0;

/// Seconds between 1601-01-01 (FILETIME epoch) and 1970-01-01 (UNIX epoch).
const FILETIME_UNIX_DELTA: f64 = 11_644_473_600.0;

fn ft_ticks(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

fn ft_unix_secs(ft: FILETIME) -> f64 {
    ft_ticks(ft) as f64 / CLK_TCK - FILETIME_UNIX_DELTA
}

/// Current UNIX timestamp in seconds (fractional).
pub fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Python `time.time()`-style system uptime from `GetTickCount64`.
pub fn uptime_secs() -> f64 {
    (unsafe { GetTickCount64() } as f64) / 1000.0
}

/// Python `_read_proc_stat_cpu()` equivalent: `(total, idle)` since boot in
/// 100 ns ticks. Kernel time already includes idle time, so
/// `total = kernel + user` still yields the correct busy ratio.
pub fn system_times() -> Option<(f64, f64)> {
    let (mut idle, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    Some((
        (ft_ticks(kernel) + ft_ticks(user)) as f64,
        ft_ticks(idle) as f64,
    ))
}

/// Python `psutil.virtual_memory()`: `(total, available)` physical bytes.
pub fn memory_status() -> Option<(u64, u64)> {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }
    Some((status.ullTotalPhys, status.ullAvailPhys))
}

/// Count of threads belonging to the current process (psutil `num_threads`):
/// a ToolHelp snapshot of all threads, filtered by owner pid.
fn thread_count() -> u64 {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut entry = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let pid = GetCurrentProcessId();
        let mut count = 0u64;
        if Thread32First(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32OwnerProcessID == pid {
                    count += 1;
                }
                if Thread32Next(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        count
    }
}

/// The current process counters that `read_proc_self_stat()` returns on Linux.
pub struct ProcessStats {
    /// Kernel + user time in 100 ns ticks.
    pub cpu_time: u64,
    /// Working set size in bytes.
    pub rss_bytes: u64,
    pub threads: u64,
    /// Process creation time as a UNIX timestamp (seconds).
    pub creation_unix: f64,
}

/// Python `psutil.Process(...)` counters via `GetProcessTimes` +
/// `GetProcessMemoryInfo` + a ToolHelp thread snapshot.
pub fn process_stats() -> Option<ProcessStats> {
    let handle = unsafe { GetCurrentProcess() };
    let (mut creation, mut exit, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }

    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    let rss = if unsafe { GetProcessMemoryInfo(handle, &mut counters, counters.cb) } != 0 {
        counters.WorkingSetSize as u64
    } else {
        0
    };

    Some(ProcessStats {
        cpu_time: ft_ticks(kernel) + ft_ticks(user),
        rss_bytes: rss,
        threads: thread_count(),
        creation_unix: ft_unix_secs(creation),
    })
}

/// Python `shutil.disk_usage(path)` → `(total, available_to_caller,
/// total_free)`. `available_to_caller` is the statvfs `f_bavail` equivalent
/// (what Python reports as `free`).
pub fn disk_usage(path: &Path) -> Option<(u64, u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok == 0 {
        return None;
    }
    Some((total, avail, free))
}

const VERSION_KEY: &[u16] = &[
    // "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion" + NUL (UTF-16)
    0x53, 0x4F, 0x46, 0x54, 0x57, 0x41, 0x52, 0x45, 0x5C, 0x4D, 0x69, 0x63, 0x72, 0x6F, 0x73, 0x6F,
    0x66, 0x74, 0x5C, 0x57, 0x69, 0x6E, 0x64, 0x6F, 0x77, 0x73, 0x20, 0x4E, 0x54, 0x5C, 0x43, 0x75,
    0x72, 0x72, 0x65, 0x6E, 0x74, 0x56, 0x65, 0x72, 0x73, 0x69, 0x6F, 0x6E, 0x00,
];

fn reg_dword(name: &[u16]) -> Option<u32> {
    let mut buf = [0u16; 4];
    let mut kind = 0u32;
    let mut size = 4u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            VERSION_KEY.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            &mut kind,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    Some(u32::from_ne_bytes([
        buf[0] as u8,
        buf[1] as u8,
        buf[2] as u8,
        buf[3] as u8,
    ]))
}

fn reg_sz(name: &[u16]) -> Option<String> {
    let mut buf = [0u16; 64];
    let mut kind = 0u32;
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            VERSION_KEY.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            &mut kind,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16(&buf[..len]).ok()
}

/// Python `platform.platform()` on Windows, e.g. `Windows-11-10.0.26200-SP0`.
///
/// The release comes from the registry: `GetVersionExW` reports a fake
/// version (6.2) to processes without a compatibility manifest. The marketing
/// name (10 vs 11) follows the build number, where Windows 11 starts at 22000.
pub fn windows_release() -> String {
    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let major = reg_dword(&utf16("CurrentMajorVersionNumber")).unwrap_or(10);
    let minor = reg_dword(&utf16("CurrentMinorVersionNumber")).unwrap_or(0);
    let build: u32 = reg_sz(&utf16("CurrentBuildNumber"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if build == 0 {
        return format!("Windows-{major}-unknown");
    }
    let marketing = if build >= 22000 { 11 } else { 10 };
    format!("Windows-{marketing}-{major}.{minor}.{build}-SP0")
}
