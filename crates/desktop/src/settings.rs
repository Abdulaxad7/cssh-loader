//! Appearance of this desktop, and facts about the server.

use cssh_protocol::{Call, Details, Reply};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    desk::Desk,
    dialog::Ask,
    files::human,
    look::{ACCENTS, PAPERS},
    rpc,
    term::quote,
};

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Appearance,
    About,
    Network,
    Storage,
    Users,
}

const SECTIONS: [(Section, &str); 5] = [
    (Section::Appearance, "Appearance"),
    (Section::About, "About"),
    (Section::Network, "Network"),
    (Section::Storage, "Storage"),
    (Section::Users, "Users"),
];

fn is_host(v: &str) -> bool {
    let part = |p: &str| {
        !p.is_empty()
            && !p.starts_with('-')
            && !p.ends_with('-')
            && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    v.len() <= 64 && v.split('.').all(part)
}

/// Such as `Asia/Tashkent`.
fn is_zone(v: &str) -> bool {
    v.starts_with(|c: char| c.is_ascii_alphabetic())
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c))
}

fn is_user(v: &str) -> bool {
    v.len() <= 32
        && v.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && v.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// A titled list of names and values. Unknown values are left out.
fn facts(rows: Vec<(String, String)>) -> impl IntoView {
    let rows = rows.into_iter().filter(|(_, value)| !value.is_empty());
    view! {
        <dl class="facts">
            {rows.map(|(name, value)| view! { <div><dt>{name}</dt><dd>{value}</dd></div> }).collect_view()}
        </dl>
    }
}

#[component]
fn Appearance(desk: Desk) -> impl IntoView {
    let look = desk.look;
    let choice = move |label: &'static str, dark: Option<bool>| {
        let on = move || look.get().dark == dark;
        view! {
            <button class:on=on aria-pressed=move || on().to_string() on:click=move |_| look.update(|l| l.dark = dark)>
                {label}
            </button>
        }
    };
    view! {
        <h2>"Style"</h2>
        <div class="choices">
            {choice("Light", Some(false))} {choice("Dark", Some(true))} {choice("Same as this computer", None)}
        </div>
        <h2>"Colour"</h2>
        <div class="choices">
            {ACCENTS
                .iter()
                .enumerate()
                .map(|(i, (name, colour, _))| {
                    view! {
                        <button
                            class="swatch"
                            title=*name
                            aria-label=*name
                            aria-pressed=move || (look.get().accent == i).to_string()
                            style=format!("background:{colour}")
                            on:click=move |_| look.update(|l| l.accent = i)
                        ></button>
                    }
                })
                .collect_view()}
        </div>
        <h2>"Background"</h2>
        <div class="choices">
            {PAPERS
                .iter()
                .enumerate()
                .map(|(i, (name, paper))| {
                    view! {
                        <button
                            class="paper"
                            aria-pressed=move || (look.get().paper == i).to_string()
                            on:click=move |_| look.update(|l| l.paper = i)
                        >
                            <i style=format!("background:{paper}")></i>
                            {*name}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <p class="hint">"Kept in this browser. Nothing changes on the server."</p>
    }
}

#[component]
pub fn Settings(desk: Desk) -> impl IntoView {
    let section = RwSignal::new(Section::Appearance);
    let details = RwSignal::new(None::<Result<Details, String>>);
    let load = move || {
        spawn_local(async move {
            let result = match rpc::call(Call::Details).await {
                Ok(Reply::Details(d)) => Ok(*d),
                Ok(_) => return,
                Err(e) => Err(rpc::explain(&e)),
            };
            details.try_set(Some(result));
        });
    };
    // Fresh facts, such as free space, each time a section is opened.
    Effect::new(move |_| {
        if section.get() != Section::Appearance {
            load();
        }
    });
    // Asks for one value, checks it, and runs the change in a terminal.
    let change = move |title: &'static str,
                       start: String,
                       fits: fn(&str) -> bool,
                       commands: fn(&str) -> Vec<String>| {
        spawn_local(async move {
            let ask = Ask {
                title: title.into(),
                body: "The change runs in a Terminal window, which may ask for your password."
                    .into(),
                input: Some(start),
                action: "Continue",
                ..Ask::default()
            };
            let Some(value) = desk.dialogs.ask(ask).await.map(|v| v.trim().to_owned()) else {
                return;
            };
            if fits(&value) {
                desk.admin(title, &commands(&value));
            } else {
                desk.dialogs.tell(
                    "That cannot be used",
                    format!("“{value}” has characters that are not allowed here."),
                );
            }
        });
    };
    let remove = move |name: String| {
        spawn_local(async move {
            let ask = Ask {
                title: format!("Remove {name}?"),
                body: "This person can no longer sign in. Their home folder stays.".into(),
                action: "Remove",
                danger: true,
                ..Ask::default()
            };
            if desk.dialogs.ask(ask).await.is_some() {
                desk.admin("Remove user", &[format!("userdel {}", quote(&name))]);
            }
        });
    };
    let own = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let about = move |d: Details| {
        let info = desk.info.get_untracked();
        let cpu = match (d.cpu.as_str(), d.cores) {
            (_, 0) => d.cpu.clone(),
            ("", n) => format!("{n} cores"),
            (cpu, n) => format!("{cpu} × {n}"),
        };
        let memory = if d.mem_total_kb == 0 {
            String::new()
        } else {
            human(d.mem_total_kb * 1024)
        };
        let (host, zone) = (
            info.as_ref()
                .map(|i| i.hostname.clone())
                .unwrap_or_default(),
            d.timezone.clone(),
        );
        let list = facts(vec![
            own("Name", info.as_ref().map_or("", |i| &i.hostname)),
            own("System", info.as_ref().map_or("", |i| &i.os)),
            own("Signed in as", info.as_ref().map_or("", |i| &i.user)),
            own("Kernel", &d.kernel),
            own("Architecture", &d.arch),
            own("Processor", &cpu),
            own("Memory", &memory),
            own("Time", &d.time),
            own("Time zone", &d.timezone),
        ]);
        view! {
            {list}
            <div class="choices more">
                <button on:click=move |_| change("Change server name", host.clone(), is_host, |v| {
                    vec![format!("hostnamectl set-hostname {}", quote(v))]
                })>"Change Name…"</button>
                <button on:click=move |_| change("Change time zone", zone.clone(), is_zone, |v| {
                    vec![format!("timedatectl set-timezone {}", quote(v))]
                })>"Change Time Zone…"</button>
            </div>
        }
    };
    let network = move |d: Details| {
        let mut rows = d.addresses;
        rows.push(("Gateway".into(), d.gateway));
        rows.push(("DNS".into(), d.dns.join(", ")));
        facts(rows)
    };
    let storage = |d: Details| {
        d.disks
            .into_iter()
            .map(|disk| {
                let share = disk.used_kb as f64 * 100.0 / disk.total_kb.max(1) as f64;
                let level = if share >= 90.0 { "critical" } else if share >= 75.0 { "warning" } else { "" };
                view! {
                    <div class="tile">
                        <strong>{disk.mount}</strong>
                        " "
                        <span class="hint">{disk.device}</span>
                        <div class=format!("meter {level}")>
                            <div style=format!("width:{:.1}%", share.min(100.0))></div>
                        </div>
                        <span class="hint">
                            {format!("{} used of {} ({share:.0}%)", human(disk.used_kb * 1024), human(disk.total_kb * 1024))}
                        </span>
                    </div>
                }
            })
            .collect_view()
    };
    let users = move |d: Details| {
        let me = desk
            .info
            .with_untracked(|i| i.as_ref().map(|i| i.user.clone()))
            .unwrap_or_default();
        let rows = d.users.into_iter().map(|u| {
            let name = StoredValue::new(u.name.clone());
            let command = move |title: &str, c: &str| desk.admin(title, &[format!("{c} {}", quote(&name.get_value()))]);
            // Removing yourself or root would lock you out.
            let safe = u.name != me && u.name != "root";
            view! {
                <tr>
                    <td>{u.name}</td>
                    <td>{u.home}</td>
                    <td>{u.shell}</td>
                    <td class="actions">
                        <button on:click=move |_| command("Change password", "passwd")>"Password…"</button>
                        {safe
                            .then(|| {
                                view! {
                                    <button on:click=move |_| command("Make administrator", "usermod -aG sudo")>"Make Admin"</button>
                                    <button on:click=move |_| remove(name.get_value())>"Remove…"</button>
                                }
                            })}
                    </td>
                </tr>
            }
        });
        view! {
            <table>
                <thead><tr><th>"Name"</th><th>"Home folder"</th><th>"Shell"</th><th></th></tr></thead>
                <tbody>{rows.collect_view()}</tbody>
            </table>
            <div class="choices more">
                <button on:click=move |_| change("Add user", String::new(), is_user, |v| {
                    let name = quote(v);
                    vec![format!("useradd -m -s /bin/bash {name}"), format!("passwd {name}")]
                })>"Add User…"</button>
            </div>
        }
    };
    let page = move || {
        let now = section.get();
        if now == Section::Appearance {
            return view! { <Appearance desk /> }.into_any();
        }
        match details.get() {
            None => view! { <p class="hint">"Loading…"</p> }.into_any(),
            Some(Err(e)) => view! { <p class="error">{e}</p> }.into_any(),
            Some(Ok(d)) => match now {
                Section::About => about(d).into_any(),
                Section::Network => network(d).into_any(),
                Section::Storage => storage(d).into_any(),
                _ => users(d).into_any(),
            },
        }
    };
    view! {
        <div class="split settings">
            <nav class="places" aria-label="Settings">
                {SECTIONS
                    .map(|(s, label)| {
                        view! {
                            <button class:active=move || section.get() == s on:click=move |_| section.set(s)>
                                {label}
                            </button>
                        }
                    })}
            </nav>
            <div class="scroll panel">{page}</div>
        </div>
    }
}
