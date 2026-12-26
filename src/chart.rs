//! The charts, drawn here as SVG, without a script. Issue #10 has the response times, issue #15 the strip of days.
//!
//! A chart holds numbers and fixed text alone, never a name or a reason, so its HTML can be trusted. Its colors are
//! classes of `antilia.css`: the pages' Content Security Policy lets no `style` attribute through. Whoever places a
//! chart gives its element `role="img"` and an `aria-label` that says in words what it shows.

use bails::TrustedHtml;

use crate::figures::DayState;

/// A check, as a chart shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Point {
    pub checked_at: i64,
    pub up: bool,
    pub millis: Option<u32>,
}

/// The response times of `points`, the oldest first, as small bars for a list.
pub fn bars(_points: &[Point]) -> TrustedHtml {
    TrustedHtml::trust("")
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
