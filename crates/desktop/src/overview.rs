//! Activities: every window at a glance, a search field and all apps.

use leptos::{html, prelude::*};

use crate::{
    desk::{Desk, Kind, Win},
    input,
};

/// Where a window is shown: left, top and scale.
#[derive(Clone, Copy, PartialEq)]
pub struct Slot {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}

const DOCK: f64 = 68.0;
const TOP: f64 = 104.0;
/// Room for the apps along the bottom.
const APPS: f64 = 170.0;
/// More of it once the server has programs of its own.
const PROGRAMS: f64 = 120.0;
const GAP: f64 = 28.0;
const LABEL: f64 = 30.0;

fn arrange(wins: &[Win], apps: f64) -> Vec<(u32, Slot)> {
    let (vw, vh) = input::viewport();
    let (width, height) = ((vw - DOCK - GAP).max(200.0), (vh - TOP - apps).max(120.0));
    let sizes: Vec<_> = wins.iter().map(|w| w.rect()).collect();
    let count = wins.len();
    let cell = |cols: usize| {
        let rows = count.div_ceil(cols);
        (width / cols as f64 - GAP, height / rows as f64 - LABEL)
    };
    let fit = |cols: usize| {
        let (w, h) = cell(cols);
        sizes
            .iter()
            .map(|s| (w / s.2).min(h / s.3).min(1.0))
            .fold(1.0, f64::min)
    };
    let Some(cols) = (1..=count).max_by(|a, b| fit(*a).total_cmp(&fit(*b))) else {
        return Vec::new();
    };
    let (w, h) = cell(cols);
    wins.iter()
        .zip(&sizes)
        .enumerate()
        .map(|(i, (win, size))| {
            let (col, row) = (i % cols, i / cols);
            // The last row may be shorter; keep it centred.
            let in_row = if row == (count - 1) / cols {
                count - row * cols
            } else {
                cols
            };
            let indent = (cols - in_row) as f64 * (w + GAP) / 2.0;
            let scale = (w / size.2).min(h / size.3).clamp(0.05, 1.0);
            let x = DOCK + GAP + indent + col as f64 * (w + GAP) + (w - size.2 * scale) / 2.0;
            let y = TOP + row as f64 * (h + LABEL) + (h - size.3 * scale) / 2.0;
            (win.id, Slot { x, y, scale })
        })
        .collect()
}

/// Keeps the slots up to date while the overview is open.
pub fn follow(desk: Desk) {
    Effect::new(move |_| {
        if !desk.overview.get() {
            return;
        }
        let wanted = desk.query.get().trim().to_lowercase();
        let mut wins = desk.wins.get();
        wins.retain(|w| {
            w.title().to_lowercase().contains(&wanted)
                || w.kind.look().0.to_lowercase().contains(&wanted)
        });
        let more = if desk.installed.with(Vec::is_empty) {
            0.0
        } else {
            PROGRAMS
        };
        desk.slots.set(arrange(&wins, APPS + more));
    });
}

/// Search and apps, below the windows.
#[component]
pub fn Shade(desk: Desk) -> impl IntoView {
    let search = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if let Some(search) = search.get() {
            let _ = search.focus();
        }
    });
    let apps = move || {
        let wanted = desk.query.get().trim().to_lowercase();
        let mut apps = Kind::ALL.to_vec();
        apps.retain(|k| k.launchable() && k.look().0.to_lowercase().contains(&wanted));
        apps
    };
    let programs = move || {
        let wanted = desk.query.get().trim().to_lowercase();
        let mut list = desk.installed.get();
        list.retain(|p| p.name.to_lowercase().contains(&wanted));
        list
    };
    let enter = move || {
        if let Some(kind) = untrack(apps).first() {
            return desk.launch(*kind);
        }
        if let Some(program) = untrack(programs).into_iter().next() {
            return desk.start_program(program);
        }
        let first = desk.slots.with_untracked(|s| s.first().map(|s| s.0));
        if let Some(win) = desk
            .wins
            .get_untracked()
            .into_iter()
            .find(|w| Some(w.id) == first)
        {
            desk.raise(win);
        }
    };
    view! {
        <div
            class="shade"
            on:click=move |_| desk.overview.set(false)
            on:keydown=move |ev| {
                match ev.key().as_str() {
                    "Escape" if desk.query.with_untracked(String::is_empty) => desk.overview.set(false),
                    "Escape" => desk.query.set(String::new()),
                    _ => return,
                }
                ev.prevent_default();
            }
        >
            <input
                type="search"
                placeholder="Type to search"
                aria-label="Search apps and windows"
                node_ref=search
                bind:value=desk.query
                on:click=|ev| ev.stop_propagation()
                on:keydown=move |ev| if ev.key() == "Enter" && !ev.is_composing() { enter() }
            />
            <div class="apps" class:more=move || !desk.installed.with(Vec::is_empty)>
                {move || {
                    let (apps, programs) = (apps(), programs());
                    if apps.is_empty() && programs.is_empty() && desk.slots.with(Vec::is_empty) {
                        return view! { <p>"Nothing found"</p> }.into_any();
                    }
                    let programs = programs
                        .into_iter()
                        .map(|p| {
                            let (name, icon) = (p.name.clone(), p.icon.clone());
                            view! {
                                <button
                                    class="app-tile"
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        desk.start_program(p.clone());
                                    }
                                >
                                    {match icon {
                                        Some(src) => view! { <img class="app-icon picture" src=src alt="" /> }.into_any(),
                                        None => {
                                            let path = Kind::Program.look().2;
                                            view! {
                                                <span class="app-icon program">
                                                    <svg viewBox="0 0 24 24" aria-hidden="true">
                                                        <path d=path />
                                                    </svg>
                                                </span>
                                            }
                                                .into_any()
                                        }
                                    }}
                                    {name}
                                </button>
                            }
                        })
                        .collect_view();
                    let apps = apps
                        .into_iter()
                        .map(|kind| {
                            let (label, class, path) = kind.look();
                            view! {
                                <button
                                    class="app-tile"
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        desk.launch(kind);
                                    }
                                >
                                    <span class=format!("app-icon {class}")>
                                        <svg viewBox="0 0 24 24" aria-hidden="true">
                                            <path d=path />
                                        </svg>
                                    </span>
                                    {label}
                                </button>
                            }
                        })
                        .collect_view();
                    (apps, programs).into_any()
                }}
            </div>
        </div>
    }
}

/// What can be clicked on top of the shrunken windows.
#[component]
pub fn Picks(desk: Desk) -> impl IntoView {
    let picks = move || {
        let wins = desk.wins.get();
        desk.slots
            .get()
            .into_iter()
            .filter_map(|(id, slot)| Some((*wins.iter().find(|w| w.id == id)?, slot)))
            .map(|(win, Slot { x, y, scale })| {
                let (_, _, w, h) = untrack(|| win.rect());
                let (w, h) = (w * scale, h * scale);
                view! {
                    <div class="pick" style=format!("left:{x}px;top:{y}px;width:{w}px;height:{h}px")>
                        <button class="choose" on:click=move |_| desk.raise(win)>
                            <span>{move || win.title()}</span>
                        </button>
                        <button class="shut" aria-label="Close window" on:click=move |_| desk.close(win)>
                            "×"
                        </button>
                    </div>
                }
            })
            .collect_view()
    };
    view! { <div class="picks">{picks}</div> }
}
