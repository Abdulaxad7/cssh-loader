//! Modal questions, answered with `await`.

use std::{cell::RefCell, collections::HashMap};

use futures_channel::oneshot;
use leptos::{html, prelude::*};

#[derive(Clone, Default, PartialEq)]
pub struct Ask {
    pub title: String,
    pub body: String,
    /// Shows a text field with this starting value.
    pub input: Option<String>,
    /// Hides what is typed, for passwords.
    pub secret: bool,
    pub action: &'static str,
    pub danger: bool,
    /// Hides Cancel, for plain notices.
    pub notice: bool,
}

#[derive(Clone, Copy)]
pub struct Dialogs(RwSignal<Vec<(u32, Ask)>>);

thread_local! {
    static WAITING: RefCell<HashMap<u32, oneshot::Sender<Option<String>>>> = RefCell::default();
}

impl Dialogs {
    pub fn new() -> Self {
        Self(RwSignal::new(Vec::new()))
    }

    /// `None` means cancelled.
    pub async fn ask(self, ask: Ask) -> Option<String> {
        let (sender, answer) = oneshot::channel();
        let id = WAITING.with_borrow_mut(|w| {
            let id = w.keys().max().map_or(0, |id| id + 1);
            w.insert(id, sender);
            id
        });
        self.0.update(|list| list.push((id, ask)));
        answer.await.ok().flatten()
    }

    pub fn tell(self, title: &str, body: String) {
        let ask = Ask {
            title: title.into(),
            body,
            action: "OK",
            notice: true,
            ..Ask::default()
        };
        leptos::task::spawn_local(async move {
            self.ask(ask).await;
        });
    }

    pub fn idle(self) -> bool {
        self.0.with(Vec::is_empty)
    }

    fn answer(self, id: u32, answer: Option<String>) {
        self.0.update(|list| list.retain(|(i, _)| *i != id));
        if let Some(waiting) = WAITING.with_borrow_mut(|w| w.remove(&id)) {
            let _ = waiting.send(answer);
        }
    }
}

#[component]
pub fn DialogHost(dialogs: Dialogs) -> impl IntoView {
    let current = Memo::new(move |_| dialogs.0.with(|list| list.first().cloned()));
    move || {
        current.get().map(|(id, ask)| {
            let field = NodeRef::<html::Input>::new();
            let button = NodeRef::<html::Button>::new();
            Effect::new(move |_| {
                if let Some(field) = field.get() {
                    let _ = field.focus();
                    field.select();
                } else if let Some(button) = button.get() {
                    let _ = button.focus();
                }
            });
            let submit = move |ev: web_sys::SubmitEvent| {
                ev.prevent_default();
                let text = field.get_untracked().map(|f| f.value()).unwrap_or_default();
                dialogs.answer(id, Some(text));
            };
            view! {
                <div
                    class="veil"
                    on:keydown=move |ev| {
                        if ev.key() == "Escape" {
                            dialogs.answer(id, None)
                        }
                    }
                >
                    <form class="dialog" role="dialog" aria-modal="true" on:submit=submit>
                        <h2>{ask.title}</h2>
                        <p>{ask.body}</p>
                        {ask.input.map(|v| view! { <input node_ref=field type=if ask.secret { "password" } else { "text" } value=v required /> })}
                        <div class="actions">
                            {(!ask.notice)
                                .then(|| {
                                    view! {
                                        <button
                                            type="button"
                                            on:click=move |_| dialogs.answer(id, None)
                                        >
                                            "Cancel"
                                        </button>
                                    }
                                })}
                            <button node_ref=button class="primary" class:danger=ask.danger>
                                {ask.action}
                            </button>
                        </div>
                    </form>
                </div>
            }
        })
    }
}
