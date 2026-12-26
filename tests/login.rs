//! Who gets in, and who does not.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use antilia_status::bell::Bell;
use antilia_status::checks::Checker;
use antilia_status::login::{self, Visit};
use antilia_status::pages::account::AccountPage;
use antilia_status::pages::dashboard::DashboardPage;
use antilia_status::pages::sign_in::SignInPage;
use antilia_status::store::Store;
use bails::push::Timer;
use bails::resource::{Answer, Resource, ResourceContext};
use bails::state::SESSION_COOKIE;
use bails::{App, Mode, Result};
use bails_test::Tester;
use common::{NAME, PASSWORD, Site, store};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

const WRONG: &str = "The user name or the password is wrong.";
const LIMITED: &str = "Too many attempts. Wait 15 minutes before you try again.";
const NO_CODE: &str = "This is not the setup code. Each start of the program writes a new one.";

async fn sign_in(tester: &mut Tester, name: &str, password: &str) {
    tester
        .form("sign-in")
        .fill("name", name)
        .fill("password", password)
        .submit_with("send")
        .await;
}

async fn set_up(tester: &mut Tester, code: &str, password: &str, repeat: &str) {
    tester
        .form("setup")
        .fill("code", code)
        .fill("name", NAME)
        .fill("password", password)
        .fill("repeat", repeat)
        .submit_with("send")
        .await;
}

async fn change(tester: &mut Tester, current: &str, new: &str, repeat: &str) {
    tester
        .form("change")
        .fill("current", current)
        .fill("new", new)
        .fill("repeat", repeat)
        .submit_with("send")
        .await;
}

fn browser(store: &Store) -> Tester {
    let app = antilia_status::app(store.clone(), Bell::default(), Checker::default())
        .mode(Mode::Development)
        .build();
    Tester::new(app)
}

#[tokio::test]
async fn only_the_public_pages_open_without_a_login() {
    let site = Site::new().await;
    for url in [
        "/admin",
        "/admin/monitors",
        "/admin/monitors/edit",
        "/admin/monitors/1",
        "/admin/incidents",
        "/admin/incidents/1",
        "/admin/maintenance",
        "/admin/alerts",
        "/admin/account",
    ] {
        let mut visitor = site.visitor();
        visitor.get(url).await;
        visitor.assert_page::<SignInPage>();
    }
    let mut visitor = site.visitor();
    visitor.get("/").await;
    visitor
        .assert_status(StatusCode::OK)
        .assert_contains("<h1>Status</h1>")
        .assert_contains("href=\"/favicon.svg\"");
    visitor.get("/favicon.svg").await;
    visitor.assert_status(StatusCode::OK).assert_contains("<svg");
}

#[tokio::test]
async fn signing_in_renews_the_session_and_goes_on_to_the_page_asked_for() {
    let site = Site::new().await;
    for javascript in [true, false] {
        let mut visitor = site.visitor();
        visitor.set_javascript(javascript);
        visitor.get("/admin/account").await;
        let before = visitor.cookie(SESSION_COOKIE).map(str::to_owned);
        sign_in(&mut visitor, " ANA ", PASSWORD).await;
        visitor.assert_page::<AccountPage>().assert_text("name", NAME);
        assert_ne!(visitor.cookie(SESSION_COOKIE).map(str::to_owned), before);
    }
    let mut visitor = site.visitor();
    visitor.get("/sign-in").await;
    sign_in(&mut visitor, NAME, PASSWORD).await;
    visitor.assert_page::<DashboardPage>();
}

#[tokio::test]
async fn a_wrong_password_and_an_unknown_user_get_the_same_answer_which_repeats_no_password() {
    let site = Site::new().await;
    for name in [NAME, "nobody"] {
        let mut visitor = site.visitor();
        visitor.get("/sign-in").await;
        sign_in(&mut visitor, name, "a-wrong-guess").await;
        visitor
            .assert_page::<SignInPage>()
            .assert_feedback("sign-in:messages", &[WRONG])
            .assert_not_contains("a-wrong-guess");
        assert!(visitor.session::<Visit>().await.user.is_none());
    }
}

#[tokio::test]
async fn after_five_wrong_passwords_the_right_one_is_refused_too() {
    let site = Site::new().await;
    let mut visitor = site.visitor();
    visitor.get("/sign-in").await;
    for _ in 0..5 {
        sign_in(&mut visitor, NAME, "guess").await;
        visitor.assert_feedback("sign-in:messages", &[WRONG]);
    }
    sign_in(&mut visitor, NAME, PASSWORD).await;
    visitor.assert_feedback("sign-in:messages", &[LIMITED]);
}

#[tokio::test]
async fn the_wrong_guesses_at_the_current_password_are_limited_too() {
    let mut site = Site::new().await;
    site.tester.get("/admin/account").await;
    for _ in 0..5 {
        change(&mut site.tester, "guess", "another password", "another password").await;
        site.tester
            .assert_feedback("change:messages", &["The current password is wrong."]);
    }
    change(&mut site.tester, PASSWORD, "another password", "another password").await;
    site.tester.assert_feedback("change:messages", &[LIMITED]);
}

#[tokio::test]
async fn signing_out_ends_the_session() {
    let mut site = Site::new().await;
    site.tester.get("/admin/account").await;
    site.tester.form("sign-out:form").submit_with("send").await;
    site.tester.assert_page::<SignInPage>();
    site.tester.get("/admin").await;
    site.tester.assert_page::<SignInPage>();
}

#[tokio::test]
async fn another_password_ends_the_other_sessions_and_the_events_of_their_open_pages() {
    let mut site = Site::new().await;
    let mut other = site.visitor();
    other.get("/admin/account").await;
    sign_in(&mut other, NAME, PASSWORD).await;
    other.assert_page::<AccountPage>();

    site.tester.get("/admin/account").await;
    change(&mut site.tester, PASSWORD, "another password", "another password").await;
    site.tester
        .assert_contains("The password is changed.")
        .assert_feedback("change:messages", &[]);
    site.tester.get("/admin").await;
    site.tester.assert_page::<DashboardPage>();

    change(&mut other, "another password", "one of a thief", "one of a thief").await;
    other.assert_page::<SignInPage>();
    sign_in(&mut other, NAME, PASSWORD).await;
    other.assert_feedback("sign-in:messages", &[WRONG]);
    sign_in(&mut other, NAME, "another password").await;
    other.assert_page::<AccountPage>();
}

#[tokio::test]
async fn a_new_password_is_long_and_typed_twice() {
    let mut site = Site::new().await;
    site.tester.get("/admin/account").await;
    change(&mut site.tester, PASSWORD, "short", "short").await;
    site.tester.assert_feedback(
        "change:messages",
        &["New password must be at least 12 characters long."],
    );
    change(&mut site.tester, PASSWORD, "another password", "another passwort").await;
    site.tester.assert_feedback(
        "change:messages",
        &["New password again must be the same as New password."],
    );
}

#[tokio::test]
async fn the_first_administrator_is_made_once_with_the_code_in_the_file() {
    let (store, folder) = store().await;
    let database = folder.path().join("antilia.db");
    let old = login::offer_setup(&store, &database).await.unwrap().unwrap();
    let old = std::fs::read_to_string(old).unwrap();
    // The next start writes another.
    let file = login::offer_setup(&store, &database).await.unwrap().unwrap();
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let code = std::fs::read_to_string(&file).unwrap();

    let mut late = browser(&store);
    late.get("/sign-in").await;
    let mut tester = browser(&store);
    tester.get("/admin").await;
    tester.assert_page::<SignInPage>().assert_invisible("sign-in");
    for wrong in ["guess", old.trim()] {
        set_up(&mut tester, wrong, PASSWORD, PASSWORD).await;
        tester.assert_feedback("setup:messages", &[NO_CODE]);
    }
    set_up(&mut tester, code.trim(), "short", "short").await;
    tester.assert_feedback("setup:messages", &["Password must be at least 12 characters long."]);
    assert!(!store.has_users());

    set_up(&mut tester, &code, PASSWORD, PASSWORD).await;
    tester.assert_page::<DashboardPage>();

    assert!(
        store
            .add_first_user(code.trim(), "eve", "hash")
            .await
            .unwrap()
            .is_none()
    );
    late.get("/sign-in").await;
    late.assert_invisible("setup").assert_visible("sign-in");
    sign_in(&mut late, NAME, PASSWORD).await;
    late.assert_page::<DashboardPage>();

    assert!(login::offer_setup(&store, &database).await.unwrap().is_none());
    assert!(!file.exists());
}

#[tokio::test]
async fn the_users_are_known_after_a_restart() {
    let (store, folder) = store().await;
    let code = store.new_setup_code().await.unwrap().unwrap();
    let user = store.add_first_user(&code, NAME, "hash").await.unwrap().unwrap();
    let again = Store::open(&folder.path().join("antilia.db")).await.unwrap();
    assert!(again.has_users() && again.is_current(&user));
}

/// A resource at two addresses, the one of the jobs and any other.
struct Report;
struct Export;

#[derive(Serialize, Deserialize)]
struct Key {
    key: String,
}

impl Resource for Report {
    type Params = Key;

    async fn respond(_params: Key, _cx: &ResourceContext<'_>) -> Result<Answer> {
        Ok(Answer::text("answered"))
    }
}

impl Resource for Export {
    type Params = ();

    async fn respond(_params: (), _cx: &ResourceContext<'_>) -> Result<Answer> {
        Ok(Answer::text("answered"))
    }
}

#[tokio::test]
async fn of_the_resources_only_the_address_of_the_jobs_is_open() {
    let (store, _folder) = store().await;
    let app = App::builder()
        .mount_resource::<Report>(login::REPORT)
        .mount_resource::<Export>("/admin/export")
        .session::<Visit>()
        .access_rule(login::Rule)
        .extension(store)
        .build();
    let mut visitor = Tester::new(app);
    assert_eq!(visitor.fetch_url("/report/key").await.status(), StatusCode::OK);
    assert_eq!(visitor.fetch_url("/admin/export").await.status(), StatusCode::FORBIDDEN);
}

/// How often its connection is asked again is Bails' 30 seconds in the program.
#[tokio::test]
async fn another_password_ends_the_pushes_to_the_other_sessions() {
    let site = Site::new().await;
    let app = antilia_status::app(site.store.clone(), Bell::default(), Checker::default())
        .mode(Mode::Development)
        .push_heartbeat(Duration::from_millis(100))
        .build();
    // As the server's adapter gives it.
    let timer = Timer::new(|wait| Box::pin(tokio::time::sleep(wait)));
    let mut other = Tester::new(app).with_extension(timer);
    other.get("/admin").await;
    sign_in(&mut other, NAME, PASSWORD).await;
    other.assert_page::<DashboardPage>();
    other.connect().await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(other.assert_no_push().is_connected());

    let user = site.store.user(NAME).await.unwrap().unwrap();
    site.store
        .change_password(&user, "another hash")
        .await
        .unwrap()
        .unwrap();
    // It is told to load the page again, which it may no longer. Heartbeats alone would have it wait without end.
    timeout(Duration::from_secs(5), other.receive()).await.unwrap();
    other.assert_page::<SignInPage>();
    assert!(!other.is_connected());
}
