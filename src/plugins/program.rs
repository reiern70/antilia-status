//! Plugins that are programs: the executable files of the folder that `ANTILIA_PLUGINS` names. `docs/plugins.md` tells
//! how one is spoken to.
//!
//! Such a program is trusted code: it makes its own connections, and only Linux keeps it from the server's files, as
//! [`confine`](crate::plugins::confine) tells. So only whoever owns the server installs one, and a file that others may
//! write is refused. What is bounded here is what a mistake in one may do: its time, its output, the processes it leaves,
//! and what it learns of the server without asking.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bails::BoxFuture;
use rustix::process::{Pid, Signal, geteuid, kill_process_group};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::runtime::Handle;
use tokio::sync::{OnceCell, oneshot, watch};
use tokio::time::{sleep, timeout};

use crate::plugins::confine::Confinement;
use crate::plugins::protocol::{self, Described, Secrets};
use crate::plugins::settings::Settings;
use crate::plugins::{About, Asked, Outcome, Plugin};

/// What the ids of these plugins begin with, so that none takes the place of one that is compiled in.
const PREFIX: &str = "program-";

/// The most characters of a file's name without its extension.
const LONGEST_NAME: usize = 60;

/// How long a program may take to describe itself.
const DESCRIBE_LIMIT: Duration = Duration::from_secs(5);

/// The most bytes of an answer.
const MOST_OUTPUT: usize = 64 * 1024;

/// How much of the end of its error output goes to the log.
const LAST_ERRORS: usize = 4 * 1024;

/// How long its output is still read once it ended, when a process that left its group holds it open.
const AFTER_ITS_END: Duration = Duration::from_millis(500);

/// What a program sees of the server's environment.
const ENVIRONMENT: [&str; 5] = ["PATH", "LANG", "TZ", "SSL_CERT_FILE", "SSL_CERT_DIR"];

/// The programs of a folder.
#[derive(Default)]
pub struct Programs {
    /// By their ids.
    found: BTreeMap<String, Program>,
    /// Why the folder is not used.
    refused: Option<String>,
    confinement: Arc<Confinement>,
}

/// A program, or a name in the folder that cannot be one.
pub struct Program {
    /// Set once it has described itself, or could not be used, for the reason.
    described: OnceCell<Result<Arc<dyn Plugin>, String>>,
    file: Arc<File>,
}

/// An executable file.
#[derive(Debug)]
struct File {
    id: String,
    path: PathBuf,
    confinement: Arc<Confinement>,
}

impl Programs {
    /// Looks for the programs of `folder`, and runs none. What it does not take is told in the log.
    pub fn of(folder: &Path) -> Self {
        let refused = |why: String| {
            tracing::error!("no plugin of the folder {} is used: {why}", folder.display());
            Self {
                refused: Some(format!("The folder of the plugins is not used: {why}.")),
                ..Self::default()
            }
        };
        let folder = match std::path::absolute(folder).and_then(|folder| {
            fs::read_dir(&folder)?;
            Ok(folder)
        }) {
            Ok(folder) => folder,
            Err(error) => return refused(error.to_string()),
        };
        if let Err(why) = only_owner_writes(&folder) {
            return refused(why);
        }
        let entries = match fs::read_dir(&folder).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
            Ok(entries) => entries,
            Err(error) => return refused(error.to_string()),
        };
        let mut paths: Vec<PathBuf> = entries.iter().map(fs::DirEntry::path).collect();
        paths.sort();
        let confinement = Arc::new(Confinement::of(&folder));
        let mut found: BTreeMap<String, Program> = BTreeMap::new();
        for path in paths {
            // Follows a link: what counts is the file it leads to.
            let is_program = fs::metadata(&path).is_ok_and(|file| file.is_file() && file.mode() & 0o111 != 0);
            let is_hidden = path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
            if !is_program || is_hidden {
                tracing::debug!("{} is not a plugin: not an executable file", path.display());
                continue;
            }
            let Some(name) = name_of(&path) else {
                tracing::error!(
                    "{} is not used as a plugin: its name has something else than letters, digits, - and _ before its \
                     extension, or more than {LONGEST_NAME} of them",
                    path.display()
                );
                continue;
            };
            let id = format!("{PREFIX}{name}");
            if let Some(other) = found.get_mut(&id) {
                tracing::error!(
                    "neither {} nor {} is used as a plugin: their names differ in the extension alone",
                    other.file.path.display(),
                    path.display()
                );
                other.described = OnceCell::new_with(Some(Err("two files have its name".into())));
                continue;
            }
            let described = match only_owner_writes(&path) {
                Ok(()) => OnceCell::new(),
                Err(why) => {
                    tracing::error!("{} is not used as a plugin: {why}", path.display());
                    OnceCell::new_with(Some(Err(why)))
                }
            };
            let file = Arc::new(File {
                id: id.clone(),
                path,
                confinement: confinement.clone(),
            });
            found.insert(id, Program { described, file });
        }
        Self {
            found,
            refused: None,
            confinement,
        }
    }

    /// Those there are, by their ids, usable or not.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Program)> {
        self.found.iter().map(|(id, program)| (id.as_str(), program))
    }

    pub fn get(&self, id: &str) -> Option<&Program> {
        self.found.get(id)
    }

    /// What they may read and run.
    pub fn confinement(&self) -> &Confinement {
        &self.confinement
    }

    /// Why the plugin `id` is not there, when it is for the folder.
    pub fn missing(&self, id: &str) -> Option<&str> {
        self.refused.as_deref().filter(|_| id.starts_with(PREFIX))
    }
}

impl Program {
    /// The plugin, once it has described itself; or why it cannot be used. `None` until then.
    pub fn known(&self) -> Option<&Result<Arc<dyn Plugin>, String>> {
        self.described.get()
    }

    /// The same, for which it is run, once for all who ask.
    pub async fn describe(&self) -> &Result<Arc<dyn Plugin>, String> {
        self.described
            .get_or_init(async || match self.file.describe().await {
                Ok(described) => Ok(Arc::new(ProgramPlugin {
                    file: self.file.clone(),
                    described,
                }) as Arc<dyn Plugin>),
                Err(why) => Err(why),
            })
            .await
    }
}

/// The name of the program at `path`, without its extension.
fn name_of(path: &Path) -> Option<&str> {
    let name = path.file_stem().and_then(OsStr::to_str)?;
    let good = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    (!name.is_empty() && name.len() <= LONGEST_NAME && name.bytes().all(good)).then_some(name)
}

/// Whether nobody but root and the server's user may change what `path` leads to: neither the file, nor a folder on the
/// way to it, where another file could take its place. In a folder with the sticky bit, as `/tmp`, nobody may do that to
/// a file of others.
fn only_owner_writes(path: &Path) -> Result<(), String> {
    let path = path.canonicalize().map_err(|error| error.to_string())?;
    for (depth, part) in path.ancestors().enumerate() {
        let found = fs::metadata(part).map_err(|error| error.to_string())?;
        if found.uid() != 0 && found.uid() != geteuid().as_raw() {
            return Err(format!(
                "{} belongs to another user than root and the server's",
                part.display()
            ));
        }
        let is_shared = depth > 0 && found.mode() & 0o1000 != 0;
        if found.mode() & 0o022 != 0 && !is_shared {
            return Err(format!("others than its owner may write {}", part.display()));
        }
    }
    Ok(())
}

/// A program that has described itself.
struct ProgramPlugin {
    file: Arc<File>,
    described: Described,
}

impl Plugin for ProgramPlugin {
    fn about(&self) -> &About {
        &self.described.about
    }

    fn address(&self, settings: &Settings) -> String {
        self.described.address(settings)
    }

    fn check<'a>(&'a self, asked: Asked<'a>) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let secrets = self.described.secrets(asked.settings);
            let began = Instant::now();
            match self.file.run("check", protocol::request(&asked), &secrets).await {
                Ok(answer) => {
                    let took = u32::try_from(began.elapsed().as_millis()).unwrap_or(u32::MAX);
                    protocol::outcome(&answer, &secrets, asked.checked_at, took)
                }
                Err(why) => Outcome::CannotCheck(format!("The plugin cannot be used: {why}.")),
            }
        })
    }
}

impl File {
    async fn describe(&self) -> Result<Described, String> {
        let no_secrets = Secrets::default();
        let run = self.run("describe", String::new(), &no_secrets);
        let answer = timeout(DESCRIBE_LIMIT, run)
            .await
            .map_err(|_| format!("it did not describe itself within {} s", DESCRIBE_LIMIT.as_secs()))??;
        Described::read(&self.id, &answer)
    }

    /// Runs it once with `word` as its argument and `input` to read, and gives what it wrote. Dropped, it kills it. The
    /// error is for a page: it has nothing of what the program wrote.
    async fn run(&self, word: &str, input: String, secrets: &Secrets) -> Result<Vec<u8>, String> {
        let mut running = self.start(word).await?;
        let child = &mut running.child;
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let mut answer = Vec::new();
        let mut errors = LastErrors {
            id: &self.id,
            secrets,
            kept: Vec::new(),
            is_cut: false,
        };
        let (ended, end) = watch::channel(false);

        let write = async {
            if let Some(mut stdin) = stdin {
                // A program may end without reading it.
                let _ = stdin.write_all(input.as_bytes()).await;
            }
            Ok(())
        };
        let read = read(stdout, end.clone(), |bytes| {
            answer.extend_from_slice(bytes);
            if answer.len() > MOST_OUTPUT {
                return Err(format!("it wrote more than {} KiB", MOST_OUTPUT / 1024));
            }
            Ok(())
        });
        let read_errors = read_errors(stderr, end, &mut errors);
        let wait = async {
            let status = running.ended().await;
            let _ = ended.send(true);
            status
        };
        // The first that fails drops the others, and with them the program.
        let ((), (), (), status) = tokio::try_join!(write, read, read_errors, wait)?;
        match (status.code(), status.signal()) {
            (Some(0), _) => Ok(answer),
            (Some(code), _) => Err(format!("it ended with the exit code {code}")),
            (None, signal) => Err(format!("it was ended by the signal {}", signal.unwrap_or_default())),
        }
    }

    /// Starts it on a thread of its own, which is restricted for good and ends: never one that is used again.
    async fn start(&self, word: &str) -> Result<Running, String> {
        let (tell, told) = oneshot::channel();
        let (mut command, runtime) = (self.command(word), Handle::current());
        let (confinement, path) = (self.confinement.clone(), self.path.clone());
        let start = move || {
            let started = confinement.restrict_this_thread(&path).and_then(|_| {
                // Its pipes and its end are waited for by the runtime, not by this thread.
                let _runtime = runtime.enter();
                let child = command.spawn();
                child
                    .map(Running::new)
                    .map_err(|error| format!("it could not be started: {error}"))
            });
            // When nobody waits any more, it is dropped, and so killed.
            let _ = tell.send(started);
        };
        std::thread::Builder::new()
            .name("plugin".into())
            .spawn(start)
            .map_err(|error| format!("it could not be started: {error}"))?;
        told.await.map_err(|_| "it could not be started".to_owned())?
    }

    /// What starts it. Every open file of the server is closed for it but its three pipes, as Rust opens them all so.
    fn command(&self, word: &str) -> Command {
        let mut command = Command::new(&self.path);
        command
            .arg(word)
            .current_dir("/")
            .env_clear()
            .envs(
                ENVIRONMENT
                    .iter()
                    .filter_map(|name| Some((name, std::env::var_os(name)?))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        command
    }
}

/// Gives what comes from `pipe` to `take`, until its end, or a moment after that of the program.
async fn read(
    pipe: Option<impl AsyncRead + Unpin>,
    mut end: watch::Receiver<bool>,
    mut take: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let Some(mut pipe) = pipe else {
        return Ok(());
    };
    let too_long = async {
        let _ = end.wait_for(|ended| *ended).await;
        sleep(AFTER_ITS_END).await;
    };
    tokio::pin!(too_long);
    let mut bytes = [0; 4096];
    loop {
        tokio::select! {
            got = pipe.read(&mut bytes) => match got {
                Ok(0) | Err(_) => return Ok(()),
                Ok(count) => take(&bytes[..count])?,
            },
            () = &mut too_long => return Ok(()),
        }
    }
}

async fn read_errors(
    pipe: Option<impl AsyncRead + Unpin>,
    end: watch::Receiver<bool>,
    errors: &mut LastErrors<'_>,
) -> Result<(), String> {
    read(pipe, end, |bytes| {
        errors.keep(bytes);
        Ok(())
    })
    .await
}

/// The end of what a program wrote as its errors. Dropped, also when the program's time is over, it goes to the log.
struct LastErrors<'a> {
    id: &'a str,
    secrets: &'a Secrets,
    kept: Vec<u8>,
    /// Whether something before it was dropped.
    is_cut: bool,
}

impl LastErrors<'_> {
    fn keep(&mut self, bytes: &[u8]) {
        self.kept.extend_from_slice(bytes);
        if let Some(more) = self.kept.len().checked_sub(LAST_ERRORS).filter(|more| *more > 0) {
            self.kept.drain(..more);
            self.is_cut = true;
        }
    }

    /// What is told of it. The first line of what was cut may begin within a secret, which would not be found then.
    fn told(&self) -> String {
        let text = String::from_utf8_lossy(&self.kept);
        let whole = match (self.is_cut, text.split_once('\n')) {
            (false, _) => &*text,
            (true, Some((_, whole))) => whole,
            (true, None) => "",
        };
        self.secrets.taken_out(whole.trim_end())
    }
}

impl Drop for LastErrors<'_> {
    fn drop(&mut self) {
        let told = self.told();
        if !told.is_empty() {
            // As `Debug` writes it, in one line: a program is not to write lines of the log.
            tracing::warn!("the plugin “{}” wrote: {told:?}", self.id);
        }
    }
}

/// A program that runs, in a group of its own with the processes it starts. All of them are killed when it ends, and when
/// this is dropped.
struct Running {
    child: Child,
    /// `None` once they were killed: the number may be another one's then.
    group: Option<Pid>,
}

impl Running {
    fn new(child: Child) -> Self {
        let group = child.id().and_then(|id| i32::try_from(id).ok()).and_then(Pid::from_raw);
        Self { child, group }
    }

    async fn ended(&mut self) -> Result<ExitStatus, String> {
        let status = self.child.wait().await;
        self.kill_group();
        status.map_err(|error| format!("its end was not seen: {error}"))
    }

    fn kill_group(&mut self) {
        if let Some(group) = self.group.take() {
            // It fails when none is left.
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.kill_group();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_plain() {
        for (path, name) in [
            ("/a/ping", Some("ping")),
            ("/a/free_space.py", Some("free_space")),
            ("/a/a.b.sh", None),
            ("/a/a b", None),
            ("/a/ñ.sh", None),
        ] {
            assert_eq!(name_of(Path::new(path)), name, "{path}");
        }
        assert_eq!(name_of(Path::new(&"a".repeat(61))), None);
    }

    #[test]
    fn the_end_of_the_errors_is_kept_without_half_a_secret() {
        let described = Described::read(
            "a",
            br#"{"protocol":1,"name":"A","settings":[{"id":"key","type":"secret","label":"Key"}]}"#,
        );
        let secrets = described.unwrap().secrets(&Settings::default().with("key", "hunter2"));
        let told = |text: String| {
            let mut errors = LastErrors {
                id: "a",
                secrets: &secrets,
                kept: Vec::new(),
                is_cut: false,
            };
            for bytes in text.as_bytes().chunks(1000) {
                errors.keep(bytes);
            }
            errors.told()
        };
        assert_eq!(told("the key hunter2\n".into()), "the key …");
        let rest = "x".repeat(LAST_ERRORS - 8);
        // The cut falls within the first secret.
        assert_eq!(told(format!("hunter2\nab{rest}")), format!("ab{rest}")[..].to_owned());
        assert_eq!(told(format!("hunter2 {rest}ab\nend")), "end");
        assert_eq!(told("hunter2".repeat(1000)), "");
    }
}
