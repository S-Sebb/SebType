//! Wall-clock helpers and timestamp sanity bounds shared across engine user stores.
//!
//! NOTE: [`now_unix_sec`] honors `SEBTYPE_FIXED_NOW` (non-negative Unix seconds) for deterministic
//! benchmarks/tests, and intentionally NEVER reads `SEBTYPE_PINYIN_FIXED_TIME` so parallel Pinyin
//! calendar/store tests remain isolated and deterministic.
//!
//! Apache-2.0, SebType.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Injectable Unix-seconds clock callback for deterministic store testing.
pub type StoreClock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Earliest accepted learned-entry timestamp: `2020-01-01T00:00:00Z`.
pub const EARLIEST_VALID_TIMESTAMP: i64 = 1_577_836_800;

/// Maximum tolerated clock skew into the future (+1 day); timestamps past this are rejected/clamped.
pub const MAX_FUTURE_SKEW_SECS: i64 = 86_400;

/// Returns the current system wall-clock time in Unix seconds (0 if before the epoch).
pub fn system_now_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Returns Unix seconds, honoring `SEBTYPE_FIXED_NOW` when set to a non-negative `i64`.
///
/// Intentionally does not inspect `SEBTYPE_PINYIN_FIXED_TIME`.
pub fn now_unix_sec() -> i64 {
    if let Ok(v) = std::env::var("SEBTYPE_FIXED_NOW") {
        if let Ok(t) = v.parse::<i64>() {
            if t >= 0 {
                return t;
            }
        }
    }
    system_now_sec()
}

/// Resolves the current store timestamp in Unix seconds using `clock` when provided, otherwise
/// [`now_unix_sec`].
pub fn now_sec(clock: Option<&StoreClock>) -> i64 {
    if let Some(clk) = clock {
        clk()
    } else {
        now_unix_sec()
    }
}

/// Maximum valid timestamp given `now` (`now.saturating_add(MAX_FUTURE_SKEW_SECS)`).
#[inline]
pub fn max_valid_timestamp(now: i64) -> i64 {
    now.saturating_add(MAX_FUTURE_SKEW_SECS)
}

/// Returns `true` if `ts` falls in `[EARLIEST_VALID_TIMESTAMP, now + MAX_FUTURE_SKEW_SECS]`.
#[inline]
pub fn is_valid_timestamp(ts: i64, now: i64) -> bool {
    ts >= EARLIEST_VALID_TIMESTAMP && ts <= max_valid_timestamp(now)
}

/// Clamps `ts` so it never exceeds `now + MAX_FUTURE_SKEW_SECS`.
#[inline]
pub fn clamp_timestamp(ts: i64, now: i64) -> i64 {
    ts.min(max_valid_timestamp(now))
}
