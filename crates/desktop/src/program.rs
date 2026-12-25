//! Windows of graphical Linux programs that run on the server.

use cssh_protocol::{Call, Failure, Order, SHARED_SCREEN, ScreenEvent, Shown};
use leptos::{html, prelude::*, task::spawn_local};
use send_wrapper::SendWrapper;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::{
    desk::{Desk, Tab, Win},
    dialog::Ask,
    input, rpc,
};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = CsshScreen)]
    type Screen;
    #[wasm_bindgen(constructor, js_class = "CsshScreen")]
    fn new(
        place: &web_sys::HtmlElement,
        url: &str,
        ratio: u32,
        over: &JsValue,
        copied: &JsValue,
    ) -> Screen;
    #[wasm_bindgen(method)]
    fn focus(this: &Screen);
    #[wasm_bindgen(method, js_name = csshEnd)]
    fn end(this: &Screen);
}

/// Programs draw at whole multiples only.
pub fn ratio() -> u32 {
    if input::window().device_pixel_ratio() >= 1.5 {
        2
    } else {
        1
    }
}

const PACKAGES: &str =
    "tigervnc-standalone-server openbox wmctrl x11-utils x11-xserver-utils xauth";

impl Desk {
    /// Offers to install what programs need to draw on.
    pub fn set_up_screen(self) {
        spawn_local(async move {
            let ask = Ask {
                title: "Set up graphical programs?".into(),
                body: "This server has no screen for programs to draw on. A virtual one can be installed from its \
                       package servers: about 70 MB to download, 300 MB on disk. It runs only while you are connected, \
                       and cannot be reached from the network.\n\nWorks on Ubuntu and Debian. The Terminal asks \
                       before it installs anything. When it is done, open the program from Activities, or type its \
                       name in a new Terminal."
                    .into(),
                action: "Set Up",
                ..Ask::default()
            };
            if self.dialogs.ask(ask).await.is_some() {
                let install = format!("apt-get install --no-install-recommends {PACKAGES}");
                self.admin("Set Up Graphical Programs", &[
                    "apt-get update".into(),
                    install,
                    "echo 'Done. Now open the program from Activities, or type its name in a new Terminal.'".into(),
                ]);
            }
        });
    }
}

/// `command` is empty for the screen that terminals share.
#[component]
pub fn ProgramApp(desk: Desk, win: Win, tab: Tab, command: String) -> impl IntoView {
    let shared = command.is_empty();
    let id = if shared { SHARED_SCREEN } else { tab.id };
    let place = NodeRef::<html::Div>::new();
    let screen = StoredValue::new(None::<SendWrapper<Screen>>);
    let ready = RwSignal::new(shared);
    let problem = RwSignal::new(String::new());
    let shown = RwSignal::new(Vec::<Shown>::new());
    // Its windows as they come; the shared ones are followed by the desktop.
    let windows = move || {
        if shared {
            desk.programs.get()
        } else {
            shown.get()
        }
    };
    let title = tab.title;
    let name = title.get_untracked();
    Effect::new(move |_| {
        let last = windows()
            .last()
            .map(|w| w.title.clone())
            .filter(|t| !t.is_empty());
        title.set(last.unwrap_or_else(|| name.clone()));
    });
    let gone = StoredValue::new(false);
    let quit = move || {
        gone.set_value(true);
        desk.close(win);
    };
    if !shared {
        rpc::listen_screen(id, move |event| match event {
            ScreenEvent::Windows(list) => shown.set(list),
            ScreenEvent::Ended(text) => problem.set(if text.is_empty() {
                "The program ended without opening a window.".into()
            } else {
                format!("The program ended without opening a window. It said:\n\n{text}")
            }),
            ScreenEvent::Over => {
                if problem.with_untracked(String::is_empty) {
                    quit();
                }
            }
        });
        Effect::new(move |started: Option<()>| {
            let Some(el) = place.get().filter(|_| started.is_none()) else {
                return;
            };
            let (width, height) = (
                el.client_width().max(200) as u32,
                el.client_height().max(150) as u32,
            );
            let (command, scale) = (command.clone(), ratio());
            spawn_local(async move {
                let call = Call::ScreenOpen {
                    screen: id,
                    command,
                    width: width * scale,
                    height: height * scale,
                    scale,
                };
                match rpc::call(call).await {
                    // Closed in the meantime.
                    Ok(_) if ready.try_get_untracked().is_none() => {
                        let _ = rpc::call(Call::ScreenClose { screen: id }).await;
                    }
                    Ok(_) => ready.set(true),
                    Err(Failure::NoScreen) => {
                        quit();
                        desk.set_up_screen();
                    }
                    Err(e) => {
                        problem.try_set(rpc::explain(&e));
                    }
                }
            });
        });
    }
    Effect::new(move |_| {
        let (Some(el), true) = (place.get(), ready.get()) else {
            return;
        };
        if screen.with_value(Option::is_some) {
            return;
        }
        let over = Closure::<dyn FnMut()>::new(move || {
            // An ended program closes its window by itself.
            if gone.try_get_value() == Some(false) && shared {
                quit();
            }
        });
        let copied = Closure::<dyn FnMut(String)>::new(move |text: String| {
            if desk.focused.get_untracked() == Some(win.id) {
                // Browsers only allow this right after a key or click.
                let copy = input::window().navigator().clipboard().write_text(&text);
                spawn_local(async move {
                    let _ = JsFuture::from(copy).await;
                });
            }
        });
        let host = input::window().location().host().unwrap_or_default();
        let url = format!("ws://{host}/screen?session={}&screen={id}", desk.session());
        let new = Screen::new(&el, &url, ratio(), over.as_ref(), copied.as_ref());
        screen.set_value(Some(SendWrapper::new(new)));
        desk.raise(win);
        let keep = SendWrapper::new((over, copied));
        on_cleanup(move || {
            // First, as it still calls what is dropped after it.
            screen.try_update_value(|s| {
                if let Some(s) = s.take() {
                    s.end();
                }
            });
            drop(keep);
        });
    });
    desk.on_front(win, tab, move || {
        screen.with_value(|s| {
            if let Some(s) = s {
                s.focus();
            }
        })
    });
    on_cleanup(move || {
        if !shared {
            rpc::forget_screen(id);
            spawn_local(async move {
                let _ = rpc::call(Call::ScreenClose { screen: id }).await;
            });
        }
    });

    let order = move |window: String, order: Order| {
        spawn_local(async move {
            let _ = rpc::call(Call::ScreenOrder {
                screen: id,
                window,
                order,
            })
            .await;
        });
    };
    // Closing asks the program, which may want to save first. A second try
    // while it is still there offers force.
    let asked = StoredValue::new(false);
    desk.before_close(win, move || {
        let open = untrack(windows);
        if gone.get_value() || open.is_empty() {
            return true;
        }
        if !asked.get_value() {
            asked.set_value(true);
            for w in open {
                order(w.id, Order::Close);
            }
        } else {
            spawn_local(async move {
                let ask = Ask {
                    title: "Force it to close?".into(),
                    body: "The program has not closed by itself. It may be asking something. Unsaved work in it will be lost.".into(),
                    action: "Force Close",
                    danger: true,
                    ..Ask::default()
                };
                if desk.dialogs.ask(ask).await.is_some() {
                    for w in open {
                        order(w.id, Order::Kill);
                    }
                }
            });
        }
        false
    });
    view! {
        <div class="app">
            <Show when=move || { windows().len() > 1 }>
                <div class="toolbar programs">
                    {move || {
                        windows()
                            .into_iter()
                            .map(|w| {
                                let id = w.id.clone();
                                view! {
                                    <button on:click=move |_| {
                                        order(id.clone(), Order::Show);
                                        desk.raise(win);
                                    }>{if w.title.is_empty() { "Untitled".into() } else { w.title }}</button>
                                }
                            })
                            .collect_view()
                    }}
                </div>
            </Show>
            <Show when=move || !problem.with(String::is_empty)>
                <p class="pad error">{problem}</p>
            </Show>
            <Show when=move || problem.with(String::is_empty) && windows().is_empty()>
                <p class="pad hint">"Starting…"</p>
            </Show>
            <div class="linux" node_ref=place></div>
        </div>
    }
}
