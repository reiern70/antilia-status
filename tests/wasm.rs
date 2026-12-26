//! Plugins in WebAssembly: the example, built as its author would and checked with, and modules in a folder.

#![cfg(feature = "wasm")]

mod common;

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use antilia_status::checks::reach::Policy;
use antilia_status::checks::{CheckResult, Checker};
use antilia_status::monitor::Monitor;
use antilia_status::pages::monitor_form::{MonitorFormPage, MonitorFormParams};
use antilia_status::plugins::folder::Folder;
use antilia_status::plugins::wasm::Wasm;
use antilia_status::plugins::{Outcome, Plugin, Plugins};
use common::{Site, monitor};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Builds the example in the folder `name`, which makes the file `module`. They share a folder for what they need.
fn example(name: &str, module: &str) -> Vec<u8> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
        .join("Cargo.toml");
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
    std::fs::read(target.join("wasm32-unknown-unknown/release").join(module)).unwrap()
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
    let plugin = Wasm::load("wasm-health_report", example("wasm-plugin", "health_report.wasm"))
        .await
        .unwrap();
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

/// A module that is always up and calls itself `name`.
fn up(name: &str) -> Vec<u8> {
    let (described, answer) = (format!(r#"{{"protocol": 1, "name": "{name}"}}"#), r#"{"up": true}"#);
    wat::parse_str(format!(
        r#"(module
            (memory (export "memory") 1)
            (data (i32.const 0) {described:?})
            (data (i32.const 1000) {answer:?})
            (func (export "allocate") (param i32) (result i32) (i32.const 2000))
            (func (export "describe") (result i64) (i64.const {}))
            (func (export "check") (param i32 i32) (result i64) (i64.const {})))"#,
        described.len(),
        1000_u64 << 32 | answer.len() as u64,
    ))
    .unwrap()
}

/// A folder with these files, each with its mode.
fn folder(files: &[(&str, &[u8], u32)]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    fs::set_permissions(folder.path(), Permissions::from_mode(0o755)).unwrap();
    for (name, bytes, mode) in files {
        let path = folder.path().join(name);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(*mode)).unwrap();
    }
    folder
}

fn checker(folder: &Path) -> Checker {
    Checker {
        plugins: Plugins::built_in().with_folder(Folder::of(folder)),
        ..Checker::default()
    }
}

#[tokio::test]
async fn the_modules_of_a_folder_are_plugins() {
    let good = up("Good");
    let large = vec![0; 5 * 1024 * 1024];
    let folder = folder(&[
        ("plain.wasm", &good, 0o644),
        // A module too, and no program.
        ("runs.wasm", &good, 0o755),
        ("both.wasm", &good, 0o644),
        ("both.py", b"#!/bin/sh\n", 0o755),
        ("twice.wasm", &good, 0o644),
        ("twice.WASM", &good, 0o644),
        ("shared.wasm", &good, 0o664),
        ("broken.wasm", b"nonsense", 0o644),
        ("large.wasm", &large, 0o644),
        ("a b.wasm", &good, 0o644),
        (".hidden.wasm", &good, 0o644),
        ("notes.txt", b"not one", 0o644),
    ]);
    fs::create_dir(folder.path().join("folder.wasm")).unwrap();
    let checker = checker(folder.path());
    let ids: Vec<&str> = checker.plugins.folder().iter().map(|(id, _)| id).collect();
    let expected = [
        "program-both",
        "wasm-both",
        "wasm-broken",
        "wasm-large",
        "wasm-plain",
        "wasm-runs",
        "wasm-shared",
        "wasm-twice",
    ];
    assert_eq!(ids, expected);

    let mut asked = monitor("Shop", "http", "https://shop.example");
    asked.settings = Default::default();
    for id in ["wasm-plain", "wasm-runs", "wasm-both"] {
        asked.kind = id.into();
        let outcome = checker.check(&asked).await;
        assert!(
            matches!(&outcome, Outcome::Found(found) if found.up),
            "{id}: {outcome:?}"
        );
    }
    for (id, why) in [
        ("wasm-broken", "it is not a module that can run"),
        ("wasm-large", "it has more than 4194304 bytes"),
        ("wasm-shared", "others than its owner may write"),
        ("wasm-twice", "two files have its name"),
        ("wasm-gone", "is not there"),
    ] {
        asked.kind = id.into();
        let Outcome::CannotCheck(told) = checker.check(&asked).await else {
            panic!("{id} cannot check");
        };
        assert!(told.contains(why) && told.contains(id), "{told}");
    }

    // The page of such a monitor says why.
    let mut site = Site::with(checker).await;
    asked.kind = "wasm-broken".into();
    let id = site.store.add_monitor(&asked).await.unwrap();
    let params = MonitorFormParams {
        id: Some(id),
        kind: None,
    };
    site.tester.start::<MonitorFormPage>(params).await;
    site.tester
        .assert_visible("form:gone")
        .assert_contains("it is not a module that can run");
}

#[tokio::test]
async fn a_slow_module_holds_up_no_other() {
    // It never ends describing itself, on the one thread of this test.
    let slow = br#"(module (memory (export "memory") 1)
        (func (export "allocate") (param i32) (result i32) (i32.const 0))
        (func (export "describe") (result i64) (loop (br 0)) (unreachable))
        (func (export "check") (param i32 i32) (result i64) (unreachable)))"#;
    let slow = wat::parse_bytes(slow).unwrap();
    let folder = folder(&[("a_slow.wasm", &slow, 0o644), ("good.wasm", &up("Good"), 0o644)]);
    let folder = Folder::of(folder.path());
    let began = Instant::now();
    let (slow, good) = tokio::join!(folder.get("wasm-a_slow").unwrap().describe(), async {
        let good = folder.get("wasm-good").unwrap().describe().await;
        (good.is_ok(), began.elapsed())
    });
    assert!(slow.is_err());
    assert!(good.0 && good.1 < Duration::from_secs(3), "{good:?}");
    assert!(good.1 < began.elapsed());
}

#[test]
fn what_a_module_does_not_do_is_told_in_one_line() {
    // The names it imports are its own to choose.
    let module = format!(r#"(module (import "a\0ab" "{}" (func)))"#, "x".repeat(10_000));
    let folder = folder(&[("odd.wasm", &wat::parse_str(module).unwrap(), 0o644)]);
    let folder = Folder::of(folder.path());
    let described = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async { folder.get("wasm-odd").unwrap().describe().await.as_ref().err().cloned() });
    let why = described.unwrap();
    assert!(
        why.starts_with("it imports") && why.chars().count() <= 500 && !why.contains('\n'),
        "{why}"
    );
}

/// A mail server that greets with `greeting`, and then waits for the other side to end; its port, and what it was told.
async fn greets(greeting: &'static [u8]) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let told = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(greeting).await.unwrap();
        let mut told = Vec::new();
        let _ = stream.read_to_end(&mut told).await;
        told
    });
    (port, told)
}

#[tokio::test]
async fn the_example_of_a_connection_reads_a_greeting() {
    let plugin = Wasm::load("wasm-mail_server", example("wasm-mail-server", "mail_server.wasm"))
        .await
        .unwrap();
    let mut monitor = Monitor::new(plugin.about());
    monitor.timeout_s = 1;
    monitor.settings.set("host", "127.0.0.1");
    let checker = Checker {
        policy: Policy::allowing("127.0.0.0/8").unwrap(),
        plugins: Plugins::of(vec![Arc::new(plugin)]),
        ..Checker::default()
    };
    for (greeting, reason) in [
        (&b"220 mx.example ESMTP\r\n"[..], None),
        (b"554 no\xff\r\n", Some("does not take mail now: \"554 no")),
        // It says nothing more, not even the end of its line.
        (b"220", Some("No answer within 1 s.")),
    ] {
        let (port, told) = greets(greeting).await;
        monitor.settings.set("port", i64::from(port));
        let Outcome::Found(found) = checker.check(&monitor).await else {
            panic!("it can be checked");
        };
        assert_eq!(found.up, reason.is_none(), "{found:?}");
        assert!(found.reason.unwrap_or_default().contains(reason.unwrap_or_default()));
        let told = tokio::time::timeout(Duration::from_secs(5), told).await;
        let told = told.expect("the connection is closed when the check ends").unwrap();
        assert_eq!(told.is_empty(), greeting == b"220", "{told:?}");
    }

    // This machine is not a public address.
    let checker = Checker {
        policy: Policy::default(),
        ..checker
    };
    let Outcome::Found(refused) = checker.check(&monitor).await else {
        panic!("it can be checked");
    };
    assert!(refused.reason.unwrap().contains("127.0.0.1"));
}
