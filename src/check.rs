//! One check of a monitor: what it asked, and what came back.
//!
//! A check trusts nothing it is answered. It has one time limit for all it does; it reads the answer's body only to
//! look for a text, and only its first [`BODY_LIMIT`] bytes; and it follows few redirects, each to an address
//! [judged](crate::net) anew, since the site asked decides where they lead.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper::header::{ACCEPT, ACCEPT_ENCODING, CONNECTION, HOST, LOCATION, USER_AGENT};
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{CertificateError, ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use url::{Host, Position, Url};

use crate::monitor::{Kind, Monitor, Statuses, port_address, web_address};
use crate::net;

/// The most bytes of an answer that are searched for the monitor's text.
pub const BODY_LIMIT: usize = 1024 * 1024;

/// The most bytes of an answer's head.
const HEAD_LIMIT: usize = 64 * 1024;

/// The most redirects that are followed.
const REDIRECTS: usize = 5;

/// What a check found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Why it failed, for the administrator; `None` when all was well.
    pub failure: Option<String>,
    /// How long a check that was well took.
    pub millis: Option<u32>,
    /// The status of the last answer.
    pub status: Option<u16>,
    /// When the first of the certificates seen expires, in milliseconds since the Unix epoch.
    pub cert_expires_at: Option<i64>,
}

/// Makes the checks. Clones share the certificates trusted.
#[derive(Clone)]
pub struct Checker {
    tls: TlsConnector,
}

impl Checker {
    /// A checker that trusts the certificates this machine does.
    pub fn new() -> Self {
        let mut roots = RootCertStore::empty();
        let found = rustls_native_certs::load_native_certs();
        roots.add_parsable_certificates(found.certs);
        if roots.is_empty() {
            tracing::warn!(errors = ?found.errors, "this machine trusts no certificate: every check over HTTPS will fail");
        }
        Self::with_roots(roots)
    }

    /// A checker that trusts the certificates `roots` signed.
    pub fn with_roots(roots: RootCertStore) -> Self {
        let mut config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("ring has the default versions of TLS")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Self {
            tls: Arc::new(config).into(),
        }
    }

    /// Checks `monitor` once, within its time limit.
    pub async fn check(&self, monitor: &Monitor) -> Outcome {
        let mut outcome = Outcome::default();
        let limit = Duration::from_secs(monitor.timeout_s.into());
        let started = Instant::now();
        let result = timeout(limit, async {
            match monitor.kind {
                Kind::Http => self.http(monitor, limit, &mut outcome).await,
                Kind::Tcp => {
                    let (host, port) = port_address(&monitor.address).map_err(|error| error.to_string())?;
                    net::connect(&host, port, monitor.allow_private, limit).await.map(drop)
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err(format!("No answer within {} s.", monitor.timeout_s)));
        match result {
            Ok(()) => outcome.millis = Some(u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX)),
            Err(failure) => outcome.failure = Some(failure),
        }
        outcome
    }

    async fn http(&self, monitor: &Monitor, limit: Duration, outcome: &mut Outcome) -> Result<(), String> {
        let mut url = web_address(&monitor.address).map_err(|error| error.to_string())?;
        let statuses = Statuses::parse(&monitor.statuses).map_err(|error| error.to_string())?;
        let own_host = url.host().map(|host| host.to_owned());

        for _ in 0..=REDIRECTS {
            // The administrator vouched for the host they wrote, not for those it redirects to.
            let allow_private = monitor.allow_private && url.host().map(|host| host.to_owned()) == own_host;
            // Aborts the connection's task when the check ends, however it does.
            let mut driver = JoinSet::new();
            let answer = self.request(&url, allow_private, limit, &mut driver, outcome).await?;
            let status = answer.status().as_u16();
            outcome.status = Some(status);

            if statuses.contains(status) {
                return match monitor.contains.as_str() {
                    "" => Ok(()),
                    text => find(answer.into_body(), text.as_bytes()).await,
                };
            }
            let location = answer.headers().get(LOCATION).and_then(|value| value.to_str().ok());
            url = match (status, location) {
                (301 | 302 | 303 | 307 | 308, Some(location)) => redirected(&url, location)?,
                _ => return Err(format!("The status of the answer was {status}.")),
            };
        }
        Err(format!("It redirected more than {REDIRECTS} times."))
    }

    /// Asks `url`, on a connection of its own that `driver` runs.
    async fn request(
        &self,
        url: &Url,
        allow_private: bool,
        limit: Duration,
        driver: &mut JoinSet<()>,
        outcome: &mut Outcome,
    ) -> Result<Response<Incoming>, String> {
        let (Some(host), Some(port)) = (url.host().map(|host| host.to_owned()), url.port_or_known_default()) else {
            return Err("The address has no host.".into());
        };
        let tcp = net::connect(&host, port, allow_private, limit).await?;
        let stream: Box<dyn Stream> = if url.scheme() == "https" {
            let name = match &host {
                Host::Domain(name) => {
                    ServerName::try_from(name.clone()).map_err(|_| format!("{name} is no name of a server."))?
                }
                Host::Ipv4(ip) => ServerName::from(std::net::IpAddr::from(*ip)),
                Host::Ipv6(ip) => ServerName::from(std::net::IpAddr::from(*ip)),
            };
            let tls = self.tls.connect(name, tcp).await.map_err(|error| tls_failure(&host, &error))?;
            let expires = tls.get_ref().1.peer_certificates().and_then(|chain| expiry(chain.first()?));
            outcome.cert_expires_at = [outcome.cert_expires_at, expires].into_iter().flatten().min();
            Box::new(tls)
        } else {
            Box::new(tcp)
        };

        let broken = |_| format!("{host} closed the connection, or answered something that is not HTTP.");
        let (mut sender, connection) = http1::Builder::new()
            .max_buf_size(HEAD_LIMIT)
            .handshake(TokioIo::new(stream))
            .await
            .map_err(broken)?;
        driver.spawn(async move {
            // Its error reaches the request, or the body.
            let _ = connection.await;
        });
        let request = Request::get(&url[Position::BeforePath..Position::AfterQuery])
            .header(HOST, &url[Position::BeforeHost..Position::AfterPort])
            .header(USER_AGENT, concat!("AntiliaStatus/", env!("CARGO_PKG_VERSION")))
            .header(ACCEPT, "*/*")
            .header(ACCEPT_ENCODING, "identity")
            .header(CONNECTION, "close")
            .body(Empty::<Bytes>::new())
            .map_err(|_| "The address cannot be asked over HTTP.".to_owned())?;
        sender.send_request(request).await.map_err(broken)
    }
}

impl Default for Checker {
    fn default() -> Self {
        Self::new()
    }
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Where a redirect from `url` leads. Its messages leave the address out, which may hold a secret.
fn redirected(url: &Url, location: &str) -> Result<Url, String> {
    let mut next = url
        .join(location)
        .map_err(|_| "It redirected to an address that cannot be read.".to_owned())?;
    if !matches!(next.scheme(), "http" | "https") {
        return Err("It redirected to an address that is not of the web.".into());
    }
    // Neither fails on an address with a host, which those of the web have.
    let _ = next.set_username("");
    let _ = next.set_password(None);
    Ok(next)
}

/// Whether the first [`BODY_LIMIT`] bytes of `body` hold `text`; it reads no further than the text.
async fn find(mut body: Incoming, text: &[u8]) -> Result<(), String> {
    let mut read = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| "The answer broke off.".to_owned())?;
        let Ok(data) = frame.into_data() else { continue };
        // The text may have started in what was read before.
        let from = read.len().saturating_sub(text.len() - 1);
        read.extend_from_slice(&data[..data.len().min(BODY_LIMIT - read.len())]);
        if read[from..].windows(text.len()).any(|window| window == text) {
            return Ok(());
        }
        if read.len() == BODY_LIMIT {
            return Err("The first MiB of the answer does not hold the text.".into());
        }
    }
    Err("The answer does not hold the text.".into())
}

/// When a certificate expires, in milliseconds since the Unix epoch.
fn expiry(certificate: &[u8]) -> Option<i64> {
    let (_, certificate) = x509_parser::parse_x509_certificate(certificate).ok()?;
    certificate.validity().not_after.timestamp().checked_mul(1000)
}

fn tls_failure(host: &Host, error: &std::io::Error) -> String {
    let error = error.get_ref().and_then(|error| error.downcast_ref::<rustls::Error>());
    let Some(rustls::Error::InvalidCertificate(reason)) = error else {
        return format!("No secure connection could be made to {host}.");
    };
    match reason {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            format!("The certificate of {host} has expired.")
        }
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            format!("The certificate of {host} is not valid yet.")
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            format!("The certificate is not for {host}.")
        }
        CertificateError::UnknownIssuer => format!("The certificate of {host} is from an issuer not trusted here."),
        _ => format!("The certificate of {host} is not valid."),
    }
}
