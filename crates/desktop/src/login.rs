use cssh_protocol::{
    Auth, Call, Failure, Hop, Login as Step, Method, Reply, Server, format_hops, parse_hops,
};
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    desk::{Desk, Info},
    dialog::Ask,
    rpc,
};

const LAST: &str = "last-server";

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// Where the last connection went. Never holds a password or passphrase.
fn last() -> Option<Server> {
    serde_json::from_str(&storage()?.get_item(LAST).ok()??).ok()
}

/// Tries the route, asking about each host that is new.
async fn connect(desk: Desk, route: Vec<Step>) -> Result<Option<Reply>, Failure> {
    let mut trust = Vec::new();
    loop {
        let call = Call::Connect {
            route: route.clone(),
            trust: trust.clone(),
        };
        match rpc::call(call).await {
            Err(Failure::UnknownHost(host)) if !trust.contains(&host) => {
                let ask = Ask {
                    title: format!("Trust {}?", host.host),
                    body: format!(
                        "This is the first connection to this server. Check that its key fingerprint is {}",
                        host.fingerprint
                    ),
                    action: "Trust and connect",
                    ..Ask::default()
                };
                if desk.dialogs.ask(ask).await.is_none() {
                    return Ok(None);
                }
                trust.push(host);
            }
            other => return other.map(Some),
        }
    }
}

#[component]
pub fn Login(desk: Desk) -> impl IntoView {
    let start = last().unwrap_or_else(|| Server {
        port: 22,
        user: "root".into(),
        ..Server::default()
    });
    let host = RwSignal::new(String::new());
    let port = RwSignal::new(String::new());
    let user = RwSignal::new(String::new());
    let method = RwSignal::new(String::new());
    let key_path = RwSignal::new("~/.ssh/id_ed25519".to_owned());
    let jump = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    // Keeps per-hop keys, which the text field does not show.
    let hops = StoredValue::new(Vec::<Hop>::new());
    let secret = NodeRef::<html::Input>::new();
    let jump_secret = NodeRef::<html::Input>::new();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let servers = RwSignal::new(Vec::<Server>::new());
    let notice = RwSignal::new(String::new());
    // Open windows belong to this server, so a reconnect may not switch it.
    let locked = move || desk.info.with(Option::is_some);

    let fill = move |server: &Server| {
        host.set(server.host.clone());
        port.set(server.port.to_string());
        user.set(server.user.clone());
        method.set(
            match &server.method {
                Method::Agent => "agent",
                Method::Password => "password",
                Method::Key(path) => {
                    key_path.set(path.clone());
                    "key"
                }
            }
            .into(),
        );
        jump.set(format_hops(&server.hops));
        hops.set_value(server.hops.clone());
        name.set(String::new());
        error.set(String::new());
    };
    fill(&start);

    let load = move || async move {
        match rpc::call(Call::Servers).await {
            Ok(Reply::Servers {
                servers: list,
                warning,
            }) => {
                servers.try_set(list);
                notice.try_set(warning.unwrap_or_default());
            }
            Ok(_) => {}
            Err(e) => {
                notice.try_set(rpc::explain(&e));
            }
        }
    };
    if !desk.info.with_untracked(Option::is_some) {
        spawn_local(load());
    }

    let read = move || -> Result<Server, String> {
        let typed = jump.get_untracked();
        let known = hops.get_value();
        Ok(Server {
            name: name.get_untracked().trim().to_owned(),
            host: host.get_untracked().trim().to_owned(),
            port: port
                .get_untracked()
                .trim()
                .parse()
                .map_err(|_| "The port must be a number up to 65535")?,
            user: user.get_untracked().trim().to_owned(),
            method: match method.get_untracked().as_str() {
                "password" => Method::Password,
                "key" => Method::Key(key_path.get_untracked()),
                _ => Method::Agent,
            },
            hops: if typed == format_hops(&known) {
                known
            } else {
                parse_hops(&typed)?
            },
            ..Server::default()
        })
    };

    let go = move || {
        if busy.get_untracked() {
            return;
        }
        let server = match read() {
            Ok(server) => server,
            Err(e) => return error.set(e),
        };
        let typed = |field: NodeRef<html::Input>| {
            field
                .get_untracked()
                .map(|i| i.value())
                .filter(|v| !v.is_empty())
        };
        let (password, jump_password) = (typed(secret), typed(jump_secret));
        let key = |path: &str| Auth::Key {
            path: path.to_owned(),
            passphrase: password.clone(),
        };
        let sign_in = |password: Option<String>| match &server.method {
            Method::Agent => Auth::Agent,
            Method::Key(path) => key(path),
            Method::Password => Auth::Password(password.unwrap_or_default()),
        };
        let mut route: Vec<Step> = server
            .hops
            .iter()
            .map(|hop| Step {
                host: hop.host.clone(),
                port: hop.port,
                user: hop.user.clone().unwrap_or_else(|| server.user.clone()),
                auth: match &hop.key {
                    Some(path) => Auth::Key {
                        path: path.clone(),
                        passphrase: jump_password.clone(),
                    },
                    None => sign_in(jump_password.clone().or(password.clone())),
                },
            })
            .collect();
        route.push(Step {
            host: server.host.clone(),
            port: server.port,
            user: server.user.clone(),
            auth: sign_in(password.clone()),
        });
        if let (Some(s), Ok(text)) = (storage(), serde_json::to_string(&server)) {
            let _ = s.set_item(LAST, &text);
        }
        busy.set(true);
        error.set(String::new());
        spawn_local(async move {
            let result = connect(desk, route).await;
            busy.set(false);
            match result {
                Ok(Some(Reply::Connected {
                    session,
                    home,
                    os,
                    hostname,
                })) => {
                    let user = server.user.clone();
                    if !server.name.is_empty()
                        && let Err(e) = rpc::call(Call::SaveServer(server)).await
                    {
                        desk.dialogs
                            .tell("Connected, but not saved", rpc::explain(&e));
                    }
                    desk.connected(Info {
                        session,
                        home,
                        os,
                        hostname,
                        user,
                    });
                }
                Ok(_) => {}
                Err(failure) => error.set(rpc::explain(&failure)),
            }
        });
    };

    let pick = move |server: Server| {
        fill(&server);
        if server.method == Method::Password {
            // The field appears once the form has re-rendered.
            request_animation_frame(move || {
                if let Some(field) = secret.get_untracked() {
                    let _ = field.focus();
                }
            });
        } else {
            go();
        }
    };
    let forget = move |name: String| {
        spawn_local(async move {
            let ask = Ask {
                title: format!("Remove {name} from this list?"),
                body: "Nothing changes on the server itself.".into(),
                action: "Remove",
                danger: true,
                ..Ask::default()
            };
            if desk.dialogs.ask(ask).await.is_some() {
                if let Err(e) = rpc::call(Call::ForgetServer { name }).await {
                    desk.dialogs.tell("Could not remove it", rpc::explain(&e));
                }
                load().await;
            }
        });
    };

    let saved = move || {
        servers
            .get()
            .into_iter()
            .map(|s| {
                let entry = StoredValue::new(s.clone());
                let via = if s.hops.is_empty() {
                    String::new()
                } else {
                    format!(
                        " via {}",
                        s.hops
                            .iter()
                            .map(|h| h.host.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                let detail = s
                    .unsupported
                    .clone()
                    .unwrap_or_else(|| format!("{}@{}{via}", s.user, s.host));
                let usable = s.unsupported.is_none();
                view! {
                    <li>
                        <button
                            class="grow"
                            prop:disabled=move || busy.get() || !usable
                            on:click=move |_| pick(entry.get_value())
                        >
                            <strong>{s.name.clone()}</strong>
                            <span class="hint">{detail}</span>
                        </button>
                        {if s.from_config {
                            view! { <span class="hint">"SSH config"</span> }.into_any()
                        } else {
                            view! {
                                <button
                                    aria-label=format!("Remove {}", s.name)
                                    on:click=move |_| forget(entry.with_value(|e| e.name.clone()))
                                >
                                    "×"
                                </button>
                            }
                                .into_any()
                        }}
                    </li>
                }
            })
            .collect_view()
    };

    view! {
        <div class="login">
            <div class="panels">
                <Show when=move || {
                    !locked() && (servers.with(|s| !s.is_empty()) || !notice.with(String::is_empty))
                }>
                    <div class="card servers">
                        <h1>"Servers"</h1>
                        <ul>{saved}</ul>
                        <Show when=move || !notice.with(String::is_empty)>
                            <p class="error">{notice}</p>
                        </Show>
                    </div>
                </Show>
                <form
                    class="card"
                    on:submit=move |ev| {
                        ev.prevent_default();
                        go();
                    }
                >
                    <h1>{move || if locked() { "Reconnect" } else { "Connect to a server" }}</h1>
                    {move || desk.lost.get().map(|reason| view! { <p class="hint">{reason}</p> })}
                    <div class="row">
                        <label class="grow">
                            "Server"
                            <input bind:value=host required autofocus prop:disabled=locked placeholder="192.168.1.10" />
                        </label>
                        <label class="port">
                            "Port" <input bind:value=port required inputmode="numeric" prop:disabled=locked />
                        </label>
                    </div>
                    <label>
                        "User" <input bind:value=user required autocomplete="username" prop:disabled=locked />
                    </label>
                    <label>
                        "Sign in with"
                        <select bind:value=method>
                            <option value="agent">"SSH agent"</option>
                            <option value="key">"Private key file"</option>
                            <option value="password">"Password"</option>
                        </select>
                    </label>
                    <Show when=move || method.get() == "key">
                        <label>"Key file" <input bind:value=key_path required /></label>
                    </Show>
                    <Show when=move || method.get() != "agent">
                        <label>
                            {move || if method.get() == "key" { "Passphrase (if any)" } else { "Password" }}
                            <input node_ref=secret type="password" autocomplete="current-password" />
                        </label>
                    </Show>
                    <label>
                        "Jump through (optional)"
                        <input bind:value=jump prop:disabled=locked placeholder="user@bastion:22" spellcheck="false" />
                    </label>
                    <Show when=move || method.get() != "agent" && !jump.with(|j| j.trim().is_empty())>
                        <label>
                            "Jump host password or passphrase"
                            <input node_ref=jump_secret type="password" autocomplete="off" placeholder="Same as above" />
                        </label>
                    </Show>
                    <Show when=move || !locked()>
                        <label>
                            "Save as (optional)"
                            <input bind:value=name placeholder="production" />
                        </label>
                    </Show>
                    <Show when=move || !error.with(String::is_empty)>
                        <p class="error" role="alert">{error}</p>
                    </Show>
                    <button class="primary" prop:disabled=busy>
                        {move || if busy.get() { "Connecting…" } else { "Connect" }}
                    </button>
                </form>
            </div>
        </div>
    }
}
