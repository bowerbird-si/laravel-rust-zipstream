use std::time::{SystemTime, UNIX_EPOCH};

use crate::{ZipStreamError, error::invalid};

/// The two fields produced by PHP's `Time::dateTimeToDosTime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DosDateTime {
    /// Packed hours, minutes, and two-second intervals.
    pub dos_time: u16,
    /// Packed year, month, and day.
    pub dos_date: u16,
}

/// A UTC timestamp for PHP's `lastModificationDateTime` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipTimestamp(i64);

const SECONDS_PER_DAY: i64 = 86_400;
const DAYS_AT_UNIX_EPOCH: i64 = 719_162;

fn leap(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 => 28 + u8::from(leap(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_before_year(year: u16) -> i64 {
    let previous = i64::from(year) - 1;
    365 * previous + previous / 4 - previous / 100 + previous / 400
}

impl ZipTimestamp {
    /// Creates a UTC timestamp from Unix seconds, like PHP's `DateTimeImmutable('@…')`.
    pub const fn from_unix_timestamp(seconds: i64) -> Self {
        Self(seconds)
    }

    /// Creates a UTC timestamp from Gregorian fields, like PHP's `DateTimeImmutable`.
    pub fn from_ymd_hms(
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<Self, ZipStreamError> {
        if year == 0
            || !(1..=12).contains(&month)
            || !(1..=days_in_month(year, month)).contains(&day)
            || hour > 23
            || minute > 59
            || second > 59
        {
            return Err(invalid("last_modified", "invalid UTC date or time"));
        }
        let days = days_before_year(year) - DAYS_AT_UNIX_EPOCH
            + (1..month).map(|m| i64::from(days_in_month(year, m))).sum::<i64>()
            + i64::from(day - 1);
        Ok(Self(
            days * SECONDS_PER_DAY + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second),
        ))
    }

    /// Gets the current UTC time, corresponding to PHP's default entry time.
    pub fn now_utc() -> Self {
        Self::from_system_time(SystemTime::now())
    }

    pub(crate) fn from_system_time(time: SystemTime) -> Self {
        let seconds = match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
            Err(error) => {
                let duration = error.duration();
                let seconds = duration
                    .as_secs()
                    .saturating_add(u64::from(duration.subsec_nanos() != 0));
                -i64::try_from(seconds).unwrap_or(i64::MAX)
            }
        };
        Self(seconds)
    }

    /// Packs the timestamp as in PHP's `Time::dateTimeToDosTime`, rounding odd seconds down.
    pub fn to_dos(&self) -> Result<DosDateTime, ZipStreamError> {
        let mut days = self.0.div_euclid(SECONDS_PER_DAY) + DAYS_AT_UNIX_EPOCH;
        if !(days_before_year(1980)..days_before_year(2108)).contains(&days) {
            return Err(ZipStreamError::DosTimeOverflow {
                unix_timestamp: self.0,
            });
        }
        let year = (1980..=2107)
            .rev()
            .find(|year| days >= days_before_year(*year))
            .unwrap_or(1980);
        days -= days_before_year(year);
        let mut month = 1;
        while days >= i64::from(days_in_month(year, month)) {
            days -= i64::from(days_in_month(year, month));
            month += 1;
        }
        let seconds = self.0.rem_euclid(SECONDS_PER_DAY) as u32;
        Ok(DosDateTime {
            dos_time: (((seconds / 3600) << 11) | (((seconds / 60) % 60) << 5) | ((seconds % 60) >> 1))
                as u16,
            dos_date: ((year - 1980) << 9) | (u16::from(month) << 5) | (days as u16 + 1),
        })
    }
}
