//! The public status page. Issue #15.
//!
//! Anyone may open it, and many may at once when something is down. So it keeps no session and no state, and what it
//! shows is read from the database once in [`KEPT_FOR`] for all its readers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::header::{CACHE_CONTROL, HeaderValue};
use bails::{
    Component, ComponentExt, Container, DataPage, Label, ListView, Loaded, PageContext, Result, TrustedHtml,
    TrustedLabel, template,
};
use chrono::DateTime;
use tokio::sync::Mutex;

use crate::chart;
use crate::figures::{self, DayState, Summary};
use crate::maintenance::PublicMaintenance;
use crate::pages::{database, store};
use crate::store::Store;
use crate::store::public::{Public, PublicIncident, PublicMonitor, PublicState};

/// How long what the page shows is kept, here and in the caches of the readers.
const KEPT_FOR: Duration = Duration::from_secs(10);
const CACHED: &str = "public, max-age=10";
const DAY: i64 = 24 * 60 * 60 * 1000;
/// The days of a strip, today among them.
const DAYS: i64 = 90;
/// How long before it starts a maintenance is announced.
const ANNOUNCED: i64 = 7 * DAY;

#[template("status.html")]
struct StatusView;

/// What the page shows, ready to be written.
#[derive(Debug, Default)]
pub struct Shown {
    at: i64,
    maintenances: Vec<PublicMaintenance>,
    groups: Vec<Group>,
    open: Vec<PublicIncident>,
    closed: Vec<PublicIncident>,
}

#[derive(Debug)]
struct Group {
    name: String,
    services: Vec<Service>,
}

#[derive(Debug)]
struct Service {
    name: String,
    state: PublicState,
    strip: TrustedHtml,
    /// The strip in words.
    words: String,
    uptime: String,
}

/// What the page last showed, which the requests share.
#[derive(Clone, Default)]
pub struct Kept(Arc<Mutex<Option<(Instant, Arc<Shown>)>>>);

impl Kept {
    /// What to show: what was kept, or read from `store` when that is too old. The others wait for the one who reads.
    async fn get(&self, store: &Store) -> Result<Arc<Shown>, sqlx::Error> {
        let mut kept = self.0.lock().await;
        if let Some((read_at, shown)) = &*kept
            && read_at.elapsed() < KEPT_FOR
        {
            return Ok(shown.clone());
        }
        let shown = Arc::new(Shown::read(store, crate::now()).await?);
        *kept = Some((Instant::now(), shown.clone()));
        Ok(shown)
    }
}

impl Shown {
    async fn read(store: &Store, now: i64) -> Result<Self, sqlx::Error> {
        let first_day = (now.div_euclid(DAY) - DAYS + 1) * DAY;
        let maintenances = store.public_maintenances(now, now + ANNOUNCED).await?;
        Ok(Self::new(now, store.public(now, first_day).await?, maintenances))
    }

    fn new(at: i64, public: Public, maintenances: Vec<PublicMaintenance>) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        for monitors in public.monitors.chunk_by(|a, b| a.group == b.group) {
            let name = match monitors[0].group.as_str() {
                "" if groups.is_empty() => "Services",
                "" => "Other services",
                name => name,
            };
            groups.push(Group {
                name: name.to_owned(),
                services: monitors.iter().map(|monitor| Service::new(monitor, at)).collect(),
            });
        }
        Self {
            at,
            maintenances,
            groups,
            open: public.open,
            closed: public.closed,
        }
    }

    /// How everything is together, and its class.
    fn overall(&self) -> (&'static str, &'static str) {
        let states: Vec<_> = self
            .groups
            .iter()
            .flat_map(|group| &group.services)
            .map(|service| service.state)
            .collect();
        let down = states.iter().filter(|state| **state == PublicState::Down).count();
        if down > 0 && down == states.len() {
            ("No service is up.", "down")
        } else if down > 0 {
            ("Some services are down.", "down")
        } else if !self.open.is_empty() {
            ("There is an open incident.", "partial")
        } else if states.contains(&PublicState::Maintenance) {
            ("There is planned maintenance now.", "planned")
        } else if states.is_empty() {
            ("No service is shown here yet.", "soft")
        } else if states.iter().all(|state| *state == PublicState::Up) {
            ("All services are up.", "up")
        } else if states.contains(&PublicState::Up) {
            ("All services checked now are up.", "up")
        } else {
            ("No service is checked now.", "soft")
        }
    }
}

impl Service {
    fn new(monitor: &PublicMonitor, now: i64) -> Self {
        let days = figures::days(&monitor.days, now);
        Self {
            name: monitor.name.clone(),
            state: monitor.state,
            strip: chart::days(&days),
            words: in_words(&days),
            uptime: Summary::sum(monitor.days.iter().copied()).uptime().map_or_else(
                || "No data yet".into(),
                |uptime| format!("{} up", figures::percent(uptime)),
            ),
        }
    }

    fn state(&self) -> (&'static str, &'static str) {
        match self.state {
            PublicState::Up => ("Up", "up"),
            PublicState::Down => ("Down", "down"),
            PublicState::Maintenance => ("In maintenance", "planned"),
            PublicState::Paused => ("Not checked now", "soft"),
            PublicState::New => ("Not checked yet", "soft"),
        }
    }
}

/// `The last 90 days: 87 without failures, 1 with some failures, 2 without data.`
fn in_words(days: &[DayState]) -> String {
    let parts: Vec<String> = [
        (DayState::Good, "without failures"),
        (DayState::Partial, "with some failures"),
        (DayState::Bad, "with many failures"),
        (DayState::Maintenance, "in maintenance"),
        (DayState::NoData, "without data"),
    ]
    .into_iter()
    .filter_map(|(state, words)| {
        let count = days.iter().filter(|day| **day == state).count();
        (count > 0).then(|| format!("{count} {words}"))
    })
    .collect();
    format!("The last {} days: {}.", days.len(), parts.join(", "))
}

/// `26 Dec 2026, 14:05 UTC`, or nothing for a time no calendar has.
fn time(at: i64) -> String {
    DateTime::from_timestamp_millis(at).map_or_else(String::new, |at| at.format("%-d %b %Y, %H:%M UTC").to_string())
}

/// `less than a minute`, `5 min`, `2 h 5 min` or `3 d 4 h`.
fn duration(millis: i64) -> String {
    let minutes = millis.max(0) / 60_000;
    let (hours, days) = (minutes / 60, minutes / (24 * 60));
    let pair = |big: i64, unit: &str, small: i64, small_unit: &str| match small {
        0 => format!("{big} {unit}"),
        _ => format!("{big} {unit} {small} {small_unit}"),
    };
    match minutes {
        0 => "less than a minute".into(),
        _ if hours == 0 => format!("{minutes} min"),
        _ if days == 0 => pair(hours, "h", minutes % 60, "min"),
        _ => pair(days, "d", hours % 24, "h"),
    }
}

type View = Loaded<(), Arc<Shown>>;

/// The keys of the rows of a list: their places in it.
fn places(count: usize) -> Vec<usize> {
    (0..count).collect()
}

/// An incident of the list that `list` gives.
fn incident(list: fn(&Shown) -> &[PublicIncident], at: usize) -> impl Component<View> {
    status_view::Incident {
        title: Label::new(move |page: &View| list(page.data())[at].title.clone()),
        monitor: Label::new(move |page: &View| {
            let monitor = list(page.data())[at].monitor.as_deref();
            monitor.map_or_else(String::new, |name| format!("{name} · "))
        }),
        period: Label::new(move |page: &View| {
            let incident = &list(page.data())[at];
            let opened = time(incident.opened_at);
            match incident.closed_at {
                Some(closed) => format!("{opened}, lasted {}", duration(closed - incident.opened_at)),
                None => format!("Since {opened}"),
            }
        }),
        notes: ListView::new(
            move |page: &View| places(list(page.data())[at].notes.len()),
            move |note: usize| status_view::incident::Notes {
                at: Label::new(move |page: &View| time(list(page.data())[at].notes[note].written_at)),
                text: Label::new(move |page: &View| list(page.data())[at].notes[note].text.clone())
                    .multi_line()
                    .links(),
            },
        ),
    }
}

pub struct StatusPage;

impl DataPage for StatusPage {
    type Params = ();
    type State = ();
    type Data = Arc<Shown>;

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    async fn load(_state: &(), cx: &PageContext<'_>) -> Result<Arc<Shown>> {
        let store = store(cx.extension())?;
        let kept = cx.extension::<Kept>().cloned().unwrap_or_default();
        let shown = kept.get(&store).await.map_err(database)?;
        cx.set_header(CACHE_CONTROL, HeaderValue::from_static(CACHED))?;
        Ok(shown)
    }

    fn build(_page: &View) -> Box<dyn Component<View>> {
        Box::new(StatusView {
            overall: Label::new(|page: &View| page.data().overall().0).append_attribute(
                "class",
                |page: &View| page.data().overall().1,
                " ",
            ),
            planned: Container::new(status_view::Planned {
                rows: ListView::new(
                    |page: &View| places(page.data().maintenances.len()),
                    |at: usize| status_view::planned::Rows {
                        title: Label::new(move |page: &View| page.data().maintenances[at].title.clone()),
                        when: Label::new(move |page: &View| {
                            if page.data().maintenances[at].starts_at <= page.data().at {
                                "On now:"
                            } else {
                                "Planned:"
                            }
                        }),
                        period: Label::new(move |page: &View| {
                            let maintenance = &page.data().maintenances[at];
                            maintenance.period().shown(&maintenance.zone)
                        }),
                        monitors: Label::new(move |page: &View| page.data().maintenances[at].monitors.join(", ")),
                    },
                ),
            })
            .visible_when(|page: &View| !page.data().maintenances.is_empty()),
            open: Container::new(status_view::Open {
                rows: ListView::new(
                    |page: &View| places(page.data().open.len()),
                    |at: usize| status_view::open::Rows {
                        incident: incident(|shown| &shown.open, at),
                    },
                ),
            })
            .visible_when(|page: &View| !page.data().open.is_empty()),
            groups: ListView::new(
                |page: &View| places(page.data().groups.len()),
                |group: usize| status_view::Groups {
                    name: Label::new(move |page: &View| page.data().groups[group].name.clone()),
                    monitors: ListView::new(
                        move |page: &View| places(page.data().groups[group].services.len()),
                        move |at: usize| {
                            let service = move |page: &View, read: fn(&Service) -> String| {
                                read(&page.data().groups[group].services[at])
                            };
                            status_view::groups::Monitors {
                                name: Label::new(move |page: &View| service(page, |service| service.name.clone())),
                                state: Label::new(move |page: &View| service(page, |service| service.state().0.into()))
                                    .append_attribute(
                                        "class",
                                        move |page: &View| service(page, |service| service.state().1.into()),
                                        " ",
                                    ),
                                days: TrustedLabel::new(move |page: &View| {
                                    page.data().groups[group].services[at].strip.clone()
                                })
                                .set_attribute("aria-label", move |page: &View| {
                                    service(page, |service| service.words.clone())
                                }),
                                uptime: Label::new(move |page: &View| service(page, |service| service.uptime.clone())),
                            }
                        },
                    ),
                },
            ),
            closed: Container::new(status_view::Closed {
                rows: ListView::new(
                    |page: &View| places(page.data().closed.len()),
                    |at: usize| status_view::closed::Rows {
                        incident: incident(|shown| &shown.closed, at),
                    },
                ),
            })
            .visible_when(|page: &View| !page.data().closed.is_empty()),
            at: Label::new(|page: &View| time(page.data().at)),
        })
    }

    /// It takes no events, so it needs neither a session nor a stored page, and caches may share it.
    fn stateless() -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(name: &str, group: &str, state: PublicState) -> PublicMonitor {
        PublicMonitor {
            id: 1,
            name: name.into(),
            group: group.into(),
            state,
            days: Vec::new(),
        }
    }

    fn overall(states: &[PublicState]) -> &'static str {
        let monitors = states.iter().map(|state| monitor("Shop", "", *state)).collect();
        let public = Public {
            monitors,
            ..Public::default()
        };
        Shown::new(0, public, Vec::new()).overall().0
    }

    #[test]
    fn the_first_line_says_how_everything_is() {
        use PublicState::{Down, Maintenance, New, Paused, Up};
        assert_eq!(overall(&[]), "No service is shown here yet.");
        assert_eq!(overall(&[Up, Up]), "All services are up.");
        assert_eq!(overall(&[Up, Paused]), "All services checked now are up.");
        assert_eq!(overall(&[New, Paused]), "No service is checked now.");
        assert_eq!(overall(&[Up, Maintenance]), "There is planned maintenance now.");
        assert_eq!(overall(&[Up, Down, Maintenance]), "Some services are down.");
        assert_eq!(overall(&[Down, Down]), "No service is up.");
    }

    #[test]
    fn services_without_a_group_are_named_by_what_is_around_them() {
        let names = |monitors| {
            let public = Public {
                monitors,
                ..Public::default()
            };
            let groups = Shown::new(0, public, Vec::new()).groups;
            groups.into_iter().map(|group| group.name).collect::<Vec<_>>()
        };
        let (up, shop) = (PublicState::Up, "Shop");
        assert_eq!(names(vec![monitor(shop, "", up)]), ["Services"]);
        assert_eq!(
            names(vec![monitor(shop, "Web", up), monitor("Mail", "", up)]),
            ["Web", "Other services"]
        );
    }

    #[test]
    fn times_and_durations_are_written_short() {
        assert_eq!(time(1_798_293_900_000), "26 Dec 2026, 14:05 UTC");
        assert_eq!(time(i64::MAX), "");
        for (minutes, text) in [
            (-5, "less than a minute"),
            (0, "less than a minute"),
            (59, "59 min"),
            (60, "1 h"),
            (125, "2 h 5 min"),
            (24 * 60, "1 d"),
            (76 * 60 + 3, "3 d 4 h"),
        ] {
            assert_eq!(duration(minutes * 60_000), text);
        }
    }

    #[test]
    fn a_strip_is_told_in_words() {
        assert_eq!(
            in_words(&[DayState::NoData, DayState::Good, DayState::Good, DayState::Bad]),
            "The last 4 days: 2 without failures, 1 with many failures, 1 without data."
        );
    }
}
