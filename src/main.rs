//! Serves Antilia Status. Issue #19.
//!
//! `ANTILIA_LISTEN` is the address it listens on, `127.0.0.1:3000` unless set, and `ANTILIA_DATABASE` the SQLite file,
//! `antilia-status.db` in the current folder unless set.

use std::env;
use std::error::Error;
use std::net::SocketAddr;
use std::path::PathBuf;

use antilia_status::alerts::queue;
use antilia_status::bell::Bell;
use antilia_status::checks::Checker;
use antilia_status::login;
use antilia_status::scheduler;
use antilia_status::store::{self, Store};
use axum::Router;
use bails::Mode;
use bails_axum::RouterExt;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinSet;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let address: SocketAddr = match env::var("ANTILIA_LISTEN") {
        Ok(text) => text.parse().map_err(|error| format!("ANTILIA_LISTEN: {error}"))?,
        Err(_) => SocketAddr::from(([127, 0, 0, 1], 3000)),
    };
    // Whoever opens the pages may change the monitors, and has this machine connect where they say.
    if !address.ip().is_loopback() {
        return Err("ANTILIA_LISTEN: only this machine may reach it, as 127.0.0.1:3000, until there is a login".into());
    }
    let path = env::var_os("ANTILIA_DATABASE").map_or_else(|| PathBuf::from("antilia-status.db"), PathBuf::from);
    let store = Store::open(&path)
        .await
        .map_err(|error| format!("the database {} could not be opened: {error}", path.display()))?;

    if let Some(file) = login::offer_setup(&store, &path).await? {
        tracing::info!(
            "there is no administrator yet: create one at /sign-in, with the code in {}",
            file.display()
        );
    }

    let bell = Bell::default();
    let checker = Checker::default();
    let app = antilia_status::app(store.clone(), bell.clone(), checker.clone())
        .mode(Mode::Development)
        .build();
    let listener = tokio::net::TcpListener::bind(address).await?;
    let mut tasks = JoinSet::new();
    tasks.spawn(queue::send_alerts(store.clone(), checker.clone(), bell.clone()));
    tasks.spawn(store::remove_old_history(store.clone(), store::Keep::default()));
    tasks.spawn(queue::send_alerts(
        store.clone(),
        checker.clone(),
        bell.clone(),
        format!("http://{address}"),
    ));
    tasks.spawn(scheduler::check_monitors(store, checker, bell.clone()));
    tasks.spawn(scheduler::tell_pages(app.pusher(), bell));

    tracing::info!("listening on http://{}", listener.local_addr()?);
    let router = Router::new().bails(app.clone());
    let mut terminated = signal(SignalKind::terminate())?;
    axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminated.recv() => {}
            }
        })
        .await?;
    app.stop().await;
    tasks.shutdown().await;
    Ok(())
}
