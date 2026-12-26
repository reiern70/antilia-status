//! The example of a plugin in WebAssembly, built as its author would and checked with.

#![cfg(feature = "wasm")]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use antilia_status::checks::reach::Policy;
use antilia_status::checks::{CheckResult, Checker};
use antilia_status::monitor::Monitor;
use antilia_status::plugins::wasm::Wasm;
use antilia_status::plugins::{Outcome, Plugin, Plugins};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Builds the example, in a folder of its own.
fn example() -> Vec<u8> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/wasm-plugin/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("wasm-plugin");
    let built = Command::new(env!("CARGO"))
        .args(["build", "--release", "--locked", "--target", "wasm32-unknown-unknown"])
        .arg("--manifest-path")
        .arg(manifest)
        .arg("--target-dir")
        .arg(&target)
        .status()
        .unwrap();
    assert!(
        built.success(),
        "the example is built: it needs `rustup target add wasm32-unknown-unknown`"
    );
    std::fs::read(target.join("wasm32-unknown-unknown/release/health_report.wasm")).unwrap()
}

/// Answers each request with `body`, and gives its address.
async fn serve(body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/health", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut asked = Vec::new();
            while !asked.ends_with(b"\r\n\r\n") {
                if stream.read_buf(&mut asked).await.unwrap() == 0 {
                    break;
                }
            }
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            stream.write_all((head + body).as_bytes()).await.unwrap();
        }
    });
    address
}

#[tokio::test]
async fn the_example_checks_a_report() {
    let plugin = Wasm::load("wasm-health_report", example()).await.unwrap();
    assert_eq!(plugin.about().name, "Health report");
    let mut monitor = Monitor::new(plugin.about());
    let checker = Checker {
        policy: Policy::allowing("127.0.0.0/8").unwrap(),
        plugins: Plugins::of(vec![Arc::new(plugin)]),
        ..Checker::default()
    };

    let url = serve(r#"{"status": "ok"}"#).await;
    monitor.settings.set("url", url.as_str());
    let plugin = checker.plugins.get("wasm-health_report").unwrap();
    assert_eq!(plugin.address(&monitor.settings), url);
    let Outcome::Found(up) = checker.check(&monitor).await else {
        panic!("it can be checked");
    };
    assert!(up.up && up.millis.is_some(), "{up:?}");
    assert_eq!(up.status, Some(200));

    monitor
        .settings
        .set("url", serve(r#"{"status": "tired"}"#).await.as_str());
    let Outcome::Found(down) = checker.check(&monitor).await else {
        panic!("it can be checked");
    };
    assert_eq!(
        down,
        CheckResult {
            status: Some(200),
            ..CheckResult::down(down.checked_at, "The report says \"tired\".")
        }
    );

    // This machine is not a public address, which holds for a plugin as for any other check.
    monitor.settings.set("url", url.as_str());
    let checker = Checker {
        policy: Policy::default(),
        ..checker
    };
    let Outcome::Found(refused) = checker.check(&monitor).await else {
        panic!("it can be checked");
    };
    let reason = refused.reason.unwrap();
    assert!(!refused.up && reason.contains("127.0.0.1"), "{reason}");
}
