//! The HTTP check, and the one HTTP client of the program, which the webhooks use too. Issue #1.
//!
//! The server asked is not trusted: the head of its answer is bounded, its body is read only to look for a text and only
//! its first [`BODY_LIMIT`] bytes, and each redirect is a connection of its own through [`Policy::connect`], since the
//! server decides where it leads. A reason names a host at most, for a path or a query may hold a secret.

use std::net::IpAddr;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bails::BoxFuture;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper::header::{
    ACCEPT, ACCEPT_ENCODING, CONNECTION, CONTENT_ENCODING, HOST, HeaderMap, HeaderValue, LOCATION, USER_AGENT,
};
use hyper::{Method, Request, Response, Uri};
use hyper_util::rt::TokioIo;
use rustls::client::Resumption;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use url::{Host, Position, Url};

use crate::checks::reach::Policy;
use crate::checks::{CheckResult, certificate, tls_provider};
use crate::monitor::Unreadable;
use crate::plugins::settings::{Setting, Settings};
use crate::plugins::{About, Asked, Expires, Outcome, Plugin, Results, Starts, Wrong};

/// The most bytes of an answer that are searched for the monitor's text.
pub const BODY_LIMIT: usize = 1024 * 1024;

/// The most bytes of an answer's head.
const HEAD_LIMIT: usize = 64 * 1024;

/// The most redirects that are followed, whatever a monitor says.
const REDIRECTS: i64 = 20;

/// The longest name of a host a redirect may lead to, as DNS has it: the name ends up in a reason.
const HOST_LIMIT: usize = 253;

/// The plugin of a web address.
pub struct Http(About);

impl Default for Http {
    fn default() -> Self {
        Self(About {
            id: "http".into(),
            name: "Web address".into(),
            results: Results::Asked,
            settings: vec![
                Setting::text("address", "Address", 2000)
                    .required()
                    .example("https://example.com")
                    .read_by(|text| web_address(text).map(drop)),
                Setting::choice("method", "Method", &[("GET", "GET"), ("HEAD", "HEAD")])
                    .help("HEAD asks for no content, so no text can be looked for in it."),
                Setting::text("statuses", "Good statuses", 200)
                    .required()
                    .starts("200-299")
                    .help("Numbers and ranges, as 200-299, 401.")
                    .read_by(|text| Statuses::parse(text).map(drop)),
                Setting::text("contains", "Text the answer must hold", 500)
                    .help("Leave it empty when any content will do."),
                Setting::number("redirects", "Redirects followed, at most", 0, 10, 5),
                Setting::number(
                    "cert_days",
                    "Warn when the certificate has fewer days left than",
                    0,
                    365,
                    14,
                )
                .help("With 0, only once it has expired."),
            ],
            starts: Starts::ASKED,
            expires: Some(Expires {
                what: "certificate".into(),
                days: "cert_days".into(),
            }),
        })
    }
}

impl Plugin for Http {
    fn about(&self) -> &About {
        &self.0
    }

    /// The query is left out, for it may hold a secret.
    fn address(&self, settings: &Settings) -> String {
        let address = settings.text("address");
        let Ok(mut url) = Url::parse(address) else {
            return address.to_owned();
        };
        if url.query().is_some() {
            url.set_query(Some("…"));
        }
        url.as_str().replace("%E2%80%A6", "…")
    }

    fn judge(&self, settings: &Settings) -> Result<(), Wrong> {
        if settings.text("method") == "HEAD" && !settings.text("contains").is_empty() {
            return Err(Wrong {
                setting: "contains".into(),
                text: "A HEAD request gets no content: choose GET to look for a text.".into(),
            });
        }
        Ok(())
    }

    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome> {
        Box::pin(async move { Outcome::Found(check(asked).await) })
    }
}

async fn check(asked: Asked<'_>) -> CheckResult {
    let started = Instant::now();
    let mut seen = Seen::default();
    let mut result = match ask(asked, &mut seen).await {
        Ok(()) => {
            let millis = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
            CheckResult::up(asked.checked_at, millis)
        }
        Err(reason) => CheckResult::down(asked.checked_at, reason),
    };
    result.status = seen.status;
    result.expires_at = seen.cert_expires_at;
    result
}

/// What a check saw, also of one that failed.
#[derive(Default)]
struct Seen {
    /// The status of the last answer.
    status: Option<u16>,
    /// When the first of the certificates seen ends.
    cert_expires_at: Option<i64>,
}

impl Seen {
    fn certificate_ends(&mut self, at: Option<i64>) {
        self.cert_expires_at = [self.cert_expires_at, at].into_iter().flatten().min();
    }
}

/// Asks the monitor's address, and those it redirects to, until an answer is good.
async fn ask(asked: Asked<'_>, seen: &mut Seen) -> Result<(), String> {
    let settings = asked.settings;
    let contains = settings.text("contains");
    let mut url = web_address(settings.text("address")).map_err(|error| error.to_string())?;
    let statuses = Statuses::parse(settings.text("statuses")).map_err(|error| error.to_string())?;
    let method = match settings.text("method") {
        "GET" => Method::GET,
        "HEAD" if contains.is_empty() => Method::HEAD,
        "HEAD" => return Err("An answer to HEAD has no text to look for: the method must be GET.".into()),
        _ => return Err("The method must be GET or HEAD.".into()),
    };
    let limit = asked.limit();
    let redirects = settings.number("redirects").clamp(0, REDIRECTS);

    let mut followed = 0;
    loop {
        let mut request = Request::new(Full::default());
        *request.method_mut() = method.clone();
        request.headers_mut().insert(ACCEPT, HeaderValue::from_static("*/*"));
        // The text is looked for in the bytes as they come.
        let identity = HeaderValue::from_static("identity");
        request.headers_mut().insert(ACCEPT_ENCODING, identity);

        let answer = match asked.net.request(&url, request, limit).await {
            Ok(answer) => answer,
            Err(failure) => {
                seen.certificate_ends(failure.cert_expires_at);
                return Err(failure.reason);
            }
        };
        seen.certificate_ends(answer.cert_expires_at);
        let status = answer.response.status().as_u16();
        seen.status = Some(status);

        if statuses.contains(status) {
            return answer.holds(contains).await;
        }
        let location = answer.response.headers().get(LOCATION);
        let (301 | 302 | 303 | 307 | 308, Some(location)) = (status, location) else {
            return Err(format!("The status of the answer was {status}."));
        };
        if redirects == 0 {
            return Err(format!(
                "The status of the answer was {status}, a redirect, and none is followed."
            ));
        }
        if followed == redirects {
            let times = if redirects == 1 {
                "once"
            } else {
                &format!("{redirects} times")
            };
            return Err(format!("It redirected more than {times}."));
        }
        url = redirected(&url, location)?;
        followed += 1;
    }
}

/// Reads the address of an HTTP monitor.
pub fn web_address(text: &str) -> Result<Url, Unreadable> {
    let url = Url::parse(text.trim()).map_err(|_| Unreadable("Write the whole address, as https://example.com."))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Unreadable("The address starts with https:// or http://."));
    }
    if url.host().is_none() {
        return Err(Unreadable("Write the whole address, as https://example.com."));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Unreadable("Leave the user and the password out of the address."));
    }
    Ok(url)
}

/// The HTTP statuses a monitor takes as a good answer: `200-299, 401`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statuses(Vec<RangeInclusive<u16>>);

impl Statuses {
    pub fn parse(text: &str) -> Result<Self, Unreadable> {
        let wrong = Unreadable("Write statuses from 100 to 599, as 200-299, 401.");
        let status = |text: &str| match text.trim().parse::<u16>() {
            Ok(status) if (100..=599).contains(&status) => Ok(status),
            _ => Err(wrong),
        };
        text.split(',')
            .map(|part| {
                let (first, last) = part.split_once('-').unwrap_or((part, part));
                let (first, last) = (status(first)?, status(last)?);
                if first <= last { Ok(first..=last) } else { Err(wrong) }
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn contains(&self, status: u16) -> bool {
        self.0.iter().any(|range| range.contains(&status))
    }
}

/// Where a redirect from `url` leads.
fn redirected(url: &Url, location: &HeaderValue) -> Result<Url, String> {
    let next = std::str::from_utf8(location.as_bytes())
        .ok()
        .and_then(|location| url.join(location).ok());
    let Some(mut next) = next else {
        return Err("It redirected to an address that cannot be read.".into());
    };
    if !matches!(next.scheme(), "http" | "https") {
        return Err("It redirected to an address that does not start with https:// or http://.".into());
    }
    if next.host_str().is_none_or(|host| host.len() > HOST_LIMIT) {
        return Err("It redirected to an address that cannot be read.".into());
    }
    // Neither fails on an address with a host.
    let _ = next.set_username("");
    let _ = next.set_password(None);
    Ok(next)
}

/// How the program makes a connection secure. Clones share it; make it once, for the roots are read from the disk.
#[derive(Clone, Debug)]
pub struct Tls(Arc<ClientConfig>);

impl Default for Tls {
    /// Trusts the certificates this machine does.
    fn default() -> Self {
        let mut roots = RootCertStore::empty();
        let found = rustls_native_certs::load_native_certs();
        roots.add_parsable_certificates(found.certs);
        if roots.is_empty() {
            tracing::warn!(errors = ?found.errors, "this machine trusts no certificate: every check over HTTPS will fail");
        }
        Self::with_roots(roots)
    }
}

impl Tls {
    /// Trusts the certificates `roots` signed.
    pub fn with_roots(roots: RootCertStore) -> Self {
        let mut config = ClientConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .expect("ring has the default versions of TLS")
            .with_root_certificates(roots)
            .with_no_client_auth();
        // A resumed session shows the certificate of the first one and does not judge it again: a check would miss that
        // it ended, or that it was renewed.
        config.resumption = Resumption::disabled();
        Self(Arc::new(config))
    }

    /// Makes `tcp`, a connection to `host`, secure, to speak one of `protocols` over it; none names none to the server.
    async fn connect(
        &self,
        host: &Host,
        tcp: TcpStream,
        protocols: Vec<Vec<u8>>,
    ) -> Result<TlsStream<TcpStream>, Failure> {
        let name = match host {
            Host::Domain(name) => {
                ServerName::try_from(name.clone()).map_err(|_| format!("{host} is not the name of a server."))?
            }
            Host::Ipv4(ip) => ServerName::from(IpAddr::from(*ip)),
            Host::Ipv6(ip) => ServerName::from(IpAddr::from(*ip)),
        };
        TlsConnector::from(self.0.clone())
            .with_alpn(protocols)
            .connect(name, tcp)
            .await
            .map_err(|error| Failure {
                reason: certificate::reason(&host.to_string(), &error),
                cert_expires_at: certificate::refused_expires_at(&error),
            })
    }
}

/// Why a request got no answer. It turns into its reason, for a caller that wants no more.
#[derive(Debug)]
pub(crate) struct Failure {
    /// In plain words, for the administrator. It names the host at most.
    pub(crate) reason: String,
    /// When the certificate that was refused ended, if that is why.
    pub(crate) cert_expires_at: Option<i64>,
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self {
            reason,
            cert_expires_at: None,
        }
    }
}

impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        failure.reason
    }
}

/// The answer to one request, whose body is not read yet. Dropping it closes its connection.
pub(crate) struct Answer {
    pub(crate) response: Response<Incoming>,
    /// When the server's certificate ends.
    pub(crate) cert_expires_at: Option<i64>,
    /// Runs the connection, and aborts it when dropped.
    _connection: JoinSet<()>,
}

/// Sends `request` to `url`, on a connection of its own, and follows no redirect. It fills in the request's address and
/// the headers `Host`, `User-Agent` and `Connection`; the method, the body and other headers are the caller's. `limit`
/// bounds the connecting alone: the caller bounds the whole.
pub(crate) async fn exchange(
    policy: &Policy,
    tls: &Tls,
    url: &Url,
    mut request: Request<Full<Bytes>>,
    limit: Duration,
) -> Result<Answer, Failure> {
    let (Some(host), Some(port)) = (url.host().map(|host| host.to_owned()), url.port_or_known_default()) else {
        return Err("The address has no host.".to_owned().into());
    };
    let unusable = || Failure::from("The address cannot be asked over HTTP.".to_owned());
    let target: Uri = url[Position::BeforePath..Position::AfterQuery]
        .parse()
        .map_err(|_| unusable())?;
    let authority = HeaderValue::from_str(&url[Position::BeforeHost..Position::AfterPort]).map_err(|_| unusable())?;
    *request.uri_mut() = target;
    let headers = request.headers_mut();
    headers.insert(HOST, authority);
    let agent = HeaderValue::from_static(concat!("AntiliaStatus/", env!("CARGO_PKG_VERSION")));
    headers.insert(USER_AGENT, agent);
    headers.insert(CONNECTION, HeaderValue::from_static("close"));

    let secure = (url.scheme() == "https").then(|| (tls, vec![b"http/1.1".to_vec()]));
    let Opened {
        stream,
        cert_expires_at,
    } = open(policy, secure, &host, port, limit).await?;

    let broken = |error: hyper::Error| broken(&host, &error);
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(HEAD_LIMIT)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(broken)?;
    let mut running = JoinSet::new();
    running.spawn(async move {
        // Its error reaches the request, or the body.
        let _ = connection.await;
    });
    let response = sender.send_request(request).await.map_err(broken)?;
    Ok(Answer {
        response,
        cert_expires_at,
        _connection: running,
    })
}

/// A connection, secure or not.
pub(crate) struct Opened {
    pub(crate) stream: Box<dyn Stream>,
    /// When the server's certificate ends.
    pub(crate) cert_expires_at: Option<i64>,
}

/// Connects to `host`, if `policy` allows its address, and makes the connection secure if it is to be `secure`, to speak
/// one of those protocols. `limit` bounds the connecting alone: the caller bounds the whole.
pub(crate) async fn open(
    policy: &Policy,
    secure: Option<(&Tls, Vec<Vec<u8>>)>,
    host: &Host,
    port: u16,
    limit: Duration,
) -> Result<Opened, Failure> {
    let tcp = policy.connect(host, port, limit).await?;
    let Some((tls, protocols)) = secure else {
        return Ok(Opened {
            stream: Box::new(tcp),
            cert_expires_at: None,
        });
    };
    let stream = tls.connect(host, tcp, protocols).await?;
    let chain = stream.get_ref().1.peer_certificates();
    let cert_expires_at = chain.and_then(|chain| certificate::expires_at(chain.first()?));
    Ok(Opened {
        stream: Box::new(stream),
        cert_expires_at,
    })
}

pub(crate) trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Why `host` gave no answer once connected.
fn broken(host: &Host, error: &hyper::Error) -> String {
    if error.is_parse_too_large() {
        format!("The answer of {host} has headers that are too large.")
    } else if error.is_parse() {
        format!("{host} answered something that is not HTTP.")
    } else {
        format!("{host} closed the connection without an answer.")
    }
}

impl Answer {
    /// Whether the first [`BODY_LIMIT`] bytes of the body hold `text`, byte for byte in UTF-8; an empty text is not
    /// looked for. It reads no further than the text.
    async fn holds(mut self, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        let compressed = is_compressed(self.response.headers());
        let mut search = Search::new(text.as_bytes());
        while let Some(frame) = self.response.body_mut().frame().await {
            let frame = frame.map_err(|_| "The answer broke off before its end.")?;
            let Ok(data) = frame.into_data() else { continue };
            if search.finds_in(&data) {
                return Ok(());
            }
            if search.is_over() {
                break;
            }
        }
        Err(match (compressed, search.is_over()) {
            (true, _) => "The answer came compressed, though it was asked not to: its text cannot be searched.".into(),
            (false, true) => "The first MiB of the answer does not hold the text.".into(),
            (false, false) => "The answer does not hold the text.".into(),
        })
    }
}

fn is_compressed(headers: &HeaderMap) -> bool {
    headers
        .get_all(CONTENT_ENCODING)
        .iter()
        .any(|coding| !coding.as_bytes().eq_ignore_ascii_case(b"identity"))
}

/// Looks for a text in bytes that come in pieces, keeping only the end of what it has seen.
struct Search<'a> {
    text: &'a [u8],
    /// The last bytes seen, in which the text may have started.
    tail: Vec<u8>,
    seen: usize,
}

impl<'a> Search<'a> {
    /// A search for `text`, which is not empty.
    fn new(text: &'a [u8]) -> Self {
        Self {
            text,
            tail: Vec::new(),
            seen: 0,
        }
    }

    /// Whether the text ends in `piece`, the next one.
    fn finds_in(&mut self, piece: &[u8]) -> bool {
        let piece = &piece[..piece.len().min(BODY_LIMIT - self.seen)];
        self.seen += piece.len();
        self.tail.extend_from_slice(piece);
        let found = self.tail.windows(self.text.len()).any(|window| window == self.text);
        let done = self.tail.len().saturating_sub(self.text.len() - 1);
        self.tail.drain(..done);
        found
    }

    /// Whether it saw all it may.
    fn is_over(&self) -> bool {
        self.seen == BODY_LIMIT
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use rcgen::{CertificateParams, KeyPair, date_time_ymd};
    use rustls::pki_types::PrivatePkcs8KeyDer;
    use rustls::{HandshakeKind, ServerConfig};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tokio_rustls::TlsAcceptor;

    use super::*;
    use crate::checks::Checker;
    use crate::monitor::Monitor;
    use crate::plugins::Net;

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nall is well";

    /// A checker that may reach this machine, and trusts no certificate.
    fn checker() -> Checker {
        Checker {
            policy: Policy::allowing("127.0.0.0/8").unwrap(),
            tls: Tls::with_roots(RootCertStore::empty()),
            ..Checker::default()
        }
    }

    fn monitor(address: impl Into<String>) -> Monitor {
        let mut monitor = Monitor::new(Http::default().about());
        monitor.settings.set("address", address.into().as_str());
        monitor
    }

    /// What the plugin finds, also with settings that the program would not let through.
    async fn ask_of(checker: &Checker, monitor: &Monitor) -> CheckResult {
        check(Asked {
            settings: &monitor.settings,
            checked_at: 7,
            timeout_s: monitor.timeout_s,
            net: Net::new(&checker.policy, &checker.tls),
        })
        .await
    }

    /// Reads the head of a request.
    async fn head(stream: &mut (impl AsyncRead + Unpin)) -> String {
        let mut read = Vec::new();
        while !read.ends_with(b"\r\n\r\n") {
            match stream.read_u8().await {
                Ok(byte) => read.push(byte),
                Err(_) => break,
            }
        }
        String::from_utf8(read).unwrap()
    }

    /// A server that gives each of `answers` to a connection of its own, in turn, and then tells what it was asked.
    async fn serve<A: AsRef<[u8]> + Send + 'static>(answers: Vec<A>) -> (SocketAddr, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut asked = Vec::new();
            for answer in answers {
                let (mut stream, _) = listener.accept().await.unwrap();
                asked.push(head(&mut stream).await);
                // The client may close before it has read all.
                let _ = stream.write_all(answer.as_ref()).await;
                let _ = stream.shutdown().await;
            }
            asked
        });
        (address, task)
    }

    /// What a check of a server that gives `answer` finds, once `change` was made to the monitor.
    async fn check_of(answer: impl Into<Vec<u8>>, change: impl FnOnce(&mut Monitor)) -> CheckResult {
        let (address, _task) = serve(vec![answer.into()]).await;
        let mut monitor = monitor(format!("http://{address}/"));
        change(&mut monitor);
        ask_of(&checker(), &monitor).await
    }

    fn reason(result: &CheckResult) -> &str {
        assert!(!result.up, "{result:?}");
        assert_eq!(result.millis, None);
        result.reason.as_deref().unwrap()
    }

    fn redirect(to: &str) -> String {
        format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n")
    }

    #[tokio::test]
    async fn a_good_answer_is_up() {
        let (address, task) = serve(vec![OK]).await;
        let result = ask_of(&checker(), &monitor(format!("http://{address}/health?x=1#top"))).await;
        assert!(result.up, "{result:?}");
        assert!(result.millis.is_some());
        assert_eq!(
            (result.status, result.reason, result.expires_at),
            (Some(200), None, None)
        );

        let asked = task.await.unwrap().remove(0).to_lowercase();
        assert!(asked.starts_with("get /health?x=1 http/1.1\r\n"), "{asked}");
        assert!(asked.contains(&format!("\r\nhost: {address}\r\n")), "{asked}");
        assert!(asked.contains("\r\nuser-agent: antiliastatus/"), "{asked}");
        assert!(asked.contains("\r\nconnection: close\r\n"), "{asked}");
    }

    #[tokio::test]
    async fn the_status_decides() {
        let unwell = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n";
        let result = check_of(unwell, |_| {}).await;
        assert_eq!(reason(&result), "The status of the answer was 503.");
        assert_eq!(result.status, Some(503));
        let result = check_of(unwell, |monitor| monitor.settings.set("statuses", "200, 500-503")).await;
        assert!(result.up, "{result:?}");
    }

    #[tokio::test]
    async fn the_text_is_looked_for() {
        assert!(
            check_of(OK, |monitor| monitor.settings.set("contains", "is well"))
                .await
                .up
        );
        let result = check_of(OK, |monitor| monitor.settings.set("contains", "is ill")).await;
        assert_eq!(reason(&result), "The answer does not hold the text.");
        assert_eq!(result.status, Some(200));

        let compressed = "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 2\r\n\r\n\x1f\x01";
        let result = check_of(compressed, |monitor| monitor.settings.set("contains", "well")).await;
        assert!(reason(&result).starts_with("The answer came compressed"), "{result:?}");

        let cut = "HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nall is";
        let result = check_of(cut, |monitor| monitor.settings.set("contains", "well")).await;
        assert_eq!(reason(&result), "The answer broke off before its end.");
    }

    #[tokio::test]
    async fn only_the_first_mebibyte_is_searched() {
        let answer = |before: usize| format!("HTTP/1.1 200 OK\r\n\r\n{}well{}", "-".repeat(before), "-".repeat(99));
        let result = check_of(answer(BODY_LIMIT - 4), |monitor| {
            monitor.settings.set("contains", "well")
        })
        .await;
        assert!(result.up, "{result:?}");
        let result = check_of(answer(BODY_LIMIT - 3), |monitor| {
            monitor.settings.set("contains", "well")
        })
        .await;
        assert_eq!(reason(&result), "The first MiB of the answer does not hold the text.");
    }

    #[test]
    fn a_text_is_found_across_pieces() {
        let found = |pieces: &[&str], text: &str| {
            let mut search = Search::new(text.as_bytes());
            pieces.iter().any(|piece| search.finds_in(piece.as_bytes()))
        };
        assert!(found(&["all is w", "", "e", "ll"], "well"));
        assert!(found(&["a", "b"], "b"));
        assert!(!found(&["we", "-", "ll"], "well"));
        assert!(!found(&[], "well"));
    }

    #[tokio::test]
    async fn head_is_asked_without_a_text() {
        let (address, task) = serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n"]).await;
        let mut monitor = monitor(format!("http://{address}/"));
        monitor.settings.set("method", "HEAD");
        let result = ask_of(&checker(), &monitor).await;
        assert!(result.up, "{result:?}");
        assert!(task.await.unwrap()[0].starts_with("HEAD / HTTP/1.1\r\n"));

        monitor.settings.set("contains", "well");
        let result = ask_of(&checker(), &monitor).await;
        assert!(reason(&result).contains("must be GET"), "{result:?}");
        monitor.settings.set("method", "DELETE");
        let result = ask_of(&checker(), &monitor).await;
        assert_eq!(reason(&result), "The method must be GET or HEAD.");
    }

    #[tokio::test]
    async fn redirects_are_followed_up_to_the_monitors_number() {
        let answers = || vec![redirect("/two?a=1"), redirect("three"), OK.to_owned()];
        let (address, task) = serve(answers()).await;
        let mut monitor = monitor(format!("http://{address}/one"));
        monitor.settings.set("redirects", 2);
        let result = ask_of(&checker(), &monitor).await;
        assert!(result.up, "{result:?}");
        assert_eq!(result.status, Some(200));
        let asked = task.await.unwrap();
        assert!(asked[1].starts_with("GET /two?a=1 "), "{asked:?}");
        assert!(asked[2].starts_with("GET /three "), "{asked:?}");

        for (redirects, expected) in [
            (1, "It redirected more than once."),
            (0, "The status of the answer was 302, a redirect, and none is followed."),
        ] {
            let (address, _task) = serve(answers()).await;
            monitor
                .settings
                .set("address", format!("http://{address}/one").as_str());
            monitor.settings.set("redirects", redirects);
            let result = ask_of(&checker(), &monitor).await;
            assert_eq!(reason(&result), expected);
            assert_eq!(result.status, Some(302));
        }
    }

    #[tokio::test]
    async fn redirects_have_a_limit_of_the_programs() {
        let (address, _task) = serve(vec![redirect("/"); 30]).await;
        let mut monitor = monitor(format!("http://{address}/"));
        monitor.settings.set("redirects", i64::MAX);
        let result = ask_of(&checker(), &monitor).await;
        assert_eq!(reason(&result), "It redirected more than 20 times.");
    }

    #[tokio::test]
    async fn a_redirect_may_be_the_good_answer() {
        let result = check_of(redirect("http://10.0.0.1/"), |monitor| {
            monitor.settings.set("statuses", "302")
        })
        .await;
        assert!(result.up, "{result:?}");
    }

    #[tokio::test]
    async fn a_redirect_does_not_reach_what_the_policy_refuses() {
        for to in [
            "http://10.0.0.1/?key=secret",
            "http://169.254.169.254/latest/?key=secret",
        ] {
            let result = check_of(redirect(to), |_| {}).await;
            assert!(!reason(&result).contains("secret"), "{result:?}");
            assert!(!reason(&result).starts_with("No answer within"), "{result:?}");
            assert_eq!(result.status, Some(302));
        }
        let (address, _task) = serve(vec![OK]).await;
        let strict = Checker {
            policy: Policy::default(),
            ..checker()
        };
        assert!(!ask_of(&strict, &monitor(format!("http://{address}/"))).await.up);
    }

    #[test]
    fn a_redirect_leads_to_the_web() {
        let from = Url::parse("https://example.com/a/b?key=secret").unwrap();
        let to = |location: &str| redirected(&from, &HeaderValue::from_bytes(location.as_bytes()).unwrap());
        assert_eq!(to("c").unwrap().as_str(), "https://example.com/a/c");
        assert_eq!(to("//ana:pass@example.org/").unwrap().as_str(), "https://example.org/");
        assert_eq!(to("/ñ").unwrap().as_str(), "https://example.com/%C3%B1");
        let long = format!("http://{}/", "a.".repeat(300));
        for wrong in [
            "file:///etc/passwd",
            "ftp://example.com/",
            "javascript:alert(1)",
            "http://",
            &long,
        ] {
            let reason = to(wrong).unwrap_err();
            assert!(reason.len() < 100, "{reason}");
        }
    }

    #[tokio::test]
    async fn what_is_not_http_has_a_reason() {
        let result = check_of("SSH-2.0-OpenSSH_9.6\r\n\r\n", |_| {}).await;
        assert_eq!(reason(&result), "127.0.0.1 answered something that is not HTTP.");
        let result = check_of("", |_| {}).await;
        assert_eq!(reason(&result), "127.0.0.1 closed the connection without an answer.");
        let large = format!("HTTP/1.1 200 OK\r\nX-Large: {}\r\n\r\n", "a".repeat(2 * HEAD_LIMIT));
        let result = check_of(large, |_| {}).await;
        assert_eq!(
            reason(&result),
            "The answer of 127.0.0.1 has headers that are too large."
        );
    }

    #[tokio::test]
    async fn a_silent_server_takes_no_longer_than_the_limit() {
        // It accepts, as the system does for it, and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut monitor = monitor(format!("http://{}/?key=secret", listener.local_addr().unwrap()));
        monitor.timeout_s = 1;
        let started = Instant::now();
        let Outcome::Found(result) = checker().check(&monitor).await else {
            panic!("it was asked");
        };
        assert_eq!(reason(&result), "No answer within 1 s.");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// A server over TLS for `name` until `year`, and a checker that trusts its certificate. It tells how each of its
    /// `times` handshakes went.
    async fn secure(name: &str, year: i32, times: usize) -> (u16, Checker, JoinHandle<Vec<Option<HandshakeKind>>>) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec![name.to_owned()]).unwrap();
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(year, 1, 1);
        let certificate = params.self_signed(&key).unwrap().der().clone();
        let mut roots = RootCertStore::empty();
        roots.add(certificate.clone()).unwrap();

        let config = ServerConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], PrivatePkcs8KeyDer::from(key.serialize_der()).into())
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let mut handshakes = Vec::new();
            for _ in 0..times {
                let (stream, _) = listener.accept().await.unwrap();
                let Ok(mut stream) = acceptor.accept(stream).await else {
                    handshakes.push(None);
                    continue;
                };
                handshakes.push(stream.get_ref().1.handshake_kind());
                head(&mut stream).await;
                let _ = stream.write_all(OK.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
            handshakes
        });
        let tls = Tls::with_roots(roots);
        (port, Checker { tls, ..checker() }, task)
    }

    #[tokio::test]
    async fn a_secure_answer_tells_when_the_certificate_ends() {
        let (port, checker, task) = secure("localhost", 2090, 2).await;
        let mut monitor = monitor(format!("https://localhost:{port}/"));
        monitor.settings.set("contains", "well");
        for _ in 0..2 {
            let result = ask_of(&checker, &monitor).await;
            assert!(result.up, "{result:?}");
            assert_eq!(
                result.expires_at,
                Some(date_time_ymd(2090, 1, 1).unix_timestamp() * 1000)
            );
        }
        // Each check judges the certificate anew.
        assert_eq!(task.await.unwrap(), [Some(HandshakeKind::Full); 2]);
    }

    #[tokio::test]
    async fn a_certificate_that_is_not_good_is_down() {
        let (port, trusting, _task) = secure("localhost", 2021, 1).await;
        let result = ask_of(&trusting, &monitor(format!("https://localhost:{port}/"))).await;
        assert!(reason(&result).contains("expired"), "{result:?}");
        assert_eq!(
            result.expires_at,
            Some(date_time_ymd(2021, 1, 1).unix_timestamp() * 1000)
        );

        let (port, trusting, _task) = secure("example.com", 2090, 1).await;
        let result = ask_of(&trusting, &monitor(format!("https://localhost:{port}/"))).await;
        assert!(reason(&result).contains("localhost"), "{result:?}");
        assert_eq!((result.status, result.expires_at), (None, None));

        let (port, _, _task) = secure("localhost", 2090, 1).await;
        assert!(
            !ask_of(&checker(), &monitor(format!("https://localhost:{port}/")))
                .await
                .up
        );
    }

    #[test]
    fn statuses_are_numbers_and_ranges() {
        let statuses = Statuses::parse("200-299, 401").unwrap();
        assert!(statuses.contains(200) && statuses.contains(299) && statuses.contains(401));
        assert!(!statuses.contains(300) && !statuses.contains(400));
        for wrong in ["", "abc", "99", "600", "299-200", "200,", "200-"] {
            assert!(Statuses::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_web_address_is_whole_and_without_a_password() {
        assert!(web_address(" https://example.com/health?x=1 ").is_ok());
        for wrong in [
            "",
            "example.com",
            "ftp://example.com",
            "https://",
            "https://ana:secret@example.com",
        ] {
            assert!(web_address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_shown_address_has_no_query() {
        let settings = Settings::default().with("address", "https://example.com/health?token=secret");
        assert_eq!(Http::default().address(&settings), "https://example.com/health?…");
    }
}
