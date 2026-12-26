//! The list of the monitors. Issue #8.

use bails::{Component, Page, PageContext, Result, template};

use crate::pages::admin_layout;

#[template("monitors.html")]
struct MonitorsView;

pub struct MonitorsPage;

impl Page for MonitorsPage {
    type Params = ();
    type State = ();

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(MonitorsView { layout: admin_layout() })
    }
}
