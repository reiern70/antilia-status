//! Serves Antilia Status. Issue #19. `docs/installing.md` tells its settings, which `config` reads.

use std::env;
use std::error::Error;
use std::io::{self, IsTerminal, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use antilia_status::alerts::queue;
use antilia_status::bell::Bell;
use antilia_status::checks::Checker;
use antilia_status::config::{DataFolder, Settings};
use antilia_status::login;
use antilia_status::plugins::Plugins;
use antilia_status::plugins::confine::{Confinement, Kept, hide_this_process, is_root};
use antilia_status::plugins::program::Programs;
use antilia_status::scheduler;
use antilia_status::store::{self, Store};
use axum::Router;
use axum::http::StatusCode;
use axum::http::header::CACHE_CONTROL;
use axum::response::IntoResponse;
use axum::routing::get;
use bails::headers::{Hsts, SecurityHeaders};
use bails::https::Https;
use bails::{AppBuilder, Mode};
use bails_axum::RouterExt;
use bails_sqlx::SqliteStore;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing_subscriber::EnvFilter;

const USAGE: &str = "\
Usage: antilia-status            serves the pages and checks the monitors
       antilia-status health     asks the one that runs whether it is well
       antilia-status --version

Its settings are environment variables: see docs/installing.md.";

/// Where a program that watches this one asks whether it is well.
const HEALTH: &str = "/health";

/// How long the database may take to tell that it is there.
const HEALTH_LIMIT: Duration = Duration::from_secs(2);

/// How long the open connections may take to end when the program stops. Those of the pages that wait for a push never
/// end by themselves. Docker kills a program 10 seconds after it asked it to stop.
const STOP_LIMIT: Duration = Duration::from_secs(5);

/// How long the databases may take to close after that.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1);
    let command = arguments.next();
    let command = command.as_ref().map(|command| command.to_str().unwrap_or_default());
    let done = match (command, arguments.next()) {
        (None, _) => run(),
        (Some("health"), None) => ask_health(),
        (Some("--version"), None) => {
            println!("antilia-status {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        (Some("--help"), None) => {
            println!("{USAGE}");
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("antilia-status: {error}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn run() -> Result<(), Box<dyn Error>> {
    // Before any other process runs that could look.
    hide_this_process();
    // Heard from the start: the first process of a container is not stopped by a signal it does not listen to.
    let mut interrupted = signal(SignalKind::interrupt())?;
    let mut terminated = signal(SignalKind::terminate())?;
    let stop = async move {
        tokio::select! {
            _ = interrupted.recv() => {}
            _ = terminated.recv() => {}
        }
    };

    let settings = Settings::read(env::vars_os())?;
    let filter = EnvFilter::try_new(&settings.log).map_err(|_| "ANTILIA_LOG: not a level, as info or warn")?;
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(io::stdout().is_terminal())
        .init();
    for name in &settings.unknown {
        tracing::warn!("{name} is not a setting, and changes nothing");
    }

    let listener = TcpListener::bind(settings.listen)
        .await
        .map_err(|error| format!("ANTILIA_LISTEN: {}: {error}", settings.listen))?;
    serve(&settings, listener, stop).await
}

/// Checks the monitors and answers on `listener` until `stop` is ready, or until a background task ends, which is an
/// error: whoever started the program starts it again, rather than have it answer without checking anything.
async fn serve(
    settings: &Settings,
    listener: TcpListener,
    stop: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let folder = DataFolder::open(&settings.data)?;
    let secret = settings.secret(&folder)?;
    let path = folder.database()?;
    let store = Store::open(&path)
        .await
        .map_err(|error| format!("the database {} could not be opened: {error}", path.display()))?;
    if let Some(file) = login::offer_setup(&store, &path).await? {
        tracing::info!(
            "there is no administrator yet: create one at {}/sign-in, with the code in {}",
            settings.origin(),
            file.display()
        );
    }
    let path = folder.sessions()?;
    let sessions = open_sessions(&path)
        .await
        .map_err(|error| format!("the database {} could not be opened: {error}", path.display()))?;

    let bell = Bell::default();
    let plugins = match &settings.plugins {
        Some(folder) => {
            let programs = Programs::of(folder);
            if programs.iter().next().is_some() {
                tell_confinement(programs.confinement(), settings);
            }
            Plugins::built_in().with_programs(programs)
        }
        None => Plugins::built_in(),
    };
    // Dropped with everything else, it stops those that still run.
    let _describing = describe(&plugins, &store);
    let checker = Checker {
        plugins,
        policy: settings.policy.clone(),
        ..Checker::default()
    };
    let app = antilia_status::app(store.clone(), bell.clone(), checker.clone())
        .mode(Mode::Production)
        .secret(secret)
        .session_store(sessions.sessions())
        .store(sessions.clone())
        .stop_timeout(CLOSE_LIMIT);
    let app = at_public_address(app, settings).build();

    let mut tasks = JoinSet::new();
    tasks.spawn(queue::send_alerts(
        store.clone(),
        checker.clone(),
        bell.clone(),
        settings.origin(),
    ));
    tasks.spawn(scheduler::check_monitors(store.clone(), checker, bell.clone()));
    tasks.spawn(scheduler::follow_maintenance(store.clone(), bell.clone()));
    tasks.spawn(store::remove_old_history(store.clone(), store::Keep::default()));
    tasks.spawn(scheduler::tell_pages(app.pusher(), bell));
    let cleanup = sessions.spawn_cleanup(Duration::from_secs(60));

    let asked = store.clone();
    let router = Router::new()
        .route(HEALTH, get(move || health(asked.clone())))
        .bails(app.clone());
    let (stopping, stopped) = oneshot::channel::<()>();
    let mut serving = Box::pin(
        axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .into_future(),
    );
    tracing::info!("listening on {}, for {}", settings.listen, settings.origin());

    let ended = tokio::select! {
        ended = &mut serving => return Err(ended.err().map_or("the server ended".into(), Into::into)),
        _ = tasks.join_next() => Err("a background task ended".into()),
        () = stop => Ok(()),
    };
    tracing::info!("stopping");
    let _ = stopping.send(());
    tasks.shutdown().await;
    if timeout(STOP_LIMIT, serving).await.is_err() {
        tracing::info!("closing the connections that are still open");
    }
    app.stop().await;
    cleanup.abort();
    let closed = async {
        store.pool().close().await;
        sessions.pool().close().await;
    };
    if timeout(CLOSE_LIMIT, closed).await.is_err() {
        tracing::warn!("the databases were still in use");
    }
    ended
}

/// Tells in the log how well the plugins that are programs are kept from what the server keeps for itself.
fn tell_confinement(confinement: &Confinement, settings: &Settings) {
    let (data, file) = (settings.data.as_path(), settings.file.as_deref());
    match confinement.tried() {
        Ok(Kept::Whole) => {
            tracing::info!("the plugins that are programs can neither read nor write the files of the server");
        }
        Ok(Kept::Partly(why)) => {
            tracing::warn!("the plugins that are programs are kept from the files of the server only in part. {why}");
        }
        Ok(Kept::Not(why)) => {
            tracing::warn!("nothing keeps the plugins that are programs from the files of the server. {why}");
            return;
        }
        Err(why) => tracing::error!("no plugin that is a program will run: {why}"),
    }
    for path in [Some(data), file].into_iter().flatten() {
        if let Some(allowed) = confinement.does_not_cover(path) {
            tracing::warn!(
                "the plugins that are programs can read {}, as they may read all of {}: move it elsewhere",
                path.display(),
                allowed.display()
            );
        }
    }
    if is_root() {
        tracing::warn!("this server is root, and so are its plugins that are programs: run it as a user of its own");
    }
}

/// Has the programs of `plugins` describe themselves, beside each other: neither the pages nor the other monitors wait for
/// one that is slow. The log tells what became of each.
fn describe(plugins: &Plugins, store: &Store) -> JoinSet<()> {
    let mut describing = JoinSet::new();
    let ids: Vec<String> = plugins.programs().iter().map(|(id, _)| id.to_owned()).collect();
    for id in ids {
        let (programs, store) = (plugins.programs().clone(), store.clone());
        describing.spawn(async move {
            let Some(program) = programs.get(&id) else {
                return;
            };
            match program.describe().await {
                Ok(plugin) => tracing::info!("the plugin “{id}” is there: {}", plugin.about().name),
                Err(why) => match store.count_monitors_of(&id).await {
                    Ok(count) => {
                        tracing::error!(
                            "the plugin “{id}” cannot be used, nor the {count} monitors that need it: {why}"
                        );
                    }
                    Err(error) => tracing::error!("the plugin “{id}” cannot be used: {why}; its monitors: {error}"),
                },
            }
        });
    }
    describing
}

/// The most pages of 4 KiB of the file of the sessions, 512 MiB.
const SESSIONS_LIMIT: &str = "131072";

/// Opens the store of the sessions and the open pages. In a file of its own, it never has a check wait. The file has a
/// limit: whoever asks for page after page without a cookie has one session kept for each, and is to fill neither the
/// disk nor, with it, the database of the checks.
async fn open_sessions(path: &Path) -> Result<SqliteStore, Box<dyn Error>> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .pragma("max_page_count", SESSIONS_LIMIT)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await?;
    let store = SqliteStore::new(pool);
    store.create_table().await?;
    Ok(store)
}

/// Has `app` write its public address, and answer over HTTPS alone when that address is.
fn at_public_address(app: AppBuilder, settings: &Settings) -> AppBuilder {
    let app = app.public_origin(&settings.origin());
    let url = &settings.public_url;
    let Some(host) = url.host_str().filter(|_| url.scheme() == "https") else {
        return app;
    };
    let https = Https::host(host)
        .port(url.port().unwrap_or(443))
        .everywhere()
        .behind_proxy(settings.proxies.iter().copied());
    // A day, renewed by each visit: a browser that was told does not go back to plain HTTP before.
    let hsts = Hsts::max_age(Duration::from_secs(24 * 60 * 60));
    app.https(https).security_headers(SecurityHeaders::default().hsts(hsts))
}

/// Whether the database answers. Anyone may ask, so it tells no more; and over plain HTTP, since whoever asks is not
/// behind the proxy.
async fn health(store: Store) -> impl IntoResponse {
    let read = sqlx::query("SELECT count(*) FROM sqlite_schema").execute(store.pool());
    let (status, text) = match timeout(HEALTH_LIMIT, read).await {
        Ok(Ok(_)) => (StatusCode::OK, "ok\n"),
        Ok(Err(error)) => {
            tracing::error!("the database does not answer: {error}");
            (StatusCode::SERVICE_UNAVAILABLE, "the database does not answer\n")
        }
        Err(_) => {
            tracing::error!("the database does not answer in time");
            (StatusCode::SERVICE_UNAVAILABLE, "the database does not answer\n")
        }
    };
    (status, [(CACHE_CONTROL, "no-store")], text)
}

/// Asks the program that runs with the same settings whether it is well, for an image that holds no other program to
/// ask with.
fn ask_health() -> Result<(), Box<dyn Error>> {
    let mut address = Settings::read(env::vars_os())?.listen;
    if address.ip().is_unspecified() {
        address.set_ip(match address.ip() {
            IpAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        });
    }
    let limit = Duration::from_secs(4);
    #[expect(clippy::disallowed_methods, reason = "it asks this program itself")]
    let mut stream = TcpStream::connect_timeout(&address, limit)?;
    stream.set_read_timeout(Some(limit))?;
    stream.set_write_timeout(Some(limit))?;
    write!(
        stream,
        "GET {HEALTH} HTTP/1.1\r\nhost: {address}\r\nconnection: close\r\n\r\n"
    )?;
    let mut answer = [0; 12];
    stream.read_exact(&mut answer)?;
    if &answer != b"HTTP/1.1 200" {
        return Err("it is not well".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn settings(folder: &Path, given: &[(&str, &str)]) -> Settings {
        let folder = [("ANTILIA_DATA", folder.to_str().unwrap())];
        Settings::read(
            given
                .iter()
                .chain(&folder)
                .map(|(name, value)| (name.into(), value.into())),
        )
        .unwrap()
    }

    /// What `address` answers to a `GET` of `path` with `headers`.
    async fn ask(address: SocketAddr, path: &str, headers: &str) -> String {
        #[expect(clippy::disallowed_methods, reason = "it asks this program itself")]
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nhost: forged.example\r\nconnection: close\r\n{headers}\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer.to_ascii_lowercase()
    }

    /// Serves with `settings` while `during` asks.
    async fn while_serving<F: Future<Output = ()>>(settings: &Settings, during: impl FnOnce(SocketAddr) -> F) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        serve(settings, listener, during(address)).await.unwrap();
    }

    #[tokio::test]
    async fn behind_a_proxy_only_https_is_answered() {
        let folder = tempfile::tempdir().unwrap();
        let settings = settings(
            folder.path(),
            &[("ANTILIA_PUBLIC_URL", "https://status.example.com:8443")],
        );
        while_serving(&settings, async |address| {
            let plain = ask(address, "/sign-in", "").await;
            assert!(plain.starts_with("http/1.1 308"), "{plain}");
            assert!(
                plain.contains("location: https://status.example.com:8443/sign-in\r\n"),
                "{plain}"
            );

            let secure = ask(address, "/sign-in", "x-forwarded-proto: https\r\n").await;
            assert!(secure.starts_with("http/1.1 200"), "{secure}");
            assert!(
                secure.contains("strict-transport-security: max-age=86400\r\n"),
                "{secure}"
            );
            assert!(secure.contains("content-security-policy: "), "{secure}");

            let admin = ask(address, "/admin", "x-forwarded-proto: https\r\n").await;
            assert!(admin.starts_with("http/1.1 30"), "{admin}");
            assert!(admin.contains("/sign-in"), "{admin}");

            let health = ask(address, HEALTH, "").await;
            assert!(health.starts_with("http/1.1 200"), "{health}");
            assert!(health.ends_with("\r\n\r\nok\n"), "{health}");
        })
        .await;
    }

    #[tokio::test]
    async fn a_proxy_that_is_not_named_is_not_believed() {
        let folder = tempfile::tempdir().unwrap();
        let settings = settings(
            folder.path(),
            &[
                ("ANTILIA_PUBLIC_URL", "https://status.example.com"),
                ("ANTILIA_PROXIES", "192.0.2.1"),
            ],
        );
        while_serving(&settings, async |address| {
            let answer = ask(address, "/sign-in", "x-forwarded-proto: https\r\n").await;
            assert!(answer.starts_with("http/1.1 308"), "{answer}");
        })
        .await;
    }

    #[tokio::test]
    async fn the_sessions_do_not_fill_the_disk() {
        let folder = tempfile::tempdir().unwrap();
        let path = DataFolder::open(folder.path()).unwrap().sessions().unwrap();
        let sessions = open_sessions(&path).await.unwrap();
        let mut sizes = Vec::new();
        for pragma in ["PRAGMA max_page_count", "PRAGMA page_size"] {
            let size: i64 = sqlx::query_scalar(pragma).fetch_one(sessions.pool()).await.unwrap();
            sizes.push(size);
        }
        assert_eq!(sizes[0] * sizes[1], 512 * 1024 * 1024);
    }

    #[tokio::test]
    async fn a_database_that_does_not_answer_is_not_well() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(&folder.path().join("antilia.db")).await.unwrap();
        assert_eq!(health(store.clone()).await.into_response().status(), StatusCode::OK);
        store.pool().close().await;
        assert_eq!(
            health(store).await.into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
}
