use cssh_protocol::{Call, Failure, Reply};
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    desk::{Desk, Tab},
    dialog::Ask,
    input, rpc,
};

#[component]
pub fn Editor(desk: Desk, tab: Tab, path: String) -> impl IntoView {
    let area = NodeRef::<html::Textarea>::new();
    let content = RwSignal::new(None::<String>);
    let status = RwSignal::new("Opening…".to_owned());
    let mtime = StoredValue::new(None::<u32>);
    let crlf = StoredValue::new(false);
    let read_only = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let path = StoredValue::new(path);

    spawn_local(async move {
        match rpc::call(Call::ReadFile {
            path: path.get_value(),
        })
        .await
        {
            Ok(Reply::File {
                content: text,
                mtime: time,
            }) => {
                // A textarea turns every line ending into \n, so remember the
                // original, and do not allow saving when it cannot be restored.
                let unix = text.replace("\r\n", "\n");
                let is_crlf = text.contains("\r\n");
                if unix.contains('\r') || (is_crlf && unix.replace('\n', "\r\n") != text) {
                    read_only.set(true);
                    status.set("Read-only: this file mixes line endings".into());
                } else {
                    status.set(String::new());
                }
                crlf.set_value(is_crlf);
                mtime.set_value(time);
                content.set(Some(unix));
            }
            Ok(_) => {}
            Err(e) => status.set(rpc::explain(&e)),
        }
    });

    let save = move || {
        let Some(area) = area.get_untracked() else {
            return;
        };
        if saving.get_untracked() || read_only.get_untracked() {
            return;
        }
        let sent = area.value();
        saving.set(true);
        status.set("Saving…".into());
        spawn_local(async move {
            let body = if crlf.get_value() {
                sent.replace('\n', "\r\n")
            } else {
                sent.clone()
            };
            let mut expected = mtime.get_value();
            let result = loop {
                let call = Call::WriteFile {
                    path: path.get_value(),
                    content: body.clone(),
                    expected_mtime: expected,
                };
                match rpc::call(call).await {
                    Err(Failure::Conflict) if expected.is_some() => {
                        let ask = Ask {
                            title: "Replace the newer version?".into(),
                            body: "This file changed on the server since you opened it. Saving will discard those changes.".into(),
                            action: "Replace",
                            danger: true,
                            ..Ask::default()
                        };
                        if desk.dialogs.ask(ask).await.is_none() {
                            break Err(Failure::Conflict);
                        }
                        expected = None;
                    }
                    other => break other,
                }
            };
            saving.set(false);
            match result {
                Ok(Reply::Saved { mtime: time }) => {
                    mtime.set_value(time);
                    status.set("Saved".into());
                    // Typing may have continued while the save was in flight.
                    tab.dirty.set(area.value() != sent);
                }
                Ok(_) => {}
                Err(e) => status.set(format!("Not saved. {}", rpc::explain(&e))),
            }
        });
    };

    view! {
        <div
            class="app editor"
            on:keydown=move |ev| {
                if (ev.ctrl_key() || ev.meta_key()) && input::letter(&ev) == "s" {
                    ev.prevent_default();
                    save();
                }
            }
        >
            <div class="toolbar">
                <button
                    on:click=move |_| save()
                    prop:disabled=move || !tab.dirty.get() || saving.get()
                >
                    "Save"
                </button>
                <span class="hint grow" role="status">{status}</span>
            </div>
            {move || {
                content
                    .get()
                    .map(|text| {
                        view! {
                            <textarea
                                node_ref=area
                                spellcheck="false"
                                autocomplete="off"
                                aria-label="File contents"
                                prop:readOnly=read_only
                                prop:value=text
                                on:input=move |_| {
                                    tab.dirty.set(true);
                                    status.set(String::new());
                                }
                            ></textarea>
                        }
                    })
            }}
        </div>
    }
}
