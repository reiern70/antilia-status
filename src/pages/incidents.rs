//! The list of the incidents. Issue #12.

use bails::{Component, Page, PageContext, Result, template};

use crate::pages::admin_layout;

#[template("incidents.html")]
struct IncidentsView;

pub struct IncidentsPage;

impl Page for IncidentsPage {
    type Params = ();
    type State = ();

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(IncidentsView { layout: admin_layout() })
    }
}
