//! What fills the disk, folder by folder. Also the Properties window.

use cssh_protocol::{Call, Properties as Facts, Reply, Usage as Part};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    desk::{App, Desk, Tab},
    files::{human, join, leaf, parent, when},
    menu::item,
    rpc,
};

#[component]
pub fn Usage(desk: Desk, tab: Tab, path: String) -> impl IntoView {
    let dir = RwSignal::new(path);
    let parts = RwSignal::new(None::<Result<Vec<Part>, String>>);
    let turn = StoredValue::new(0u32);
    let go = move |to: String| {
        turn.update_value(|t| *t += 1);
        let mine = turn.get_value();
        parts.set(None);
        tab.app.set_value(App::Usage(to.clone()));
        dir.set(to.clone());
        spawn_local(async move {
            let result = match rpc::call(Call::Usage { path: to }).await {
                Ok(Reply::Usage(list)) => Ok(list),
                Ok(_) => return,
                Err(e) => Err(rpc::explain(&e)),
            };
            if turn.try_get_value() == Some(mine) {
                parts.set(Some(result));
            }
        });
    };
    go(dir.get_untracked());
    let rows = move |list: Vec<Part>| {
        let most = list.first().map_or(1, |p| p.kb.max(1));
        list.into_iter()
            .map(|p| {
                let at = StoredValue::new(join(&dir.get_untracked(), &p.name));
                let is_dir = p.is_dir;
                let menu = move |ev: web_sys::MouseEvent| {
                    let folder = if is_dir { at.get_value() } else { parent(&at.get_value()) };
                    desk.show_menu(&ev, vec![item("Show in Files", true, move || desk.open(App::Files(folder.clone())))]);
                };
                view! {
                    <tr on:contextmenu=menu>
                        <td>
                            <span class="glyph" class:folder=is_dir aria-hidden="true"></span>
                            {if is_dir {
                                view! { <button class="link" on:click=move |_| go(at.get_value())>{p.name}</button> }.into_any()
                            } else {
                                p.name.into_any()
                            }}
                        </td>
                        <td class="bar">
                            <div class="meter"><div style=format!("width:{:.1}%", p.kb as f64 * 100.0 / most as f64)></div></div>
                        </td>
                        <td class="num">{human(p.kb * 1024)}</td>
                    </tr>
                }
            })
            .collect_view()
    };
    let total = move || {
        parts.with(|p| match p {
            Some(Ok(list)) => format!(
                "{} in total. Folders you may not read count as less.",
                human(list.iter().map(|p| p.kb).sum::<u64>() * 1024)
            ),
            _ => String::new(),
        })
    };
    view! {
        <div class="app">
            <div class="toolbar">
                <button aria-label="Parent folder" on:click=move |_| go(parent(&dir.get_untracked()))>"↑"</button>
                <button aria-label="Refresh" on:click=move |_| go(dir.get_untracked())>"↻"</button>
                <strong class="grow title">{dir}</strong>
                <button on:click=move |_| desk.open(App::Files(dir.get_untracked()))>"Show in Files"</button>
            </div>
            <div class="scroll">
                {move || match parts.get() {
                    None => view! { <p class="hint pad">"Adding up sizes. Large folders can take minutes…"</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="error pad">{e}</p> }.into_any(),
                    Some(Ok(list)) => view! { <table><tbody>{rows(list)}</tbody></table> }.into_any(),
                }}
            </div>
            <div class="statusbar">{total}</div>
        </div>
    }
}

#[component]
pub fn Properties(desk: Desk, path: String) -> impl IntoView {
    let facts = RwSignal::new(None::<Result<Facts, String>>);
    let path = StoredValue::new(path);
    let load = move || {
        spawn_local(async move {
            let result = match rpc::call(Call::Properties {
                path: path.get_value(),
            })
            .await
            {
                Ok(Reply::Properties(p)) => Ok(p),
                Ok(_) => return,
                Err(e) => Err(rpc::explain(&e)),
            };
            facts.try_set(Some(result));
        });
    };
    load();
    let flip = move |mode: u32| {
        spawn_local(async move {
            if let Err(e) = rpc::call(Call::SetMode {
                path: path.get_value(),
                mode,
            })
            .await
            {
                desk.dialogs
                    .tell("The permissions were not changed", rpc::explain(&e));
            } else {
                desk.changes.update(|n| *n += 1);
            }
            load();
        });
    };
    let body = move |p: Facts| {
        let at = path.get_value();
        let row = |name: &'static str, value: String| {
            (!value.is_empty()).then(|| view! { <div><dt>{name}</dt><dd>{value}</dd></div> })
        };
        let mode = p.mode;
        // Changing a link would silently change what it points to.
        let fixed = !p.target.is_empty();
        let who = [("Owner", 6), ("Group", 3), ("Others", 0)];
        let execute = if p.is_dir { "Enter" } else { "Run" };
        view! {
            <dl class="facts">
                {row("Name", leaf(&at).to_owned())}
                {row("Folder", parent(&at))}
                {row("Points to", p.target)}
                {row("Size", if p.is_dir { String::new() } else { human(p.size) })}
                {row("Space on disk", human(p.used_kb * 1024))}
                {row("Modified", when(p.mtime))}
                {row("Owner", format!("{} (group {})", p.owner, p.group))}
            </dl>
            <h2>{format!("Permissions ({mode:o})")}</h2>
            <table class="rights">
                <thead><tr><th></th><th>"Read"</th><th>"Write"</th><th>{execute}</th></tr></thead>
                <tbody>
                    {who
                        .map(|(label, shift)| {
                            let cells = [("read", 4u32), ("write", 2), ("execute", 1)]
                                .map(|(right, bit)| {
                                    let bit = bit << shift;
                                    view! {
                                        <td>
                                            <input
                                                type="checkbox"
                                                aria-label=format!("{label}: {right}")
                                                prop:checked=mode & bit != 0
                                                prop:disabled=fixed
                                                on:change=move |_| flip(mode ^ bit)
                                            />
                                        </td>
                                    }
                                });
                            view! { <tr><td>{label}</td>{cells}</tr> }
                        })}
                </tbody>
            </table>
        }
    };
    view! {
        <div class="scroll panel fill">
            {move || match facts.get() {
                None => view! { <p class="hint">"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="error">{e}</p> }.into_any(),
                Some(Ok(p)) => body(p).into_any(),
            }}
        </div>
    }
}
