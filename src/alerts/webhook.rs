//! An alert as a signed POST of JSON. Issue #14. `docs/webhooks.md` tells whoever receives one what it holds.

use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, SecondsFormat};
use hmac::{Hmac, KeyInit, Mac};
use http_body_util::Full;
use hyper::header::{ACCEPT, CONTENT_TYPE};
use hyper::{Request, StatusCode};
use serde::Serialize;
use sha2::Sha256;
use tokio::time::timeout;
use url::Url;

use crate::alerts::{Alert, Channel, Subject};
use crate::checks::Checker;
use crate::checks::http::exchange;
use crate::incidents::IncidentEvent;
use crate::now;

/// How long an attempt may take, from the name's lookup to the head of the answer.
const LIMIT: Duration = Duration::from_secs(10);

/// The most characters a webhook's address has.
pub const ADDRESS_LENGTH: usize = 2000;

/// The version of the body: a field added to it does not change the version, a field removed or changed does.
const VERSION: u32 = 1;

#[derive(Serialize)]
struct Body<'a> {
    version: u32,
    id: &'a str,
    event: &'static str,
    sent_at: String,
    incident: Option<IncidentBody<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cannot_check: Option<BlindBody<'a>>,
    monitor: Option<MonitorBody<'a>>,
    link: Option<&'a str>,
}

#[derive(Serialize)]
struct IncidentBody<'a> {
    id: i64,
    title: &'a str,
    reason: Option<&'a str>,
    by_hand: bool,
    opened_at: String,
    closed_at: Option<String>,
}

#[derive(Serialize)]
struct BlindBody<'a> {
    id: i64,
    reason: &'a str,
    began_at: String,
    ended_at: Option<String>,
}

#[derive(Serialize)]
struct MonitorBody<'a> {
    id: Option<i64>,
    name: &'a str,
}

/// Sends `alert` once, within a time limit of its own. The error is in plain words, without the secret, and names the
/// host alone, since the rest of an address may hold a token.
pub async fn send(checker: &Checker, channel: &Channel, alert: &Alert) -> Result<(), String> {
    send_within(LIMIT, checker, channel, alert).await
}

async fn send_within(limit: Duration, checker: &Checker, channel: &Channel, alert: &Alert) -> Result<(), String> {
    let url = address(&channel.target)?;
    let secret = channel.secret.as_deref().filter(|secret| !secret.is_empty());
    let secret = secret.ok_or("The webhook has no secret to sign with.")?;
    let request = signed(secret, alert, now())?;
    let host = url.host_str().unwrap_or_default();
    // Only the status matters, so the answer's body is never read.
    let status = timeout(limit, exchange(&checker.policy, &checker.tls, &url, request, limit))
        .await
        .map_err(|_| format!("{host} did not answer within {} s.", limit.as_secs()))??
        .response
        .status();
    judge(host, status)
}

/// Reads the address of a webhook. The error is in plain words, without the address.
pub fn address(text: &str) -> Result<Url, String> {
    if text.len() > ADDRESS_LENGTH {
        return Err(format!("The address is longer than {ADDRESS_LENGTH} characters."));
    }
    let url = Url::parse(text).map_err(|_| "The address is not a URL, as https://example.com/alerts.")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return Err("The address must begin with https:// or http://, and name a host.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The address must not hold a user or a password: the signature says who calls.".into());
    }
    Ok(url)
}

/// What a list shows of the address `target`: where it leads, without the path and the query, which may hold a token.
pub fn shown_address(target: &str) -> String {
    match address(target) {
        Ok(url) => {
            let more = url.path() != "/" || url.query().is_some();
            format!("{}{}", url.origin().ascii_serialization(), if more { "/…" } else { "" })
        }
        Err(_) => "Not a valid address".into(),
    }
}

/// The request that tells `alert` at `at`.
fn signed(secret: &str, alert: &Alert, at: i64) -> Result<Request<Full<Bytes>>, String> {
    let id = delivery_id(alert, at);
    let body = body(alert, &id, at)?;
    let timestamp = at.div_euclid(1000).to_string();
    let signature = signature(secret, &id, &timestamp, &body);
    Request::post("/")
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "*/*")
        .header("Antilia-Id", id)
        .header("Antilia-Timestamp", timestamp)
        .header("Antilia-Signature", format!("sha256={signature}"))
        .body(Full::new(Bytes::from(body)))
        .map_err(|_| "The request could not be made.".into())
}

/// Names what is told, the same in each attempt, so that a receiver knows one it has had.
fn delivery_id(alert: &Alert, at: i64) -> String {
    let event = match alert.event {
        IncidentEvent::Opened => "opened",
        IncidentEvent::Closed => "closed",
    };
    match &alert.subject {
        _ if alert.test => format!("test-{at}"),
        Subject::Incident(incident) => format!("incident-{}-{event}", incident.id),
        Subject::Blind(blind) => format!("blind-{}-{event}", blind.id),
    }
}

fn body(alert: &Alert, id: &str, at: i64) -> Result<Vec<u8>, String> {
    let event = match (&alert.subject, alert.event) {
        _ if alert.test => "test",
        (Subject::Incident(_), IncidentEvent::Opened) => "incident.opened",
        (Subject::Incident(_), IncidentEvent::Closed) => "incident.closed",
        (Subject::Blind(_), IncidentEvent::Opened) => "monitor.cannot_check",
        (Subject::Blind(_), IncidentEvent::Closed) => "monitor.checked_again",
    };
    let (incident, blind) = match &alert.subject {
        _ if alert.test => (None, None),
        Subject::Incident(incident) => (Some(incident), None),
        Subject::Blind(blind) => (None, Some(blind)),
    };
    let monitor_id = incident
        .and_then(|incident| incident.monitor_id)
        .or(blind.map(|blind| blind.monitor_id));
    let body = Body {
        version: VERSION,
        id,
        event,
        sent_at: time(at),
        incident: incident.map(|incident| IncidentBody {
            id: incident.id,
            title: &incident.title,
            reason: incident.reason.as_deref(),
            by_hand: incident.by_hand,
            opened_at: time(incident.opened_at),
            closed_at: incident.closed_at.map(time),
        }),
        cannot_check: blind.map(|blind| BlindBody {
            id: blind.id,
            reason: &blind.reason,
            began_at: time(blind.began_at),
            ended_at: blind.ended_at.map(time),
        }),
        monitor: alert
            .monitor
            .as_deref()
            .filter(|_| !alert.test)
            .map(|name| MonitorBody { id: monitor_id, name }),
        link: alert.link.as_deref(),
    };
    serde_json::to_vec(&body).map_err(|_| "The alert could not be written as JSON.".into())
}

/// The HMAC-SHA256 of `<id>.<timestamp>.<body>`, in hexadecimal digits.
fn signature(secret: &str, id: &str, timestamp: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    for part in [id.as_bytes(), b".", timestamp.as_bytes(), b".", body] {
        mac.update(part);
    }
    let bytes = mac.finalize().into_bytes();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A time as RFC 3339 writes it, in UTC: `2026-12-26T17:15:24Z`.
fn time(millis: i64) -> String {
    DateTime::from_timestamp_millis(millis)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Any 2xx took the alert.
fn judge(host: &str, status: StatusCode) -> Result<(), String> {
    if status.is_success() {
        return Ok(());
    }
    if status.is_redirection() {
        return Err(format!(
            "{host} answered {status}, a redirect, which a webhook does not follow."
        ));
    }
    Err(format!("{host} answered {status}."))
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::alerts::ChannelKind;
    use crate::blind::Blind;
    use crate::checks::reach::Policy;
    use crate::incidents::Incident;

    const AT: i64 = 1_798_305_324_500;

    fn alert(event: IncidentEvent) -> Alert {
        Alert {
            event,
            subject: Subject::Incident(Incident {
                id: 12,
                monitor_id: Some(3),
                title: "Shop \"beta\" is down".into(),
                reason: Some("No answer within 10 s.".into()),
                by_hand: false,
                public: true,
                opened_at: AT - 90_000,
                closed_at: (event == IncidentEvent::Closed).then_some(AT - 1000),
            }),
            monitor: Some("Shop".into()),
            test: false,
            link: Some("https://status.example.com/admin/incidents/12".into()),
        }
    }

    fn channel(target: &str) -> Channel {
        Channel {
            id: 1,
            kind: ChannelKind::Webhook,
            name: "Chat".into(),
            target: target.into(),
            secret: Some("a secret of the test".into()),
            enabled: true,
        }
    }

    async fn sent(alert: &Alert) -> (hyper::HeaderMap, Vec<u8>) {
        let (head, body) = signed("a secret of the test", alert, AT).unwrap().into_parts();
        assert_eq!(head.method, hyper::Method::POST);
        (head.headers, body.collect().await.unwrap().to_bytes().to_vec())
    }

    #[test]
    fn the_signature_is_the_hmac_others_compute() {
        // printf '%s' 'incident-12-opened.1798305324.{"version":1}' | openssl dgst -sha256 -hmac 'key'
        assert_eq!(
            signature("key", "incident-12-opened", "1798305324", br#"{"version":1}"#),
            "70c9cec5a338766dd0e751a2f5f06733e54677f2bcf806ff34eea91a54d832f1"
        );
    }

    #[tokio::test]
    async fn an_incident_that_closed_is_told_whole_and_signed() {
        let (headers, body) = sent(&alert(IncidentEvent::Closed)).await;
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(headers["antilia-id"], "incident-12-closed");
        assert_eq!(headers["antilia-timestamp"], "1798305324");
        let expected = signature("a secret of the test", "incident-12-closed", "1798305324", &body);
        assert_eq!(headers["antilia-signature"], format!("sha256={expected}").as_str());
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "version": 1,
                "id": "incident-12-closed",
                "event": "incident.closed",
                "sent_at": time(AT),
                "incident": {
                    "id": 12,
                    "title": "Shop \"beta\" is down",
                    "reason": "No answer within 10 s.",
                    "by_hand": false,
                    "opened_at": time(AT - 90_000),
                    "closed_at": time(AT - 1000),
                },
                "monitor": { "id": 3, "name": "Shop" },
                "link": "https://status.example.com/admin/incidents/12",
            })
        );
    }

    #[tokio::test]
    async fn an_open_incident_has_no_end_and_each_attempt_the_same_id() {
        let (first, body) = sent(&alert(IncidentEvent::Opened)).await;
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["event"], "incident.opened");
        assert_eq!(body["incident"]["closed_at"], Value::Null);
        let again = signed("a secret of the test", &alert(IncidentEvent::Opened), AT + 60_000).unwrap();
        assert_eq!(first["antilia-id"], again.headers()["antilia-id"]);
        assert_ne!(first["antilia-signature"], again.headers()["antilia-signature"]);
    }

    #[tokio::test]
    async fn a_monitor_that_cannot_be_checked_is_told_as_no_incident() {
        let alert = Alert {
            subject: Subject::Blind(Blind {
                id: 5,
                monitor_id: 3,
                reason: "The plugin “ping” is not there.".into(),
                began_at: AT - 90_000,
                ended_at: None,
            }),
            ..alert(IncidentEvent::Opened)
        };
        let (headers, body) = sent(&alert).await;
        assert_eq!(headers["antilia-id"], "blind-5-opened");
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["event"], "monitor.cannot_check");
        assert_eq!(body["incident"], Value::Null);
        assert_eq!(body["monitor"], json!({ "id": 3, "name": "Shop" }));
        assert_eq!(
            body["cannot_check"],
            json!({
                "id": 5,
                "reason": "The plugin “ping” is not there.",
                "began_at": time(AT - 90_000),
                "ended_at": null,
            })
        );
    }

    #[tokio::test]
    async fn a_test_tells_of_no_incident() {
        let test = Alert {
            test: true,
            link: None,
            ..alert(IncidentEvent::Opened)
        };
        let (_, body) = sent(&test).await;
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["event"], "test");
        assert_eq!(body["incident"], Value::Null);
        assert_eq!(body["monitor"], Value::Null);
        assert_eq!(body["link"], Value::Null);
    }

    #[test]
    fn times_are_in_utc() {
        assert_eq!(time(0), "1970-01-01T00:00:00Z");
        assert_eq!(time(i64::MAX), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn only_an_address_of_the_web_without_a_password_is_taken() {
        for good in [
            "https://example.com/hook?token=a",
            "http://10.0.0.1:8080",
            "http://[::1]:9/x",
        ] {
            assert!(address(good).is_ok(), "{good}");
        }
        let long = format!("https://example.com/{}", "a".repeat(ADDRESS_LENGTH));
        for bad in [
            "",
            "example.com",
            "ftp://example.com",
            "file:///etc/passwd",
            "https://ana:hidden@example.com",
            &long,
        ] {
            let error = address(bad).unwrap_err();
            assert!(!error.contains("hidden"), "{error}");
        }
    }

    #[test]
    fn a_list_shows_no_token() {
        assert_eq!(
            shown_address("https://example.com/T0/hidden?k=hidden"),
            "https://example.com/…"
        );
        assert_eq!(shown_address("http://example.com:8080"), "http://example.com:8080");
    }

    #[test]
    fn only_a_2xx_took_the_alert() {
        assert_eq!(judge("example.com", StatusCode::NO_CONTENT), Ok(()));
        assert_eq!(
            judge("example.com", StatusCode::INTERNAL_SERVER_ERROR).unwrap_err(),
            "example.com answered 500 Internal Server Error."
        );
        assert!(
            judge("example.com", StatusCode::FOUND)
                .unwrap_err()
                .contains("does not follow")
        );
    }

    #[tokio::test]
    async fn a_webhook_without_a_secret_is_not_called() {
        let mut channel = channel("https://example.com/");
        channel.secret = None;
        let error = send(&Checker::default(), &channel, &alert(IncidentEvent::Opened)).await;
        assert_eq!(error.unwrap_err(), "The webhook has no secret to sign with.");
    }
    /// Answers one request with `answer`, and gives what it was sent, once it is whole.
    async fn receiver(answer: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/T0/token-hidden?k=1", listener.local_addr().unwrap());
        let received = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !whole(&bytes) {
                assert_ne!(stream.read_buf(&mut bytes).await.unwrap(), 0, "the request broke off");
            }
            stream.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8(bytes).unwrap()
        });
        (address, received)
    }

    fn whole(request: &[u8]) -> bool {
        let text = String::from_utf8_lossy(request).to_lowercase();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            return false;
        };
        let length = head.lines().find_map(|line| line.strip_prefix("content-length: "));
        body.len() >= length.unwrap().parse().unwrap()
    }

    fn header<'a>(request: &'a str, name: &str) -> &'a str {
        let mut lines = request.lines().filter_map(|line| line.split_once(": "));
        lines.find(|(found, _)| found.eq_ignore_ascii_case(name)).unwrap().1
    }

    fn checker() -> Checker {
        Checker {
            policy: Policy::allowing("127.0.0.0/8").unwrap(),
            ..Checker::default()
        }
    }

    #[tokio::test]
    async fn a_receiver_can_check_what_it_is_sent() {
        let (address, received) = receiver("HTTP/1.1 204 No Content\r\n\r\n").await;
        let sent = send(&checker(), &channel(&address), &alert(IncidentEvent::Opened)).await;
        assert_eq!(sent, Ok(()));
        let request = received.await.unwrap();
        assert!(
            request.starts_with("POST /T0/token-hidden?k=1 HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(!request.contains("a secret of the test"));
        let body = request.split_once("\r\n\r\n").unwrap().1;
        let (id, timestamp) = (header(&request, "Antilia-Id"), header(&request, "Antilia-Timestamp"));
        let expected = signature("a secret of the test", id, timestamp, body.as_bytes());
        assert_eq!(header(&request, "Antilia-Signature"), format!("sha256={expected}"));
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed_and_no_token_is_told() {
        let answer = "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n";
        let (address, received) = receiver(answer).await;
        let error = send(&checker(), &channel(&address), &alert(IncidentEvent::Opened))
            .await
            .unwrap_err();
        received.await.unwrap();
        assert!(error.contains("a redirect"), "{error}");
        assert!(!error.contains("hidden"), "{error}");
    }

    #[tokio::test]
    async fn a_receiver_that_never_answers_is_left() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        let limit = Duration::from_secs(1);
        let error = send_within(limit, &checker(), &channel(&address), &alert(IncidentEvent::Opened)).await;
        assert_eq!(error.unwrap_err(), "127.0.0.1 did not answer within 1 s.");
    }
}
