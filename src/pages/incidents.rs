//! The list of the incidents, and the form that opens one by hand. Issue #12.

use bails::form::Length;
use bails::{
    BoxFuture, Button, CheckBox, Component, ComponentExt, Container, DataPage, DropDownChoice, EventContext,
    FeedbackPanel, Form, Handle, InState, Label, Link, ListView, Loaded, PageContext, PageLink, Result, TextArea,
    TextField, lens, template,
};
use serde::{Deserialize, Serialize};

use crate::bell::{Bell, CHANGED, Changes};
use crate::incidents::Incident;
use crate::pages::incident::IncidentPage;
use crate::pages::{Id, admin_layout, database, store, time};
use crate::store::incidents::{MonitorName, NamedIncident, NewIncident};

/// The most characters of a title.
pub const TITLE_MAX: usize = 120;
/// The most characters of a note.
pub const NOTE_MAX: usize = 4000;
/// How many incidents a page of the list shows.
pub const PER_PAGE: u32 = 30;

#[template("incidents.html")]
struct IncidentsView;

/// The parameters of `/admin/incidents?page=2`; without `page`, the first.
#[derive(Default, Serialize, Deserialize)]
pub struct IncidentsParams {
    pub page: Option<u32>,
}

/// What the user is doing.
#[derive(Default, Serialize, Deserialize)]
pub struct Browsing {
    page: u32,
    /// Whether the form is shown.
    writing: bool,
    title: String,
    monitor: Option<MonitorName>,
    note: String,
    public: bool,
    alert: bool,
}

pub struct Listed {
    rows: Vec<NamedIncident>,
    page: u32,
    pages: u32,
    /// Those the form offers, while it is shown.
    monitors: Vec<MonitorName>,
}

type Shown = Loaded<Browsing, Listed>;

const OPENING: Handle = Handle::new();
const LIST: Handle = Handle::new();

pub struct IncidentsPage;

impl DataPage for IncidentsPage {
    type Params = IncidentsParams;
    type State = Browsing;
    type Data = Listed;

    async fn init(params: IncidentsParams, _cx: &PageContext<'_>) -> Result<Browsing> {
        Ok(Browsing {
            page: params.page.unwrap_or(1),
            ..Browsing::default()
        })
    }

    async fn load(browsing: &Browsing, cx: &PageContext<'_>) -> Result<Listed> {
        let store = store(cx.extension())?;
        let count = store.count_incidents().await.map_err(database)?;
        let pages = pages(count);
        let page = browsing.page.clamp(1, pages);
        let skip = i64::from(page - 1) * i64::from(PER_PAGE);
        Ok(Listed {
            rows: store.incidents(PER_PAGE, skip).await.map_err(database)?,
            page,
            pages,
            monitors: if browsing.writing {
                store.monitor_names().await.map_err(database)?
            } else {
                Vec::new()
            },
        })
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        Box::new(IncidentsView {
            layout: admin_layout(),
            messages: FeedbackPanel::next_page(),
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
                none: Container::empty().visible_when(|page: &Shown| page.data().rows.is_empty()),
                rows: ListView::new(
                    |page: &Shown| page.data().rows.iter().map(|row| row.incident.id).collect::<Vec<_>>(),
                    |id: i64| incidents_view::list::Rows {
                        link: PageLink::to::<IncidentPage>(move |_: &Shown| Id { id }).with_children(
                            incidents_view::list::rows::Link {
                                title: Label::new(move |page: &Shown| of(page, id, |row| row.incident.title.clone())),
                            },
                        ),
                        state: Label::new(move |page: &Shown| of(page, id, |row| state(&row.incident).to_owned()))
                            .class_when("down", move |page: &Shown| is_open(page, id))
                            .class_when("up", move |page: &Shown| !is_open(page, id)),
                        when: Label::new(move |page: &Shown| of(page, id, |row| when(&row.incident))),
                        about: Label::new(move |page: &Shown| of(page, id, about)),
                    },
                ),
                pages: Container::new(incidents_view::list::Pages {
                    newer: PageLink::to::<IncidentsPage>(|page: &Shown| IncidentsParams {
                        page: Some(page.data().page.saturating_sub(1).max(1)),
                    })
                    .visible_when(|page: &Shown| page.data().page > 1),
                    page: Label::new(|page: &Shown| format!("Page {} of {}", page.data().page, page.data().pages)),
                    older: PageLink::to::<IncidentsPage>(|page: &Shown| IncidentsParams {
                        page: Some(page.data().page + 1),
                    })
                    .visible_when(|page: &Shown| page.data().page < page.data().pages),
                })
                .visible_when(|page: &Shown| page.data().pages > 1),
            })
            .on_topic(CHANGED, |_: &mut Shown, cx, changes: Changes| {
                // A result alone changes no incident.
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

/// How many pages `count` incidents take, one at least.
fn pages(count: i64) -> u32 {
    let pages = u64::try_from(count).unwrap_or(0).div_ceil(u64::from(PER_PAGE));
    u32::try_from(pages).unwrap_or(u32::MAX).max(1)
}

/// What `read` gives of the row `id`.
fn of(page: &Shown, id: i64, read: impl Fn(&NamedIncident) -> String) -> String {
    let row = page.data().rows.iter().find(|row| row.incident.id == id);
    row.map(read).unwrap_or_default()
}

fn is_open(page: &Shown, id: i64) -> bool {
    let mut rows = page.data().rows.iter();
    rows.any(|row| row.incident.id == id && row.incident.closed_at.is_none())
}

fn about(row: &NamedIncident) -> String {
    let mut about = vec![row.monitor_name.as_deref().unwrap_or("Of no one monitor")];
    if row.incident.by_hand {
        about.push("opened by hand");
    }
    about.push(if row.incident.public { "public" } else { "not public" });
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
        return format!("{seconds} s");
    };
    if small.0 == 0 {
        format!("{} {}", large.0, large.1)
    } else {
        format!("{} {} {} {}", large.0, large.1, small.0, small.1)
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
            assert_eq!(lasted(1_000, 1_000 + seconds * 1000), text);
        }
        assert_eq!(lasted(i64::MIN, i64::MAX), lasted(0, i64::MAX));
    }

    #[test]
    fn there_is_always_a_page() {
        assert_eq!(pages(0), 1);
        assert_eq!(pages(30), 1);
        assert_eq!(pages(31), 2);
    }
}
