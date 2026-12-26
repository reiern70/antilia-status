//! Plugins that are programs: the executable files of the [`folder`](crate::plugins::folder). `docs/plugins.md` tells how
//! one is spoken to.
//!
//! Such a program is trusted code: it makes its own connections, and only Linux keeps it from the server's files, as
//! [`confine`](crate::plugins::confine) tells. So only whoever owns the server installs one, and a file that others may
//! write is refused. What is bounded here is what a mistake in one may do: its time, its output, the processes it leaves,
//! and what it learns of the server without asking.

use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bails::BoxFuture;
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch};
use tokio::time::{sleep, timeout};

use crate::plugins::confine::Confinement;
use crate::plugins::last_words::LastWords;
use crate::plugins::protocol::{self, Described, Secrets};
use crate::plugins::settings::Settings;
use crate::plugins::{About, Asked, Outcome, Plugin};

/// How long a program may take to describe itself.
const DESCRIBE_LIMIT: Duration = Duration::from_secs(5);

/// The most bytes of an answer.
const MOST_OUTPUT: usize = 64 * 1024;

/// How long its output is still read once it ended, when a process that left its group holds it open.
const AFTER_ITS_END: Duration = Duration::from_millis(500);

/// What a program sees of the server's environment.
const ENVIRONMENT: [&str; 5] = ["PATH", "LANG", "TZ", "SSL_CERT_FILE", "SSL_CERT_DIR"];

/// An executable file.
#[derive(Debug)]
pub struct File {
    pub id: String,
    pub path: PathBuf,
    pub confinement: Arc<Confinement>,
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
    /// The plugin it is, for which it is run. The error says why it is none.
    pub async fn plugin(self: &Arc<Self>) -> Result<impl Plugin, String> {
        Ok(ProgramPlugin {
            described: self.describe().await?,
            file: self.clone(),
        })
    }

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
        let mut errors = LastWords::new(&self.id, secrets.clone());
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
    errors: &mut LastWords,
) -> Result<(), String> {
    read(pipe, end, |bytes| {
        errors.keep(bytes);
        Ok(())
    })
    .await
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
