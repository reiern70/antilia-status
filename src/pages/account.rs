//! The change of the password, and signing out. Issue #16.

use antilia_widgets::NotifyExt;
use bails::form::{Equal, Length, Level};
use bails::sign_in::SignOut;
use bails::{
    BoxFuture, Button, Component, ComponentExt, Error, ErrorKind, EventContext, FeedbackPanel, Form, Label, Page,
    PageContext, PasswordField, Result, lens, template,
};
use serde::{Deserialize, Serialize};

use crate::login::{Login, MAX_PASSWORD, MIN_PASSWORD, Visit};
use crate::pages::sign_in::SignInPage;
use crate::pages::{admin_layout, database, store};

#[template("account.html")]
struct AccountView;

/// Who is signed in, and what the form is filled with, which is never stored with the page's state.
#[derive(Default, Serialize, Deserialize)]
pub struct Account {
    name: String,
    #[serde(skip)]
    current: String,
    #[serde(skip)]
    new: String,
    #[serde(skip)]
    repeat: String,
}

pub struct AccountPage;

impl Page for AccountPage {
    type Params = ();
    type State = Account;

    async fn init(_params: (), cx: &PageContext<'_>) -> Result<Account> {
        let name = cx.session::<Visit>()?.user.as_ref().map(|user| user.name.clone());
        Ok(Account {
            name: name.unwrap_or_default(),
            ..Account::default()
        })
    }

    fn build(_state: &Account) -> Box<dyn Component<Account>> {
        let change = account_view::Change {
            messages: FeedbackPanel::within_parent(),
            current: PasswordField::new(lens!(Account => current))
                .max_length(MAX_PASSWORD)
                .label(|_: &Account| "Current password"),
            new: PasswordField::new(lens!(Account => new))
                .max_length(MAX_PASSWORD)
                .validator(Length::min(MIN_PASSWORD))
                .label(|_: &Account| "New password"),
            repeat: PasswordField::new(lens!(Account => repeat))
                .max_length(MAX_PASSWORD)
                .label(|_: &Account| "New password again"),
            send: Button::new_async(send),
        };
        Box::new(AccountView {
            layout: admin_layout(),
            name: Label::new(|account: &Account| account.name.clone()),
            sign_out: SignOut::new().then(|cx| cx.redirect::<SignInPage>(())),
            change: Form::new(change)
                .validator(Equal::new(lens!(Account => new), lens!(Account => repeat), "repeat").other("new")),
        })
    }
}

fn send<'a>(account: &'a mut Account, cx: &'a mut EventContext<'_>) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        if let Err(error) = change_password(account, cx).await {
            cx.fail(error);
        }
    })
}

async fn change_password(account: &mut Account, cx: &mut EventContext<'_>) -> Result<()> {
    let (current, new) = (std::mem::take(&mut account.current), std::mem::take(&mut account.new));
    account.repeat.clear();
    let (store, login) = (store(cx.extension())?, Login::of(cx)?);
    // Who the session says, never the page's state.
    let name = cx.session::<Visit>()?.user.as_ref().map(|user| user.name.clone());
    let name = name.ok_or_else(|| Error::new(ErrorKind::Forbidden, "nobody is signed in"))?;
    let Some(attempt) = login.attempt(&name, cx) else {
        cx.error("Too many attempts. Wait 15 minutes before you try again.");
        return Ok(());
    };
    let changed = async {
        let Some(user) = store.user(&name).await.map_err(database)? else {
            return Ok(None);
        };
        if !login.verify(current, Some(user.password_hash.clone())).await? {
            return Ok(None);
        }
        let hash = login.hash(new).await?;
        store.change_password(&user, &hash).await.map_err(database)
    };
    let user = match changed.await {
        Ok(user) => user,
        Err(error) => {
            attempt.unchecked();
            return Err(error);
        }
    };
    let Some(user) = user else {
        cx.error("The current password is wrong.");
        return Ok(());
    };
    attempt.succeeded();
    cx.renew_session();
    cx.session::<Visit>()?.user = Some(user);
    cx.notify(Level::Success, "The password is changed.");
    Ok(())
}
