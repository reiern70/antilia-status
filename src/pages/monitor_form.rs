//! The form that adds a monitor or changes one. Issue #8.

use bails::{Component, Page, PageContext, Result, template};
use serde::{Deserialize, Serialize};

use crate::monitor::Kind;
use crate::pages::admin_layout;

#[template("monitor_form.html")]
struct MonitorFormView;

/// The parameters of `/admin/monitors/edit?id=7`; without `id`, a new monitor of `kind`.
#[derive(Default, Serialize, Deserialize)]
pub struct MonitorFormParams {
    pub id: Option<i64>,
    pub kind: Option<Kind>,
}

pub struct MonitorFormPage;

impl Page for MonitorFormPage {
    type Params = MonitorFormParams;
    type State = ();

    async fn init(_params: MonitorFormParams, _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(MonitorFormView { layout: admin_layout() })
    }
}
