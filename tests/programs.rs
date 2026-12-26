//! Plugins that are programs of a folder, with real ones: shell scripts, and the example.

mod common;

use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use antilia_status::checks::{CheckResult, Checker};
use antilia_status::monitor::Monitor;
use antilia_status::pages::monitor_form::{MonitorFormPage, MonitorFormParams};
use antilia_status::pages::monitors::MonitorsPage;
use antilia_status::plugins::program::Programs;
use antilia_status::plugins::settings::Settings;
use antilia_status::plugins::{Outcome, Plugins};
use common::{Site, monitor};
use tempfile::TempDir;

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

/// Whether the process that wrote its number into the file at `path` is gone, or is so soon.
async fn is_gone(path: &Path) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(5) {
        let id = fs::read_to_string(path).unwrap_or_default();
        let alive = Command::new("kill")
            .args(["-0", id.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        if !id.trim().is_empty() && !alive {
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
    let written = |name: &str| folder.path().join(name);
    let (left, slow) = (written("left"), written("slow"));
    install_check(
        folder.path(),
        "leaves.sh",
        &format!("sleep 60 & echo $! >{}\necho '{{\"up\": true}}'", left.display()),
    );
    install_check(
        folder.path(),
        "slow.sh",
        &format!("sleep 60 & echo $! >{}\nwait", slow.display()),
    );
    let checker = checker(folder.path());
    // The child holds the output open, which does not keep the check.
    let began = Instant::now();
    assert!(matches!(checked(&checker, "program-leaves").await, Outcome::Found(found) if found.up));
    assert!(began.elapsed() < Duration::from_secs(5));
    assert!(is_gone(&left).await);

    let mut slow_one = monitor_of("program-slow");
    slow_one.timeout_s = 1;
    let Outcome::Found(found) = checker.check(&slow_one).await else {
        panic!("a time limit is a failure");
    };
    assert_eq!(found.reason.as_deref(), Some("No answer within 1 s."));
    assert!(is_gone(&slow).await);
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
    let (seen, id, end) = (
        folder.path().join("seen"),
        folder.path().join("id"),
        folder.path().join("end"),
    );
    let script = install_check(
        folder.path(),
        "looks.sh",
        &format!(
            "env >{}; pwd >>{0}; echo $$ >{}\nwhile ! [ -e {} ]; do sleep 0.05; done\necho '{{\"up\": true}}'",
            seen.display(),
            id.display(),
            end.display()
        ),
    );
    // Its files are open: the database, and one of this test.
    let site = Site::new().await;
    let _file = fs::File::open(&script).unwrap();
    let checker = checker(folder.path());
    let looks = async {
        while !fs::read_to_string(&id).unwrap_or_default().ends_with('\n') {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if Path::new("/proc/self/fd").exists() {
            let id = fs::read_to_string(&id).unwrap();
            let is_database = |path: &PathBuf| path.to_string_lossy().contains("antilia");
            assert!(open_files("self", false).iter().any(is_database));
            // Whoever started this test may have left it some files that are for all.
            let given = open_files("self", true);
            for open in open_files(id.trim(), false) {
                let is_own = open.to_string_lossy().starts_with("pipe:") || open == script;
                assert!(is_own || given.contains(&open), "{}", open.display());
            }
        }
        fs::write(&end, "").unwrap();
    };
    let (outcome, ()) = tokio::join!(checked(&checker, "program-looks"), looks);
    assert!(matches!(outcome, Outcome::Found(found) if found.up));
    drop(site);

    let seen = fs::read_to_string(seen).unwrap();
    let (environment, folder) = seen.trim_end().rsplit_once('\n').unwrap();
    assert_eq!(folder, "/");
    for line in environment.lines() {
        let name = line.split('=').next().unwrap();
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
