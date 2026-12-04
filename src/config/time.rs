//! How dates and times are shown: date pattern, 12- or 24-hour clock and an
//! IANA timezone. Times are stored and compared in UTC; this is display only.

use chrono::format::{Item, StrftimeItems};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeConfig {
    /// A strftime date pattern such as `%Y-%m-%d` or `%d/%m/%Y`.
    pub date_format: String,
    /// `24h` or `12h`.
    pub time_format: String,
    /// An IANA timezone such as `Europe/Berlin`.
    pub timezone: String,
}

/// The shipped defaults (see `default.toml`): ISO dates, 24-hour clock, UTC.
impl Default for TimeConfig {
    fn default() -> Self {
        TimeConfig { date_format: "%Y-%m-%d".into(), time_format: "24h".into(), timezone: "UTC".into() }
    }
}

impl TimeConfig {
    pub fn validate(&self) -> Result<(), String> {
        let bad_pattern = StrftimeItems::new(&self.date_format).any(|i| matches!(i, Item::Error));
        if self.date_format.trim().is_empty() || bad_pattern {
            return Err(format!(
                "time.date_format = \"{}\" is not a date pattern (try \"%Y-%m-%d\", \"%d/%m/%Y\" or \"%m/%d/%Y\")",
                self.date_format
            ));
        }
        if !["24h", "12h"].contains(&self.time_format.as_str()) {
            return Err(format!("time.time_format = \"{}\" must be 24h or 12h", self.time_format));
        }
        if self.timezone.parse::<Tz>().is_err() {
            return Err(format!(
                "time.timezone = \"{}\" is not an IANA timezone (such as \"UTC\", \"Europe/Berlin\" or \"Asia/Dhaka\")",
                self.timezone
            ));
        }
        Ok(())
    }

    fn tz(&self) -> Tz {
        self.timezone.parse().unwrap_or(Tz::UTC)
    }

    fn clock(&self) -> &'static str {
        if self.time_format == "12h" {
            "%-I:%M %p"
        } else {
            "%H:%M"
        }
    }

    /// Date and time in the configured zone: `2026-03-01 14:05`.
    pub fn stamp(&self, at: DateTime<Utc>) -> String {
        at.with_timezone(&self.tz()).format(&format!("{} {}", self.date_format, self.clock())).to_string()
    }

    /// Only the time when `at` falls on the same local day as `now`.
    pub fn when(&self, at: DateTime<Utc>, now: DateTime<Utc>) -> String {
        let tz = self.tz();
        let local = at.with_timezone(&tz);
        if local.date_naive() == now.with_timezone(&tz).date_naive() {
            local.format(self.clock()).to_string()
        } else {
            self.stamp(at)
        }
    }

    /// Start of a usage time range: `all` (no start), `today` (local
    /// midnight) or a length back from `now` such as `90m`, `24h`, `30d`, `2w`.
    pub fn range_start(&self, range: &str, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, String> {
        let bad =
            || format!("ui.usage_range = \"{range}\" must be all, today or a length such as 1h, 24h, 30d, 90m or 2w");
        match range.trim() {
            "all" => return Ok(None),
            "today" => {
                let midnight = now.with_timezone(&self.tz()).date_naive().and_hms_opt(0, 0, 0).ok_or_else(bad)?;
                // A midnight skipped by daylight saving starts the day at its first real minute.
                let local = midnight.and_local_timezone(self.tz()).earliest().unwrap_or(now.with_timezone(&self.tz()));
                return Ok(Some(local.with_timezone(&Utc)));
            }
            _ => {}
        }
        let r = range.trim();
        let (n, unit) = r.split_at(r.len().saturating_sub(1));
        let n: i64 = n.parse().ok().filter(|n| *n > 0).ok_or_else(bad)?;
        let span = match unit {
            "m" => chrono::Duration::try_minutes(n),
            "h" => chrono::Duration::try_hours(n),
            "d" => chrono::Duration::try_days(n),
            "w" => chrono::Duration::try_weeks(n),
            _ => None,
        };
        span.and_then(|s| now.checked_sub_signed(s)).map(Some).ok_or_else(bad)
    }

    /// The zone's abbreviation at `at`: `UTC`, `CET`, `EDT`.
    pub fn zone(&self, at: DateTime<Utc>) -> String {
        at.with_timezone(&self.tz()).format("%Z").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn tc(date: &str, clock: &str, zone: &str) -> TimeConfig {
        TimeConfig { date_format: date.into(), time_format: clock.into(), timezone: zone.into() }
    }

    #[test]
    fn formats_in_the_configured_zone_and_clock() {
        let at = Utc.with_ymd_and_hms(2026, 3, 1, 14, 5, 0).unwrap();
        assert_eq!(tc("%Y-%m-%d", "24h", "UTC").stamp(at), "2026-03-01 14:05");
        assert_eq!(tc("%d/%m/%Y", "12h", "UTC").stamp(at), "01/03/2026 2:05 PM");
        assert_eq!(tc("%m/%d/%Y", "24h", "Asia/Dhaka").stamp(at), "03/01/2026 20:05");
        // Past midnight in Tokyo: a different local day from UTC.
        let tokyo = tc("%Y-%m-%d", "24h", "Asia/Tokyo");
        assert_eq!(tokyo.stamp(at), "2026-03-01 23:05");
        assert_eq!(tokyo.stamp(at + chrono::Duration::hours(1)), "2026-03-02 00:05");
    }

    #[test]
    fn daylight_saving_time_is_followed() {
        let ny = tc("%Y-%m-%d", "24h", "America/New_York");
        let winter = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();
        let summer = Utc.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap();
        assert_eq!((ny.stamp(winter), ny.zone(winter)), ("2026-01-15 07:00".into(), "EST".into()));
        assert_eq!((ny.stamp(summer), ny.zone(summer)), ("2026-07-15 08:00".into(), "EDT".into()));
        // The spring-forward night: 06:59 UTC is 01:59 EST, 07:00 UTC is 03:00 EDT.
        let before = Utc.with_ymd_and_hms(2026, 3, 8, 6, 59, 0).unwrap();
        assert_eq!(ny.stamp(before), "2026-03-08 01:59");
        assert_eq!(ny.stamp(before + chrono::Duration::minutes(1)), "2026-03-08 03:00");
    }

    #[test]
    fn same_local_day_shows_only_the_time() {
        let berlin = tc("%d.%m.%Y", "24h", "Europe/Berlin");
        let now = Utc.with_ymd_and_hms(2026, 3, 1, 22, 30, 0).unwrap(); // 23:30 in Berlin
        assert_eq!(berlin.when(now - chrono::Duration::hours(2), now), "21:30");
        assert_eq!(berlin.when(now + chrono::Duration::hours(1), now), "02.03.2026 00:30");
    }

    #[test]
    fn usage_ranges() {
        let now = Utc.with_ymd_and_hms(2026, 3, 1, 22, 30, 0).unwrap(); // 23:30 in Berlin
        let utc = tc("%Y", "24h", "UTC");
        assert_eq!(utc.range_start("all", now), Ok(None));
        for (r, back) in [("1h", 60), ("12h", 720), ("24h", 1440), ("30d", 43200), ("90m", 90), ("2w", 20160)] {
            assert_eq!(utc.range_start(r, now), Ok(Some(now - chrono::Duration::minutes(back))), "{r}");
        }
        assert_eq!(utc.range_start("today", now), Ok(Some(Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap())));
        // Berlin's midnight is 23:00 UTC the day before.
        let berlin = tc("%Y", "24h", "Europe/Berlin");
        assert_eq!(berlin.range_start("today", now), Ok(Some(Utc.with_ymd_and_hms(2026, 2, 28, 23, 0, 0).unwrap())));
        for bad in ["", "h", "0h", "-1h", "1y", "week", "1.5h", "99999999999w"] {
            assert!(utc.range_start(bad, now).unwrap_err().contains("must be all, today"), "{bad}");
        }
    }

    #[test]
    fn invalid_values_are_explained() {
        assert!(tc("%Y-%m-%d", "24h", "UTC").validate().is_ok());
        for (t, expect) in [
            (tc("%Y-%Q", "24h", "UTC"), "not a date pattern"),
            (tc(" ", "24h", "UTC"), "not a date pattern"),
            (tc("%Y", "am/pm", "UTC"), "24h or 12h"),
            (tc("%Y", "12h", "Mars/Olympus"), "not an IANA timezone"),
            (tc("%Y", "12h", "+06:00"), "not an IANA timezone"),
        ] {
            assert!(t.validate().unwrap_err().contains(expect), "{t:?}");
        }
    }
}
