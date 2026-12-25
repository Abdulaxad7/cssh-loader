//! Finds, installs, updates and removes programs on the server.

use cssh_protocol::{Call, Package, Reply, Update};
use leptos::{prelude::*, task::spawn_local};

use crate::{desk::Desk, rpc, term::quote};

#[derive(Clone, PartialEq)]
enum Shown {
    Packages(Vec<Package>, bool),
    Updates(Vec<Update>),
}

#[component]
pub fn Software(desk: Desk) -> impl IntoView {
    let updates = RwSignal::new(true);
    let text = RwSignal::new(String::new());
    let shown = RwSignal::new(None::<Result<Shown, String>>);
    let turn = StoredValue::new(0u32);
    let load = move || {
        turn.update_value(|t| *t += 1);
        let mine = turn.get_value();
        shown.set(None);
        let call = if updates.get_untracked() {
            Call::Updates
        } else {
            Call::Software {
                text: text.get_untracked(),
            }
        };
        spawn_local(async move {
            let result = match rpc::call(call).await {
                Ok(Reply::Software { packages, more }) => Ok(Shown::Packages(packages, more)),
                Ok(Reply::Updates(list)) => Ok(Shown::Updates(list)),
                Ok(_) => return,
                Err(e) => Err(rpc::explain(&e)),
            };
            if turn.try_get_value() == Some(mine) {
                shown.set(Some(result));
            }
        });
    };
    load();
    let go = move |to_updates: bool| {
        updates.set(to_updates);
        if to_updates {
            text.set(String::new());
        }
        load();
    };
    // apt itself shows what will change and asks before it starts.
    let apt = move |title: &str, what: String| desk.admin(title, &[format!("apt-get {what}")]);
    let packages = move |list: Vec<Package>, more: bool| {
        if list.is_empty() {
            return view! {
                <p class="hint pad">"Nothing found. If this server is new, choose “Check for updates” first."</p>
            }
                .into_any();
        }
        let rows = list.into_iter().map(|p| {
            let here = p.installed.is_some();
            let name = p.name.clone();
            let act = move |_| {
                let name = quote(&name);
                if here { apt("Remove", format!("remove {name}")) } else { apt("Install", format!("install {name}")) }
            };
            view! {
                <tr>
                    <td>{p.name}</td>
                    <td class="command" title=p.summary.clone()>{p.summary.clone()}</td>
                    <td>{p.installed}</td>
                    <td class="actions"><button on:click=act>{if here { "Remove" } else { "Install" }}</button></td>
                </tr>
            }
        });
        view! {
            <table>
                <thead><tr><th>"Name"</th><th>"About"</th><th>"Installed"</th><th></th></tr></thead>
                <tbody>{rows.collect_view()}</tbody>
            </table>
            {more.then(|| view! { <p class="hint pad">"Only the closest matches are shown. Add a word to narrow it down."</p> })}
        }
            .into_any()
    };
    let upgrades = move |list: Vec<Update>| {
        if list.is_empty() {
            return view! {
                <p class="hint pad">"No updates known. “Check for updates” asks the package servers again."</p>
            }
                .into_any();
        }
        let safety = list.iter().filter(|u| u.security).count();
        let total = list.len();
        let rows = list.into_iter().map(|u| {
            let name = u.name.clone();
            view! {
                <tr>
                    <td>{u.name} {u.security.then(|| view! { " " <span class="state bad">"Security"</span> })}</td>
                    <td>{u.from}</td>
                    <td>{u.to}</td>
                    <td class="actions">
                        <button on:click=move |_| {
                            apt("Update", format!("install --only-upgrade {}", quote(&name)))
                        }>"Update"</button>
                    </td>
                </tr>
            }
        });
        view! {
            <p class="pad">
                {format!("{total} updates, {safety} for security. Services may restart while updating.")}
            </p>
            <table>
                <thead><tr><th>"Name"</th><th>"Installed"</th><th>"New"</th><th></th></tr></thead>
                <tbody>{rows.collect_view()}</tbody>
            </table>
        }
            .into_any()
    };
    let none = move || !shown.with(|s| matches!(s, Some(Ok(Shown::Updates(l))) if !l.is_empty()));
    view! {
        <div class="app">
            <form
                class="toolbar"
                on:submit=move |ev| {
                    ev.prevent_default();
                    go(false);
                }
            >
                <button type="button" class:on=move || updates.get() on:click=move |_| go(true)>"Updates"</button>
                <button
                    type="button"
                    class:on=move || !updates.get()
                    on:click=move |_| {
                        text.set(String::new());
                        go(false);
                    }
                >
                    "Installed"
                </button>
                <input class="grow" type="search" placeholder="Search all programs" aria-label="Search programs" bind:value=text />
                <button>"Search"</button>
                <button type="button" aria-label="Refresh" title="Refresh this list" on:click=move |_| load()>"↻"</button>
            </form>
            <Show when=move || updates.get()>
                <div class="toolbar">
                    <button on:click=move |_| apt("Check for updates", "update".into())>"Check for updates"</button>
                    <button prop:disabled=none on:click=move |_| apt("Update all", "upgrade".into())>"Update all"</button>
                    <span class="hint">"Work happens in a Terminal window. Refresh here when it is done."</span>
                </div>
            </Show>
            <div class="scroll">
                {move || match shown.get() {
                    None => view! { <p class="hint pad">"Loading…"</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="error pad">{e}</p> }.into_any(),
                    Some(Ok(Shown::Packages(list, more))) => packages(list, more),
                    Some(Ok(Shown::Updates(list))) => upgrades(list),
                }}
            </div>
        </div>
    }
}
