//! The form that adds a monitor or changes one. Issue #8.
//!
//! What it checks is kept with a new monitor and never changes, as its history would tell of two things.

use antilia_widgets::NotifyExt;
use bails::form::{Length, Level, Range, ValidationError};
use bails::{
    BoxFuture, Button, CheckBox, Component, ComponentExt, Container, DropDownChoice, Error, ErrorKind, EventContext,
    FeedbackPanel, Form, Handle, Label, Link, Page, PageContext, PageLink, Result, TextField, lens, template,
};
use serde::{Deserialize, Serialize};

use crate::bell::Bell;
use crate::checks::{CheckResult, Checker};
use crate::monitor::{self, Kind, Monitor, Statuses, Unreadable};
use crate::pages::monitors::MonitorsPage;
use crate::pages::{admin_layout, database, store, time};
use crate::reports;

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
const CONTAINS: Handle = Handle::new();
const TIMEOUT: Handle = Handle::new();

#[template("monitor_form.html")]
struct MonitorFormView;

/// The parameters of `/admin/monitors/edit?id=7`; without `id`, a new monitor of `kind`.
#[derive(Default, Serialize, Deserialize)]
pub struct MonitorFormParams {
    pub id: Option<i64>,
    pub kind: Option<Kind>,
}

/// What the page keeps between requests.
#[derive(Serialize, Deserialize)]
pub struct Editing {
    /// The settings, without the secret of a job.
    monitor: Monitor,
    /// The address a saved job calls.
    call: Option<String>,
}

pub struct MonitorFormPage;

impl Page for MonitorFormPage {
    type Params = MonitorFormParams;
    type State = Editing;

    async fn init(params: MonitorFormParams, cx: &PageContext<'_>) -> Result<Editing> {
        let Some(id) = params.id else {
            return Ok(Editing {
                monitor: Monitor::new(params.kind.unwrap_or_default()),
                call: None,
            });
        };
        let mut monitor = store(cx.extension())?
            .monitor(id)
            .await
            .map_err(database)?
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no such monitor"))?;
        let key = monitor.report_key.take();
        Ok(Editing {
            monitor,
            call: key.map(|key| cx.full_url(&reports::path(&key))),
        })
    }

    fn build(editing: &Editing) -> Box<dyn Component<Editing>> {
        let kind = editing.monitor.kind;
        Box::new(MonitorFormView {
            layout: admin_layout(),
            title: Label::new(|editing: &Editing| match editing.monitor.id {
                0 => format!("New monitor: {}", kind_name(editing.monitor.kind)),
                _ => format!("Change a monitor: {}", kind_name(editing.monitor.kind)),
            }),
            saved: FeedbackPanel::next_page(),
            kinds: Container::new(monitor_form_view::Kinds {
                http: new_of(Kind::Http),
                tcp: new_of(Kind::Tcp),
                dns: new_of(Kind::Dns),
                report: new_of(Kind::Report),
            })
            .visible_when(|editing: &Editing| editing.monitor.id == 0),
            call: Container::new(monitor_form_view::Call {
                address: Label::new(|editing: &Editing| editing.call.clone().unwrap_or_default()),
                renew: Link::new_async(renew),
            })
            .visible_when(|editing: &Editing| editing.call.is_some())
            .handle(CALL),
            form: Form::new(monitor_form_view::Form {
                name: TextField::new(lens!(Editing => monitor.name))
                    .required()
                    .validator(Length::max(80))
                    .validator(|text: &String| one_line(text))
                    .label(|_: &Editing| "Name"),
                asked: Container::new(monitor_form_view::form::Asked {
                    what: Label::new(|editing: &Editing| address_label(editing.monitor.kind)),
                    address: TextField::new(lens!(Editing => monitor.address))
                        .required()
                        .max_length(2000)
                        .validator(move |text: &String| readable(address(kind, text)))
                        .label(|editing: &Editing| address_label(editing.monitor.kind))
                        .set_attribute("placeholder", |editing: &Editing| match editing.monitor.kind {
                            Kind::Http => "https://example.com",
                            Kind::Tcp => "example.com:5432",
                            Kind::Dns | Kind::Report => "example.com",
                        }),
                })
                .visible_when(move |_: &Editing| kind != Kind::Report),
                dns: Container::new(monitor_form_view::form::Dns {
                    ip: TextField::new(lens!(Editing => monitor.expected_ip))
                        .max_length(100)
                        .validator(|text: &String| readable(monitor::expected_ip(text)))
                        .label(|_: &Editing| "IP address"),
                })
                .visible_when(move |_: &Editing| kind == Kind::Dns),
                web: Container::new(monitor_form_view::form::Web {
                    method: DropDownChoice::new(lens!(Editing => monitor.method), |_: &Editing| {
                        vec!["GET".to_owned(), "HEAD".to_owned()]
                    })
                    .required()
                    .label(|_: &Editing| "Method"),
                    statuses: TextField::new(lens!(Editing => monitor.statuses))
                        .required()
                        .max_length(200)
                        .validator(|text: &String| readable(Statuses::parse(text)))
                        .label(|_: &Editing| "Good statuses"),
                    contains: TextField::new(lens!(Editing => monitor.contains))
                        .max_length(500)
                        .label(|_: &Editing| "Text")
                        .handle(CONTAINS),
                    redirects: TextField::new(lens!(Editing => monitor.redirects))
                        .required()
                        .validator(Range::max(10))
                        .label(|_: &Editing| "Redirects"),
                    cert_days: TextField::new(lens!(Editing => monitor.cert_days))
                        .required()
                        .validator(Range::max(365))
                        .label(|_: &Editing| "Days left"),
                })
                .visible_when(move |_: &Editing| kind == Kind::Http),
                check: Container::new(monitor_form_view::form::Check {
                    interval: DropDownChoice::new(lens!(Editing => monitor.interval_s), |editing: &Editing| {
                        choices(CHECKS, editing.monitor.interval_s)
                    })
                    .renderer((u32::to_string, |seconds: &u32| span(*seconds)))
                    .required()
                    .label(|_: &Editing| "Check it every"),
                    timeout: TextField::new(lens!(Editing => monitor.timeout_s))
                        .required()
                        .validator(Range::between(1, 60))
                        .label(|_: &Editing| "Seconds to wait")
                        .handle(TIMEOUT),
                })
                .visible_when(move |_: &Editing| kind != Kind::Report),
                job: Container::new(monitor_form_view::form::Job {
                    interval: DropDownChoice::new(lens!(Editing => monitor.interval_s), |editing: &Editing| {
                        choices(REPORTS, editing.monitor.interval_s)
                    })
                    .renderer((u32::to_string, |seconds: &u32| span(*seconds)))
                    .required()
                    .label(|_: &Editing| "The job reports every"),
                    late: DropDownChoice::new(lens!(Editing => monitor.timeout_s), |editing: &Editing| {
                        choices(LATE, editing.monitor.timeout_s)
                    })
                    .renderer((u32::to_string, |seconds: &u32| lateness(*seconds)))
                    .required()
                    .label(|_: &Editing| "It may be late by"),
                })
                .visible_when(move |_: &Editing| kind == Kind::Report),
                failures: TextField::new(lens!(Editing => monitor.failures_to_open))
                    .required()
                    .validator(Range::between(1, 100))
                    .label(|_: &Editing| "Failures in a row"),
                public: CheckBox::new(lens!(Editing => monitor.public)),
                public_name: TextField::new(lens!(Editing => monitor.public_name))
                    .validator(Length::max(80))
                    .validator(|text: &String| one_line(text))
                    .label(|_: &Editing| "Name shown there"),
                public_group: TextField::new(lens!(Editing => monitor.public_group))
                    .validator(Length::max(80))
                    .validator(|text: &String| one_line(text))
                    .label(|_: &Editing| "Group"),
                messages: FeedbackPanel::new().without_next_page(),
                save: Button::new_async(save),
                test: Button::new_async(test).visible_when(move |_: &Editing| kind != Kind::Report),
                cancel: PageLink::to::<MonitorsPage>(|_: &Editing| ()),
            })
            .validator(settings_together)
            .on_error(|_: &mut Editing, cx| cx.add(&FORM))
            .on("submit", |_: &mut Editing, cx| cx.add(&FORM))
            .handle(FORM),
        })
    }
}

/// A link to the form of a new monitor of `kind`, marked when it is the one shown.
fn new_of(kind: Kind) -> impl Component<Editing> {
    PageLink::to::<MonitorFormPage>(move |_: &Editing| MonitorFormParams {
        id: None,
        kind: Some(kind),
    })
    .class_when("main", move |editing: &Editing| editing.monitor.kind == kind)
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Http => "web address",
        Kind::Tcp => "port",
        Kind::Dns => "name in DNS",
        Kind::Report => "job that reports",
    }
}

fn address_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Http => "Address",
        Kind::Tcp => "Host and port",
        Kind::Dns | Kind::Report => "Name in DNS",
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

/// Reads `text` as the address of a monitor of `kind`.
fn address(kind: Kind, text: &str) -> Result<(), Unreadable> {
    match kind {
        Kind::Http => monitor::web_address(text).map(drop),
        Kind::Tcp => monitor::port_address(text).map(drop),
        Kind::Dns => monitor::dns_name(text).map(drop),
        Kind::Report => Ok(()),
    }
}

fn readable<T>(read: Result<T, Unreadable>) -> Result<(), ValidationError> {
    read.map(drop).map_err(|wrong| ValidationError::text(wrong.0))
}

/// Refuses what a browser's field of one line never sends, and would break the subject of an email.
fn one_line(text: &str) -> Result<(), ValidationError> {
    if text.chars().any(char::is_control) {
        return Err(ValidationError::text("Write it in one line."));
    }
    Ok(())
}

/// What no field can tell alone.
fn settings_together(editing: &Editing) -> Result<(), ValidationError> {
    let monitor = &editing.monitor;
    if monitor.kind == Kind::Http && monitor.method == "HEAD" && !monitor.contains.is_empty() {
        return Err(
            ValidationError::text("A HEAD request gets no content: choose GET to look for a text.").at(&CONTAINS),
        );
    }
    if monitor.kind != Kind::Report && monitor.timeout_s > monitor.interval_s {
        return Err(ValidationError::text("Wait for an answer no longer than until the next check.").at(&TIMEOUT));
    }
    Ok(())
}

fn save<'a>(editing: &'a mut Editing, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = store_monitor(editing, cx).await {
            cx.fail(error);
        }
    })
}

/// Saves the monitor and leaves for the list; for a new job, to the address it calls.
async fn store_monitor(editing: &mut Editing, cx: &mut EventContext<'_>) -> Result<()> {
    let store = store(cx.extension())?;
    let monitor = &editing.monitor;
    if monitor.id == 0 {
        let is_job = monitor.kind == Kind::Report;
        let mut added = monitor.clone();
        if is_job {
            added.report_key = Some(reports::new_key());
        }
        let id = store.add_monitor(&added).await.map_err(database)?;
        ring(cx);
        let added = format!("{} was added.", monitor.name);
        return if is_job {
            cx.message_on_next_page(Level::Success, added);
            cx.redirect::<MonitorFormPage>(MonitorFormParams {
                id: Some(id),
                kind: None,
            })
        } else {
            cx.notify(Level::Success, added);
            cx.redirect::<MonitorsPage>(())
        };
    }
    if store.save_monitor(monitor).await.map_err(database)? {
        ring(cx);
        cx.notify(Level::Success, format!("{} was saved.", monitor.name));
        return cx.redirect::<MonitorsPage>(());
    }
    cx.error("Not saved: someone changed or deleted this monitor since you opened it. Open it again from the list.");
    Ok(())
}

/// Checks the monitor once with the settings of the form, which are not saved, and says what came back.
fn test<'a>(editing: &'a mut Editing, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        let Some(checker) = cx.extension::<Checker>().cloned() else {
            return cx.fail(Error::new(ErrorKind::Internal, "the application has no checker"));
        };
        let found = checker.check(&editing.monitor).await;
        let said = said(&found);
        if found.up {
            cx.success(said);
        } else {
            cx.error(said);
        }
    })
}

/// What a check found, in a sentence or two.
fn said(found: &CheckResult) -> String {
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
    if let Some(at) = found.cert_expires_at {
        said.push_str(&format!(" The certificate is good until {}.", time(at)));
    }
    said
}

/// Gives a saved job another address to call.
fn renew<'a>(editing: &'a mut Editing, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        let renewed = async {
            let key = reports::new_key();
            let changed = store(cx.extension())?.change_report_key(editing.monitor.id, &key).await;
            if changed.map_err(database)? {
                Ok(cx.full_url(&reports::path(&key)))
            } else {
                Err(Error::new(ErrorKind::NotFound, "there is no such monitor"))
            }
        }
        .await;
        match renewed {
            Ok(call) => {
                editing.call = Some(call);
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
        assert_eq!(said(&found), "It works: it answered in 42 ms. The status was 200.");
        let refused = CheckResult::down(0, "The connection was refused.");
        assert_eq!(said(&refused), "It failed: The connection was refused.");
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
