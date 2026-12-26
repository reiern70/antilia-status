//! The list of the monitors. Issue #8.

use bails::{
    BoxFuture, Component, ComponentExt, Container, DataPage, EventContext, FeedbackPanel, Handle, InState, Label, Link,
    ListView, Loaded, PageContext, PageLink, Result, TextField, lens, template,
};
use serde::{Deserialize, Serialize};

use crate::bell::Bell;
use crate::monitor::Kind;
use crate::pages::monitor::MonitorPage;
use crate::pages::monitor_form::{MonitorFormPage, MonitorFormParams, span};
use crate::pages::{Id, admin_layout, database, store};
use crate::store::Listed;

/// How many monitors the page shows. A search finds the others.
const SHOWN: usize = 200;

const LIST: Handle = Handle::new();
const MESSAGES: Handle = Handle::new();

#[template("monitors.html")]
struct MonitorsView;

/// What the page keeps between requests.
#[derive(Default, Serialize, Deserialize)]
pub struct Browsing {
    search: String,
}

/// The monitors found, one more than are shown when there are more.
pub struct Found(Vec<Listed>);

type Shown = Loaded<Browsing, Found>;

pub struct MonitorsPage;

impl DataPage for MonitorsPage {
    type Params = ();
    type State = Browsing;
    type Data = Found;

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<Browsing> {
        Ok(Browsing::default())
    }

    async fn load(browsing: &Browsing, cx: &PageContext<'_>) -> Result<Found> {
        store(cx.extension())?
            .monitors_with(&browsing.search, SHOWN as u32 + 1)
            .await
            .map(Found)
            .map_err(database)
    }

    fn build(_page: &Shown) -> Box<dyn Component<Shown>> {
        Box::new(MonitorsView {
            layout: admin_layout(),
            messages: FeedbackPanel::new().handle(MESSAGES),
            search: TextField::new(InState(lens!(Browsing => search)))
                .max_length(100)
                .on_change(|_: &mut Shown, cx| cx.add(&LIST)),
            add: PageLink::to::<MonitorFormPage>(|_: &Shown| MonitorFormParams::default()),
            list: Container::new(monitors_view::List {
                empty: Container::empty()
                    .visible_when(|page: &Shown| page.data().0.is_empty() && page.search.is_empty()),
                none: Container::empty()
                    .visible_when(|page: &Shown| page.data().0.is_empty() && !page.search.is_empty()),
                rows: ListView::new(
                    |page: &Shown| {
                        let rows = page.data().0.iter().take(SHOWN);
                        rows.map(|row| row.monitor.id).collect::<Vec<_>>()
                    },
                    |id: i64| monitors_view::list::Rows {
                        open: PageLink::to::<MonitorPage>(move |_: &Shown| Id { id }).with_children(
                            monitors_view::list::rows::Open {
                                name: Label::new(move |page: &Shown| of(page, id, |row| row.monitor.name.clone())),
                            },
                        ),
                        address: Label::new(move |page: &Shown| of(page, id, address)),
                        state: Label::new(move |page: &Shown| of(page, id, |row| state(row).0.to_owned()))
                            .set_attribute("class", move |page: &Shown| of(page, id, |row| state(row).1.to_owned())),
                        every: Label::new(move |page: &Shown| {
                            of(page, id, |row| format!("Every {}", span(row.monitor.interval_s)))
                        }),
                        edit: PageLink::to::<MonitorFormPage>(move |_: &Shown| MonitorFormParams {
                            id: Some(id),
                            kind: None,
                        }),
                        pause: Link::new_async(pause(id, true)).visible_when(move |page: &Shown| !paused(page, id)),
                        resume: Link::new_async(pause(id, false)).visible_when(move |page: &Shown| paused(page, id)),
                        delete: Link::new_async(delete(id)),
                    },
                ),
                more: Container::empty().visible_when(|page: &Shown| page.data().0.len() > SHOWN),
            })
            .handle(LIST),
        })
    }
}

/// What `read` gives of the monitor `id`, of those loaded.
fn of(page: &Shown, id: i64, read: impl Fn(&Listed) -> String) -> String {
    let row = page.data().0.iter().find(|row| row.monitor.id == id);
    row.map(read).unwrap_or_default()
}

fn paused(page: &Shown, id: i64) -> bool {
    page.data()
        .0
        .iter()
        .any(|row| row.monitor.id == id && row.monitor.paused)
}

/// The address, or what stands for it.
fn address(row: &Listed) -> String {
    match row.monitor.kind {
        Kind::Report => "A job that reports".into(),
        Kind::Http | Kind::Tcp | Kind::Dns => row.monitor.shown_address(),
    }
}

/// How a monitor is, in words, and the class that colors them.
fn state(row: &Listed) -> (&'static str, &'static str) {
    match (row.monitor.paused, row.up) {
        (true, _) => ("Paused", "none"),
        (false, Some(true)) => ("Up", "up"),
        (false, Some(false)) => ("Down", "down"),
        (false, None) => ("Not checked yet", "none"),
    }
}

/// A handler that pauses the monitor `id`, or resumes it.
fn pause(
    id: i64,
    paused: bool,
) -> impl for<'a> Fn(&'a mut Shown, &'a mut EventContext<'_>) -> BoxFuture<'a, ()> + Send + Sync {
    move |page, cx| {
        let name = of(page, id, |row| row.monitor.name.clone());
        Box::pin(async move {
            let changed = async { store(cx.extension())?.pause_monitor(id, paused).await.map_err(database) }.await;
            let done = if paused { "is paused" } else { "is checked again" };
            tell(changed, format!("{name} {done}."), cx);
        })
    }
}

/// A handler that deletes the monitor `id`.
fn delete(id: i64) -> impl for<'a> Fn(&'a mut Shown, &'a mut EventContext<'_>) -> BoxFuture<'a, ()> + Send + Sync {
    move |page, cx| {
        let name = of(page, id, |row| row.monitor.name.clone());
        Box::pin(async move {
            let changed = async { store(cx.extension())?.delete_monitor(id).await.map_err(database) }.await;
            tell(changed, format!("{name} was deleted."), cx);
        })
    }
}

/// Shows the list again, with `done` when something changed, and tells the rest of the program.
fn tell(changed: Result<bool>, done: String, cx: &mut EventContext<'_>) {
    match changed {
        Ok(changed) => {
            if changed {
                if let Some(bell) = cx.extension::<Bell>() {
                    bell.monitors_changed();
                }
                cx.success(done);
            }
            cx.add(&LIST);
            cx.add(&MESSAGES);
        }
        Err(error) => cx.fail(error),
    }
}
