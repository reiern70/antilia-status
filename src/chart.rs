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

/// A strip with a mark for each day, the oldest first.
pub fn days(_days: &[DayState]) -> TrustedHtml {
    TrustedHtml::trust("")
}
