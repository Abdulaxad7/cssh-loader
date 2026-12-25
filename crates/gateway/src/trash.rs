//! The Trash, laid out as Linux desktops do (freedesktop.org Trash 1.0).

use cssh_protocol::{Failure, Reply, Trashed};

use crate::{
    remote::{PASTE_LIMIT, Res, checked},
    ssh::{Conn, fail, quote},
};

/// Sets `$T` to the real path of the Trash, creating it if needed.
const OPEN: &str = r#"umask 077; T="${XDG_DATA_HOME:-$HOME/.local/share}/Trash"
mkdir -p "$T/files" "$T/info" || exit 1
T=$(cd "$T" && pwd -P) || exit 1
"#;
const OTHER_DISK: u32 = 75;
const TAKEN: u32 = 76;

fn encode(path: &str) -> String {
    path.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
        out
    })
}

fn decode(text: &str) -> String {
    let (bytes, mut out, mut i) = (text.as_bytes(), Vec::new(), 0);
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(b) if bytes[i] == b'%' => {
                out.push(b);
                i += 3;
            }
            _ => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn plain(name: &str) -> Result<&str, Failure> {
    if matches!(name, "" | "." | "..") || name.contains('/') {
        return Err(fail("This is not an item in the Trash"));
    }
    Ok(name)
}

pub async fn put(conn: &Conn, path: &str) -> Res {
    let path = path.trim_end_matches('/');
    let Some((_, name)) = path
        .rsplit_once('/')
        .filter(|(_, n)| !matches!(*n, "" | "." | ".."))
    else {
        return Err(fail("Refusing to delete this path"));
    };
    // The info file is made first and must be new: that claims the name.
    let script = format!(
        r#"{OPEN}p={path}; n={name}; i=1
[ -e "$p" ] || [ -L "$p" ] || {{ echo "$p no longer exists" >&2; exit 1; }}
case "$p/" in "$T"/*) echo 'This is already in the Trash' >&2; exit 1;; esac
case "$T/" in "$p"/*) echo 'The Trash itself is inside this folder' >&2; exit 1;; esac
[ "$(stat -c %d -- "$(dirname -- "$p")")" = "$(stat -c %d -- "$T/files")" ] || exit {OTHER_DISK}
while [ -e "$T/files/$n" ] || [ -L "$T/files/$n" ] || ! (set -C; : > "$T/info/$n.trashinfo") 2>/dev/null; do
  i=$((i+1)); [ $i -lt 1000 ] || {{ echo 'Could not write to the Trash. Is the disk full?' >&2; exit 1; }}
  n={name}.$i
done
printf '[Trash Info]\nPath=%s\nDeletionDate=%s\n' {encoded} "$(date +%Y-%m-%dT%H:%M:%S)" > "$T/info/$n.trashinfo" \
  && mv -- "$p" "$T/files/$n" || {{ rm -f -- "$T/info/$n.trashinfo"; exit 1; }}
printf %s "$n""#,
        path = quote(path),
        name = quote(name),
        encoded = quote(&encode(path)),
    );
    let out = conn.exec(&script).await?;
    if out.code == OTHER_DISK {
        return Err(Failure::NoTrash);
    }
    Ok(Reply::Trashed {
        name: checked(out)?,
    })
}

pub async fn list(conn: &Conn) -> Res {
    let script = format!(
        r#"{OPEN}cd "$T/info" || exit 1
for f in * .[!.]*; do
  case "$f" in *.trashinfo) ;; *) continue;; esac
  n=${{f%.trashinfo}}; p="$T/files/$n"
  [ -e "$p" ] || [ -L "$p" ] || continue
  if [ -d "$p" ] && [ ! -L "$p" ]; then d=d; else d=f; fi
  printf '%s\0%s\0%s\0%s\0%s\0' "$n" "$(sed -n 's/^Path=//p' "./$f" | head -n1)" \
    "$(date -d "$(sed -n 's/^DeletionDate=//p' "./$f" | head -n1 | tr T ' ')" +%s 2>/dev/null)" $d "$(stat -c %s -- "$p")"
done; exit 0"#
    );
    Ok(Reply::Trash(parse(&checked(conn.exec(&script).await?)?)))
}

fn parse(text: &str) -> Vec<Trashed> {
    let fields: Vec<&str> = text.split('\0').collect();
    let mut items: Vec<Trashed> = fields
        .as_chunks::<5>()
        .0
        .iter()
        .map(|[name, path, deleted, kind, size]| Trashed {
            name: (*name).into(),
            path: decode(path),
            deleted: deleted.parse().ok(),
            is_dir: *kind == "d",
            size: size.parse().unwrap_or(0),
        })
        .collect();
    items.sort_by(|a, b| b.deleted.cmp(&a.deleted).then_with(|| a.name.cmp(&b.name)));
    items
}

pub async fn restore(conn: &Conn, name: &str) -> Res {
    let name = quote(plain(name)?);
    let script = format!(r#"{OPEN}sed -n 's/^Path=//p' "$T/info/"{name}.trashinfo | head -n1"#);
    let path = decode(checked(conn.exec(&script).await?)?.trim_end_matches('\n'));
    let Some((folder, _)) = path.rsplit_once('/').filter(|_| path.starts_with('/')) else {
        return Err(fail("The Trash does not say where this item came from"));
    };
    let script = format!(
        r#"{OPEN}umask 022; t={target}
if [ -e "$t" ] || [ -L "$t" ]; then exit {TAKEN}; fi
mkdir -p -- {folder} && mv -- "$T/files/"{name} "$t" && rm -f -- "$T/info/"{name}.trashinfo"#,
        target = quote(&path),
        folder = quote(if folder.is_empty() { "/" } else { folder }),
    );
    let out = conn.exec_within(PASTE_LIMIT, &script).await?;
    if out.code == TAKEN {
        return Err(Failure::Exists(vec![path]));
    }
    checked(out)?;
    Ok(Reply::Made { path })
}

pub async fn delete(conn: &Conn, name: &str) -> Res {
    let name = quote(plain(name)?);
    let script =
        format!(r#"{OPEN}rm -rf -- "$T/files/"{name} && rm -f -- "$T/info/"{name}.trashinfo"#);
    checked(conn.exec_within(PASTE_LIMIT, &script).await?)?;
    Ok(Reply::Done)
}

pub async fn empty(conn: &Conn) -> Res {
    let script = format!(
        r#"{OPEN}rm -rf -- "$T/files" && rm -rf -- "$T/info" && mkdir "$T/files" "$T/info""#
    );
    checked(conn.exec_within(PASTE_LIMIT, &script).await?)?;
    Ok(Reply::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_round_trip() {
        for path in ["/a b/ü%20.txt", "/x\ny", "/100%", "/plain-1_2.~"] {
            assert_eq!(decode(&encode(path)), path);
        }
        assert_eq!(encode("/a b"), "/a%20b");
        assert_eq!(decode("50%é"), "50%é");
    }

    #[test]
    fn newest_first() {
        let items = parse("a\0/x/a\x000001\0f\x005\0b\0/x/b%20c\x000002\0d\x004096\0");
        assert_eq!(
            (items[0].path.as_str(), items[0].is_dir, items[1].size),
            ("/x/b c", true, 5)
        );
    }
}
