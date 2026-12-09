use anyhow::{Result, ensure};
use serde_json::{Value, json};

#[cfg(unix)]
pub fn hostname() -> Result<String> {
    let mut bytes = [0u8; 256];
    ensure!(
        unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } == 0,
        "cannot read device name: {}",
        std::io::Error::last_os_error()
    );
    let n = bytes.iter().position(|&v| v == 0).unwrap_or(bytes.len());
    Ok(String::from_utf8_lossy(&bytes[..n]).into_owned())
}

#[cfg(windows)]
pub fn hostname() -> Result<String> {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsHostname, GetComputerNameExW,
    };
    let mut buf = [0u16; 256];
    let mut size = buf.len() as u32;
    ensure!(
        unsafe { GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut size) } != 0,
        "cannot read device name: {}",
        std::io::Error::last_os_error()
    );
    Ok(String::from_utf16_lossy(&buf[..size as usize]))
}

struct Metrics {
    system: &'static str,
    total: u64,
    free: u64,
    uptime: f64,
    load: Option<f64>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn load_average() -> Option<f64> {
    let mut value = 0.;
    (unsafe { libc::getloadavg(&mut value, 1) } == 1).then_some(value)
}

#[cfg(target_os = "linux")]
fn sample() -> Result<Metrics> {
    use anyhow::Context;
    let info = std::fs::read_to_string("/proc/meminfo")?;
    let bytes = |key: &str| -> Option<u64> {
        let line = info.lines().find_map(|l| l.strip_prefix(key))?;
        line.split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    let uptime = std::fs::read_to_string("/proc/uptime")?;
    Ok(Metrics {
        system: "linux",
        total: bytes("MemTotal:").context("missing total memory")?,
        free: bytes("MemAvailable:")
            .or_else(|| bytes("MemFree:"))
            .context("missing available memory")?,
        uptime: uptime
            .split_whitespace()
            .next()
            .context("missing uptime")?
            .parse()?,
        load: load_average(),
    })
}

#[cfg(target_os = "macos")]
fn sample() -> Result<Metrics> {
    use std::{
        ffi::CStr,
        mem::{MaybeUninit, size_of},
        sync::OnceLock,
        time::{SystemTime, UNIX_EPOCH},
    };
    // The caller supplies the kernel's result type for each named, read-only sysctl.
    unsafe fn sysctl<T>(name: &CStr) -> Result<T> {
        let mut result = MaybeUninit::<T>::uninit();
        let mut n = size_of::<T>();
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                result.as_mut_ptr().cast(),
                &mut n,
                std::ptr::null_mut(),
                0,
            )
        };
        ensure!(
            status == 0 && n == size_of::<T>(),
            "could not read {name:?}"
        );
        Ok(unsafe { result.assume_init() })
    }
    static HOST: OnceLock<libc::host_t> = OnceLock::new();
    #[expect(
        deprecated,
        reason = "use the existing libc binding for the Darwin host port"
    )]
    let host = *HOST.get_or_init(|| unsafe { libc::mach_host_self() });
    let mut vm = MaybeUninit::<libc::vm_statistics64>::uninit();
    let mut n = libc::HOST_VM_INFO64_COUNT;
    let status = unsafe {
        libc::host_statistics64(host, libc::HOST_VM_INFO64, vm.as_mut_ptr().cast(), &mut n)
    };
    ensure!(
        status == libc::KERN_SUCCESS && n == libc::HOST_VM_INFO64_COUNT,
        "cannot read system page counts"
    );
    let vm = unsafe { vm.assume_init() };
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    ensure!(page_size > 0, "cannot read system page size");
    let boot: libc::timeval = unsafe { sysctl(c"kern.boottime")? };
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
    Ok(Metrics {
        system: "darwin",
        total: unsafe { sysctl::<u64>(c"hw.memsize")? },
        free: (u64::from(vm.free_count) + u64::from(vm.inactive_count)) * page_size as u64,
        uptime: now - (boot.tv_sec as f64 + boot.tv_usec as f64 / 1e6),
        load: load_average(),
    })
}

#[cfg(windows)]
fn sample() -> Result<Metrics> {
    use windows_sys::Win32::System::SystemInformation::{
        GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    ensure!(
        unsafe { GlobalMemoryStatusEx(&mut mem) } != 0,
        "cannot read physical memory"
    );
    Ok(Metrics {
        system: "win32",
        total: mem.ullTotalPhys,
        free: mem.ullAvailPhys,
        uptime: unsafe { GetTickCount64() } as f64 / 1000.,
        load: None,
    })
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn sample() -> Result<Metrics> {
    anyhow::bail!("device metrics are unavailable on this operating system")
}

pub fn metrics() -> Result<Value> {
    let m = sample()?;
    Ok(
        json!({"system":m.system,"cpu_count":std::thread::available_parallelism()?.get(),
        "load_1m":m.load,"memory_total_bytes":m.total,"memory_free_bytes":m.free,"uptime_seconds":m.uptime}),
    )
}
