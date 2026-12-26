//! One incident and its notes. Issue #12.

use bails::{Component, Page, PageContext, Result, template};

use crate::pages::{Id, admin_layout};

#[template("incident.html")]
struct IncidentView;

pub struct IncidentPage;

impl Page for IncidentPage {
    type Params = Id;
    type State = ();

    async fn init(_params: Id, _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(IncidentView { layout: admin_layout() })
    }
}
