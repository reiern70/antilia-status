//! The planned maintenances. Issue #17.

use bails::{Component, Page, PageContext, Result, template};

use crate::pages::admin_layout;

#[template("maintenance.html")]
struct MaintenanceView;

pub struct MaintenancePage;

impl Page for MaintenancePage {
    type Params = ();
    type State = ();

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(MaintenanceView { layout: admin_layout() })
    }
}
