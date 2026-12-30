#[cfg(windows)]
pub(super) fn now() -> u64 {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::Performance::{
        QueryPerformanceCounter, QueryPerformanceFrequency,
    };

    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    let mut count = 0;
    // SAFETY: count は書き込み可能な i64。Windows 11 x64 は QPC をサポートする。
    unsafe { QueryPerformanceCounter(&mut count) };
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut frequency = 0;
        // SAFETY: 出力は有効な i64 で、対象 OS では周波数は正の定数。
        unsafe { QueryPerformanceFrequency(&mut frequency) };
        frequency
    });
    (i128::from(count) * 10_000_000 / i128::from(frequency)) as u64
}

#[cfg(target_os = "linux")]
pub(super) fn now() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the output is writable and CLOCK_MONOTONIC is supported on both Linux targets.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    assert_eq!(
        rc,
        0,
        "CLOCK_MONOTONIC: {}",
        std::io::Error::last_os_error()
    );
    time.tv_sec as u64 * 10_000_000 + time.tv_nsec as u64 / 100
}
