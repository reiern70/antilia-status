//! An alert as an email over SMTP. Issue #13.
//!
//! The mail server is the administrator's own, often on a private address, so it is not reached through
//! [`reach`](crate::checks::reach), which judges the addresses of the checks and the webhooks.

use std::error::Error as _;
use std::net::IpAddr;
use std::time::Duration;

use lettre::address::Envelope;
use lettre::message::header::{ContentType, Header, HeaderName, HeaderValue};
use lettre::message::{Mailbox, Message};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::transport::smtp::{self, AsyncSmtpTransport};
use lettre::{Address, AsyncTransport, Tokio1Executor};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use url::Host;

use crate::alerts::{Alert, Channel, Subject};
use crate::blind::Blind;
use crate::incidents::IncidentEvent;
use crate::monitor::Unreadable;
use crate::pages::time;
use crate::store::Store;

/// The longest an attempt takes, from the connection to the server's last answer.
const TIME_LIMIT: Duration = Duration::from_secs(30);

/// How the connection to the mail server is encrypted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// It begins in the clear, and nothing is sent until it is encrypted. Usually port 587.
    #[default]
    StartTls,
    /// It is encrypted from the start. Usually port 465.
    Tls,
    /// It never is, so no password is sent.
    Plain,
}

impl Security {
    pub const ALL: [Self; 3] = [Self::StartTls, Self::Tls, Self::Plain];

    /// The name a form sends.
    pub fn key(self) -> &'static str {
        match self {
            Self::StartTls => "starttls",
            Self::Tls => "tls",
            Self::Plain => "plain",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::StartTls => "STARTTLS, usually port 587",
            Self::Tls => "TLS from the start, usually port 465",
            Self::Plain => "Not encrypted, without a password",
        }
    }
}

/// The mail server that sends the alerts.
#[derive(Clone, Serialize, Deserialize)]
pub struct MailServer {
    pub host: String,
    pub port: u16,
    pub security: Security,
    /// Nothing when the server asks for none.
    pub user: String,
    /// Serialized nowhere, so that no page's state holds it: the store keeps it apart.
    #[serde(skip)]
    pub password: Option<String>,
    /// The address the emails come from.
    pub from: String,
}

impl Default for MailServer {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 587,
            security: Security::default(),
            user: String::new(),
            password: None,
            from: String::new(),
        }
    }
}

/// Reads an email address.
pub fn address(text: &str) -> Result<Address, Unreadable> {
    let wrong = Unreadable("Write an email address, as ana@example.com.");
    if text.len() > 254 {
        return Err(wrong);
    }
    text.trim().parse().map_err(|_| wrong)
}

/// Reads the name or the IP address of a mail server, without its port.
pub fn server_name(text: &str) -> Result<String, Unreadable> {
    let wrong = Unreadable("Write the server's name alone, as mail.example.com.");
    let text = text.trim();
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Ok(ip.to_string());
    }
    match Host::parse(text).map_err(|_| wrong)? {
        Host::Domain(name) if name.len() <= 253 => Ok(name),
        Host::Domain(_) => Err(wrong),
        Host::Ipv4(ip) => Ok(ip.to_string()),
        Host::Ipv6(ip) => Ok(ip.to_string()),
    }
}

/// Sends `alert` once. The error is in plain words, without the password.
pub async fn send(store: &Store, channel: &Channel, alert: &Alert) -> Result<(), String> {
    let server = store.mail_server().await.map_err(|error| {
        tracing::error!("the mail server's settings could not be read: {error}");
        "The mail server's settings could not be read.".to_owned()
    })?;
    let server = server.ok_or("There is no mail server yet.")?;
    let message = message(&server, channel, alert)?;
    let sent = match timeout(TIME_LIMIT, deliver(&server, message)).await {
        Ok(sent) => sent,
        Err(_) => Err(format!(
            "The mail server took longer than {} seconds.",
            TIME_LIMIT.as_secs()
        )),
    };
    sent.map_err(|error| without_password(error, &server))
}

async fn deliver(server: &MailServer, message: Message) -> Result<(), String> {
    let tls = || {
        TlsParameters::new(server.host.clone())
            .map_err(|_| "The encrypted connection could not be prepared.".to_owned())
    };
    let mut transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(server.host.as_str())
        .port(server.port)
        .timeout(Some(TIME_LIMIT))
        .tls(match server.security {
            Security::StartTls => Tls::Required(tls()?),
            Security::Tls => Tls::Wrapper(tls()?),
            Security::Plain => Tls::None,
        });
    if let Some(password) = &server.password {
        if server.security == Security::Plain {
            return Err("The password is only sent over an encrypted connection.".into());
        }
        transport = transport.credentials(Credentials::new(server.user.clone(), password.clone()));
    }
    match transport.build().send(message).await {
        Ok(_) => Ok(()),
        Err(error) => Err(explain(&error)),
    }
}

/// What went wrong, for the administrator. What the server answers to a command it does not take may repeat the command,
/// and one of them holds the password: of those answers only the number is told.
fn explain(error: &smtp::Error) -> String {
    let why = error.source().map(ToString::to_string).unwrap_or_default();
    if let Some(code) = error.status().map(|code| code.to_string()) {
        return match code.as_str() {
            "530" | "534" | "535" | "538" => format!("The mail server refused the user or the password ({code})."),
            "500" | "501" | "502" | "503" | "504" => format!("The mail server did not take a command ({code})."),
            _ => format!("The mail server refused the email: {code} {}", one_line(&why, 200)),
        };
    }
    if error.is_response() {
        "The mail server's answer could not be read.".into()
    } else if error.is_timeout() {
        "The mail server did not answer in time.".into()
    } else {
        format!("The mail server could not be used: {}", one_line(&why, 200))
    }
}

/// `error`, unless a server managed to put the password into it.
fn without_password(error: String, server: &MailServer) -> String {
    match &server.password {
        Some(password) if error.contains(password.as_str()) => "The mail server refused the email.".into(),
        _ => error,
    }
}

/// `text` in one line of at most `max` characters.
fn one_line(text: &str, max: usize) -> String {
    let mut line: String = text
        .split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some((end, _)) = line.char_indices().nth(max) {
        line.truncate(end);
        line.push('…');
    }
    line
}

fn message(server: &MailServer, channel: &Channel, alert: &Alert) -> Result<Message, String> {
    let from = address(&server.from).map_err(|_| "The address the emails come from is not one.".to_owned())?;
    let to = address(&channel.target).map_err(|_| "The channel's address is not an email address.".to_owned())?;
    let envelope = Envelope::new(Some(from.clone()), vec![to.clone()]).map_err(|error| error.to_string())?;
    let (subject, mut body) = text(alert);
    if let Some(link) = &alert.link {
        body.push_str(&format!("\n{link}\n"));
    }
    let mut builder = Message::builder()
        .from(Mailbox::new(Some("Antilia Status".into()), from.clone()))
        .to(Mailbox::new(None, to))
        .envelope(envelope)
        .subject(subject)
        .date_now()
        .header(AutoSubmitted)
        .header(ContentType::TEXT_PLAIN);
    // The same for each attempt, so that a mailbox can tell an email that a stop of the program had sent twice.
    builder = builder.message_id((!alert.test).then(|| {
        let event = match alert.event {
            IncidentEvent::Opened => "opened",
            IncidentEvent::Closed => "closed",
        };
        let (what, id, began_at) = match &alert.subject {
            Subject::Incident(incident) => ("", incident.id, incident.opened_at),
            Subject::Blind(blind) => ("blind-", blind.id, blind.began_at),
        };
        format!("<{what}{event}.{id}.{began_at}.{}@{}>", channel.id, from.domain())
    }));
    builder.body(body).map_err(|error| error.to_string())
}

/// The subject and the body.
fn text(alert: &Alert) -> (String, String) {
    if alert.test {
        return (
            "Test of Antilia Status".into(),
            "This is a test. Alerts of Antilia Status arrive at this address.\n".into(),
        );
    }
    let incident = match &alert.subject {
        Subject::Incident(incident) => incident,
        Subject::Blind(blind) => return blind_text(alert.monitor.as_deref().unwrap_or_default(), alert.event, blind),
    };
    let monitor = alert.monitor.as_deref().filter(|_| !incident.by_hand);
    let name = one_line(monitor.unwrap_or(&incident.title), 120);
    let since = time(incident.opened_at);
    match (alert.event, monitor.is_some()) {
        (IncidentEvent::Opened, by_check) => {
            let mut body = if by_check {
                format!("{name} is down since {since}.\n")
            } else {
                format!("An incident was opened at {since}: {name}\n")
            };
            if let Some(reason) = &incident.reason {
                body.push_str(&format!("\nReason: {}\n", one_line(reason, 500)));
            }
            (format!("{}: {name}", if by_check { "Down" } else { "Incident" }), body)
        }
        (IncidentEvent::Closed, by_check) => {
            let until = incident.closed_at.unwrap_or(incident.opened_at);
            let times = format!(
                "It began at {since} and ended at {}, after {}.\n",
                time(until),
                lasted(until - incident.opened_at)
            );
            if by_check {
                (format!("Up again: {name}"), format!("{name} is up again.\n\n{times}"))
            } else {
                (
                    format!("Closed: {name}"),
                    format!("The incident was closed: {name}\n\n{times}"),
                )
            }
        }
    }
}

/// The subject and the body of an alert of `event` that tells of the monitor called `name`, which cannot be checked.
fn blind_text(name: &str, event: IncidentEvent, blind: &Blind) -> (String, String) {
    let name = one_line(name, 120);
    let since = time(blind.began_at);
    match event {
        IncidentEvent::Opened => (
            format!("Cannot be checked: {name}"),
            format!(
                "{name} cannot be checked since {since}. Nobody knows whether it works, and no other alert of it comes \
                 until that is put right.\n\nReason: {}\n",
                one_line(&blind.reason, 500)
            ),
        ),
        IncidentEvent::Closed => {
            let until = blind.ended_at.unwrap_or(blind.began_at);
            let body = format!(
                "{name} is checked again.\n\nIt could not be from {since} to {}, for {}.\n",
                time(until),
                lasted(until - blind.began_at)
            );
            (format!("Checked again: {name}"), body)
        }
    }
}

/// `1 d 2 h`, `2 h 5 min` or `5 min`.
fn lasted(millis: i64) -> String {
    let minutes = millis.max(0) / 60_000;
    match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        (0, 0, 0) => "less than a minute".into(),
        (0, 0, minutes) => format!("{minutes} min"),
        (0, hours, minutes) => format!("{hours} h {minutes} min"),
        (days, hours, _) => format!("{days} d {hours} h"),
    }
}

/// Says that a program wrote the email, so that no mailbox answers that its owner is on holiday (RFC 3834).
#[derive(Clone)]
struct AutoSubmitted;

impl Header for AutoSubmitted {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str("Auto-Submitted")
    }

    fn parse(_: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self)
    }

    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), "auto-generated".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::ChannelKind;
    use crate::incidents::Incident;

    fn alert(event: IncidentEvent) -> Alert {
        Alert {
            event,
            subject: Subject::Incident(Incident {
                id: 7,
                monitor_id: Some(1),
                title: "The shop has a problem".into(),
                reason: Some("The answer was 500.".into()),
                by_hand: false,
                public: false,
                opened_at: 1_798_293_900_000,
                closed_at: Some(1_798_293_900_000 + 125 * 60_000),
            }),
            monitor: Some("Shop".into()),
            test: false,
            link: Some("https://status.example.com/admin/incidents/7".into()),
        }
    }

    fn written(alert: &Alert) -> String {
        let server = MailServer {
            from: "status@example.com".into(),
            ..MailServer::default()
        };
        let channel = Channel {
            id: 3,
            kind: ChannelKind::Email,
            name: "Ana".into(),
            target: "ana@example.com".into(),
            secret: None,
            enabled: true,
        };
        String::from_utf8(message(&server, &channel, alert).unwrap().formatted()).unwrap()
    }

    #[test]
    fn an_email_tells_what_is_down_and_why() {
        let (subject, body) = text(&alert(IncidentEvent::Opened));
        assert_eq!(subject, "Down: Shop");
        assert_eq!(
            body,
            "Shop is down since 2026-12-26 14:05 UTC.\n\nReason: The answer was 500.\n"
        );
    }

    #[test]
    fn an_email_tells_how_long_it_lasted() {
        let (subject, body) = text(&alert(IncidentEvent::Closed));
        assert_eq!(subject, "Up again: Shop");
        assert_eq!(
            body,
            "Shop is up again.\n\nIt began at 2026-12-26 14:05 UTC and ended at 2026-12-26 16:10 UTC, after 2 h 5 min.\n"
        );
    }

    #[test]
    fn an_incident_opened_by_hand_goes_by_its_title() {
        let mut alert = alert(IncidentEvent::Opened);
        if let Subject::Incident(incident) = &mut alert.subject {
            incident.by_hand = true;
        }
        assert_eq!(text(&alert).0, "Incident: The shop has a problem");
        assert!(
            text(&alert)
                .1
                .starts_with("An incident was opened at 2026-12-26 14:05 UTC: The shop")
        );
    }

    #[test]
    fn an_email_tells_that_a_monitor_cannot_be_checked_and_is_again() {
        let blind = |event| Alert {
            subject: Subject::Blind(Blind {
                id: 7,
                monitor_id: 1,
                reason: "The plugin “ping” is not there.".into(),
                began_at: 1_798_293_900_000,
                ended_at: Some(1_798_293_900_000 + 125 * 60_000),
            }),
            ..alert(event)
        };
        let (subject, body) = text(&blind(IncidentEvent::Opened));
        assert_eq!(subject, "Cannot be checked: Shop");
        assert!(
            body.starts_with("Shop cannot be checked since 2026-12-26 14:05 UTC."),
            "{body}"
        );
        assert!(
            body.ends_with("\n\nReason: The plugin “ping” is not there.\n"),
            "{body}"
        );
        let (subject, body) = text(&blind(IncidentEvent::Closed));
        assert_eq!(subject, "Checked again: Shop");
        assert!(body.ends_with("2026-12-26 16:10 UTC, for 2 h 5 min.\n"), "{body}");
        // Another id than the incident of the same number has.
        let email = written(&blind(IncidentEvent::Opened));
        assert!(
            email.contains("Message-ID: <blind-opened.7.1798293900000.3@example.com>"),
            "{email}"
        );
    }

    #[test]
    fn an_email_has_the_link_on_a_line_of_its_own() {
        let mut alert = alert(IncidentEvent::Opened);
        let link = "https://status.example.com/admin/incidents/7";
        assert!(written(&alert).lines().any(|line| line == link));
        alert.link = None;
        assert!(!written(&alert).contains("/admin/incidents/"));
    }

    #[test]
    fn a_name_adds_no_header() {
        let mut alert = alert(IncidentEvent::Opened);
        alert.monitor = Some("Shop\r\nBcc: eve@example.com".into());
        let email = written(&alert);
        assert!(!email.contains("\r\nBcc:"), "{email}");
        assert!(
            email.contains("Subject: Down: Shop Bcc: eve@example.com\r\n"),
            "{email}"
        );
    }

    #[test]
    fn each_attempt_has_the_same_id_and_each_event_its_own() {
        let id = |event| {
            let email = written(&alert(event));
            let line = email.lines().find(|line| line.starts_with("Message-ID:"));
            line.unwrap().to_owned()
        };
        assert_eq!(
            id(IncidentEvent::Opened),
            "Message-ID: <opened.7.1798293900000.3@example.com>"
        );
        assert_ne!(id(IncidentEvent::Opened), id(IncidentEvent::Closed));
        assert!(written(&alert(IncidentEvent::Opened)).contains("Auto-Submitted: auto-generated\r\n"));
    }

    #[test]
    fn a_long_text_is_cut_and_put_in_one_line() {
        assert_eq!(one_line(" a\r\n\tb  c ", 10), "a b c");
        assert_eq!(one_line("ñandú", 3), "ñan…");
    }

    #[test]
    fn a_time_span_is_told_in_two_units() {
        assert_eq!(lasted(59_999), "less than a minute");
        assert_eq!(lasted(5 * 60_000), "5 min");
        assert_eq!(lasted(26 * 3_600_000), "1 d 2 h");
        assert_eq!(lasted(-1), "less than a minute");
    }

    #[test]
    fn a_server_name_has_no_port_nor_scheme() {
        assert_eq!(server_name(" mail.example.com ").unwrap(), "mail.example.com");
        assert_eq!(server_name("::1").unwrap(), "::1");
        assert_eq!(server_name("[::1]").unwrap(), "::1");
        for wrong in ["", "mail.example.com:25", "smtp://mail.example.com", "a b"] {
            assert!(server_name(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn an_email_address_is_whole() {
        assert!(address(" ana@example.com ").is_ok());
        for wrong in [
            "",
            "ana",
            "ana@",
            "ana@example.com, eve@example.com",
            "ana@example.com\r\nx",
        ] {
            assert!(address(wrong).is_err(), "{wrong}");
        }
        assert!(address(&format!("{}@example.com", "a".repeat(300))).is_err());
    }

    #[test]
    fn the_settings_are_written_without_the_password() {
        let server = MailServer {
            password: Some("secret".into()),
            ..MailServer::default()
        };
        assert!(!serde_json::to_string(&server).unwrap().contains("secret"));
        assert_eq!(
            without_password("550 secret".into(), &server),
            "The mail server refused the email."
        );
    }
}
