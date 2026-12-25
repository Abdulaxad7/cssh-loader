//! The Trash: put things back, or delete them for good.

use cssh_protocol::{Call, Failure, Reply, Trashed};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    desk::Desk,
    dialog::Ask,
    files::{human, leaf, when},
    menu::item,
    rpc,
};

#[component]
pub fn Trash(desk: Desk) -> impl IntoView {
    let list = RwSignal::new(None::<Vec<Trashed>>);
    let error = RwSignal::new(String::new());
    let load = move || {
        spawn_local(async move {
            match rpc::call(Call::TrashList).await {
                Ok(Reply::Trash(items)) => {
                    list.try_set(Some(items));
                    error.try_set(String::new());
                }
                Ok(_) => {}
                Err(e) => {
                    error.try_set(rpc::explain(&e));
                }
            }
        });
    };
    Effect::new(move |_| {
        desk.changes.track();
        load();
    });
    let run = move |call: Call| {
        spawn_local(async move {
            match rpc::call(call).await {
                Ok(_) => {}
                Err(Failure::Exists(names)) => desk.dialogs.tell(
                    "The old place is taken",
                    format!(
                        "Something else is now at {}. Move or rename it first.",
                        names.join(", ")
                    ),
                ),
                Err(e) => desk.dialogs.tell("That did not work", rpc::explain(&e)),
            }
            desk.changes.update(|n| *n += 1);
        });
    };
    let forever = move |title: String, call: Call| {
        spawn_local(async move {
            let ask = Ask {
                title,
                body: "This cannot be undone.".into(),
                action: "Delete forever",
                danger: true,
                ..Ask::default()
            };
            if desk.dialogs.ask(ask).await.is_some() {
                run(call);
            }
        });
    };
    let restore = move |t: &Trashed| {
        run(Call::TrashRestore {
            name: t.name.clone(),
        })
    };
    let delete = move |t: &Trashed| {
        forever(
            format!("Delete {} forever?", leaf(&t.path)),
            Call::TrashDelete {
                name: t.name.clone(),
            },
        )
    };
    let rows =
        move || {
            list.get().unwrap_or_default().into_iter().map(|t| {
            let it = StoredValue::new(t.clone());
            let menu = move |ev: web_sys::MouseEvent| {
                let items = vec![
                    item("Restore", true, move || it.with_value(restore)),
                    item("Delete forever", true, move || it.with_value(delete)),
                ];
                desk.show_menu(&ev, items);
            };
            view! {
                <tr on:contextmenu=menu>
                    <td class="tight">
                        <span class="glyph" class:folder=t.is_dir aria-hidden="true"></span>
                        {leaf(&t.path).to_owned()}
                    </td>
                    <td class="command" title=t.path.clone()>{t.path.clone()}</td>
                    <td class="num">{if t.is_dir { String::new() } else { human(t.size) }}</td>
                    <td class="tight">{when(t.deleted)}</td>
                    <td class="actions">
                        <button on:click=move |_| it.with_value(restore)>"Restore"</button>
                        <button on:click=move |_| it.with_value(delete)>"Delete"</button>
                    </td>
                </tr>
            }
        }).collect_view()
        };
    let count = move || list.with(|l| l.as_ref().map_or(0, Vec::len));
    view! {
        <div class="app">
            <div class="toolbar">
                <span class="grow hint">"Items here still take up space on the server."</span>
                <button aria-label="Refresh" on:click=move |_| load()>"↻"</button>
                <button
                    prop:disabled=move || count() == 0
                    on:click=move |_| forever(format!("Delete all {} items forever?", untrack(count)), Call::TrashEmpty)
                >
                    "Empty Trash"
                </button>
            </div>
            <div class="scroll">
                <Show when=move || !error.with(String::is_empty)>
                    <p class="error pad">{error}</p>
                </Show>
                <Show when=move || list.with(|l| l.as_ref().is_some_and(Vec::is_empty))>
                    <p class="hint pad">"The Trash is empty."</p>
                </Show>
                <Show when=move || { count() > 0 }>
                    <table>
                        <thead>
                            <tr><th>"Name"</th><th>"Was at"</th><th class="num">"Size"</th><th>"Deleted"</th><th></th></tr>
                        </thead>
                        <tbody>{rows}</tbody>
                    </table>
                </Show>
            </div>
        </div>
    }
}
