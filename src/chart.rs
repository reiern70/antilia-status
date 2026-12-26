//! The charts, drawn here as SVG, without a script. Issue #10 has the response times, issue #15 the strip of days.
//!
//! A chart holds numbers and fixed text alone, never a name or a reason, so its HTML can be trusted. Its colors are
//! classes of `antilia.css`: the pages' Content Security Policy lets no `style` attribute through. Whoever places a
//! chart gives its element `role="img"` and an `aria-label` that says in words what it shows.

use std::fmt::Write as _;

use bails::TrustedHtml;

use crate::figures::DayState;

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

/// A strip with a mark for each day, the oldest first.
pub fn days(_days: &[DayState]) -> TrustedHtml {
    TrustedHtml::trust("")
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
}
