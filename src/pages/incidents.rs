//! The list of the incidents, and the form that opens one by hand. Issue #12.

use antilia_widgets::crud::SearchLook;
use antilia_widgets::table::{
    AntiliaTable, Column, Confirmation, JsonRows, Place, Reading, RowActions, TableData, TableState,
};
use antilia_widgets::{NotifyExt, fields};
use bails::data::{DataProvider, Query, SortOrder};
use bails::form::{Length, Level};
use bails::{
    Args, BoxFuture, Button, CheckBox, Component, ComponentExt, Container, DataPage, DropDownChoice, EventContext,
    FeedbackPanel, Form, Handle, InState, Keyed, Link, Loaded, PageContext, Result, TextArea, TextField, lens,
    template,
};
use serde::{Deserialize, Serialize};

use crate::bell::{Bell, CHANGED, Changes};
use crate::incidents::Incident;
use crate::pages::incident::IncidentPage;
use crate::pages::rows::{DONE, tell, write};
use crate::pages::{Id, admin_layout, database, store, time};
use crate::store::incidents::{ClosedByHand, IncidentOrder, MonitorName, NamedIncident, NewIncident};

/// The most characters of a title.
pub const TITLE_MAX: usize = 120;
/// The most characters of a note.
pub const NOTE_MAX: usize = 4000;
/// How many incidents the table shows at once, unless another number of these is chosen.
const PER_PAGE: u64 = 25;
const PER_PAGE_CHOICES: [u64; 3] = [PER_PAGE, 50, 100];

/// The longest text searched for.
const LONGEST_SEARCH: usize = 100;

#[template("incidents.html")]
struct IncidentsView;

/// What the user is doing.
#[derive(Default, Serialize, Deserialize)]
pub struct Browsing {
    /// The part of the table that is shown, its order, and what is searched for.
    table: TableState<String>,
    /// Whether the form is shown.
    writing: bool,
    title: String,
    monitor: Option<MonitorName>,
    note: String,
    public: bool,
    alert: bool,
}

pub struct Listed {
    table: TableData<Row>,
    /// Those the form offers, while it is shown.
    monitors: Vec<MonitorName>,
}

/// An incident as the table shows it.
#[derive(Clone, Serialize)]
pub struct Row {
    id: i64,
    title: String,
    state: &'static str,
    /// The class of the state in `antilia.css`.
    class: &'static str,
    when: String,
    about: String,
    closable: bool,
}

impl Keyed for Row {
    type Key = i64;

    fn key(&self) -> i64 {
        self.id
    }
}

impl From<&NamedIncident> for Row {
    fn from(row: &NamedIncident) -> Self {
        let incident = &row.incident;
        let open = incident.closed_at.is_none();
        Self {
            id: incident.id,
            title: incident.title.clone(),
            state: state(incident),
            class: if open { "down" } else { "up" },
            when: when(incident),
            about: about(row),
            // The checks close theirs.
            closable: open && incident.by_hand,
        }
    }
}

/// The incidents, as the table asks for them.
struct Incidents;

impl DataProvider for Incidents {
    type Row = Row;
    type Filter = String;

    async fn count(&self, search: &String, cx: &PageContext<'_>) -> Result<u64> {
        let found = store(cx.extension())?.count_incidents(search).await;
        found.map_err(database)
    }

    async fn rows(&self, query: &Query<'_, String>, cx: &PageContext<'_>) -> Result<Vec<Row>> {
        let sort = query.sort.map(|sort| (sort.key.as_str(), sort.order));
        let order = match sort {
            Some(("title", SortOrder::Ascending)) => IncidentOrder::Title,
            Some(("title", SortOrder::Descending)) => IncidentOrder::TitleBackwards,
            Some(("state", SortOrder::Descending)) => IncidentOrder::ClosedFirst,
            Some(("when", SortOrder::Ascending)) => IncidentOrder::OldestFirst,
            Some(("when", SortOrder::Descending)) => IncidentOrder::NewestFirst,
            _ => IncidentOrder::OpenFirst,
        };
        let found = store(cx.extension())?
            .incidents(query.filter, order, query.count, query.first)
            .await;
        Ok(found.map_err(database)?.iter().map(Row::from).collect())
    }

    async fn row(&self, id: &i64, cx: &PageContext<'_>) -> Result<Option<Row>> {
        let found = store(cx.extension())?.incident(*id).await;
        Ok(found.map_err(database)?.as_ref().map(Row::from))
    }
}

fn reading() -> Reading {
    Reading::new().per_page(PER_PAGE).sortable(["title", "state", "when"])
}

type Shown = Loaded<Browsing, Listed>;

const OPENING: Handle = Handle::new();
const LIST: Handle = Handle::new();

pub struct IncidentsPage;

impl DataPage for IncidentsPage {
    type Params = ();
    type State = Browsing;
    type Data = Listed;

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<Browsing> {
        Ok(Browsing::default())
    }

    async fn load(browsing: &Browsing, cx: &PageContext<'_>) -> Result<Listed> {
        Ok(Listed {
            table: reading().load(&Incidents, &browsing.table, cx).await?,
            monitors: if browsing.writing {
                store(cx.extension())?.monitor_names().await.map_err(database)?
            } else {
                Vec::new()
            },
        })
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        use incidents_view::list;

        let none = |page: &Shown| page.data().table.count() == 0 && page.table.filter().is_empty();
        let table = AntiliaTable::new(InState(lens!(Browsing => table)), |page: &Shown| &page.data().table)
            .columns(list::some::Table {
                title: Column::new(fields!(Row: id, title))
                    .header("incidents-title")
                    .sortable("title"),
                state: Column::new(fields!(Row: state, class))
                    .header("incidents-state")
                    .sortable("state"),
                when: Column::new(fields!(Row: when))
                    .header("incidents-when")
                    .sortable("when"),
                about: Column::new(fields!(Row: about)).header("incidents-about"),
                actions: Column::new(fields!(Row: id)).header("incidents-actions"),
            })
            .json_rows(JsonRows::new(reading(), Incidents))
            .row_actions(|row: &Row| {
                let actions = RowActions::new();
                if row.closable { actions } else { actions.hide("close") }
            })
            .action("close", |_: &mut Shown, row: &Row, cx| close(row, cx))
            .confirm(
                "close",
                Confirmation::new("incidents-close", "incidents-close-question")
                    .args(|row: &Row| Args::new().with("title", row.title.clone()))
                    .over_page(),
            )
            .search_with(
                LONGEST_SEARCH,
                SearchLook::new().placeholder("incidents-search").without_button(),
            )
            // Their widths would be fixed in pixels, those of a long title too.
            .resizable_columns(None)
            .rows_per_page(PER_PAGE_CHOICES)
            .navigation(Place::Top);
        Box::new(IncidentsView {
            layout: admin_layout(),
            opening: Container::new(incidents_view::Opening {
                write: Link::new(|page: &mut Shown, cx| {
                    page.writing = true;
                    cx.add(&OPENING);
                })
                .visible_when(|page: &Shown| !page.writing),
                form: Form::new(incidents_view::opening::Form {
                    messages: FeedbackPanel::within_parent(),
                    title: TextField::new(InState(lens!(Browsing => title)))
                        .required()
                        .validator(Length::max(TITLE_MAX))
                        .label(|_: &Shown| "Title"),
                    monitor: DropDownChoice::new(InState(lens!(Browsing => monitor)), |page: &Shown| {
                        std::iter::once(None)
                            .chain(page.data().monitors.iter().cloned().map(Some))
                            .collect::<Vec<_>>()
                    })
                    .renderer((
                        |monitor: &Option<MonitorName>| {
                            monitor
                                .as_ref()
                                .map(|monitor| monitor.id.to_string())
                                .unwrap_or_default()
                        },
                        |monitor: &Option<MonitorName>| {
                            monitor
                                .as_ref()
                                .map_or_else(|| "Of no one monitor".to_owned(), |monitor| monitor.name.clone())
                        },
                    ))
                    .label(|_: &Shown| "Monitor"),
                    note: TextArea::new(InState(lens!(Browsing => note)))
                        .trim(true)
                        .max_length(NOTE_MAX)
                        .label(|_: &Shown| "The note"),
                    public: CheckBox::new(InState(lens!(Browsing => public))),
                    alert: CheckBox::new(InState(lens!(Browsing => alert))),
                    open: Button::new_async(open),
                    cancel: Button::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                        page.writing = false;
                        cx.add(&OPENING);
                    })
                    .skip_validation(),
                })
                .on_error(|_: &mut Shown, cx| cx.add(&OPENING))
                .visible_when(|page: &Shown| page.writing),
            })
            .handle(OPENING),
            list: Container::new(incidents_view::List {
                none: Container::empty().visible_when(none),
                some: Container::new(list::Some { table }).visible_when(move |page: &Shown| !none(page)),
            })
            .on_topic(CHANGED, |_: &mut Shown, cx, changes: Changes| {
                // A result alone changes no incident.
                if changes.all {
                    cx.add(&LIST);
                } else {
                    cx.keep_page();
                }
            })
            .on_topic(DONE, tell)
            .handle(LIST),
        })
    }
}

/// Closes an incident that was opened by hand.
fn close(row: &Row, cx: &mut EventContext<'_>) {
    let id = row.id;
    write(cx, format!("{} was closed.", row.title), async move |store, bell| {
        let ClosedByHand::Yes { alerted } = store.close_incident(id, crate::now()).await? else {
            return Ok(false);
        };
        bell.changed();
        if alerted {
            bell.alerts_waiting();
        }
        Ok(true)
    });
}

fn about(row: &NamedIncident) -> String {
    let mut about = vec![row.monitor_name.as_deref().unwrap_or("Of no one monitor")];
    if row.incident.by_hand {
        about.push("opened by hand");
    }
    about.push(if row.is_shown() { "public" } else { "not public" });
    about.join(" · ")
}

/// `Open` or `Closed`.
pub fn state(incident: &Incident) -> &'static str {
    match incident.closed_at {
        None => "Open",
        Some(_) => "Closed",
    }
}

/// When an incident was, and how long: `since 2026-12-26 14:05 UTC` while it is open.
pub fn when(incident: &Incident) -> String {
    let opened = time(incident.opened_at);
    match incident.closed_at {
        None => format!("since {opened}"),
        Some(closed) => format!("{opened} to {} · {}", time(closed), lasted(incident.opened_at, closed)),
    }
}

/// How long it is from `from` to `to`, times of the database, in its two largest units: `1 h 5 min`.
/// Its spaces are no-break ones, so that a line never ends inside it.
pub fn lasted(from: i64, to: i64) -> String {
    let seconds = to.saturating_sub(from).max(0) / 1000;
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    let (large, small) = if days > 0 {
        ((days, "d"), (hours, "h"))
    } else if hours > 0 {
        ((hours, "h"), (minutes, "min"))
    } else if minutes > 0 {
        ((minutes, "min"), (seconds % 60, "s"))
    } else {
        return format!("{seconds}\u{a0}s");
    };
    if small.0 == 0 {
        format!("{}\u{a0}{}", large.0, large.1)
    } else {
        format!("{}\u{a0}{}\u{a0}{}\u{a0}{}", large.0, large.1, small.0, small.1)
    }
}

/// Opens the incident the form describes, and goes to its page.
fn open<'a>(page: &'a mut Shown, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = try_open(page, cx).await {
            cx.fail(error);
        }
    })
}

async fn try_open(page: &mut Shown, cx: &mut EventContext<'_>) -> Result<()> {
    let new = NewIncident {
        monitor_id: page.monitor.as_ref().map(|monitor| monitor.id),
        title: page.title.clone(),
        public: page.public,
        note: page.note.clone(),
        alert: page.alert,
    };
    let opened = store(cx.extension())?
        .open_incident(&new, crate::now())
        .await
        .map_err(database)?;
    let Some(id) = opened else {
        page.monitor = None;
        cx.error("The monitor was deleted meanwhile, so nothing was opened.");
        cx.add(&OPENING);
        return Ok(());
    };
    if let Some(bell) = cx.extension::<Bell>() {
        bell.changed();
        if new.alert {
            bell.alerts_waiting();
        }
    }
    cx.notify(Level::Success, format!("{} was opened.", new.title));
    cx.redirect::<IncidentPage>(Id { id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_lasts_its_two_largest_units() {
        for (seconds, text) in [
            (-5, "0 s"),
            (0, "0 s"),
            (59, "59 s"),
            (60, "1 min"),
            (61, "1 min 1 s"),
            (3_600, "1 h"),
            (3_900, "1 h 5 min"),
            (86_400, "1 d"),
            (100_000, "1 d 3 h"),
        ] {
            assert_eq!(lasted(1_000, 1_000 + seconds * 1000), text.replace(' ', "\u{a0}"));
        }
        assert_eq!(lasted(i64::MIN, i64::MAX), lasted(0, i64::MAX));
    }
}
