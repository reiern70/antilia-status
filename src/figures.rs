//! The figures of a monitor, calculated without the database: uptime, response times, the state of each day. Issue #7.
//!
//! Only checks count: while a monitor was paused, or the program did not run, there were none, and those made during
//! planned maintenance are left out. So a period is measured in checks, not in minutes.

/// An hour, in milliseconds: the span of an hourly [`Summary`].
pub const HOUR: i64 = 60 * 60 * 1000;
/// A day in UTC, in milliseconds: the span of a daily [`Summary`].
pub const DAY: i64 = 24 * HOUR;

/// The results of a period: an hour, a day, or several added up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct Summary {
    pub start_at: i64,
    /// All the checks.
    pub checks: i64,
    /// The checks that failed outside maintenance.
    pub failures: i64,
    /// All the checks made during maintenance.
    pub maintenance: i64,
    /// The checks outside maintenance that went well and were timed, the sum of their times, and their 95th
    /// percentile. The percentile is that of the single results for an hour or a day, and an estimate once several are
    /// [added](Self::add). An hour's follows each result; a day's is calculated when the monitor's next hour begins,
    /// so it can lack the last hour.
    pub timed: i64,
    pub millis_sum: i64,
    pub millis_p95: Option<i64>,
}

impl Summary {
    /// A period that began at `start_at`, before any check.
    pub fn new(start_at: i64) -> Self {
        Self {
            start_at,
            ..Self::default()
        }
    }

    /// Adds another period to this one, which keeps its start.
    ///
    /// The percentiles of two periods do not tell that of both, which lies somewhere between them: it is estimated as
    /// their mean, weighted by how many checks each had.
    pub fn add(&mut self, other: &Self) {
        self.millis_p95 = match (self.millis_p95, other.millis_p95) {
            (Some(a), Some(b)) => {
                let (m, n) = (i128::from(self.timed.max(1)), i128::from(other.timed.max(1)));
                let mean = (i128::from(a) * m + i128::from(b) * n + (m + n) / 2) / (m + n);
                Some(i64::try_from(mean).unwrap_or(i64::MAX))
            }
            (a, b) => a.or(b),
        };
        self.checks += other.checks;
        self.failures += other.failures;
        self.maintenance += other.maintenance;
        self.timed += other.timed;
        self.millis_sum += other.millis_sum;
    }

    /// Several periods as one, which starts with the earliest. Without any it is empty, and starts at 0.
    pub fn sum(periods: impl IntoIterator<Item = Self>) -> Self {
        periods
            .into_iter()
            .reduce(|mut sum, period| {
                sum.start_at = sum.start_at.min(period.start_at);
                sum.add(&period);
                sum
            })
            .unwrap_or_default()
    }

    /// The checks that tell how the service was: those outside maintenance.
    pub fn counted(&self) -> i64 {
        (self.checks - self.maintenance).max(0)
    }

    /// The part of the checks that went well, from 0 to 1, or `None` when none tells. [`percent`] writes it.
    pub fn uptime(&self) -> Option<f64> {
        let counted = self.counted();
        let good = counted - self.failures.clamp(0, counted);
        (counted > 0).then_some(good as f64 / counted as f64)
    }

    /// The average response time in milliseconds, or `None` when no check was timed.
    pub fn average(&self) -> Option<f64> {
        (self.timed > 0).then_some(self.millis_sum as f64 / self.timed as f64)
    }

    /// How the period was.
    pub fn state(&self) -> DayState {
        let counted = self.counted();
        match self.failures {
            _ if counted == 0 && self.maintenance > 0 => DayState::Maintenance,
            _ if counted == 0 => DayState::NoData,
            ..=0 => DayState::Good,
            failures if failures > counted / 2 => DayState::Bad,
            _ => DayState::Partial,
        }
    }
}

/// An uptime from 0 to 1 as text, `99.98 %`. It is rounded down, so that `100 %` means that no check failed.
pub fn percent(uptime: f64) -> String {
    if uptime >= 1.0 {
        return "100 %".into();
    }
    // The little that is added undoes the error of the division: 0.57 is 57.00 %, not 56.99 %.
    let hundredths = (uptime * 10_000.0 + 1e-6).floor().clamp(0.0, 9_999.0);
    format!("{:.2} %", hundredths / 100.0)
}

/// The 95th percentile of response times: the least of them that at least 95 of 100 do not exceed. It sorts them.
pub fn p95(millis: &mut [u32]) -> Option<u32> {
    millis.sort_unstable();
    let rank = (millis.len() * 95).div_ceil(100);
    millis.get(rank.checked_sub(1)?).copied()
}

/// When the last 24 hours begin at `now`, for every page that tells their uptime: 24 whole hours before the running
/// one. So the summaries of the hours and the single results give the same, and a job that reports once a day has one
/// of its reports in it.
pub fn last_day(now: i64) -> i64 {
    (now.div_euclid(HOUR) - 24) * HOUR
}

/// The last `count` spans of `span` milliseconds, [`HOUR`] or [`DAY`], the oldest first and the one of `now` last.
/// Each takes the `summaries` that start in it, in any order; one without any is empty, and older or later summaries
/// are left out.
pub fn last(summaries: &[Summary], span: i64, count: u16, now: i64) -> Vec<Summary> {
    let first = now.div_euclid(span) - i64::from(count) + 1;
    let mut spans: Vec<_> = (0..i64::from(count))
        .map(|index| Summary::new((first + index) * span))
        .collect();
    for summary in summaries {
        let index = usize::try_from(summary.start_at.div_euclid(span) - first);
        if let Some(found) = index.ok().and_then(|index| spans.get_mut(index)) {
            found.add(summary);
        }
    }
    spans
}

/// How each of the last 90 days was, in UTC, the oldest first and the one of the time `today` last. A day without a
/// summary has no data.
pub fn days(summaries: &[Summary], today: i64) -> [DayState; 90] {
    let days = last(summaries, DAY, 90, today);
    std::array::from_fn(|index| days[index].state())
}

/// How a day was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayState {
    /// Nothing was checked: the monitor was paused or new, or the program did not run.
    NoData,
    /// Every check went well.
    Good,
    /// Some failed.
    Partial,
    /// More than half failed.
    Bad,
    /// There was only planned maintenance.
    Maintenance,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(checks: i64, failures: i64, maintenance: i64) -> Summary {
        Summary {
            checks,
            failures,
            maintenance,
            ..Summary::default()
        }
    }

    fn timed(timed: i64, millis_sum: i64, millis_p95: Option<i64>) -> Summary {
        Summary {
            checks: timed,
            timed,
            millis_sum,
            millis_p95,
            ..Summary::default()
        }
    }

    fn uptime(checks: i64, failures: i64, maintenance: i64) -> Option<String> {
        summary(checks, failures, maintenance).uptime().map(percent)
    }

    #[test]
    fn checks_of_maintenance_are_left_out() {
        assert_eq!(summary(6, 1, 2).counted(), 4);
        assert_eq!(summary(6, 1, 2).uptime(), Some(0.75));
        assert_eq!(timed(2, 301, None).average(), Some(150.5));
    }

    #[test]
    fn uptime_is_unknown_without_checks() {
        assert_eq!(uptime(0, 0, 0), None);
        assert_eq!(uptime(5, 0, 5), None);
    }

    #[test]
    fn uptime_is_whole_only_without_a_failure() {
        assert_eq!(uptime(10, 0, 3).as_deref(), Some("100 %"));
        assert_eq!(uptime(1_000_000, 1, 0).as_deref(), Some("99.99 %"));
        assert_eq!(uptime(3, 1, 0).as_deref(), Some("66.66 %"));
        assert_eq!(uptime(1000, 999, 0).as_deref(), Some("0.10 %"));
        assert_eq!(uptime(4, 4, 0).as_deref(), Some("0.00 %"));
    }

    #[test]
    fn a_percentage_is_exact_to_its_last_digit() {
        for hundredths in 0..10_000 {
            let expected = format!("{}.{:02} %", hundredths / 100, hundredths % 100);
            assert_eq!(uptime(10_000, 10_000 - hundredths, 0), Some(expected));
        }
        // A year of checks each second, of which one failed.
        assert_eq!(uptime(31_536_000, 1, 0).as_deref(), Some("99.99 %"));
        assert_eq!(percent(1.0 - f64::EPSILON), "99.99 %");
    }

    #[test]
    fn numbers_that_do_not_fit_together_do_no_harm() {
        assert_eq!(uptime(2, 5, 0).as_deref(), Some("0.00 %"));
        assert_eq!(uptime(2, 0, 5), None);
        assert_eq!(uptime(2, -1, 0).as_deref(), Some("100 %"));
    }

    #[test]
    fn the_percentile_is_one_of_the_times() {
        assert_eq!(p95(&mut []), None);
        assert_eq!(p95(&mut [7]), Some(7));
        assert_eq!(p95(&mut [30, 10, 20]), Some(30));
        assert_eq!(p95(&mut (1..=20).rev().collect::<Vec<_>>()), Some(19));
        assert_eq!(p95(&mut (1..=100).rev().collect::<Vec<_>>()), Some(95));
        assert_eq!(p95(&mut (1..=101).collect::<Vec<_>>()), Some(96));
    }

    #[test]
    fn periods_add_up() {
        let periods = [
            Summary {
                start_at: 2 * DAY,
                failures: 1,
                ..timed(30, 3_000, Some(100))
            },
            Summary {
                start_at: DAY,
                maintenance: 2,
                ..timed(10, 5_000, Some(500))
            },
            summary(4, 4, 0),
        ];
        let sum = Summary::sum(periods[..2].iter().copied());
        assert_eq!((sum.start_at, sum.checks), (DAY, 40));
        assert_eq!((sum.failures, sum.maintenance), (1, 2));
        assert_eq!(sum.average(), Some(200.0));
        assert_eq!(sum.millis_p95, Some(200));
        // One without times changes no time.
        let sum = Summary::sum(periods);
        assert_eq!((sum.failures, sum.millis_p95), (5, Some(200)));
        assert_eq!(Summary::sum([]), Summary::default());
        assert_eq!(summary(4, 4, 0).average(), None);
    }

    #[test]
    fn a_day_has_a_state() {
        assert_eq!(summary(0, 0, 0).state(), DayState::NoData);
        assert_eq!(summary(3, 0, 3).state(), DayState::Maintenance);
        assert_eq!(summary(3, 0, 2).state(), DayState::Good);
        assert_eq!(summary(1440, 1, 0).state(), DayState::Partial);
        assert_eq!(summary(4, 2, 0).state(), DayState::Partial);
        assert_eq!(summary(5, 3, 0).state(), DayState::Bad);
        assert_eq!(summary(9, 1, 8).state(), DayState::Bad);
    }

    #[test]
    fn the_last_days_have_no_gaps() {
        let now = 100 * DAY + 5 * HOUR;
        let day = |day: i64, failures| Summary {
            start_at: day * DAY,
            ..summary(10, failures, 0)
        };
        // Today, the oldest day, one too old, one of a clock that was ahead, and one in between.
        let rows = [day(100, 1), day(11, 0), day(10, 9), day(101, 9), day(50, 10)];
        let days = days(&rows, now);
        assert_eq!(days[0], DayState::Good);
        assert_eq!(days[39], DayState::Bad);
        assert_eq!(days[89], DayState::Partial);
        assert_eq!(days.iter().filter(|day| **day == DayState::NoData).count(), 87);
        let filled = last(&rows, DAY, 90, now);
        assert_eq!((filled[0].start_at, filled[89].start_at), (11 * DAY, 100 * DAY));
    }

    #[test]
    fn hours_make_days_too() {
        let hours: Vec<_> = (0..48)
            .map(|hour| Summary {
                start_at: hour * HOUR,
                ..summary(1, 0, 0)
            })
            .collect();
        let days = last(&hours, DAY, 2, DAY);
        assert_eq!(days.iter().map(|day| day.checks).collect::<Vec<_>>(), [24, 24]);
        assert!(last(&hours, HOUR, 0, DAY).is_empty());
    }
}
