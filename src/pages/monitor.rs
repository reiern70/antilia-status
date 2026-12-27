//! One monitor: its response times, uptime and results. Issue #10.

use antilia_widgets::fields;
use antilia_widgets::table::{AntiliaTable, Column, JsonRows, Place, Reading, TableData, TableState};
use bails::data::{DataProvider, Query, SortOrder};
use bails::{
    Component, ComponentExt, Container, DataPage, Error, ErrorKind, EventContext, Handle, InState, Keyed, Label, Link,
    ListView, Loaded, PageContext, PageLink, Result, TrustedLabel, lens, template,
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
use crate::store::{Keep, MonitorState, ResultOrder, Span, Store, StoredResult, Wanted};

const MINUTE: i64 = 60 * 1000;

/// How many results the table shows at once, unless another number of these is chosen.
const PER_PAGE: u64 = 25;
const PER_PAGE_CHOICES: [u64; 3] = [PER_PAGE, 50, 100];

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

    /// How many steps of `step` there are from one time below the chart to the next.
    fn labels(self, step: i64) -> usize {
        let every = match self {
            Self::Day => 6 * HOUR,
            Self::Week => DAY,
            Self::Month => 5 * DAY,
            Self::Quarter => 15 * DAY,
            Self::Year => 73 * DAY,
        };
        usize::try_from(every / step).unwrap_or(1)
    }

    /// From when until when it is at `now`, with the length of a step of the chart and how many there are.
    fn span(self, monitor: &Monitor, now: i64) -> (i64, i64, i64, u16) {
        let step = self.step(i64::from(monitor.interval_s) * 1000);
        let (from, count) = self.since(step, now);
        (from, now.saturating_add(1), step, count)
    }
}

/// Which monitor the page shows, and what of it the administrator looks at.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Looked {
    id: i64,
    period: Period,
    failures_only: bool,
}

/// What the page keeps.
#[derive(Serialize, Deserialize)]
pub struct Looking {
    /// The part of the results that is shown and its order; and what the whole page is of, which filters them.
    table: TableState<Looked>,
}

impl Looking {
    fn at(&self) -> &Looked {
        self.table.filter()
    }

    /// Looks at what `change` makes of it, from the first page of the results.
    fn look(&mut self, change: impl FnOnce(&mut Looked)) {
        let mut looked = self.at().clone();
        change(&mut looked);
        self.table.set_filter(looked);
    }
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
    results: TableData<Row>,
    /// What there is to say of what expires soon.
    warning: Option<String>,
}

/// A result as the table shows it.
#[derive(Clone, Serialize)]
pub struct Row {
    id: i64,
    time: String,
    result: &'static str,
    /// The class of the result in `antilia.css`.
    class: &'static str,
    response: String,
    status: String,
    reason: String,
}

impl Keyed for Row {
    type Key = i64;

    fn key(&self) -> i64 {
        self.id
    }
}

impl From<StoredResult> for Row {
    fn from(result: StoredResult) -> Self {
        let (class, word) = outcome(&result);
        Self {
            id: result.id,
            time: time(result.checked_at),
            result: word,
            class,
            response: result
                .millis
                .map(|millis| chart::duration(millis.into()))
                .unwrap_or_default(),
            status: result.status.map(|status| status.to_string()).unwrap_or_default(),
            reason: result.reason.unwrap_or_default(),
        }
    }
}

/// The results of the period, as the table asks for them.
struct Results;

impl Results {
    async fn wanted(looked: &Looked, cx: &PageContext<'_>) -> Result<(Store, Wanted)> {
        let store = store(cx.extension())?;
        let monitor = store.monitor(looked.id).await.map_err(database)?;
        let monitor = monitor.ok_or_else(no_monitor)?;
        let (from, to, ..) = looked.period.span(&monitor, now());
        let wanted = Wanted {
            monitor: looked.id,
            from,
            to,
            failures_only: looked.failures_only,
        };
        Ok((store, wanted))
    }
}

impl DataProvider for Results {
    type Row = Row;
    type Filter = Looked;

    async fn count(&self, looked: &Looked, cx: &PageContext<'_>) -> Result<u64> {
        let (store, wanted) = Self::wanted(looked, cx).await?;
        store.count_results(wanted).await.map_err(database)
    }

    async fn rows(&self, query: &Query<'_, Looked>, cx: &PageContext<'_>) -> Result<Vec<Row>> {
        let sort = query.sort.map(|sort| (sort.key.as_str(), sort.order));
        let order = match sort {
            Some(("time", SortOrder::Ascending)) => ResultOrder::OldestFirst,
            Some(("response", SortOrder::Ascending)) => ResultOrder::FastestFirst,
            Some(("response", SortOrder::Descending)) => ResultOrder::SlowestFirst,
            _ => ResultOrder::NewestFirst,
        };
        let (store, wanted) = Self::wanted(query.filter, cx).await?;
        let found = store.results(wanted, order, query.count, query.first).await;
        Ok(found.map_err(database)?.into_iter().map(Row::from).collect())
    }

    async fn row(&self, id: &i64, cx: &PageContext<'_>) -> Result<Option<Row>> {
        let found = store(cx.extension())?.result(*id).await;
        Ok(found.map_err(database)?.map(Row::from))
    }
}

fn reading() -> Reading {
    Reading::new().per_page(PER_PAGE).sortable(["time", "response"])
}

fn no_monitor() -> Error {
    Error::new(ErrorKind::NotFound, "there is no such monitor")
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
            table: TableState::new(Looked {
                id: params.id,
                period: Period::Day,
                failures_only: false,
            }),
        })
    }

    async fn load(looking: &Looking, cx: &PageContext<'_>) -> Result<Found> {
        let results = reading().load(&Results, &looking.table, cx).await?;
        let plugins = plugins(cx.extension::<Checker>())?;
        find(&store(cx.extension())?, &plugins, looking.at(), results, now())
            .await
            .map_err(database)?
            .ok_or_else(no_monitor)
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        use monitor_view::live;

        let table = AntiliaTable::new(InState(lens!(Looking => table)), |page: &Shown| &page.data().results)
            .columns(live::some::Table {
                time: Column::new(fields!(Row: time)).header("results-time").sortable("time"),
                result: Column::new(fields!(Row: result, class)).header("results-result"),
                response: Column::new(fields!(Row: response))
                    .header("results-response")
                    .sortable("response"),
                status: Column::new(fields!(Row: status)).header("results-status"),
                reason: Column::new(fields!(Row: reason)).header("results-reason"),
            })
            .json_rows(JsonRows::new(reading(), Results))
            // Their widths would be fixed in pixels, that of a long reason too.
            .resizable_columns(None)
            .rows_per_page(PER_PAGE_CHOICES)
            .navigation(Place::Top);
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
                    id: Some(page.at().id),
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
                            page.look(|looked| looked.period = Period::ALL[n]);
                            cx.add(&LIVE);
                        })
                        .with_children(live::periods::Choose {
                            period: Label::new(move |_: &Shown| Period::ALL[n].name()),
                        })
                        .set_attribute("aria-current", move |page: &Shown| {
                            (page.at().period == Period::ALL[n]).then_some("true")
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
                    let period = page.at().period;
                    // A step and a half, so that a check a little late does not break the line.
                    let apart = period.step(interval).max(interval).saturating_mul(3) / 2;
                    chart::response_times(&page.data().steps, apart, period.labels(period.step(interval)))
                })
                .set_attribute("aria-label", |page: &Shown| {
                    described(page.at().period, &page.data().sum)
                }),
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
                    page.look(|looked| looked.failures_only = !looked.failures_only);
                    cx.add(&LIVE);
                })
                .with_children(live::OnlyFailures {
                    which: Label::new(|page: &Shown| {
                        if page.at().failures_only {
                            "Show all the results"
                        } else {
                            "Show the failures alone"
                        }
                    }),
                }),
                kept: Label::new(|_: &Shown| format!("Each result is kept for {} days.", Keep::default().results))
                    .visible_when(|page: &Shown| !matches!(page.at().period, Period::Day | Period::Week)),
                no_results: Label::new(|page: &Shown| {
                    if page.at().failures_only {
                        "No check failed in this time."
                    } else {
                        "Nothing was checked in this time."
                    }
                })
                .visible_when(|page: &Shown| page.data().results.count() == 0),
                some: Container::new(live::Some { table }).visible_when(|page: &Shown| page.data().results.count() > 0),
            })
            .on_topic(
                CHANGED,
                |page: &mut Shown, cx: &mut EventContext<'_>, changes: Changes| {
                    if changes.all || changes.monitors.contains(&page.at().id) {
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
async fn find(
    store: &Store,
    plugins: &Plugins,
    looked: &Looked,
    results: TableData<Row>,
    now: i64,
) -> Result<Option<Found>, sqlx::Error> {
    let id = looked.id;
    let Some(monitor) = store.monitor(id).await? else {
        return Ok(None);
    };
    let (from, to, step, count) = looked.period.span(&monitor, now);
    let (rows, sum) = match looked.period {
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
        results,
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

/// How a check went: the class of its color, and the word for it.
fn outcome(result: &StoredResult) -> (&'static str, &'static str) {
    match (result.up, result.maintenance) {
        (true, false) => ("up", "Good"),
        (true, true) => ("planned", "Good, in maintenance"),
        (false, false) => ("down", "Failed"),
        (false, true) => ("planned", "Failed, in maintenance"),
    }
}
