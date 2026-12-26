//! One incident and its notes. Issue #12.

use bails::form::{Length, Level};
use bails::{
    Button, CheckBox, Component, ComponentExt, ComponentPath, Container, DataPage, Error, ErrorKind, EventContext,
    FeedbackPanel, Form, Handle, InState, Label, Link, ListView, Loaded, PageContext, PageLink, Result, TextArea,
    TextField, lens, template,
};
use serde::{Deserialize, Serialize};

use crate::bell::{Bell, CHANGED, Changes};
use crate::incidents::IncidentNote;
use crate::pages::incidents::{IncidentsPage, IncidentsParams, NOTE_MAX, TITLE_MAX, state, when};
use crate::pages::monitor::MonitorPage;
use crate::pages::{Id, admin_layout, database, store, time};
use crate::store::incidents::{ClosedByHand, NamedIncident};

#[template("incident.html")]
struct IncidentView;

/// What the user is doing with an incident.
#[derive(Default, Serialize, Deserialize)]
pub struct Editing {
    id: i64,
    /// Whether they are asked if it is over.
    closing: bool,
    /// Whether the form of the title is shown, and what is in it.
    changing: bool,
    title: String,
    public: bool,
    /// The note they write.
    note: String,
    /// The note they change, and its text.
    changed_note: Option<i64>,
    changed_text: String,
    /// The note they are asked about.
    deleting: Option<i64>,
}

pub struct Told {
    row: NamedIncident,
    notes: Vec<IncidentNote>,
}

type Shown = Loaded<Editing, Told>;

const INCIDENT: Handle = Handle::new();
const FACTS: Handle = Handle::new();
const ACTIONS: Handle = Handle::new();
const NOTES: Handle = Handle::new();

pub struct IncidentPage;

impl DataPage for IncidentPage {
    type Params = Id;
    type State = Editing;
    type Data = Told;

    async fn init(params: Id, _cx: &PageContext<'_>) -> Result<Editing> {
        Ok(Editing {
            id: params.id,
            ..Editing::default()
        })
    }

    async fn load(editing: &Editing, cx: &PageContext<'_>) -> Result<Told> {
        let store = store(cx.extension())?;
        let row = store
            .incident(editing.id)
            .await
            .map_err(database)?
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no such incident"))?;
        let notes = store.incident_notes(editing.id).await.map_err(database)?;
        Ok(Told { row, notes })
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        Box::new(IncidentView {
            layout: admin_layout(),
            all: PageLink::to::<IncidentsPage>(|_: &Shown| IncidentsParams::default()),
            incident: Container::new(incident_view::Incident {
                messages: FeedbackPanel::of(&INCIDENT),
                facts: Container::new(incident_view::incident::Facts {
                    title: Label::new(|page: &Shown| page.data().row.incident.title.clone()),
                    state: Label::new(|page: &Shown| state(&page.data().row.incident))
                        .class_when("down", is_open)
                        .class_when("up", |page: &Shown| !is_open(page)),
                    when: Label::new(|page: &Shown| when(&page.data().row.incident)),
                    monitor: PageLink::to::<MonitorPage>(|page: &Shown| Id {
                        id: page.data().row.incident.monitor_id.unwrap_or_default(),
                    })
                    .with_children(incident_view::incident::facts::Monitor {
                        name: Label::new(|page: &Shown| page.data().row.monitor_name.clone().unwrap_or_default()),
                    })
                    .visible_when(|page: &Shown| page.data().row.incident.monitor_id.is_some()),
                    reason: Label::new(|page: &Shown| page.data().row.incident.reason.clone().unwrap_or_default())
                        .visible_when(|page: &Shown| page.data().row.incident.reason.is_some()),
                    opener: Label::new(|page: &Shown| {
                        if page.data().row.incident.by_hand {
                            "An administrator, who closes it too"
                        } else {
                            "The checks, which close it once the service answers"
                        }
                    }),
                    public: Label::new(|page: &Shown| {
                        let row = &page.data().row;
                        match (row.incident.public, row.is_shown()) {
                            (_, true) => "Shown, with its notes",
                            (true, false) => "Not shown while its monitor is not shown there",
                            (false, false) => "Not shown",
                        }
                    }),
                })
                .handle(FACTS),
                actions: Container::new(incident_view::incident::Actions {
                    change: Link::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                        page.title = page.data().row.incident.title.clone();
                        page.public = page.data().row.incident.public;
                        page.changing = true;
                        cx.add(&INCIDENT);
                    })
                    .visible_when(|page: &Shown| !page.changing),
                    close: Link::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                        page.closing = true;
                        cx.add(&ACTIONS);
                    })
                    .visible_when(|page: &Shown| can_close(page) && !page.closing),
                    confirm: Container::new(incident_view::incident::actions::Confirm {
                        yes: Link::new_async(|page: &mut Shown, cx: &mut EventContext<'_>| {
                            Box::pin(async move {
                                let result = close(page, cx).await;
                                answer(result, cx);
                            })
                        }),
                        no: Link::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                            page.closing = false;
                            cx.add(&ACTIONS);
                        }),
                    })
                    .visible_when(|page: &Shown| can_close(page) && page.closing),
                })
                .handle(ACTIONS),
                settings: Form::new(incident_view::incident::Settings {
                    messages: FeedbackPanel::within_parent(),
                    title: TextField::new(InState(lens!(Editing => title)))
                        .required()
                        .validator(Length::max(TITLE_MAX))
                        .label(|_: &Shown| "Title"),
                    public: CheckBox::new(InState(lens!(Editing => public))),
                    save: Button::new_async(|page: &mut Shown, cx: &mut EventContext<'_>| {
                        Box::pin(async move {
                            let result = change(page, cx).await;
                            answer(result, cx);
                        })
                    }),
                    cancel: Button::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                        page.changing = false;
                        cx.add(&INCIDENT);
                    })
                    .skip_validation(),
                })
                .on_error(|_: &mut Shown, cx| cx.add(&INCIDENT))
                .visible_when(|page: &Shown| page.changing),
                add: Form::new(incident_view::incident::Add {
                    messages: FeedbackPanel::within_parent(),
                    note: TextArea::new(InState(lens!(Editing => note)))
                        .required()
                        .trim(true)
                        .max_length(NOTE_MAX)
                        .label(|_: &Shown| "The note"),
                    save: Button::new_async(|page: &mut Shown, cx: &mut EventContext<'_>| {
                        Box::pin(async move {
                            let result = add_note(page, cx).await;
                            answer(result, cx);
                        })
                    }),
                })
                .on_error(|_: &mut Shown, cx| cx.add(&INCIDENT)),
                notes: Container::new(incident_view::incident::Notes {
                    none: Container::empty().visible_when(|page: &Shown| page.data().notes.is_empty()),
                    rows: ListView::new(
                        |page: &Shown| page.data().notes.iter().map(|note| note.id).collect::<Vec<_>>(),
                        |id: i64| incident_view::incident::notes::Rows {
                            written: Label::new(move |page: &Shown| of(page, id, |note| time(note.written_at))),
                            text: Label::new(move |page: &Shown| of(page, id, |note| note.text.clone()))
                                .visible_when(move |page: &Shown| page.changed_note != Some(id)),
                            actions: Container::new(incident_view::incident::notes::rows::Actions {
                                change: Link::new(move |page: &mut Shown, cx: &mut EventContext<'_>| {
                                    page.changed_text = of(page, id, |note| note.text.clone());
                                    page.changed_note = Some(id);
                                    page.deleting = None;
                                    cx.add(&NOTES);
                                }),
                                delete: Link::new(move |page: &mut Shown, cx: &mut EventContext<'_>| {
                                    page.deleting = Some(id);
                                    page.changed_note = None;
                                    cx.add(&NOTES);
                                }),
                            })
                            .visible_when(move |page: &Shown| {
                                page.changed_note != Some(id) && page.deleting != Some(id)
                            }),
                            confirm: Container::new(incident_view::incident::notes::rows::Confirm {
                                yes: Link::new_async(|page: &mut Shown, cx: &mut EventContext<'_>| {
                                    Box::pin(async move {
                                        let result = delete_note(page, cx).await;
                                        answer(result, cx);
                                    })
                                }),
                                no: Link::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                                    page.deleting = None;
                                    cx.add(&NOTES);
                                }),
                            })
                            .visible_when(move |page: &Shown| page.deleting == Some(id)),
                            form: Form::new(incident_view::incident::notes::rows::Form {
                                messages: FeedbackPanel::within_parent(),
                                note: TextArea::new(InState(lens!(Editing => changed_text)))
                                    .required()
                                    .trim(true)
                                    .max_length(NOTE_MAX)
                                    .label(|_: &Shown| "The note"),
                                save: Button::new_async(|page: &mut Shown, cx: &mut EventContext<'_>| {
                                    Box::pin(async move {
                                        let result = change_note(page, cx).await;
                                        answer(result, cx);
                                    })
                                }),
                                cancel: Button::new(|page: &mut Shown, cx: &mut EventContext<'_>| {
                                    page.changed_note = None;
                                    cx.add(&NOTES);
                                })
                                .skip_validation(),
                            })
                            .on_error(|_: &mut Shown, cx| cx.add(&NOTES))
                            .visible_when(move |page: &Shown| page.changed_note == Some(id)),
                        },
                    ),
                })
                .handle(NOTES),
            })
            .on_topic(CHANGED, |page: &mut Shown, cx, changes: Changes| {
                if !changes.all {
                    cx.keep_page();
                    return;
                }
                // Not the forms: what is being written in them is not known here.
                cx.add(&FACTS);
                cx.add(&ACTIONS);
                if page.changed_note.is_none() {
                    cx.add(&NOTES);
                }
            })
            .handle(INCIDENT),
        })
    }
}

/// What `read` gives of the note `id`.
fn of(page: &Shown, id: i64, read: impl Fn(&IncidentNote) -> String) -> String {
    let note = page.data().notes.iter().find(|note| note.id == id);
    note.map(read).unwrap_or_default()
}

fn is_open(page: &Shown) -> bool {
    page.data().row.incident.closed_at.is_none()
}

/// Whether the administrator closes it: the checks would open another at once in the place of theirs.
fn can_close(page: &Shown) -> bool {
    is_open(page) && page.data().row.incident.by_hand
}

/// What a handler did.
enum Did {
    /// Something changed: `INCIDENT` renders again, and the open pages are told.
    Change,
    /// The incident is no longer there.
    Gone,
}

fn answer(result: Result<Did>, cx: &mut EventContext<'_>) {
    match result {
        Ok(Did::Change) => {
            if let Some(bell) = cx.extension::<Bell>() {
                bell.changed();
            }
            cx.add(&INCIDENT);
        }
        Ok(Did::Gone) => {
            cx.message_on_next_page(Level::Warning, "The incident was deleted meanwhile.");
            if let Err(error) = cx.redirect::<IncidentsPage>(IncidentsParams::default()) {
                cx.fail(error);
            }
        }
        Err(error) => cx.fail(error),
    }
}

async fn close(page: &mut Shown, cx: &EventContext<'_>) -> Result<Did> {
    page.closing = false;
    let closed = store(cx.extension())?
        .close_incident(page.id, crate::now())
        .await
        .map_err(database)?;
    if let (ClosedByHand::Yes { alerted: true }, Some(bell)) = (closed, cx.extension::<Bell>()) {
        bell.alerts_waiting();
    }
    // Another closed it first, when it is not this one: the page shows it so.
    Ok(Did::Change)
}

async fn change(page: &mut Shown, cx: &EventContext<'_>) -> Result<Did> {
    let kept = store(cx.extension())?
        .change_incident(page.id, &page.title, page.public)
        .await
        .map_err(database)?;
    page.changing = false;
    Ok(if kept { Did::Change } else { Did::Gone })
}

async fn add_note(page: &mut Shown, cx: &EventContext<'_>) -> Result<Did> {
    let kept = store(cx.extension())?
        .add_incident_note(page.id, &page.note, crate::now())
        .await
        .map_err(database)?;
    page.note.clear();
    Ok(if kept { Did::Change } else { Did::Gone })
}

async fn change_note(page: &mut Shown, cx: &mut EventContext<'_>) -> Result<Did> {
    let Some(id) = page.changed_note.take() else {
        return Ok(Did::Change);
    };
    let kept = store(cx.extension())?
        .change_incident_note(page.id, id, &page.changed_text)
        .await
        .map_err(database)?;
    // For the panel on top: the note's own form is gone with it.
    if !kept && let Ok(incident) = ComponentPath::parse("incident") {
        cx.message_for(incident, Level::Warning, "The note was deleted meanwhile.");
    }
    Ok(Did::Change)
}

async fn delete_note(page: &mut Shown, cx: &EventContext<'_>) -> Result<Did> {
    if let Some(id) = page.deleting.take() {
        store(cx.extension())?
            .delete_incident_note(page.id, id)
            .await
            .map_err(database)?;
    }
    Ok(Did::Change)
}
