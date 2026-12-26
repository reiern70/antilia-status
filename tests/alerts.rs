//! The alerts by email: the queue, a mail server of the test's own, and the page.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use antilia_status::alerts::email::{MailServer, Security};
use antilia_status::alerts::{ChannelKind, queue};
use antilia_status::bell::Bell;
use antilia_status::checks::Checker;
use antilia_status::incidents::IncidentEvent::{Closed, Opened};
use antilia_status::monitor::Kind;
use antilia_status::store::{Delivery, Store};
use common::{Site, monitor, store};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

/// Where the site is, for the links.
const ORIGIN: &str = "https://status.example.com";

/// A mail server that keeps what it is told.
#[derive(Clone, Default)]
struct Mailbox {
    /// Every line it was sent.
    lines: Arc<Mutex<Vec<String>>>,
    /// The emails it took.
    emails: Arc<Mutex<Vec<String>>>,
    /// What it answers to `RCPT`, when it refuses.
    refusal: Arc<Mutex<Option<&'static str>>>,
}

impl Mailbox {
    /// Opens it on a port of this machine, without encryption.
    async fn open() -> (Self, MailServer) {
        let mailbox = Self::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = MailServer {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            security: Security::Plain,
            from: "status@example.com".into(),
            ..MailServer::default()
        };
        let serving = mailbox.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mailbox = serving.clone();
                tokio::spawn(async move { mailbox.talk(stream).await });
            }
        });
        (mailbox, server)
    }

    async fn talk(&self, stream: TcpStream) -> Option<()> {
        let mut stream = BufReader::new(stream);
        stream.write_all(b"220 mail.example.com\r\n").await.ok()?;
        loop {
            let line = self.line(&mut stream).await?;
            let refusal = *self.refusal.lock().unwrap();
            let answer = match line.split([' ', ':']).next().unwrap_or_default() {
                "EHLO" => "250-mail.example.com\r\n250 AUTH PLAIN",
                "RCPT" => refusal.unwrap_or("250 OK"),
                "DATA" => {
                    stream.write_all(b"354 Go on\r\n").await.ok()?;
                    let mut email = String::new();
                    loop {
                        let line = self.line(&mut stream).await?;
                        if line == "." {
                            break;
                        }
                        email.push_str(&line);
                        email.push('\n');
                    }
                    self.emails.lock().unwrap().push(email);
                    "250 Taken"
                }
                _ => "250 OK",
            };
            stream.write_all(format!("{answer}\r\n").as_bytes()).await.ok()?;
        }
    }

    async fn line(&self, stream: &mut BufReader<TcpStream>) -> Option<String> {
        let mut line = String::new();
        if stream.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let line = line.trim_end().to_owned();
        self.lines.lock().unwrap().push(line.clone());
        Some(line)
    }

    fn refuse(&self, answer: Option<&'static str>) {
        *self.refusal.lock().unwrap() = answer;
    }

    fn subjects(&self) -> Vec<String> {
        let emails = self.emails.lock().unwrap();
        let subject = |email: &String| {
            let line = email.lines().find_map(|line| line.strip_prefix("Subject: "));
            line.unwrap().to_owned()
        };
        emails.iter().map(subject).collect()
    }
}

async fn add_email(store: &Store, address: &str) {
    assert!(
        store
            .add_channel(ChannelKind::Email, "Ana", address, None)
            .await
            .unwrap()
    );
}

/// Adds the monitor «Shop» with an incident, which it gives.
async fn incident(store: &Store) -> i64 {
    let shop = store
        .add_monitor(&monitor("Shop", Kind::Http, "https://shop.example"))
        .await
        .unwrap();
    sqlx::query_scalar(
        "INSERT INTO incident (monitor_id, title, reason, opened_at, closed_at)
         VALUES (?, 'Shop is down', 'The answer was 500.', 1000, 61000) RETURNING id",
    )
    .bind(shop)
    .fetch_one(store.pool())
    .await
    .unwrap()
}

async fn alert(store: &Store, incident: i64, event: antilia_status::incidents::IncidentEvent) {
    let mut write = store.write().await.unwrap();
    queue::add(&mut write, incident, event).await.unwrap();
    write.commit().await.unwrap();
}

/// The queue's loop, which stops with the test.
fn send_alerts(store: &Store, bell: &Bell) -> JoinHandle<()> {
    tokio::spawn(queue::send_alerts(
        store.clone(),
        Checker::default(),
        bell.clone(),
        ORIGIN.into(),
    ))
}

/// The alerts, the oldest first, once `ready` says they are as the test waits for.
async fn deliveries_when(store: &Store, ready: impl Fn(&[Delivery]) -> bool) -> Vec<Delivery> {
    let look = async {
        loop {
            let mut deliveries = store.last_deliveries(20).await.unwrap();
            deliveries.reverse();
            if ready(&deliveries) {
                return deliveries;
            }
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(10), look).await.expect("the alerts came")
}

/// As if the pause after a failure were over.
async fn end_pauses(store: &Store, bell: &Bell) {
    sqlx::query("UPDATE delivery SET next_attempt_at = 0 WHERE next_attempt_at IS NOT NULL")
        .execute(store.pool())
        .await
        .unwrap();
    bell.alerts_waiting();
}

#[tokio::test]
async fn each_address_is_told_once_that_it_opened_and_that_it_closed() {
    let (store, _folder) = store().await;
    let (mailbox, server) = Mailbox::open().await;
    store.set_mail_server(&server).await.unwrap();
    add_email(&store, "ana@example.com").await;
    add_email(&store, "bruno@example.com").await;
    let incident = incident(&store).await;
    for event in [Opened, Closed, Opened, Closed] {
        alert(&store, incident, event).await;
    }

    let bell = Bell::default();
    let first = send_alerts(&store, &bell);
    let all_sent = |all: &[Delivery]| all.len() == 4 && all.iter().all(|alert| alert.sent_at.is_some());
    deliveries_when(&store, all_sent).await;
    first.abort();

    // Another start of the program sends none again.
    let _second = send_alerts(&store, &bell);
    bell.alerts_waiting();
    sleep(Duration::from_millis(200)).await;
    let link = format!("{ORIGIN}/admin/incidents/{incident}");
    for email in mailbox.emails.lock().unwrap().iter() {
        assert!(email.lines().any(|line| line == link), "{email}");
    }
    let mut subjects = mailbox.subjects();
    subjects.sort();
    assert_eq!(
        subjects,
        ["Down: Shop", "Down: Shop", "Up again: Shop", "Up again: Shop"]
    );
    for address in ["ana", "bruno"] {
        let to = format!("RCPT TO:<{address}@example.com>");
        let lines = mailbox.lines.lock().unwrap();
        assert_eq!(lines.iter().filter(|line| line.starts_with(&to)).count(), 2, "{to}");
    }
}

#[tokio::test]
async fn an_alert_that_fails_is_sent_later_and_before_the_next() {
    let (store, _folder) = store().await;
    let (mailbox, server) = Mailbox::open().await;
    store.set_mail_server(&server).await.unwrap();
    add_email(&store, "ana@example.com").await;
    let incident = incident(&store).await;
    mailbox.refuse(Some("451 Try\tlater"));
    alert(&store, incident, Opened).await;
    let bell = Bell::default();
    let _loop = send_alerts(&store, &bell);

    let failed = deliveries_when(&store, |all| all[0].last_error.is_some()).await;
    assert_eq!(failed[0].attempts, 1);
    assert_eq!(
        failed[0].last_error.as_deref(),
        Some("The mail server refused the email: 451 Try later")
    );
    let pause = failed[0].next_attempt_at.unwrap() - antilia_status::now();
    assert!((30_000..=60_000).contains(&pause), "{pause}");

    alert(&store, incident, Closed).await;
    bell.alerts_waiting();
    sleep(Duration::from_millis(100)).await;
    assert_eq!(store.last_deliveries(1).await.unwrap()[0].attempts, 0);

    mailbox.refuse(None);
    end_pauses(&store, &bell).await;
    let sent = deliveries_when(&store, |all| all.iter().all(|alert| alert.sent_at.is_some())).await;
    assert_eq!(sent[0].attempts, 2);
    assert_eq!(sent[0].last_error, None);
    assert_eq!(mailbox.subjects(), ["Down: Shop", "Up again: Shop"]);
}

#[tokio::test]
async fn an_alert_is_given_up_after_ten_attempts() {
    let (store, _folder) = store().await;
    add_email(&store, "ana@example.com").await;
    let incident = incident(&store).await;
    alert(&store, incident, Opened).await;
    sqlx::query("UPDATE delivery SET attempts = 9")
        .execute(store.pool())
        .await
        .unwrap();
    let _loop = send_alerts(&store, &Bell::default());
    let given_up = deliveries_when(&store, |all| all[0].next_attempt_at.is_none()).await;
    assert_eq!(given_up[0].attempts, 10);
    assert_eq!(given_up[0].sent_at, None);
    assert_eq!(given_up[0].last_error.as_deref(), Some("There is no mail server yet."));
}

#[tokio::test]
async fn a_channel_turned_off_is_told_nothing() {
    let (store, _folder) = store().await;
    add_email(&store, "ana@example.com").await;
    let id = store.channels(ChannelKind::Email).await.unwrap()[0].id;
    let incident = incident(&store).await;
    alert(&store, incident, Opened).await;
    store.turn_channel(id, false).await.unwrap();
    alert(&store, incident, Closed).await;
    store.turn_channel(id, true).await.unwrap();

    let deliveries = store.last_deliveries(20).await.unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].next_attempt_at, None);
    assert_eq!(deliveries[0].last_error.as_deref(), Some("The channel was turned off."));
    assert!(store.first_deliveries().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_server_without_encryption_never_gets_the_password() {
    let (store, _folder) = store().await;
    let (mailbox, server) = Mailbox::open().await;
    add_email(&store, "ana@example.com").await;
    let channel = &store.channels(ChannelKind::Email).await.unwrap()[0];
    for security in [Security::StartTls, Security::Plain] {
        let server = MailServer {
            security,
            user: "ana".into(),
            password: Some("a-secret".into()),
            ..server.clone()
        };
        store.set_mail_server(&server).await.unwrap();
        let sent = queue::send_now(&store, &Checker::default(), channel, &queue::test_alert()).await;
        assert!(!sent.unwrap_err().contains("a-secret"));
    }
    assert!(mailbox.emails.lock().unwrap().is_empty());
    let lines = mailbox.lines.lock().unwrap();
    assert!(!lines.iter().any(|line| line.starts_with("AUTH")), "{lines:?}");
}

#[tokio::test]
async fn an_address_is_added_tried_turned_off_and_deleted() {
    let mut site = Site::new().await;
    let (mailbox, server) = Mailbox::open().await;
    site.store.set_mail_server(&server).await.unwrap();
    let tester = &mut site.tester;
    tester.get("/admin/alerts").await;

    tester
        .form("new")
        .fill("name", "Ana")
        .fill("email", "ana")
        .submit_with("add")
        .await;
    tester.assert_feedback("new:messages", &["Write an email address, as ana@example.com."]);
    let name = "<b>Ana</b>";
    tester
        .form("new")
        .fill("name", name)
        .fill("email", "ana@example.com")
        .submit_with("add")
        .await;
    tester
        .assert_contains("ana@example.com gets the alerts from now on.")
        .assert_feedback("new:messages", &[])
        .assert_not_contains(name)
        .assert_text("addresses:emails:1:address", "ana@example.com");
    tester
        .form("new")
        .fill("name", "Ana")
        .fill("email", "ANA@example.com")
        .submit_with("add")
        .await;
    tester.assert_feedback(
        "new:messages",
        &["That address is there already, or there are too many."],
    );

    tester.click("addresses:emails:1:test").await;
    tester.assert_contains("The mail server took a test for ana@example.com.");
    assert_eq!(mailbox.subjects(), ["Test of Antilia Status"]);

    tester.click("addresses:emails:1:turn-off").await;
    tester
        .assert_visible("addresses:emails:1:off")
        .assert_invisible("addresses:emails:1:turn-off");
    assert!(!site.store.channel(1).await.unwrap().unwrap().enabled);

    tester.click("addresses:emails:1:delete").await;
    tester.assert_text("question:dialog:title", "Delete ana@example.com?");
    assert!(site.store.channel(1).await.unwrap().is_some());
    tester.click("question:dialog:yes").await;
    tester.assert_contains("ana@example.com was deleted.");
    tester.assert_visible("addresses:none");
    assert!(site.store.channel(1).await.unwrap().is_none());
}

#[tokio::test]
async fn the_password_is_kept_and_never_shown_again() {
    let mut site = Site::new().await;
    let tester = &mut site.tester;
    tester.get("/admin/alerts").await;
    tester
        .form("server")
        .fill("host", "mail.example.com")
        .fill("port", "465")
        .select("security", "tls")
        .fill("from", "status@example.com")
        .fill("user", "ana")
        .fill("password", "a-secret")
        .submit_with("save")
        .await;
    tester
        .assert_contains("The mail server was saved. Send a test to try it.")
        .assert_visible("server:kept")
        .assert_not_contains("a-secret");
    tester.get("/admin/alerts").await;
    tester
        .assert_value("server:host", "mail.example.com")
        .assert_not_contains("a-secret");

    // An empty field keeps it, for the same server alone.
    tester.form("server").fill("user", "bruno").submit_with("save").await;
    let kept = site.store.mail_server().await.unwrap().unwrap();
    assert_eq!(
        (kept.user.as_str(), kept.password.as_deref()),
        ("bruno", Some("a-secret"))
    );
    tester
        .form("server")
        .fill("host", "mail.example.org")
        .submit_with("save")
        .await;
    tester.assert_feedback(
        "server:messages",
        &["Write the password: none is kept for this server."],
    );
    let kept = site.store.mail_server().await.unwrap().unwrap();
    assert_eq!(kept.host, "mail.example.com");
}

#[tokio::test]
async fn that_it_closed_is_for_those_told_that_it_opened() {
    let (store, _folder) = store().await;
    add_email(&store, "ana@example.com").await;
    let incident = incident(&store).await;
    alert(&store, incident, Opened).await;
    // Added while it is open.
    add_email(&store, "bruno@example.com").await;
    alert(&store, incident, Closed).await;
    let events: Vec<_> = store.last_deliveries(20).await.unwrap();
    assert_eq!(events.len(), 2);
    let told: i64 = sqlx::query_scalar("SELECT count(DISTINCT channel_id) FROM delivery")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(told, 1);
}

#[tokio::test]
async fn an_alert_planned_with_a_clock_that_was_set_back_is_sent() {
    let (store, _folder) = store().await;
    let (mailbox, server) = Mailbox::open().await;
    store.set_mail_server(&server).await.unwrap();
    add_email(&store, "ana@example.com").await;
    let incident = incident(&store).await;
    alert(&store, incident, Opened).await;
    sqlx::query("UPDATE delivery SET next_attempt_at = ?")
        .bind(antilia_status::now() + 24 * 60 * 60_000)
        .execute(store.pool())
        .await
        .unwrap();
    let _loop = send_alerts(&store, &Bell::default());
    deliveries_when(&store, |all| all[0].sent_at.is_some()).await;
    assert_eq!(mailbox.subjects(), ["Down: Shop"]);
}

#[tokio::test]
async fn an_open_page_shows_what_became_of_an_alert() {
    let mut site = Site::new().await;
    add_email(&site.store, "ana@example.com").await;
    let incident = incident(&site.store).await;
    alert(&site.store, incident, Opened).await;
    site.tester.get("/admin/alerts").await;
    site.tester.assert_contains("Waiting");
    site.tester.connect().await;

    let _loop = send_alerts(&site.store, &site.bell);
    tokio::spawn(antilia_status::scheduler::tell_pages(
        site.tester.app().pusher(),
        site.bell.clone(),
    ));
    site.tester.receive().await;
    site.tester
        .assert_updated("last")
        .assert_contains("There is no mail server yet.");
}
