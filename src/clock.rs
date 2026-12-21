//! Portable monotonic and wall-clock time helpers for native and `wasm32`.

use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy)]
pub struct Instant(std::time::Instant);

#[cfg(not(target_arch = "wasm32"))]
impl Instant {
    pub fn now() -> Self {
        Self(std::time::Instant::now())
    }

    pub fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm_clock {
    use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

    static NOW_MS_BITS: AtomicU64 = AtomicU64::new(0);
    static UNIX_SECS: AtomicU64 = AtomicU64::new(0);
    static TZ_OFFSET_MIN: AtomicI32 = AtomicI32::new(0);

    pub fn set(now_ms: f64, unix_secs: u64, tz_offset_min: i32) {
        let clamped = if now_ms.is_finite() && now_ms >= 0.0 {
            now_ms
        } else {
            0.0
        };
        NOW_MS_BITS.store(clamped.to_bits(), Ordering::Relaxed);
        UNIX_SECS.store(unix_secs, Ordering::Relaxed);
        TZ_OFFSET_MIN.store(tz_offset_min, Ordering::Relaxed);
    }

    pub fn now_ms() -> f64 {
        f64::from_bits(NOW_MS_BITS.load(Ordering::Relaxed))
    }

    pub fn unix_secs() -> u64 {
        UNIX_SECS.load(Ordering::Relaxed)
    }

    pub fn tz_offset_min() -> i32 {
        TZ_OFFSET_MIN.load(Ordering::Relaxed)
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug, Clone, Copy)]
pub struct Instant(f64);

#[cfg(target_arch = "wasm32")]
impl Instant {
    pub fn now() -> Self {
        Self(wasm_clock::now_ms())
    }

    pub fn elapsed(&self) -> Duration {
        let delta = (wasm_clock::now_ms() - self.0).max(0.0);
        Duration::from_secs_f64(delta / 1000.0)
    }
}

/// Updates the monotonic and wall clocks on `wasm32`. No-op on native targets.
pub fn set_host_clock(now_ms: f64, unix_secs: u64, tz_offset_min: i32) {
    #[cfg(target_arch = "wasm32")]
    wasm_clock::set(now_ms, unix_secs, tz_offset_min);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (now_ms, unix_secs, tz_offset_min);
}

pub fn unix_secs() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }
    #[cfg(target_arch = "wasm32")]
    {
        wasm_clock::unix_secs()
    }
}

/// Returns `(year, month, day, hour, minute, second)` in local time (or UTC on native).
pub fn calendar_now() -> (i64, i64, i64, i64, i64, i64) {
    #[cfg(target_arch = "wasm32")]
    let offset_secs = i64::from(wasm_clock::tz_offset_min()) * 60;
    #[cfg(not(target_arch = "wasm32"))]
    let offset_secs = 0i64;

    let secs = (unix_secs() as i64).saturating_add(offset_secs);
    civil_from_unix_secs(secs)
}

/// Howard Hinnant's civil-from-days algorithm.
pub fn civil_from_unix_secs(secs: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m, d, hour, minute, second)
}

#[cfg(test)]
mod tests {
    use super::civil_from_unix_secs;

    #[test]
    fn civil_date_matches_known_timestamps() {
        assert_eq!(civil_from_unix_secs(0), (1970, 1, 1, 0, 0, 0));
        // 2026-12-20 12:34:56 UTC
        assert_eq!(civil_from_unix_secs(1_797_770_096), (2026, 12, 20, 12, 34, 56));
    }
}
