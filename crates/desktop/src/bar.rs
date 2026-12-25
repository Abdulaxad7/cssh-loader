//! Small things of the shell: the calendar and the window switcher.

use leptos::prelude::*;

use crate::desk::Desk;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Leading blanks before the first day (weeks start on Monday), and days.
fn shape(year: u32, month: u32) -> (u32, u32) {
    let first = js_sys::Date::new_with_year_month_day(year, month as i32, 1);
    let last = js_sys::Date::new_with_year_month_day(year, month as i32 + 1, 0);
    ((first.get_day() + 6) % 7, last.get_date())
}

#[component]
pub fn Calendar(open: RwSignal<bool>) -> impl IntoView {
    let now = js_sys::Date::new_0();
    let today = (now.get_full_year(), now.get_month(), now.get_date());
    let shown = RwSignal::new((today.0, today.1));
    let step = move |by: i32| {
        shown.update(|(year, month)| {
            let at = *year as i32 * 12 + *month as i32 + by;
            (*year, *month) = (at.div_euclid(12) as u32, at.rem_euclid(12) as u32);
        })
    };
    let days = move || {
        let (year, month) = shown.get();
        let (blank, count) = shape(year, month);
        let blanks = (0..blank).map(|_| view! { <span></span> }).collect_view();
        let days = (1..=count)
            .map(|day| view! { <span class:today=(year, month, day) == today>{day}</span> })
            .collect_view();
        view! { {blanks} {days} }
    };
    view! {
        <div class="backdrop" on:click=move |_| open.set(false)></div>
        <div
            class="popover calendar"
            role="dialog"
            aria-label="Calendar"
            on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }
        >
            <div class="month">
                <button aria-label="Previous month" on:click=move |_| step(-1)>"‹"</button>
                <button class="grow" title="Back to today" on:click=move |_| shown.set((today.0, today.1))>
                    {move || { let (year, month) = shown.get(); format!("{} {year}", MONTHS[month as usize]) }}
                </button>
                <button aria-label="Next month" on:click=move |_| step(1)>"›"</button>
            </div>
            <div class="days">
                {["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].map(|d| view! { <span class="hint">{d}</span> })}
                {days}
            </div>
        </div>
    }
}

/// Shown while Alt is held during Alt+Tab.
#[component]
pub fn Switcher(desk: Desk) -> impl IntoView {
    move || {
        desk.switcher.get().map(|(ids, at)| {
            let wins = desk.wins.get_untracked();
            let tiles = ids.into_iter().enumerate().filter_map(|(i, id)| {
                let win = *wins.iter().find(|w| w.id == id)?;
                let (_, class, path) = win.kind.look();
                Some(view! {
                    <div class="app-tile" class:on=i == at>
                        <span class=format!("app-icon {class}")>
                            <svg viewBox="0 0 24 24" aria-hidden="true"><path d=path /></svg>
                        </span>
                        <span class="title">{untrack(|| win.title())}</span>
                    </div>
                })
            });
            view! { <div class="switcher" role="status">{tiles.collect_view()}</div> }
        })
    }
}
