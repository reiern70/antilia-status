//! One monitor: its response times, uptime and results. Issue #10.

use bails::{Component, Page, PageContext, Result, template};

use crate::pages::{Id, admin_layout};

#[template("monitor.html")]
struct MonitorView;

pub struct MonitorPage;

impl Page for MonitorPage {
    type Params = Id;
    type State = ();

    async fn init(_params: Id, _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(MonitorView { layout: admin_layout() })
    }
}
