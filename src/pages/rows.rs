//! What the tables of an administrator's pages share: a change asked for in a row, and how the page hears of it.

use antilia_widgets::{Notifications, NotifyExt};
use bails::form::Level;
use bails::push::{Push, Pusher, TopicOf};
use bails::{ComponentExt, Error, ErrorKind, EventContext};
use serde::{Deserialize, Serialize};

use crate::bell::Bell;
use crate::pages::store;
use crate::store::Store;

/// How something asked for in a row ended, for the page that asked it.
pub const DONE: TopicOf<Done> = TopicOf::new("row-done");

/// How something asked for in a row ended.
#[derive(Debug, Serialize, Deserialize)]
pub struct Done {
    pub done: bool,
    pub text: String,
}

/// The notifications of a page with such a table: those a handler sends, and how each change ended.
pub fn notifications<S: Send + Sync + 'static>() -> impl bails::Component<S> {
    Notifications::new()
        .feedback()
        .on_topic(DONE, |_: &mut S, cx: &mut EventContext<'_>, done: Done| {
            let level = if done.done { Level::Success } else { Level::Error };
            cx.notify(level, done.text);
            // The answer renders the notifications, and nothing else.
            cx.keep_page();
        })
}

/// Has `change` write to the store after the answer, since a row's action cannot wait for it. It gives whether it
/// changed anything, and rings the bell itself when it did: then the pages are told, which read their rows again, and
/// this one shows `done`, or that it failed.
pub fn write<C, W>(cx: &mut EventContext<'_>, done: String, change: C)
where
    C: FnOnce(Store, Bell) -> W,
    W: Future<Output = Result<bool, sqlx::Error>> + Send + 'static,
{
    cx.keep_page();
    let page = cx.page_key();
    let (Some(pusher), Some(bell)) = (cx.extension::<Pusher>().cloned(), cx.extension::<Bell>().cloned()) else {
        return cx.fail(Error::new(ErrorKind::Internal, "the program has no bell"));
    };
    let changed = match store(cx.extension()) {
        Ok(store) => change(store, bell),
        Err(error) => return cx.fail(error),
    };
    tokio::spawn(async move {
        let told = match changed.await {
            Ok(true) => Done { done: true, text: done },
            // Somebody else did it before.
            Ok(false) => return,
            Err(error) => {
                tracing::error!(%error, "what was asked for in a row could not be done");
                Done {
                    done: false,
                    text: "The change could not be saved. Try again.".into(),
                }
            }
        };
        match Push::new().fire_of(DONE, &told) {
            Ok(push) => pusher.send(page, push),
            Err(error) => tracing::error!(%error, "the page could not be told of a change"),
        }
    });
}
