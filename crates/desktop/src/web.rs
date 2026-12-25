//! The browser. The gateway runs a real one that uses the server's network;
//! this shows its pictures and passes on what the user does.

use cssh_protocol::{
    ALT, CTRL, Call, META, MouseKind, Port, Reply, SHIFT, WebEvent, WebInput, WebStart, browse,
};
use leptos::{html, prelude::*, task::spawn_local};
use send_wrapper::SendWrapper;
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::JsFuture;

use crate::{
    desk::{App, Desk, Tab, Win},
    dialog::Ask,
    input,
    menu::item,
    rpc::{self, TermEvent},
};

/// Listening, but not with web pages: SSH, mail, DNS, databases and so on.
const NOT_WEB: [u16; 16] = [
    22, 25, 53, 110, 111, 143, 465, 587, 993, 995, 3306, 5432, 5672, 6379, 11211, 27017,
];

#[derive(Clone, PartialEq)]
enum Page {
    Start,
    Opening,
    Live,
    Failed(String),
}

fn mods(ev: &web_sys::MouseEvent) -> u8 {
    [
        (ev.alt_key(), ALT),
        (ev.ctrl_key(), CTRL),
        (ev.meta_key(), META),
        (ev.shift_key(), SHIFT),
    ]
    .iter()
    .map(|(on, bit)| if *on { *bit } else { 0 })
    .sum()
}

/// What an editing key does. On a Mac the system decides that, not the web
/// page's engine, so the hidden browser has to be told.
fn command(ev: &web_sys::KeyboardEvent) -> &'static str {
    let main = if input::is_mac() {
        ev.meta_key() && !ev.ctrl_key()
    } else {
        ev.ctrl_key() && !ev.meta_key()
    };
    let shift = ev.shift_key();
    if main && !ev.alt_key() {
        match (input::letter(ev).as_str(), shift) {
            ("a", false) => return "selectAll",
            ("c", false) => return "copy",
            ("x", false) => return "cut",
            ("z", false) => return "undo",
            ("z", true) => return "redo",
            _ => {}
        }
    }
    if !input::is_mac() || ev.ctrl_key() {
        return "";
    }
    let key = ev.key();
    match (key.as_str(), ev.meta_key(), ev.alt_key(), shift) {
        ("ArrowLeft", true, _, false) => "moveToBeginningOfLine",
        ("ArrowLeft", true, _, true) => "moveToBeginningOfLineAndModifySelection",
        ("ArrowRight", true, _, false) => "moveToEndOfLine",
        ("ArrowRight", true, _, true) => "moveToEndOfLineAndModifySelection",
        ("ArrowUp", true, _, false) => "moveToBeginningOfDocument",
        ("ArrowUp", true, _, true) => "moveToBeginningOfDocumentAndModifySelection",
        ("ArrowDown", true, _, false) => "moveToEndOfDocument",
        ("ArrowDown", true, _, true) => "moveToEndOfDocumentAndModifySelection",
        ("ArrowLeft", _, true, false) => "moveWordLeft",
        ("ArrowLeft", _, true, true) => "moveWordLeftAndModifySelection",
        ("ArrowRight", _, true, false) => "moveWordRight",
        ("ArrowRight", _, true, true) => "moveWordRightAndModifySelection",
        ("Backspace", true, _, _) => "deleteToBeginningOfLine",
        ("Backspace", _, true, _) => "deleteWordBackward",
        _ => "",
    }
}

#[component]
pub fn Web(desk: Desk, win: Win, tab: Tab, start: WebStart) -> impl IntoView {
    let id = tab.id;
    let bar = NodeRef::<html::Input>::new();
    let find = NodeRef::<html::Input>::new();
    let screen = NodeRef::<html::Canvas>::new();
    let keys = NodeRef::<html::Textarea>::new();
    let text = RwSignal::new(String::new());
    let page = RwSignal::new(Page::Start);
    let ports = RwSignal::new(None::<Vec<Port>>);
    let (back, forward, loading) = (
        RwSignal::new(false),
        RwSignal::new(false),
        RwSignal::new(false),
    );
    let finding = RwSignal::new(false);
    let missing = RwSignal::new(false);
    let saved = RwSignal::new(None::<String>);
    let cursor = RwSignal::new(String::from("default"));
    // Where a menu asked for by the page should open.
    let pointer = StoredValue::new((0, 0));

    let send = move |input: WebInput| {
        rpc::send_term(
            id,
            &serde_json::to_vec(&input).expect("input always serialises"),
        );
    };
    let live = move || page.with_untracked(|p| *p == Page::Live);
    let size = move || {
        let Some(el) = screen.get_untracked().filter(|_| live()) else {
            return;
        };
        let (width, height) = (
            el.client_width().max(0) as u32,
            el.client_height().max(0) as u32,
        );
        send(WebInput::Size {
            width,
            height,
            scale: input::window().device_pixel_ratio(),
        });
    };
    let list = move || {
        spawn_local(async move {
            let mut found = match rpc::call(Call::Ports).await {
                Ok(Reply::Ports(found)) => found,
                _ => Vec::new(),
            };
            found.retain(|p| !NOT_WEB.contains(&p.port));
            ports.try_set(Some(found));
        });
    };
    let open = move |start: WebStart| {
        page.set(Page::Opening);
        spawn_local(async move {
            let call = Call::WebOpen {
                page: id,
                start,
                scale: input::window().device_pixel_ratio(),
            };
            let result = rpc::call(call).await;
            let gone = page.try_set(match result {
                Ok(_) => Page::Live,
                Err(e) => Page::Failed(rpc::explain(&e)),
            });
            // The tab was closed while the page was still on its way.
            if gone.is_some() {
                let _ = rpc::call(Call::WebClose { page: id }).await;
            }
        });
    };
    let go = move |typed: String| {
        if typed.trim().is_empty() {
            return;
        }
        let url = browse(&typed);
        text.set(url.clone());
        tab.app.set_value(App::Web(url.clone()));
        if live() {
            send(WebInput::Go(url));
            desk.raise(win);
        } else if page.with_untracked(|p| *p != Page::Opening) {
            open(WebStart::Address(url));
        }
    };
    list();
    match start {
        WebStart::Address(to) => go(to),
        popup => open(popup),
    }
    Effect::new(move |_| {
        if page.with(|p| *p == Page::Live) {
            input::after_paint(move || {
                if page.try_get_untracked().is_some() {
                    size();
                    desk.raise(win);
                }
            });
        }
    });

    Effect::new(move |_| {
        let dark = desk.look.get().is_dark();
        if page.with(|p| *p == Page::Live) {
            send(WebInput::Dark(dark));
        }
    });

    let ask = move |kind: String, message: String, default: String| {
        spawn_local(async move {
            let prompt = kind == "prompt";
            let leaving = kind == "beforeunload";
            let ask = Ask {
                title: if leaving {
                    "Leave this page?".into()
                } else {
                    untrack(|| tab.title.get())
                },
                body: if leaving {
                    "What you entered may not be saved.".into()
                } else {
                    message
                },
                input: prompt.then_some(default),
                action: if leaving { "Leave" } else { "OK" },
                notice: kind == "alert",
                ..Ask::default()
            };
            let answer = desk.dialogs.ask(ask).await;
            send(WebInput::Answer {
                ok: answer.is_some(),
                text: answer.unwrap_or_default(),
            });
        });
    };
    let sign_in = move |site: String| {
        spawn_local(async move {
            let ask = |title: String, secret: bool| Ask {
                title,
                body: if secret {
                    String::new()
                } else {
                    format!("{site} asks for a name and password.")
                },
                input: Some(String::new()),
                secret,
                action: if secret { "Sign in" } else { "Next" },
                ..Ask::default()
            };
            let who = match desk.dialogs.ask(ask("User name".into(), false)).await {
                Some(user) => {
                    let password = desk
                        .dialogs
                        .ask(ask(format!("Password for {user}"), true))
                        .await;
                    password.map(|p| (user, p))
                }
                None => None,
            };
            send(WebInput::SignIn(who));
        });
    };
    let attach = move || {
        spawn_local(async move {
            let home = desk
                .info
                .with_untracked(|i| i.as_ref().map_or(String::new(), |i| i.home.clone()));
            let ask = Ask {
                title: "Choose a file on the server".into(),
                body: "The page asks for a file. Enter its full path.".into(),
                input: Some(format!("{}/", home.trim_end_matches('/'))),
                action: "Choose",
                ..Ask::default()
            };
            if let Some(path) = desk.dialogs.ask(ask).await {
                send(WebInput::Attach(path));
            }
        });
    };
    let paste = move || {
        spawn_local(async move {
            let text = JsFuture::from(input::window().navigator().clipboard().read_text()).await;
            if let Some(text) = text.ok().and_then(|t| t.as_string()) {
                send(WebInput::Insert(text));
            }
        });
    };
    let editing = move |command: &'static str, key: &'static str| {
        let mods = if input::is_mac() { META } else { CTRL };
        for down in [true, false] {
            send(WebInput::Key {
                down,
                repeat: false,
                key: key.into(),
                code: format!("Key{}", key.to_uppercase()),
                number: u32::from(key.as_bytes()[0].to_ascii_uppercase()),
                text: String::new(),
                mods,
                command: command.into(),
            });
        }
    };
    let menu = move |link: Option<String>, some: bool| {
        let mut items = Vec::new();
        if let Some(link) = link {
            let copy = link.clone();
            items.push(item("Open Link in New Tab", true, move || {
                desk.open_tab(win, App::Web(link.clone()))
            }));
            items.push(item("Copy Link", true, move || {
                let _ = input::window().navigator().clipboard().write_text(&copy);
            }));
        }
        items.extend([
            item("Back", back.get_untracked(), move || send(WebInput::Back)),
            item("Forward", forward.get_untracked(), move || {
                send(WebInput::Forward)
            }),
            item("Reload", true, move || send(WebInput::Reload)),
            item("Copy", some, move || editing("copy", "c")),
            item("Paste", true, paste),
            item("Select All", true, move || editing("selectAll", "a")),
            item("Find in Page…", true, move || finding.set(true)),
        ]);
        desk.menu_at(pointer.get_value(), items);
    };

    // One picture at a time: the next is asked for once this one is drawn.
    let (came, shown) = (StoredValue::new(0u32), StoredValue::new(0u32));
    let draw = move |data: &[u8]| {
        came.update_value(|n| *n += 1);
        let mine = came.get_value();
        let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(data));
        let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).expect("a blob of bytes");
        spawn_local(async move {
            let bitmap = match input::window().create_image_bitmap_with_blob(&blob) {
                Ok(promise) => JsFuture::from(promise).await.ok(),
                Err(_) => None,
            };
            // They can be ready in another order than they came.
            let newest = shown.try_get_value().is_some_and(|n| n < mine);
            if let (Some(bitmap), Some(Some(canvas)), true) =
                (bitmap, screen.try_get_untracked(), newest)
            {
                shown.set_value(mine);
                let bitmap: web_sys::ImageBitmap = bitmap.unchecked_into();
                if (canvas.width(), canvas.height()) != (bitmap.width(), bitmap.height()) {
                    canvas.set_width(bitmap.width());
                    canvas.set_height(bitmap.height());
                }
                if let Ok(Some(pen)) = canvas.get_context("2d") {
                    let pen: web_sys::CanvasRenderingContext2d = pen.unchecked_into();
                    let _ = pen.draw_image_with_image_bitmap(&bitmap, 0.0, 0.0);
                }
                bitmap.close();
            }
            send(WebInput::Drawn);
        });
    };
    rpc::listen_term(id, move |event| {
        if let TermEvent::Data(data) = event {
            draw(data);
        }
    });
    rpc::listen_web(id, move |event| match event {
        WebEvent::State {
            url,
            title,
            back: b,
            forward: f,
            loading: l,
        } => {
            back.set(b);
            forward.set(f);
            loading.set(l);
            tab.title.set(if title.is_empty() {
                "Web Browser".into()
            } else {
                title
            });
            // An error page has no address of its own.
            if !url.is_empty() && !url.starts_with("chrome-error:") {
                tab.app.set_value(App::Web(url.clone()));
                // Never under the user's hands.
                let typing = bar
                    .get_untracked()
                    .is_some_and(|b| input::active_element().as_ref() == Some(b.as_ref()));
                if !typing {
                    text.set(url);
                }
            }
        }
        WebEvent::Cursor(shape) => {
            // Comes from the page, so only plain names may reach our styles.
            if shape.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
                cursor.set(shape);
            }
        }
        WebEvent::Copied(text) => {
            let _ = input::window().navigator().clipboard().write_text(&text);
        }
        WebEvent::Choices(list) => {
            let items = list
                .into_iter()
                .enumerate()
                .map(|(i, (label, on))| item(label, on, move || send(WebInput::Choose(i as u32))))
                .collect();
            desk.menu_at(pointer.get_value(), items);
        }
        WebEvent::Menu { link, text } => menu(link, text),
        WebEvent::Ask {
            kind,
            message,
            default,
        } => ask(kind, message, default),
        WebEvent::Attach => attach(),
        WebEvent::SignIn { site } => sign_in(site),
        WebEvent::Popup { id } => desk.open_tab(win, App::Popup(id)),
        WebEvent::Found(found) => missing.set(!found),
        WebEvent::Saved { path } => {
            saved.set(Some(path));
            desk.changes.update(|n| *n += 1);
        }
        WebEvent::Notice(text) => desk.dialogs.tell("Web Browser", text),
        WebEvent::Closed => desk.close_tab(win, id),
        WebEvent::Crashed => page.set(Page::Failed(
            "This page stopped working. Reload to open it again.".into(),
        )),
    });

    // Hidden tabs and windows have no size, and then send no pictures.
    let on_box = Closure::<dyn FnMut()>::new(size);
    let observer = web_sys::ResizeObserver::new(on_box.as_ref().unchecked_ref()).unwrap();
    let watcher = observer.clone();
    Effect::new(move |_| {
        if let Some(el) = screen.get() {
            watcher.disconnect();
            watcher.observe(&el);
        }
    });
    let keep = SendWrapper::new((observer, on_box));
    on_cleanup(move || {
        keep.0.disconnect();
        rpc::forget_term(id);
        rpc::forget_web(id);
        spawn_local(async move {
            let _ = rpc::call(Call::WebClose { page: id }).await;
        });
    });

    let take_keys = move || {
        if let Some(keys) = keys.get_untracked() {
            let _ = keys.focus();
        }
    };
    let to_bar = move || {
        if let Some(bar) = bar.get_untracked() {
            let _ = bar.focus();
            bar.select();
        }
    };
    desk.on_front(
        win,
        tab,
        move || {
            if live() { take_keys() } else { to_bar() }
        },
    );
    let reload = move || {
        if live() {
            send(WebInput::Reload);
        } else {
            go(text.get_untracked());
        }
    };
    Effect::new(move |_| {
        if finding.get()
            && let Some(find) = find.get()
        {
            let _ = find.focus();
            find.select();
        }
    });

    // The browser's own shortcuts, wherever the keyboard is in this tab.
    let shortcut = move |ev: web_sys::KeyboardEvent| {
        let mac = input::is_mac();
        let main = if mac {
            ev.meta_key() && !ev.ctrl_key()
        } else {
            ev.ctrl_key() && !ev.meta_key()
        };
        let plain = !ev.shift_key() && !ev.alt_key();
        let key = input::letter(&ev);
        match key.as_str() {
            "l" if main && plain => to_bar(),
            "r" if main && plain => reload(),
            "f" if main && plain && live() => finding.set(true),
            "[" if mac && main && plain => send(WebInput::Back),
            "]" if mac && main && plain => send(WebInput::Forward),
            "arrowleft" if !mac && ev.alt_key() && !main => send(WebInput::Back),
            "arrowright" if !mac && ev.alt_key() && !main => send(WebInput::Forward),
            "f5" => reload(),
            _ => return,
        }
        ev.prevent_default();
        ev.stop_propagation();
    };
    let press = move |ev: web_sys::KeyboardEvent| {
        let down = ev.type_() == "keydown";
        let main = if input::is_mac() {
            ev.meta_key()
        } else {
            ev.ctrl_key()
        };
        // Accents and other scripts are put together in the field below.
        // Pasting comes as an event of its own.
        if ev.is_composing()
            || ev.key_code() == 229
            || ev.key() == "Dead"
            || (main && input::letter(&ev) == "v")
        {
            return;
        }
        ev.prevent_default();
        let key = ev.key();
        let typed = !ev.meta_key() && (!ev.ctrl_key() || ev.get_modifier_state("AltGraph"));
        let text = match key.as_str() {
            "Enter" => "\r".to_owned(),
            k if typed && k.chars().count() == 1 => k.to_owned(),
            _ => String::new(),
        };
        let bits = [
            (ev.alt_key(), ALT),
            (ev.ctrl_key(), CTRL),
            (ev.meta_key(), META),
            (ev.shift_key(), SHIFT),
        ];
        let one = |down: bool, text: String| WebInput::Key {
            down,
            repeat: ev.repeat(),
            key: key.clone(),
            code: ev.code(),
            number: ev.key_code(),
            text,
            mods: bits
                .iter()
                .map(|(on, bit)| if *on { *bit } else { 0 })
                .sum(),
            command: if down {
                command(&ev).into()
            } else {
                String::new()
            },
        };
        send(one(down, if down { text } else { String::new() }));
        // Macs never report the release of a key while Cmd is held.
        if down && ev.meta_key() && key != "Meta" {
            send(one(false, String::new()));
        }
    };
    let composed = move || {
        if let Some(keys) = keys.get_untracked() {
            let text = keys.value();
            keys.set_value("");
            if !text.is_empty() {
                send(WebInput::Insert(text));
            }
        }
    };
    let composing = StoredValue::new(false);

    let mouse = move |ev: &web_sys::MouseEvent, kind: MouseKind| {
        pointer.set_value((ev.client_x(), ev.client_y()));
        // As everywhere on a Mac, Ctrl-click is a right-click.
        let second =
            input::is_mac() && ev.ctrl_key() && ev.button() == 0 && kind != MouseKind::Move;
        send(WebInput::Mouse {
            kind,
            x: ev.offset_x().into(),
            y: ev.offset_y().into(),
            button: match (second, kind) {
                (true, _) => 2,
                (_, MouseKind::Move) => match ev.buttons() {
                    b if b & 1 != 0 => 0,
                    b if b & 2 != 0 => 2,
                    b if b & 4 != 0 => 1,
                    _ => -1,
                },
                _ => ev.button(),
            },
            buttons: if second { 2 } else { ev.buttons() },
            clicks: if kind == MouseKind::Move {
                0
            } else {
                ev.detail().max(1)
            },
            mods: if second { mods(ev) & !CTRL } else { mods(ev) },
        });
    };
    let wheel = move |ev: web_sys::WheelEvent| {
        ev.prevent_default();
        let unit = match ev.delta_mode() {
            web_sys::WheelEvent::DOM_DELTA_LINE => 18.0,
            web_sys::WheelEvent::DOM_DELTA_PAGE => 400.0,
            _ => 1.0,
        };
        send(WebInput::Wheel {
            x: ev.offset_x().into(),
            y: ev.offset_y().into(),
            dx: ev.delta_x() * unit,
            dy: ev.delta_y() * unit,
            // Pinching looks like Ctrl and the wheel.
            mods: mods(&ev) & !CTRL,
        });
    };
    let search = move |back: bool| {
        if let Some(find) = find.get_untracked() {
            send(WebInput::Find {
                text: find.value(),
                back,
            });
        }
    };
    let stop_finding = move || {
        finding.set(false);
        missing.set(false);
        take_keys();
    };
    let clear = move |_| {
        spawn_local(async move {
            let ask = Ask {
                title: "Clear browsing data?".into(),
                body: "Signs you out of all websites opened on this server and forgets their data. All web pages close.".into(),
                action: "Clear",
                danger: true,
                ..Ask::default()
            };
            if desk.dialogs.ask(ask).await.is_some()
                && let Err(e) = rpc::call(Call::WebClear).await
            {
                desk.dialogs
                    .tell("Could not clear everything", rpc::explain(&e));
            }
        });
    };

    let start_page = move || {
        view! {
            <div class="scroll panel">
                <h2>"Running on this server"</h2>
                {move || match ports.get() {
                    None => view! { <p class="hint">"Looking…"</p> }.into_any(),
                    Some(list) if list.is_empty() => view! { <p class="hint">"No websites found."</p> }.into_any(),
                    Some(list) => {
                        view! {
                            <div class="choices">
                                {list
                                    .into_iter()
                                    .map(|p| {
                                        let scheme = if p.port == 443 { "https://" } else { "" };
                                        let shown = format!("{}:{}", p.host, p.port);
                                        let to = format!("{scheme}{shown}");
                                        view! { <button on:click=move |_| go(to.clone())>{shown}</button> }
                                    })
                                    .collect_view()}
                            </div>
                        }
                            .into_any()
                    }
                }}
                <p class="hint">"Everything you open here is reached from the server, not from this computer."</p>
                <button on:click=clear>"Clear Browsing Data…"</button>
            </div>
        }
    };
    view! {
        <div class="app web" on:keydown=shortcut>
            <form
                class="toolbar"
                on:submit=move |ev| {
                    ev.prevent_default();
                    go(text.get_untracked());
                }
            >
                <button type="button" aria-label="Back" title="Back" prop:disabled=move || !back.get() on:click=move |_| send(WebInput::Back)>
                    "←"
                </button>
                <button
                    type="button"
                    aria-label="Forward"
                    title="Forward"
                    prop:disabled=move || !forward.get()
                    on:click=move |_| send(WebInput::Forward)
                >
                    "→"
                </button>
                <button
                    type="button"
                    aria-label=move || if loading.get() { "Stop" } else { "Reload" }
                    title=move || if loading.get() { "Stop" } else { "Reload" }
                    on:click=move |_| if loading.get_untracked() { send(WebInput::Stop) } else { reload() }
                >
                    {move || if loading.get() { "×" } else { "↻" }}
                </button>
                <input
                    class="grow"
                    aria-label="Address"
                    placeholder="Search or enter address"
                    spellcheck="false"
                    autocapitalize="off"
                    autocomplete="off"
                    node_ref=bar
                    bind:value=text
                    on:focus=move |_| if let Some(bar) = bar.get_untracked() { bar.select() }
                />
            </form>
            <div class="progress" class:hidden=move || !loading.get()></div>
            <Show when=move || finding.get()>
                <form
                    class="toolbar"
                    on:submit=move |ev| {
                        ev.prevent_default();
                        search(false);
                    }
                    on:keydown=move |ev| {
                        if ev.key() == "Escape" {
                            ev.prevent_default();
                            stop_finding();
                        }
                    }
                >
                    <input aria-label="Find in page" placeholder="Find in page" node_ref=find />
                    <button type="button" aria-label="Previous" on:click=move |_| search(true)>"↑"</button>
                    <button aria-label="Next">"↓"</button>
                    <span class="grow hint">{move || if missing.get() { "Not found" } else { "" }}</span>
                    <button type="button" aria-label="Close search" on:click=move |_| stop_finding()>"×"</button>
                </form>
            </Show>
            {move || {
                saved
                    .get()
                    .map(|path| {
                        let shown = path.clone();
                        let folder = path.rsplit_once('/').map_or("/", |p| p.0).to_owned();
                        view! {
                            <div class="toolbar">
                                <span class="grow">{format!("Saved on the server: {shown}")}</span>
                                <button on:click=move |_| desk.open(App::Files(folder.clone()))>"Show in Files"</button>
                                <button aria-label="Dismiss" on:click=move |_| saved.set(None)>"×"</button>
                            </div>
                        }
                    })
            }}
            {move || match page.get() {
                Page::Start => start_page().into_any(),
                Page::Opening => view! { <p class="pad hint">"Opening…"</p> }.into_any(),
                Page::Failed(why) => view! { <p class="pad error">{why}</p> }.into_any(),
                Page::Live => {
                    view! {
                        <div class="screen">
                            <canvas
                                node_ref=screen
                                style:cursor=move || cursor.get()
                                on:pointerdown=move |ev| {
                                    if let Some(el) = screen.get_untracked() {
                                        let _ = el.set_pointer_capture(ev.pointer_id());
                                    }
                                }
                                on:mousedown=move |ev| {
                                    ev.prevent_default();
                                    take_keys();
                                    mouse(&ev, MouseKind::Down);
                                }
                                on:mousemove=move |ev| mouse(&ev, MouseKind::Move)
                                on:mouseup=move |ev| mouse(&ev, MouseKind::Up)
                                on:contextmenu=|ev| {
                                    ev.prevent_default();
                                    ev.stop_propagation();
                                }
                                on:wheel=wheel
                            ></canvas>
                            <textarea
                                node_ref=keys
                                aria-label="Web page"
                                autocapitalize="off"
                                autocomplete="off"
                                spellcheck="false"
                                on:keydown=press
                                on:keyup=press
                                on:compositionstart=move |_| composing.set_value(true)
                                on:compositionend=move |_| {
                                    composing.set_value(false);
                                    composed();
                                }
                                on:input=move |_| if !composing.get_value() { composed() }
                                on:paste=move |ev| {
                                    ev.prevent_default();
                                    let data = ev.clipboard_data();
                                    if let Some(text) = data.and_then(|d| d.get_data("text/plain").ok()) {
                                        send(WebInput::Insert(text));
                                    }
                                }
                            ></textarea>
                        </div>
                    }
                        .into_any()
                }
            }}
        </div>
    }
}
