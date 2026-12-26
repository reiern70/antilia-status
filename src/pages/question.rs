//! The question a page asks, in a dialog over it, before it does what cannot be undone. A table asks its own.

use std::sync::Arc;

use antilia_widgets::{Dialog, DialogState};
use bails::{BoxFuture, Component, ComponentExt, EventContext, Handle, Label, Lens, Link, template};
use serde::{Deserialize, Serialize};

#[template("question.html")]
struct QuestionView;

/// The dialog of a page's question. A page has one.
const QUESTION: Handle = Handle::new();

/// What a page keeps of its question: what it is about, `T`, and its words.
#[derive(Serialize, Deserialize)]
pub struct Asking<T> {
    dialog: DialogState,
    about: Option<T>,
    title: String,
    text: String,
    yes: String,
}

impl<T> Default for Asking<T> {
    fn default() -> Self {
        Self {
            dialog: DialogState::default(),
            about: None,
            title: String::new(),
            text: String::new(),
            yes: String::new(),
        }
    }
}

impl<T> Asking<T> {
    /// Asks `title` about `about`. `text` says what follows, and `yes` is what the button does that agrees.
    pub fn ask(&mut self, cx: &mut EventContext<'_>, about: T, title: String, text: &str, yes: &str) {
        self.about = Some(about);
        self.title = title;
        self.text = text.to_owned();
        self.yes = yes.to_owned();
        self.dialog.open(cx, &QUESTION);
    }

    /// Closes the dialog, and gives what it asked about.
    fn close(&mut self, cx: &mut EventContext<'_>) -> Option<T> {
        self.dialog.close(cx, &QUESTION);
        self.about.take()
    }
}

/// The [`DialogState`] in the [`Asking`] that `L` points at.
struct DialogOf<L>(Arc<L>);

impl<S, T, L: Lens<S, Target = Asking<T>>> Lens<S> for DialogOf<L>
where
    T: 'static,
{
    type Target = DialogState;

    fn get<'s>(&self, state: &'s S) -> Option<&'s DialogState> {
        Some(&self.0.get(state)?.dialog)
    }

    fn get_mut<'s>(&self, state: &'s mut S) -> Option<&'s mut DialogState> {
        Some(&mut self.0.get_mut(state)?.dialog)
    }
}

/// The dialog of the question that `asking` points at. `agreed` does what was asked about, once the user agrees and
/// the dialog is closed. Its answer renders the dialog alone, unless `agreed` adds more.
pub fn question<S, T, L, F>(asking: L, agreed: F) -> impl Component<S>
where
    S: Send + Sync + 'static,
    T: Send + Sync + 'static,
    L: Lens<S, Target = Asking<T>> + 'static,
    F: for<'a> Fn(&'a mut S, &'a mut EventContext<'_>, T) -> BoxFuture<'a, ()> + Send + Sync + 'static,
{
    use question_view::Dialog as Parts;

    let asking = Arc::new(asking);
    let words = |read: fn(&Asking<T>) -> &String| {
        let asking = Arc::clone(&asking);
        Label::new(move |page: &S| asking.get(page).map(|asking| read(asking).clone()).unwrap_or_default())
    };
    let (refused, accepted) = (Arc::clone(&asking), Arc::clone(&asking));
    QuestionView {
        dialog: Dialog::new(DialogOf(Arc::clone(&asking)))
            .labelled_by("question-title")
            .with_children(Parts {
                title: words(|asking| &asking.title),
                text: words(|asking| &asking.text),
                no: Link::new(move |page: &mut S, cx: &mut EventContext<'_>| {
                    if let Some(asking) = refused.get_mut(page) {
                        asking.close(cx);
                    }
                }),
                yes: Link::new_async(move |page: &mut S, cx: &mut EventContext<'_>| {
                    let about = accepted.get_mut(page).and_then(|asking| asking.close(cx));
                    match about {
                        Some(about) => agreed(page, cx, about),
                        // Agreed already, as by a second click.
                        None => Box::pin(async {}),
                    }
                })
                .with_children(question_view::dialog::Yes {
                    what: words(|asking| &asking.yes),
                }),
            })
            .handle(QUESTION),
    }
}
