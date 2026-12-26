//! The password goes to a mail server whose certificate this computer trusts, and to no other. In a program of its own,
//! as it changes which certificates that is.

mod common;

use std::sync::Arc;

use antilia_status::alerts::email::{MailServer, Security};
use antilia_status::alerts::{ChannelKind, queue};
use antilia_status::checks::Checker;
use common::store;
use rustls::pki_types::PrivateKeyDer;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

/// A mail server for `localhost` that tells each line it reads.
async fn serve(certificate: &rcgen::CertifiedKey<rcgen::KeyPair>, told: mpsc::UnboundedSender<String>) -> MailServer {
    let key = PrivateKeyDer::Pkcs8(certificate.signing_key.serialize_der().into());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.cert.der().clone()], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let Ok(stream) = acceptor.accept(stream).await else {
                continue;
            };
            let mut stream = BufReader::new(stream);
            let mut answer = "220 localhost\r\n";
            let mut line = String::new();
            loop {
                if stream.write_all(answer.as_bytes()).await.is_err() || stream.flush().await.is_err() {
                    break;
                }
                line.clear();
                // The lines of the email itself get no answer.
                loop {
                    let start = line.len();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    if answer != "354 Go on\r\n" || &line[start..] == ".\r\n" {
                        break;
                    }
                }
                if line.is_empty() {
                    break;
                }
                answer = match line.get(..4) {
                    Some("EHLO") => "250-localhost\r\n250 AUTH PLAIN\r\n",
                    Some("AUTH") => "235 Welcome\r\n",
                    Some("DATA") => "354 Go on\r\n",
                    _ => "250 OK\r\n",
                };
                let _ = told.send(line.clone());
            }
        }
    });
    MailServer {
        host: "localhost".into(),
        port,
        security: Security::Tls,
        user: "ana".into(),
        password: Some("a-secret".into()),
        from: "status@example.com".into(),
    }
}

#[test]
fn the_password_goes_to_a_trusted_server_alone() {
    let trusted = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let unknown = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let roots = folder.path().join("roots.pem");
    std::fs::write(&roots, trusted.cert.pem()).unwrap();
    // SAFETY: this program has no other test, and no other thread was started yet.
    unsafe { std::env::set_var("SSL_CERT_FILE", &roots) };

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (store, _folder) = store().await;
        store
            .add_channel(ChannelKind::Email, "Ana", "ana@example.com", None)
            .await
            .unwrap();
        let channel = &store.channels(ChannelKind::Email).await.unwrap()[0];
        let checker = Checker::default();
        let (told, mut lines) = mpsc::unbounded_channel();

        store
            .set_mail_server(&serve(&unknown, told.clone()).await)
            .await
            .unwrap();
        let refused = queue::send_now(&store, &checker, channel, &queue::test_alert()).await;
        assert!(refused.unwrap_err().contains("certificate"));
        assert!(lines.try_recv().is_err(), "nothing was said to it");

        store.set_mail_server(&serve(&trusted, told).await).await.unwrap();
        queue::send_now(&store, &checker, channel, &queue::test_alert())
            .await
            .unwrap();
        let mut said = Vec::new();
        while let Ok(line) = lines.try_recv() {
            said.push(line);
        }
        // «\0ana\0a-secret» in base64.
        assert!(
            said.iter().any(|line| line == "AUTH PLAIN AGFuYQBhLXNlY3JldA==\r\n"),
            "{said:?}"
        );
        assert!(said.iter().any(|line| line.contains("Test of Antilia Status")));
    });
}
