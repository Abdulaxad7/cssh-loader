//! Saved servers, and those already described in the user's SSH config.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

use cssh_protocol::{Failure, Hop, Method, Reply, Server, parse_hops};
use futures_util::StreamExt;
use tokio::{process::Command, sync::Mutex};

use crate::ssh::fail;

pub struct Store {
    file: PathBuf,
    /// `None` uses OpenSSH's own default files.
    config: Option<PathBuf>,
    lock: Mutex<()>,
}

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

impl Store {
    pub fn new(file: Option<PathBuf>, config: Option<PathBuf>) -> Self {
        let file = file.unwrap_or_else(|| home().join(".config/cssh-desktop/servers.json"));
        Self {
            file,
            config,
            lock: Mutex::default(),
        }
    }

    /// Where the web browser keeps sign-ins and history for one server.
    pub fn browser_profile(&self, user: &str, host: &str, port: u16) -> PathBuf {
        let name: String = format!("{user}@{host}_{port}")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "@.-_".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.file.with_file_name("browser").join(name)
    }

    fn read(&self) -> Result<Vec<Server>, Failure> {
        let problem = |e: String| fail(format!("Could not read {}: {e}", self.file.display()));
        match std::fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| problem(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(problem(e.to_string())),
        }
    }

    /// Replaces the file in one step, so a crash cannot leave half a list.
    fn write(&self, servers: &[Server]) -> Result<Reply, Failure> {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(self.file.parent().unwrap_or(Path::new(".")))?;
            let part = self.file.with_extension("part");
            std::fs::write(&part, serde_json::to_vec_pretty(servers)?)?;
            std::fs::rename(part, &self.file)
        };
        write().map_err(|e| fail(format!("Could not save the server list: {e}")))?;
        Ok(Reply::Done)
    }

    pub async fn save(&self, mut server: Server) -> Result<Reply, Failure> {
        let _guard = self.lock.lock().await;
        server.from_config = false;
        server.unsupported = None;
        let mut servers = self.read()?;
        servers.retain(|s| s.name != server.name);
        servers.push(server);
        servers.sort_by_cached_key(|s| s.name.to_lowercase());
        self.write(&servers)
    }

    pub async fn forget(&self, name: &str) -> Result<Reply, Failure> {
        let _guard = self.lock.lock().await;
        let mut servers = self.read()?;
        servers.retain(|s| s.name != name);
        self.write(&servers)
    }

    pub async fn list(&self) -> Result<Reply, Failure> {
        let mut servers = {
            let _guard = self.lock.lock().await;
            self.read()?
        };
        let path = self
            .config
            .clone()
            .unwrap_or_else(|| home().join(".ssh/config"));
        let mut names = Vec::new();
        aliases(&path, 0, &mut names);
        let mut seen = HashSet::new();
        names.retain(|n| seen.insert(n.clone()));

        let mut found = futures_util::stream::iter(names)
            .map(|name| async move { self.resolve(&name).await })
            .buffered(8);
        let mut warning = None;
        while let Some(result) = found.next().await {
            match result {
                Ok(server) => servers.push(server),
                Err(e) => warning = Some(format!("Some SSH config entries could not be read: {e}")),
            }
        }
        Ok(Reply::Servers { servers, warning })
    }

    /// Asks OpenSSH itself, so every rule in the config means what it means
    /// in a terminal.
    async fn query(&self, name: &str) -> Result<Vec<(String, String)>, String> {
        let mut command = Command::new("ssh");
        if let Some(config) = &self.config {
            command.arg("-F").arg(config);
        }
        command
            .args(["-G", "--", name])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(10), command.output())
            .await
            .map_err(|_| "ssh took too long to answer".to_owned())?
            .map_err(|e| format!("could not run ssh: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect())
    }

    async fn resolve(&self, name: &str) -> Result<Server, String> {
        let settings = self.query(name).await?;
        let mut server = describe(name, &settings);
        let jump = get(&settings, "proxyjump")
            .filter(|j| *j != "none")
            .unwrap_or_default();
        for hop in parse_hops(jump)? {
            // A jump host may be an alias with settings of its own.
            let settings = self.query(&hop.host).await?;
            let known = describe(&hop.host, &settings);
            if get(&settings, "proxyjump").is_some_and(|j| j != "none") {
                server.unsupported = Some(format!("{} needs a jump host of its own", hop.host));
            }
            if known.unsupported.is_some() {
                server.unsupported = known.unsupported;
            }
            server.hops.push(Hop {
                port: if hop.port == 22 { known.port } else { hop.port },
                user: hop.user.or(Some(known.user)),
                key: match known.method {
                    Method::Key(path) => Some(path),
                    _ => None,
                },
                host: known.host,
            });
        }
        Ok(server)
    }
}

fn get<'a>(settings: &'a [(String, String)], key: &str) -> Option<&'a str> {
    settings
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn describe(name: &str, settings: &[(String, String)]) -> Server {
    let keys: Vec<&str> = settings
        .iter()
        .filter(|(k, _)| k == "identityfile")
        .map(|(_, v)| v.as_str())
        .collect();
    // Without an IdentityFile rule, ssh lists its built-in guesses.
    let chosen = (keys.len() == 1 || !keys.iter().all(|k| k.starts_with("~/.ssh/id_")))
        .then(|| keys.into_iter().find(|k| exists(k)))
        .flatten();
    Server {
        name: name.to_owned(),
        host: get(settings, "hostname").unwrap_or(name).to_owned(),
        port: get(settings, "port")
            .and_then(|p| p.parse().ok())
            .unwrap_or(22),
        user: get(settings, "user").unwrap_or("root").to_owned(),
        method: chosen.map_or(Method::Agent, |k| Method::Key(k.to_owned())),
        hops: Vec::new(),
        from_config: true,
        unsupported: get(settings, "proxycommand")
            .filter(|c| *c != "none")
            .map(|_| "It uses ProxyCommand, which is not supported".to_owned()),
    }
}

fn exists(path: &str) -> bool {
    match path.strip_prefix("~/") {
        Some(rest) => home().join(rest).exists(),
        None => Path::new(path).exists(),
    }
}

/// Collects the literal names on `Host` lines, following `Include`.
fn aliases(file: &Path, depth: u8, names: &mut Vec<String>) {
    let Ok(text) = std::fs::read_to_string(file) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        let Some((key, rest)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let values = rest
            .split_whitespace()
            .map(|v| v.trim_matches(['"', '=']))
            .take_while(|v| !v.starts_with('#'))
            .filter(|v| !v.is_empty());
        match key.to_ascii_lowercase().as_str() {
            "host" => names.extend(
                values
                    .filter(|v| !v.contains(['*', '?', '!']) && !v.starts_with('-'))
                    .map(str::to_owned),
            ),
            "include" if depth < 8 => {
                for value in values {
                    let pattern = match value.strip_prefix("~/") {
                        Some(rest) => home().join(rest),
                        // Relative includes start from ~/.ssh, as in OpenSSH.
                        None => home().join(".ssh").join(value),
                    };
                    for path in glob::glob(&pattern.to_string_lossy())
                        .into_iter()
                        .flatten()
                        .flatten()
                    {
                        aliases(&path, depth + 1, names);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cssh-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn list(store: &Store) -> Vec<Server> {
        match store.list().await {
            Ok(Reply::Servers {
                servers,
                warning: None,
            }) => servers,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn reads_ssh_config_through_openssh() {
        let dir = scratch("config");
        let (config, extra, key) = (dir.join("config"), dir.join("extra.conf"), dir.join("key"));
        std::fs::write(&key, "").unwrap();
        std::fs::write(&extra, "Host included\n  HostName 10.0.0.9\n").unwrap();
        std::fs::write(
            &config,
            format!(
                "Include {}\nHost web db # note\n  HostName 10.0.0.%h\n  ProxyJump gate,me@other:2200\n\
                 Host gate\n  HostName gate.example\n  Port 2222\n  IdentityFile {}\n\
                 Host odd\n  ProxyCommand nc %h %p\nHost *.internal !x\n  User nobody\nHost *\n  User deploy\n",
                extra.display(),
                key.display()
            ),
        )
        .unwrap();
        let servers = list(&Store::new(Some(dir.join("servers.json")), Some(config))).await;
        let names: Vec<_> = servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["included", "web", "db", "gate", "odd"]);
        let web = &servers[1];
        assert_eq!(
            (web.host.as_str(), web.user.as_str(), web.port),
            ("10.0.0.web", "deploy", 22)
        );
        assert_eq!(web.method, Method::Agent);
        let gate = Hop {
            host: "gate.example".into(),
            port: 2222,
            user: Some("deploy".into()),
            key: Some(key.display().to_string()),
        };
        assert_eq!(web.hops[0], gate);
        assert_eq!(
            (web.hops[1].user.as_deref(), web.hops[1].port),
            (Some("me"), 2200)
        );
        assert!(servers[4].unsupported.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn saves_replaces_and_forgets() {
        let dir = scratch("store");
        let file = dir.join("deep/servers.json");
        let store = Store::new(Some(file.clone()), Some(dir.join("none")));
        let server = |name: &str, port| Server {
            name: name.into(),
            port,
            ..Server::default()
        };
        store.save(server("b", 1)).await.unwrap();
        store.save(server("A", 2)).await.unwrap();
        store.save(server("b", 3)).await.unwrap();
        let found: Vec<_> = list(&store)
            .await
            .into_iter()
            .map(|s| (s.name, s.port))
            .collect();
        assert_eq!(found, [("A".to_owned(), 2), ("b".to_owned(), 3)]);
        store.forget("A").await.unwrap();
        assert_eq!(list(&store).await.len(), 1);
        // A damaged file is reported, never silently replaced.
        std::fs::write(&file, "{").unwrap();
        assert!(store.save(server("c", 1)).await.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
