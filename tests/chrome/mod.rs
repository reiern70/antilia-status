//! A site served on a port of this machine, and a headless Chrome that opens it.

use std::fmt::Display;
use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use bails::App;
use bails_axum::RouterExt;
use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
use chromiumoxide::cdp::browser_protocol::log::{EventEntryAdded, LogEntryLevel};
use chromiumoxide::cdp::js_protocol::runtime::EventExceptionThrown;
use chromiumoxide::listeners::EventStream;
use chromiumoxide::{BrowserConfig, Page};
use futures_util::{FutureExt, StreamExt};
use serde::de::DeserializeOwned;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

/// How long a test waits for what the page is to show.
const PATIENCE: Duration = Duration::from_secs(10);

/// A window's width and height, and whether it is a phone's.
#[derive(Clone, Copy, Debug)]
pub struct Window(pub i64, pub i64, pub bool);

pub const COMPUTER: Window = Window(1024, 768, false);
pub const PHONE: Window = Window(360, 640, true);

/// A tab of a browser of its own, on the site. What goes wrong in its pages fails the test in [`close`](Self::close).
pub struct Chrome {
    page: Page,
    browser: chromiumoxide::Browser,
    site: String,
    /// What the browser logs, as a file that is missing or what the page's Content Security Policy refused.
    log: EventStream<EventEntryAdded>,
    /// What the scripts throw and nobody catches.
    thrown: EventStream<EventExceptionThrown>,
    /// The server and the reader of the browser's messages.
    tasks: [JoinHandle<()>; 2],
    /// Holds the browser's profile, which goes with it.
    _profile: TempDir,
}

impl Chrome {
    /// Serves `app`, and starts Chrome with an empty tab.
    pub async fn on(app: App) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .bails(app)
            .into_make_service_with_connect_info::<SocketAddr>();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let profile = tempfile::tempdir().unwrap();
        let config = BrowserConfig::builder()
            .new_headless_mode()
            // It opens only the site of the test, and the sandbox needs what a machine of CI may not give.
            .no_sandbox()
            .user_data_dir(profile.path())
            .launch_timeout(Duration::from_secs(60))
            .viewport(None)
            .build()
            .expect("Chrome or Chromium is on the PATH, or at the path in CHROME");
        let (browser, mut messages) = chromiumoxide::Browser::launch(config).await.expect("Chrome starts");
        let reader = tokio::spawn(async move { while messages.next().await.is_some() {} });
        let page = browser.new_page("about:blank").await.unwrap();
        page.enable_log().await.unwrap();
        Self {
            log: page.event_listener().await.unwrap(),
            thrown: page.event_listener().await.unwrap(),
            page,
            browser,
            site,
            tasks: [server, reader],
            _profile: profile,
        }
    }

    pub async fn resize(&self, Window(width, height, phone): Window) {
        self.page
            .execute(SetDeviceMetricsOverrideParams::new(width, height, 1.0, phone))
            .await
            .unwrap();
    }

    /// Opens `path` of the site, and waits until it is loaded.
    pub async fn open(&self, path: &str) {
        let url = format!("{}{path}", self.site);
        timeout(PATIENCE, self.page.goto(url))
            .await
            .unwrap_or_else(|_| panic!("{path} is not loaded within {PATIENCE:?}"))
            .unwrap_or_else(|error| panic!("{path} does not open: {error}"));
    }

    /// The value of the JavaScript expression `script`.
    pub async fn eval<T: DeserializeOwned>(&self, script: &str) -> T {
        self.try_eval(script)
            .await
            .unwrap_or_else(|error| panic!("`{script}`: {error}"))
    }

    async fn try_eval<T: DeserializeOwned>(&self, script: &str) -> Result<T, String> {
        // A page that is being left may never answer.
        timeout(Duration::from_secs(2), self.page.evaluate_expression(script))
            .await
            .map_err(text)?
            .map_err(text)?
            .into_value()
            .map_err(text)
    }

    /// Waits until the JavaScript expression `condition` is true, whether the page changes or another one is loaded.
    pub async fn wait_for(&self, condition: &str) {
        let end = Instant::now() + PATIENCE;
        loop {
            let seen = self.try_eval::<bool>(condition).await;
            if seen == Ok(true) {
                return;
            }
            assert!(Instant::now() < end, "waited {PATIENCE:?} for `{condition}`: {seen:?}");
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// Clicks the middle of the element `selector` names, as a mouse does.
    pub async fn click(&self, selector: &str) {
        let element = self
            .page
            .find_element(selector)
            .await
            .unwrap_or_else(|error| panic!("no `{selector}` to click: {error}"));
        element
            .click()
            .await
            .unwrap_or_else(|error| panic!("`{selector}` takes no click: {error}"));
    }

    /// Fails when the page is wider than its window, which a phone would scroll sideways, and names what sticks out.
    pub async fn assert_fits(&self) {
        let wide: Vec<String> = self
            .eval(
                "(() => {
                    const root = document.documentElement;
                    if (root.scrollWidth <= root.clientWidth) return [];
                    return [location.pathname, ...[...document.body.querySelectorAll('*')]
                        .filter((element) => element.getBoundingClientRect().right > root.clientWidth + 1)
                        .map((element) => element.outerHTML.slice(0, 120))];
                })()",
            )
            .await;
        assert!(wide.is_empty(), "wider than the window: {wide:#?}");
    }

    /// The errors of the pages since the last call.
    pub async fn errors(&mut self) -> Vec<String> {
        // Its answer comes after what the browser told before it.
        let _: bool = self.eval("true").await;
        let mut errors = Vec::new();
        while let Some(Some(event)) = self.log.next().now_or_never() {
            let entry = &event.entry;
            let url = entry.url.as_deref().unwrap_or_default();
            // Chrome asks for the icon by itself, and the site has none yet.
            if entry.level == LogEntryLevel::Error && !url.ends_with("/favicon.ico") {
                errors.push(format!("{} {url}", entry.text));
            }
        }
        while let Some(Some(event)) = self.thrown.next().now_or_never() {
            let details = &event.exception_details;
            let thrown = details.exception.as_ref().and_then(|thrown| thrown.description.clone());
            errors.push(thrown.unwrap_or_else(|| details.text.clone()));
        }
        errors
    }

    /// Closes the browser. Fails when a page had an error that [`errors`](Self::errors) did not give before.
    pub async fn close(mut self) {
        let errors = self.errors().await;
        self.browser.close().await.unwrap();
        self.browser.wait().await.unwrap();
        assert!(errors.is_empty(), "the pages have errors: {errors:#?}");
    }
}

impl Drop for Chrome {
    /// The browser is killed with its handle, when the test failed before it closed it.
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn text(error: impl Display) -> String {
    error.to_string()
}
