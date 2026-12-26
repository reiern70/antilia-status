//! Signing in, and the first administrator. Issue #16.

use bails::form::{Equal, Length};
use bails::{
    BoxFuture, Button, Component, ComponentExt, DataPage, EventContext, FeedbackPanel, Form, Loaded, PageContext,
    PasswordField, Result, TextField, lens, template,
};
use serde::{Deserialize, Serialize};

use crate::login::{Login, MAX_NAME, MAX_PASSWORD, MIN_PASSWORD, SignedIn, Visit};
use crate::pages::dashboard::DashboardPage;
use crate::pages::{database, store};

#[template("sign_in.html")]
struct SignInView;

/// What the two forms are filled with. The secrets are never stored with the page's state.
#[derive(Default, Serialize, Deserialize)]
pub struct Sent {
    name: String,
    #[serde(skip)]
    password: String,
    #[serde(skip)]
    repeat: String,
    #[serde(skip)]
    code: String,
}

/// The page to sign in; while there is no user, the one to make the first.
pub struct SignInPage;

/// With whether there is a user.
type View = Loaded<Sent, bool>;

impl DataPage for SignInPage {
    type Params = ();
    type State = Sent;
    type Data = bool;

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<Sent> {
        Ok(Sent::default())
    }

    async fn load(_sent: &Sent, cx: &PageContext<'_>) -> Result<bool> {
        Ok(store(cx.extension())?.has_users())
    }

    fn build(_page: &View) -> Box<dyn Component<View>> {
        let sign_in = sign_in_view::SignIn {
            messages: FeedbackPanel::within_parent(),
            name: TextField::new(lens!(View => name))
                .required()
                .max_length(MAX_NAME)
                .label(|_: &View| "User name"),
            password: PasswordField::new(lens!(View => password))
                .max_length(MAX_PASSWORD)
                .label(|_: &View| "Password"),
            send: Button::new_async(|page: &mut View, cx| handled(page, cx, false)),
        };
        let setup = sign_in_view::Setup {
            messages: FeedbackPanel::within_parent(),
            code: TextField::new(lens!(View => code))
                .required()
                .max_length(100)
                .label(|_: &View| "Setup code"),
            name: TextField::new(lens!(View => name))
                .required()
                .max_length(MAX_NAME)
                .label(|_: &View| "User name"),
            password: PasswordField::new(lens!(View => password))
                .max_length(MAX_PASSWORD)
                .validator(Length::min(MIN_PASSWORD))
                .label(|_: &View| "Password"),
            repeat: PasswordField::new(lens!(View => repeat))
                .max_length(MAX_PASSWORD)
                .label(|_: &View| "Password again"),
            send: Button::new_async(|page: &mut View, cx| handled(page, cx, true)),
        };
        Box::new(SignInView {
            sign_in: Form::new(sign_in).visible_when(|page: &View| *page.data()),
            setup: Form::new(setup)
                .validator(Equal::new(lens!(View => password), lens!(View => repeat), "repeat").other("password"))
                .visible_when(|page: &View| !*page.data()),
        })
    }
}

fn handled<'a>(sent: &'a mut Sent, cx: &'a mut EventContext<'_>, first: bool) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        let done = if first {
            set_up(sent, cx).await
        } else {
            sign_in(sent, cx).await
        };
        if let Err(error) = done {
            cx.fail(error);
        }
    })
}

async fn sign_in(sent: &mut Sent, cx: &mut EventContext<'_>) -> Result<()> {
    let password = std::mem::take(&mut sent.password);
    let (store, login) = (store(cx.extension())?, Login::of(cx)?);
    let Some(attempt) = login.attempt(&sent.name, cx) else {
        cx.error("Too many attempts. Wait 15 minutes before you try again.");
        return Ok(());
    };
    let checked = async {
        let user = store.user(&sent.name).await.map_err(database)?;
        let hash = user.as_ref().map(|user| user.password_hash.clone());
        let right = login.verify(password, hash).await?;
        Ok(user.filter(|_| right))
    };
    let user = match checked.await {
        Ok(user) => user,
        Err(error) => {
            attempt.unchecked();
            return Err(error);
        }
    };
    let Some(user) = user else {
        cx.error("The user name or the password is wrong.");
        return Ok(());
    };
    attempt.succeeded();
    enter(user.signed_in(), cx)
}

async fn set_up(sent: &mut Sent, cx: &mut EventContext<'_>) -> Result<()> {
    let (password, code) = (std::mem::take(&mut sent.password), std::mem::take(&mut sent.code));
    sent.repeat.clear();
    let (store, login) = (store(cx.extension())?, Login::of(cx)?);
    // Looked at first, so that who does not know the code has nothing hashed.
    let user = if store.is_setup_code(&code).await.map_err(database)? {
        let hash = login.hash(password).await?;
        store.add_first_user(&code, &sent.name, &hash).await.map_err(database)?
    } else {
        None
    };
    match user {
        Some(user) => enter(user, cx),
        None => {
            cx.error("This is not the setup code. Each start of the program writes a new one.");
            Ok(())
        }
    }
}

/// Signs `user` in, and goes on to the page they asked for, or else to the dashboard.
fn enter(user: SignedIn, cx: &mut EventContext<'_>) -> Result<()> {
    // Another id, so that one somebody put into the browser before is worth nothing.
    cx.renew_session();
    cx.session::<Visit>()?.user = Some(user);
    if !cx.continue_to_destination() {
        cx.redirect::<DashboardPage>(())?;
    }
    Ok(())
}
