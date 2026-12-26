//! The webhooks: their list, with a test of each, and the form that adds or changes one. Issue #14.
//!
//! Neither page is ever given a secret: the list shows where an address leads, without what may be a token in it.

use bails::form::{Length, Level, ValidationError};
use bails::{
    BoxFuture, Button, Component, ComponentExt, Container, DataPage, Error, ErrorKind, EventContext, FeedbackPanel,
    Form, Handle, Label, Link, ListView, Loaded, Page, PageContext, PageLink, PasswordField, Result, TextField, lens,
    template,
};
use serde::{Deserialize, Serialize};

use crate::alerts::webhook::{ADDRESS_LENGTH, address, shown_address};
use crate::alerts::{Channel, ChannelKind, queue};
use crate::checks::Checker;
use crate::pages::alerts::AlertsPage;
use crate::pages::{admin_layout, database, store};
use crate::store::Store;

#[template("webhooks.html")]
struct WebhooksView;

const LIST: Handle = Handle::new();

/// What the list keeps between requests.
#[derive(Default, Serialize, Deserialize)]
pub struct Browsing {
    /// The webhook the user is asked about, whether to delete it.
    deleting: Option<i64>,
}

/// What the list shows of a webhook.
#[derive(Clone, Default)]
pub struct Row {
    id: i64,
    name: String,
    address: String,
    enabled: bool,
}

type Shown = Loaded<Browsing, Vec<Row>>;

/// The list, at `/admin/alerts/webhooks`.
pub struct WebhooksPage;

impl DataPage for WebhooksPage {
    type Params = ();
    type State = Browsing;
    type Data = Vec<Row>;

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<Browsing> {
        Ok(Browsing::default())
    }

    async fn load(_browsing: &Browsing, cx: &PageContext<'_>) -> Result<Vec<Row>> {
        let webhooks = store(cx.extension())?.channels(ChannelKind::Webhook).await;
        let rows = webhooks.map_err(database)?.into_iter().map(|webhook| Row {
            address: shown_address(&webhook.target),
            id: webhook.id,
            name: webhook.name,
            enabled: webhook.enabled,
        });
        Ok(rows.collect())
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        use webhooks_view::list;

        Box::new(WebhooksView {
            layout: admin_layout(),
            new: PageLink::to::<WebhookFormPage>(|_: &Shown| WebhookFormParams { id: None }),
            alerts: PageLink::to::<AlertsPage>(|_: &Shown| ()),
            list: Container::new(webhooks_view::List {
                messages: FeedbackPanel::new(),
                none: Container::empty().visible_when(|page: &Shown| page.data().is_empty()),
                rows: ListView::new(
                    |page: &Shown| page.data().iter().map(|row| row.id).collect::<Vec<_>>(),
                    |id: i64| list::Rows {
                        edit: PageLink::to::<WebhookFormPage>(move |_: &Shown| WebhookFormParams { id: Some(id) })
                            .with_children(list::rows::Edit {
                                name: Label::new(move |page: &Shown| row(page, id).name),
                            }),
                        state: Label::new(move |page: &Shown| if row(page, id).enabled { "On" } else { "Off" }),
                        address: Label::new(move |page: &Shown| row(page, id).address),
                        test: Link::new_async(move |_: &mut Shown, cx: &mut EventContext<'_'>| {
                            Box::pin(answered(cx, id, Asked::Test))
                        }),
                        turn: Link::new_async(move |page: &mut Shown, cx: &mut EventContext<'_'>| {
                            let enabled = !row(page, id).enabled;
                            Box::pin(answered(cx, id, Asked::Turn(enabled)))
                        })
                        .with_children(list::rows::Turn {
                            what: Label::new(
                                move |page: &Shown| {
                                    if row(page, id).enabled { "Turn off" } else { "Turn on" }
                                },
                            ),
                        }),
                        delete: Link::new(move |page: &mut Shown, cx: &mut EventContext<'_'>| {
                            page.deleting = Some(id);
                            cx.add(&LIST);
                        })
                        .visible_when(move |page: &Shown| page.deleting != Some(id)),
                        confirm: Container::new(list::rows::Confirm {
                            yes: Link::new_async(move |page: &mut Shown, cx: &mut EventContext<'_'>| {
                                page.deleting = None;
                                Box::pin(answered(cx, id, Asked::Delete))
                            }),
                            no: Link::new(|page: &mut Shown, cx: &mut EventContext<'_'>| {
                                page.deleting = None;
                                cx.add(&LIST);
                            }),
                        })
                        .visible_when(move |page: &Shown| page.deleting == Some(id)),
                    },
                ),
            })
            .handle(LIST),
        })
    }
}

/// The webhook `id` of those loaded.
fn row(page: &Shown, id: i64) -> Row {
    page.data().iter().find(|row| row.id == id).cloned().unwrap_or_default()
}

/// What a link of a row asks for.
enum Asked {
    Test,
    Turn(bool),
    Delete,
}

async fn answered(cx: &mut EventContext<'_>, id: i64, asked: Asked) {
    match answer(cx, id, asked).await {
        Ok(()) => cx.add(&LIST),
        Err(error) => cx.fail(error),
    }
}

/// Does what was asked for the webhook `id`, and says how it went.
async fn answer(cx: &mut EventContext<'_>, id: i64, asked: Asked) -> Result<()> {
    let store = store(cx.extension())?;
    let Some(webhook) = find(&store, id).await? else {
        cx.warning("The webhook was deleted meanwhile.");
        return Ok(());
    };
    let name = &webhook.name;
    match asked {
        Asked::Test => {
            let checker = cx.extension::<Checker>().cloned();
            let checker = checker.ok_or_else(|| Error::new(ErrorKind::Internal, "the application has no checker"))?;
            match queue::send_now(&store, &checker, &webhook, &queue::test_alert()).await {
                Ok(()) => cx.success(format!("{name} took the test.")),
                Err(reason) => cx.error(format!("{name} did not take the test. {reason}")),
            }
        }
        Asked::Turn(enabled) => {
            store.turn_channel(id, enabled).await.map_err(database)?;
            cx.success(format!("{name} is {} now.", if enabled { "on" } else { "off" }));
        }
        Asked::Delete => {
            store.delete_channel(id).await.map_err(database)?;
            cx.success(format!("{name} was deleted."));
        }
    }
    Ok(())
}

/// The channel `id`, when it is a webhook.
async fn find(store: &Store, id: i64) -> Result<Option<Channel>> {
    let channel = store.channel(id).await.map_err(database)?;
    Ok(channel.filter(|channel| channel.kind == ChannelKind::Webhook))
}

#[template("webhook_form.html")]
struct WebhookFormView;

/// The parameters of `/admin/alerts/webhooks/edit?id=7`; without `id`, a new webhook.
#[derive(Default, Serialize, Deserialize)]
pub struct WebhookFormParams {
    pub id: Option<i64>,
}

/// What the form edits. The secret is only ever what was typed for this submit, and is taken out as it is saved.
#[derive(Default, Serialize, Deserialize)]
pub struct Editing {
    id: Option<i64>,
    name: String,
    target: String,
    secret: Option<String>,
}

/// The form, at `/admin/alerts/webhooks/edit`.
pub struct WebhookFormPage;

impl Page for WebhookFormPage {
    type Params = WebhookFormParams;
    type State = Editing;

    async fn init(params: WebhookFormParams, cx: &PageContext<'_>) -> Result<Editing> {
        let Some(id) = params.id else {
            return Ok(Editing::default());
        };
        let webhook = find(&store(cx.extension())?, id).await?;
        let webhook = webhook.ok_or_else(|| Error::new(ErrorKind::NotFound, "there is no such webhook"))?;
        Ok(Editing {
            id: Some(id),
            name: webhook.name,
            target: webhook.target,
            secret: None,
        })
    }

    fn build(editing: &Editing) -> Box<dyn Component<Editing>> {
        let mut secret = PasswordField::new(lens!(Editing => secret))
            .validator(Length::between(16, 200))
            .max_length(200);
        if editing.id.is_some() {
            secret = secret.optional();
        }
        Box::new(WebhookFormView {
            layout: admin_layout(),
            title: Label::new(|editing: &Editing| match editing.id {
                None => "New webhook",
                Some(_) => "Edit webhook",
            }),
            messages: FeedbackPanel::new(),
            form: Form::new(webhook_form_view::Form {
                name: TextField::new(lens!(Editing => name))
                    .required()
                    .validator(Length::max(80))
                    .label(|_: &Editing| "Name"),
                target: TextField::new(lens!(Editing => target))
                    .required()
                    .max_length(ADDRESS_LENGTH)
                    .validator(|target: &String| address(target).map(|_| ()).map_err(ValidationError::text))
                    .label(|_: &Editing| "Address"),
                secret: secret.label(|_: &Editing| "Secret"),
                keep: Container::empty().visible_when(|editing: &Editing| editing.id.is_some()),
                save: Button::new_async(save),
                cancel: PageLink::to::<WebhooksPage>(|_: &Editing| ()),
            }),
        })
    }
}

fn save<'a>(editing: &'a mut Editing, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = keep(editing, cx).await {
            cx.fail(error);
        }
    })
}

/// Saves the webhook and goes back to the list, which says so.
async fn keep(editing: &mut Editing, cx: &mut EventContext<'_>) -> Result<()> {
    let store = store(cx.extension())?;
    let secret = editing.secret.take();
    let (name, target) = (&editing.name, &editing.target);
    let saved = match editing.id {
        None => {
            store
                .add_channel(ChannelKind::Webhook, name, target, secret.as_deref())
                .await
        }
        Some(id) => store.change_webhook(id, name, target, secret.as_deref()).await,
    };
    if saved.map_err(database)? {
        cx.message_on_next_page(Level::Success, format!("{name} was saved."));
        return cx.redirect::<WebhooksPage>(());
    }
    cx.error(match editing.id {
        None => "Not saved: another webhook has this address, or there are too many.",
        Some(_) => "Not saved: another webhook has this address, or this one was deleted meanwhile.",
    });
    Ok(())
}
