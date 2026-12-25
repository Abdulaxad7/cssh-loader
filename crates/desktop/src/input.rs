//! Keyboard and trackpad input that belongs to the whole desktop.

use std::{cell::Cell, rc::Rc};

use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Element, KeyboardEvent, WheelEvent};

pub fn window() -> web_sys::Window {
    web_sys::window().expect("runs in a page")
}

pub fn viewport() -> (f64, f64) {
    let read = |v: Result<JsValue, JsValue>| v.ok().and_then(|v| v.as_f64()).unwrap_or(1000.0);
    (read(window().inner_width()), read(window().inner_height()))
}

pub fn active_element() -> Option<Element> {
    window().document()?.active_element()
}

/// The browser window itself is in front.
pub fn has_focus() -> bool {
    window()
        .document()
        .is_some_and(|d| d.has_focus().unwrap_or(true))
}

/// Nothing on the page has the keyboard.
pub fn unfocused() -> bool {
    active_element().is_none_or(|e| e.tag_name() == "BODY")
}

/// The keyboard is in the visible tab of this window.
pub fn focus_within(win: u32) -> bool {
    let page = active_element().and_then(|e| e.closest(".page:not(.hidden)").ok().flatten());
    let owner = page.and_then(|p| p.closest(".window").ok().flatten());
    owner.and_then(|w| w.get_attribute("data-win")) == Some(win.to_string())
}

/// A question or a menu is open and must keep the keyboard.
pub fn covered() -> bool {
    window().document().is_some_and(|d| {
        matches!(
            d.query_selector(".dialog, .menu, .login, .shade"),
            Ok(Some(_))
        )
    })
}

pub fn target(ev: &web_sys::Event) -> Option<Element> {
    ev.target()?.dyn_into().ok()
}

/// Runs once the page has been redrawn: hidden elements cannot take focus.
pub fn after_paint(f: impl FnOnce() + 'static) {
    let _ = window().request_animation_frame(Closure::once_into_js(f).unchecked_ref());
}

/// Ctrl-click is a right-click on a Mac, never a way to add to a selection.
pub fn is_mac() -> bool {
    window()
        .navigator()
        .platform()
        .is_ok_and(|p| p.starts_with("Mac"))
}

pub fn is_full_screen() -> bool {
    window()
        .document()
        .is_some_and(|d| d.fullscreen_element().is_some())
}

/// Full screen is the only state in which browsers hand over keys such as
/// Cmd+W. Escape comes to the page as well; holding it leaves full screen.
pub fn toggle_full_screen() {
    let Some(document) = window().document() else {
        return;
    };
    if document.fullscreen_element().is_some() {
        return document.exit_fullscreen();
    }
    let Some(root) = document.document_element() else {
        return;
    };
    let call = |on: &JsValue, name: &str, arg: &JsValue| {
        let f = js_sys::Reflect::get(on, &name.into())
            .ok()?
            .dyn_into::<js_sys::Function>()
            .ok()?;
        f.call1(on, arg).ok()?.dyn_into::<js_sys::Promise>().ok()
    };
    // Firefox and Safari take the keys through an option.
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"keyboardLock".into(), &"browser".into());
    let entered = call(&root, "requestFullscreen", &options);
    // Chrome has a separate call for it.
    let keyboard =
        js_sys::Reflect::get(&window().navigator(), &"keyboard".into()).unwrap_or_default();
    let locked = if keyboard.is_object() {
        call(&keyboard, "lock", &JsValue::UNDEFINED)
    } else {
        None
    };
    wasm_bindgen_futures::spawn_local(async move {
        if let Some(entered) = entered
            && wasm_bindgen_futures::JsFuture::from(entered).await.is_err()
        {
            // Full screen without the keys is better than none.
            let _ = root.request_fullscreen();
        }
        if let Some(locked) = locked {
            let _ = wasm_bindgen_futures::JsFuture::from(locked).await;
        }
    });
}

/// The Latin letter on the pressed key, whatever the keyboard layout, so
/// that shortcuts keep working while typing in Russian, for example.
pub fn letter(ev: &KeyboardEvent) -> String {
    let key = ev.key().to_lowercase();
    if key.is_ascii() {
        return key;
    }
    ev.code().strip_prefix("Key").map_or(key, str::to_lowercase)
}

/// Listens before any app sees the event, for as long as the page lives.
pub fn listen<E: wasm_bindgen::convert::FromWasmAbi + 'static>(
    name: &str,
    f: impl FnMut(E) + 'static,
) {
    let f = Closure::<dyn FnMut(E)>::new(f).into_js_value();
    let options = web_sys::AddEventListenerOptions::new();
    options.set_capture(true);
    // Browsers ignore prevent_default() on wheel events otherwise.
    options.set_passive(false);
    let _ = window().add_event_listener_with_callback_and_add_event_listener_options(
        name,
        f.unchecked_ref(),
        &options,
    );
}

/// Can this, or something around it, scroll sideways?
fn scrolls_sideways(from: Option<Element>) -> bool {
    let mut at = from;
    while let Some(el) = at {
        // A web page decides for itself.
        if el.tag_name() == "CANVAS" && el.closest(".web").is_ok_and(|w| w.is_some()) {
            return true;
        }
        if el.scroll_width() > el.client_width() + 1 {
            let style = window().get_computed_style(&el).ok().flatten();
            let overflow = style
                .and_then(|s| s.get_property_value("overflow-x").ok())
                .unwrap_or_default();
            if overflow == "auto" || overflow == "scroll" {
                return true;
            }
        }
        at = el.parent_element();
    }
    false
}

/// Turns the stream of small sideways movements into single swipes.
#[derive(Clone, Copy, Default)]
struct Swipe {
    sum: f64,
    last: f64,
    time: f64,
    fired: Option<f64>,
}

const DISTANCE: f64 = 50.0;
/// Fingers were lifted if nothing arrives for this many milliseconds.
const PAUSE: f64 = 120.0;

impl Swipe {
    /// `Some(true)` for a swipe to the next item.
    fn feed(&mut self, dx: f64, time: f64) -> Option<bool> {
        let turned = dx * self.last < 0.0;
        // The tail of a swipe only slows down; speeding up is a new one.
        let again =
            self.fired.is_some_and(|t| time - t > 250.0) && dx.abs() > self.last.abs() + 12.0;
        if time - self.time > PAUSE || turned || again {
            self.sum = 0.0;
            self.fired = None;
        }
        self.time = time;
        self.last = dx;
        self.sum += dx;
        if self.fired.is_some() || self.sum.abs() < DISTANCE {
            return None;
        }
        self.fired = Some(time);
        Some(dx > 0.0)
    }
}

/// Reports two-finger swipes: sideways, with `true` for the next item, or
/// upwards on the bare desktop, with `true` for up. Also stops the browser
/// from using sideways ones to go back a page, which would end the session.
pub fn on_swipe(vertical: bool, mut f: impl FnMut(Option<Element>, bool) + 'static) {
    let swipe = Cell::new(Swipe::default());
    listen("wheel", move |ev: WheelEvent| {
        let (along, across) = if vertical {
            (ev.delta_y(), ev.delta_x())
        } else {
            (ev.delta_x(), ev.delta_y())
        };
        if ev.ctrl_key() || along.abs() <= across.abs() {
            return;
        }
        let target = target(&ev);
        let busy = if vertical {
            let on = target
                .as_ref()
                .map(|t| t.closest(".window, .menu, .popover, .login, .veil, .backdrop"));
            !matches!(on, Some(Ok(None)))
        } else {
            scrolls_sideways(target.clone())
        };
        if busy {
            return;
        }
        ev.prevent_default();
        let unit = if ev.delta_mode() == WheelEvent::DOM_DELTA_PIXEL {
            1.0
        } else {
            16.0
        };
        let mut state = swipe.get();
        let fired = state.feed(along * unit, ev.time_stamp());
        swipe.set(state);
        if let Some(forward) = fired {
            f(target, forward);
        }
    });
}

/// Calls `f` when a key is tapped twice quickly with nothing in between.
pub fn on_double_tap(key: &'static str, f: impl Fn() + 'static) {
    // When it went down, if nothing else happened since, and the last tap.
    let state = Rc::new(Cell::new((None::<f64>, None::<f64>)));
    let s = state.clone();
    listen("keydown", move |ev: KeyboardEvent| {
        let alone = !ev.ctrl_key() && !ev.alt_key() && !ev.shift_key();
        if ev.key() == key && alone {
            if !ev.repeat() {
                s.set((Some(ev.time_stamp()), s.get().1));
            }
        } else {
            s.set((None, None));
        }
    });
    let s = state.clone();
    listen("keyup", move |ev: KeyboardEvent| {
        let now = ev.time_stamp();
        let (Some(down), last) = s.get() else { return };
        if ev.key() != key || now - down > 300.0 {
            return s.set((None, None));
        }
        if last.is_some_and(|last| down - last < 350.0) {
            s.set((None, None));
            // The terminal takes the focus back on any key it sees released.
            ev.stop_propagation();
            f();
        } else {
            s.set((None, Some(now)));
        }
    });
    for name in ["pointerdown", "wheel", "blur"] {
        let s = state.clone();
        listen(name, move |_: web_sys::Event| s.set((None, None)));
    }
}
