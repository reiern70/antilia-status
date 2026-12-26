//! The list of the monitors and their form: adding, changing, testing, pausing and deleting one.

mod common;

use antilia_status::monitor::{Kind, Monitor};
use antilia_status::pages::monitor_form::{MonitorFormPage, MonitorFormParams};
use antilia_status::pages::monitors::MonitorsPage;
use antilia_status::pages::rows::{DONE, Done};
use antilia_status::store::Store;
use antilia_widgets::table::{ACTION_EVENT, SORT_ACTION_PREFIX};
use bails::push::PUSH_EVENT;
use bails_test::Tester;
use common::{Site, monitor, store};
use http::StatusCode;

const TABLE: &str = "list:some:table";

fn new_of(kind: Kind) -> MonitorFormParams {
    MonitorFormParams {
        id: None,
        kind: Some(kind),
    }
}

fn change(id: i64) -> MonitorFormParams {
    MonitorFormParams {
        id: Some(id),
        kind: None,
    }
}

/// Writes a result of the monitor `id`, as a check does.
async fn checked(store: &Store, id: i64) {
    sqlx::query(
        "UPDATE monitor_state SET next_check_at = 9, failures_in_row = 2, checked_at = 1, up = 0, reason = 'r',
             cert_expires_at = 5 WHERE monitor_id = ?",
    )
    .bind(id)
    .execute(store.pool())
    .await
    .unwrap();
}

/// When the monitor `id` is checked next, its failures in a row, and what its last check and certificate were.
async fn state(store: &Store, id: i64) -> (i64, i64, Option<bool>, Option<i64>) {
    sqlx::query_as("SELECT next_check_at, failures_in_row, up, cert_expires_at FROM monitor_state WHERE monitor_id = ?")
        .bind(id)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

/// Asks for `action` in the row of the monitor `id`, as a click does.
async fn act(tester: &mut Tester, action: &str, id: i64) {
    tester
        .fire_with(TABLE, ACTION_EVENT, &[("action", action), ("key", &id.to_string())])
        .await;
}

/// Waits until the store has `id` paused or not, as `paused` says, or without it when `None`: a row's action writes
/// after the answer.
async fn wait_for(store: &Store, id: i64, paused: Option<bool>) {
    for _ in 0..500 {
        if store.monitor(id).await.unwrap().map(|monitor| monitor.paused) == paused {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the monitor {id} is not as asked: {paused:?}");
}

/// The row of the monitor `id` in the page.
fn row(tester: &Tester, id: i64) -> String {
    let html = tester.html();
    let start = html.find(&format!("data-key=\"{id}\"")).expect("the row is there");
    let row = &html[start..];
    row[..row.find("</tr>").expect("the row ends")].to_owned()
}

#[tokio::test]
async fn a_web_address_is_added_and_listed() {
    let mut site = Site::new().await;
    let tester = &mut site.tester;
    tester.start::<MonitorFormPage>(new_of(Kind::Http)).await;
    tester
        .assert_invisible("form:dns")
        .assert_invisible("form:job")
        .assert_invisible("call");
    tester
        .form("form")
        .fill("name", " <b>Shop</b> ")
        .fill("asked:address", "https://shop.example/health?token=secret")
        .fill("web:statuses", "200, 204")
        .select("check:interval", "300")
        .check("public", true)
        .fill("public-group", "Shops")
        .submit_with("save")
        .await;
    tester
        .assert_page::<MonitorsPage>()
        .assert_contains("&lt;b&gt;Shop&lt;/b&gt; was added.")
        .assert_not_contains("<b>Shop")
        .assert_not_contains("secret");
    let shown = row(tester, 1);
    assert!(
        shown.contains("Not checked yet") && shown.contains("Every 5 minutes"),
        "{shown}"
    );
    let kept = site.store.monitor(1).await.unwrap().unwrap();
    let given = Monitor {
        id: 1,
        revision: 1,
        interval_s: 300,
        statuses: "200, 204".into(),
        public: true,
        public_group: "Shops".into(),
        ..monitor("<b>Shop</b>", Kind::Http, "https://shop.example/health?token=secret")
    };
    assert_eq!(kept, given);
}

#[tokio::test]
async fn what_cannot_be_checked_is_refused() {
    let mut site = Site::new().await;
    let tester = &mut site.tester;
    for (kind, address, said) in [
        (
            Kind::Http,
            "ftp://shop.example",
            "The address starts with https:// or http://.",
        ),
        (
            Kind::Tcp,
            "shop.example",
            "Write a host and a port, as example.com:5432.",
        ),
    ] {
        tester.start::<MonitorFormPage>(new_of(kind)).await;
        tester
            .form("form")
            .fill("asked:address", address)
            .submit_with("save")
            .await;
        tester
            .assert_updated("form")
            .assert_feedback("form:messages", &["Name is required.", said])
            .assert_value("form:asked:address", address);
    }
    tester.start::<MonitorFormPage>(new_of(Kind::Http)).await;
    tester
        .form("form")
        .fill("name", "Shop")
        .fill("asked:address", "https://shop.example")
        .select("web:method", "HEAD")
        .fill("web:contains", "Welcome")
        .submit_with("save")
        .await;
    tester.assert_feedback(
        "form:messages",
        &["A HEAD request gets no content: choose GET to look for a text."],
    );
    tester
        .form("form")
        .select("web:method", "GET")
        .select("check:interval", "30")
        .fill("check:timeout", "31")
        .submit_with("save")
        .await;
    tester.assert_feedback(
        "form:messages",
        &["Wait for an answer no longer than until the next check."],
    );
    assert_eq!(site.store.monitors_with("", 10).await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_test_checks_what_is_in_the_form_and_saves_nothing() {
    let mut site = Site::new().await;
    let tester = &mut site.tester;
    tester.start::<MonitorFormPage>(new_of(Kind::Tcp)).await;
    // The checks may not reach this machine, so the answer is a failure, and nothing is asked.
    tester
        .form("form")
        .fill("name", "Database")
        .fill("asked:address", "127.0.0.1:5432")
        .submit_with("test")
        .await;
    tester
        .assert_page::<MonitorFormPage>()
        .assert_updated("form")
        .assert_contains("It failed: ")
        .assert_value("form:asked:address", "127.0.0.1:5432");
    assert_eq!(site.store.monitors_with("", 10).await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_job_is_given_an_address_to_call_and_another_one_when_asked() {
    let mut site = Site::new().await;
    let tester = &mut site.tester;
    tester.start::<MonitorFormPage>(new_of(Kind::Report)).await;
    tester.assert_invisible("form:asked").assert_invisible("form:test");
    tester
        .form("form")
        .fill("name", "Backup")
        .select("job:interval", "604800")
        .submit_with("save")
        .await;
    let first = site.store.monitor(1).await.unwrap().unwrap().report_key.unwrap();
    tester
        .assert_page::<MonitorFormPage>()
        .assert_feedback("saved", &["Backup was added."])
        .assert_contains(&first);

    tester.click("call:renew").await;
    let second = site.store.monitor(1).await.unwrap().unwrap().report_key.unwrap();
    assert_ne!(first, second);
    tester
        .assert_updated("call")
        .assert_contains(&second)
        .assert_not_contains(&first);

    // Saving after it keeps the new address.
    tester
        .form("form")
        .fill("name", "Nightly backup")
        .submit_with("save")
        .await;
    tester.assert_page::<MonitorsPage>().assert_not_contains(&second);
    let kept = site.store.monitor(1).await.unwrap().unwrap();
    assert_eq!((kept.name.as_str(), kept.report_key), ("Nightly backup", Some(second)));
}

#[tokio::test]
async fn a_change_is_not_written_over_another_one() {
    let mut site = Site::new().await;
    let id = site
        .store
        .add_monitor(&monitor("Shop", Kind::Http, "https://shop.example"))
        .await
        .unwrap();
    let mut other = site.second_browser().await;
    other.start::<MonitorFormPage>(change(id)).await;
    site.tester.start::<MonitorFormPage>(change(id)).await;

    site.tester.form("form").fill("name", "First").submit_with("save").await;
    site.tester
        .assert_page::<MonitorsPage>()
        .assert_contains("First was saved.");
    other.form("form").fill("name", "Second").submit_with("save").await;
    other.assert_page::<MonitorFormPage>().assert_contains("Not saved: ");
    assert_eq!(site.store.monitor(id).await.unwrap().unwrap().name, "First");
}

#[tokio::test]
async fn a_monitor_that_is_not_there_is_not_found() {
    let mut site = Site::new().await;
    site.tester.get("/admin/monitors/edit?id=7").await;
    site.tester.assert_status(StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_monitor_is_paused_resumed_and_deleted_in_the_list() {
    let mut site = Site::new().await;
    for name in ["Shop", "Mail"] {
        let added = monitor(name, Kind::Http, "https://shop.example");
        site.store.add_monitor(&added).await.unwrap();
    }
    let tester = &mut site.tester;
    tester.start::<MonitorsPage>(()).await;
    assert!(!row(tester, 1).contains("\"resume\""));

    act(tester, "pause", 1).await;
    wait_for(&site.store, 1, Some(true)).await;
    // What the program pushes to the page then.
    let done = Done {
        done: true,
        text: "Shop is paused.".into(),
    };
    let data = serde_json::to_string(&done).unwrap();
    let topic = DONE;
    let pushed = [("topic", topic.as_str()), ("data", data.as_str())];
    tester.fire_with("messages", PUSH_EVENT, &pushed).await;
    tester.assert_contains("Shop is paused.");

    tester.start::<MonitorsPage>(()).await;
    assert!(row(tester, 1).contains("Paused") && !row(tester, 1).contains("\"pause\""));
    assert!(row(tester, 2).contains("Not checked yet"));
    act(tester, "resume", 1).await;
    wait_for(&site.store, 1, Some(false)).await;

    // Deleting asks first.
    act(tester, "delete", 1).await;
    tester.assert_contains("Delete Shop?");
    assert!(site.store.monitor(1).await.unwrap().is_some());
    act(tester, "_antilia-confirm", 1).await;
    wait_for(&site.store, 1, None).await;
    assert!(site.store.monitor(2).await.unwrap().is_some());
}

#[tokio::test]
async fn the_search_finds_a_name_an_address_or_a_group() {
    let mut site = Site::new().await;
    for (name, address) in [("Shop", "https://one.example"), ("Mail", "https://two.example")] {
        site.store
            .add_monitor(&monitor(name, Kind::Http, address))
            .await
            .unwrap();
    }
    let tester = &mut site.tester;
    tester.start::<MonitorsPage>(()).await;
    tester.assert_invisible("list:empty");
    let search = format!("{TABLE}:search:search");
    tester.form(&search).fill("text", "TWO.").submit().await;
    tester.assert_contains("Mail").assert_not_contains("Shop");
    tester.form(&search).fill("text", "%").submit().await;
    tester
        .assert_contains("No Records Found")
        .assert_invisible("list:empty");
}

#[tokio::test]
async fn the_table_is_sorted_by_what_its_columns_mean() {
    let mut site = Site::new().await;
    for (name, every, paused) in [("a", 300, true), ("B", 60, false), ("c", 3600, false)] {
        let mut added = monitor(name, Kind::Http, "https://shop.example");
        (added.interval_s, added.paused) = (every, paused);
        site.store.add_monitor(&added).await.unwrap();
    }
    checked(&site.store, 3).await;
    let tester = &mut site.tester;
    tester.start::<MonitorsPage>(()).await;
    let keys = |tester: &Tester| -> Vec<char> {
        let html = tester.html();
        html.match_indices(" data-key=\"")
            .filter_map(|(at, found)| html[at + found.len()..].chars().next())
            .collect()
    };
    assert_eq!(keys(tester), ['1', '2', '3']);
    for (column, order) in [("every", ['2', '1', '3']), ("state", ['3', '2', '1'])] {
        let sort = format!("{SORT_ACTION_PREFIX}{column}");
        tester
            .fire_with(TABLE, ACTION_EVENT, &[("action", sort.as_str())])
            .await;
        assert_eq!(keys(tester), order, "{column}");
    }
}

#[tokio::test]
async fn the_page_works_without_javascript() {
    let mut site = Site::new().await;
    let tester = &mut site.tester;
    tester.set_javascript(false);
    tester.start::<MonitorFormPage>(new_of(Kind::Tcp)).await;
    tester
        .form("form")
        .fill("name", "Database")
        .fill("asked:address", "db.example:5432")
        .submit_with("save")
        .await;
    tester.assert_page::<MonitorsPage>();
    let shown = row(tester, 1);
    let link = shown.split("data-dt-action=\"pause\" href=\"").nth(1).unwrap();
    let link = link[..link.find('"').unwrap()].replace("&amp;", "&");
    tester.get(&link).await;
    wait_for(&site.store, 1, Some(true)).await;
    // Nothing is pushed to such a page: it shows it once it is loaded again.
    tester.start::<MonitorsPage>(()).await;
    assert!(row(tester, 1).contains("Paused"));
}

#[tokio::test]
async fn what_was_found_with_other_settings_is_forgotten() {
    let (store, _folder) = store().await;
    let id = store
        .add_monitor(&monitor("Shop", Kind::Http, "https://shop.example"))
        .await
        .unwrap();

    checked(&store, id).await;
    let mut settings = store.monitor(id).await.unwrap().unwrap();
    settings.name = "The shop".into();
    assert!(store.save_monitor(&settings).await.unwrap());
    assert_eq!(state(&store, id).await, (0, 2, Some(false), Some(5)));

    let mut settings = store.monitor(id).await.unwrap().unwrap();
    assert_eq!(settings.revision, 2);
    settings.address = "https://new.example".into();
    assert!(store.save_monitor(&settings).await.unwrap());
    assert_eq!(state(&store, id).await, (0, 0, None, None));
    assert!(
        !store.save_monitor(&settings).await.unwrap(),
        "its revision is an old one"
    );

    checked(&store, id).await;
    assert!(store.pause_monitor(id, true).await.unwrap());
    assert!(!store.pause_monitor(id, true).await.unwrap());
    assert_eq!(state(&store, id).await, (0, 0, None, None));
    let paused = store.monitor(id).await.unwrap().unwrap();
    assert!(paused.paused);
    assert_eq!(paused.revision, 4);
}
