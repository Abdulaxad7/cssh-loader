use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use cssh_protocol::{Call, Process, Reply, Stats};
use gloo_timers::future::TimeoutFuture;
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    desk::{Desk, Win},
    dialog::Ask,
    files::human,
    menu::item,
    rpc,
};

const SAMPLES: usize = 60;
const EVERY_SECS: usize = 2;

fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

#[component]
fn Meter(
    label: &'static str,
    percent: Signal<Option<f64>>,
    #[prop(into)] detail: Signal<String>,
) -> impl IntoView {
    let value = move || percent.get().unwrap_or(0.0);
    let level = move || match value() {
        v if v >= 90.0 => ("critical", " · Very high"),
        v if v >= 75.0 => ("warning", " · High"),
        _ => ("", ""),
    };
    view! {
        <div class="tile">
            <div class="hint">{label}{move || level().1}</div>
            <div class="figure">
                {move || percent.get().map_or("–".into(), |v| format!("{v:.0}%"))}
            </div>
            <div
                class=move || format!("meter {}", level().0)
                role="meter"
                aria-label=label
                aria-valuemin="0"
                aria-valuemax="100"
                aria-valuenow=move || format!("{:.0}", value())
            >
                <div style=move || format!("width:{:.1}%", value().clamp(0.0, 100.0))></div>
            </div>
            <div class="hint">{detail}</div>
        </div>
    }
}

/// CPU use over the last two minutes, on a fixed 0–100% scale.
#[component]
fn History(points: RwSignal<Vec<f64>>) -> impl IntoView {
    let hover = RwSignal::new(None::<usize>);
    let plot = NodeRef::<html::Div>::new();
    let x = |i: usize, len: usize| (SAMPLES - len + i) as f64 * 100.0 / (SAMPLES - 1) as f64;
    let line = move || {
        points.with(|p| {
            p.iter()
                .enumerate()
                .map(|(i, v)| format!("{:.2},{:.2}", x(i, p.len()), 100.0 - v))
                .collect::<Vec<_>>()
                .join(" ")
        })
    };
    let seek = move |ev: web_sys::PointerEvent| {
        let Some(plot) = plot.get_untracked() else {
            return;
        };
        let area = plot.get_bounding_client_rect();
        let at = (f64::from(ev.client_x()) - area.left()) / area.width() * (SAMPLES - 1) as f64;
        let len = points.with_untracked(Vec::len);
        let index = at.round() as i64 - (SAMPLES - len) as i64;
        hover.set((index >= 0 && (index as usize) < len).then_some(index as usize));
    };
    let mark = move || {
        let index = hover.get()?;
        points.with(|p| {
            p.get(index)
                .map(|v| (x(index, p.len()), *v, (p.len() - 1 - index) * EVERY_SECS))
        })
    };
    view! {
        <div class="tile history">
            <div class="hint">
                "CPU, last 2 minutes"
                {move || mark().map(|(_, v, ago)| format!(" · {v:.0}% {ago}s ago"))}
            </div>
            <div class="plot" node_ref=plot on:pointermove=seek on:pointerleave=move |_| hover.set(None)>
                <svg viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label="CPU history">
                    <polyline points=line vector-effect="non-scaling-stroke" />
                </svg>
                {move || {
                    mark()
                        .map(|(x, v, _)| {
                            view! {
                                <i class="cross" style=format!("left:{x}%")></i>
                                <i class="dot" style=format!("left:{x}%;top:{}%", 100.0 - v)></i>
                            }
                        })
                }}
            </div>
            <div class="axis hint"><span>"0–100% scale"</span><span>"now"</span></div>
        </div>
    }
}

#[component]
pub fn Monitor(desk: Desk, win: Win) -> impl IntoView {
    let stats = RwSignal::new(None::<Stats>);
    let cpu = RwSignal::new(None::<f64>);
    let history = RwSignal::new(Vec::<f64>::new());
    let processes = RwSignal::new(Vec::<Process>::new());
    let filter = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());

    let load = move || async move {
        match rpc::call(Call::Processes).await {
            Ok(Reply::Processes(list)) => {
                processes.try_set(list);
            }
            Ok(_) => {}
            Err(e) => {
                error.try_set(rpc::explain(&e));
            }
        }
    };

    let alive = Arc::new(AtomicBool::new(true));
    let flag = alive.clone();
    on_cleanup(move || flag.store(false, Ordering::Relaxed));
    spawn_local(async move {
        let mut tick = 0u32;
        while alive.load(Ordering::Relaxed) {
            if !win.minimised.get_untracked() && desk.lost.with_untracked(Option::is_none) {
                match rpc::call(Call::Stats).await {
                    Ok(Reply::Stats(now)) if alive.load(Ordering::Relaxed) => {
                        if let Some(before) = stats.get_untracked() {
                            let total = now.cpu_total.saturating_sub(before.cpu_total);
                            if total > 0 {
                                let used =
                                    share(now.cpu_busy.saturating_sub(before.cpu_busy), total)
                                        .min(100.0);
                                cpu.set(Some(used));
                                history.update(|h| {
                                    h.push(used);
                                    if h.len() > SAMPLES {
                                        h.remove(0);
                                    }
                                });
                            }
                        }
                        stats.set(Some(now));
                        error.set(String::new());
                    }
                    Err(e) => {
                        error.try_set(rpc::explain(&e));
                    }
                    Ok(_) => {}
                }
                if tick.is_multiple_of(3) {
                    load().await;
                }
                tick += 1;
            }
            TimeoutFuture::new(EVERY_SECS as u32 * 1000).await;
        }
    });

    let end = move |process: Process| {
        spawn_local(async move {
            let ask = Ask {
                title: format!("End process {}?", process.pid),
                body: format!(
                    "{}\nIt will be asked to shut down. Unsaved work in it may be lost.",
                    process.command
                ),
                action: "End process",
                danger: true,
                ..Ask::default()
            };
            if desk.dialogs.ask(ask).await.is_none() {
                return;
            }
            if let Err(e) = rpc::call(Call::Kill {
                pid: process.pid,
                force: false,
            })
            .await
            {
                desk.dialogs
                    .tell("Could not end the process", rpc::explain(&e));
            }
            TimeoutFuture::new(500).await;
            load().await;
        });
    };

    let of = move |f: fn(&Stats) -> f64| Signal::derive(move || stats.with(|s| s.as_ref().map(f)));
    let text = move |f: fn(&Stats) -> String| {
        Signal::derive(move || stats.with(|s| s.as_ref().map(f)).unwrap_or_default())
    };
    let memory = of(|s| {
        share(
            s.mem_total_kb.saturating_sub(s.mem_available_kb),
            s.mem_total_kb,
        )
    });
    let disk = of(|s| share(s.disk_used_kb, s.disk_total_kb));
    let rows = move || {
        let needle = filter.get().to_lowercase();
        processes
            .get()
            .into_iter()
            .filter(|p| p.command.to_lowercase().contains(&needle) || p.user.contains(&needle))
            .take(300)
            .map(|p| {
                let process = StoredValue::new(p.clone());
                let menu = move |ev: web_sys::MouseEvent| {
                    desk.show_menu(&ev, vec![item("End process", true, move || end(process.get_value()))]);
                };
                view! {
                    <tr on:contextmenu=menu>
                        <td class="num">{p.pid}</td>
                        <td>{p.user}</td>
                        <td class="num">{human(p.rss_kb * 1024)}</td>
                        <td class="command" title=p.command.clone()>{p.command.clone()}</td>
                        <td class="actions"><button on:click=move |_| end(process.get_value())>"End"</button></td>
                    </tr>
                }
            })
            .collect_view()
    };

    view! {
        <div class="app whole">
            <div class="tiles">
                <Meter
                    label="CPU"
                    percent=cpu.into()
                    detail=text(|s| format!("Load {:.2} · up {}d {}h", s.load1, s.uptime_secs / 86400, s.uptime_secs / 3600 % 24))
                />
                <Meter
                    label="Memory"
                    percent=memory
                    detail=text(|s| format!("{} available of {}", human(s.mem_available_kb * 1024), human(s.mem_total_kb * 1024)))
                />
                <Meter
                    label="Disk /"
                    percent=disk
                    detail=text(|s| format!("{} used of {}", human(s.disk_used_kb * 1024), human(s.disk_total_kb * 1024)))
                />
                <History points=history />
            </div>
            <Show when=move || !error.with(String::is_empty)>
                <p class="error pad">{error}</p>
            </Show>
            <div class="toolbar">
                <input class="grow" type="search" placeholder="Filter processes" aria-label="Filter processes" bind:value=filter />
            </div>
            <div class="scroll">
                <table>
                    <thead>
                        <tr><th class="num">"PID"</th><th>"User"</th><th class="num">"Memory"</th><th>"Command"</th><th></th></tr>
                    </thead>
                    <tbody>{rows}</tbody>
                </table>
            </div>
        </div>
    }
}
