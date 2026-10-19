//! Time base (docs/design/sensors.md section 15): the raw performance counter (QPC), consistent machine-wide
//! so that QPC stamps from other processes can be compared, and UTC from `GetSystemTimePreciseAsFileTime`.
//!
//! The `perfy_model::time::Clock` implementation over these functions is `perfy_collect::schedule::QpcClock`
//! (this crate depends on no other Perfy crate).

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;

/// 100 ns intervals between 1601-01-01 (FILETIME epoch) and 1970-01-01 (Unix epoch).
const FILETIME_UNIX_EPOCH: i64 = 116_444_736_000_000_000;

/// The current QPC reading, in ticks of [`qpc_frequency`].
pub fn qpc_now() -> u64 {
    let mut count = 0i64;
    // SAFETY: `count` is a valid out pointer for the duration of the call. On Windows XP and later the call
    // cannot fail (documented), so the BOOL result carries no information.
    unsafe { QueryPerformanceCounter(&mut count) };
    u64::try_from(count).unwrap_or(0)
}

/// QPC ticks per second; fixed at boot and the same in every process.
pub fn qpc_frequency() -> u64 {
    let mut frequency = 0i64;
    // SAFETY: `frequency` is a valid out pointer for the duration of the call; the call cannot fail on
    // Windows XP and later (documented).
    unsafe { QueryPerformanceFrequency(&mut frequency) };
    u64::try_from(frequency).unwrap_or(0)
}

/// The current UTC time in microseconds since the Unix epoch (precise system time, sub-microsecond).
pub fn utc_now_micros() -> i64 {
    let mut ft = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: `ft` is a valid out pointer for the duration of the call; the function has no failure mode.
    unsafe { GetSystemTimePreciseAsFileTime(&mut ft) };
    filetime_to_unix_micros(ft.dwHighDateTime, ft.dwLowDateTime)
}

/// Converts a FILETIME (100 ns intervals since 1601) to microseconds since the Unix epoch, rounding down.
pub fn filetime_to_unix_micros(high: u32, low: u32) -> i64 {
    let intervals = (u64::from(high) << 32) | u64::from(low);
    // FILETIME values above i64::MAX are invalid (the API documents them as such): saturate.
    let intervals = i64::try_from(intervals).unwrap_or(i64::MAX);
    intervals.saturating_sub(FILETIME_UNIX_EPOCH).div_euclid(10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn filetime_conversion_matches_the_unix_epoch_and_rounds_down() {
        let epoch = FILETIME_UNIX_EPOCH as u64;
        let split = |v: u64| ((v >> 32) as u32, v as u32);
        let (h, l) = split(epoch);
        assert_eq!(filetime_to_unix_micros(h, l), 0);
        let (h, l) = split(epoch + 15);
        assert_eq!(filetime_to_unix_micros(h, l), 1);
        let (h, l) = split(epoch - 1);
        assert_eq!(
            filetime_to_unix_micros(h, l),
            -1,
            "before the epoch rounds down"
        );
        assert_eq!(filetime_to_unix_micros(0, 0), -11_644_473_600_000_000);
        assert_eq!(
            filetime_to_unix_micros(u32::MAX, u32::MAX),
            (i64::MAX - FILETIME_UNIX_EPOCH) / 10
        );
    }

    #[test]
    fn os_qpc_is_monotonic() {
        let mut last = qpc_now();
        for _ in 0..10_000 {
            let now = qpc_now();
            assert!(now >= last, "{now} < {last}");
            last = now;
        }
        assert!(last > 0);
    }

    #[test]
    fn os_qpc_frequency_is_constant_and_plausible() {
        let f = qpc_frequency();
        assert!((1_000_000..=10_000_000_000).contains(&f), "{f}");
        for _ in 0..100 {
            assert_eq!(qpc_frequency(), f);
        }
    }

    #[test]
    fn os_utc_is_close_to_the_standard_library_clock() {
        let std_us = |t: SystemTime| {
            i64::try_from(
                t.duration_since(UNIX_EPOCH)
                    .expect("after 1970")
                    .as_micros(),
            )
            .expect("fits")
        };
        let before = std_us(SystemTime::now());
        let ours = utc_now_micros();
        let after = std_us(SystemTime::now());
        // Both read the same system time; allow 1 ms for rounding and scheduling.
        assert!(
            ours >= before - 1_000 && ours <= after + 1_000,
            "{before} {ours} {after}"
        );
    }

    #[test]
    fn os_qpc_advances_with_real_time() {
        let f = qpc_frequency();
        let start = qpc_now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let elapsed_us = (qpc_now() - start) as u128 * 1_000_000 / u128::from(f);
        assert!((19_000..1_000_000).contains(&elapsed_us), "{elapsed_us}");
    }
}
