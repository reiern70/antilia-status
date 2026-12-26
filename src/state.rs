//! How a monitor is now. Issue #9. One rule for the pages of an administrator and for the public one, which says it in
//! fewer words.

/// How a monitor is, in the order the totals tell it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    /// Its checks opened an incident, which is still open.
    Down,
    /// It failed, but not yet often enough to open an incident.
    Failing,
    /// Its checks cannot be made, so nobody knows. An open incident is still told.
    CannotCheck,
    /// A planned maintenance is on, whether it answers or not.
    Maintenance,
    Up,
    /// Nothing was checked yet, or not with the settings it has now.
    #[default]
    Unchecked,
    Paused,
}

/// What tells how a monitor is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub paused: bool,
    /// Whether a planned maintenance of it is on.
    pub in_maintenance: bool,
    /// Whether its checks have an incident open.
    pub incident_open: bool,
    /// Whether its last check could not be made.
    pub cannot_check: bool,
    /// What its last check found, `None` before the first.
    pub up: Option<bool>,
}

impl State {
    pub fn of(facts: Facts) -> Self {
        match facts.up {
            _ if facts.paused => Self::Paused,
            _ if facts.in_maintenance => Self::Maintenance,
            _ if facts.incident_open => Self::Down,
            _ if facts.cannot_check => Self::CannotCheck,
            None => Self::Unchecked,
            Some(true) => Self::Up,
            Some(false) => Self::Failing,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Down => "Down",
            Self::Failing => "Failing",
            Self::CannotCheck => "Cannot be checked",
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
            Self::Failing | Self::CannotCheck => "partial",
            Self::Maintenance => "planned",
            Self::Up => "up",
            Self::Unchecked | Self::Paused => "none",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_a_maintenance_and_an_incident_come_before_the_last_result() {
        let checked = |up| Facts { up, ..Facts::default() };
        assert_eq!(State::of(checked(None)), State::Unchecked);
        assert_eq!(State::of(checked(Some(true))), State::Up);
        assert_eq!(State::of(checked(Some(false))), State::Failing);
        for up in [None, Some(true), Some(false)] {
            let mut facts = Facts {
                cannot_check: true,
                ..checked(up)
            };
            assert_eq!(State::of(facts), State::CannotCheck);
            facts.incident_open = true;
            assert_eq!(State::of(facts), State::Down);
            facts.in_maintenance = true;
            assert_eq!(State::of(facts), State::Maintenance);
            facts.paused = true;
            assert_eq!(State::of(facts), State::Paused);
        }
    }
}
