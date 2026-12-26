//! One monitor: its response times, uptime and results. Issue #10.

use bails::{
    Component, ComponentExt, Container, DataPage, Error, ErrorKind, EventContext, Handle, Label, Link, ListView,
    Loaded, PageContext, PageLink, Result, TrustedLabel, template,
};
use serde::{Deserialize, Serialize};

use crate::bell::{CHANGED, Changes};
use crate::chart;
use crate::checks::Checker;
use crate::figures::{self, DAY, HOUR, Summary, last_day, percent};
use crate::incidents::Incident;
use crate::monitor::Monitor;
use crate::now;
use crate::pages::incident::IncidentPage;
use crate::pages::incidents::when;
use crate::pages::monitor_form::{MonitorFormPage, MonitorFormParams};
use crate::pages::{Id, admin_layout, database, plugins, store, time};
use crate::plugins::Plugins;
use crate::state::State;
use crate::store::{Keep, MonitorState, Span, Store, StoredResult};

const MINUTE: i64 = 60 * 1000;

/// How many results are shown at first, how many more each time, and at most.
const RESULTS: u32 = 50;
const MOST_RESULTS: u32 = 500;

/// The most incidents shown, the newest.
const INCIDENTS: u32 = 20;

/// What a dash stands for: nothing was measured.
const NOTHING: &str = "–";

#[template("monitor.html")]
struct MonitorView;

/// The period the page shows, until now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Period {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Period {
    const ALL: [Self; 5] = [Self::Day, Self::Week, Self::Month, Self::Quarter, Self::Year];

    fn name(self) -> &'static str {
        match self {
            Self::Day => "24 hours",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::Quarter => "90 days",
            Self::Year => "1 year",
        }
    }

    /// The length of a step of the chart. `interval` is the time between two checks: a step is not shorter, or most
    /// would be empty.
    fn step(self, interval: i64) -> i64 {
        match self {
            Self::Day => [5, 10, 15, 30]
                .map(|minutes| minutes * MINUTE)
                .into_iter()
                .find(|step| *step >= interval)
                .unwrap_or(HOUR),
            Self::Week => HOUR,
            Self::Month => 4 * HOUR,
            Self::Quarter | Self::Year => DAY,
        }
    }

    /// When it begins at `now`, and how many steps of `step` it has, the running one among them.
    fn since(self, step: i64, now: i64) -> (i64, u16) {
        let running = now.div_euclid(step);
        let first = match self {
            Self::Day => last_day(now).div_euclid(step),
            Self::Week => running + 1 - 7 * 24,
            Self::Month => running + 1 - 30 * 6,
            Self::Quarter => running + 1 - 90,
            Self::Year => running + 1 - 365,
        };
        (first * step, u16::try_from(running + 1 - first).unwrap_or(u16::MAX))
    }

    /// How many times are written below the chart.
    fn labels(self) -> usize {
        match self {
            Self::Day => 4,
            Self::Week => 7,
            Self::Month | Self::Quarter => 6,
            Self::Year => 5,
        }
    }
}

/// What the page keeps: which monitor, and what of it the administrator looks at.
#[derive(Serialize, Deserialize)]
pub struct Looking {
    id: i64,
    period: Period,
    failures_only: bool,
    results: u32,
}

/// What each request loads.
pub struct Found {
    monitor: Monitor,
    state: State,
    known: Option<MonitorState>,
    /// The period's steps, for the chart, and all of them as one.
    steps: Vec<Summary>,
    sum: Summary,
    incidents: Vec<Incident>,
    results: Vec<StoredResult>,
    /// What there is to say of what expires soon.
    warning: Option<String>,
}

type Shown = Loaded<Looking, Found>;

/// The part of the page that changes: all of it.
const LIVE: Handle = Handle::new();

pub struct MonitorPage;

impl DataPage for MonitorPage {
    type Params = Id;
    type State = Looking;
    type Data = Found;

    async fn init(params: Id, _cx: &PageContext<'_>) -> Result<Looking> {
        Ok(Looking {
            id: params.id,
            period: Period::Day,
            failures_only: false,
            results: RESULTS,
        })
    }

    async fn load(looking: &Looking, cx: &PageContext<'_>) -> Result<Found> {
        find(
            &store(cx.extension())?,
            &plugins(cx.extension::<Checker>())?,
            looking,
            now(),
        )
        .await
        .map_err(database)?
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no such monitor"))
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        use monitor_view::live;

        Box::new(MonitorView {
            layout: admin_layout(),
            live: Container::new(monitor_view::Live {
                name: Label::new(|page: &Shown| page.data().monitor.name.clone()),
                state: Label::new(|page: &Shown| page.data().state.word()).append_attribute(
                    "class",
                    |page: &Shown| page.data().state.class(),
                    " ",
                ),
                edit: PageLink::to::<MonitorFormPage>(|page: &Shown| MonitorFormParams {
                    id: Some(page.id),
                    kind: None,
                }),
                address: Label::new(|page: &Shown| page.data().monitor.address.clone()),
                last: Label::new(|page: &Shown| last(page.data())),
                certificate: Label::new(|page: &Shown| page.data().warning.clone().unwrap_or_default())
                    .visible_when(|page: &Shown| page.data().warning.is_some()),
                periods: ListView::new(
                    |_: &Shown| (0..Period::ALL.len()).collect::<Vec<_>>(),
                    |n: usize| live::Periods {
                        choose: Link::new(move |page: &mut Shown, cx: &mut EventContext<'_>| {
                            page.period = Period::ALL[n];
                            page.results = RESULTS;
                            cx.add(&LIVE);
                        })
                        .with_children(live::periods::Choose {
                            period: Label::new(move |_: &Shown| Period::ALL[n].name()),
                        })
                        .set_attribute("aria-current", move |page: &Shown| {
                            (page.period == Period::ALL[n]).then_some("true")
                        }),
                    },
                ),
                uptime: Label::new(|page: &Shown| page.data().sum.uptime().map_or(NOTHING.into(), percent)),
                average: Label::new(|page: &Shown| page.data().sum.average().map_or(NOTHING.into(), chart::duration)),
                p95: Label::new(|page: &Shown| slowest(&page.data().sum).unwrap_or_else(|| NOTHING.into())),
                failed: Label::new(|page: &Shown| {
                    let sum = &page.data().sum;
                    format!("{} of {}", sum.failures, sum.counted())
                }),
                chart: TrustedLabel::new(|page: &Shown| {
                    let interval = i64::from(page.data().monitor.interval_s) * 1000;
                    // A step and a half, so that a check a little late does not break the line.
                    let apart = page.period.step(interval).max(interval).saturating_mul(3) / 2;
                    chart::response_times(&page.data().steps, apart, page.period.labels())
                })
                .set_attribute("aria-label", |page: &Shown| described(page.period, &page.data().sum)),
                no_incidents: Container::empty().visible_when(|page: &Shown| page.data().incidents.is_empty()),
                incidents: ListView::new(
                    |page: &Shown| {
                        page.data()
                            .incidents
                            .iter()
                            .map(|incident| incident.id)
                            .collect::<Vec<_>>()
                    },
                    |id: i64| live::Incidents {
                        open: PageLink::to::<IncidentPage>(move |_: &Shown| Id { id }).with_children(
                            live::incidents::Open {
                                title: Label::new(move |page: &Shown| {
                                    incident(page, id)
                                        .map(|incident| incident.title.clone())
                                        .unwrap_or_default()
                                }),
                            },
                        ),
                        when: Label::new(move |page: &Shown| incident(page, id).map(when).unwrap_or_default()),
                        reason: Label::new(move |page: &Shown| {
                            incident(page, id)
                                .and_then(|incident| incident.reason.clone())
                                .unwrap_or_default()
                        })
                        .visible_when(move |page: &Shown| {
                            incident(page, id).is_some_and(|incident| incident.reason.is_some())
                        }),
                    },
                ),
                only_failures: Link::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                    page.failures_only = !page.failures_only;
                    page.results = RESULTS;
                    cx.add(&LIVE);
                })
                .with_children(live::OnlyFailures {
                    which: Label::new(|page: &Shown| {
                        if page.failures_only {
                            "Show all the results"
                        } else {
                            "Show the failures alone"
                        }
                    }),
                }),
                kept: Label::new(|_: &Shown| format!("Each result is kept for {} days.", Keep::default().results))
                    .visible_when(|page: &Shown| !matches!(page.period, Period::Day | Period::Week)),
                no_results: Label::new(|page: &Shown| {
                    if page.failures_only {
                        "No check failed in this time."
                    } else {
                        "Nothing was checked in this time."
                    }
                })
                .visible_when(|page: &Shown| page.data().results.is_empty()),
                table: Container::new(live::Table {
                    results: ListView::new(
                        |page: &Shown| (0..page.data().results.len()).collect::<Vec<_>>(),
                        |n: usize| live::table::Results {
                            time: Label::new(move |page: &Shown| {
                                result(page, n)
                                    .map(|result| time(result.checked_at))
                                    .unwrap_or_default()
                            }),
                            result: Label::new(move |page: &Shown| result(page, n).map(outcome).unwrap_or_default().1)
                                .set_attribute("class", move |page: &Shown| {
                                    result(page, n).map(outcome).unwrap_or_default().0
                                }),
                            response: Label::new(move |page: &Shown| {
                                result(page, n)
                                    .and_then(|result| result.millis)
                                    .map(|millis| chart::duration(millis.into()))
                                    .unwrap_or_default()
                            }),
                            status: Label::new(move |page: &Shown| {
                                result(page, n)
                                    .and_then(|result| result.status)
                                    .map(|status| status.to_string())
                                    .unwrap_or_default()
                            }),
                            reason: Label::new(move |page: &Shown| {
                                result(page, n)
                                    .and_then(|result| result.reason.clone())
                                    .unwrap_or_default()
                            }),
                        },
                    ),
                })
                .visible_when(|page: &Shown| !page.data().results.is_empty()),
                more: Link::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                    page.results = page.results.saturating_add(RESULTS).min(MOST_RESULTS);
                    cx.add(&LIVE);
                })
                .visible_when(|page: &Shown| {
                    page.results < MOST_RESULTS && page.data().results.len() >= page.results as usize
                }),
            })
            .on_topic(
                CHANGED,
                |page: &mut Shown, cx: &mut EventContext<'_>, changes: Changes| {
                    if changes.all || changes.monitors.contains(&page.id) {
                        cx.add(&LIVE);
                    } else {
                        cx.keep_page();
                    }
                },
            )
            .handle(LIVE),
        })
    }
}

/// What the page shows of `looking` at `now`; `None` when there is no such monitor.
async fn find(store: &Store, plugins: &Plugins, looking: &Looking, now: i64) -> Result<Option<Found>, sqlx::Error> {
    let id = looking.id;
    let Some(monitor) = store.monitor(id).await? else {
        return Ok(None);
    };
    let step = looking.period.step(i64::from(monitor.interval_s) * 1000);
    let (from, count) = looking.period.since(step, now);
    let to = now.saturating_add(1);
    let (rows, sum) = match looking.period {
        Period::Day => store.steps(id, from, to, step).await?,
        Period::Week | Period::Month | Period::Quarter | Period::Year => {
            let span = if step < DAY { Span::Hour } else { Span::Day };
            let rows = store.summaries(id, span, from, to).await?;
            let sum = Summary::sum(rows.iter().copied());
            (rows, sum)
        }
    };
    let known = store.state(id).await?;
    let expires_at = known.as_ref().and_then(|known| known.expires_at);
    Ok(Some(Found {
        warning: plugins.warning(&monitor, expires_at, now),
        state: store.states(Some(id), now).await?.remove(&id).unwrap_or_default(),
        known,
        steps: figures::last(&rows, step, count, now),
        sum,
        incidents: store.incidents_of(id, INCIDENTS).await?,
        results: store
            .results(id, from, to, looking.failures_only, looking.results.min(MOST_RESULTS))
            .await?,
        monitor,
    }))
}

/// The last check in words: `Last checked 2026-12-26 14:05 UTC: 87 ms`, and before it why none can be made now.
fn last(found: &Found) -> String {
    let Some(state) = &found.known else {
        return String::new();
    };
    let cannot = match &state.cannot_check {
        Some(reason) => format!("It cannot be checked: {reason} "),
        None => String::new(),
    };
    let Some(checked_at) = state.checked_at else {
        return cannot;
    };
    let found = match (state.up, &state.reason, state.millis) {
        (Some(false), Some(reason), _) => format!(": {reason}"),
        (Some(true), _, Some(millis)) => format!(": {}", chart::duration(millis.into())),
        _ => String::new(),
    };
    format!("{cannot}Last checked {}{found}", time(checked_at))
}

#[allow(clippy::cast_precision_loss)]
fn slowest(sum: &Summary) -> Option<String> {
    sum.millis_p95.map(|millis| chart::duration(millis as f64))
}

/// The chart in words, for those who do not see it.
fn described(period: Period, sum: &Summary) -> String {
    let mut text = format!("Response times of the last {}", period.name());
    match (sum.average(), slowest(sum)) {
        (Some(average), Some(slowest)) => {
            text += &format!(": {} on average, 95 % within about {slowest}", chart::duration(average));
        }
        _ => text += ": none",
    }
    text + &format!(". {} of {} checks failed.", sum.failures, sum.counted())
}

fn incident(page: &Shown, id: i64) -> Option<&Incident> {
    page.data().incidents.iter().find(|incident| incident.id == id)
}

fn result(page: &Shown, n: usize) -> Option<&StoredResult> {
    page.data().results.get(n)
}

/// How a check went: the class of its color, and the word for it.
fn outcome(result: &StoredResult) -> (&'static str, &'static str) {
    match (result.up, result.maintenance) {
        (true, false) => ("up", "Good"),
        (true, true) => ("planned", "Good, in maintenance"),
        (false, false) => ("down", "Failed"),
        (false, true) => ("planned", "Failed, in maintenance"),
    }
}
