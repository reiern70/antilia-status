//! The channels of the alerts, and the mail server. Issue #13, with #14.

use bails::{Component, Page, PageContext, Result, template};

use crate::pages::admin_layout;

#[template("alerts.html")]
struct AlertsView;

pub struct AlertsPage;

impl Page for AlertsPage {
    type Params = ();
    type State = ();

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(AlertsView { layout: admin_layout() })
    }
}
