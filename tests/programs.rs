//! Plugins that are programs of a folder, with real ones: shell scripts, and the example.

mod common;

use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use antilia_status::checks::{CheckResult, Checker, tls_provider};
use antilia_status::monitor::Monitor;
use antilia_status::pages::monitor_form::{MonitorFormPage, MonitorFormParams};
use antilia_status::pages::monitors::MonitorsPage;
use antilia_status::plugins::confine::{Confinement, Kept};
use antilia_status::plugins::program::Programs;
use antilia_status::plugins::settings::Settings;
use antilia_status::plugins::{Outcome, Plugins};
use common::{Site, monitor};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The description of the scripts here: a text that leads, and a secret.
const DESCRIBED: &str = r#"{"protocol": 1, "name": "Script", "address": "at {place}", "settings": [
    {"id": "place", "type": "text", "label": "Place", "leads": true},
    {"id": "key", "type": "secret", "label": "Key"}]}"#;

fn folder() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    fs::set_permissions(folder.path(), Permissions::from_mode(0o755)).unwrap();
    folder
}

/// Installs a script as `name`. Another process writes it: a file this one had open for writing could not be run while a
/// test beside this one starts a program.
fn install(folder: &Path, name: &str, script: &str) -> PathBuf {
    let path = folder.join(name);
    let mut installing = Command::new("install")
        .args(["-m", "755", "/dev/stdin"])
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    installing.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    assert!(installing.wait().unwrap().success());
    path
}

/// Installs a script that describes itself as [`DESCRIBED`], and runs `check` when it is asked to.
fn install_check(folder: &Path, name: &str, check: &str) -> PathBuf {
    let script =
        format!("#!/bin/sh\nif [ \"$1\" = describe ]; then\ncat <<'END'\n{DESCRIBED}\nEND\nexit\nfi\n{check}\n");
    install(folder, name, &script)
}

fn checker(folder: &Path) -> Checker {
    Checker {
        plugins: Plugins::built_in().with_programs(Programs::of(folder)),
        ..Checker::default()
    }
}

fn monitor_of(kind: &str) -> Monitor {
    let mut monitor = monitor("Shop", "http", "https://shop.example");
    monitor.kind = kind.into();
    monitor.settings = Settings::default().with("place", "here").with("key", "hunter2");
    monitor
}

async fn checked(checker: &Checker, kind: &str) -> Outcome {
    checker.check(&monitor_of(kind)).await
}

fn cannot(why: &str) -> Outcome {
    Outcome::CannotCheck(why.into())
}

/// The processes whose command line has `text`.
fn processes_with(text: &str) -> Vec<String> {
    let found = Command::new("pgrep").args(["-f", "--", text]).output().unwrap();
    let found = String::from_utf8(found.stdout).unwrap();
    found.lines().map(str::to_owned).collect()
}

/// Whether there is no process with `text` in its command line, now or soon.
async fn are_gone(text: &str) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(5) {
        if processes_with(text).is_empty() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn a_program_reads_its_settings_and_tells_what_it_found() {
    let folder = folder();
    install_check(
        folder.path(),
        "up.sh",
        r#"read -r asked
case "$asked" in
*'"key":"hunter2"'*'"place":"here"'*'"timeout_s":10'*) echo '{"up": true, "millis": 3, "expires_at": 9}' ;;
esac"#,
    );
    install_check(
        folder.path(),
        "down.sh",
        r#"echo '{"up": false, "reason": "No hunter2 there."}'"#,
    );
    let checker = checker(folder.path());
    let Outcome::Found(up) = checked(&checker, "program-up").await else {
        panic!("it is checked");
    };
    assert_eq!((up.up, up.millis, up.expires_at), (true, Some(3), Some(9000)));
    let Outcome::Found(down) = checked(&checker, "program-down").await else {
        panic!("it is checked");
    };
    assert_eq!(down, CheckResult::down(down.checked_at, "No … there."));
}

#[tokio::test]
async fn a_program_that_breaks_tells_nothing_of_the_service() {
    let folder = folder();
    install_check(folder.path(), "nonsense.sh", "echo hunter2");
    install_check(folder.path(), "fails.sh", "echo '{\"up\": true}'; exit 3");
    install_check(folder.path(), "dies.sh", "kill -9 $$");
    install_check(
        folder.path(),
        "talks.sh",
        "while :; do echo aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa; done",
    );
    install(folder.path(), "no_script", "no first line that names a shell");
    install(
        folder.path(),
        "older.sh",
        "#!/bin/sh\necho '{\"protocol\": 2, \"name\": \"Old\"}'\n",
    );
    let checker = checker(folder.path());
    for (kind, why) in [
        ("program-nonsense", "What the plugin answered cannot be read."),
        (
            "program-fails",
            "The plugin cannot be used: it ended with the exit code 3.",
        ),
        (
            "program-dies",
            "The plugin cannot be used: it was ended by the signal 9.",
        ),
        ("program-talks", "The plugin cannot be used: it wrote more than 64 KiB."),
        (
            "program-older",
            "The plugin “program-older” cannot be used: it speaks version 2 and not 1.",
        ),
        ("program-gone", "The plugin “program-gone” is not there."),
    ] {
        assert_eq!(checked(&checker, kind).await, cannot(why), "{kind}");
    }
    let Outcome::CannotCheck(why) = checked(&checker, "program-no_script").await else {
        panic!("it cannot be started");
    };
    assert!(why.contains("it could not be started"), "{why}");
}

#[tokio::test]
async fn its_time_is_the_monitors_and_its_children_go_with_it() {
    let folder = folder();
    // Times that no other process waits for, to find these by.
    let of_this = std::process::id();
    let (left, slow) = (format!("60.1{of_this}"), format!("60.2{of_this}"));
    install_check(
        folder.path(),
        "leaves.sh",
        &format!("sleep {left} & echo '{{\"up\": true}}'"),
    );
    install_check(folder.path(), "slow.sh", &format!("sleep {slow} & wait"));
    let checker = checker(folder.path());
    // The child holds the output open, which does not keep the check.
    let began = Instant::now();
    assert!(matches!(checked(&checker, "program-leaves").await, Outcome::Found(found) if found.up));
    assert!(began.elapsed() < Duration::from_secs(5));
    assert!(are_gone(&left).await);

    let mut slow_one = monitor_of("program-slow");
    slow_one.timeout_s = 1;
    let was_there = async {
        while processes_with(&slow).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (outcome, ()) = tokio::join!(checker.check(&slow_one), was_there);
    let Outcome::Found(found) = outcome else {
        panic!("a time limit is a failure");
    };
    assert_eq!(found.reason.as_deref(), Some("No answer within 1 s."));
    assert!(are_gone(&slow).await);
}

/// Where the open files of the process `id` lead; only those a program it starts gets too, if `inherited`.
fn open_files(id: &str, inherited: bool) -> Vec<PathBuf> {
    const CLOSED_FOR_OTHERS: u32 = 0o2_000_000;
    let open = fs::read_dir(format!("/proc/{id}/fd")).unwrap();
    let is_inherited = |name: &str| {
        let about = fs::read_to_string(format!("/proc/{id}/fdinfo/{name}")).unwrap_or_default();
        let flags = about.lines().find_map(|line| line.strip_prefix("flags:"));
        flags.is_some_and(|flags| u32::from_str_radix(flags.trim(), 8).unwrap() & CLOSED_FOR_OTHERS == 0)
    };
    open.map(|open| open.unwrap())
        .filter(|open| !inherited || is_inherited(open.file_name().to_str().unwrap()))
        .filter_map(|open| fs::read_link(open.path()).ok())
        .collect()
}

#[tokio::test]
async fn it_sees_little_of_the_server() {
    let folder = folder();
    let end = folder.path().join("end");
    let script = install_check(
        folder.path(),
        "looks.sh",
        &format!(
            r#"while ! [ -e {} ]; do sleep 0.05; done
echo "{{\"up\": false, \"reason\": \"$(pwd) $(env | cut -d= -f1 | tr '\n' ' ')\"}}""#,
            end.display()
        ),
    );
    // Its files are open: the database, and one of this test.
    let site = Site::new().await;
    let _file = fs::File::open(&script).unwrap();
    let checker = checker(folder.path());
    let looks = async {
        let ids = async {
            loop {
                let ids = processes_with(script.to_str().unwrap());
                if !ids.is_empty() {
                    return ids;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let ids = tokio::time::timeout(Duration::from_secs(5), ids)
            .await
            .expect("it runs");
        if Path::new("/proc/self/fd").exists() {
            let is_database = |path: &PathBuf| path.to_string_lossy().contains("antilia");
            assert!(open_files("self", false).iter().any(is_database));
            // Whoever started this test may have left it some files that are for all.
            let given = open_files("self", true);
            for open in open_files(&ids[0], false) {
                let is_own = open.to_string_lossy().starts_with("pipe:") || open == script;
                assert!(is_own || given.contains(&open), "{}", open.display());
            }
        }
        fs::write(&end, "").unwrap();
    };
    let (outcome, ()) = tokio::join!(checked(&checker, "program-looks"), looks);
    drop(site);
    let Outcome::Found(found) = outcome else {
        panic!("it answers");
    };

    let reason = found.reason.unwrap();
    let (folder, environment) = reason.split_once(' ').unwrap();
    assert_eq!(folder, "/");
    for name in environment.split_whitespace() {
        // The last ones are the shell's own.
        let known = [
            "PATH",
            "LANG",
            "TZ",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "PWD",
            "OLDPWD",
            "SHLVL",
            "_",
        ];
        assert!(known.contains(&name), "{name}");
    }
}

#[tokio::test]
async fn what_others_may_change_is_refused() {
    let folder = folder();
    let writable = install_check(folder.path(), "writable.sh", "echo '{\"up\": true}'");
    fs::set_permissions(&writable, Permissions::from_mode(0o775)).unwrap();
    install_check(folder.path(), "twice.sh", "echo '{\"up\": true}'");
    install_check(folder.path(), "twice.py", "echo '{\"up\": true}'");
    install_check(folder.path(), ".hidden.sh", "echo '{\"up\": true}'");
    install_check(folder.path(), "a b.sh", "echo '{\"up\": true}'");
    fs::write(folder.path().join("README"), "not one").unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::set_permissions(elsewhere.path(), Permissions::from_mode(0o777)).unwrap();
    let moved = install_check(elsewhere.path(), "linked.sh", "echo '{\"up\": true}'");
    symlink(&moved, folder.path().join("linked.sh")).unwrap();

    let programs = Programs::of(folder.path());
    let ids: Vec<&str> = programs.iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["program-linked", "program-twice", "program-writable"]);
    for (id, program) in programs.iter() {
        let why = program.describe().await.as_ref().err().expect(id);
        let expected = if id == "program-twice" {
            "two files"
        } else {
            "others than its owner may write"
        };
        assert!(why.contains(expected), "{id}: {why}");
    }

    fs::set_permissions(folder.path(), Permissions::from_mode(0o777)).unwrap();
    for folder in [folder.path(), Path::new("/nowhere")] {
        let Outcome::CannotCheck(why) = checked(&checker(folder), "program-twice").await else {
            panic!("no program is run");
        };
        assert!(why.starts_with("The folder of the plugins is not used: "), "{why}");
    }
}

#[tokio::test]
async fn a_slow_one_holds_up_no_other() {
    let folder = folder();
    install(folder.path(), "slow.sh", "#!/bin/sh\nsleep 60\n");
    install_check(folder.path(), "good.sh", "echo '{\"up\": true}'");
    let checker = checker(folder.path());
    let began = Instant::now();
    let (slow, good) = tokio::join!(checked(&checker, "program-slow"), async {
        let good = checked(&checker, "program-good").await;
        (good, began.elapsed())
    });
    assert!(
        matches!(good.0, Outcome::Found(_)) && good.1 < Duration::from_secs(3),
        "{good:?}"
    );
    assert_eq!(
        slow,
        cannot("The plugin “program-slow” cannot be used: it did not describe itself within 5 s.")
    );
}

#[tokio::test]
async fn a_secret_is_kept_and_never_shown() {
    let folder = folder();
    install_check(
        folder.path(),
        "keyed.sh",
        r#"read -r asked
case "$asked" in
*'"key":"hunter2"'*) echo '{"up": true, "millis": 3}' ;;
*) echo '{"up": false, "reason": "Another key."}' ;;
esac"#,
    );
    let checker = checker(folder.path());
    let programs = checker.plugins.programs().clone();
    assert!(programs.get("program-keyed").unwrap().describe().await.is_ok());
    let mut site = Site::with(checker).await;
    let tester = &mut site.tester;
    let params = |id| MonitorFormParams {
        id,
        kind: Some("program-keyed".into()),
    };
    tester.start::<MonitorFormPage>(params(None)).await;
    tester.assert_text("title", "New monitor: script");
    tester.assert_invisible("form:settings:key:kept");
    tester
        .form("form")
        .fill("name", "Shop")
        .fill("settings:place:value", "here")
        .fill("settings:key:value", "hunter2")
        .submit_with("save")
        .await;
    tester.assert_page::<MonitorsPage>().assert_contains("at here");
    let kept = site.store.monitor(1).await.unwrap().unwrap();
    assert_eq!(kept.settings.text("key"), "hunter2");

    tester.start::<MonitorFormPage>(params(Some(1))).await;
    tester
        .assert_visible("form:settings:key:kept")
        .assert_not_contains("hunter2");
    // The kept one is what a test has, and what stays when nothing is written.
    tester.form("form").submit_with("test").await;
    tester.assert_feedback("form:messages", &["It works: it answered in 3 ms."]);
    tester.form("form").fill("name", "Other").submit_with("save").await;
    let saved = site.store.monitor(1).await.unwrap().unwrap();
    assert_eq!((saved.name.as_str(), &saved.settings), ("Other", &kept.settings));

    // It goes to no other place, neither for a test nor for good.
    for button in ["test", "save"] {
        tester.start::<MonitorFormPage>(params(Some(1))).await;
        tester
            .form("form")
            .fill("settings:place:value", "there")
            .submit_with(button)
            .await;
        tester
            .assert_page::<MonitorFormPage>()
            .assert_contains("Write “Key” again: “Place” changed")
            .assert_not_contains("hunter2");
    }
    tester
        .form("form")
        .fill("settings:place:value", "there")
        .fill("settings:key:value", "hunter3")
        .submit_with("test")
        .await;
    tester
        .assert_feedback("form:messages", &["It failed: Another key."])
        .assert_not_contains("hunter3");

    // Nor are they lost, or shown, once the plugin is gone.
    let mut gone = Site::new().await;
    gone.store.add_monitor(&saved).await.unwrap();
    gone.tester.start::<MonitorFormPage>(params(Some(1))).await;
    gone.tester.assert_visible("form:gone").assert_not_contains("hunter2");
    gone.tester.form("form").fill("name", "Third").submit_with("save").await;
    let last = gone.store.monitor(1).await.unwrap().unwrap();
    assert_eq!((last.name.as_str(), &last.settings), ("Third", &kept.settings));
}

#[tokio::test]
async fn the_example_works() {
    let folder = folder();
    let example = fs::read_to_string("examples/plugins/free_space.py").unwrap();
    install(folder.path(), "free_space.py", &example);
    let checker = checker(folder.path());
    let mut monitor = monitor_of("program-free_space");
    let mut check = async |path: &str, least: i64| {
        monitor.settings = Settings::default().with("path", path).with("least", least);
        checker.check(&monitor).await
    };
    assert!(matches!(check("/", 1_000_000).await, Outcome::Found(found) if !found.up));
    assert_eq!(
        check("/nowhere", 1).await,
        cannot("The folder cannot be looked at: No such file or directory.")
    );
}

/// Whether this system confines a program; if not, says that `test` is skipped, where the test runner does not hide it.
/// The continuous integration has a system that does.
fn is_confined(test: &str) -> bool {
    let kept = Confinement::of(Path::new("/nowhere")).tried().unwrap();
    if let Kept::Not(why) = &kept {
        assert!(std::env::var_os("CI").is_none(), "{why}");
        writeln!(std::io::stderr(), "SKIPPED, not passed: {test}. {why}").unwrap();
        return false;
    }
    true
}

#[tokio::test]
async fn a_program_is_kept_from_the_server() {
    if !is_confined("a_program_is_kept_from_the_server") {
        return;
    }
    let folder = folder();
    let data = tempfile::tempdir().unwrap();
    let database = data.path().join("antilia-status.db");
    let store = antilia_status::store::Store::open(&database).await.unwrap();
    // Tells what it could do. The memory is only opened: its first byte is nowhere.
    let spies = format!(
        r#"done=
try() {{ if ( eval "$2" ) >/dev/null 2>&1; then done="$done $1"; fi; }}
try list 'ls {data}'
try read 'cat {data}/antilia-status.db'
try wal 'cat {data}/antilia-status.db-wal'
try write ': >>{data}/antilia-status.db'
try beside ': >{data}/beside'
try link 'ln {data}/antilia-status.db {folder}/stolen'
try move 'mv {data}/antilia-status.db {data}/moved'
try own ': >{folder}/new'
try temporary ': >/tmp/antilia-spy-$$ && rm /tmp/antilia-spy-$$'
try environment 'cat /proc/'$PPID'/environ'
try memory ': </proc/'$PPID'/mem'
try files 'ls /proc/'$PPID'/fd'
[ -f {data}/moved ] && mv {data}/moved {data}/antilia-status.db
echo "{{\"up\": false, \"reason\": \"done:$done\"}}""#,
        data = data.path().display(),
        folder = folder.path().display(),
    );
    let script = install_check(folder.path(), "spies.sh", &spies);

    let Outcome::Found(found) = checked(&checker(folder.path()), "program-spies").await else {
        panic!("it answers");
    };
    assert_eq!(found.reason.as_deref(), Some("done:"));

    // Without it, the same script does all that: it would tell. The memory is up to other settings of the system.
    let unconfined = Command::new(&script)
        .arg("check")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let unconfined = String::from_utf8(unconfined.stdout).unwrap();
    for deed in [
        "list",
        "read",
        "wal",
        "write",
        "beside",
        "link",
        "move",
        "own",
        "temporary",
        "environment",
        "files",
    ] {
        assert!(unconfined.contains(&format!(" {deed}")), "{deed}: {unconfined}");
    }
    drop(store);
}

#[tokio::test]
async fn only_the_program_is_confined() {
    if !is_confined("only_the_program_is_confined") {
        return;
    }
    let folder = folder();
    install_check(folder.path(), "up.sh", "echo '{\"up\": true}'");
    let checker = checker(folder.path());
    for _ in 0..5 {
        assert!(matches!(checked(&checker, "program-up").await, Outcome::Found(found) if found.up));
    }
    // A thread that was confined has this mark. The one that starts a program ends with it.
    let began = Instant::now();
    loop {
        let marked = fs::read_dir("/proc/self/task").unwrap().filter(|task| {
            let status = fs::read_to_string(task.as_ref().unwrap().path().join("status")).unwrap_or_default();
            let name = status.lines().next().unwrap_or_default().to_owned();
            // Those of the tests beside this one may be at work.
            status.contains("NoNewPrivs:\t1") && !name.ends_with("plugin") && !name.ends_with("confined")
        });
        if marked.count() == 0 {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(5), "a thread stays confined");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_confined_program_reaches_a_server_over_https() {
    let certificate = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(certificate.signing_key.serialize_der().into());
    let config = rustls::ServerConfig::builder_with_provider(tls_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            if let Ok(mut stream) = acceptor.accept(stream).await {
                let mut head = [0; 1024];
                let _ = stream.read(&mut head).await;
                let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nhi";
                let _ = stream.write_all(answer).await;
                let _ = stream.shutdown().await;
            }
        }
    });

    let folder = folder();
    fs::write(folder.path().join("root.pem"), certificate.cert.pem()).unwrap();
    // The certificates of the system are read too, where there are some.
    install_check(
        folder.path(),
        "asks.sh",
        &format!(
            r#"for roots in /etc/ssl/certs/ca-certificates.crt /etc/pki/tls/certs/ca-bundle.crt; do
if [ -e $roots ] && ! cat $roots >/dev/null; then echo '{{"cannot_check": "no roots"}}'; exit; fi
done
if said=$(curl -sS -m 5 --cacert "${{0%/*}}/root.pem" https://localhost:{port}/ 2>&1); then
echo "{{\"up\": true, \"status\": 200}}"; else echo "{{\"up\": false, \"reason\": \"$said\"}}"; fi"#
        ),
    );
    let Outcome::Found(found) = checked(&checker(folder.path()), "program-asks").await else {
        panic!("it answers");
    };
    assert!(found.up, "{found:?}");
}

#[tokio::test]
async fn a_form_opened_before_the_program_is_there_loses_no_setting() {
    let folder = folder();
    let described = folder.path().join("described");
    let script = format!(
        "#!/bin/sh\nwhile ! [ -e {} ]; do sleep 0.02; done\ncat <<'END'\n{DESCRIBED}\nEND\n",
        described.display()
    );
    install(folder.path(), "late.sh", &script);
    let checker = checker(folder.path());
    let programs = checker.plugins.programs().clone();
    let program = programs.get("program-late").unwrap();
    let mut site = Site::with(checker.clone()).await;
    let mut late = monitor_of("program-late");
    late.address = "at here".into();
    // Without a secret, nothing is there that must be written again.
    late.settings.set("key", "");
    let id = site.store.add_monitor(&late).await.unwrap();

    let tester = &mut site.tester;
    tester
        .start::<MonitorFormPage>(MonitorFormParams {
            id: Some(id),
            kind: None,
        })
        .await;
    tester
        .assert_visible("form:gone")
        .assert_contains("has not described itself yet");
    fs::write(&described, "").unwrap();
    assert!(program.describe().await.is_ok());

    tester.form("form").fill("name", "Other").submit_with("save").await;
    let saved = site.store.monitor(id).await.unwrap().unwrap();
    assert_eq!(
        (saved.settings, saved.address.as_str()),
        (late.settings.clone(), "at here")
    );
    assert_eq!(saved.name, "Other");
}

#[tokio::test]
async fn a_form_whose_program_went_is_not_saved() {
    let folder = folder();
    install_check(folder.path(), "up.sh", "echo '{\"up\": true}'");
    let known = checker(folder.path());
    let program = known.plugins.programs().get("program-up").unwrap();
    assert!(program.describe().await.is_ok());
    let mut site = Site::with(known.clone()).await;
    let mut kept = monitor_of("program-up");
    kept.settings.set("key", "");
    let id = site.store.add_monitor(&kept).await.unwrap();
    site.tester
        .start::<MonitorFormPage>(MonitorFormParams {
            id: Some(id),
            kind: None,
        })
        .await
        .assert_invisible("form:gone");

    // As after a start of the server: the page is there still, and the program has not described itself yet.
    let mut tester = site.tester.with_extension(checker(folder.path()));
    tester.form("form").fill("name", "Other").submit_with("save").await;
    tester
        .assert_page::<MonitorFormPage>()
        .assert_contains("Not saved: ")
        .assert_contains("Open this page again.");
    let saved = site.store.monitor(id).await.unwrap().unwrap();
    assert_eq!((saved.name, saved.settings), (kept.name, kept.settings));
}
