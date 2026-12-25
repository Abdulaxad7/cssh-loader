//! Finds packages on Ubuntu and Debian. Changes run in a terminal window,
//! where the user sees them and types the sudo password.

use std::collections::BTreeMap;

use cssh_protocol::{Package, Reply, Update};

use crate::{
    remote::{Res, checked},
    ssh::{Conn, quote},
};

const MAX: usize = 300;
const ONLY_APT: &str = "command -v apt-cache >/dev/null || \
    { echo 'Software works on Ubuntu and Debian servers only' >&2; exit 1; }; ";

pub async fn find(conn: &Conn, text: &str) -> Res {
    // A leading dash would be read as an option.
    let words: Vec<_> = text
        .split_whitespace()
        .map(|w| quote(w.trim_start_matches('-')))
        .collect();
    let search = if words.is_empty() {
        String::new()
    } else {
        format!("apt-cache search {} | sed 's/^/a /'; ", words.join(" "))
    };
    let script = format!(
        "{ONLY_APT}{search}dpkg-query -W -f='i ${{db:Status-Abbrev}}|${{Package}}|${{Version}}|${{binary:Summary}}\\n'"
    );
    let (packages, more) = parse(&checked(conn.exec(&script).await?)?, text.trim());
    Ok(Reply::Software { packages, more })
}

fn parse(text: &str, wanted: &str) -> (Vec<Package>, bool) {
    let mut found = BTreeMap::<&str, Package>::new();
    for line in text.lines() {
        if let Some((name, summary)) = line.strip_prefix("a ").and_then(|l| l.split_once(" - ")) {
            let new = Package {
                name: name.into(),
                summary: summary.into(),
                installed: None,
            };
            found.entry(name).or_insert(new);
        } else if let Some(line) = line.strip_prefix("i ii") {
            let f: Vec<&str> = line.splitn(4, '|').collect();
            let [_, name, version, summary] = f[..] else {
                continue;
            };
            if wanted.is_empty() {
                let new = Package {
                    name: name.into(),
                    summary: summary.into(),
                    installed: Some(version.into()),
                };
                found.insert(name, new);
            } else if let Some(known) = found.get_mut(name) {
                known.installed = Some(version.into());
            }
        }
    }
    let mut list: Vec<_> = found.into_values().collect();
    let more = list.len() > MAX;
    // The exact name first, then names that contain it, then descriptions.
    list.sort_by_key(|p| {
        (
            p.name != wanted,
            !p.name.starts_with(wanted),
            !p.name.contains(wanted),
        )
    });
    list.truncate(if wanted.is_empty() { usize::MAX } else { MAX });
    (list, more && !wanted.is_empty())
}

pub async fn updates(conn: &Conn) -> Res {
    let out = conn
        .exec(&format!(
            "{ONLY_APT}LC_ALL=C apt list --upgradable 2>/dev/null"
        ))
        .await?;
    Ok(Reply::Updates(parse_updates(&checked(out)?)))
}

/// `curl/noble-updates,noble-security 8.5.0-2 amd64 [upgradable from: 8.5.0-1]`
fn parse_updates(text: &str) -> Vec<Update> {
    text.lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once('/')?;
            let mut f = rest.split_whitespace();
            let (suites, to) = (f.next()?, f.next()?);
            let from = rest
                .split_once("upgradable from: ")?
                .1
                .trim_end_matches(']');
            Some(Update {
                name: name.into(),
                from: from.into(),
                to: to.into(),
                security: suites.contains("-security"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages() {
        let text = "a curl - get files - fast\na libcurl4 - library\na wget - like curl\n\
                    i ii |curl|8.5|get files\ni rc |wget|1|gone\ni ii |bash|5|shell\n";
        let (found, more) = parse(text, "curl");
        assert_eq!(
            found.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["curl", "libcurl4", "wget"]
        );
        assert_eq!(
            (
                found[0].installed.as_deref(),
                found[2].installed.as_deref(),
                more
            ),
            (Some("8.5"), None, false)
        );
        let installed = text.split_once("i ii").unwrap().1;
        assert_eq!(parse(&format!("i ii{installed}"), "").0.len(), 2);
    }

    #[test]
    fn upgradable() {
        let list = parse_updates(
            "Listing...\ncurl/noble-updates,noble-security 8.5.0-2 amd64 [upgradable from: 8.5.0-1]\n\
             vim/noble 2 amd64 [upgradable from: 1]\n",
        );
        assert_eq!(
            (
                list.len(),
                list[0].from.as_str(),
                list[0].security,
                list[1].security
            ),
            (2, "8.5.0-1", true, false)
        );
    }
}
