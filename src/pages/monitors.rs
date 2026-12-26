//! The list of the monitors. Issue #8.

use std::cmp::Ordering;

use antilia_widgets::crud::SearchLook;
use antilia_widgets::table::{
    AntiliaTable, Column, Confirmation, JsonRows, Place, Reading, RowActions, RowsPush, TableData, TableState,
};
use antilia_widgets::{Notifications, NotifyExt, fields};
use bails::data::{DataProvider, Query, SortOrder};
use bails::form::Level;
use bails::push::{Push, Pusher, TopicOf};
use bails::{
    Args, Component, ComponentExt, Container, DataPage, Error, ErrorKind, EventContext, Handle, InState, Keyed, Loaded,
    PageContext, PageLink, Result, lens, template,
};
use serde::{Deserialize, Serialize};

use crate::bell::{Bell, CHANGED, Changes};
use crate::chart;
use crate::monitor::Kind;
use crate::pages::monitor_form::{MonitorFormPage, MonitorFormParams, span};
use crate::pages::state::State;
use crate::pages::{admin_layout, database, store};
use crate::store::{Listed, Store};

/// How many monitors the table shows at once, unless another number of these is chosen.
const PER_PAGE: u64 = 25;
const PER_PAGE_CHOICES: [u64; 3] = [PER_PAGE, 50, 100];

/// The longest text searched for.
const LONGEST_SEARCH: usize = 100;

const LIST: Handle = Handle::new();

/// The monitors with a new result: the tables that show one of them read their rows again.
pub const ROWS: TopicOf<RowsPush> = TopicOf::new("monitor-rows");

/// How something asked for in a row ended, for the page that asked it.
pub const DONE: TopicOf<Done> = TopicOf::new("monitor-done");

/// How something asked for in a row ended.
#[derive(Debug, Serialize, Deserialize)]
pub struct Done {
    pub done: bool,
    pub text: String,
}

#[template("monitors.html")]
struct MonitorsView;

/// What the page keeps between requests.
#[derive(Default, Serialize, Deserialize)]
pub struct Browsing {
    /// The part of the table that is shown, its order, and what is searched for.
    table: TableState<String>,
}

/// A monitor as the table shows it.
#[derive(Clone, Serialize)]
pub struct Row {
    id: i64,
    name: String,
    address: String,
    state: &'static str,
    /// The class of the state in `antilia.css`.
    class: &'static str,
    every: String,
    response: String,
    paused: bool,
}

impl Keyed for Row {
    type Key = i64;

    fn key(&self) -> i64 {
        self.id
    }
}

impl From<&Listed> for Row {
    fn from(listed: &Listed) -> Self {
        let monitor = &listed.monitor;
        let state = state(listed);
        Self {
            id: monitor.id,
            name: monitor.name.clone(),
            address: match monitor.kind {
                Kind::Report => "A job that reports".into(),
                Kind::Http | Kind::Tcp | Kind::Dns => monitor.shown_address(),
            },
            state: state.word(),
            class: state.class(),
            every: format!("Every {}", span(monitor.interval_s)),
            response: response(listed).map_or_else(|| "–".into(), |millis| chart::duration(millis.into())),
            paused: monitor.paused,
        }
    }
}

fn state(listed: &Listed) -> State {
    State::of(&listed.monitor, listed.up, listed.failures_in_row)
}

/// The last response time of a monitor that is up.
fn response(listed: &Listed) -> Option<u32> {
    listed.millis.filter(|_| state(listed) == State::Up)
}

/// The monitors, as the table asks for them.
struct Monitors;

impl DataProvider for Monitors {
    type Row = Row;
    type Filter = String;

    async fn count(&self, search: &String, cx: &PageContext<'_>) -> Result<u64> {
        let found = store(cx.extension())?.count_monitors_with(search).await;
        found.map_err(database)
    }

    /// Sorted here and not by the database, since how a monitor is [`State`] alone tells, and they are hundreds.
    async fn rows(&self, query: &Query<'_, String>, cx: &PageContext<'_>) -> Result<Vec<Row>> {
        let found = store(cx.extension())?.monitors_with(query.filter, u32::MAX).await;
        let mut found = found.map_err(database)?;
        if let Some(sort) = query.sort {
            let compare: fn(&Listed, &Listed) -> Ordering = match sort.key.as_str() {
                "state" => |a, b| state(a).cmp(&state(b)),
                "every" => |a, b| a.monitor.interval_s.cmp(&b.monitor.interval_s),
                "response" => |a, b| response(a).cmp(&response(b)),
                // As the database gives them.
                _ => |_, _| Ordering::Equal,
            };
            found.sort_by(compare);
            if sort.order == SortOrder::Descending {
                found.reverse();
            }
        }
        Ok(query.slice(&found).iter().map(Row::from).collect())
    }

    async fn row(&self, id: &i64, cx: &PageContext<'_>) -> Result<Option<Row>> {
        let found = store(cx.extension())?.monitors_with("", u32::MAX).await;
        let found = found.map_err(database)?;
        Ok(found.iter().find(|listed| listed.monitor.id == *id).map(Row::from))
    }
}

fn reading() -> Reading {
    Reading::new()
        .per_page(PER_PAGE)
        .sortable(["name", "state", "every", "response"])
}

type Shown = Loaded<Browsing, TableData<Row>>;

pub struct MonitorsPage;

impl DataPage for MonitorsPage {
    type Params = ();
    type State = Browsing;
    type Data = TableData<Row>;

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<Browsing> {
        Ok(Browsing::default())
    }

    async fn load(browsing: &Browsing, cx: &PageContext<'_>) -> Result<TableData<Row>> {
        reading().load(&Monitors, &browsing.table, cx).await
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        use monitors_view::list;

        let none = |page: &Shown| page.data().count() == 0 && page.table.filter().is_empty();
        let table = AntiliaTable::new(InState(lens!(Browsing => table)), |page: &Shown| page.data())
            .columns(list::some::Table {
                name: Column::new(fields!(Row: id, name))
                    .header("monitors-name")
                    .sortable("name"),
                address: Column::new(fields!(Row: address)).header("monitors-address"),
                state: Column::new(fields!(Row: state, class))
                    .header("monitors-state")
                    .sortable("state"),
                every: Column::new(fields!(Row: every))
                    .header("monitors-every")
                    .sortable("every"),
                response: Column::new(fields!(Row: response))
                    .header("monitors-response")
                    .sortable("response"),
                actions: Column::new(fields!(Row: id)).header("monitors-actions"),
            })
            .json_rows(JsonRows::new(reading(), Monitors))
            .rows_topic(ROWS)
            .row_actions(|row: &Row| RowActions::new().hide(if row.paused { "pause" } else { "resume" }))
            .action("pause", |_: &mut Shown, row: &Row, cx| pause(row, true, cx))
            .action("resume", |_: &mut Shown, row: &Row, cx| pause(row, false, cx))
            .action("delete", |_: &mut Shown, row: &Row, cx| delete(row, cx))
            .confirm(
                "delete",
                Confirmation::new("monitors-delete", "monitors-delete-question")
                    .args(|row: &Row| Args::new().with("name", row.name.clone()))
                    .over_page(),
            )
            .search_with(
                LONGEST_SEARCH,
                SearchLook::new().placeholder("monitors-search").without_button(),
            )
            // Their widths would be fixed in pixels, those of a long name too.
            .resizable_columns(None)
            .rows_per_page(PER_PAGE_CHOICES)
            .navigation(Place::Top);
        Box::new(MonitorsView {
            layout: admin_layout(),
            messages: Notifications::new()
                .feedback()
                .on_topic(DONE, |_: &mut Shown, cx, done: Done| {
                    let level = if done.done { Level::Success } else { Level::Error };
                    cx.notify(level, done.text);
                    // The answer renders the notifications, and nothing else.
                    cx.keep_page();
                }),
            add: PageLink::to::<MonitorFormPage>(|_: &Shown| MonitorFormParams::default()),
            list: Container::new(monitors_view::List {
                empty: Container::empty().visible_when(none),
                some: Container::new(list::Some { table }).visible_when(move |page: &Shown| !none(page)),
            })
            .on_topic(CHANGED, |_: &mut Shown, cx, changes: Changes| {
                // The table hears of new results by itself.
                if changes.all {
                    cx.add(&LIST);
                } else {
                    cx.keep_page();
                }
            })
            .handle(LIST),
        })
    }
}

fn pause(row: &Row, paused: bool, cx: &mut EventContext<'_>) {
    let id = row.id;
    let done = if paused { "is paused" } else { "is checked again" };
    let done = format!("{} {done}.", row.name);
    write(cx, done, async move |store| store.pause_monitor(id, paused).await);
}

fn delete(row: &Row, cx: &mut EventContext<'_>) {
    let id = row.id;
    let done = format!("{} was deleted.", row.name);
    write(cx, done, async move |store| store.delete_monitor(id).await);
}

/// Has `change` write to the store after the answer, since a row's action cannot wait for it. Then the pages are told,
/// which read the row again, and this one shows `done`, or that it failed.
fn write<C, W>(cx: &mut EventContext<'_>, done: String, change: C)
where
    C: FnOnce(Store) -> W,
    W: Future<Output = Result<bool, sqlx::Error>> + Send + 'static,
{
    cx.keep_page();
    let page = cx.page_key();
    let (Some(pusher), Some(bell)) = (cx.extension::<Pusher>().cloned(), cx.extension::<Bell>().cloned()) else {
        return cx.fail(Error::new(ErrorKind::Internal, "the program has no bell"));
    };
    let changed = match store(cx.extension()) {
        Ok(store) => change(store),
        Err(error) => return cx.fail(error),
    };
    tokio::spawn(async move {
        let told = match changed.await {
            Ok(true) => {
                bell.monitors_changed();
                Done { done: true, text: done }
            }
            // Somebody else did it before.
            Ok(false) => return,
            Err(error) => {
                tracing::error!(%error, "a monitor could not be changed");
                Done {
                    done: false,
                    text: "The change could not be saved. Try again.".into(),
                }
            }
        };
        match Push::new().fire_of(DONE, &told) {
            Ok(push) => pusher.send(page, push),
            Err(error) => tracing::error!(%error, "the page could not be told of a change"),
        }
    });
}
