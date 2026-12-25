//! The right-click menu. There is one, drawn above everything else.

use std::sync::Arc;

use leptos::{html, prelude::*};
use wasm_bindgen::JsCast;

use crate::{desk::Desk, input};

#[derive(Clone)]
pub struct Item {
    label: String,
    enabled: bool,
    run: Arc<dyn Fn() + Send + Sync>,
}

pub fn item(
    label: impl Into<String>,
    enabled: bool,
    run: impl Fn() + Send + Sync + 'static,
) -> Item {
    Item {
        label: label.into(),
        enabled,
        run: Arc::new(run),
    }
}

#[derive(Clone)]
pub struct Menu {
    x: f64,
    y: f64,
    items: Vec<Item>,
}

impl Desk {
    /// Opens a menu at the pointer, instead of the browser's own.
    pub fn show_menu(self, ev: &web_sys::MouseEvent, items: Vec<Item>) {
        ev.prevent_default();
        ev.stop_propagation();
        self.menu.set(Some(Menu {
            x: ev.client_x().into(),
            y: ev.client_y().into(),
            items,
        }));
    }
}

impl Desk {
    pub fn menu_at(self, (x, y): (i32, i32), items: Vec<Item>) {
        self.menu.set(Some(Menu {
            x: x.into(),
            y: y.into(),
            items,
        }));
    }
}

#[component]
pub fn MenuHost(desk: Desk) -> impl IntoView {
    let close = move || desk.menu.set(None);
    move || {
        desk.menu.get().map(|Menu { x, y, items }| {
            let place = NodeRef::<html::Div>::new();
            Effect::new(move |_| {
                let Some(place) = place.get() else { return };
                // Stay on screen, now that the size is known.
                let (w, h) = input::viewport();
                let x = x.min(w - f64::from(place.offset_width()) - 4.0).max(0.0);
                let y = y.min(h - f64::from(place.offset_height()) - 4.0).max(0.0);
                let _ = place.set_attribute("style", &format!("left:{x}px;top:{y}px"));
                let _ = place.focus();
            });
            let step = move |forward: bool| {
                let Some(buttons) = place
                    .get_untracked()
                    .and_then(|p| p.query_selector_all("button:not(:disabled)").ok())
                else {
                    return;
                };
                let buttons: Vec<web_sys::HtmlElement> = (0..buttons.length())
                    .filter_map(|i| buttons.get(i)?.dyn_into().ok())
                    .collect();
                if buttons.is_empty() {
                    return;
                }
                let focused = input::active_element();
                let at = buttons
                    .iter()
                    .position(|b| focused.as_ref() == Some(b.as_ref()));
                let last = buttons.len() - 1;
                let next = match (at, forward) {
                    (None, true) => 0,
                    (None, false) | (Some(0), false) => last,
                    (Some(i), true) => {
                        if i == last {
                            0
                        } else {
                            i + 1
                        }
                    }
                    (Some(i), false) => i - 1,
                };
                let _ = buttons[next].focus();
            };
            view! {
                <div
                    class="backdrop"
                    on:pointerdown=move |_| close()
                    on:contextmenu=move |ev| {
                        ev.prevent_default();
                        ev.stop_propagation();
                        close();
                    }
                ></div>
                <div
                    class="menu"
                    role="menu"
                    tabindex="-1"
                    node_ref=place
                    style=format!("left:{x}px;top:{y}px")
                    on:contextmenu=|ev| ev.prevent_default()
                    on:keydown=move |ev| {
                        match ev.key().as_str() {
                            "Escape" | "Tab" => close(),
                            "ArrowDown" => step(true),
                            "ArrowUp" => step(false),
                            _ => return,
                        }
                        ev.prevent_default();
                    }
                >
                    {items
                        .into_iter()
                        .map(|Item { label, enabled, run }| {
                            view! {
                                <button
                                    role="menuitem"
                                    prop:disabled=!enabled
                                    on:click=move |_| {
                                        let run = run.clone();
                                        close();
                                        run();
                                    }
                                >
                                    {label}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            }
        })
    }
}
