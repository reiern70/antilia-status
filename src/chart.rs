//! The charts, drawn here as SVG, without a script. Issue #10 has the response times, issue #15 the strip of days.
//!
//! A chart holds numbers and fixed text alone, never a name or a reason, so its HTML can be trusted. Its colors are
//! classes of `antilia.css`: the pages' Content Security Policy lets no `style` attribute through. Whoever places a
//! chart gives its element `role="img"` and an `aria-label` that says in words what it shows.

use std::fmt::Write as _;

use bails::TrustedHtml;

use crate::figures::{DAY, DayState, Summary};

/// A check, as a chart shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Point {
    pub checked_at: i64,
    pub up: bool,
    pub millis: Option<u32>,
}

/// The most checks [`bars`] shows, the newest of those it is given.
pub const BARS: usize = 40;

/// The response times of `points`, the oldest first, as small bars for a list. The newest is always at the right end,
/// a failed check is a bar of the whole height, and one that was not timed a bar of half of it.
pub fn bars(points: &[Point]) -> TrustedHtml {
    const HEIGHT: u64 = 24;
    // A bar and the gap after it.
    const STEP: usize = 4;
    let points = &points[points.len().saturating_sub(BARS)..];
    let most = points.iter().filter_map(|point| point.millis).max().unwrap_or(0).max(1);
    let (mut up, mut down) = (String::new(), String::new());
    for (n, point) in points.iter().enumerate() {
        let height = match point.millis {
            _ if !point.up => HEIGHT,
            // At least 2, so that a quick answer is seen.
            Some(millis) => 2 + (HEIGHT - 2) * u64::from(millis) / u64::from(most),
            None => HEIGHT / 2,
        };
        let x = (BARS - points.len() + n) * STEP;
        let path = if point.up { &mut up } else { &mut down };
        let _ = write!(path, "M{x} {HEIGHT}v-{height}h3v{height}z");
    }
    let width = BARS * STEP - 1;
    let mut svg =
        format!("<svg class=\"bars\" width=\"{width}\" height=\"{HEIGHT}\" viewBox=\"0 0 {width} {HEIGHT}\">");
    for (class, path) in [("up", up), ("down", down)] {
        if !path.is_empty() {
            let _ = write!(svg, "<path class=\"{class}\" d=\"{path}\"/>");
        }
    }
    svg.push_str("</svg>");
    TrustedHtml::trust(svg)
}

/// The parts of the chart's height, a hundred to a `rem` in `antilia.css`: the plot, the gap below it, and the strip.
const PLOT: i64 = 1200;
const STRIP: i64 = 1230;
const WHOLE: i64 = 1300;
/// The width of a step.
const STEP: usize = 10;

/// The response times of a period, of equal `steps`, the oldest first, as #7's `figures::last` gives them: a line of
/// the averages, over an area below which 95 % of the answers came, and under them a strip of how each step was. A step
/// tells its numbers under the pointer.
///
/// The line is broken where checks failed or there was none for longer than `apart` milliseconds, which is more than
/// the time between two checks. Below, the time of the first step and of each `every` steps after it.
pub fn response_times(steps: &[Summary], apart: i64, every: usize) -> TrustedHtml {
    let timed = steps.iter().any(|step| step.timed > 0);
    let highest = steps
        .iter()
        .filter_map(|step| step.average().map(|average| average.max(p95(step))))
        .fold(0.0, f64::max);
    let (tick, ticks) = scale(highest);
    #[allow(clippy::cast_precision_loss)]
    let top = (tick * ticks) as f64;
    let y = |millis: f64| ((1.0 - millis / top) * PLOT as f64).round() as i64;
    let width = steps.len() * STEP;

    let mut html = String::from("<div class=\"times\"><div class=\"times-scale\">");
    if timed {
        for n in (0..=ticks).rev() {
            let _ = write!(html, "<span>{}</span>", duration((tick * n) as f64));
        }
    }
    let _ = write!(
        html,
        "</div><svg viewBox=\"0 0 {width} {WHOLE}\" preserveAspectRatio=\"none\">"
    );
    if timed {
        for n in 0..=ticks {
            let _ = write!(
                html,
                "<path class=\"times-grid\" d=\"M0 {}H{width}\"/>",
                PLOT * n / ticks
            );
        }
        let (mut area, mut line) = (String::new(), String::new());
        for run in runs(steps, apart) {
            if let [(n, step)] = run[..] {
                // Alone, it has no line to be on: a dot, and an area as wide as the step.
                let (left, middle) = (n * STEP, n * STEP + STEP / 2);
                let _ = write!(area, "M{left} {PLOT}V{}h{STEP}V{PLOT}z", y(p95(step)));
                let _ = write!(line, "M{middle} {}h.01", y(step.average().unwrap_or(0.0)));
                continue;
            }
            for (at, (n, step)) in run.iter().enumerate() {
                let x = n * STEP + STEP / 2;
                if at == 0 {
                    let _ = write!(area, "M{x} {PLOT}");
                }
                let _ = write!(area, "L{x} {}", y(p95(step)));
                let to = if at == 0 { 'M' } else { 'L' };
                let _ = write!(line, "{to}{x} {}", y(step.average().unwrap_or(0.0)));
            }
            let _ = write!(area, "V{PLOT}z");
        }
        let _ = write!(
            html,
            "<path class=\"times-area\" d=\"{area}\"/><path class=\"times-line\" d=\"{line}\"/>"
        );
    }
    // The strip, one mark for the neighbors that were alike.
    let mut n = 0;
    for alike in steps.chunk_by(|a, b| a.state() == b.state()) {
        let _ = write!(
            html,
            "<rect class=\"{}\" x=\"{}\" y=\"{STRIP}\" width=\"{}\" height=\"{}\"/>",
            class(alike[0].state()),
            n * STEP,
            alike.len() * STEP,
            WHOLE - STRIP,
        );
        n += alike.len();
    }
    for (n, step) in steps.iter().enumerate().filter(|(_, step)| step.checks > 0) {
        let _ = write!(
            html,
            "<rect class=\"times-step\" x=\"{}\" y=\"0\" width=\"{STEP}\" height=\"{WHOLE}\"><title>{}</title></rect>",
            n * STEP,
            told(step),
        );
    }
    // An image of its own, without a `viewBox`, so that its text keeps its form. A place in it is a part of the width.
    html.push_str("</svg><svg class=\"times-labels\">");
    let every = every.max(1);
    // Times within a day or two, dates over more.
    let format = match (steps.first(), steps.last()) {
        (Some(first), Some(last)) if last.start_at - first.start_at > 2 * DAY => "%b %-d",
        _ => "%H:%M",
    };
    for (n, step) in steps.iter().enumerate().step_by(every) {
        // The last steps may be too few for the text.
        if n > 0 && steps.len() - n < every / 2 {
            break;
        }
        #[allow(clippy::cast_precision_loss)]
        let x = (n * 100) as f64 / steps.len() as f64;
        let _ = write!(
            html,
            "<g><line x1=\"{x:.2}%\" x2=\"{x:.2}%\" y2=\"100%\"/><text x=\"{x:.2}%\" dx=\"5\" y=\"1em\">{}</text></g>",
            written(step.start_at, format)
        );
    }
    html.push_str("</svg></div>");
    TrustedHtml::trust(html)
}

/// The class of `antilia.css` with the color of `state`.
fn class(state: DayState) -> &'static str {
    match state {
        DayState::NoData => "none",
        DayState::Good => "up",
        DayState::Partial => "partial",
        DayState::Bad => "down",
        DayState::Maintenance => "planned",
    }
}

/// The steps that were timed, with their places, in runs a line goes through.
fn runs(steps: &[Summary], apart: i64) -> Vec<Vec<(usize, &Summary)>> {
    let mut runs: Vec<Vec<(usize, &Summary)>> = Vec::new();
    let mut last: Option<i64> = None;
    for (n, step) in steps.iter().enumerate() {
        if step.timed == 0 {
            if step.checks > 0 {
                last = None;
            }
            continue;
        }
        match runs.last_mut() {
            Some(run) if last.is_some_and(|last| step.start_at - last <= apart) => run.push((n, step)),
            _ => runs.push(vec![(n, step)]),
        }
        last = Some(step.start_at);
    }
    runs
}

#[allow(clippy::cast_precision_loss)]
fn p95(step: &Summary) -> f64 {
    step.millis_p95
        .map_or_else(|| step.average().unwrap_or(0.0), |millis| millis.max(0) as f64)
}

/// The step between the values of a scale from 0 that holds `highest`, and how many steps it has: 1, 2 or 5 and zeros.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn scale(highest: f64) -> (i64, i64) {
    let mut tick: i64 = 1;
    for factor in [2, 5, 10].into_iter().cycle() {
        if tick as f64 * 4.0 >= highest {
            break;
        }
        // 1, 2, 5, 10: each from the power of ten below.
        let power = 10_i64.pow(tick.ilog10());
        tick = power * factor;
    }
    (tick, ((highest / tick as f64).ceil() as i64).clamp(1, 4))
}

/// What a step tells under the pointer.
fn told(step: &Summary) -> String {
    let mut told = written(step.start_at, "%Y-%m-%d %H:%M UTC");
    if let Some(average) = step.average() {
        let _ = write!(
            told,
            ": {} on average, 95 % within {}",
            duration(average),
            duration(p95(step))
        );
    }
    let _ = write!(told, "; {} of {} checks failed", step.failures, step.counted());
    if step.maintenance > 0 {
        let _ = write!(told, "; {} during maintenance", step.maintenance);
    }
    told
}

fn written(at: i64, format: &str) -> String {
    chrono::DateTime::from_timestamp_millis(at)
        .map(|time| time.format(format).to_string())
        .unwrap_or_default()
}

/// A response time for people: `87 ms`, `1.25 s`.
pub fn duration(millis: f64) -> String {
    if millis.round() < 1000.0 {
        return format!("{millis:.0} ms");
    }
    let text = format!("{:.2}", millis / 1000.0);
    format!("{} s", text.trim_end_matches('0').trim_end_matches('.'))
}

/// A strip with a mark for each day, the oldest first. A day with failures is told by its mark's form too: one with
/// some is cut in two, and one with many is taller.
pub fn days(days: &[DayState]) -> TrustedHtml {
    let mut svg = format!(
        r#"<svg class="days" viewBox="0 0 {} 32" preserveAspectRatio="none" aria-hidden="true" focusable="false">"#,
        (days.len() * 5).saturating_sub(1).max(1)
    );
    for (state, class, mark) in [
        (DayState::NoData, "none", "11h4v10h-4z"),
        (DayState::Good, "up", "3h4v26h-4z"),
        (DayState::Partial, "partial", "3h4v16h-4zm0 20h4v6h-4z"),
        (DayState::Bad, "down", "0h4v32h-4z"),
        (DayState::Maintenance, "planned", "7h4v18h-4z"),
    ] {
        // One path for all the days of a state, so that a page of many monitors stays small.
        let path: String = days
            .iter()
            .enumerate()
            .filter(|(_, day)| **day == state)
            .map(|(index, _)| format!("M{} {mark}", index * 5))
            .collect();
        if !path.is_empty() {
            svg.push_str(&format!(r#"<path class="{class}" d="{path}"/>"#));
        }
    }
    svg.push_str("</svg>");
    TrustedHtml::trust(svg)
}

#[cfg(test)]
mod day_tests {
    use super::*;

    #[test]
    fn each_day_has_a_mark_at_its_place_of_its_state() {
        let svg = days(&[DayState::Good, DayState::Bad, DayState::Good, DayState::Partial]);
        let svg = svg.as_str();
        assert!(svg.contains(r#"viewBox="0 0 19 32""#), "{svg}");
        assert!(
            svg.contains(r#"<path class="up" d="M0 3h4v26h-4zM10 3h4v26h-4z"/>"#),
            "{svg}"
        );
        assert!(svg.contains(r#"<path class="down" d="M5 0h4v32h-4z"/>"#), "{svg}");
        assert!(svg.contains(r#"<path class="partial" d="M15 3"#), "{svg}");
        assert!(!svg.contains("planned") && !svg.contains("none\" d"), "{svg}");
        assert!(!svg.contains("style="), "{svg}");
    }

    #[test]
    fn no_days_are_an_empty_strip() {
        assert!(!days(&[]).as_str().contains("<path"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(up: bool, millis: Option<u32>) -> Point {
        Point {
            checked_at: 0,
            up,
            millis,
        }
    }

    #[test]
    fn bars_grow_with_the_time_and_end_at_the_right() {
        let html = bars(&[
            point(true, Some(0)),
            point(false, None),
            point(true, None),
            point(true, Some(300)),
        ]);
        assert_eq!(
            html.as_str(),
            "<svg class=\"bars\" width=\"159\" height=\"24\" viewBox=\"0 0 159 24\">\
             <path class=\"up\" d=\"M144 24v-2h3v2zM152 24v-12h3v12zM156 24v-24h3v24z\"/>\
             <path class=\"down\" d=\"M148 24v-24h3v24z\"/></svg>"
        );
    }

    #[test]
    fn bars_show_no_more_than_the_newest() {
        let mut points = vec![point(false, None); 5];
        points.extend(vec![point(true, Some(u32::MAX)); BARS]);
        let html = bars(&points);
        assert_eq!(html.as_str().matches('M').count(), BARS);
        assert!(!html.as_str().contains("down"));
        assert!(!bars(&[]).as_str().contains("<path"));
    }

    /// Steps of a minute, each of one check: the time it took, or `None` when it failed.
    fn steps(checks: &[Option<u32>]) -> Vec<Summary> {
        (0..)
            .zip(checks)
            .map(|(n, millis)| {
                let millis = millis.map(i64::from);
                Summary {
                    checks: 1,
                    failures: i64::from(millis.is_none()),
                    timed: i64::from(millis.is_some()),
                    millis_sum: millis.unwrap_or(0),
                    millis_p95: millis,
                    ..Summary::new(n * 60_000)
                }
            })
            .collect()
    }

    #[test]
    fn the_line_is_broken_by_a_failure_and_by_a_long_gap() {
        let mut given = steps(&[Some(10), Some(20), None, Some(30), Some(40), Some(50), Some(60)]);
        given[4] = Summary::new(given[4].start_at);
        let places = |apart| -> Vec<Vec<usize>> {
            runs(&given, apart)
                .into_iter()
                .map(|run| run.into_iter().map(|(n, _)| n).collect())
                .collect()
        };
        assert_eq!(places(60_000), [vec![0, 1], vec![3], vec![5, 6]]);
        assert_eq!(places(120_000), [vec![0, 1], vec![3, 5, 6]]);
    }

    #[test]
    fn the_scale_is_of_round_numbers_and_holds_the_highest() {
        for (highest, expected) in [
            (0.0, (1, 1)),
            (3.0, (1, 3)),
            (87.0, (50, 2)),
            (100.0, (50, 2)),
            (101.0, (50, 3)),
            (900.0, (500, 2)),
            (4_000.0, (1000, 4)),
            (30_001.0, (10_000, 4)),
        ] {
            assert_eq!(scale(highest), expected, "{highest}");
        }
        let (tick, ticks) = scale(f64::from(u32::MAX));
        assert!((tick * ticks) as f64 >= f64::from(u32::MAX));
    }

    #[test]
    fn a_time_is_in_milliseconds_or_seconds() {
        assert_eq!(duration(86.6), "87 ms");
        assert_eq!(duration(999.7), "1 s");
        assert_eq!(duration(1_250.0), "1.25 s");
        assert_eq!(duration(10_000.0), "10 s");
    }

    #[test]
    fn the_chart_draws_the_times_and_how_each_step_was() {
        let html = response_times(&steps(&[Some(100), Some(200), None, None]), 60_000, 2);
        let html = html.as_str();
        assert!(
            html.contains("<path class=\"times-line\" d=\"M5 600L15 0\"/>"),
            "{html}"
        );
        assert!(
            html.contains("<path class=\"times-area\" d=\"M5 1200L5 600L15 0V1200z\"/>"),
            "{html}"
        );
        assert!(
            html.contains("<rect class=\"up\" x=\"0\" y=\"1230\" width=\"20\" height=\"70\"/>"),
            "{html}"
        );
        assert!(
            html.contains("<rect class=\"down\" x=\"20\" y=\"1230\" width=\"20\" height=\"70\"/>"),
            "{html}"
        );
        assert!(
            html.contains(
                "<title>1970-01-01 00:01 UTC: 200 ms on average, 95 % within 200 ms; 0 of 1 checks failed</title>"
            ),
            "{html}"
        );
        assert!(
            html.contains(">00:00</text>") && html.contains("<g><line x1=\"50.00%\" x2=\"50.00%\" y2=\"100%\"/>"),
            "{html}"
        );
        assert!(!html.contains("style"), "{html}");
    }

    #[test]
    fn a_time_is_written_below_its_step() {
        let places = |count: usize, every: usize| -> Vec<(String, String)> {
            let html = response_times(&steps(&vec![Some(100); count]), 60_000, every);
            let labels = html.as_str().split("<text x=\"").skip(1);
            labels
                .map(|label| {
                    let (x, rest) = label.split_once('"').unwrap();
                    let text = rest.split_once('>').unwrap().1.split_once('<').unwrap().0;
                    (x.to_owned(), text.to_owned())
                })
                .collect()
        };
        let told = |labels: &[(&str, &str)]| -> Vec<(String, String)> {
            labels
                .iter()
                .map(|(x, text)| ((*x).to_owned(), (*text).to_owned()))
                .collect()
        };
        // The running step is one more than the four parts: it moves the others, and has no room for a time.
        assert_eq!(
            places(41, 10),
            told(&[
                ("0.00%", "00:00"),
                ("24.39%", "00:10"),
                ("48.78%", "00:20"),
                ("73.17%", "00:30")
            ])
        );
        assert_eq!(places(4, 2), told(&[("0.00%", "00:00"), ("50.00%", "00:02")]));
    }

    #[test]
    fn a_chart_without_times_has_the_strip_alone() {
        let html = response_times(&steps(&[None]), 60_000, 1);
        assert!(!html.as_str().contains("times-line") && !html.as_str().contains(" ms<"));
        assert!(html.as_str().contains("class=\"down\""));
        response_times(&[], 60_000, 4);
    }
}
