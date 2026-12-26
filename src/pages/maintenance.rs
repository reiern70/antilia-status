//! The planned maintenances: the list, and the form that adds one or changes one. Issue #17.

use antilia_widgets::{Autocomplete, ChoiceProvider, NotifyExt};
use bails::form::{Length, Level, ValidationError};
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
use crate::pages::question::{Asking, question};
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
    asking: Asking<i64>,
}

/// The maintenance in the form.
#[derive(Serialize, Deserialize)]
struct Draft {
    /// `0` for a new one.
    id: i64,
    title: String,
    starts: Option<NaiveDateTime>,
    ends: Option<NaiveDateTime>,
    /// `None` while another is chosen.
    zone: Option<String>,
    repeats: Repeats,
    monitors: Vec<MaintainedMonitor>,
}

impl Draft {
    fn new(zone: Option<String>) -> Self {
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
            zone: Some(maintenance.zone.clone()),
            repeats: maintenance.repeats,
            monitors: planned.monitors.clone(),
        }
    }

    fn plan(&self) -> std::result::Result<Maintenance, Unreadable> {
        let (Some(starts), Some(ends)) = (self.starts, self.ends) else {
            return Err(Unreadable("Write when it starts and when it ends."));
        };
        let Some(zone) = &self.zone else {
            return Err(Unreadable("Choose the time zone."));
        };
        let planned = Maintenance::plan(&self.title, starts, ends, self.repeats, zone)?;
        Ok(Maintenance { id: self.id, ..planned })
    }
}

/// The time zones, to choose one by a part of its name, as `new york` for `America/New_York`.
struct Zones;

impl Zones {
    /// At most `max` zones that hold `term`, those whose city begins with it first.
    fn with(term: &str, max: usize) -> Vec<String> {
        let plain = |text: &str| text.replace('_', " ").to_lowercase();
        let term = plain(term);
        let (mut first, rest): (Vec<_>, Vec<_>) = chrono_tz::TZ_VARIANTS
            .iter()
            .map(|zone| zone.name())
            .filter(|name| plain(name).contains(&term))
            .partition(|name| plain(name.rsplit('/').next().unwrap_or(name)).starts_with(&term));
        first.extend(rest);
        first.into_iter().take(max).map(str::to_owned).collect()
    }
}

impl<S: Sync> ChoiceProvider<S> for Zones {
    type Choice = String;

    fn search<'a>(
        &'a self,
        term: &'a str,
        max: usize,
        _page: &'a S,
        _cx: &'a PageContext<'_>,
    ) -> BoxFuture<'a, Result<Vec<String>>> {
        Box::pin(async move { Ok(Self::with(term, max)) })
    }

    fn key(&self, zone: &String) -> String {
        zone.clone()
    }

    fn label(&self, zone: &String) -> String {
        zone.clone()
    }

    fn choice<'a>(&'a self, key: &'a str, _page: &'a S, _cx: &'a PageContext<'_>) -> BoxFuture<'a, Option<String>> {
        let zone = key.parse::<chrono_tz::Tz>().ok();
        Box::pin(async move { zone.map(|zone| zone.name().to_owned()) })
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
            draft: Draft::new(Some(last.map_or_else(|| "UTC".into(), |last| last.zone))),
            asking: Asking::default(),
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
                            cx.add(&FORM);
                            cx.focus(&TITLE);
                        }),
                        delete: Link::new(move |page: &mut View, cx| {
                            let title = shown(page, id, |row| format!("Delete “{}”?", row.planned.maintenance.title));
                            let text = "From then on, a failed check of its monitors opens an incident.";
                            page.asking.ask(cx, id, title, text, "Delete");
                        }),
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
                zone: Autocomplete::new(InState(lens!(Planning => draft.zone)), Zones)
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
            question: question(InState(lens!(Planning => asking)), delete),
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
        cx.notify(Level::Success, format!("“{}” was saved.", maintenance.title));
        ring(cx);
    } else {
        cx.notify(
            Level::Warning,
            format!("“{}” was deleted meanwhile.", maintenance.title),
        );
    }
    page.draft = Draft::new(Some(maintenance.zone));
    Ok(())
}

/// Deletes the maintenance `id`, which the administrator was asked about.
fn delete<'a>(page: &'a mut View, cx: &'a mut EventContext<'_>, id: i64) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = remove(page, cx, id).await {
            cx.fail(error);
        }
    })
}

async fn remove(page: &mut View, cx: &mut EventContext<'_>, id: i64) -> Result<()> {
    let title = shown(page, id, |row| row.planned.maintenance.title.clone());
    store(cx.extension())?.delete_maintenance(id).await.map_err(database)?;
    cx.notify(Level::Success, format!("“{title}” was deleted."));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_is_found_by_its_city_first() {
        assert_eq!(Zones::with("new york", 10), ["America/New_York"]);
        assert_eq!(Zones::with("madrid", 10), ["Europe/Madrid"]);
        assert_eq!(Zones::with("pan", 1), ["America/Panama"]);
        assert_eq!(Zones::with("europe/", 3).len(), 3);
        assert!(Zones::with("nowhere", 10).is_empty());
    }
}
