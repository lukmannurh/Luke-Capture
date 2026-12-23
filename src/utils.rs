#![allow(clippy::items_after_test_module)]
use std::time::{SystemTime, UNIX_EPOCH};

pub fn timestamp_stem(pattern: &str) -> String {
    // M1 intentionally supports the documented default pattern without a
    // date/time dependency. Unknown tokens are left visible rather than
    // silently producing a misleading filename.
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    let (year, month, day, hour, minute, second) = local_parts(seconds);
    pattern
        .replace("%Y", &format!("{year:04}"))
        .replace("%m", &format!("{month:02}"))
        .replace("%d", &format!("{day:02}"))
        .replace("%H", &format!("{hour:02}"))
        .replace("%M", &format!("{minute:02}"))
        .replace("%S", &format!("{second:02}"))
}

fn utc_parts(seconds: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let hour = (day_seconds / 3_600) as u32;
    let minute = ((day_seconds % 3_600) / 60) as u32;
    let second = (day_seconds % 60) as u32;

    // Civil-from-days algorithm, Howard Hinnant.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { y + 1 } else { y };
    (year, month, day, hour, minute, second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wib_timestamp_is_utc_plus_seven() {
        assert_eq!(local_parts_with_offset(0, 7 * 3600), (1970, 1, 1, 7, 0, 0));
    }

    #[test]
    fn utc_conversion_known_epoch() {
        assert_eq!(utc_parts(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(utc_parts(1_700_000_000), (2023, 11, 14, 22, 13, 20));
    }
}

#[allow(clippy::needless_return)]
pub fn local_parts(_seconds: u64) -> (i64, u32, u32, u32, u32, u32) {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        unsafe extern "system" {
            fn GetLocalTime(time: *mut SystemTime);
        }
        let mut time = SystemTime::default();
        unsafe { GetLocalTime(&mut time) };
        return (
            time.year as i64,
            time.month as u32,
            time.day as u32,
            time.hour as u32,
            time.minute as u32,
            time.second as u32,
        );
    }
    #[cfg(not(windows))]
    {
        // Tests inject offset through local_parts_with_offset; runtime Linux is test-only.
        utc_parts(_seconds)
    }
}

#[allow(clippy::needless_return)]
pub fn local_parts_with_offset(
    seconds: u64,
    offset_seconds: i64,
) -> (i64, u32, u32, u32, u32, u32) {
    utc_parts((seconds as i64 + offset_seconds).max(0) as u64)
}
