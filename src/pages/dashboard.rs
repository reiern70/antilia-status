//! The live dashboard. Issue #9.

use bails::{Component, Page, PageContext, Result, template};

use crate::pages::admin_layout;

#[template("dashboard.html")]
struct DashboardView;

pub struct DashboardPage;

impl Page for DashboardPage {
    type Params = ();
    type State = ();

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(DashboardView { layout: admin_layout() })
    }
}
