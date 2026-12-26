//! The planned maintenances: the list, and the form that adds one or changes one. Issue #17.

use bails::form::{Length, ValidationError};
use bails::{
    BoxFuture, Button, CheckBoxMultipleChoice, Component, ComponentExt, Container, DataPage, DropDownChoice,
    EventContext, FeedbackPanel, Form, Handle, InState, Label, Link, ListView, Loaded, PageContext, Result, TextField,
    lens, template,
};
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::bell::{Bell, CHANGED, Changes};
use crate::maintenance::{Maintenance, Repeats, TITLE_LENGTH};
use crate::monitor::Unreadable;
use crate::pages::{admin_layout, database, store};
use crate::store::{MaintainedMonitor, PlannedMaintenance};

/// The most monitors a row of the list names.
const NAMED: usize = 10;

const LIST: Handle = Handle::new();
const FORM: Handle = Handle::new();
const TITLE: Handle = Handle::new();

#[template("maintenance.html")]
struct MaintenanceView;

pub struct MaintenancePage;

/// What the administrator is doing.
#[derive(Serialize, Deserialize)]
pub struct Planning {
    draft: Draft,
    /// The maintenance they are asked about.
    deleting: Option<i64>,
}

/// The maintenance in the form.
#[derive(Serialize, Deserialize)]
struct Draft {
    /// `0` for a new one.
    id: i64,
    title: String,
    starts: Option<NaiveDateTime>,
    ends: Option<NaiveDateTime>,
    zone: String,
    repeats: Repeats,
    monitors: Vec<MaintainedMonitor>,
}

impl Draft {
    fn new(zone: String) -> Self {
        Self {
            id: 0,
            title: String::new(),
            starts: None,
            ends: None,
            zone,
            repeats: Repeats::Never,
            monitors: Vec::new(),
        }
    }

    fn of(planned: &PlannedMaintenance) -> Self {
        let maintenance = &planned.maintenance;
        let (starts, ends) = maintenance.local_times().unzip();
        Self {
            id: maintenance.id,
            title: maintenance.title.clone(),
            starts,
            ends,
            zone: maintenance.zone.clone(),
            repeats: maintenance.repeats,
            monitors: planned.monitors.clone(),
        }
    }

    fn plan(&self) -> std::result::Result<Maintenance, Unreadable> {
        let (Some(starts), Some(ends)) = (self.starts, self.ends) else {
            return Err(Unreadable("Write when it starts and when it ends."));
        };
        let planned = Maintenance::plan(&self.title, starts, ends, self.repeats, &self.zone)?;
        Ok(Maintenance { id: self.id, ..planned })
    }
}

/// What a request loads: the maintenances as the list shows them, and the monitors to choose from.
#[derive(Default)]
pub struct Plans {
    rows: Vec<Row>,
    monitors: Vec<MaintainedMonitor>,
}

struct Row {
    planned: PlannedMaintenance,
    state: State,
    when: String,
}

/// In the order of the list.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    On,
    Next,
    Over,
}

type View = Loaded<Planning, Plans>;

impl Plans {
    /// The maintenances on now, then the next ones, the first to begin first, then those over, the last first.
    fn at(now: i64, planned: Vec<PlannedMaintenance>, monitors: Vec<MaintainedMonitor>) -> Self {
        let mut rows: Vec<(i64, Row)> = planned
            .into_iter()
            .map(|planned| {
                let maintenance = &planned.maintenance;
                let next = maintenance.period_from(now);
                let state = match next {
                    Some(period) if period.is_on(now) => State::On,
                    Some(_) => State::Next,
                    None => State::Over,
                };
                let shown = next.unwrap_or_else(|| maintenance.first_period());
                let order = if state == State::Over {
                    -shown.ends_at
                } else {
                    shown.starts_at
                };
                let when = shown.shown(&maintenance.zone);
                (order, Row { planned, state, when })
            })
            .collect();
        rows.sort_by_key(|(order, row)| (row.state, *order));
        Self {
            rows: rows.into_iter().map(|(_, row)| row).collect(),
            monitors,
        }
    }

    fn row(&self, id: i64) -> Option<&Row> {
        self.rows.iter().find(|row| row.planned.maintenance.id == id)
    }
}

impl Row {
    fn state(&self) -> &'static str {
        match self.state {
            State::On => "On now",
            State::Next => "Next",
            State::Over => "Over",
        }
    }

    fn monitors(&self) -> String {
        let monitors = &self.planned.monitors;
        if monitors.is_empty() {
            return "Of no monitor: those it had were deleted.".into();
        }
        let names: Vec<&str> = monitors
            .iter()
            .take(NAMED)
            .map(|monitor| monitor.name.as_str())
            .collect();
        match monitors.len() - names.len() {
            0 => names.join(", "),
            more => format!("{} and {more} more", names.join(", ")),
        }
    }
}

fn repeats(repeats: Repeats) -> &'static str {
    match repeats {
        Repeats::Never => "Once",
        Repeats::Daily => "Each day",
        Repeats::Weekly => "Each week",
        Repeats::Monthly => "Each month",
    }
}

/// What `read` reads of the maintenance `id`, or nothing when it is gone.
fn shown(page: &View, id: i64, read: impl Fn(&Row) -> String) -> String {
    page.data().row(id).map(read).unwrap_or_default()
}

impl DataPage for MaintenancePage {
    type Params = ();
    type State = Planning;
    type Data = Plans;

    async fn init(_params: (), cx: &PageContext<'_>) -> Result<Planning> {
        let planned = store(cx.extension())?.maintenances().await.map_err(database)?;
        // The zone of the last one planned is likely that of the next.
        let last = planned
            .into_iter()
            .map(|planned| planned.maintenance)
            .max_by_key(|last| last.id);
        Ok(Planning {
            draft: Draft::new(last.map_or_else(|| "UTC".into(), |last| last.zone)),
            deleting: None,
        })
    }

    async fn load(_planning: &Planning, cx: &PageContext<'_>) -> Result<Plans> {
        let store = store(cx.extension())?;
        let planned = store.maintenances().await.map_err(database)?;
        let monitors = store.maintainable_monitors().await.map_err(database)?;
        Ok(Plans::at(crate::now(), planned, monitors))
    }

    fn build(_page: &View) -> Box<dyn Component<View>> {
        use maintenance_view::list::Rows;

        Box::new(MaintenanceView {
            layout: admin_layout(),
            list: Container::new(maintenance_view::List {
                none: Container::empty().visible_when(|page: &View| page.data().rows.is_empty()),
                rows: ListView::new(
                    |page: &View| {
                        let rows = page.data().rows.iter();
                        rows.map(|row| row.planned.maintenance.id).collect::<Vec<_>>()
                    },
                    |id: i64| Rows {
                        title: Label::new(move |page: &View| {
                            shown(page, id, |row| row.planned.maintenance.title.clone())
                        }),
                        state: Label::new(move |page: &View| shown(page, id, |row| row.state().into()))
                            .append_attribute(
                                "class",
                                move |page: &View| match page.data().row(id)?.state {
                                    State::On => Some("planned"),
                                    State::Next => None,
                                    State::Over => Some("soft"),
                                },
                                " ",
                            ),
                        when: Label::new(move |page: &View| shown(page, id, |row| row.when.clone())),
                        repeats: Label::new(move |page: &View| {
                            shown(page, id, |row| repeats(row.planned.maintenance.repeats).into())
                        }),
                        monitors: Label::new(move |page: &View| shown(page, id, Row::monitors)),
                        change: Link::new(move |page: &mut View, cx| {
                            if let Some(draft) = page.data().row(id).map(|row| Draft::of(&row.planned)) {
                                page.draft = draft;
                            }
                            page.deleting = None;
                            cx.add(&LIST);
                            cx.add(&FORM);
                            cx.focus(&TITLE);
                        }),
                        delete: Link::new(move |page: &mut View, cx| {
                            page.deleting = Some(id);
                            cx.add(&LIST);
                        })
                        .visible_when(move |page: &View| page.deleting != Some(id)),
                        confirm: Container::new(maintenance_view::list::rows::Confirm {
                            yes: Link::new_async(delete),
                            no: Link::new(|page: &mut View, cx| {
                                page.deleting = None;
                                cx.add(&LIST);
                            }),
                        })
                        .visible_when(move |page: &View| page.deleting == Some(id)),
                    },
                ),
            })
            .on_topic(CHANGED, |_: &mut View, cx, changes: Changes| {
                // Not the form: what is being written in it is not known here.
                if changes.all {
                    cx.add(&LIST);
                } else {
                    cx.keep_page();
                }
            })
            .handle(LIST),
            form: Form::new(maintenance_view::Form {
                heading: Label::new(|page: &View| match page.draft.id {
                    0 => "Plan a maintenance",
                    _ => "Change the maintenance",
                }),
                messages: FeedbackPanel::within_parent(),
                title: TextField::new(InState(lens!(Planning => draft.title)))
                    .required()
                    .validator(Length::max(TITLE_LENGTH))
                    .label(|_: &View| "Title")
                    .handle(TITLE),
                starts: TextField::new(InState(lens!(Planning => draft.starts)))
                    .required()
                    .label(|_: &View| "Starts"),
                ends: TextField::new(InState(lens!(Planning => draft.ends)))
                    .required()
                    .label(|_: &View| "Ends"),
                zone: DropDownChoice::new(InState(lens!(Planning => draft.zone)), |_: &View| {
                    chrono_tz::TZ_VARIANTS
                        .iter()
                        .map(|zone| zone.name().to_owned())
                        .collect::<Vec<_>>()
                })
                .required()
                .label(|_: &View| "Time zone"),
                repeats: DropDownChoice::new(InState(lens!(Planning => draft.repeats)), |_: &View| {
                    vec![Repeats::Never, Repeats::Daily, Repeats::Weekly, Repeats::Monthly]
                })
                .renderer((
                    |choice: &Repeats| repeats(*choice).to_owned(),
                    |choice: &Repeats| repeats(*choice).to_owned(),
                ))
                .required()
                .label(|_: &View| "Repeats"),
                monitors: CheckBoxMultipleChoice::new(InState(lens!(Planning => draft.monitors)), |page: &View| {
                    page.data().monitors.clone()
                })
                .renderer((
                    |monitor: &MaintainedMonitor| monitor.id.to_string(),
                    |monitor: &MaintainedMonitor| monitor.name.clone(),
                ))
                .required()
                .label(|_: &View| "Monitors"),
                save: Button::new_async(save),
                cancel: Button::new(|page: &mut View, cx| {
                    page.draft = Draft::new(page.draft.zone.clone());
                    cx.add(&FORM);
                })
                .skip_validation()
                .visible_when(|page: &View| page.draft.id != 0),
            })
            .validator(|page: &View| match page.draft.plan() {
                Ok(_) => Ok(()),
                Err(Unreadable(why)) => Err(ValidationError::text(why)),
            })
            .on_error(|_: &mut View, cx| cx.add(&FORM))
            .on("submit", |_: &mut View, cx| {
                cx.add(&LIST);
                cx.add(&FORM);
            })
            .handle(FORM),
        })
    }
}

/// Saves the maintenance in the form, which the form's validator took.
fn save<'a>(page: &'a mut View, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = keep(page, cx).await {
            cx.fail(error);
        }
    })
}

async fn keep(page: &mut View, cx: &mut EventContext<'_>) -> Result<()> {
    let Ok(maintenance) = page.draft.plan() else {
        return Ok(());
    };
    let monitors: Vec<i64> = page.draft.monitors.iter().map(|monitor| monitor.id).collect();
    let store = store(cx.extension())?;
    if store
        .save_maintenance(&maintenance, &monitors)
        .await
        .map_err(database)?
        .is_some()
    {
        cx.success(format!("“{}” was saved.", maintenance.title));
        ring(cx);
    } else {
        cx.warning(format!("“{}” was deleted meanwhile.", maintenance.title));
    }
    page.draft = Draft::new(maintenance.zone);
    Ok(())
}

/// Deletes the maintenance the administrator was asked about.
fn delete<'a>(page: &'a mut View, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = remove(page, cx).await {
            cx.fail(error);
        }
    })
}

async fn remove(page: &mut View, cx: &mut EventContext<'_>) -> Result<()> {
    let Some(id) = page.deleting.take() else { return Ok(()) };
    store(cx.extension())?.delete_maintenance(id).await.map_err(database)?;
    if page.draft.id == id {
        page.draft = Draft::new(page.draft.zone.clone());
        cx.add(&FORM);
    }
    ring(cx);
    cx.add(&LIST);
    Ok(())
}

/// Tells the open pages.
fn ring(cx: &EventContext<'_>) {
    if let Some(bell) = cx.extension::<Bell>() {
        bell.changed();
    }
}
