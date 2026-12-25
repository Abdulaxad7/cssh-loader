//! What the desktop's windows do on the server: files, processes, services.

use std::{collections::HashSet, time::Duration};

use cssh_protocol::{
    Details, Disk, Entry, Failure, MAX_EDIT_BYTES, Port, Process, Reply, Service, ServiceAction,
    Stats, User,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::ssh::{Conn, Output, fail, quote};

/// Large folders can take a long time to copy.
pub const PASTE_LIMIT: Duration = Duration::from_secs(6 * 60 * 60);

pub type Res = Result<Reply, Failure>;

pub fn checked(out: Output) -> Result<String, Failure> {
    if out.code == 0 {
        return Ok(out.stdout);
    }
    let detail = if out.stderr.trim().is_empty() {
        &out.stdout
    } else {
        &out.stderr
    };
    Err(fail(match detail.trim() {
        "" => format!("The command failed with status {}", out.code),
        text => text.to_owned(),
    }))
}

pub async fn describe(conn: &Conn) -> Result<(String, String), Failure> {
    let out = conn
        .exec("uname -n; (. /etc/os-release 2>/dev/null && echo \"$PRETTY_NAME\") || uname -sr")
        .await?;
    let text = checked(out)?;
    let mut lines = text.lines();
    let hostname = lines.next().unwrap_or("server").to_owned();
    Ok((
        hostname,
        lines.next().unwrap_or("Unknown system").to_owned(),
    ))
}

pub async fn list_dir(conn: &Conn, path: &str) -> Res {
    let path = conn
        .sftp
        .canonicalize(path)
        .await
        .map_err(fail)?
        .to_string();
    let mut entries = Vec::new();
    for item in conn.sftp.read_dir(path.as_str()).await.map_err(fail)? {
        let meta = item.metadata();
        let name = item.file_name().to_string();
        let is_link = meta.is_symlink();
        // Follow links so that a link to a folder opens as a folder.
        let is_dir = meta.is_dir()
            || is_link
                && conn
                    .sftp
                    .metadata(item.path())
                    .await
                    .is_ok_and(|m| m.is_dir());
        entries.push(Entry {
            name,
            is_dir,
            is_link,
            size: meta.size.unwrap_or(0),
            mtime: meta.mtime,
            mode: meta.permissions.unwrap_or(0) & 0o7777,
        });
    }
    entries.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
    Ok(Reply::Dir { path, entries })
}

pub async fn read_file(conn: &Conn, path: &str) -> Res {
    let meta = conn.sftp.metadata(path).await.map_err(fail)?;
    if !meta.file_type().is_file() {
        return Err(fail("Only regular files can be edited"));
    }
    let mut bytes = Vec::new();
    let file = conn.sftp.open(path).await.map_err(fail)?;
    file.take(MAX_EDIT_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(fail)?;
    if bytes.len() as u64 > MAX_EDIT_BYTES {
        return Err(fail(
            "This file is too large to edit here. Download it instead",
        ));
    }
    // Refuse rather than convert: saving a lossy copy would corrupt the file.
    let content = String::from_utf8(bytes)
        .map_err(|_| fail("This is not a UTF-8 text file. Download it instead"))?;
    Ok(Reply::File {
        content,
        mtime: meta.mtime,
    })
}

pub async fn write_file(conn: &Conn, path: &str, content: &str, expected: Option<u32>) -> Res {
    if let Some(expected) = expected {
        let current = conn.sftp.metadata(path).await.map_err(fail)?.mtime;
        if current != Some(expected) {
            return Err(Failure::Conflict);
        }
    }
    // Written in place to keep the owner, mode and any symlink intact.
    let mut file = conn.sftp.create(path).await.map_err(fail)?;
    file.write_all(content.as_bytes()).await.map_err(fail)?;
    file.shutdown().await.map_err(fail)?;
    let mtime = conn.sftp.metadata(path).await.map_err(fail)?.mtime;
    Ok(Reply::Saved { mtime })
}

pub async fn delete(conn: &Conn, path: &str) -> Res {
    if !path.starts_with('/') || path.split('/').all(|part| matches!(part, "" | "." | "..")) {
        return Err(fail("Refusing to delete this path"));
    }
    // Does not follow links, so deleting a link never empties its target.
    if conn
        .sftp
        .symlink_metadata(path)
        .await
        .map_err(fail)?
        .is_dir()
    {
        checked(conn.exec(&format!("rm -rf -- {}", quote(path))).await?)?;
    } else {
        conn.sftp.remove_file(path).await.map_err(fail)?;
    }
    Ok(Reply::Done)
}

/// `report (copy).txt`, then `report (copy 2).txt`.
pub fn copy_name(name: &str, is_dir: bool, attempt: u32) -> String {
    let dot = match name.rfind('.') {
        Some(dot) if dot > 0 && !is_dir => dot,
        _ => name.len(),
    };
    // Keeps double endings such as .tar.gz together.
    let dot = name[..dot]
        .strip_suffix(".tar")
        .filter(|stem| !stem.is_empty())
        .map_or(dot, str::len);
    let (stem, ending) = name.split_at(dot);
    match attempt {
        1 => format!("{stem} (copy){ending}"),
        n => format!("{stem} (copy {n}){ending}"),
    }
}

pub async fn paste(conn: &Conn, paths: &[String], to: &str, cut: bool, keep_both: bool) -> Res {
    let to = conn.sftp.canonicalize(to).await.map_err(fail)?.to_string();
    let mut taken: HashSet<String> = conn
        .sftp
        .read_dir(to.as_str())
        .await
        .map_err(fail)?
        .map(|e| e.file_name().to_string())
        .collect();
    let base = to.trim_end_matches('/');
    let (mut jobs, mut clashes) = (Vec::new(), Vec::new());
    for path in paths {
        let Some((folder, name)) = path
            .rsplit_once('/')
            .filter(|(_, n)| !matches!(*n, "" | "." | ".."))
        else {
            return Err(fail("This item cannot be copied or moved"));
        };
        let here = folder == base;
        if here && cut {
            continue; // Already where it should go.
        }
        let is_dir = conn
            .sftp
            .symlink_metadata(path.as_str())
            .await
            .map_err(fail)?
            .is_dir();
        if is_dir && (to == *path || to.starts_with(&format!("{path}/"))) {
            return Err(fail(format!(
                "\u{201c}{name}\u{201d} cannot be placed inside itself"
            )));
        }
        let mut target = name.to_owned();
        if taken.contains(name) {
            // Pasting next to the original plainly asks for a duplicate.
            if !keep_both && !here {
                clashes.push(name.to_owned());
                continue;
            }
            target = (1..)
                .map(|n| copy_name(name, is_dir, n))
                .find(|n| !taken.contains(n))
                .unwrap();
        }
        taken.insert(target.clone());
        jobs.push((path, format!("{base}/{target}")));
    }
    if !clashes.is_empty() {
        return Err(Failure::Exists(clashes));
    }
    let command = if cut { "mv" } else { "cp -a" };
    for (from, target) in jobs {
        // Checked again right before, in case the name was taken meanwhile.
        let script = format!(
            "if [ -e {t} ] || [ -L {t} ]; then echo {t} already exists >&2; exit 1; fi; {command} -- {} {t}",
            quote(from),
            t = quote(&target)
        );
        checked(conn.exec_within(PASTE_LIMIT, &script).await?)?;
    }
    Ok(Reply::Done)
}

pub async fn stats(conn: &Conn) -> Res {
    let out = conn
        .exec(
            "head -n1 /proc/stat; grep -E '^Mem(Total|Available):' /proc/meminfo; \
             echo \"load $(cat /proc/loadavg)\"; echo \"up $(cat /proc/uptime)\"; \
             echo \"disk $(df -Pk / | tail -n1)\"",
        )
        .await?;
    Ok(Reply::Stats(parse_stats(&checked(out)?)))
}

fn parse_stats(text: &str) -> Stats {
    let mut s = Stats::default();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        match f.first().copied() {
            Some("cpu") => {
                // user nice system idle iowait irq softirq steal
                s.cpu_total = (1..=8).map(num).sum();
                s.cpu_busy = s.cpu_total - num(4) - num(5);
            }
            Some("MemTotal:") => s.mem_total_kb = num(1),
            Some("MemAvailable:") => s.mem_available_kb = num(1),
            Some("load") => s.load1 = f.get(1).and_then(|v| v.parse().ok()).unwrap_or(0.0),
            Some("up") => {
                s.uptime_secs = f.get(1).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) as u64
            }
            Some("disk") => (s.disk_total_kb, s.disk_used_kb) = (num(2), num(3)),
            _ => {}
        }
    }
    s
}

pub async fn processes(conn: &Conn) -> Res {
    // The second form is for BusyBox, whose ps knows neither -e nor "pid=".
    let out = conn
        .exec("ps -eo pid=,user=,rss=,args= 2>/dev/null || ps -o pid,user,rss,args")
        .await?;
    Ok(Reply::Processes(parse_processes(&checked(out)?)))
}

pub async fn details(conn: &Conn) -> Res {
    // Every line starts with its topic. A missing tool only leaves a gap.
    let out = conn
        .exec(
            "exec 2>/dev/null; echo \"kernel $(uname -sr)\"; echo \"arch $(uname -m)\"; \
             echo \"cpu $(sed -n 's/^model name[^:]*: *//p' /proc/cpuinfo | head -n1)\"; \
             echo \"cores $(grep -c ^processor /proc/cpuinfo)\"; \
             echo \"mem $(sed -n 's/^MemTotal: *//p' /proc/meminfo)\"; \
             echo \"time $(date '+%Y-%m-%d %H:%M:%S %Z')\"; \
             echo \"zone $(cat /etc/timezone || readlink /etc/localtime | sed 's|.*zoneinfo/||')\"; \
             echo \"gateway $(ip route show default | sed -n 's/^default via \\([^ ]*\\).*/\\1/p' | head -n1)\"; \
             sed -n 's/^nameserver */dns /p' /etc/resolv.conf; \
             ip -o addr show | sed 's/^/addr /'; \
             df -Pk | sed '1d;s/^/disk /'; \
             sed 's/^/user /' /etc/passwd; exit 0",
        )
        .await?;
    Ok(Reply::Details(Box::new(parse_details(&checked(out)?))))
}

fn parse_details(text: &str) -> Details {
    let mut d = Details::default();
    for line in text.lines() {
        let Some((topic, rest)) = line.split_once(' ') else {
            continue;
        };
        let rest = rest.trim();
        let f: Vec<&str> = rest.split_whitespace().collect();
        match topic {
            "kernel" => d.kernel = rest.into(),
            "arch" => d.arch = rest.into(),
            "cpu" => d.cpu = rest.into(),
            "cores" => d.cores = rest.parse().unwrap_or(0),
            "mem" => d.mem_total_kb = f.first().and_then(|v| v.parse().ok()).unwrap_or(0),
            "time" => d.time = rest.into(),
            "zone" => d.timezone = rest.into(),
            "gateway" => d.gateway = rest.into(),
            "dns" => d.dns.push(rest.into()),
            // "2: eth0    inet 10.0.0.5/24 ..."
            "addr" if f.len() > 3 && f[2].starts_with("inet") && f[1] != "lo" => {
                d.addresses.push((f[1].into(), f[3].into()));
            }
            // Real disks, not the many in-memory and per-container ones.
            "disk" if f.len() >= 6 && (f[0].starts_with("/dev/") || f[5] == "/") => {
                let mount = f[5..].join(" ");
                if !d.disks.iter().any(|x| x.device == f[0]) {
                    let num = |i: usize| f[i].parse().unwrap_or(0);
                    d.disks.push(Disk {
                        device: f[0].into(),
                        mount,
                        total_kb: num(1),
                        used_kb: num(2),
                    });
                }
            }
            "user" => {
                let p: Vec<&str> = rest.split(':').collect();
                let uid = p.get(2).and_then(|u| u.parse::<u32>().ok());
                if p.len() >= 7 && uid.is_some_and(|u| u == 0 || (1000..65534).contains(&u)) {
                    d.users.push(User {
                        name: p[0].into(),
                        home: p[5].into(),
                        shell: p[6].into(),
                    });
                }
            }
            _ => {}
        }
    }
    d
}

pub async fn ports(conn: &Conn) -> Res {
    let out = conn
        .exec("cat /proc/net/tcp /proc/net/tcp6 2>/dev/null; exit 0")
        .await?;
    Ok(Reply::Ports(parse_ports(&checked(out)?)))
}

/// Reads the kernel's own table, so it works without `ss` or `netstat`.
fn parse_ports(text: &str) -> Vec<Port> {
    let mut found: Vec<Port> = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        // 0A means listening.
        if f.len() < 4 || f[3] != "0A" {
            continue;
        }
        let Some((address, port)) = f[1].split_once(':') else {
            continue;
        };
        let Ok(port) = u16::from_str_radix(port, 16) else {
            continue;
        };
        let host = match (address.len(), u32::from_str_radix(address, 16)) {
            // The kernel prints the address in the machine's byte order.
            (8, Ok(raw)) => match raw.to_le_bytes() {
                [0, 0, 0, 0] | [127, 0, 0, 1] => "localhost".to_owned(),
                [a, b, c, d] => format!("{a}.{b}.{c}.{d}"),
            },
            _ => "localhost".to_owned(),
        };
        match found.iter_mut().find(|p| p.port == port) {
            Some(known) if host == "localhost" => known.host = host,
            Some(_) => {}
            None => found.push(Port { port, host }),
        }
    }
    found.sort();
    found
}

fn parse_processes(text: &str) -> Vec<Process> {
    let mut list: Vec<Process> = text
        .lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
            let (user, rest) = rest.trim_start().split_once(char::is_whitespace)?;
            let (rss, command) = rest.trim_start().split_once(char::is_whitespace)?;
            Some(Process {
                pid: pid.parse().ok()?,
                user: user.to_owned(),
                rss_kb: parse_kb(rss)?,
                command: command.trim().to_owned(),
            })
        })
        .collect();
    list.sort_by_key(|p| std::cmp::Reverse(p.rss_kb));
    list
}

/// BusyBox abbreviates large sizes, as in `12m` or `1.2g`.
fn parse_kb(text: &str) -> Option<u64> {
    let (number, scale) = match text.as_bytes().last()? {
        b'm' => (&text[..text.len() - 1], 1024.0),
        b'g' => (&text[..text.len() - 1], 1024.0 * 1024.0),
        _ => (text, 1.0),
    };
    Some((number.parse::<f64>().ok()? * scale) as u64)
}

pub async fn kill(conn: &Conn, pid: u32, force: bool) -> Res {
    if pid <= 1 {
        return Err(fail("Refusing to signal this process"));
    }
    let signal = if force { "KILL" } else { "TERM" };
    checked(conn.exec(&format!("kill -{signal} {pid}")).await?)?;
    Ok(Reply::Done)
}

pub async fn services(conn: &Conn) -> Res {
    let out = conn
        .exec(
            "command -v systemctl >/dev/null || { echo 'This server does not use systemd' >&2; exit 1; }; \
             systemctl list-units --type=service --all --no-legend --no-pager --plain",
        )
        .await?;
    Ok(Reply::Services(parse_services(&checked(out)?)))
}

/// Starting one of these takes the server offline for recovery.
const RECOVERY: [&str; 2] = ["emergency.service", "rescue.service"];

fn parse_services(text: &str) -> Vec<Service> {
    text.lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let name = f.next()?.to_owned();
            // Units that others merely mention, but that are not installed.
            if f.next()? == "not-found" || RECOVERY.contains(&name.as_str()) {
                return None;
            }
            Some(Service {
                name,
                active: f.next()?.to_owned(),
                sub: f.next()?.to_owned(),
                description: f.collect::<Vec<_>>().join(" "),
            })
        })
        .collect()
}

pub async fn service(conn: &Conn, name: &str, action: ServiceAction) -> Res {
    if RECOVERY.contains(&name) {
        return Err(fail("This would take the server offline"));
    }
    let verb = match action {
        ServiceAction::Start => "start",
        ServiceAction::Stop => "stop",
        ServiceAction::Restart => "restart",
    };
    let script = format!(
        "[ \"$(id -u)\" = 0 ] && s= || s='sudo -n'; $s systemctl {verb} -- {}",
        quote(name)
    );
    checked(conn.exec(&script).await?)?;
    Ok(Reply::Done)
}

pub async fn service_logs(conn: &Conn, name: &str) -> Res {
    let script = format!(
        "journalctl --unit={} -n 300 --no-pager -o short-iso",
        quote(name)
    );
    Ok(Reply::Logs(checked(conn.exec(&script).await?)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_names() {
        assert_eq!(copy_name("a.txt", false, 1), "a (copy).txt");
        assert_eq!(copy_name("a.tar.gz", false, 2), "a (copy 2).tar.gz");
        assert_eq!(copy_name(".env", false, 1), ".env (copy)");
        assert_eq!(copy_name("site.com", true, 1), "site.com (copy)");
    }

    #[test]
    fn stats() {
        let s = parse_stats(
            "cpu  100 0 50 800 50 0 0 0 7 0\nMemTotal: 2000 kB\nMemAvailable: 500 kB\n\
             load 0.42 0.1 0.1 1/99 1234\nup 3661.55 100.0\ndisk /dev/sda1 1000 400 600 40% /\n",
        );
        assert_eq!((s.cpu_busy, s.cpu_total), (150, 1000));
        assert_eq!((s.mem_total_kb, s.mem_available_kb), (2000, 500));
        assert_eq!((s.disk_total_kb, s.disk_used_kb), (1000, 400));
        assert_eq!((s.load1, s.uptime_secs), (0.42, 3661));
    }

    #[test]
    fn processes_from_procps_and_busybox() {
        let p =
            parse_processes("    1 root  1200 /sbin/init splash\n  42 www  9000 nginx: worker\n");
        assert_eq!((p[0].pid, p[0].command.as_str()), (42, "nginx: worker"));
        let p = parse_processes(
            "PID   USER     RSS  COMMAND\n    1 root     1.5m sshd: /usr/sbin/sshd\n",
        );
        assert_eq!((p.len(), p[0].rss_kb), (1, 1536));
    }

    #[test]
    fn services() {
        let s = parse_services(
            "ssh.service loaded active running OpenBSD Secure Shell server\n\
             connman.service not-found inactive dead connman.service\n\
             rescue.service loaded inactive dead Rescue Shell\n",
        );
        assert_eq!(s.len(), 1);
        assert_eq!(
            (s[0].name.as_str(), s[0].sub.as_str()),
            ("ssh.service", "running")
        );
        assert_eq!(s[0].description, "OpenBSD Secure Shell server");
    }

    #[test]
    fn details_skip_noise() {
        let d = parse_details(
            "cpu \ncores 4\nmem 2048 kB\nzone Asia/Tashkent\ndns 1.1.1.1\n\
             addr 1: lo    inet 127.0.0.1/8 scope host lo\n\
             addr 2: eth0    inet 10.0.0.5/24 brd 10.0.0.255 scope global eth0\n\
             disk overlay 100 40 60 40% /\ndisk tmpfs 5 0 5 0% /run\n\
             disk /dev/sdb1 9 1 8 1% /mnt/my data\ndisk /dev/sdb1 9 1 8 1% /other\n\
             user root:x:0:0:root:/root:/bin/bash\nuser daemon:x:1:1::/:/bin/false\n\
             user nobody:x:65534:65534::/:/bin/false\nuser ann:x:1000:1000:Ann:/home/ann:/bin/sh\n",
        );
        assert_eq!((d.cpu.as_str(), d.cores, d.mem_total_kb), ("", 4, 2048));
        assert_eq!(d.addresses, [("eth0".to_owned(), "10.0.0.5/24".to_owned())]);
        let mounts: Vec<_> = d.disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/mnt/my data"]);
        assert_eq!(
            d.users.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(),
            ["root", "ann"]
        );
    }

    #[test]
    fn listening_ports() {
        let ports = parse_ports(
            "  sl  local_address rem_address   st\n\
             0: 0100007F:1F90 00000000:0000 0A\n\
             1: 050011AC:0050 00000000:0000 0A\n\
             2: 0100007F:0016 0100007F:9999 01\n\
             3: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A\n",
        );
        let seen: Vec<_> = ports.iter().map(|p| (p.port, p.host.as_str())).collect();
        assert_eq!(seen, [(80, "172.17.0.5"), (8080, "localhost")]);
    }
}
