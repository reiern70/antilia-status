//! The form that adds a monitor or changes one. Issue #8.
//!
//! What it checks is kept with a new monitor and never changes, as its history would tell of two things. The fields of
//! its settings are made from what its plugin declares: this page knows no plugin.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use antilia_widgets::NotifyExt;
use bails::form::{Length, Level, Range, ValidationError};
use bails::{
    BoxFuture, Button, CheckBox, Component, ComponentExt, Container, DataPage, DropDownChoice, Error, ErrorKind,
    EventContext, FeedbackPanel, Form, Handle, InState, Label, Lens, Link, ListView, Loaded, PageContext, PageLink,
    PasswordField, RepeatingView, Result, TextField, lens, template,
};
use serde::{Deserialize, Serialize};

use crate::bell::Bell;
use crate::checks::{CheckResult, Checker, PLUGIN_FAILED};
use crate::monitor::{Monitor, Unreadable};
use crate::pages::monitors::MonitorsPage;
use crate::pages::{admin_layout, database, plugins, store, time};
use crate::plugins::settings::{Field, Setting, Settings, Value};
use crate::plugins::{Expires, Outcome, Plugin, Results};
use crate::reports;
use crate::store::Store;

const MINUTE: u32 = 60;
const HOUR: u32 = 60 * MINUTE;
const DAY: u32 = 24 * HOUR;

/// How often a monitor may be checked, in seconds.
const CHECKS: &[u32] = &[
    30,
    MINUTE,
    2 * MINUTE,
    5 * MINUTE,
    10 * MINUTE,
    15 * MINUTE,
    30 * MINUTE,
    HOUR,
    6 * HOUR,
    12 * HOUR,
    DAY,
];
/// How often a job may report.
const REPORTS: &[u32] = &[
    MINUTE,
    5 * MINUTE,
    10 * MINUTE,
    15 * MINUTE,
    30 * MINUTE,
    HOUR,
    2 * HOUR,
    6 * HOUR,
    12 * HOUR,
    DAY,
    7 * DAY,
    30 * DAY,
    31 * DAY,
];
/// How late a job may report.
const LATE: &[u32] = &[
    0,
    MINUTE,
    5 * MINUTE,
    15 * MINUTE,
    30 * MINUTE,
    HOUR,
    2 * HOUR,
    6 * HOUR,
    12 * HOUR,
    DAY,
    2 * DAY,
    7 * DAY,
];

const FORM: Handle = Handle::new();
const CALL: Handle = Handle::new();
const TIMEOUT: Handle = Handle::new();

#[template("monitor_form.html")]
struct MonitorFormView;

/// The field of a setting that is written: a text or a number.
#[template("setting_input.html")]
struct SettingInput;

/// The field of a secret, which never has one in it.
#[template("setting_secret.html")]
struct SettingSecret;

#[template("setting_choice.html")]
struct SettingChoice;

#[template("setting_flag.html")]
struct SettingFlag;

/// The parameters of `/admin/monitors/edit?id=7`; without `id`, a new monitor of the plugin `kind`, or of the first.
#[derive(Default, Serialize, Deserialize)]
pub struct MonitorFormParams {
    pub id: Option<i64>,
    pub kind: Option<String>,
}

/// What the page keeps between requests.
#[derive(Serialize, Deserialize)]
pub struct Editing {
    /// The settings, without the secret of a job, and without those that are secrets: [`whole`] puts them back.
    monitor: Monitor,
    /// The secrets that are written, by the ids of their settings: never stored with the page's state.
    #[serde(skip)]
    secrets: BTreeMap<String, String>,
    /// The address a saved job calls.
    call: Option<String>,
    /// Whether the plugin was not there when the page was opened, so that `monitor` has none of its settings. The page
    /// stays without it then: a program may describe itself meanwhile, and what is not here must not be saved as empty.
    without_plugin: bool,
}

/// What each request looks up.
pub struct Known {
    /// The plugin of the monitor, unless it is not there.
    plugin: Option<Arc<dyn Plugin>>,
    /// The id and the name of each plugin.
    kinds: Vec<(String, String)>,
    /// Why there is no plugin.
    missing: String,
    /// The settings that have a secret kept.
    kept: Vec<String>,
}

type Shown = Loaded<Editing, Known>;

pub struct MonitorFormPage;

impl DataPage for MonitorFormPage {
    type Params = MonitorFormParams;
    type State = Editing;
    type Data = Known;

    async fn init(params: MonitorFormParams, cx: &PageContext<'_>) -> Result<Editing> {
        let plugins = plugins(cx.extension())?;
        let Some(id) = params.id else {
            let plugin = match &params.kind {
                Some(kind) => plugins.get(kind),
                None => plugins.iter().next(),
            };
            let plugin = plugin.ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no such plugin"))?;
            return Ok(Editing {
                monitor: Monitor::new(plugin.about()),
                secrets: BTreeMap::new(),
                call: None,
                without_plugin: false,
            });
        };
        let mut monitor = store(cx.extension())?
            .monitor(id)
            .await
            .map_err(database)?
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no such monitor"))?;
        // Without the plugin nobody knows which of them are secrets.
        let plugin = plugins.get(&monitor.kind);
        let without_plugin = plugin.is_none();
        monitor.settings = match plugin {
            Some(plugin) => {
                let declared = &plugin.about().settings;
                let mut settings = monitor.settings.in_form(declared);
                for secret in declared.iter().filter(|setting| setting.is_secret()) {
                    settings.remove(&secret.id);
                }
                settings
            }
            None => Settings::default(),
        };
        let key = monitor.report_key.take();
        Ok(Editing {
            monitor,
            secrets: BTreeMap::new(),
            call: key.map(|key| cx.full_url(&reports::path(&key))),
            without_plugin,
        })
    }

    async fn load(editing: &Editing, cx: &PageContext<'_>) -> Result<Known> {
        let plugins = plugins(cx.extension())?;
        let kind = &editing.monitor.kind;
        let there = plugins.get(kind).cloned();
        let missing = if there.is_some() {
            format!("The plugin “{kind}” is there only now: open this page again to see its settings.")
        } else {
            format!("{} So this cannot be checked.", plugins.missing(kind))
        };
        let plugin = there.filter(|_| !editing.without_plugin);
        let declared = plugin.iter().flat_map(|plugin| &plugin.about().settings);
        let secrets: Vec<&Setting> = declared.filter(|setting| setting.is_secret()).collect();
        let kept = if secrets.is_empty() || editing.monitor.id == 0 {
            None
        } else {
            let store = store(cx.extension())?;
            store.monitor(editing.monitor.id).await.map_err(database)?
        };
        let is_kept = |id: &String| kept.as_ref().is_some_and(|kept| !kept.settings.text(id).is_empty());
        let kept = secrets
            .iter()
            .map(|setting| setting.id.clone())
            .filter(is_kept)
            .collect();
        Ok(Known {
            kept,
            missing,
            plugin,
            kinds: plugins
                .iter()
                .map(|plugin| (plugin.about().id.clone(), plugin.about().name.clone()))
                .collect(),
        })
    }

    fn build(page: &Shown) -> Box<dyn Component<Shown>> {
        let is_reported = is_reported(page);
        let is_there = page.data().plugin.is_some();
        Box::new(MonitorFormView {
            layout: admin_layout(),
            title: Label::new(|page: &Shown| {
                let kind = kind_name(page);
                match page.monitor.id {
                    0 => format!("New monitor: {kind}"),
                    _ => format!("Change a monitor: {kind}"),
                }
            }),
            kinds: Container::new(monitor_form_view::Kinds {
                kind: ListView::new(
                    |page: &Shown| page.data().kinds.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
                    |id: String| {
                        let (named, linked, marked) = (id.clone(), id.clone(), id);
                        monitor_form_view::kinds::Kind {
                            open: PageLink::to::<MonitorFormPage>(move |_: &Shown| MonitorFormParams {
                                id: None,
                                kind: Some(linked.clone()),
                            })
                            .with_children(monitor_form_view::kinds::kind::Open {
                                name: Label::new(move |page: &Shown| {
                                    let kinds = &page.data().kinds;
                                    let kind = kinds.iter().find(|(id, _)| *id == named);
                                    kind.map(|(_, name)| name.clone()).unwrap_or_default()
                                }),
                            })
                            .class_when("main", move |page: &Shown| page.monitor.kind == marked),
                        }
                    },
                ),
            })
            .visible_when(|page: &Shown| page.monitor.id == 0),
            call: Container::new(monitor_form_view::Call {
                address: Label::new(|page: &Shown| page.call.clone().unwrap_or_default()),
                renew: Link::new_async(renew),
            })
            .visible_when(|page: &Shown| page.call.is_some())
            .handle(CALL),
            form: Form::new(monitor_form_view::Form {
                name: TextField::new(InState(lens!(Editing => monitor.name)))
                    .required()
                    .validator(Length::max(80))
                    .validator(|text: &String| one_line(text))
                    .label(|_: &Shown| "Name"),
                gone: Label::new(|page: &Shown| format!("{} Its settings stay as they are.", page.data().missing))
                    .visible_when(move |_: &Shown| !is_there),
                settings: fields(page),
                check: Container::new(monitor_form_view::form::Check {
                    interval: DropDownChoice::new(InState(lens!(Editing => monitor.interval_s)), |page: &Shown| {
                        choices(CHECKS, page.monitor.interval_s)
                    })
                    .renderer((u32::to_string, |seconds: &u32| span(*seconds)))
                    .required()
                    .label(|_: &Shown| "Check it every"),
                    timeout: TextField::new(InState(lens!(Editing => monitor.timeout_s)))
                        .required()
                        .validator(Range::between(1, 60))
                        .label(|_: &Shown| "Seconds to wait")
                        .handle(TIMEOUT),
                })
                .visible_when(move |_: &Shown| !is_reported),
                job: Container::new(monitor_form_view::form::Job {
                    interval: DropDownChoice::new(InState(lens!(Editing => monitor.interval_s)), |page: &Shown| {
                        choices(REPORTS, page.monitor.interval_s)
                    })
                    .renderer((u32::to_string, |seconds: &u32| span(*seconds)))
                    .required()
                    .label(|_: &Shown| "The job reports every"),
                    late: DropDownChoice::new(InState(lens!(Editing => monitor.timeout_s)), |page: &Shown| {
                        choices(LATE, page.monitor.timeout_s)
                    })
                    .renderer((u32::to_string, |seconds: &u32| lateness(*seconds)))
                    .required()
                    .label(|_: &Shown| "It may be late by"),
                })
                .visible_when(move |_: &Shown| is_reported),
                failures: TextField::new(InState(lens!(Editing => monitor.failures_to_open)))
                    .required()
                    .validator(Range::between(1, 100))
                    .label(|_: &Shown| "Failures in a row"),
                public: CheckBox::new(InState(lens!(Editing => monitor.public))),
                public_name: TextField::new(InState(lens!(Editing => monitor.public_name)))
                    .validator(Length::max(80))
                    .validator(|text: &String| one_line(text))
                    .label(|_: &Shown| "Name shown there"),
                public_group: TextField::new(InState(lens!(Editing => monitor.public_group)))
                    .validator(Length::max(80))
                    .validator(|text: &String| one_line(text))
                    .label(|_: &Shown| "Group"),
                messages: FeedbackPanel::new().without_next_page(),
                save: Button::new_async(save),
                test: Button::new_async(test).visible_when(move |_: &Shown| !is_reported && is_there),
                cancel: PageLink::to::<MonitorsPage>(|_: &Shown| ()),
            })
            .validator(settings_together)
            .on_error(|_: &mut Shown, cx| cx.add(&FORM))
            .on("submit", |_: &mut Shown, cx| cx.add(&FORM))
            .handle(FORM),
        })
    }
}

/// Whether the results of the monitor come in, by what its plugin says, or else by whether it has an address for them.
fn is_reported(page: &Shown) -> bool {
    match &page.data().plugin {
        Some(plugin) => plugin.about().results == Results::ComeIn,
        None => page.call.is_some(),
    }
}

/// The name of the plugin within a sentence: `web address`.
fn kind_name(page: &Shown) -> String {
    let Some(plugin) = &page.data().plugin else {
        return page.monitor.kind.clone();
    };
    let mut rest = plugin.about().name.chars();
    let first = rest.next().map(|first| first.to_lowercase().to_string());
    first.unwrap_or_default() + rest.as_str()
}

/// The place of the setting `id` in the page, called `settings.<id>`, by the type of its value.
struct TextOf(String);
struct NumberOf(String);
struct FlagOf(String);

macro_rules! lens_of_setting {
    ($lens:ident, $variant:ident, $target:ty) => {
        impl Lens<Editing> for $lens {
            type Target = $target;

            fn get<'s>(&self, editing: &'s Editing) -> Option<&'s $target> {
                match editing.monitor.settings.get(&self.0) {
                    Some(Value::$variant(value)) => Some(value),
                    _ => None,
                }
            }

            fn get_mut<'s>(&self, editing: &'s mut Editing) -> Option<&'s mut $target> {
                match editing.monitor.settings.get_mut(&self.0) {
                    Some(Value::$variant(value)) => Some(value),
                    _ => None,
                }
            }

            fn place(&self, _editing: &Editing) -> Option<String> {
                Some(place_of(&self.0))
            }
        }
    };
}

lens_of_setting!(TextOf, Text, String);
lens_of_setting!(NumberOf, Number, i64);
lens_of_setting!(FlagOf, Flag, bool);

/// What is written into the field of the secret with this id.
struct SecretOf(String);

impl Lens<Editing> for SecretOf {
    type Target = String;

    fn get<'s>(&self, editing: &'s Editing) -> Option<&'s String> {
        static NONE: String = String::new();
        Some(editing.secrets.get(&self.0).unwrap_or(&NONE))
    }

    fn get_mut<'s>(&self, editing: &'s mut Editing) -> Option<&'s mut String> {
        Some(editing.secrets.entry(self.0.clone()).or_default())
    }

    fn place(&self, _editing: &Editing) -> Option<String> {
        Some(place_of(&self.0))
    }
}

fn place_of(setting: &str) -> String {
    format!("settings.{setting}")
}

/// A field for each setting that the plugin declares, under the id of the setting.
fn fields(page: &Shown) -> RepeatingView<Shown> {
    let mut fields = RepeatingView::new();
    let Some(plugin) = &page.data().plugin else {
        return fields;
    };
    for setting in &plugin.about().settings {
        add_field(&mut fields, setting);
    }
    fields
}

fn add_field(fields: &mut RepeatingView<Shown>, setting: &Setting) {
    let id = setting.id.clone();
    let label = || {
        let label = setting.label.clone();
        move |_: &Shown| label.clone()
    };
    let help = || {
        let (help, is_empty) = (setting.help.clone(), setting.help.is_empty());
        Label::new(move |_: &Shown| help.clone()).visible_when(move |_: &Shown| !is_empty)
    };
    match &setting.field {
        Field::Text {
            longest,
            example,
            reads,
        } => {
            let mut value = TextField::new(InState(TextOf(id.clone())))
                .max_length(*longest)
                .validator(|text: &String| one_line(text));
            if setting.required {
                value = value.required();
            }
            if let Some(reads) = *reads {
                value = value.validator(move |text: &String| readable(reads(text)));
            }
            let example = Some(example.clone()).filter(|example| !example.is_empty());
            fields.push(
                id,
                SettingInput {
                    label: Label::new(label()),
                    value: value
                        .label(label())
                        .set_attribute("placeholder", move |_: &Shown| example.clone()),
                    help: help(),
                },
            );
        }
        Field::Secret { longest } => {
            let kept = id.clone();
            fields.push(
                id.clone(),
                SettingSecret {
                    label: Label::new(label()),
                    // Whether it is required depends on whether one is kept, which `whole` looks at.
                    value: PasswordField::new(InState(SecretOf(id)))
                        .optional()
                        .max_length(*longest)
                        .validator(|text: &String| one_line(text))
                        .label(label()),
                    kept: Container::empty().visible_when(move |page: &Shown| page.data().kept.contains(&kept)),
                    help: help(),
                },
            );
        }
        Field::Number { least, most } => {
            let (least, most) = (*least, *most);
            fields.push(
                id.clone(),
                SettingInput {
                    label: Label::new(label()),
                    value: TextField::new(InState(NumberOf(id)))
                        .required()
                        .validator(Range::between(least, most))
                        .label(label())
                        .set_attribute("type", |_: &Shown| "number")
                        .set_attribute("min", move |_: &Shown| least.to_string())
                        .set_attribute("max", move |_: &Shown| most.to_string()),
                    help: help(),
                },
            );
        }
        Field::Choice(choices) => {
            let values: Vec<String> = choices.iter().map(|(value, _)| value.clone()).collect();
            let choices = choices.clone();
            let shown = move |value: &String| {
                let choice = choices.iter().find(|(one, _)| one == value);
                choice.map(|(_, label)| label.clone()).unwrap_or_default()
            };
            fields.push(
                id.clone(),
                SettingChoice {
                    label: Label::new(label()),
                    value: DropDownChoice::new(InState(TextOf(id)), move |_: &Shown| values.clone())
                        .renderer((String::clone, shown))
                        .required()
                        .label(label()),
                    help: help(),
                },
            );
        }
        Field::Flag => fields.push(
            id.clone(),
            SettingFlag {
                label: Label::new(label()),
                value: CheckBox::new(InState(FlagOf(id))),
                help: help(),
            },
        ),
    }
}

/// The choices `given`, with `now`, the value the monitor has, when it is another.
fn choices(given: &[u32], now: u32) -> Vec<u32> {
    let mut choices = given.to_vec();
    if let Err(place) = choices.binary_search(&now) {
        choices.insert(place, now);
    }
    choices
}

/// A time in the largest unit that says it whole: `minute`, `5 minutes`, `90 seconds`.
pub fn span(seconds: u32) -> String {
    let (count, unit) = match seconds {
        0 => return "no time".into(),
        _ if seconds.is_multiple_of(DAY) => (seconds / DAY, "day"),
        _ if seconds.is_multiple_of(HOUR) => (seconds / HOUR, "hour"),
        _ if seconds.is_multiple_of(MINUTE) => (seconds / MINUTE, "minute"),
        _ => (seconds, "second"),
    };
    if count == 1 {
        unit.into()
    } else {
        format!("{count} {unit}s")
    }
}

/// A time a job may be late by, with its number always: `1 hour`.
fn lateness(seconds: u32) -> String {
    match seconds {
        MINUTE | HOUR | DAY => format!("1 {}", span(seconds)),
        _ => span(seconds),
    }
}

fn readable(read: Result<(), Unreadable>) -> Result<(), ValidationError> {
    read.map_err(|wrong| ValidationError::text(wrong.0))
}

/// Refuses what a browser's field of one line never sends, and would break the subject of an email.
fn one_line(text: &str) -> Result<(), ValidationError> {
    if text.chars().any(char::is_control) {
        return Err(ValidationError::text("Write it in one line."));
    }
    Ok(())
}

/// What no field can tell alone.
fn settings_together(page: &Shown) -> Result<(), ValidationError> {
    let monitor = &page.monitor;
    if let Some(plugin) = &page.data().plugin
        && let Err(wrong) = catch_unwind(AssertUnwindSafe(|| plugin.judge(&monitor.settings)))
            .map_err(|_| ValidationError::text(PLUGIN_FAILED))?
    {
        return Err(ValidationError::text(wrong.text).at_place(place_of(&wrong.setting)));
    }
    if !is_reported(page) && monitor.timeout_s > monitor.interval_s {
        return Err(ValidationError::text("Wait for an answer no longer than until the next check.").at(&TIMEOUT));
    }
    Ok(())
}

fn save<'a>(page: &'a mut Shown, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = store_monitor(page, cx).await {
            cx.fail(error);
        }
    })
}

/// The monitor of the form with its secrets: those that are written, else those kept. A kept one goes nowhere else than
/// where it was meant to go, so it must be written again once a setting that leads there changed. The error is for the
/// person who fills in the form.
async fn whole(page: &mut Shown, store: &Store) -> Result<std::result::Result<Monitor, String>> {
    let typed = std::mem::take(&mut page.secrets);
    let mut monitor = page.monitor.clone();
    let declared = page.data().plugin.as_ref().map(|plugin| &plugin.about().settings);
    if declared.is_some_and(|declared| !declared.iter().any(Setting::is_secret)) {
        return Ok(Ok(monitor));
    }
    let kept = match monitor.id {
        0 => None,
        id => store.monitor(id).await.map_err(database)?,
    };
    let Some(declared) = declared else {
        // Its settings are those of a plugin that is not there: they stay.
        if let Some(kept) = kept {
            monitor.settings = kept.settings;
        }
        return Ok(Ok(monitor));
    };
    let kept = kept.map(|kept| kept.settings.as_declared(declared));
    let moved = declared.iter().find(|setting| {
        let is_other = |kept: &Settings| kept.get(&setting.id) != monitor.settings.get(&setting.id);
        setting.leads && kept.as_ref().is_some_and(is_other)
    });
    for secret in declared.iter().filter(|setting| setting.is_secret()) {
        let typed = typed.get(&secret.id).filter(|typed| !typed.is_empty());
        let old = kept
            .as_ref()
            .map(|kept| kept.text(&secret.id))
            .filter(|old| !old.is_empty());
        let value = match (typed, old, moved) {
            (Some(typed), ..) => typed.as_str(),
            (None, Some(_), Some(moved)) => {
                return Ok(Err(format!(
                    "Write “{}” again: “{}” changed, and it goes to no other place than the one it was written for.",
                    secret.label, moved.label
                )));
            }
            (None, Some(old), None) => old,
            (None, None, _) if secret.required => return Ok(Err(format!("{} is required.", secret.label))),
            (None, None, _) => "",
        };
        monitor.settings.set(&secret.id, value);
    }
    Ok(Ok(monitor))
}

/// Saves the monitor and leaves for the list; for a new one whose results come in, to the address where they do.
async fn store_monitor(page: &mut Shown, cx: &mut EventContext<'_>) -> Result<()> {
    let store = store(cx.extension())?;
    if page.data().plugin.is_none() && !page.without_plugin {
        // It went while the page was open, and what was written into its fields with it.
        cx.error(format!("Not saved: {} Open this page again.", page.data().missing));
        return Ok(());
    }
    if let Some(plugin) = page.data().plugin.clone() {
        page.monitor.address = plugin.address(&page.monitor.settings);
    }
    let monitor = match whole(page, &store).await? {
        Ok(monitor) => monitor,
        Err(wrong) => {
            cx.error(wrong);
            return Ok(());
        }
    };
    if monitor.id == 0 {
        let is_reported = is_reported(page);
        let mut added = monitor.clone();
        if is_reported {
            added.report_key = Some(reports::new_key());
        }
        let id = store.add_monitor(&added).await.map_err(database)?;
        ring(cx);
        cx.notify(Level::Success, format!("{} was added.", monitor.name));
        return if is_reported {
            cx.redirect::<MonitorFormPage>(MonitorFormParams {
                id: Some(id),
                kind: None,
            })
        } else {
            cx.redirect::<MonitorsPage>(())
        };
    }
    if store.save_monitor(&monitor).await.map_err(database)? {
        ring(cx);
        cx.notify(Level::Success, format!("{} was saved.", monitor.name));
        return cx.redirect::<MonitorsPage>(());
    }
    cx.error("Not saved: someone changed or deleted this monitor since you opened it. Open it again from the list.");
    Ok(())
}

/// Checks the monitor once with the settings of the form, which are not saved, and says what came back.
fn test<'a>(page: &'a mut Shown, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        let Some(checker) = cx.extension::<Checker>().cloned() else {
            return cx.fail(Error::new(ErrorKind::Internal, "the application has no checker"));
        };
        let plugin = page.data().plugin.clone();
        let expires = plugin.as_ref().and_then(|plugin| plugin.about().expires.as_ref());
        let monitor = match store(cx.extension()) {
            Ok(store) => whole(page, &store).await,
            Err(error) => Err(error),
        };
        let monitor = match monitor {
            Ok(Ok(monitor)) => monitor,
            Ok(Err(wrong)) => return cx.error(wrong),
            Err(error) => return cx.fail(error),
        };
        match checker.check(&monitor).await {
            Outcome::Found(found) if found.up => cx.success(said(&found, expires)),
            Outcome::Found(found) => cx.error(said(&found, expires)),
            Outcome::CannotCheck(reason) => cx.error(format!("It cannot be checked: {reason}")),
        }
    })
}

/// What a check found, in a sentence or two.
fn said(found: &CheckResult, expires: Option<&Expires>) -> String {
    let mut said = if found.up {
        match found.millis {
            Some(millis) => format!("It works: it answered in {millis} ms."),
            None => "It works.".to_owned(),
        }
    } else {
        format!(
            "It failed: {}",
            found.reason.as_deref().unwrap_or("no reason was given.")
        )
    };
    if let Some(status) = found.status {
        said.push_str(&format!(" The status was {status}."));
    }
    if let (Some(at), Some(expires)) = (found.expires_at, expires) {
        said.push_str(&format!(" The {} is good until {}.", expires.what, time(at)));
    }
    said
}

/// Gives a saved job another address to call.
fn renew<'a>(page: &'a mut Shown, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        let renewed = async {
            let key = reports::new_key();
            let changed = store(cx.extension())?.change_report_key(page.monitor.id, &key).await;
            if changed.map_err(database)? {
                Ok(cx.full_url(&reports::path(&key)))
            } else {
                Err(Error::new(ErrorKind::NotFound, "there is no such monitor"))
            }
        }
        .await;
        match renewed {
            Ok(call) => {
                page.call = Some(call);
                cx.add(&CALL);
            }
            Err(error) => cx.fail(error),
        }
    })
}

/// Tells the scheduler and the open pages that a monitor changed.
fn ring(cx: &EventContext<'_>) {
    if let Some(bell) = cx.extension::<Bell>() {
        bell.monitors_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_is_in_its_largest_whole_unit() {
        for (seconds, said) in [
            (0, "no time"),
            (30, "30 seconds"),
            (60, "minute"),
            (90, "90 seconds"),
            (300, "5 minutes"),
            (3600, "hour"),
            (86_400, "day"),
            (604_800, "7 days"),
        ] {
            assert_eq!(span(seconds), said);
        }
    }

    #[test]
    fn a_test_says_what_came_back() {
        let mut found = CheckResult::up(0, 42);
        found.status = Some(200);
        assert_eq!(
            said(&found, None),
            "It works: it answered in 42 ms. The status was 200."
        );
        let refused = CheckResult::down(0, "The connection was refused.");
        assert_eq!(said(&refused, None), "It failed: The connection was refused.");
    }

    #[test]
    fn the_choices_hold_the_value_the_monitor_has() {
        assert_eq!(choices(&[30, 60], 45), [30, 45, 60]);
        assert_eq!(choices(&[30, 60], 60), [30, 60]);
        for given in [CHECKS, REPORTS, LATE] {
            assert!(given.is_sorted());
        }
    }
}
