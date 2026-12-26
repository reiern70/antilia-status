//! The program as it is started, asked and stopped. Issue #19.

use std::fs::Permissions;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn program(folder: &Path, listen: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_antilia-status"));
    command
        .env_clear()
        .env("ANTILIA_DATA", folder)
        .env("ANTILIA_LISTEN", listen);
    command
}

/// An address of this machine that was free a moment ago.
fn free_address() -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

/// A program that runs, killed when it is dropped.
struct Running(Child);

impl Running {
    /// Starts it, and waits until it listens.
    fn start(folder: &Path, address: SocketAddr) -> Self {
        Self::start_as(program(folder, &address.to_string()))
    }

    fn start_as(mut command: Command) -> Self {
        let child = command.stdout(Stdio::piped()).spawn().unwrap();
        let mut running = Self(child);
        let mut log = BufReader::new(running.0.stdout.take().unwrap());
        let mut line = String::new();
        while !line.contains("listening on") {
            line.clear();
            assert_ne!(log.read_line(&mut line).unwrap(), 0, "it ended before it listened");
        }
        // The rest of the log is read, so that writing it never fails.
        std::thread::spawn(move || std::io::copy(&mut log, &mut std::io::sink()));
        running
    }

    /// Asks it to stop, and tells whether it ended well within `limit`.
    fn stops_within(mut self, limit: Duration) -> bool {
        let id = self.0.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &id]).status().unwrap().success());
        let asked = Instant::now();
        while asked.elapsed() < limit {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn error(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1));
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
fn it_starts_tells_its_health_and_stops() {
    let folder = tempfile::tempdir().unwrap();
    let address = free_address();
    let health = || {
        program(folder.path(), &address.to_string())
            .arg("health")
            .output()
            .unwrap()
    };

    assert!(!health().status.success());
    let running = Running::start(folder.path(), address);
    let answer = health();
    assert!(answer.status.success(), "{}", error(&answer));

    let second = program(folder.path(), "127.0.0.1:0").output().unwrap();
    assert!(error(&second).contains("another Antilia Status is using it"));

    assert!(running.stops_within(Duration::from_secs(4)));
    assert!(!health().status.success());

    // Everything is in the two databases once it stopped.
    assert!(folder.path().join("antilia-status.db").exists());
    assert!(!folder.path().join("antilia-status.db-wal").exists());
    assert!(!folder.path().join("sessions.db-wal").exists());
}

#[test]
fn a_connection_that_stays_open_does_not_keep_it() {
    let folder = tempfile::tempdir().unwrap();
    let address = free_address();
    let running = Running::start(folder.path(), address);
    #[expect(clippy::disallowed_methods, reason = "it asks the program itself")]
    let mut stream = TcpStream::connect(address).unwrap();
    stream.write_all(b"GET / HTTP/1.1\r\nhost: loc").unwrap();
    assert!(running.stops_within(Duration::from_secs(9)));
}

#[test]
fn its_plugins_are_looked_for_and_stop_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let plugins = tempfile::tempdir().unwrap();
    std::fs::set_permissions(plugins.path(), Permissions::from_mode(0o755)).unwrap();
    // A time that no other process waits for, to find it by.
    let time = format!("60.3{}", std::process::id());
    let script = format!("#!/bin/sh\nsleep {time}\n");
    let path = plugins.path().join("slow.sh");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();

    let address = free_address();
    let mut command = program(folder.path(), &address.to_string());
    command
        .env("ANTILIA_PLUGINS", plugins.path())
        .env("PATH", std::env::var_os("PATH").unwrap());
    let running = Running::start_as(command);
    let is_there = || {
        let mut look = Command::new("pgrep");
        look.args(["-f", &format!("sleep {time}")]).stdout(Stdio::null());
        look.status().unwrap().success()
    };
    let began = Instant::now();
    while !is_there() {
        assert!(began.elapsed() < Duration::from_secs(4), "it is run at the start");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(running.stops_within(Duration::from_secs(4)));
    let stopped = Instant::now();
    while is_there() {
        assert!(stopped.elapsed() < Duration::from_secs(2), "it stops with the server");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn its_environment_is_its_own() {
    let folder = tempfile::tempdir().unwrap();
    let running = Running::start(folder.path(), free_address());
    let id = running.0.id();
    let environment = std::fs::read(format!("/proc/{id}/environ"));
    let is_root = Command::new("id").arg("-u").output().unwrap().stdout == b"0\n";
    assert_eq!(environment.is_ok(), is_root, "nothing is hidden from root");
    assert!(running.stops_within(Duration::from_secs(4)));
}

#[test]
fn a_wrong_setting_stops_it_with_its_name() {
    let folder = tempfile::tempdir().unwrap();
    let output = program(folder.path(), "nowhere").output().unwrap();
    assert!(error(&output).starts_with("antilia-status: ANTILIA_LISTEN: "));
    let output = program(folder.path(), "127.0.0.1:0")
        .env("ANTILIA_SECRET", "hunter2")
        .output()
        .unwrap();
    let text = error(&output);
    assert!(text.contains("ANTILIA_SECRET: ") && !text.contains("hunter2"), "{text}");
    assert!(output.stdout.is_empty());
}
