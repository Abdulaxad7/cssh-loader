use std::collections::BTreeSet;

use cssh_protocol::{Call, Entry, Failure, Reply};
use js_sys::encode_uri_component;
use leptos::{html, prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::{
    desk::{App, Clip, Desk, Tab, Win},
    dialog::Ask,
    input::{self, active_element},
    menu::item,
    rpc,
    viewer::{MAX_BYTES, media},
};

pub fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// The first few names, for a question about many files.
fn brief(names: &[String]) -> String {
    match names.len() {
        0..=6 => names.join(", "),
        n => format!("{} and {} more", names[..5].join(", "), n - 5),
    }
}

pub fn leaf(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((dir, _)) => dir.into(),
    }
}

pub fn human(bytes: u64) -> String {
    let mut size = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if size < 1024.0 {
            return if unit == "B" {
                format!("{bytes} B")
            } else {
                format!("{size:.1} {unit}")
            };
        }
        size /= 1024.0;
    }
    format!("{size:.1} TB")
}

pub fn when(mtime: Option<u32>) -> String {
    let Some(secs) = mtime else {
        return String::new();
    };
    let d = js_sys::Date::new(&JsValue::from_f64(f64::from(secs) * 1000.0));
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date(),
        d.get_hours(),
        d.get_minutes()
    )
}

fn rwx(mode: u32) -> String {
    (0..9)
        .map(|i| {
            if mode & (0o400 >> i) != 0 {
                ['r', 'w', 'x'][i % 3]
            } else {
                '-'
            }
        })
        .collect()
}

pub fn file_url(session: &str, path: &str) -> String {
    format!(
        "/file?session={session}&path={}",
        encode_uri_component(path)
    )
}

pub fn download(session: &str, path: &str) {
    let link = input::window()
        .document()
        .unwrap()
        .create_element("a")
        .unwrap();
    let _ = link.set_attribute("href", &file_url(session, path));
    let _ = link.set_attribute("download", leaf(path));
    link.unchecked_into::<web_sys::HtmlElement>().click();
}

fn is_archive(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tar.xz", ".tar.zst", ".zip", ".jar", ".gz", ".xz",
    ]
    .iter()
    .any(|end| name.ends_with(end))
}

/// Returns the HTTP status and message.
async fn put(url: &str, file: &web_sys::File) -> Result<(u16, String), JsValue> {
    let init = web_sys::RequestInit::new();
    init.set_method("PUT");
    init.set_body(file);
    let window = web_sys::window().unwrap();
    let response: web_sys::Response = JsFuture::from(window.fetch_with_str_and_init(url, &init))
        .await?
        .dyn_into()?;
    let text = JsFuture::from(response.text()?)
        .await?
        .as_string()
        .unwrap_or_default();
    Ok((response.status(), text))
}

#[component]
pub fn Files(desk: Desk, win: Win, tab: Tab, path: String) -> impl IntoView {
    let dir = RwSignal::new(path.clone());
    let typed = RwSignal::new(path.clone());
    let entries = RwSignal::new(Vec::<Entry>::new());
    let selected = RwSignal::new(BTreeSet::<String>::new());
    // Where a Shift-click range starts.
    let anchor = StoredValue::new(None::<String>);
    let area = NodeRef::<html::Div>::new();
    let status = RwSignal::new(String::new());
    let over = RwSignal::new(false);
    let latest = StoredValue::new(0u32);
    let picker = NodeRef::<html::Input>::new();

    let remembered = |key: &str| {
        web_sys::window()
            .and_then(|w| w.local_storage().ok()??.get_item(key).ok()?)
            .is_some_and(|v| v == "true")
    };
    let remember = |key: &str, on: bool| {
        if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok()?) {
            let _ = s.set_item(key, &on.to_string());
        }
    };
    let as_list = RwSignal::new(remembered("files-list"));
    let hidden = RwSignal::new(remembered("files-hidden"));
    let shown = Memo::new(move |_| {
        let all = hidden.get();
        entries.with(|l| {
            l.iter()
                .filter(|e| all || !e.name.starts_with('.'))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let home = desk
        .info
        .with_untracked(|i| i.as_ref().map_or("/".into(), |i| i.home.clone()));
    let own = StoredValue::new(home.clone());

    // The words being searched for, if the list shows search results.
    let found = RwSignal::new(None::<String>);
    let wanted = RwSignal::new(String::new());
    let find = move |text: String| {
        latest.update_value(|n| *n += 1);
        let ticket = latest.get_value();
        status.set("Searching…".into());
        spawn_local(async move {
            let result = rpc::call(Call::Search {
                path: dir.get_untracked(),
                text: text.clone(),
            })
            .await;
            if latest.try_get_value() != Some(ticket) {
                return;
            }
            match result {
                Ok(Reply::Found {
                    entries: list,
                    more,
                }) => {
                    status.set(if more {
                        "Only the first 500 are shown".into()
                    } else {
                        String::new()
                    });
                    selected.update(|s| s.retain(|name| list.iter().any(|e| e.name == *name)));
                    found.set(Some(text));
                    entries.set(list);
                }
                Ok(_) => {}
                Err(e) => status.set(rpc::explain(&e)),
            }
        });
    };
    let go = move |target: String| {
        latest.update_value(|n| *n += 1);
        let ticket = latest.get_value();
        spawn_local(async move {
            let result = rpc::call(Call::ListDir { path: target }).await;
            // A slower, older request must not replace a newer folder.
            if latest.try_get_value() != Some(ticket) {
                return;
            }
            match result {
                Ok(Reply::Dir {
                    path,
                    entries: list,
                }) => {
                    status.set(String::new());
                    // A refresh keeps the selection; another folder clears it.
                    let same =
                        dir.with_untracked(|d| *d == path) && found.with_untracked(Option::is_none);
                    found.set(None);
                    wanted.set(String::new());
                    selected
                        .update(|s| s.retain(|name| same && list.iter().any(|e| e.name == *name)));
                    if !same {
                        typed.set(path.clone());
                    }
                    tab.app.set_value(App::Files(path.clone()));
                    tab.title.set(match path.rsplit('/').next() {
                        _ if own.with_value(|h| *h == path) => "Home".into(),
                        Some(name) if !name.is_empty() => name.into(),
                        _ => "Computer".into(),
                    });
                    dir.set(path);
                    entries.set(list);
                    // The focused item may be gone; keep the keyboard here.
                    desk.settle();
                }
                Ok(_) => {}
                Err(e) => {
                    status.set(rpc::explain(&e));
                    typed.set(dir.get_untracked());
                }
            }
        });
    };
    go(path);

    let run = move |call: Call| {
        spawn_local(async move {
            match rpc::call(call).await {
                Ok(_) => desk.changes.update(|n| *n += 1),
                Err(e) => desk.dialogs.tell("That did not work", rpc::explain(&e)),
            }
        });
    };
    Effect::new(move |before: Option<u32>| {
        let now = desk.changes.get();
        if before.is_some_and(|b| b != now) {
            match found.get_untracked() {
                Some(text) => find(text),
                None => go(dir.get_untracked()),
            }
        }
        now
    });
    desk.on_front(win, tab, move || {
        if let Some(area) = area.get_untracked() {
            let _ = area.focus();
        }
    });
    let picked = move || -> Vec<Entry> {
        selected.with_untracked(|s| {
            entries.with_untracked(|l| l.iter().filter(|e| s.contains(&e.name)).cloned().collect())
        })
    };
    let current = move || {
        Some(picked())
            .filter(|p| p.len() == 1)
            .and_then(|mut p| p.pop())
    };
    let only = move |name: String| {
        anchor.set_value(Some(name.clone()));
        selected.set(BTreeSet::from([name]));
    };
    let click = move |ev: &web_sys::MouseEvent, name: String| {
        let start = anchor.get_value();
        if ev.shift_key() && start.is_some() {
            shown.with_untracked(|l| {
                let at = |n: &str| l.iter().position(|e| e.name == n);
                if let (Some(a), Some(b)) = (start.as_deref().and_then(at), at(&name)) {
                    selected.set(
                        l[a.min(b)..=a.max(b)]
                            .iter()
                            .map(|e| e.name.clone())
                            .collect(),
                    );
                }
            });
        } else if ev.ctrl_key() && input::is_mac() {
            // This was a right-click, and the menu is open.
        } else if ev.ctrl_key() || ev.meta_key() {
            anchor.set_value(Some(name.clone()));
            selected.update(|s| {
                if !s.remove(&name) {
                    s.insert(name);
                }
            });
        } else {
            only(name);
        }
    };
    let select_all = move || {
        selected.set(shown.with_untracked(|l| l.iter().map(|e| e.name.clone()).collect()));
    };
    let hold = move |cut: bool| {
        let base = dir.get_untracked();
        let paths: Vec<_> = picked().iter().map(|e| join(&base, &e.name)).collect();
        if !paths.is_empty() {
            desk.clip.set(Some(Clip { paths, cut }));
        }
    };
    let transfer = move |clip: Clip, to: String| {
        spawn_local(async move {
            let mut keep_both = false;
            status.try_set(if clip.cut { "Moving…" } else { "Copying…" }.into());
            let result = loop {
                let call = Call::Paste {
                    paths: clip.paths.clone(),
                    to: to.clone(),
                    cut: clip.cut,
                    keep_both,
                };
                match rpc::call(call).await {
                    Err(Failure::Exists(names)) if !keep_both => {
                        let ask = Ask {
                            title: "Keep both?".into(),
                            body: format!(
                                "Already in this folder: {}\nThe pasted items will get a new name. Nothing is replaced.",
                                brief(&names)
                            ),
                            action: "Keep both",
                            ..Ask::default()
                        };
                        if desk.dialogs.ask(ask).await.is_none() {
                            break Ok(());
                        }
                        keep_both = true;
                    }
                    Ok(_) => {
                        // Moved files are no longer where the clipboard says.
                        if clip.cut && desk.clip.with_untracked(|c| c.as_ref() == Some(&clip)) {
                            desk.clip.set(None);
                        }
                        break Ok(());
                    }
                    Err(e) => break Err(e),
                }
            };
            if let Err(e) = result {
                desk.dialogs
                    .tell("Not everything was pasted", rpc::explain(&e));
            }
            status.try_set(String::new());
            desk.changes.update(|n| *n += 1);
        });
    };
    let paste = move || {
        if let Some(clip) = desk.clip.get_untracked() {
            transfer(clip, dir.get_untracked());
        }
    };
    // Slow work that makes something new in this folder.
    let make = move |doing: &'static str, call: Call| {
        status.set(doing.into());
        spawn_local(async move {
            let result = rpc::call(call).await;
            status.try_set(String::new());
            match result {
                Ok(_) => desk.changes.update(|n| *n += 1),
                Err(e) => desk.dialogs.tell("That did not work", rpc::explain(&e)),
            }
        });
    };
    let extract = move |path: String| make("Extracting…", Call::Extract { path });
    let open = move |entry: Entry| {
        let path = join(&dir.get_untracked(), &entry.name);
        if entry.is_dir {
            go(path)
        } else if is_archive(&entry.name) {
            extract(path)
        } else if media(&entry.name).is_none() {
            desk.open(App::Editor(path))
        } else if entry.size <= MAX_BYTES {
            desk.open(App::Viewer(path))
        } else {
            desk.dialogs.tell(
                "This file is too large to show",
                "Download it instead.".into(),
            )
        }
    };
    let ask_name = move |title: &'static str, start: String, action: &'static str| async move {
        let ask = Ask {
            title: title.into(),
            input: Some(start),
            action,
            ..Ask::default()
        };
        let name = desk.dialogs.ask(ask).await?;
        if name.contains('/') || matches!(name.as_str(), "" | "." | "..") {
            desk.dialogs.tell(
                "Invalid name",
                "A name cannot be empty or contain a slash.".into(),
            );
            return None;
        }
        Some(name)
    };
    let create = move || {
        spawn_local(async move {
            if let Some(name) = ask_name("New folder", "New folder".into(), "Create").await {
                run(Call::CreateDir {
                    path: join(&dir.get_untracked(), &name),
                });
            }
        })
    };
    let compress = move || {
        let names: Vec<_> = picked().into_iter().map(|e| e.name).collect();
        let start = match names.as_slice() {
            [] => return,
            [one] => leaf(one).to_owned(),
            _ => "Archive".into(),
        };
        spawn_local(async move {
            if let Some(name) = ask_name("Compress to", format!("{start}.tar.gz"), "Compress").await
            {
                let archive = if name.ends_with(".tar.gz") {
                    name
                } else {
                    format!("{name}.tar.gz")
                };
                make(
                    "Compressing…",
                    Call::Compress {
                        folder: dir.get_untracked(),
                        names,
                        archive,
                    },
                );
            }
        });
    };
    let rename = move || {
        let Some(entry) = current() else { return };
        spawn_local(async move {
            let base = dir.get_untracked();
            let from = join(&base, &entry.name);
            if let Some(name) = ask_name("Rename", leaf(&from).to_owned(), "Rename").await
                && name != leaf(&from)
            {
                run(Call::Rename {
                    to: join(&parent(&from), &name),
                    from,
                });
            }
        })
    };
    // Search results may hold a folder and also things inside it.
    let outermost = move || -> Vec<Entry> {
        let all = picked();
        let inside = |e: &Entry| {
            all.iter()
                .any(|o| e.name.starts_with(&format!("{}/", o.name)))
        };
        all.iter().filter(|e| !inside(e)).cloned().collect()
    };
    let delete = move || {
        let items = outermost();
        if items.is_empty() {
            return;
        }
        let base = dir.get_untracked();
        spawn_local(async move {
            let names: Vec<_> = items.iter().map(|e| e.name.clone()).collect();
            let what = if items.iter().any(|e| e.is_dir && !e.is_link) {
                "Folders are deleted with everything inside them. This cannot be undone."
            } else if items.iter().all(|e| e.is_link) {
                "Only the link is removed, not what it points to."
            } else {
                "This cannot be undone."
            };
            let ask = Ask {
                title: match names.as_slice() {
                    [one] => format!("Delete {one} permanently?"),
                    many => format!("Delete {} items permanently?", many.len()),
                },
                body: format!("From {base}: {}\n{what}", brief(&names)),
                action: "Delete",
                danger: true,
                ..Ask::default()
            };
            if desk.dialogs.ask(ask).await.is_none() {
                return;
            }
            for name in names {
                if let Err(e) = rpc::call(Call::Delete {
                    path: join(&base, &name),
                })
                .await
                {
                    desk.dialogs
                        .tell(&format!("{name} was not deleted"), rpc::explain(&e));
                    break;
                }
            }
            desk.changes.update(|n| *n += 1);
        })
    };
    // Can be undone, so it does not ask.
    let discard = move |paths: Vec<String>| {
        spawn_local(async move {
            let mut names = Vec::new();
            for path in &paths {
                match rpc::call(Call::Trash { path: path.clone() }).await {
                    Ok(Reply::Trashed { name }) => names.push(name),
                    Ok(_) => {}
                    Err(e) => {
                        let hint = if e == Failure::NoTrash {
                            "\nChoose “Delete Permanently” in its menu."
                        } else {
                            ""
                        };
                        let title = format!("{} was not moved to the Trash", leaf(path));
                        desk.dialogs
                            .tell(&title, format!("{}{hint}", rpc::explain(&e)));
                        break;
                    }
                }
            }
            if !names.is_empty() {
                desk.undo.set(names);
            }
            desk.changes.update(|n| *n += 1);
        });
    };
    let trash = move || {
        let base = dir.get_untracked();
        discard(outermost().iter().map(|e| join(&base, &e.name)).collect());
    };
    let undo = move || {
        let names = desk.undo.get_untracked();
        desk.undo.set(Vec::new());
        spawn_local(async move {
            for name in names {
                if let Err(e) = rpc::call(Call::TrashRestore { name }).await {
                    desk.dialogs
                        .tell("Not everything could be restored", rpc::explain(&e));
                    break;
                }
            }
            desk.changes.update(|n| *n += 1);
        });
    };
    let session = move || desk.session();
    let download = move || {
        let (session, base) = (session(), dir.get_untracked());
        let files: Vec<_> = picked().into_iter().filter(|e| !e.is_dir).collect();
        spawn_local(async move {
            for entry in files {
                self::download(&session, &join(&base, &entry.name));
                // Browsers drop downloads that start at the same instant.
                gloo_timers::future::TimeoutFuture::new(250).await;
            }
        });
    };
    let upload = move |files: Option<web_sys::FileList>| {
        let files: Vec<_> = files
            .map(|l| (0..l.length()).filter_map(|i| l.get(i)).collect())
            .unwrap_or_default();
        spawn_local(async move {
            let base = dir.get_untracked();
            for file in files {
                let name = file.name();
                status.set(format!("Uploading {name}…"));
                let url = file_url(&session(), &join(&base, &name));
                let mut result = put(&url, &file).await;
                if matches!(result, Ok((409, _))) {
                    let ask = Ask {
                        title: format!("Replace {name}?"),
                        body: "A file with this name already exists in this folder.".into(),
                        action: "Replace",
                        danger: true,
                        ..Ask::default()
                    };
                    if desk.dialogs.ask(ask).await.is_none() {
                        continue;
                    }
                    result = put(&format!("{url}&overwrite=true"), &file).await;
                }
                match result {
                    Ok((200..=299, _)) => {}
                    Ok((_, text)) => desk.dialogs.tell(&format!("{name} was not uploaded"), text),
                    Err(_) => desk.dialogs.tell(
                        &format!("{name} was not uploaded"),
                        "The transfer was interrupted. Folders cannot be uploaded.".into(),
                    ),
                }
            }
            desk.changes.update(|n| *n += 1);
        });
    };

    let none = move || selected.with(BTreeSet::is_empty);
    let not_one = move || selected.with(|s| s.len() != 1);
    let not_files = move || {
        none()
            || selected
                .with(|s| entries.with(|l| l.iter().any(|e| e.is_dir && s.contains(&e.name))))
    };
    let empty_clip = move || desk.clip.with(Option::is_none);
    let terminal = move || desk.open(App::Terminal(Some(dir.get_untracked())));
    let toolbar = view! {
        <button on:click=move |_| hold(true) prop:disabled=none>"Cut"</button>
        <button on:click=move |_| hold(false) prop:disabled=none>"Copy"</button>
        <button on:click=move |_| paste() prop:disabled=empty_clip>"Paste"</button>
        <button on:click=move |_| rename() prop:disabled=not_one>"Rename"</button>
        <button title="Move to Trash" on:click=move |_| trash() prop:disabled=none>"Delete"</button>
        <button on:click=move |_| download() prop:disabled=not_files>"Download"</button>
        <button on:click=move |_| terminal()>"Terminal here"</button>
    };
    let in_tab = move |path: String| desk.open_tab(win, App::Files(path));
    let item_menu = move || {
        let (none, one) = (untrack(none), !untrack(not_one));
        let folder = current()
            .filter(|e| e.is_dir)
            .map(|e| join(&dir.get_untracked(), &e.name));
        let mut items = vec![
            item("Open", one, move || {
                if let Some(e) = current() {
                    open(e)
                }
            }),
            item("Cut", !none, move || hold(true)),
            item("Copy", !none, move || hold(false)),
            item("Rename", one, rename),
            item("Download", !untrack(not_files), download),
            item("Compress…", !none, compress),
            item("Move to Trash", !none, trash),
            item("Delete Permanently…", !none, delete),
            item("Properties", one, move || {
                if let Some(e) = current() {
                    desk.open(App::Properties(join(&dir.get_untracked(), &e.name)));
                }
            }),
        ];
        if let Some(archive) = current().filter(|e| !e.is_dir && is_archive(&e.name)) {
            let path = join(&dir.get_untracked(), &archive.name);
            items.insert(1, item("Extract Here", true, move || extract(path.clone())));
        }
        if let Some(folder) = folder {
            items.insert(
                1,
                item("Open in New Tab", true, move || in_tab(folder.clone())),
            );
        }
        items
    };
    let folder_menu = move || {
        vec![
            item("New folder", true, create),
            item("Paste", !untrack(empty_clip), paste),
            item(
                "Undo Move to Trash",
                !desk.undo.with_untracked(Vec::is_empty),
                undo,
            ),
            item("Select all", true, select_all),
            item("Terminal here", true, terminal),
            item("Disk Usage", true, move || {
                desk.open(App::Usage(dir.get_untracked()))
            }),
            item("Properties", true, move || {
                desk.open(App::Properties(dir.get_untracked()))
            }),
            item("New Tab", true, move || desk.new_tab(win)),
        ]
    };
    // Moves the keyboard to a neighbouring item and selects it.
    let step = move |key: &str, extend: bool| {
        let Some(area) = area.get_untracked() else {
            return;
        };
        let Ok(rows) = area.query_selector_all("tbody tr") else {
            return;
        };
        let row = |i: u32| {
            rows.get(i)
                .and_then(|n| n.dyn_into::<web_sys::HtmlElement>().ok())
        };
        let focused = active_element();
        let at = (0..rows.length()).find(|i| {
            row(*i).is_some_and(|r| focused.as_deref() == Some(r.unchecked_ref::<web_sys::Node>()))
        });
        let columns = match row(0) {
            Some(first) if !as_list.get_untracked() => (0..rows.length())
                .take_while(|i| row(*i).is_some_and(|r| r.offset_top() == first.offset_top()))
                .count() as u32,
            _ => 1,
        };
        let next = match (at, key) {
            (None, _) => Some(0),
            (Some(i), "ArrowRight") => Some(i + 1),
            (Some(i), "ArrowLeft") => i.checked_sub(1),
            (Some(i), "ArrowDown") => Some(i + columns),
            (Some(i), _) => i.checked_sub(columns),
        };
        let Some((next, target)) = next.and_then(|n| Some((n, row(n)?))) else {
            return;
        };
        let _ = target.focus();
        let Some(name) = shown.with_untracked(|l| l.get(next as usize).map(|e| e.name.clone()))
        else {
            return;
        };
        if extend {
            selected.update(|s| {
                s.insert(name);
            });
        } else {
            only(name);
        }
    };
    let keys = move |ev: web_sys::KeyboardEvent| {
        let on = |tag: &str| active_element().is_some_and(|e| e.tag_name() == tag);
        let key = ev.key();
        // Text fields keep every key; buttons keep the ones that press them.
        if on("INPUT") || (on("BUTTON") && matches!(key.as_str(), "Enter" | " ")) {
            return;
        }
        if ev.ctrl_key() || ev.meta_key() {
            match input::letter(&ev).as_str() {
                "c" => hold(false),
                "x" => hold(true),
                "v" => paste(),
                "a" => select_all(),
                // Mac keyboards have no Delete key.
                "backspace" => trash(),
                "z" if !ev.shift_key() => undo(),
                "arrowup" => go(parent(&dir.get_untracked())),
                _ => return,
            }
        } else {
            match key.as_str() {
                "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" => step(&key, ev.shift_key()),
                "Enter" => {
                    if let Some(e) = current() {
                        open(e)
                    }
                }
                "Delete" if ev.shift_key() => delete(),
                "Delete" => trash(),
                "Backspace" => go(parent(&dir.get_untracked())),
                "F2" => rename(),
                "Escape" => selected.set(BTreeSet::new()),
                _ => return,
            }
        }
        ev.prevent_default();
    };

    let dragged = move || desk.dragging.get_untracked();
    // Moves, as in Ubuntu; Ctrl copies, or Option on a Mac.
    let receive = move |ev: &web_sys::DragEvent, to: String| {
        let Some(paths) = dragged() else { return };
        desk.dragging.set(None);
        let cut = !(ev.ctrl_key() || ev.alt_key());
        let paths: Vec<_> = paths
            .into_iter()
            .filter(|p| *p != to && !(cut && parent(p) == to))
            .collect();
        if !paths.is_empty() {
            transfer(Clip { paths, cut }, to);
        }
    };

    // Hidden files are counted, so an "empty" folder is never a surprise.
    let summary = move || {
        let results = found
            .with(|f| f.as_ref().map(|f| format!(" found for “{f}”")))
            .unwrap_or_default();
        let (all, visible) = (entries.with(Vec::len), shown.with(Vec::len));
        let s = if visible == 1 { "" } else { "s" };
        let chosen = match selected.with(BTreeSet::len) {
            0 => String::new(),
            n => format!(", {n} selected"),
        };
        match all - visible {
            0 => format!("{visible} item{s}{results}{chosen}"),
            n => format!("{visible} item{s}{results}, {n} hidden{chosen}"),
        }
    };
    let places = [
        ("Home", home),
        ("Computer", "/".into()),
        ("Settings", "/etc".into()),
        ("Logs", "/var/log".into()),
        ("Temporary", "/tmp".into()),
    ]
    .map(|(label, path): (_, String)| {
        let path = StoredValue::new(path);
        view! {
            <button
                class:active=move || dir.with(|d| path.with_value(|p| p == d))
                title=path.get_value()
                on:click=move |_| go(path.get_value())
                on:drop=move |ev| {
                    ev.stop_propagation();
                    receive(&ev, path.get_value());
                }
                on:contextmenu=move |ev| {
                    let items = vec![
                        item("Open", true, move || go(path.get_value())),
                        item("Open in New Tab", true, move || in_tab(path.get_value())),
                    ];
                    desk.show_menu(&ev, items);
                }
            >
                {label}
            </button>
        }
    });

    view! {
        <div
            class="app"
            class:drop=over
            on:keydown=keys
            on:dragover=move |ev| {
                ev.prevent_default();
                let here = dir.get_untracked();
                over.set(dragged().is_none_or(|p| p.iter().any(|p| parent(p) != here)));
            }
            on:dragleave=move |_| over.set(false)
            on:drop=move |ev| {
                ev.prevent_default();
                over.set(false);
                if dragged().is_some() {
                    receive(&ev, dir.get_untracked());
                } else {
                    upload(ev.data_transfer().and_then(|d| d.files()));
                }
            }
        >
            <form
                class="toolbar"
                on:submit=move |ev| {
                    ev.prevent_default();
                    go(typed.get_untracked());
                }
            >
                // With two fields, Enter only works if there is a submit button.
                <button hidden></button>
                <button type="button" aria-label="Parent folder" on:click=move |_| go(parent(&dir.get_untracked()))>"↑"</button>
                <button type="button" aria-label="Refresh" on:click=move |_| go(dir.get_untracked())>"↻"</button>
                <input class="grow" aria-label="Folder path" spellcheck="false" bind:value=typed />
                <input
                    type="search"
                    class="search"
                    aria-label="Search in this folder"
                    placeholder="Search"
                    bind:value=wanted
                    on:keydown=move |ev| {
                        let text = wanted.get_untracked().trim().to_owned();
                        match ev.key().as_str() {
                            "Enter" if text.is_empty() => go(dir.get_untracked()),
                            "Enter" => find(text),
                            "Escape" => go(dir.get_untracked()),
                            _ => return,
                        }
                        ev.prevent_default();
                    }
                />
                <button type="button" on:click=move |_| create()>"New folder"</button>
                <button type="button" on:click=move |_| if let Some(p) = picker.get_untracked() { p.click() }>"Upload"</button>
                <input
                    node_ref=picker
                    type="file"
                    multiple
                    hidden
                    on:change=move |_| {
                        if let Some(p) = picker.get_untracked() {
                            upload(p.files());
                            // The list is read already; clearing allows the same file again.
                            p.set_value("");
                        }
                    }
                />
            </form>
            <div class="toolbar">
                {toolbar}
                <span class="grow"></span>
                <button
                    aria-pressed=move || hidden.get().to_string()
                    class:on=hidden
                    on:click=move |_| {
                        hidden.update(|h| *h = !*h);
                        remember("files-hidden", hidden.get_untracked());
                        selected.set(BTreeSet::new());
                    }
                >
                    "Hidden files"
                </button>
                <button on:click=move |_| {
                    as_list.update(|l| *l = !*l);
                    remember("files-list", as_list.get_untracked());
                }>{move || if as_list.get() { "Icons" } else { "List" }}</button>
            </div>
            <div class="split">
            <nav class="places" aria-label="Places">
                {places}
                <button
                    on:click=move |_| desk.open(App::Trash)
                    on:drop=move |ev| {
                        ev.stop_propagation();
                        over.set(false);
                        if let Some(paths) = dragged() {
                            desk.dragging.set(None);
                            discard(paths);
                        }
                    }
                >
                    "Trash"
                </button>
            </nav>
            <div
                class="scroll"
                tabindex="-1"
                node_ref=area
                on:click=move |ev| {
                    let blank = ev
                        .target()
                        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                        .is_some_and(|e| matches!(e.closest("tr"), Ok(None)));
                    if blank {
                        selected.set(BTreeSet::new());
                    }
                }
                on:contextmenu=move |ev| desk.show_menu(&ev, folder_menu())
            >
                <table class="list" class:icons=move || !as_list.get()>
                    <thead>
                        <tr><th>"Name"</th><th class="num">"Size"</th><th>"Modified"</th><th>"Permissions"</th></tr>
                    </thead>
                    <tbody>
                        <For each=move || shown.get() key=|e| (e.name.clone(), e.size, e.mtime, e.mode) let:entry>
                            {
                                let name = StoredValue::new(entry.name.clone());
                                let item = StoredValue::new(entry.clone());
                                let target = RwSignal::new(false);
                                let is_dir = entry.is_dir;
                                // Any folder but the dragged one itself.
                                let accepts = move || {
                                    let own = join(&dir.get_untracked(), &name.get_value());
                                    is_dir && dragged().is_some_and(|p| !p.contains(&own))
                                };
                                let picked = move || selected.with(|s| name.with_value(|n| s.contains(n)));
                                let is_cut = move || {
                                    desk.clip.with(|c| {
                                        c.as_ref().is_some_and(|c| {
                                            c.cut && c.paths.contains(&join(&dir.get(), &name.get_value()))
                                        })
                                    })
                                };
                                view! {
                                    <tr
                                        tabindex="0"
                                        draggable="true"
                                        class:target=target
                                        on:dragstart=move |ev| {
                                            if !picked() {
                                                only(name.get_value());
                                            }
                                            let base = dir.get_untracked();
                                            let paths: Vec<_> = outermost().iter().map(|e| join(&base, &e.name)).collect();
                                            // Firefox drags nothing without data.
                                            if let Some(data) = ev.data_transfer() {
                                                let _ = data.set_data("text/plain", &paths.join("\n"));
                                                data.set_effect_allowed("copyMove");
                                            }
                                            desk.dragging.set(Some(paths));
                                        }
                                        on:dragend=move |_| desk.dragging.set(None)
                                        on:dragover=move |ev| {
                                            if accepts() {
                                                ev.prevent_default();
                                                ev.stop_propagation();
                                                over.set(false);
                                                target.set(true);
                                            }
                                        }
                                        on:dragleave=move |_| target.set(false)
                                        on:drop=move |ev| {
                                            target.set(false);
                                            if accepts() {
                                                ev.stop_propagation();
                                                receive(&ev, join(&dir.get_untracked(), &name.get_value()));
                                            }
                                        }
                                        title=entry.name.clone()
                                        class:picked=picked
                                        class:cut=is_cut
                                        aria-selected=move || picked().to_string()
                                        on:click=move |ev| click(&ev, name.get_value())
                                        on:keyup=move |ev| if ev.key() == "Tab" { only(name.get_value()) }
                                        on:dblclick=move |_| open(item.get_value())
                                        on:contextmenu=move |ev| {
                                            // On part of a selection, the menu acts on all of it.
                                            if !picked() {
                                                only(name.get_value());
                                            }
                                            desk.show_menu(&ev, item_menu());
                                        }
                                    >
                                        <td>
                                            <span class="glyph" class:folder=entry.is_dir aria-hidden="true"></span>
                                            <span class="name">{entry.name.clone()} {entry.is_link.then_some(" (link)")}</span>
                                        </td>
                                        <td class="num">{if entry.is_dir { String::new() } else { human(entry.size) }}</td>
                                        <td>{when(entry.mtime)}</td>
                                        <td class="mono">{rwx(entry.mode)}</td>
                                    </tr>
                                }
                            }
                        </For>
                    </tbody>
                </table>
            </div>
            </div>
            <div class="statusbar" role="status">
                {move || if status.with(String::is_empty) { summary() } else { status.get() }}
            </div>
        </div>
    }
}
