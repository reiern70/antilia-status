//! The list and the page of an incident, its notes, and the incidents opened by hand.

mod common;

use antilia_status::bell::{CHANGED, Changes};
use antilia_status::monitor::{Kind, Monitor};
use antilia_status::pages::Id;
use antilia_status::pages::incident::IncidentPage;
use antilia_status::pages::incidents::{IncidentsPage, NOTE_MAX};
use antilia_status::store::Store;
use antilia_status::store::incidents::{ClosedByHand, IncidentOrder, NewIncident};
use antilia_widgets::table::{ACTION_EVENT, CONFIRM_ACTION, NEXT_PAGE_ACTION, SORT_ACTION_PREFIX};
use bails::push::Push;
use bails_test::Tester;
use common::{Site, monitor, store};
use http::StatusCode;

const TABLE: &str = "list:some:table";

fn by_hand(title: &str) -> NewIncident {
    NewIncident {
        title: title.into(),
        ..NewIncident::default()
    }
}

/// An incident the checks of `monitor_id` opened at `opened_at`.
async fn by_checks(store: &Store, monitor_id: i64, title: &str, opened_at: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO incident (monitor_id, title, reason, opened_at) VALUES (?, ?, 'The answer was 503.', ?) RETURNING id",
    )
    .bind(monitor_id)
    .bind(title)
    .bind(opened_at)
    .fetch_one(store.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn an_incident_is_opened_by_hand() {
    let mut site = Site::new().await;
    let shop = Monitor {
        public: true,
        ..monitor("Shop", Kind::Http, "https://shop.example")
    };
    let shop = site.store.add_monitor(&shop).await.unwrap();

    site.tester.start::<IncidentsPage>(()).await;
    site.tester
        .assert_visible("list:none")
        .assert_invisible("opening:form")
        .assert_invisible("list:some");
    site.tester.click("opening:write").await;

    site.tester
        .form("opening:form")
        .fill("title", "  ")
        .submit_with("open")
        .await;
    site.tester
        .assert_page::<IncidentsPage>()
        .assert_feedback("opening:form:messages", &["Title is required."]);
    assert_eq!(site.store.count_incidents("").await.unwrap(), 0);

    site.tester
        .form("opening:form")
        .fill("title", "Payments are <slow>")
        .select("monitor", &shop.to_string())
        .fill("note", "We are looking into it.")
        .check("public", true)
        .submit_with("open")
        .await;
    site.tester
        .assert_page::<IncidentPage>()
        .assert_text("incident:facts:title", "Payments are <slow>")
        .assert_contains("Payments are &lt;slow&gt;")
        .assert_not_contains("<slow>")
        .assert_text("incident:facts:state", "Open")
        .assert_text("incident:facts:monitor:name", "Shop")
        .assert_text("incident:facts:public", "Shown, with its notes")
        .assert_contains("We are looking into it.");

    let kept = site
        .store
        .incidents("", IncidentOrder::OpenFirst, 10, 0)
        .await
        .unwrap()
        .remove(0);
    assert!(kept.incident.by_hand && kept.incident.public);
    assert_eq!(kept.incident.monitor_id, Some(shop));
    assert_eq!(kept.monitor_name.as_deref(), Some("Shop"));
}

#[tokio::test]
async fn an_incident_by_hand_is_not_public_unless_asked() {
    let mut site = Site::new().await;
    site.tester.start::<IncidentsPage>(()).await;
    site.tester.click("opening:write").await;
    site.tester
        .form("opening:form")
        .fill("title", "Late invoices")
        .submit_with("open")
        .await;
    site.tester
        .assert_text("incident:facts:public", "Not shown")
        .assert_invisible("incident:facts:monitor");
    let kept = site
        .store
        .incidents("", IncidentOrder::OpenFirst, 10, 0)
        .await
        .unwrap()
        .remove(0)
        .incident;
    assert!(!kept.public && kept.monitor_id.is_none());
}

#[tokio::test]
async fn an_incident_by_hand_is_closed_by_hand() {
    let mut site = Site::new().await;
    let id = site
        .store
        .open_incident(&by_hand("Slow"), 1_000)
        .await
        .unwrap()
        .unwrap();
    site.tester.start::<IncidentPage>(Id { id }).await;

    site.tester.click("incident:actions:close").await;
    site.tester.assert_text("question:dialog:title", "Close Slow?");
    site.tester.click("question:dialog:no").await;
    site.tester.assert_visible("incident:actions:close");
    assert_eq!(site.store.incident(id).await.unwrap().unwrap().incident.closed_at, None);
    site.tester.click("incident:actions:close").await;
    site.tester.click("question:dialog:yes").await;

    site.tester
        .assert_text("incident:facts:state", "Closed")
        .assert_contains("The incident is closed.")
        .assert_invisible("incident:actions:close");
    let closed = site.store.incident(id).await.unwrap().unwrap().incident.closed_at;
    assert!(closed.is_some());
    assert_eq!(site.store.close_incident(id, 5_000).await.unwrap(), ClosedByHand::No);
    assert_eq!(
        site.store.incident(id).await.unwrap().unwrap().incident.closed_at,
        closed
    );
}

#[tokio::test]
async fn the_checks_alone_close_their_incident() {
    let mut site = Site::new().await;
    let shop = monitor("Shop", Kind::Http, "https://shop.example");
    let shop = site.store.add_monitor(&shop).await.unwrap();
    let id = by_checks(&site.store, shop, "Shop is down", 1_000).await;

    site.tester.start::<IncidentPage>(Id { id }).await;
    site.tester
        .assert_text("incident:facts:reason", "The answer was 503.")
        .assert_invisible("incident:actions:close");
    assert_eq!(site.store.close_incident(id, 2_000).await.unwrap(), ClosedByHand::No);
    assert_eq!(site.store.incident(id).await.unwrap().unwrap().incident.closed_at, None);
}

#[tokio::test]
async fn the_title_and_who_sees_it_are_changed() {
    let mut site = Site::new().await;
    let id = site
        .store
        .open_incident(&by_hand("Slwo"), 1_000)
        .await
        .unwrap()
        .unwrap();
    site.tester.start::<IncidentPage>(Id { id }).await;

    site.tester.click("incident:actions:change").await;
    site.tester.assert_value("incident:settings:title", "Slwo");
    let long = "x".repeat(121);
    site.tester
        .form("incident:settings")
        .fill("title", &long)
        .submit_with("save")
        .await;
    assert_eq!(site.store.incident(id).await.unwrap().unwrap().incident.title, "Slwo");

    site.tester
        .form("incident:settings")
        .fill("title", "Slow")
        .check("public", true)
        .submit_with("save")
        .await;
    site.tester
        .assert_text("incident:facts:title", "Slow")
        .assert_text("incident:facts:public", "Shown, with its notes")
        .assert_invisible("incident:settings");
}

#[tokio::test]
async fn notes_are_written_changed_and_deleted() {
    let mut site = Site::new().await;
    let id = site
        .store
        .open_incident(&by_hand("Slow"), 1_000)
        .await
        .unwrap()
        .unwrap();
    site.tester.start::<IncidentPage>(Id { id }).await;
    site.tester.assert_visible("incident:notes:none");

    site.tester
        .form("incident:add")
        .fill("note", " \n ")
        .submit_with("save")
        .await;
    site.tester
        .assert_feedback("incident:add:messages", &["The note is required."]);

    site.tester
        .form("incident:add")
        .fill("note", "<b>We know</b> & look")
        .submit_with("save")
        .await;
    let note = site.store.incident_notes(id).await.unwrap().remove(0);
    assert_eq!(note.text, "<b>We know</b> & look");
    let row = format!("incident:notes:rows:{}", note.id);
    site.tester
        .assert_value("incident:add:note", "")
        .assert_text(&format!("{row}:text"), "<b>We know</b> & look")
        .assert_not_contains("<b>We know");

    site.tester.click(&format!("{row}:actions:change")).await;
    site.tester
        .form(&format!("{row}:form"))
        .fill("note", "Found it.")
        .submit_with("save")
        .await;
    site.tester
        .assert_text(&format!("{row}:text"), "Found it.")
        .assert_invisible(&format!("{row}:form"));

    site.tester.click(&format!("{row}:actions:delete")).await;
    site.tester.assert_text("question:dialog:title", "Delete the note?");
    site.tester.click("question:dialog:yes").await;
    site.tester.assert_visible("incident:notes:none");
    assert!(site.store.incident_notes(id).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_note_too_long_is_refused() {
    let mut site = Site::new().await;
    let id = site
        .store
        .open_incident(&by_hand("Slow"), 1_000)
        .await
        .unwrap()
        .unwrap();
    site.tester.start::<IncidentPage>(Id { id }).await;
    let long = "x".repeat(NOTE_MAX + 1);
    site.tester
        .form("incident:add")
        .fill("note", &long)
        .submit_with("save")
        .await;
    assert!(site.store.incident_notes(id).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_note_is_reached_through_its_own_incident() {
    let site = Site::new().await;
    let id = site
        .store
        .open_incident(&by_hand("Slow"), 1_000)
        .await
        .unwrap()
        .unwrap();
    for text in ["First", "Second"] {
        assert!(site.store.add_incident_note(id, text, 2_000).await.unwrap());
    }
    let note = site.store.incident_notes(id).await.unwrap().remove(0).id;
    assert!(!site.store.change_incident_note(id + 1, note, "Other").await.unwrap());
    site.store.delete_incident_note(id + 1, note).await.unwrap();
    assert_eq!(site.store.incident_notes(id).await.unwrap().len(), 2);
    assert!(!site.store.add_incident_note(id + 1, "Lost", 2_000).await.unwrap());
}

/// Asks the table for `action`, as a click does; in the row of the incident `id`, unless it is of the whole table.
async fn act(tester: &mut Tester, action: &str, id: Option<i64>) {
    let key = id.map(|id| id.to_string()).unwrap_or_default();
    let mut fields = vec![("action", action)];
    if id.is_some() {
        fields.push(("key", &key));
    }
    tester.fire_with(TABLE, ACTION_EVENT, &fields).await;
}

/// The keys of the rows shown.
fn keys(tester: &Tester) -> Vec<i64> {
    let html = tester.html();
    html.match_indices(" data-key=\"")
        .filter_map(|(at, found)| html[at + found.len()..].split('"').next()?.parse().ok())
        .collect()
}

#[tokio::test]
async fn the_list_has_the_open_ones_first_and_pages() {
    let mut site = Site::new().await;
    let old = site
        .store
        .open_incident(&by_hand("Old and open"), 1_000)
        .await
        .unwrap()
        .unwrap();
    let mut closed = Vec::new();
    for number in 0..25 {
        let new = by_hand(&format!("Closed {number}"));
        let id = site.store.open_incident(&new, 2_000 + number).await.unwrap().unwrap();
        site.store.close_incident(id, 3_902_000 + number).await.unwrap();
        closed.push(id);
    }
    let tester = &mut site.tester;
    tester.start::<IncidentsPage>(()).await;
    let mut expected = vec![old];
    expected.extend(closed.iter().rev().take(24));
    assert_eq!(keys(tester), expected);
    tester.assert_contains("1970-01-01 00:00 UTC to 1970-01-01 01:05 UTC · 1\u{a0}h\u{a0}5\u{a0}min");
    act(tester, NEXT_PAGE_ACTION, None).await;
    assert_eq!(keys(tester), [closed[0]]);

    let sort = format!("{SORT_ACTION_PREFIX}when");
    act(tester, &sort, None).await;
    assert_eq!(keys(tester)[..2], [old, closed[0]]);
    act(tester, &sort, None).await;
    assert_eq!(keys(tester)[0], closed[24]);
}

#[tokio::test]
async fn an_incident_is_searched_for_by_its_title_reason_or_monitor() {
    let mut site = Site::new().await;
    let shop = monitor("Shop", Kind::Http, "https://shop.example");
    let shop = site.store.add_monitor(&shop).await.unwrap();
    let down = by_checks(&site.store, shop, "It is down", 1_000).await;
    let slow = by_hand("Slow <b>");
    let slow = site.store.open_incident(&slow, 2_000).await.unwrap().unwrap();
    let tester = &mut site.tester;
    tester.start::<IncidentsPage>(()).await;
    tester.assert_not_contains("Slow <b>");
    let search = format!("{TABLE}:search:search");
    for (text, found) in [
        ("SHOP", vec![down]),
        ("503", vec![down]),
        ("slow", vec![slow]),
        ("%", vec![]),
    ] {
        tester.form(&search).fill("text", text).submit().await;
        assert_eq!(keys(tester), found, "{text}");
    }
    tester.assert_invisible("list:none");
}

#[tokio::test]
async fn an_incident_by_hand_is_closed_in_its_row_and_one_of_the_checks_is_not() {
    let mut site = Site::new().await;
    let shop = monitor("Shop", Kind::Http, "https://shop.example");
    let shop = site.store.add_monitor(&shop).await.unwrap();
    let down = by_checks(&site.store, shop, "Shop is down", 1_000).await;
    let slow = site
        .store
        .open_incident(&by_hand("Slow"), 2_000)
        .await
        .unwrap()
        .unwrap();
    let tester = &mut site.tester;
    tester.start::<IncidentsPage>(()).await;
    act(tester, "close", Some(down)).await;
    tester.assert_not_contains("Close Shop is down?");
    act(tester, "close", Some(slow)).await;
    tester.assert_contains("Close Slow?");
    act(tester, CONFIRM_ACTION, Some(slow)).await;
    for _ in 0..500 {
        let row = site.store.incident(slow).await.unwrap().unwrap();
        if row.incident.closed_at.is_some() {
            let down = site.store.incident(down).await.unwrap().unwrap();
            assert_eq!(down.incident.closed_at, None);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the incident is still open");
}

#[tokio::test]
async fn an_unknown_incident_is_not_found() {
    let mut site = Site::new().await;
    site.tester.get("/admin/incidents/7").await;
    site.tester.assert_status(StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_open_pages_show_what_changed() {
    let mut site = Site::new().await;
    let id = site
        .store
        .open_incident(&by_hand("Slow"), 1_000)
        .await
        .unwrap()
        .unwrap();
    site.tester.start::<IncidentPage>(Id { id }).await;
    site.tester.connect().await;

    site.store.add_incident_note(id, "From elsewhere", 2_000).await.unwrap();
    let changes = Changes {
        all: true,
        ..Changes::default()
    };
    let push = Push::new().fire_of(CHANGED, &changes).unwrap();
    site.tester.app().pusher().send(CHANGED, push);
    site.tester.receive().await;
    site.tester
        .assert_updated("incident:notes")
        .assert_not_updated("incident:add")
        .assert_contains("From elsewhere");
}

#[tokio::test]
async fn the_incidents_of_a_monitor_are_newest_first() {
    let (store, _folder) = store().await;
    let shop = store
        .add_monitor(&monitor("Shop", Kind::Http, "https://shop.example"))
        .await
        .unwrap();
    store.open_incident(&by_hand("Of none"), 9_000).await.unwrap();
    for (title, at) in [("First", 1_000), ("Third", 3_000), ("Second", 2_000)] {
        let new = NewIncident {
            monitor_id: Some(shop),
            ..by_hand(title)
        };
        store.open_incident(&new, at).await.unwrap().unwrap();
    }
    let titles: Vec<String> = store
        .incidents_of(shop, 2)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.title)
        .collect();
    assert_eq!(titles, ["Third", "Second"]);

    let gone = NewIncident {
        monitor_id: Some(shop + 1),
        ..by_hand("Of one deleted")
    };
    assert_eq!(store.open_incident(&gone, 1_000).await.unwrap(), None);
}

#[tokio::test]
async fn one_of_a_monitor_that_is_not_public_says_it_is_not_shown() {
    let mut site = Site::new().await;
    let shop = monitor("Shop", Kind::Http, "https://shop.example");
    let shop = site.store.add_monitor(&shop).await.unwrap();
    let slow = NewIncident {
        monitor_id: Some(shop),
        public: true,
        ..by_hand("Slow")
    };
    let id = site.store.open_incident(&slow, 1_000).await.unwrap().unwrap();
    site.tester.start::<IncidentPage>(Id { id }).await;
    site.tester.assert_text(
        "incident:facts:public",
        "Not shown while its monitor is not shown there",
    );
    site.tester.start::<IncidentsPage>(()).await;
    site.tester.assert_contains("Shop · opened by hand · not public");
}
