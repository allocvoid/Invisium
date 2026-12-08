//! Local time for the history and downloads pages. The standard library has no time zones, so
//! the computer's current offset from UTC comes from one system call (`GetTimeZoneInformation`
//! on Windows); every time shown is moved by that offset. Where the call fails, or on other
//! systems for now, times are shown in UTC and the page says so. (The offset is today's: a
//! time from the other side of a daylight-saving change is shown one hour off.)

use crate::history::{day_label, time_label};

/// The computer's offset from UTC now, in minutes (east positive), if the system says.
pub fn utc_offset_minutes() -> Option<i32> {
    sys::offset_minutes().filter(|m| m.abs() <= 18 * 60)
}

/// How the times of a page are shown: moved by `offset` minutes, or UTC without one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    pub offset: Option<i32>,
}

impl Zone {
    /// The computer's zone now.
    pub fn here() -> Zone {
        Zone { offset: utc_offset_minutes() }
    }

    fn shift(&self, t: u64) -> u64 {
        let off = self.offset.unwrap_or(0) as i64 * 60;
        (t as i64).saturating_add(off).max(0) as u64
    }

    /// "2026-11-19" for `t` (seconds since 1970, UTC) in this zone.
    pub fn day(&self, t: u64) -> String {
        day_label(self.shift(t))
    }

    /// "14:05" for `t` in this zone.
    pub fn time(&self, t: u64) -> String {
        time_label(self.shift(t))
    }

    /// The sentence a page shows about its times.
    pub fn note(&self) -> String {
        match self.offset {
            Some(m) => {
                let sign = if m < 0 { '-' } else { '+' };
                format!("Days and times are this computer's local time (UTC{sign}{:02}:{:02}).", m.abs() / 60, m.abs() % 60)
            }
            None => "Days and times are UTC (this computer's time zone is not known).".to_string(),
        }
    }
}

#[cfg(windows)]
mod sys {
    /// `SYSTEMTIME`.
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime([u16; 8]);

    /// `TIME_ZONE_INFORMATION`.
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime,
        daylight_bias: i32,
    }

    const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetTimeZoneInformation(info: *mut TimeZoneInformation) -> u32;
    }

    pub(super) fn offset_minutes() -> Option<i32> {
        let mut info = TimeZoneInformation {
            bias: 0,
            standard_name: [0; 32],
            standard_date: SystemTime::default(),
            standard_bias: 0,
            daylight_name: [0; 32],
            daylight_date: SystemTime::default(),
            daylight_bias: 0,
        };
        // SAFETY: `info` is a valid, writable TIME_ZONE_INFORMATION for the whole call.
        let id = unsafe { GetTimeZoneInformation(&mut info) };
        if id == TIME_ZONE_ID_INVALID {
            return None;
        }
        // UTC = local + bias (minutes): the offset is minus the bias in force now
        let bias = info.bias.checked_add(if id == TIME_ZONE_ID_DAYLIGHT { info.daylight_bias } else { info.standard_bias })?;
        bias.checked_neg()
    }

    #[cfg(test)]
    #[test]
    fn the_structure_has_the_systems_size() {
        assert_eq!(std::mem::size_of::<TimeZoneInformation>(), 172);
    }
}

#[cfg(not(windows))]
mod sys {
    pub(super) fn offset_minutes() -> Option<i32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_move_by_the_offset_and_say_so() {
        // 2026-11-19 23:30 UTC
        let t = 1_795_131_000;
        let utc = Zone { offset: None };
        assert_eq!((utc.day(t), utc.time(t)), ("2026-11-19".to_string(), "23:30".to_string()));
        assert!(utc.note().contains("UTC (this computer's time zone is not known)"));
        let east = Zone { offset: Some(90) };
        assert_eq!((east.day(t), east.time(t)), ("2026-11-20".to_string(), "01:00".to_string()));
        assert!(east.note().contains("UTC+01:30"));
        let west = Zone { offset: Some(-300) };
        assert_eq!((west.day(t), west.time(t)), ("2026-11-19".to_string(), "18:30".to_string()));
        assert!(west.note().contains("UTC-05:00"));
        // no wrap below 1970
        assert_eq!(west.day(0), "1970-01-01");
    }

    #[test]
    fn the_system_offset_is_plausible() {
        if let Some(m) = utc_offset_minutes() {
            assert!(m.abs() <= 18 * 60 && m % 15 == 0, "{m}");
        }
        #[cfg(windows)]
        assert!(utc_offset_minutes().is_some(), "Windows answers");
    }
}
