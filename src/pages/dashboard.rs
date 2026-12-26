//! The live dashboard: every monitor with its state, last response time and uptime. Issue #9.
//!
//! The page subscribes to [`CHANGED`], which the scheduler fires at most once a second, however many checks ended. The
//! page's handler then renders the monitors with a new result, or all of them when something else changed.

use std::collections::BTreeMap;

use bails::{
    Component, ComponentExt, Container, DataPage, Handle, Label, ListView, Loaded, PageContext, PageLink, Result,
    TrustedLabel, template,
};

use crate::bell::{CHANGED, Changes};
use crate::chart::{self, BARS, Point};
use crate::checks::certificate;
use crate::figures::{DAY, Summary, percent};
use crate::monitor::Kind;
use crate::now;
use crate::pages::monitor::MonitorPage;
use crate::pages::monitors::MonitorsPage;
use crate::pages::{Id, admin_layout, database, store};
use crate::store::{Span, Store, Watched};

const BOARD: Handle = Handle::new();

#[template("dashboard.html")]
struct DashboardView;

pub struct DashboardPage;

/// What a request loads: the monitors by id, and their order on the page.
#[derive(Default)]
pub struct Board {
    order: Vec<i64>,
    rows: BTreeMap<i64, Row>,
}

struct Row {
    watched: Watched,
    last_day: Summary,
    points: Vec<Point>,
    now: i64,
}

type View = Loaded<(), Board>;

/// How a monitor is, in the order the totals tell it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Down,
    /// It failed, but not yet often enough to open an incident.
    Failing,
    /// It failed during planned maintenance.
    Maintenance,
    Up,
    /// Nothing was checked yet.
    Waiting,
    Paused,
}

impl State {
    fn of(watched: &Watched) -> Self {
        match (watched.monitor.paused, watched.state.up) {
            (true, _) => Self::Paused,
            (_, None) => Self::Waiting,
            (_, Some(true)) => Self::Up,
            // Failures are counted outside maintenance alone.
            (_, Some(false)) if watched.state.failures_in_row == 0 => Self::Maintenance,
            (_, Some(false)) if watched.state.failures_in_row < watched.monitor.failures_to_open => Self::Failing,
            (_, Some(false)) => Self::Down,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Down => "Down",
            Self::Failing => "Failing",
            Self::Maintenance => "Maintenance",
            Self::Up => "Up",
            Self::Waiting => "Waiting",
            Self::Paused => "Paused",
        }
    }

    /// Its class in `antilia.css`.
    fn class(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Failing => "partial",
            Self::Maintenance => "planned",
            Self::Up => "up",
            Self::Waiting | Self::Paused => "none",
        }
    }
}

impl Row {
    fn millis(&self) -> String {
        match (State::of(&self.watched), self.watched.state.millis) {
            (State::Up, Some(millis)) => format!("{millis} ms"),
            _ => "–".into(),
        }
    }

    fn uptime(&self) -> String {
        let uptime = self.last_day.uptime();
        uptime.map_or_else(|| "–".into(), |uptime| format!("{} in 24 h", percent(uptime)))
    }

    fn bars_in_words(&self) -> String {
        let failed = self.points.iter().filter(|point| !point.up).count();
        match self.points.len() {
            0 => "No checks yet".into(),
            1 => format!("The last check, {failed} failed"),
            count => format!("The last {count} checks, {failed} failed"),
        }
    }

    /// What there is to say of the certificate, when it ends soon.
    fn certificate(&self) -> Option<String> {
        let monitor = &self.watched.monitor;
        let expires_at = self
            .watched
            .state
            .cert_expires_at
            .filter(|_| monitor.kind == Kind::Http);
        certificate::warning(expires_at, monitor.cert_days, self.now)
    }

    fn address(&self) -> String {
        match self.watched.monitor.kind {
            Kind::Report => "A job that reports".into(),
            _ => self.watched.monitor.shown_address(),
        }
    }
}

/// How many monitors are in each state, `1 down, 4 up`.
fn totals(board: &Board) -> String {
    let mut counts: BTreeMap<State, usize> = BTreeMap::new();
    for row in board.rows.values() {
        *counts.entry(State::of(&row.watched)).or_default() += 1;
    }
    let counts: Vec<String> = counts
        .into_iter()
        .map(|(state, count)| format!("{count} {}", state.word().to_lowercase()))
        .collect();
    counts.join(", ")
}

/// What `read` reads of the monitor `id`, or nothing when it is gone.
fn of<T: Default + 'static>(id: i64, read: fn(&Row) -> T) -> impl Fn(&View) -> T + Send + Sync + 'static {
    move |page| page.data().rows.get(&id).map(read).unwrap_or_default()
}

async fn load(store: &Store, now: i64) -> Result<Board, sqlx::Error> {
    let watched = store.watched().await?;
    let order: Vec<i64> = watched.iter().map(|watched| watched.monitor.id).collect();
    let mut hours = store.summaries_of(&order, Span::Hour, now - DAY, now + 1).await?;
    let mut points = store.last_points(&order, BARS as u32).await?;
    let rows = watched
        .into_iter()
        .map(|watched| {
            let id = watched.monitor.id;
            let row = Row {
                watched,
                last_day: Summary::sum(hours.remove(&id).unwrap_or_default()),
                points: points.remove(&id).unwrap_or_default(),
                now,
            };
            (id, row)
        })
        .collect();
    Ok(Board { order, rows })
}

impl DataPage for DashboardPage {
    type Params = ();
    type State = ();
    type Data = Board;

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    async fn load(_state: &(), cx: &PageContext<'_>) -> Result<Board> {
        let store = store(cx.extension::<Store>())?;
        load(&store, now()).await.map_err(database)
    }

    fn build(_page: &View) -> Box<dyn Component<View>> {
        use dashboard_view::board::list::{Rows, rows};
        use dashboard_view::{Board as BoardView, board};

        Box::new(DashboardView {
            layout: admin_layout(),
            board: Container::new(BoardView {
                totals: Label::new(|page: &View| totals(page.data()))
                    .with_markup_id()
                    .visible_when(|page: &View| !page.data().order.is_empty()),
                empty: Container::new(board::Empty {
                    add: PageLink::to::<MonitorsPage>(|_: &View| ()),
                })
                .visible_when(|page: &View| page.data().order.is_empty()),
                list: Container::new(board::List {
                    rows: ListView::new(
                        |page: &View| page.data().order.clone(),
                        |id: i64| Rows {
                            row: Container::new(rows::Row {
                                state: Label::new(of(id, |row| State::of(&row.watched).word())).append_attribute(
                                    "class",
                                    of(id, |row| State::of(&row.watched).class()),
                                    " ",
                                ),
                                open: PageLink::to::<MonitorPage>(move |_: &View| Id { id }).with_children(
                                    rows::row::Open {
                                        name: Label::new(of(id, |row| row.watched.monitor.name.clone())),
                                    },
                                ),
                                address: Label::new(of(id, Row::address)),
                                certificate: Label::new(of(id, |row| row.certificate().unwrap_or_default()))
                                    .visible_when(of(id, |row| row.certificate().is_some())),
                                bars: TrustedLabel::new(move |page: &View| {
                                    chart::bars(page.data().rows.get(&id).map_or(&[], |row| &row.points))
                                })
                                .set_attribute("aria-label", of(id, Row::bars_in_words)),
                                millis: Label::new(of(id, Row::millis)),
                                uptime: Label::new(of(id, Row::uptime)),
                            })
                            .with_markup_id(),
                        },
                    ),
                })
                .visible_when(|page: &View| !page.data().order.is_empty()),
            })
            // What changed comes back through the browser: it only chooses what is rendered again, of what the
            // page shows anyway.
            .on_topic(CHANGED, |page: &mut View, cx, changes: Changes| {
                if changes.all {
                    cx.add(&BOARD);
                    return;
                }
                // Without a monitor to render, the page stays as it is, where an empty answer would load it again.
                cx.keep_page();
                let shown = &page.data().rows;
                let mut changed = changes.monitors.iter().filter(|id| shown.contains_key(id)).peekable();
                if changed.peek().is_some() {
                    cx.add_inside(&BOARD, "totals");
                }
                for id in changed {
                    cx.add_inside(&BOARD, format!("list:rows:{id}:row"));
                }
            })
            .handle(BOARD),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Monitor;
    use crate::store::MonitorState;

    fn watched(up: Option<bool>, failures_in_row: u32) -> Watched {
        Watched {
            monitor: Monitor::new(Kind::Http),
            state: MonitorState {
                monitor_id: 0,
                next_check_at: 0,
                failures_in_row,
                checked_at: None,
                up,
                millis: None,
                reason: None,
                cert_expires_at: None,
                reported_at: None,
            },
        }
    }

    #[test]
    fn a_monitor_is_down_after_the_failures_that_open_an_incident() {
        assert_eq!(State::of(&watched(None, 0)), State::Waiting);
        assert_eq!(State::of(&watched(Some(true), 0)), State::Up);
        assert_eq!(State::of(&watched(Some(false), 0)), State::Maintenance);
        assert_eq!(State::of(&watched(Some(false), 2)), State::Failing);
        assert_eq!(State::of(&watched(Some(false), 3)), State::Down);
        let mut paused = watched(Some(false), 3);
        paused.monitor.paused = true;
        assert_eq!(State::of(&paused), State::Paused);
    }
}
