//! Planned maintenance: periods, once or repeated, in which failures open no incident and send no alert. Issue #17.
//!
//! A repeated period begins and ends at the same time of the clock of its zone each day, week or month, also after that
//! clock changed in spring or autumn. A month without the day has it on its last one.

use std::collections::BTreeSet;

use chrono::{DateTime, Datelike, Days, MappedLocalTime, Months, NaiveDateTime, Offset, TimeDelta, TimeZone};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::monitor::Unreadable;

/// The most characters of a title.
pub const TITLE_LENGTH: usize = 100;

/// How often a maintenance comes back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(rename_all = "lowercase")]
pub enum Repeats {
    #[default]
    Never,
    Daily,
    Weekly,
    Monthly,
}

/// A planned maintenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Maintenance {
    pub id: i64,
    /// What the administrator calls it, for the users too.
    pub title: String,
    /// The first period, or the only one.
    pub starts_at: i64,
    pub ends_at: i64,
    pub repeats: Repeats,
    /// The IANA time zone whose clock the repeated periods follow.
    pub zone: String,
}

/// One period of a maintenance: from its start, up to its end and without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Period {
    pub starts_at: i64,
    pub ends_at: i64,
}

impl Period {
    pub fn is_on(self, at: i64) -> bool {
        (self.starts_at..self.ends_at).contains(&at)
    }

    /// Its days and times on the clock of `zone`: `Sun 3 Jan 2027, 02:00 – 04:00 (Europe/Madrid)`.
    pub fn shown(self, zone: &str) -> String {
        let clock = read_zone(zone).unwrap_or(Tz::UTC);
        let (Some(start), Some(end)) = (local(clock, self.starts_at), local(clock, self.ends_at)) else {
            return String::new();
        };
        let day_and_time = "%a %-d %b %Y, %H:%M";
        let end_format = if start.date() == end.date() {
            "%H:%M"
        } else {
            day_and_time
        };
        format!("{} – {} ({clock})", start.format(day_and_time), end.format(end_format))
    }
}

/// A maintenance as the public page shows it: nothing in it is for the administrator alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicMaintenance {
    pub title: String,
    /// The period that is on, or the next one.
    pub starts_at: i64,
    pub ends_at: i64,
    /// The time zone it was planned in, for [`Period::shown`].
    pub zone: String,
    /// The public names of its public monitors, one at least.
    pub monitors: Vec<String>,
}

impl PublicMaintenance {
    pub fn period(&self) -> Period {
        Period {
            starts_at: self.starts_at,
            ends_at: self.ends_at,
        }
    }
}

impl Maintenance {
    /// A maintenance whose first period is from `start` to `end` on the clock of `zone`, or why there is none. Its id
    /// is `0`.
    pub fn plan(
        title: &str,
        start: NaiveDateTime,
        end: NaiveDateTime,
        repeats: Repeats,
        zone: &str,
    ) -> Result<Self, Unreadable> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > TITLE_LENGTH {
            return Err(Unreadable("Write a title of 1 to 100 characters."));
        }
        let clock = read_zone(zone).ok_or(Unreadable("Choose a time zone of the list."))?;
        if ![start, end].iter().all(|time| (2000..=2100).contains(&time.year())) {
            return Err(Unreadable("Write a year from 2000 to 2100."));
        }
        if end <= start {
            return Err(Unreadable("It ends after it starts."));
        }
        let length = end - start;
        match repeats {
            Repeats::Never if length > TimeDelta::days(31) => {
                return Err(Unreadable("It lasts 31 days at most. Pause the monitor for longer."));
            }
            Repeats::Daily if length >= TimeDelta::days(1) => {
                return Err(Unreadable("Repeated each day, it lasts less than a day."));
            }
            Repeats::Weekly if length >= TimeDelta::days(7) => {
                return Err(Unreadable("Repeated each week, it lasts less than a week."));
            }
            Repeats::Monthly if length >= TimeDelta::days(28) => {
                return Err(Unreadable("Repeated each month, it lasts less than 28 days."));
            }
            _ => {}
        }
        if [start, end]
            .iter()
            .any(|time| matches!(clock.from_local_datetime(time), MappedLocalTime::None))
        {
            return Err(Unreadable(
                "The clock of that zone skips this time on that day. Choose another time.",
            ));
        }
        let first = period(clock, start, end).ok_or(Unreadable("Choose another time."))?;
        Ok(Self {
            id: 0,
            title: title.into(),
            starts_at: first.starts_at,
            ends_at: first.ends_at,
            repeats,
            zone: clock.name().into(),
        })
    }

    pub fn first_period(&self) -> Period {
        Period {
            starts_at: self.starts_at,
            ends_at: self.ends_at,
        }
    }

    /// The first period's start and end on the clock of its zone.
    pub fn local_times(&self) -> Option<(NaiveDateTime, NaiveDateTime)> {
        Some((local(self.clock(), self.starts_at)?, local(self.clock(), self.ends_at)?))
    }

    /// The period that is on at `at`, or else the next one; `None` when all are over.
    pub fn period_from(&self, at: i64) -> Option<Period> {
        let first = self.first_period();
        if at < first.ends_at {
            return Some(first);
        }
        let (start, end) = self.local_times()?;
        let now = local(self.clock(), at)?;
        let days = (now.date() - start.date()).num_days();
        let passed = match self.repeats {
            Repeats::Never => return None,
            Repeats::Daily => days,
            Repeats::Weekly => days / 7,
            Repeats::Monthly => {
                i64::from(now.year() - start.year()) * 12 + i64::from(now.month()) - i64::from(start.month())
            }
        };
        // One is shorter than what lies between two, so the one that is on began in this day, week or month, or in the
        // one before. One more on each side, for a clock that changed.
        let from = u32::try_from((passed - 2).max(1)).ok()?;
        (from..from.checked_add(5)?)
            .filter_map(|n| self.repetition(start, end, n))
            .find(|period| at < period.ends_at)
    }

    pub fn is_on(&self, at: i64) -> bool {
        self.period_from(at).is_some_and(|period| period.is_on(at))
    }

    /// The `n`th period after the first, which is from `start` to `end`.
    fn repetition(&self, start: NaiveDateTime, end: NaiveDateTime, n: u32) -> Option<Period> {
        let length = end - start;
        let start = match self.repeats {
            Repeats::Never => return None,
            Repeats::Daily => start.checked_add_days(Days::new(n.into()))?,
            Repeats::Weekly => start.checked_add_days(Days::new(u64::from(n) * 7))?,
            Repeats::Monthly => start.checked_add_months(Months::new(n))?,
        };
        period(self.clock(), start, start.checked_add_signed(length)?)
    }

    /// The clock it follows: that of UTC, should the zone have left the list since.
    fn clock(&self) -> Tz {
        read_zone(&self.zone).unwrap_or(Tz::UTC)
    }
}

/// The time zone `name`, as `Europe/Madrid`.
pub fn read_zone(name: &str) -> Option<Tz> {
    name.parse().ok()
}

/// What the clock of `zone` shows at `at`.
fn local(zone: Tz, at: i64) -> Option<NaiveDateTime> {
    Some(DateTime::from_timestamp_millis(at)?.with_timezone(&zone).naive_local())
}

/// The period from `start` to `end` on the clock of `zone`. A time the clock shows twice is the first one for the
/// start, and the second for the end.
fn period(zone: Tz, start: NaiveDateTime, end: NaiveDateTime) -> Option<Period> {
    let starts_at = match zone.from_local_datetime(&start) {
        MappedLocalTime::Single(time) | MappedLocalTime::Ambiguous(time, _) => time.timestamp_millis(),
        MappedLocalTime::None => skipped(zone, start)?,
    };
    let ends_at = match zone.from_local_datetime(&end) {
        MappedLocalTime::Single(time) | MappedLocalTime::Ambiguous(_, time) => time.timestamp_millis(),
        MappedLocalTime::None => skipped(zone, end)?,
    };
    Some(Period {
        starts_at,
        // A start that was moved past the end keeps the length.
        ends_at: if ends_at > starts_at {
            ends_at
        } else {
            starts_at + (end - start).num_milliseconds()
        },
    })
}

/// When `time`, which the clock of `zone` skips, would have been, had the clock not changed: 02:30 is 03:30.
fn skipped(zone: Tz, time: NaiveDateTime) -> Option<i64> {
    let day_before = time.checked_sub_days(Days::new(1))?;
    let offset = zone.offset_from_utc_datetime(&day_before).fix();
    Some(time.checked_sub_offset(offset)?.and_utc().timestamp_millis())
}

/// When the maintenance of the monitor `monitor_id` that is on at `at` ends, the last to end when there are several;
/// `None` when none is on. `Store::record` asks it within its transaction.
pub async fn end_of(read: &mut SqliteConnection, monitor_id: i64, at: i64) -> Result<Option<i64>, sqlx::Error> {
    let begun: Vec<Maintenance> = sqlx::query_as(
        "SELECT maintenance.* FROM maintenance_monitor
         JOIN maintenance ON maintenance.id = maintenance_monitor.maintenance_id
         WHERE maintenance_monitor.monitor_id = ?1 AND starts_at <= ?2 AND (repeats <> 'never' OR ends_at > ?2)",
    )
    .bind(monitor_id)
    .bind(at)
    .fetch_all(read)
    .await?;
    let periods = begun.iter().filter_map(|maintenance| maintenance.period_from(at));
    Ok(periods
        .filter(|period| period.is_on(at))
        .map(|period| period.ends_at)
        .max())
}

/// The monitors in maintenance at `at`.
pub async fn monitors_in(read: &mut SqliteConnection, at: i64) -> Result<BTreeSet<i64>, sqlx::Error> {
    #[derive(sqlx::FromRow)]
    struct Begun {
        monitor_id: i64,
        #[sqlx(flatten)]
        maintenance: Maintenance,
    }
    let begun: Vec<Begun> = sqlx::query_as(
        "SELECT maintenance_monitor.monitor_id, maintenance.* FROM maintenance_monitor
         JOIN maintenance ON maintenance.id = maintenance_monitor.maintenance_id
         WHERE starts_at <= ?1 AND (repeats <> 'never' OR ends_at > ?1)",
    )
    .bind(at)
    .fetch_all(read)
    .await?;
    let on = begun.into_iter().filter(|begun| begun.maintenance.is_on(at));
    Ok(on.map(|begun| begun.monitor_id).collect())
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    const HOUR: i64 = 3_600_000;

    fn time(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    fn utc(text: &str) -> i64 {
        time(text).and_utc().timestamp_millis()
    }

    fn plan(start: &str, end: &str, repeats: Repeats, zone: &str) -> Maintenance {
        Maintenance::plan("Backup", time(start), time(end), repeats, zone).unwrap()
    }

    fn next(maintenance: &Maintenance, at: &str) -> (i64, i64) {
        let period = maintenance.period_from(utc(at)).unwrap();
        (period.starts_at, period.ends_at)
    }

    #[test]
    fn one_that_does_not_repeat_is_on_once() {
        let once = plan("2027-01-03 02:00", "2027-01-03 04:00", Repeats::Never, "Europe/Madrid");
        assert_eq!(
            next(&once, "2026-12-26 00:00"),
            (utc("2027-01-03 01:00"), utc("2027-01-03 03:00"))
        );
        assert!(!once.is_on(utc("2027-01-03 01:00") - 1));
        assert!(once.is_on(utc("2027-01-03 01:00")));
        assert!(once.is_on(utc("2027-01-03 03:00") - 1));
        assert!(!once.is_on(utc("2027-01-03 03:00")));
        assert_eq!(once.period_from(utc("2027-01-03 03:00")), None);
    }

    #[test]
    fn a_daily_one_follows_the_clock_of_its_zone() {
        // Madrid is an hour ahead of UTC in winter, and two from 28 March 2027 on.
        let daily = plan("2027-01-03 05:00", "2027-01-03 06:00", Repeats::Daily, "Europe/Madrid");
        assert_eq!(
            next(&daily, "2027-03-27 04:30"),
            (utc("2027-03-27 04:00"), utc("2027-03-27 05:00"))
        );
        assert_eq!(
            next(&daily, "2027-03-27 05:00"),
            (utc("2027-03-28 03:00"), utc("2027-03-28 04:00"))
        );
        assert_eq!(
            next(&daily, "2027-10-31 00:00"),
            (utc("2027-10-31 04:00"), utc("2027-10-31 05:00"))
        );
    }

    #[test]
    fn one_over_the_change_of_the_clock_ends_when_the_clock_says() {
        let daily = plan("2027-01-03 01:00", "2027-01-03 05:00", Repeats::Daily, "Europe/Madrid");
        let length = |at: &str| {
            let (starts_at, ends_at) = next(&daily, at);
            (ends_at - starts_at) / HOUR
        };
        assert_eq!(length("2027-03-26 12:00"), 4);
        assert_eq!(length("2027-03-27 12:00"), 3);
        assert_eq!(length("2027-10-30 12:00"), 5);
    }

    #[test]
    fn a_time_the_clock_skips_is_as_long_after() {
        // On 28 March 2027 it goes from 02:00 to 03:00 in Madrid, at 01:00 UTC.
        let within = plan("2027-01-03 02:15", "2027-01-03 02:45", Repeats::Daily, "Europe/Madrid");
        assert_eq!(
            next(&within, "2027-03-27 12:00"),
            (utc("2027-03-28 01:15"), utc("2027-03-28 01:45"))
        );
        let across = plan("2027-01-03 02:50", "2027-01-03 03:10", Repeats::Daily, "Europe/Madrid");
        assert_eq!(
            next(&across, "2027-03-27 12:00"),
            (utc("2027-03-28 01:50"), utc("2027-03-28 02:10"))
        );
    }

    #[test]
    fn a_time_the_clock_shows_twice_is_covered_both_times() {
        // On 31 October 2027 it goes from 03:00 back to 02:00 in Madrid, at 01:00 UTC.
        let daily = plan("2027-01-03 02:15", "2027-01-03 02:45", Repeats::Daily, "Europe/Madrid");
        assert_eq!(
            next(&daily, "2027-10-30 12:00"),
            (utc("2027-10-31 00:15"), utc("2027-10-31 01:45"))
        );
    }

    #[test]
    fn a_weekly_one_keeps_its_day_over_midnight() {
        let weekly = plan("2027-01-02 23:00", "2027-01-03 02:00", Repeats::Weekly, "UTC");
        assert!(weekly.is_on(utc("2027-06-13 01:59")));
        assert!(!weekly.is_on(utc("2027-06-13 02:00")));
        assert!(!weekly.is_on(utc("2027-06-14 01:00")));
        assert_eq!(next(&weekly, "2027-06-13 02:00").0, utc("2027-06-19 23:00"));
    }

    #[test]
    fn a_monthly_one_is_on_the_last_day_of_a_short_month() {
        let monthly = plan("2027-01-31 10:00", "2027-01-31 12:00", Repeats::Monthly, "UTC");
        assert_eq!(next(&monthly, "2027-01-31 12:00").0, utc("2027-02-28 10:00"));
        assert_eq!(next(&monthly, "2027-02-28 12:00").0, utc("2027-03-31 10:00"));
        assert_eq!(next(&monthly, "2028-02-01 00:00").0, utc("2028-02-29 10:00"));
    }

    #[test]
    fn long_periods_are_found_each_time() {
        // Each hour of three years against all the periods, one by one.
        for (end, repeats) in [
            ("2027-01-31 23:30", Repeats::Daily),
            ("2027-02-06 23:30", Repeats::Weekly),
            ("2027-02-27 23:30", Repeats::Monthly),
        ] {
            let long = plan("2027-01-31 00:30", end, repeats, "America/New_York");
            let (start, end) = long.local_times().unwrap();
            let mut all = vec![Period {
                starts_at: long.starts_at,
                ends_at: long.ends_at,
            }];
            all.extend((1..1200).filter_map(|n| long.repetition(start, end, n)));
            for hour in 0..3 * 365 * 24 {
                let at = long.starts_at - 48 * HOUR + hour * HOUR;
                let expected = all.iter().find(|period| at < period.ends_at).copied();
                assert_eq!(long.period_from(at), expected, "{repeats:?} at {at}");
            }
        }
    }

    #[test]
    fn what_cannot_be_planned_is_refused() {
        let start = time("2027-01-03 02:00");
        let refused = |title: &str, end: &str, repeats, zone: &str| {
            Maintenance::plan(title, start, time(end), repeats, zone).is_err()
        };
        assert!(refused(" ", "2027-01-03 04:00", Repeats::Never, "UTC"));
        assert!(refused(&"a".repeat(101), "2027-01-03 04:00", Repeats::Never, "UTC"));
        assert!(refused("Backup", "2027-01-03 04:00", Repeats::Never, "Mars/Olympus"));
        assert!(refused("Backup", "2027-01-03 02:00", Repeats::Never, "UTC"));
        assert!(refused("Backup", "2027-02-03 02:01", Repeats::Never, "UTC"));
        assert!(refused("Backup", "2027-01-04 02:00", Repeats::Daily, "UTC"));
        assert!(refused("Backup", "2027-01-10 02:00", Repeats::Weekly, "UTC"));
        assert!(refused("Backup", "2027-01-31 02:00", Repeats::Monthly, "UTC"));
        assert!(!refused("Backup", "2027-01-10 01:59", Repeats::Weekly, "UTC"));
        // 02:30 is skipped in Madrid on that day.
        let skipped = time("2027-03-28 02:30");
        assert!(
            Maintenance::plan(
                "Backup",
                skipped,
                time("2027-03-28 04:00"),
                Repeats::Never,
                "Europe/Madrid"
            )
            .is_err()
        );
        let far = NaiveDate::from_ymd_opt(9999, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        assert!(Maintenance::plan("Backup", far, far + TimeDelta::hours(1), Repeats::Never, "UTC").is_err());
    }

    #[test]
    fn a_period_is_shown_on_the_clock_of_its_zone() {
        let night = plan("2027-01-03 02:00", "2027-01-03 04:00", Repeats::Never, "Europe/Madrid");
        assert_eq!(
            night.period_from(0).unwrap().shown(&night.zone),
            "Sun 3 Jan 2027, 02:00 – 04:00 (Europe/Madrid)"
        );
        let days = plan("2027-01-03 22:00", "2027-01-04 04:00", Repeats::Never, "UTC");
        assert_eq!(
            days.period_from(0).unwrap().shown(&days.zone),
            "Sun 3 Jan 2027, 22:00 – Mon 4 Jan 2027, 04:00 (UTC)"
        );
    }
}
