//! Signing in, and the first administrator. Issue #16.

use bails::{Component, Page, PageContext, Result, template};

#[template("sign_in.html")]
struct SignInView;

pub struct SignInPage;

impl Page for SignInPage {
    type Params = ();
    type State = ();

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(SignInView)
    }
}
