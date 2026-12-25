use cssh_protocol::{Call, Reply, Service, ServiceAction};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    desk::{App, Desk},
    dialog::Ask,
    menu::item,
    rpc,
};

#[component]
pub fn Services(desk: Desk) -> impl IntoView {
    let list = RwSignal::new(Vec::<Service>::new());
    let error = RwSignal::new(String::new());
    let filter = RwSignal::new(String::new());
    let busy = RwSignal::new(None::<String>);

    let load = move || async move {
        match rpc::call(Call::Services).await {
            Ok(Reply::Services(services)) => {
                list.set(services);
                error.set(String::new());
            }
            Ok(_) => {}
            Err(e) => error.set(rpc::explain(&e)),
        }
    };
    spawn_local(load());

    let act = move |name: String, action: ServiceAction| {
        spawn_local(async move {
            if action != ServiceAction::Start {
                let verb = if action == ServiceAction::Stop {
                    "Stop"
                } else {
                    "Restart"
                };
                let ssh = name.starts_with("ssh");
                let body = match (action, ssh) {
                    (ServiceAction::Stop, true) => {
                        "This is the service you are connected through. You will not be able to reconnect."
                    }
                    (ServiceAction::Stop, _) => "Anything that depends on it will stop working.",
                    _ => "It will be unavailable for a moment.",
                };
                let ask = Ask {
                    title: format!("{verb} {name}?"),
                    body: body.into(),
                    action: verb,
                    danger: action == ServiceAction::Stop,
                    ..Ask::default()
                };
                if desk.dialogs.ask(ask).await.is_none() {
                    return;
                }
            }
            busy.set(Some(name.clone()));
            if let Err(e) = rpc::call(Call::Service {
                name: name.clone(),
                action,
            })
            .await
            {
                desk.dialogs.tell(&name, rpc::explain(&e));
            }
            load().await;
            busy.set(None);
        });
    };

    let rows = move || {
        let needle = filter.get().to_lowercase();
        list.get()
            .into_iter()
            .filter(|s| s.name.to_lowercase().contains(&needle) || s.description.to_lowercase().contains(&needle))
            .map(|s| {
                let running = s.active == "active";
                let failed = s.active == "failed";
                let name = StoredValue::new(s.name.clone());
                let waiting = move || busy.get().is_some();
                let toggle = if running { ServiceAction::Stop } else { ServiceAction::Start };
                let menu = move |ev: web_sys::MouseEvent| {
                    let idle = !untrack(waiting);
                    let items = vec![
                        item(if running { "Stop" } else { "Start" }, idle, move || act(name.get_value(), toggle)),
                        item("Restart", idle, move || act(name.get_value(), ServiceAction::Restart)),
                        item("Logs", true, move || desk.open(App::Logs(name.get_value()))),
                    ];
                    desk.show_menu(&ev, items);
                };
                view! {
                    <tr on:contextmenu=menu>
                        <td>
                            <strong>{s.name.trim_end_matches(".service").to_owned()}</strong>
                            <div class="hint">{s.description}</div>
                        </td>
                        <td>
                            <span class="state" class:good=running class:bad=failed>{s.sub}</span>
                        </td>
                        <td class="actions">
                            <button
                                prop:disabled=waiting
                                on:click=move |_| act(name.get_value(), toggle)
                            >
                                {if running { "Stop" } else { "Start" }}
                            </button>
                            <button
                                prop:disabled=waiting
                                on:click=move |_| act(name.get_value(), ServiceAction::Restart)
                            >
                                "Restart"
                            </button>
                            <button on:click=move |_| desk.open(App::Logs(name.get_value()))>"Logs"</button>
                        </td>
                    </tr>
                }
            })
            .collect_view()
    };

    view! {
        <div class="app">
            <div class="toolbar">
                <input class="grow" type="search" placeholder="Filter services" aria-label="Filter services" bind:value=filter />
                <button on:click=move |_| spawn_local(load())>"Refresh"</button>
            </div>
            <Show when=move || !error.with(String::is_empty)>
                <p class="error pad">{error}</p>
            </Show>
            <div class="scroll">
                <table><tbody>{rows}</tbody></table>
            </div>
        </div>
    }
}

#[component]
pub fn Logs(name: String) -> impl IntoView {
    let text = RwSignal::new("Loading…".to_owned());
    let name = StoredValue::new(name);
    let load = move || async move {
        match rpc::call(Call::ServiceLogs {
            name: name.get_value(),
        })
        .await
        {
            Ok(Reply::Logs(logs)) => text.set(logs),
            Ok(_) => {}
            Err(e) => text.set(rpc::explain(&e)),
        }
    };
    spawn_local(load());
    view! {
        <div class="app">
            <div class="toolbar">
                <span class="hint grow">"Last 300 lines"</span>
                <button on:click=move |_| spawn_local(load())>"Refresh"</button>
            </div>
            <pre class="scroll logs">{text}</pre>
        </div>
    }
}
