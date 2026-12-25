//! Search, archives, properties and disk usage.

use std::time::Duration;

use cssh_protocol::{Entry, Failure, Properties, Reply, Usage};
use russh_sftp::protocol::FileAttributes;

use crate::{
    remote::{PASTE_LIMIT, Res, checked, copy_name},
    ssh::{Conn, fail, quote},
};

const MAX_FOUND: usize = 500;
const USAGE_LIMIT: Duration = Duration::from_secs(10 * 60);

/// Makes text stand for itself in a shell pattern.
fn literal(text: &str) -> String {
    text.chars().fold(String::new(), |mut out, c| {
        if "*?[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
        out
    })
}

pub async fn search(conn: &Conn, path: &str, text: &str) -> Res {
    let pattern = quote(&format!("*{}*", literal(text)));
    // One disk only, and never long enough to burden the server.
    let script = format!(
        "cd -- {} && timeout 20 find . -xdev -mindepth 1 -iname {pattern} -exec stat -c '%f|%s|%Y|%n' {{}} + 2>/dev/null \
         | head -n {}; exit 0",
        quote(path),
        MAX_FOUND + 1
    );
    let mut entries = parse_found(&checked(conn.exec(&script).await?)?);
    let more = entries.len() > MAX_FOUND;
    entries.truncate(MAX_FOUND);
    Ok(Reply::Found { entries, more })
}

fn parse_found(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let mut f = line.splitn(4, '|');
            let mode = u32::from_str_radix(f.next()?, 16).ok()?;
            let (size, mtime) = (f.next()?.parse().ok()?, f.next()?.parse().ok());
            let name = f.next()?.strip_prefix("./")?.to_owned();
            let kind = mode & 0o170000;
            Some(Entry {
                name,
                is_dir: kind == 0o040000,
                is_link: kind == 0o120000,
                size,
                mtime,
                mode: mode & 0o7777,
            })
        })
        .collect()
}

fn single(name: &str) -> Result<(), Failure> {
    if matches!(name, "" | "." | "..")
        || name.starts_with('/')
        || name.split('/').any(|p| p == "..")
    {
        return Err(fail("This name cannot be used"));
    }
    Ok(())
}

pub async fn compress(conn: &Conn, folder: &str, names: &[String], archive: &str) -> Res {
    single(archive)?;
    names.iter().try_for_each(|n| single(n))?;
    if names.is_empty() || archive.contains('/') {
        return Err(fail("Nothing to compress"));
    }
    let target = format!("{}/{archive}", folder.trim_end_matches('/'));
    // "./" keeps names that start with a dash from being read as options.
    let items: Vec<_> = names.iter().map(|n| quote(&format!("./{n}"))).collect();
    let script = format!(
        "cd -- {} || exit 1; t={}; if [ -e \"$t\" ] || [ -L \"$t\" ]; then echo 'This name is already taken' >&2; exit 1; fi; \
         tar -czf \"$t\" {} || {{ rm -f \"$t\"; exit 1; }}",
        quote(folder),
        quote(&format!("./{archive}")),
        items.join(" ")
    );
    checked(conn.exec_within(PASTE_LIMIT, &script).await?)?;
    Ok(Reply::Made { path: target })
}

/// The name without its ending, and the command that unpacks `$a` into `$t`.
fn unpacker(name: &str) -> Option<(&str, &'static str)> {
    const KINDS: [(&str, &str); 10] = [
        (".tar.gz", "tar -xzf \"$a\" -C \"$t\""),
        (".tgz", "tar -xzf \"$a\" -C \"$t\""),
        (".tar.bz2", "tar -xjf \"$a\" -C \"$t\""),
        (".tar.xz", "tar -xJf \"$a\" -C \"$t\""),
        (".tar.zst", "tar --zstd -xf \"$a\" -C \"$t\""),
        (".tar", "tar -xf \"$a\" -C \"$t\""),
        (".zip", "unzip -q \"$a\" -d \"$t\""),
        (".jar", "unzip -q \"$a\" -d \"$t\""),
        (".gz", "gzip -dc < \"$a\" > \"$t/$n\""),
        (".xz", "xz -dc < \"$a\" > \"$t/$n\""),
    ];
    let lower = name.to_ascii_lowercase();
    KINDS.iter().find_map(|(end, command)| {
        let stem = lower.strip_suffix(end).filter(|s| !s.is_empty())?;
        Some((&name[..stem.len()], *command))
    })
}

pub async fn extract(conn: &Conn, path: &str) -> Res {
    let (folder, name) = path
        .rsplit_once('/')
        .ok_or_else(|| fail("This cannot be extracted"))?;
    let (stem, command) =
        unpacker(name).ok_or_else(|| fail("This kind of archive is not supported"))?;
    let mut attempt = 0;
    let target = loop {
        let title = if attempt == 0 {
            stem.to_owned()
        } else {
            copy_name(stem, true, attempt)
        };
        let target = format!("{folder}/{title}");
        if conn.sftp.symlink_metadata(target.as_str()).await.is_err() {
            break target;
        }
        attempt += 1;
    };
    // Always a fresh folder, so nothing existing is ever overwritten.
    let script = format!(
        "a={}; t={}; n={}; mkdir -- \"$t\" || exit 1; {command} || {{ rm -rf -- \"$t\"; exit 1; }}",
        quote(path),
        quote(&target),
        quote(stem)
    );
    checked(conn.exec_within(PASTE_LIMIT, &script).await?)?;
    Ok(Reply::Made { path: target })
}

pub async fn properties(conn: &Conn, path: &str) -> Res {
    let script = format!(
        "p={}; stat -c '%f|%s|%Y|%U|%G' -- \"$p\" || exit 1; du -skx -- \"$p\" 2>/dev/null | head -n1 | cut -f1; \
         echo \"to $(readlink -- \"$p\")\"",
        quote(path)
    );
    let text = checked(conn.exec_within(USAGE_LIMIT, &script).await?)?;
    parse_properties(&text)
        .map(Reply::Properties)
        .ok_or_else(|| fail("The server gave an unexpected answer"))
}

fn parse_properties(text: &str) -> Option<Properties> {
    let mut lines = text.lines();
    let f: Vec<&str> = lines.next()?.split('|').collect();
    let mode = u32::from_str_radix(f.first()?, 16).ok()?;
    let rest: Vec<&str> = lines.collect();
    Some(Properties {
        mode: mode & 0o7777,
        is_dir: mode & 0o170000 == 0o040000,
        size: f.get(1)?.parse().ok()?,
        mtime: f.get(2)?.parse().ok(),
        owner: (*f.get(3)?).into(),
        group: (*f.get(4)?).into(),
        used_kb: rest.first().and_then(|l| l.parse().ok()).unwrap_or(0),
        target: rest
            .iter()
            .find_map(|l| l.strip_prefix("to "))
            .unwrap_or("")
            .into(),
    })
}

pub async fn set_mode(conn: &Conn, path: &str, mode: u32) -> Res {
    let mut attributes = FileAttributes::empty();
    attributes.permissions = Some(mode & 0o7777);
    conn.sftp
        .set_metadata(path, attributes)
        .await
        .map_err(fail)?;
    Ok(Reply::Done)
}

pub async fn usage(conn: &Conn, path: &str) -> Res {
    // du reports what it could read even when some folders are closed to us.
    let script = format!(
        "cd -- {} || exit 1; for f in * .[!.]* ..?*; do [ -e \"$f\" ] || [ -L \"$f\" ] || continue; \
         k=$(du -skx -- \"./$f\" 2>/dev/null | cut -f1); \
         if [ -d \"$f\" ] && [ ! -L \"$f\" ]; then d=d; else d=f; fi; printf '%s %s %s\\0' \"${{k:-0}}\" $d \"$f\"; done",
        quote(path)
    );
    Ok(Reply::Usage(parse_usage(&checked(
        conn.exec_within(USAGE_LIMIT, &script).await?,
    )?)))
}

fn parse_usage(text: &str) -> Vec<Usage> {
    let mut items: Vec<Usage> = text
        .split('\0')
        .filter_map(|item| {
            let mut f = item.splitn(3, ' ');
            Some(Usage {
                kb: f.next()?.parse().ok()?,
                is_dir: f.next()? == "d",
                name: f.next()?.into(),
            })
        })
        .collect();
    items.sort_by(|a, b| b.kb.cmp(&a.kb).then_with(|| a.name.cmp(&b.name)));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archives() {
        assert_eq!(unpacker("My Site.TAR.GZ").unwrap().0, "My Site");
        assert_eq!(unpacker("dump.sql.gz").unwrap().0, "dump.sql");
        assert!(unpacker("notes.txt").is_none() && unpacker(".zip").is_none());
    }

    #[test]
    fn found_entries() {
        let found = parse_found("41ed|4096|10|./a|b\n81a4|5|11|./a/x\na1ff|1|12|./l\njunk\n");
        assert_eq!(found.len(), 3);
        assert_eq!(
            (found[0].name.as_str(), found[0].is_dir, found[0].mode),
            ("a|b", true, 0o755)
        );
        assert!(found[2].is_link);
        assert_eq!(literal("a*[b]\\"), "a\\*\\[b\\]\\\\");
    }

    #[test]
    fn usage_is_sorted() {
        let items = parse_usage("4 f a b\x00120 d big\0");
        assert_eq!(
            (
                items[0].name.as_str(),
                items[0].is_dir,
                items[1].name.as_str()
            ),
            ("big", true, "a b")
        );
    }
}
