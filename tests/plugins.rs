//! A kind of monitor that no page, no table and not the scheduler know, and one whose plugin is gone.

mod common;

use std::sync::Arc;

use antilia_status::checks::{CheckResult, Checker};
use antilia_status::pages::monitor::MonitorPage;
use antilia_status::pages::monitor_form::{MonitorFormPage, MonitorFormParams};
use antilia_status::pages::monitors::MonitorsPage;
use antilia_status::pages::{Id, dashboard::DashboardPage};
use antilia_status::plugins::settings::{Setting, Settings, Value};
use antilia_status::plugins::{About, Asked, Outcome, Plugin, Plugins, Results, Starts, Wrong};
use antilia_status::scheduler;
use antilia_status::store::Recorded;
use bails::BoxFuture;
use common::{Site, monitor};

/// Rolls a die, which is up when it shows enough.
struct Die(About);

impl Die {
    fn new() -> Self {
        Self(About {
            id: "die".into(),
            name: "Die".into(),
            results: Results::Asked,
            settings: vec![
                Setting::text("label", "Label", 20)
                    .required()
                    .example("red")
                    .help("Its color."),
                Setting::number("shows", "What it shows", 1, 6, 3),
                Setting::choice("sides", "Sides", &[("6", "Six"), ("20", "Twenty")]),
                Setting::flag("loaded", "It is loaded", false),
            ],
            starts: Starts::ASKED,
            expires: None,
        })
    }
}

impl Plugin for Die {
    fn about(&self) -> &About {
        &self.0
    }

    fn address(&self, settings: &Settings) -> String {
        format!("the {} die", settings.text("label"))
    }

    fn judge(&self, settings: &Settings) -> Result<(), Wrong> {
        if settings.flag("loaded") && settings.number("shows") != 6 {
            return Err(Wrong {
                setting: "shows".into(),
                text: "A loaded die shows 6.".into(),
            });
        }
        Ok(())
    }

    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome> {
        let shows = asked.settings.number("shows");
        Box::pin(async move {
            Outcome::Found(if shows > 3 {
                CheckResult::up(asked.checked_at, 1)
            } else {
                CheckResult::down(asked.checked_at, format!("It shows {shows}."))
            })
        })
    }
}

fn dice() -> Checker {
    Checker {
        plugins: Plugins::of(vec![Arc::new(Die::new())]),
        ..Checker::default()
    }
}

fn change(id: i64) -> MonitorFormParams {
    MonitorFormParams {
        id: Some(id),
        kind: None,
    }
}

#[tokio::test]
async fn a_new_kind_has_its_form_and_is_checked() {
    let checker = dice();
    let mut site = Site::with(checker.clone()).await;
    let tester = &mut site.tester;
    tester.start::<MonitorFormPage>(MonitorFormParams::default()).await;
    tester
        .assert_text("title", "New monitor: die")
        .assert_contains("Its color.")
        .assert_contains("placeholder=\"red\"")
        .assert_value("form:settings:shows:value", "3");
    tester
        .form("form")
        .fill("name", "Luck")
        .fill("settings:shows:value", "7")
        .submit_with("save")
        .await;
    tester
        .assert_contains("Label is required.")
        .assert_contains("What it shows");

    tester
        .form("form")
        .fill("settings:label:value", "red")
        .fill("settings:shows:value", "5")
        .select("settings:sides:value", "20")
        .check("settings:loaded:value", true)
        .submit_with("save")
        .await;
    tester.assert_feedback("form:messages", &["A loaded die shows 6."]);

    tester
        .form("form")
        .check("settings:loaded:value", false)
        .submit_with("test")
        .await;
    tester.assert_feedback("form:messages", &["It works: it answered in 1 ms."]);
    tester.form("form").submit_with("save").await;
    tester.assert_page::<MonitorsPage>().assert_contains("the red die");

    let kept = site.store.monitor(1).await.unwrap().unwrap();
    assert_eq!(
        kept.settings,
        Settings::default()
            .with("label", "red")
            .with("shows", 5)
            .with("sides", "20")
            .with("loaded", false)
    );

    let scheduler = tokio::spawn(scheduler::check_monitors(
        site.store.clone(),
        checker,
        site.bell.clone(),
    ));
    let checked = async {
        while site.store.state(1).await.unwrap().unwrap().up != Some(true) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), checked)
        .await
        .expect("it is checked");
    scheduler.abort();
}

#[tokio::test]
async fn a_monitor_without_its_plugin_is_seen_and_keeps_its_settings() {
    let mut site = Site::with(dice()).await;
    let shop = monitor("Shop", "http", "https://shop.example/health?token=secret");
    let id = site.store.add_monitor(&shop).await.unwrap();
    let kept = site.store.monitor(id).await.unwrap().unwrap();
    let Outcome::CannotCheck(reason) = dice().check(&kept).await else {
        panic!("there is no such plugin");
    };
    assert_eq!(
        site.store.cannot_check(&kept, &reason, 99).await.unwrap(),
        Recorded::Kept(None)
    );
    // One that was changed meanwhile is another one's to tell.
    let mut older = kept.clone();
    older.revision -= 1;
    assert_eq!(
        site.store.cannot_check(&older, "old", 77).await.unwrap(),
        Recorded::Stale
    );
    let known = site.store.state(id).await.unwrap().unwrap();
    assert_eq!((known.next_check_at, known.cannot_check_in_row), (99, 1));

    let tester = &mut site.tester;
    tester.start::<DashboardPage>(()).await;
    tester
        .assert_contains("1 cannot be checked")
        .assert_contains("https://shop.example/health?…");
    tester.start::<MonitorPage>(Id { id }).await;
    tester
        .assert_contains("The plugin “http” is not there.")
        .assert_not_contains("secret");
    tester.start::<MonitorFormPage>(change(id)).await;
    tester.assert_invisible("form:test").assert_visible("form:gone");
    tester.form("form").fill("name", "Old shop").submit_with("save").await;
    let saved = site.store.monitor(id).await.unwrap().unwrap();
    assert_eq!(saved.name, "Old shop");
    assert_eq!((saved.settings, saved.address), (kept.settings, kept.address));

    let mut visitor = site.visitor();
    visitor.get("/").await;
    visitor.assert_not_contains("cannot");
}

#[tokio::test]
async fn a_value_of_another_type_than_declared_now_is_written_anew() {
    let mut site = Site::with(dice()).await;
    let mut die = monitor("Luck", "tcp", "example.com:1");
    die.kind = "die".into();
    die.settings = Settings::default()
        .with("label", "red")
        .with("shows", "secret")
        .with("gone", 1);
    let id = site.store.add_monitor(&die).await.unwrap();
    let kept = site.store.monitor(id).await.unwrap().unwrap();
    assert!(matches!(dice().check(&kept).await, Outcome::CannotCheck(reason) if !reason.contains("secret")));

    let tester = &mut site.tester;
    tester.start::<MonitorFormPage>(change(id)).await;
    tester
        .assert_value("form:settings:shows:value", "3")
        .assert_not_contains("secret");
    tester.form("form").submit_with("save").await;
    let saved = site.store.monitor(id).await.unwrap().unwrap();
    assert_eq!(saved.settings.get("shows"), Some(&Value::Number(3)));
    assert_eq!(saved.settings.get("gone"), None);
    assert_eq!(saved.address, "the red die");
}

/// Panics where it is told to.
struct Broken(About);

impl Plugin for Broken {
    fn about(&self) -> &About {
        &self.0
    }

    fn address(&self, _: &Settings) -> String {
        "nowhere".into()
    }

    fn judge(&self, settings: &Settings) -> Result<(), Wrong> {
        assert_ne!(settings.text("label"), "judge", "a secret");
        Ok(())
    }

    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome> {
        let at = asked.settings.text("label");
        assert_ne!(at, "before", "a secret");
        Box::pin(async move {
            tokio::task::yield_now().await;
            panic!("a secret of {at}");
        })
    }
}

#[tokio::test]
async fn a_plugin_that_panics_cannot_check_and_is_tried_again() {
    let mut about = Die::new().0;
    about.settings.truncate(1);
    let checker = Checker {
        plugins: Plugins::of(vec![Arc::new(Broken(about))]),
        ..Checker::default()
    };
    let mut site = Site::with(checker.clone()).await;
    let mut ids = Vec::new();
    for at in ["judge", "before", "after"] {
        let mut broken = monitor(at, "tcp", "example.com:1");
        broken.kind = "die".into();
        broken.settings = Settings::default().with("label", at);
        assert_eq!(
            checker.check(&broken).await,
            Outcome::CannotCheck("The plugin failed.".into()),
            "{at}"
        );
        ids.push(site.store.add_monitor(&broken).await.unwrap());
    }

    let scheduler = tokio::spawn(scheduler::check_monitors(
        site.store.clone(),
        checker,
        site.bell.clone(),
    ));
    let planned = async {
        for id in &ids {
            loop {
                let known = site.store.state(*id).await.unwrap().unwrap();
                if known.cannot_check_in_row > 0 {
                    assert!(known.next_check_at > antilia_status::now());
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), planned)
        .await
        .expect("each is planned again");
    scheduler.abort();

    let tester = &mut site.tester;
    tester.start::<MonitorFormPage>(change(ids[0])).await;
    tester.form("form").submit_with("save").await;
    tester.assert_feedback("form:messages", &["The plugin failed."]);
}
