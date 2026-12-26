//! The public status page. Issue #15.

use bails::{Component, Page, PageContext, Result, template};

#[template("status.html")]
struct StatusView;

pub struct StatusPage;

impl Page for StatusPage {
    type Params = ();
    type State = ();

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(StatusView)
    }
}
