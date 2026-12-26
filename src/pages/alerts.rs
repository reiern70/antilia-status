//! The channels of the alerts, and the mail server. Issue #13, with #14.

use antilia_widgets::NotifyExt;
use bails::form::{Length, Level, Range, ValidationError};
use bails::{
    BoxFuture, Button, Component, ComponentExt, Container, DataPage, DropDownChoice, EventContext, FeedbackPanel, Form,
    Handle, InState, Label, Link, ListView, Loaded, PageContext, PageLink, PasswordField, Result, TextField, lens,
    template,
};
use serde::{Deserialize, Serialize};

use crate::alerts::email::{self, MailServer, Security};
use crate::alerts::queue::{send_now, test_alert};
use crate::alerts::{Channel, ChannelKind};
use crate::bell::{Bell, CHANGED, Changes};
use crate::checks::Checker;
use crate::incidents::IncidentEvent;
use crate::monitor::Unreadable;
use crate::pages::question::{Asking, question};
use crate::pages::webhooks::WebhooksPage;
use crate::pages::{admin_layout, database, store, time};
use crate::store::Delivery;

/// How many of the last alerts are shown.
const LAST_ALERTS: u32 = 20;

const ADDRESSES: Handle = Handle::new();
/// The part of the page that changes by itself.
const LAST: Handle = Handle::new();

#[template("alerts.html")]
struct AlertsView;

/// What the administrator is writing.
#[derive(Default, Serialize, Deserialize)]
pub struct Writing {
    name: String,
    email: String,
    /// Without its password, which is not even read for the page.
    server: MailServer,
    /// A new password, as it was sent: never stored with the page's state.
    #[serde(skip)]
    password: String,
    /// The channel they are asked about.
    asking: Asking<i64>,
}

/// What the page shows of the database, loaded for each request.
#[derive(Default)]
pub struct Kept {
    emails: Vec<Channel>,
    has_server: bool,
    has_password: bool,
    deliveries: Vec<Delivery>,
}

type Shown = Loaded<Writing, Kept>;

pub struct AlertsPage;

impl DataPage for AlertsPage {
    type Params = ();
    type State = Writing;
    type Data = Kept;

    async fn init(_params: (), cx: &PageContext<'_>) -> Result<Writing> {
        let mut server = store(cx.extension())?
            .mail_server()
            .await
            .map_err(database)?
            .unwrap_or_default();
        server.password = None;
        Ok(Writing {
            server,
            ..Writing::default()
        })
    }

    async fn load(_writing: &Writing, cx: &PageContext<'_>) -> Result<Kept> {
        let store = store(cx.extension())?;
        let server = store.mail_server().await.map_err(database)?;
        Ok(Kept {
            emails: store.channels(ChannelKind::Email).await.map_err(database)?,
            has_server: server.is_some(),
            has_password: server.is_some_and(|server| server.password.is_some()),
            deliveries: store.last_deliveries(LAST_ALERTS).await.map_err(database)?,
        })
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        Box::new(AlertsView {
            layout: admin_layout(),
            webhooks: PageLink::to::<WebhooksPage>(|_: &Shown| ()),
            addresses: Container::new(alerts_view::Addresses {
                none: Container::empty().visible_when(|page: &Shown| page.data().emails.is_empty()),
                emails: ListView::new(
                    |page: &Shown| page.data().emails.iter().map(|channel| channel.id).collect::<Vec<_>>(),
                    |id: i64| alerts_view::addresses::Emails {
                        name: Label::new(move |page: &Shown| {
                            email_of(page, id)
                                .map(|channel| channel.name.clone())
                                .unwrap_or_default()
                        }),
                        off: Container::empty().visible_when(move |page: &Shown| !is_on(page, id)),
                        address: Label::new(move |page: &Shown| {
                            email_of(page, id)
                                .map(|channel| channel.target.clone())
                                .unwrap_or_default()
                        }),
                        test: Link::new_async(move |page: &mut Shown, cx: &mut EventContext<'_>| {
                            change(page, cx, id, Change::Test)
                        }),
                        turn_off: Link::new_async(move |page: &mut Shown, cx: &mut EventContext<'_>| {
                            change(page, cx, id, Change::Turn(false))
                        })
                        .visible_when(move |page: &Shown| is_on(page, id)),
                        turn_on: Link::new_async(move |page: &mut Shown, cx: &mut EventContext<'_>| {
                            change(page, cx, id, Change::Turn(true))
                        })
                        .visible_when(move |page: &Shown| !is_on(page, id)),
                        delete: Link::new(move |page: &mut Shown, cx: &mut EventContext<'_>| {
                            let address = email_of(page, id).map(|channel| channel.target.clone());
                            let title = format!("Delete {}?", address.unwrap_or_default());
                            let text = "It gets no more alerts, nor those that wait.";
                            page.asking.ask(cx, id, title, text, "Delete");
                        }),
                    },
                ),
            })
            .handle(ADDRESSES),
            new: Form::new(alerts_view::New {
                messages: FeedbackPanel::within_parent(),
                name: TextField::new(InState(lens!(Writing => name)))
                    .required()
                    .validator(Length::max(80))
                    .label(|_: &Shown| "Name"),
                email: TextField::new(InState(lens!(Writing => email)))
                    .required()
                    .validator(|text: &String| readable(email::address(text)))
                    .label(|_: &Shown| "Email"),
                add: Button::new_async(add),
            }),
            missing: Container::empty().visible_when(|page: &Shown| !page.data().has_server),
            server: Form::new(alerts_view::Server {
                messages: FeedbackPanel::within_parent(),
                host: TextField::new(InState(lens!(Writing => server.host)))
                    .required()
                    .validator(|text: &String| readable(email::server_name(text)))
                    .label(|_: &Shown| "Server"),
                port: TextField::new(InState(lens!(Writing => server.port)))
                    .required()
                    .validator(Range::min(1))
                    .label(|_: &Shown| "Port"),
                security: DropDownChoice::new(InState(lens!(Writing => server.security)), |_: &Shown| {
                    Security::ALL.to_vec()
                })
                .renderer((
                    |security: &Security| security.key().to_owned(),
                    |security: &Security| security.label().to_owned(),
                )),
                from: TextField::new(InState(lens!(Writing => server.from)))
                    .required()
                    .validator(|text: &String| readable(email::address(text)))
                    .label(|_: &Shown| "Emails come from"),
                user: TextField::new(InState(lens!(Writing => server.user)))
                    .validator(Length::max(200))
                    .label(|_: &Shown| "User"),
                password: PasswordField::new(InState(lens!(Writing => password)))
                    .optional()
                    .max_length(500)
                    .label(|_: &Shown| "Password"),
                kept: Container::empty().visible_when(|page: &Shown| page.data().has_password),
                save: Button::new_async(save),
            }),
            last: Container::new(alerts_view::Last {
                quiet: Container::empty().visible_when(|page: &Shown| page.data().deliveries.is_empty()),
                deliveries: ListView::new(
                    |page: &Shown| {
                        page.data()
                            .deliveries
                            .iter()
                            .map(|delivery| delivery.id)
                            .collect::<Vec<_>>()
                    },
                    |id: i64| alerts_view::last::Deliveries {
                        about: Label::new(move |page: &Shown| {
                            delivery(page, id).map(|told| told.about.clone()).unwrap_or_default()
                        }),
                        event: Label::new(move |page: &Shown| {
                            delivery(page, id)
                                .map(|told| match told.event {
                                    IncidentEvent::Opened if told.blind => "cannot be checked",
                                    IncidentEvent::Closed if told.blind => "checked again",
                                    IncidentEvent::Opened => "opened",
                                    IncidentEvent::Closed => "closed",
                                })
                                .unwrap_or_default()
                        }),
                        channel: Label::new(move |page: &Shown| {
                            delivery(page, id).map(|told| told.channel.clone()).unwrap_or_default()
                        }),
                        outcome: Label::new(move |page: &Shown| delivery(page, id).map(outcome).unwrap_or_default()),
                    },
                ),
            })
            .on_topic(CHANGED, |_: &mut Shown, cx, changes: Changes| {
                // Not the forms: what is being written in them is not known here.
                if changes.all {
                    cx.add(&LAST);
                } else {
                    cx.keep_page();
                }
            })
            .handle(LAST),
            question: question(InState(lens!(Writing => asking)), |page: &mut Shown, cx, id| {
                change(page, cx, id, Change::Delete)
            }),
        })
    }
}

fn readable<T>(read: std::result::Result<T, Unreadable>) -> std::result::Result<(), ValidationError> {
    read.map(drop).map_err(|why| ValidationError::text(why.to_string()))
}

fn email_of(page: &Shown, id: i64) -> Option<&Channel> {
    page.data().emails.iter().find(|channel| channel.id == id)
}

fn is_on(page: &Shown, id: i64) -> bool {
    email_of(page, id).is_some_and(|channel| channel.enabled)
}

fn delivery(page: &Shown, id: i64) -> Option<&Delivery> {
    page.data().deliveries.iter().find(|delivery| delivery.id == id)
}

/// What became of an alert.
fn outcome(delivery: &Delivery) -> String {
    let error = delivery.last_error.as_deref().unwrap_or_default();
    match (delivery.sent_at, delivery.next_attempt_at) {
        (Some(at), _) => format!("Sent {}", time(at)),
        (None, None) => format!("Not sent. {error}"),
        (None, Some(_)) if error.is_empty() => "Waiting".into(),
        (None, Some(next)) => format!("Failed {} times, again at {}. {error}", delivery.attempts, time(next)),
    }
}

/// What a link of an address does to it.
#[derive(Clone, Copy)]
enum Change {
    Test,
    Turn(bool),
    Delete,
}

fn change<'a>(_page: &'a mut Shown, cx: &'a mut EventContext<'_>, id: i64, change: Change) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = try_change(cx, id, change).await {
            cx.fail(error);
        }
    })
}

async fn try_change(cx: &mut EventContext<'_>, id: i64, change: Change) -> Result<()> {
    let store = store(cx.extension())?;
    cx.add(&ADDRESSES);
    // A webhook is not this page's to change, whatever id it is sent.
    let channel = store.channel(id).await.map_err(database)?;
    let Some(channel) = channel.filter(|channel| channel.kind == ChannelKind::Email) else {
        cx.notify(Level::Warning, "That address was deleted meanwhile.");
        return Ok(());
    };
    match change {
        Change::Test => {
            let checker = cx.extension::<Checker>().cloned().unwrap_or_default();
            match send_now(&store, &checker, &channel, &test_alert()).await {
                Ok(()) => cx.notify(
                    Level::Success,
                    format!("The mail server took a test for {}.", channel.target),
                ),
                Err(error) => cx.notify(
                    Level::Error,
                    format!("The test for {} was not sent. {error}", channel.target),
                ),
            }
        }
        Change::Turn(on) => {
            store.turn_channel(id, on).await.map_err(database)?;
            let what = if on {
                "gets the alerts again"
            } else {
                "gets no alerts now"
            };
            cx.notify(Level::Success, format!("{} {what}.", channel.target));
        }
        Change::Delete => {
            store.delete_channel(id).await.map_err(database)?;
            cx.notify(Level::Success, format!("{} was deleted.", channel.target));
        }
    }
    Ok(())
}

fn add<'a>(page: &'a mut Shown, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = try_add(page, cx).await {
            cx.fail(error);
        }
    })
}

async fn try_add(page: &mut Shown, cx: &mut EventContext<'_>) -> Result<()> {
    let added = store(cx.extension())?
        .add_channel(ChannelKind::Email, page.name.trim(), page.email.trim(), None)
        .await
        .map_err(database)?;
    if added {
        cx.notify(
            Level::Success,
            format!("{} gets the alerts from now on.", page.email.trim()),
        );
        page.name.clear();
        page.email.clear();
    } else {
        cx.error("That address is there already, or there are too many.");
    }
    Ok(())
}

fn save<'a>(page: &'a mut Shown, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = try_save(page, cx).await {
            cx.fail(error);
        }
    })
}

async fn try_save(page: &mut Shown, cx: &mut EventContext<'_>) -> Result<()> {
    let store = store(cx.extension())?;
    let kept = store.mail_server().await.map_err(database)?;
    let typed = std::mem::take(&mut page.password);
    let mut server = page.server.clone();
    if let Ok(name) = email::server_name(&server.host) {
        server.host = name;
    }
    server.user = server.user.trim().to_owned();
    server.from = server.from.trim().to_owned();
    server.password = match password(&server, typed, kept.as_ref()) {
        Ok(password) => password,
        Err(why) => {
            cx.error(why);
            return Ok(());
        }
    };
    store.set_mail_server(&server).await.map_err(database)?;
    // The emails that wait are due now.
    if let Some(bell) = cx.extension::<Bell>() {
        bell.alerts_waiting();
    }
    server.password = None;
    page.server = server;
    cx.notify(Level::Success, "The mail server was saved. Send a test to try it.");
    Ok(())
}

/// The password to keep with `server`: the one `typed`, or the one `kept` until now. That one goes to no other server:
/// else whoever has this page open could have it sent to theirs.
fn password(
    server: &MailServer,
    typed: String,
    kept: Option<&MailServer>,
) -> std::result::Result<Option<String>, &'static str> {
    match (server.user.is_empty(), server.security, typed.is_empty()) {
        (true, _, true) => Ok(None),
        (true, _, false) => Err("Write the user the password is of."),
        (false, Security::Plain, _) => {
            Err("A user and a password are only sent over an encrypted connection: choose one, or leave them empty.")
        }
        (false, _, false) => Ok(Some(typed)),
        (false, _, true) => kept
            .filter(|kept| kept.host == server.host && kept.port == server.port)
            .and_then(|kept| kept.password.clone())
            .map(Some)
            .ok_or("Write the password: none is kept for this server."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str, user: &str, security: Security) -> MailServer {
        MailServer {
            host: host.into(),
            user: user.into(),
            security,
            ..MailServer::default()
        }
    }

    #[test]
    fn a_kept_password_stays_with_its_server() {
        let kept = MailServer {
            password: Some("old".into()),
            ..server("a.example", "ana", Security::Tls)
        };
        let same = server("a.example", "ana", Security::StartTls);
        assert_eq!(password(&same, String::new(), Some(&kept)), Ok(Some("old".into())));
        assert_eq!(password(&same, "new".into(), Some(&kept)), Ok(Some("new".into())));
        let other = server("b.example", "ana", Security::Tls);
        assert!(password(&other, String::new(), Some(&kept)).is_err());
        let port = MailServer { port: 25, ..same };
        assert!(password(&port, String::new(), Some(&kept)).is_err());
    }

    #[test]
    fn a_password_is_of_a_user_and_goes_encrypted() {
        let nobody = server("a.example", "", Security::Plain);
        assert_eq!(password(&nobody, String::new(), None), Ok(None));
        assert!(password(&nobody, "secret".into(), None).is_err());
        let plain = server("a.example", "ana", Security::Plain);
        assert!(password(&plain, "secret".into(), None).is_err());
    }
}
