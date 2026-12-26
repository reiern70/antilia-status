//! The change of the password, and signing out. Issue #16.

use bails::{Component, Page, PageContext, Result, template};

use crate::pages::admin_layout;

#[template("account.html")]
struct AccountView;

pub struct AccountPage;

impl Page for AccountPage {
    type Params = ();
    type State = ();

    async fn init(_params: (), _cx: &PageContext<'_>) -> Result<()> {
        Ok(())
    }

    fn build(_state: &()) -> Box<dyn Component<()>> {
        Box::new(AccountView { layout: admin_layout() })
    }
}
