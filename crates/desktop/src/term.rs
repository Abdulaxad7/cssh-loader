//! Terminal windows, drawn by xterm.js.

use std::{cell::Cell, rc::Rc};

use cssh_protocol::{Call, Failure, Reply};
use leptos::{html, prelude::*, task::spawn_local};
use send_wrapper::SendWrapper;
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::JsFuture;

use crate::{
    desk::{App, Desk, Tab, Win},
    dialog::Ask,
    input,
    menu::item,
    program,
    rpc::{self, TermEvent},
};

#[wasm_bindgen]
extern "C" {
    #[derive(Clone)]
    type Terminal;
    #[wasm_bindgen(constructor)]
    fn new(options: &JsValue) -> Terminal;
    #[wasm_bindgen(method)]
    fn open(this: &Terminal, parent: &web_sys::HtmlElement);
    #[wasm_bindgen(method)]
    fn write(this: &Terminal, data: &js_sys::Uint8Array);
    #[wasm_bindgen(method, js_name = loadAddon)]
    fn load_addon(this: &Terminal, addon: &FitAddon);
    #[wasm_bindgen(method, js_name = onData)]
    fn on_data(this: &Terminal, f: &js_sys::Function) -> JsValue;
    #[wasm_bindgen(method, js_name = onResize)]
    fn on_resize(this: &Terminal, f: &js_sys::Function) -> JsValue;
    #[wasm_bindgen(method)]
    fn focus(this: &Terminal);
    #[wasm_bindgen(method, js_name = getSelection)]
    fn selection(this: &Terminal) -> String;
    #[wasm_bindgen(method)]
    fn paste(this: &Terminal, text: &str);
    #[wasm_bindgen(method, js_name = selectAll)]
    fn select_all(this: &Terminal);
    #[wasm_bindgen(method)]
    fn clear(this: &Terminal);
    #[wasm_bindgen(method, js_name = attachCustomKeyEventHandler)]
    fn on_key(this: &Terminal, f: &js_sys::Function);
    #[wasm_bindgen(method, js_name = onTitleChange)]
    fn on_title(this: &Terminal, f: &js_sys::Function) -> JsValue;
    #[wasm_bindgen(method)]
    fn dispose(this: &Terminal);
    #[wasm_bindgen(method, getter)]
    fn cols(this: &Terminal) -> u32;
    #[wasm_bindgen(method, getter)]
    fn rows(this: &Terminal) -> u32;

    #[derive(Clone)]
    type FitAddon;
    #[wasm_bindgen(method)]
    fn fit(this: &FitAddon);
}

/// The addon script exposes its class as `FitAddon.FitAddon`.
fn fit_addon() -> Result<FitAddon, JsValue> {
    let module = js_sys::Reflect::get(&js_sys::global(), &"FitAddon".into())?;
    let class: js_sys::Function = js_sys::Reflect::get(&module, &"FitAddon".into())?.dyn_into()?;
    Ok(js_sys::Reflect::construct(&class, &js_sys::Array::new())?.unchecked_into())
}

/// One shell word, whatever it contains.
pub fn quote(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./+:".contains(c);
    if !text.is_empty() && !text.starts_with('-') && text.chars().all(plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// What the usual toolkits print when there is no screen.
fn wants_screen(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data).to_lowercase();
    [
        "cannot open display",
        "can't open display",
        "could not connect to display",
        "unable to open display",
        "failed to create wl_display",
        "no qt platform plugin could be initialized",
        "missing x server or $display",
        "unable to open x display",
    ]
    .iter()
    .any(|t| text.contains(t))
}

fn say(terminal: &Terminal, text: &str) {
    terminal.write(&js_sys::Uint8Array::from(text.as_bytes()));
}

fn copy(terminal: &Terminal) {
    let text = terminal.selection();
    if !text.is_empty() {
        let _ = input::window().navigator().clipboard().write_text(&text);
    }
}

fn paste(desk: Desk, terminal: Terminal) {
    spawn_local(async move {
        let text = JsFuture::from(input::window().navigator().clipboard().read_text()).await;
        match text.ok().and_then(|t| t.as_string()) {
            Some(text) => terminal.paste(&text),
            None => desk.dialogs.tell(
                "The browser blocked pasting",
                "Allow this page to read the clipboard, or press Cmd+V (Ctrl+V on Linux and Windows).".into(),
            ),
        }
        terminal.focus();
    });
}

fn start(
    id: u32,
    terminal: Terminal,
    live: Rc<Cell<bool>>,
    screen: StoredValue<bool>,
    first: Option<String>,
) {
    live.set(true);
    spawn_local(async move {
        let call = Call::TermOpen {
            term: id,
            cols: terminal.cols(),
            rows: terminal.rows(),
            scale: program::ratio(),
        };
        match rpc::call(call).await {
            Ok(reply) => {
                screen.try_set_value(matches!(reply, Reply::Terminal { screen: true }));
                if let Some(first) = first {
                    rpc::send_term(id, format!("{first}\n").as_bytes());
                }
            }
            Err(e) => {
                live.set(false);
                say(
                    &terminal,
                    &format!("{}\r\nPress Enter to try again.\r\n", rpc::explain(&e)),
                );
            }
        }
    });
}

#[component]
pub fn TerminalApp(desk: Desk, win: Win, tab: Tab, first: Option<String>) -> impl IntoView {
    let place = NodeRef::<html::Div>::new();
    let id = tab.id;
    let handle = StoredValue::new(None::<SendWrapper<Terminal>>);
    let first = StoredValue::new(first);
    let screenless = RwSignal::new(false);
    let has_screen = StoredValue::new(false);
    // New terminals know about a screen that was set up since.
    let help = move || {
        spawn_local(async move {
            match rpc::call(Call::ScreenCheck).await {
                Ok(_) => {
                    let ask = Ask {
                        title: "Open a new Terminal?".into(),
                        body: "This server has a screen for graphical programs, but this Terminal was opened without \
                               it. Start the program again in a new one."
                            .into(),
                        action: "New Terminal",
                        ..Ask::default()
                    };
                    if desk.dialogs.ask(ask).await.is_some() {
                        screenless.try_set(false);
                        desk.open_tab(win, App::Terminal(None));
                    }
                }
                Err(Failure::NoScreen) => desk.set_up_screen(),
                Err(e) => desk
                    .dialogs
                    .tell("Could not look for a screen", rpc::explain(&e)),
            }
        });
    };
    Effect::new(move |_| {
        let Some(place) = place.get() else { return };
        let options = js_sys::JSON::parse(
            r##"{"cursorBlink":true,"fontSize":13,"scrollback":5000,
                "fontFamily":"ui-monospace, Menlo, 'Ubuntu Mono', monospace",
                "theme":{"background":"#300a24","foreground":"#ffffff","cursor":"#ffffff",
                "black":"#2e3436","red":"#ef5350","green":"#4e9a06","yellow":"#c4a000","blue":"#5f8fd0",
                "magenta":"#ad7fa8","cyan":"#06989a","white":"#d3d7cf","brightBlack":"#888a85",
                "brightRed":"#ff7b72","brightGreen":"#8ae234","brightYellow":"#fce94f","brightBlue":"#8ab4f0",
                "brightMagenta":"#d6a5d0","brightCyan":"#34e2e2","brightWhite":"#eeeeec"}}"##,
        )
        .unwrap();
        let terminal = Terminal::new(&options);
        let fit = fit_addon().expect("addon-fit.js is loaded by index.html");
        terminal.load_addon(&fit);
        terminal.open(&place);
        fit.fit();
        let live = Rc::new(Cell::new(false));

        let (t, l) = (terminal.clone(), live.clone());
        rpc::listen_term(id, move |event| match event {
            TermEvent::Data(data) => {
                if !has_screen.get_value() && !screenless.get_untracked() && wants_screen(data) {
                    // Asked once; the bar stays for later.
                    screenless.set(true);
                    help();
                }
                t.write(&js_sys::Uint8Array::from(data))
            }
            TermEvent::Closed => {
                if l.replace(false) {
                    say(
                        &t,
                        "\r\n[Session ended. Press Enter to start a new one.]\r\n",
                    );
                }
            }
        });

        let (t, l) = (terminal.clone(), live.clone());
        let on_data = Closure::<dyn FnMut(String)>::new(move |data: String| {
            if l.get() {
                rpc::send_term(id, data.as_bytes());
            } else if data == "\r" {
                start(id, t.clone(), l.clone(), has_screen, None);
            }
        });
        terminal.on_data(on_data.as_ref().unchecked_ref());

        let (t, l) = (terminal.clone(), live.clone());
        let on_resize = Closure::<dyn FnMut(JsValue)>::new(move |_| {
            if l.get() {
                let call = Call::TermResize {
                    term: id,
                    cols: t.cols(),
                    rows: t.rows(),
                };
                spawn_local(async move {
                    let _ = rpc::call(call).await;
                });
            }
        });
        terminal.on_resize(on_resize.as_ref().unchecked_ref());

        let title = tab.title;
        let on_title = Closure::<dyn FnMut(String)>::new(move |text: String| {
            title.set(if text.trim().is_empty() {
                "Terminal".into()
            } else {
                text
            });
        });
        terminal.on_title(on_title.as_ref().unchecked_ref());

        // As in Ubuntu's terminal, where Ctrl+C alone interrupts.
        let t = terminal.clone();
        let on_key = Closure::<dyn FnMut(web_sys::KeyboardEvent) -> bool>::new(
            move |ev: web_sys::KeyboardEvent| {
                if !(ev.ctrl_key() && ev.shift_key()) || ev.alt_key() || ev.meta_key() {
                    return true;
                }
                let key = input::letter(&ev);
                if key != "c" && key != "v" {
                    return true;
                }
                ev.prevent_default();
                if ev.type_() == "keydown" {
                    if key == "c" {
                        copy(&t)
                    } else {
                        paste(desk, t.clone())
                    }
                }
                false
            },
        );
        terminal.on_key(on_key.as_ref().unchecked_ref());

        let (f, shown) = (fit.clone(), place.clone());
        let on_box = Closure::<dyn FnMut()>::new(move || {
            // Hidden tabs and minimised windows have no size; fitting one
            // would shrink the shell.
            if shown.offset_width() > 0 {
                f.fit();
            }
        });
        let observer = web_sys::ResizeObserver::new(on_box.as_ref().unchecked_ref()).unwrap();
        observer.observe(&place);

        let t = terminal.clone();
        desk.on_front(win, tab, move || t.focus());
        handle.set_value(Some(SendWrapper::new(terminal.clone())));
        start(id, terminal.clone(), live, has_screen, first.get_value());

        let keep = SendWrapper::new((
            terminal, observer, on_data, on_resize, on_box, on_title, on_key,
        ));
        on_cleanup(move || {
            let (terminal, observer, ..) = &*keep;
            observer.disconnect();
            rpc::forget_term(id);
            spawn_local(async move {
                let _ = rpc::call(Call::TermClose { term: id }).await;
            });
            terminal.dispose();
        });
    });
    let menu = move |ev: web_sys::MouseEvent| {
        let Some(terminal) = handle.get_value() else {
            return;
        };
        let (a, b, c, d) = (
            terminal.clone(),
            terminal.clone(),
            terminal.clone(),
            terminal.clone(),
        );
        let items = vec![
            item("Copy", !terminal.selection().is_empty(), move || copy(&a)),
            item("Paste", true, move || paste(desk, (*b).clone())),
            item("Select All", true, move || c.select_all()),
            item("Clear", true, move || d.clear()),
            item("New Tab", true, move || desk.new_tab(win)),
            item("Close Tab", true, move || desk.close_tab(win, id)),
        ];
        desk.show_menu(&ev, items);
    };
    // Files dropped here are typed as paths.
    let drop = move |_: web_sys::DragEvent| {
        if let (Some(paths), Some(terminal)) = (desk.dragging.get_untracked(), handle.get_value()) {
            let words: Vec<_> = paths.iter().map(|p| quote(p)).collect();
            terminal.paste(&format!("{} ", words.join(" ")));
            desk.raise(win);
            terminal.focus();
        }
    };
    view! {
        <div class="app">
        <Show when=move || screenless.get()>
            <div class="toolbar">
                <span class="grow">"This program needs a screen to draw on."</span>
                <button class="primary" on:click=move |_| help()>"Give It One…"</button>
                <button aria-label="Dismiss" on:click=move |_| screenless.set(false)>"×"</button>
            </div>
        </Show>
            <div class="terminal" node_ref=place on:contextmenu=menu on:drop=drop></div>
        </div>
    }
}
