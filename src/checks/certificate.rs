//! What the certificate of an HTTPS server says, and why one is refused. Issue #3.
//!
//! A refused handshake hands over no certificate. When it was refused because the certificate has expired, the error
//! itself says when that was, and [`refused_expires_at`] reads it; refused for another reason, its end stays unknown.

use std::io;

use chrono::DateTime;
use rustls::{AlertDescription, CertificateError, Error};

const DAY: i64 = 24 * 60 * 60 * 1000;

/// When the certificate `der` ends, in milliseconds since the Unix epoch; `None` when it cannot be read.
pub fn expires_at(der: &[u8]) -> Option<i64> {
    let (_, certificate) = x509_parser::parse_x509_certificate(der).ok()?;
    certificate.validity().not_after.timestamp().checked_mul(1000)
}

/// When the certificate that `error` refused as expired ended, in milliseconds since the Unix epoch; `None` when it was
/// refused for another reason.
pub fn refused_expires_at(error: &io::Error) -> Option<i64> {
    match tls_error(error)? {
        Error::InvalidCertificate(CertificateError::ExpiredContext { not_after, .. }) => millis(not_after.as_secs()),
        _ => None,
    }
}

/// The whole days from `now` until a certificate ends at `expires_at`, both in milliseconds since the Unix epoch:
/// `0` in its last day, less once it has ended.
pub fn days_left(expires_at: i64, now: i64) -> i64 {
    expires_at.saturating_sub(now).div_euclid(DAY)
}

/// What to warn of, in plain words, when a certificate that ends at `expires_at` has fewer than `cert_days` days left at
/// `now`. One that has ended is always warned of; one whose end is not known never is.
pub fn warning(expires_at: Option<i64>, cert_days: u32, now: i64) -> Option<String> {
    let days = days_left(expires_at?, now);
    if days < 0 {
        return Some("The certificate has expired.".into());
    }
    if days >= i64::from(cert_days) {
        return None;
    }
    Some(match days {
        0 => "The certificate expires in less than a day.".into(),
        1 => "The certificate expires in 1 day.".into(),
        _ => format!("The certificate expires in {days} days."),
    })
}

/// Why no secure connection could be made to `host`, in plain words.
pub fn reason(host: &str, error: &io::Error) -> String {
    match tls_error(error) {
        Some(Error::InvalidCertificate(refusal)) => refused(host, refusal),
        Some(Error::NoCertificatesPresented) => format!("{host} sent no certificate."),
        Some(Error::AlertReceived(AlertDescription::UnrecognisedName)) => {
            format!("{host} has no certificate for that name.")
        }
        Some(Error::PeerIncompatible(_) | Error::AlertReceived(AlertDescription::ProtocolVersion)) => {
            format!("{host} offers no version of TLS that is safe.")
        }
        Some(Error::AlertReceived(_)) => format!("{host} refused the secure connection."),
        Some(Error::InvalidMessage(_)) => format!("{host} answered something that is not TLS."),
        None if matches!(
            error.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
        ) =>
        {
            format!("{host} closed the connection before it was secure.")
        }
        _ => format!("No secure connection could be made to {host}."),
    }
}

/// Why the certificate of `host` was refused. The one that expired, or is not valid yet, may also be one the server sent
/// to vouch for its own.
fn refused(host: &str, refusal: &CertificateError) -> String {
    match refusal {
        CertificateError::ExpiredContext { not_after, .. } => match date(not_after.as_secs()) {
            Some(date) => format!("A certificate of {host} expired on {date}."),
            None => format!("A certificate of {host} has expired."),
        },
        CertificateError::Expired => format!("A certificate of {host} has expired."),
        CertificateError::NotValidYetContext { not_before, .. } => match date(not_before.as_secs()) {
            Some(date) => format!("A certificate of {host} is not valid before {date}."),
            None => format!("A certificate of {host} is not valid yet."),
        },
        CertificateError::NotValidYet => format!("A certificate of {host} is not valid yet."),
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            format!("The certificate is not for {host}.")
        }
        CertificateError::UnknownIssuer => format!("The certificate of {host} is from an issuer not trusted here."),
        CertificateError::Revoked => format!("The certificate of {host} was revoked."),
        CertificateError::InvalidPurpose | CertificateError::InvalidPurposeContext { .. } => {
            format!("The certificate of {host} is not for a server.")
        }
        CertificateError::BadEncoding => format!("The certificate of {host} cannot be read."),
        _ => format!("The certificate of {host} is not valid."),
    }
}

/// The error of TLS in one of a connection.
fn tls_error(error: &io::Error) -> Option<&Error> {
    error.get_ref()?.downcast_ref()
}

fn millis(seconds: u64) -> Option<i64> {
    i64::try_from(seconds).ok()?.checked_mul(1000)
}

/// The day of a time in seconds since the Unix epoch, in UTC: `3 May 2026`.
fn date(seconds: u64) -> Option<String> {
    let time = DateTime::from_timestamp(i64::try_from(seconds).ok()?, 0)?;
    Some(time.format("%-d %B %Y").to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, date_time_ymd,
    };
    use rustls::crypto::CryptoProvider;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
    use rustls::{ClientConfig, RootCertStore, ServerConfig};
    use tokio::io::AsyncWriteExt;
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use super::*;

    /// 1 January 2020 and 2090, in milliseconds.
    const Y2020: i64 = 1_577_836_800_000;
    const Y2090: i64 = 3_786_912_000_000;

    #[expect(
        deprecated,
        reason = "ring has no post-quantum algorithms, which these tests do not need"
    )]
    fn provider() -> Arc<CryptoProvider> {
        Arc::new(rustls::crypto::ring::default_provider())
    }

    /// The certificate and the key of an authority called `name`.
    fn authority(name: &str) -> (CertificateDer<'static>, Issuer<'static, KeyPair>) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let root = params.self_signed(&key).unwrap().der().clone();
        (root, Issuer::new(params, key))
    }

    /// The settings of a certificate for `example.com` that is valid from 2019 to 2090.
    fn params() -> CertificateParams {
        let mut params = CertificateParams::new(vec!["example.com".into()]).unwrap();
        params.not_before = date_time_ymd(2019, 1, 1);
        params.not_after = date_time_ymd(2090, 1, 1);
        params
    }

    /// Connects to a server with the certificate of `params`: the certificate the client saw, or its error.
    async fn handshake(params: CertificateParams, trusted: bool) -> io::Result<Vec<u8>> {
        let (root, issuer) = authority("Ours");
        let key = KeyPair::generate().unwrap();
        let certificate = params.signed_by(&key, &issuer).unwrap().der().clone();
        let server = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], PrivateKeyDer::Pkcs8(key.serialize_der().into()))
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(if trusted { root } else { authority("Another").0 }).unwrap();
        let client = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let (near, far) = tokio::io::duplex(64 * 1024);
        let name = ServerName::try_from("example.com").unwrap();
        let (connected, _) = tokio::join!(
            TlsConnector::from(Arc::new(client)).connect(name, near),
            TlsAcceptor::from(Arc::new(server)).accept(far),
        );
        Ok(connected?.get_ref().1.peer_certificates().unwrap()[0].to_vec())
    }

    async fn refusal(params: CertificateParams, trusted: bool) -> io::Error {
        handshake(params, trusted)
            .await
            .expect_err("the certificate is refused")
    }

    /// The error of a client that `answer` is sent to, whereupon the connection closes.
    async fn answered(answer: &[u8]) -> io::Error {
        let client = ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(RootCertStore::empty())
            .with_no_client_auth();
        let (near, mut far) = tokio::io::duplex(64 * 1024);
        far.write_all(answer).await.unwrap();
        far.shutdown().await.unwrap();
        let name = ServerName::try_from("example.com").unwrap();
        let connected = TlsConnector::from(Arc::new(client)).connect(name, near).await;
        connected.expect_err("this is no server of TLS")
    }

    #[tokio::test]
    async fn reads_when_a_certificate_ends() {
        let der = handshake(params(), true).await.unwrap();
        assert_eq!(expires_at(&der), Some(Y2090));
        assert_eq!(expires_at(&der[..der.len() / 2]), None);
        assert_eq!(expires_at(b""), None);
        assert_eq!(expires_at(b"no certificate"), None);
    }

    #[tokio::test]
    async fn an_expired_certificate_says_when_it_ended() {
        let mut params = params();
        params.not_after = date_time_ymd(2020, 1, 1);
        let error = refusal(params, true).await;
        assert_eq!(refused_expires_at(&error), Some(Y2020));
        assert_eq!(
            reason("example.com", &error),
            "A certificate of example.com expired on 1 January 2020."
        );
    }

    #[tokio::test]
    async fn says_why_a_certificate_is_refused() {
        let mut early = params();
        early.not_before = date_time_ymd(2089, 5, 3);
        let error = refusal(early, true).await;
        assert_eq!(
            reason("example.com", &error),
            "A certificate of example.com is not valid before 3 May 2089."
        );
        assert_eq!(refused_expires_at(&error), None);

        let mut other = CertificateParams::new(vec!["example.org".into()]).unwrap();
        other.not_after = date_time_ymd(2090, 1, 1);
        let error = refusal(other, true).await;
        assert_eq!(reason("example.com", &error), "The certificate is not for example.com.");

        let error = refusal(params(), false).await;
        assert_eq!(
            reason("example.com", &error),
            "The certificate of example.com is from an issuer not trusted here."
        );

        let mut client = params();
        client.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let error = refusal(client, true).await;
        assert_eq!(
            reason("example.com", &error),
            "The certificate of example.com is not for a server."
        );
    }

    #[tokio::test]
    async fn says_why_there_is_no_tls() {
        for (answer, expected) in [
            (
                &b"HTTP/1.1 400 Bad Request\r\n\r\n"[..],
                "example.com answered something that is not TLS.",
            ),
            (b"", "example.com closed the connection before it was secure."),
            // Fatal alerts: handshake_failure, protocol_version and unrecognized_name.
            (&[21, 3, 3, 0, 2, 2, 40], "example.com refused the secure connection."),
            (
                &[21, 3, 3, 0, 2, 2, 70],
                "example.com offers no version of TLS that is safe.",
            ),
            (
                &[21, 3, 3, 0, 2, 2, 112],
                "example.com has no certificate for that name.",
            ),
        ] {
            let error = answered(answer).await;
            assert_eq!(reason("example.com", &error), expected, "{error:?}");
            assert_eq!(refused_expires_at(&error), None);
        }
        let error = io::Error::other("a secret of the system");
        assert_eq!(
            reason("example.com", &error),
            "No secure connection could be made to example.com."
        );
    }

    #[test]
    fn counts_whole_days() {
        assert_eq!(days_left(3 * DAY, 0), 3);
        assert_eq!(days_left(3 * DAY - 1, 0), 2);
        assert_eq!(days_left(DAY - 1, 0), 0);
        assert_eq!(days_left(0, 0), 0);
        assert_eq!(days_left(0, 1), -1);
        assert_eq!(days_left(i64::MIN, i64::MAX), i64::MIN.div_euclid(DAY));
    }

    #[test]
    fn warns_before_the_end() {
        let warn = |left, cert_days| warning(Some(Y2020 + left), cert_days, Y2020);
        assert_eq!(warning(None, 14, Y2020), None);
        assert_eq!(warn(14 * DAY, 14), None);
        assert_eq!(
            warn(14 * DAY - 1, 14).as_deref(),
            Some("The certificate expires in 13 days.")
        );
        assert_eq!(warn(DAY, 14).as_deref(), Some("The certificate expires in 1 day."));
        assert_eq!(
            warn(DAY - 1, 14).as_deref(),
            Some("The certificate expires in less than a day.")
        );
        assert_eq!(warn(-1, 14).as_deref(), Some("The certificate has expired."));
        // Warnings before the end are off.
        assert_eq!(warn(DAY - 1, 0), None);
        assert_eq!(warn(-1, 0).as_deref(), Some("The certificate has expired."));
    }
}
