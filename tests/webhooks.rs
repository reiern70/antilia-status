//! The webhooks' pages, which never show a secret.

mod common;

use antilia_status::alerts::ChannelKind;
use antilia_status::pages::webhooks::{WebhookFormPage, WebhooksPage};
use common::Site;
use http::StatusCode;

const LIST: &str = "/admin/alerts/webhooks";
const FORM: &str = "/admin/alerts/webhooks/edit";
const SECRET: &str = "0123456789abcdef-unseen";

/// A site with the webhook Chat, whose id is given.
async fn with_chat() -> (Site, i64) {
    let site = Site::new().await;
    let target = "https://chat.example/T0/token-unseen";
    assert!(
        site.store
            .add_channel(ChannelKind::Webhook, "Chat", target, Some(SECRET))
            .await
            .unwrap()
    );
    let id = site.store.channels(ChannelKind::Webhook).await.unwrap()[0].id;
    (site, id)
}

#[tokio::test]
async fn a_webhook_is_added_and_its_secret_not_shown() {
    let mut site = Site::new().await;
    site.tester.get(LIST).await;
    site.tester.assert_visible("list:none");

    site.tester.get(FORM).await;
    site.tester
        .form("form")
        .fill("name", "<b>Chat</b>")
        .fill("target", "https://chat.example/T0/token-unseen")
        .fill("secret", SECRET)
        .submit_with("save")
        .await;
    site.tester
        .assert_page::<WebhooksPage>()
        .assert_contains(" was saved.")
        .assert_text("list:rows:1:address", "https://chat.example/…")
        .assert_text("list:rows:1:state", "On")
        .assert_not_contains("<b>Chat</b>")
        .assert_not_contains("unseen");

    let kept = site.store.channel(1).await.unwrap().unwrap();
    assert_eq!(kept.target, "https://chat.example/T0/token-unseen");
    assert_eq!(kept.secret.as_deref(), Some(SECRET));
}

#[tokio::test]
async fn what_makes_no_webhook_is_refused_without_repeating_the_secret() {
    let mut site = Site::new().await;
    for (target, secret) in [
        ("ftp://chat.example", SECRET),
        ("https://ana:pass@chat.example", SECRET),
        ("https://chat.example", ""),
        ("https://chat.example", "short-unseen"),
    ] {
        site.tester.get(FORM).await;
        site.tester
            .form("form")
            .fill("name", "Chat")
            .fill("target", target)
            .fill("secret", secret)
            .submit_with("save")
            .await;
        site.tester
            .assert_page::<WebhookFormPage>()
            .assert_not_contains("unseen");
    }
    assert!(site.store.channels(ChannelKind::Webhook).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_change_keeps_the_secret_unless_there_is_a_new_one() {
    let (mut site, id) = with_chat().await;
    let form = format!("{FORM}?id={id}");
    site.tester.get(&form).await;
    site.tester.assert_not_contains(SECRET).assert_visible("form:keep");
    site.tester
        .form("form")
        .fill("name", "Office")
        .submit_with("save")
        .await;
    site.tester.assert_page::<WebhooksPage>().assert_contains("Office");
    let kept = site.store.channel(id).await.unwrap().unwrap();
    assert_eq!((kept.name.as_str(), kept.secret.as_deref()), ("Office", Some(SECRET)));

    site.tester.get(&form).await;
    site.tester
        .form("form")
        .fill("secret", "another secret of 16")
        .submit_with("save")
        .await;
    let kept = site.store.channel(id).await.unwrap().unwrap();
    assert_eq!(kept.secret.as_deref(), Some("another secret of 16"));
}

#[tokio::test]
async fn a_webhook_does_not_take_the_address_of_another() {
    let (mut site, id) = with_chat().await;
    let other = "https://other.example/";
    assert!(
        site.store
            .add_channel(ChannelKind::Webhook, "Other", other, Some(SECRET))
            .await
            .unwrap()
    );
    site.tester.get(&format!("{FORM}?id={id}")).await;
    site.tester.form("form").fill("target", other).submit_with("save").await;
    site.tester
        .assert_page::<WebhookFormPage>()
        .assert_contains("another webhook has this address");
}

#[tokio::test]
async fn only_a_webhook_is_edited_here() {
    let mut site = Site::new().await;
    assert!(
        site.store
            .add_channel(ChannelKind::Email, "Ana", "ana@example.com", None)
            .await
            .unwrap()
    );
    let id = site.store.channels(ChannelKind::Email).await.unwrap()[0].id;
    for id in [id, 999] {
        site.tester.get(&format!("{FORM}?id={id}")).await;
        site.tester.assert_status(StatusCode::NOT_FOUND);
    }
    assert!(
        !site
            .store
            .change_webhook(id, "x", "https://x.example", None)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_webhook_is_turned_off_and_deleted_once_the_user_says_yes() {
    let (mut site, id) = with_chat().await;
    let row = |part: &str| format!("list:rows:{id}:{part}");
    site.tester.get(LIST).await;
    site.tester.click(&row("turn")).await;
    site.tester
        .assert_text(&row("state"), "Off")
        .assert_text(&row("turn"), "Turn on");
    assert!(!site.store.channel(id).await.unwrap().unwrap().enabled);

    site.tester.click(&row("delete")).await;
    assert!(site.store.channel(id).await.unwrap().is_some());
    site.tester.assert_text("question:dialog:title", "Delete Chat?");
    site.tester.click("question:dialog:yes").await;
    site.tester.assert_visible("list:none");
    assert!(site.store.channel(id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_test_that_fails_says_so_without_the_token() {
    let site = Site::new().await;
    // This machine's own address, which the policy refuses unless the configuration allows it.
    let target = "http://127.0.0.1:9/token-unseen";
    assert!(
        site.store
            .add_channel(ChannelKind::Webhook, "Chat", target, Some(SECRET))
            .await
            .unwrap()
    );
    let mut tester = site.tester;
    tester.get(LIST).await;
    tester.click("list:rows:1:test").await;
    tester
        .assert_contains("Chat did not take the test.")
        .assert_not_contains("unseen");
}
