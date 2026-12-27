//! Available physical memory in bytes, sampled only on promotion attempts.

#[cfg(any(target_os = "linux", target_os = "android"))]
fn mem_available(info: &str) -> Option<u64> {
    let mut fields = info
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))?
        .split_whitespace();
    let kib = fields.next()?.parse::<u64>().ok()?;
    (fields.next()? == "kB").then_some(())?;
    kib.checked_mul(1024)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn available() -> Option<u64> {
    use std::fs::read_to_string;
    let host = mem_available(&read_to_string("/proc/meminfo").ok()?)?;
    // A container's /proc may report the whole host's RAM.
    if let Ok(limit) = read_to_string("/sys/fs/cgroup/memory.max")
        && limit.trim() != "max"
    {
        let limit = limit.trim().parse::<u64>().ok()?;
        let used = read_to_string("/sys/fs/cgroup/memory.current").ok()?;
        return Some(host.min(limit.saturating_sub(used.trim().parse().ok()?)));
    }
    Some(host)
}

#[cfg(windows)]
pub fn available() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut stats = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: stats is writable and its length matches the system structure.
    (unsafe { GlobalMemoryStatusEx(&mut stats) } != 0).then_some(stats.ullAvailPhys)
}

#[cfg(target_os = "macos")]
pub fn available() -> Option<u64> {
    // Retain one host port for the lifetime of the process.
    #[allow(deprecated)]
    static HOST: std::sync::LazyLock<libc::host_t> =
        std::sync::LazyLock::new(|| unsafe { libc::mach_host_self() });
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: the all-integer structure permits zero initialization. The
    // count specifies its capacity in Mach integer units, including on ARM.
    unsafe {
        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        if libc::host_statistics64(
            *HOST,
            libc::HOST_VM_INFO64,
            (&raw mut stats).cast(),
            &mut count,
        ) != libc::KERN_SUCCESS
        {
            return None;
        }
        let pages = u64::from(stats.free_count) + u64::from(stats.inactive_count);
        pages.checked_mul(libc::sysconf(libc::_SC_PAGESIZE).try_into().ok()?)
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
)))]
pub fn available() -> Option<u64> {
    None
}

#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
#[test]
fn reads_available_ram_without_counting_swap() {
    assert_eq!(
        mem_available("MemFree: 10 kB\nMemAvailable:  1024 kB\nSwapFree: 8192 kB"),
        Some(1 << 20)
    );
    assert_eq!(mem_available("MemTotal: 9999999 kB"), None);
    assert_eq!(mem_available("MemAvailable: invalid kB"), None);
}
