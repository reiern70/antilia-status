//! How a monitor is now, in the same words and colors on every page of an administrator. Issue #9.

use crate::monitor::Monitor;

/// How a monitor is, in the order the totals tell it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Down,
    /// It failed, but not yet often enough to open an incident.
    Failing,
    /// It failed during planned maintenance.
    Maintenance,
    Up,
    /// Nothing was checked yet.
    Unchecked,
    Paused,
}

impl State {
    /// How `monitor` is: `up` is what its last check found, `None` before the first, after which come the
    /// `failures_in_row`, which are counted outside maintenance alone.
    pub fn of(monitor: &Monitor, up: Option<bool>, failures_in_row: u32) -> Self {
        match up {
            _ if monitor.paused => Self::Paused,
            None => Self::Unchecked,
            Some(true) => Self::Up,
            Some(false) if failures_in_row == 0 => Self::Maintenance,
            Some(false) if failures_in_row < monitor.failures_to_open => Self::Failing,
            Some(false) => Self::Down,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Down => "Down",
            Self::Failing => "Failing",
            Self::Maintenance => "Maintenance",
            Self::Up => "Up",
            Self::Unchecked => "Not checked yet",
            Self::Paused => "Paused",
        }
    }

    /// Its class in `antilia.css`.
    pub fn class(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Failing => "partial",
            Self::Maintenance => "planned",
            Self::Up => "up",
            Self::Unchecked | Self::Paused => "none",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Kind;

    #[test]
    fn a_monitor_is_down_after_the_failures_that_open_an_incident() {
        let mut monitor = Monitor::new(Kind::Http);
        assert_eq!(monitor.failures_to_open, 3);
        for (up, failures_in_row, state) in [
            (None, 0, State::Unchecked),
            (Some(true), 0, State::Up),
            (Some(false), 0, State::Maintenance),
            (Some(false), 2, State::Failing),
            (Some(false), 3, State::Down),
        ] {
            assert_eq!(State::of(&monitor, up, failures_in_row), state);
        }
        monitor.paused = true;
        assert_eq!(State::of(&monitor, Some(false), 3), State::Paused);
    }
}
