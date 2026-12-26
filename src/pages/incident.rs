//! One incident and its notes. Issue #12.

use antilia_widgets::NotifyExt;
use bails::form::{Length, Level};
use bails::{
    Button, CheckBox, Component, ComponentExt, Container, DataPage, Error, ErrorKind, EventContext, FeedbackPanel,
    Form, Handle, InState, Label, Link, ListView, Loaded, PageContext, PageLink, Result, TextArea, TextField, lens,
    template,
};
use serde::{Deserialize, Serialize};

use crate::bell::{Bell, CHANGED, Changes};
use crate::incidents::IncidentNote;
use crate::pages::incidents::{IncidentsPage, NOTE_MAX, TITLE_MAX, state, when};
use crate::pages::monitor::MonitorPage;
use crate::pages::question::{Asking, question};
use crate::pages::{Id, admin_layout, database, store, time};
use crate::store::incidents::{ClosedByHand, NamedIncident};

#[template("incident.html")]
struct IncidentView;

/// What the user is doing with an incident.
#[derive(Default, Serialize, Deserialize)]
pub struct Editing {
    id: i64,
    /// What they are asked.
    asking: Asking<Question>,
    /// Whether the form of the title is shown, and what is in it.
    changing: bool,
    title: String,
    public: bool,
    /// The note they write.
    note: String,
    /// The note they change, and its text.
    changed_note: Option<i64>,
    changed_text: String,
}

/// What an administrator is asked about.
#[derive(Serialize, Deserialize)]
enum Question {
    /// Whether the incident is over.
    Close,
    /// Whether to delete the note of this id.
    Delete(i64),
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
            all: PageLink::to::<IncidentsPage>(|_: &Shown| ()),
            incident: Container::new(incident_view::Incident {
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
                        let title = format!("Close {}?", page.data().row.incident.title);
                        let text = "Is it over? It is not opened again.";
                        page.asking.ask(cx, Question::Close, title, text, "Close the incident");
                    })
                    .visible_when(can_close),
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
                                    cx.add(&NOTES);
                                }),
                                delete: Link::new(move |page: &mut Shown, cx: &mut EventContext<'_>| {
                                    let text = "It cannot be brought back.";
                                    let title = "Delete the note?".to_owned();
                                    page.asking.ask(cx, Question::Delete(id), title, text, "Delete");
                                }),
                            })
                            .visible_when(move |page: &Shown| page.changed_note != Some(id)),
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
            question: question(InState(lens!(Editing => asking)), |page: &mut Shown, cx, asked| {
                Box::pin(async move {
                    let result = match asked {
                        Question::Close => close(page, cx).await,
                        Question::Delete(note) => delete_note(page, cx, note).await,
                    };
                    answer(result, cx);
                })
            }),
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
    /// Something changed, which this tells: `INCIDENT` renders again, and the open pages are told.
    Change(&'static str),
    /// Another did it before, or deleted what it was about, which this tells.
    Nothing(&'static str),
    /// The incident is no longer there.
    Gone,
}

fn answer(result: Result<Did>, cx: &mut EventContext<'_>) {
    match result {
        Ok(Did::Nothing(why)) => {
            cx.notify(Level::Warning, why);
            cx.add(&INCIDENT);
        }
        Ok(Did::Change(what)) => {
            cx.notify(Level::Success, what);
            if let Some(bell) = cx.extension::<Bell>() {
                bell.changed();
            }
            cx.add(&INCIDENT);
        }
        Ok(Did::Gone) => {
            cx.notify(Level::Warning, "The incident was deleted meanwhile.");
            if let Err(error) = cx.redirect::<IncidentsPage>(()) {
                cx.fail(error);
            }
        }
        Err(error) => cx.fail(error),
    }
}

async fn close(page: &Shown, cx: &EventContext<'_>) -> Result<Did> {
    let closed = store(cx.extension())?
        .close_incident(page.id, crate::now())
        .await
        .map_err(database)?;
    let ClosedByHand::Yes { alerted } = closed else {
        return Ok(Did::Nothing("The incident was closed meanwhile."));
    };
    if let (true, Some(bell)) = (alerted, cx.extension::<Bell>()) {
        bell.alerts_waiting();
    }
    Ok(Did::Change("The incident is closed."))
}

async fn change(page: &mut Shown, cx: &EventContext<'_>) -> Result<Did> {
    let kept = store(cx.extension())?
        .change_incident(page.id, &page.title, page.public)
        .await
        .map_err(database)?;
    page.changing = false;
    Ok(if kept {
        Did::Change("The incident was saved.")
    } else {
        Did::Gone
    })
}

async fn add_note(page: &mut Shown, cx: &EventContext<'_>) -> Result<Did> {
    let kept = store(cx.extension())?
        .add_incident_note(page.id, &page.note, crate::now())
        .await
        .map_err(database)?;
    page.note.clear();
    Ok(if kept {
        Did::Change("The note was added.")
    } else {
        Did::Gone
    })
}

async fn change_note(page: &mut Shown, cx: &EventContext<'_>) -> Result<Did> {
    let Some(id) = page.changed_note.take() else {
        return Ok(Did::Nothing("No note was being changed."));
    };
    let kept = store(cx.extension())?
        .change_incident_note(page.id, id, &page.changed_text)
        .await
        .map_err(database)?;
    Ok(if kept {
        Did::Change("The note was saved.")
    } else {
        Did::Nothing("The note was deleted meanwhile.")
    })
}

async fn delete_note(page: &mut Shown, cx: &EventContext<'_>, id: i64) -> Result<Did> {
    store(cx.extension())?
        .delete_incident_note(page.id, id)
        .await
        .map_err(database)?;
    if page.changed_note == Some(id) {
        page.changed_note = None;
    }
    Ok(Did::Change("The note was deleted."))
}
