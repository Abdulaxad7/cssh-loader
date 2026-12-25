//! Graphical Linux programs. They run on the server and draw on a virtual
//! screen there. Its pictures travel through SSH to the desktop.

use std::{collections::HashMap, time::Duration};

use axum::extract::ws::{Message, WebSocket};
use base64::{Engine, prelude::BASE64_STANDARD};
use cssh_protocol::{Failure, Order, Program, Reply, ScreenEvent, Shown};
use futures_util::{SinkExt, StreamExt};
use russh::ChannelMsg;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
};

use crate::{
    remote::{Res, checked},
    ssh::{Conn, fail, quote},
};

const START_TIMEOUT: Duration = Duration::from_secs(20);

/// Dropping it ends the screen and everything on it.
pub struct Screen {
    /// Its socket on the server, for [`carry`].
    pub socket: String,
    /// Shell words that let programs started elsewhere draw here.
    pub env: String,
    orders: mpsc::UnboundedSender<String>,
}

pub struct Size {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
}

/// Collects the script's lines into what they mean.
#[derive(Default)]
struct Reader {
    rest: Vec<u8>,
    block: Option<(String, Vec<String>)>,
}

#[derive(Debug, PartialEq)]
enum Said {
    Missing,
    Failed(String),
    Ready { env: String, socket: String },
    Event(ScreenEvent),
}

impl Reader {
    fn feed(&mut self, data: &[u8]) -> Vec<Said> {
        self.rest.extend_from_slice(data);
        let mut said = Vec::new();
        while let Some(end) = self.rest.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.rest.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line[..end]).into_owned();
            said.extend(self.line(line));
        }
        said
    }

    fn line(&mut self, line: String) -> Option<Said> {
        if let Some((kind, mut lines)) = self.block.take() {
            if line != "end" {
                lines.push(line);
                self.block = Some((kind, lines));
                return None;
            }
            return Some(Said::Event(if kind == "windows" {
                ScreenEvent::Windows(lines.iter().filter_map(|l| window(l)).collect())
            } else {
                ScreenEvent::Ended(lines.join("\n").trim().to_owned())
            }));
        }
        let mut words = line.splitn(5, ' ');
        match words.next()? {
            "missing" => Some(Said::Missing),
            "failed" => Some(Said::Failed(
                "The virtual screen did not start on the server.".into(),
            )),
            "ready" => {
                let (display, socket, auth) = (words.next()?, words.next()?, words.next()?);
                let sizes = words.next().unwrap_or_default();
                let sizes = if sizes.is_empty() {
                    ""
                } else {
                    " GDK_SCALE=2 GDK_DPI_SCALE=0.5"
                };
                let env = format!(
                    "DISPLAY={} XAUTHORITY={}{sizes}",
                    quote(display),
                    quote(auth)
                );
                Some(Said::Ready {
                    env,
                    socket: socket.into(),
                })
            }
            "over" => Some(Said::Event(ScreenEvent::Over)),
            kind @ ("windows" | "ended") => {
                self.block = Some((kind.to_owned(), Vec::new()));
                None
            }
            _ => None,
        }
    }
}

/// From `wmctrl -l`: id, workspace, computer and title.
fn window(line: &str) -> Option<Shown> {
    let (id, rest) = line.split_once(' ')?;
    let rest = rest.trim_start().split_once(' ')?.1;
    let title = rest.trim_start().split_once(' ').map_or("", |r| r.1);
    Some(Shown {
        id: id.to_owned(),
        title: title.trim().to_owned(),
    })
}

impl Screen {
    pub async fn start(
        conn: &Conn,
        command: &str,
        size: Size,
        seen: mpsc::UnboundedSender<ScreenEvent>,
    ) -> Result<Self, Failure> {
        let script = format!(
            "tools='{TOOLS}' command={} width={} height={} dpi={}\n{}",
            quote(command),
            size.width.clamp(200, 8000),
            size.height.clamp(150, 8000),
            96 * size.scale.clamp(1, 3),
            include_str!("screen.sh")
        );
        let channel = conn.handle.channel_open_session().await.map_err(fail)?;
        channel
            .exec(true, format!("sh -c {}", quote(&script)))
            .await
            .map_err(fail)?;
        let (mut output, input) = channel.split();
        let (orders, mut lines) = mpsc::unbounded_channel::<String>();
        let (ready, started) = oneshot::channel();
        tokio::spawn(async move {
            let mut ready = Some(ready);
            let mut reader = Reader::default();
            loop {
                let data = tokio::select! {
                    line = lines.recv() => match line {
                        Some(line) => {
                            let _ = input.data_bytes(line.into_bytes()).await;
                            continue;
                        }
                        None => break,
                    },
                    message = output.wait() => match message {
                        Some(ChannelMsg::Data { data }) => data,
                        Some(_) => continue,
                        None => break,
                    },
                };
                for said in reader.feed(&data) {
                    match said {
                        Said::Event(event) => drop(seen.send(event)),
                        other => {
                            if let Some(ready) = ready.take() {
                                let _ = ready.send(other);
                            }
                        }
                    }
                }
            }
            // The script sees its input end and stops everything.
            let _ = input.eof().await;
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                while output.wait().await.is_some() {}
            })
            .await;
            let _ = input.close().await;
            let _ = seen.send(ScreenEvent::Over);
        });
        match tokio::time::timeout(START_TIMEOUT, started).await {
            Ok(Ok(Said::Ready { env, socket })) => Ok(Self {
                socket,
                env,
                orders,
            }),
            Ok(Ok(Said::Missing)) => Err(Failure::NoScreen),
            Ok(Ok(Said::Failed(why))) => Err(fail(why)),
            _ => Err(fail("The virtual screen did not start on the server.")),
        }
    }

    pub fn order(&self, window: &str, order: Order) {
        let id = window.strip_prefix("0x").unwrap_or_default();
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        let word = match order {
            Order::Show => "show",
            Order::Close => "close",
            Order::Kill => "kill",
        };
        let _ = self.orders.send(format!("{word} {window}\n"));
    }
}

const TOOLS: &str = "Xvnc openbox wmctrl xauth xrdb xkill";

pub async fn check(conn: &Conn) -> Res {
    let out = conn
        .exec(&format!(
            "for t in {TOOLS}; do command -v $t >/dev/null || exit 1; done"
        ))
        .await?;
    if out.code == 0 {
        Ok(Reply::Done)
    } else {
        Err(Failure::NoScreen)
    }
}

/// Connects a viewer in the browser with a screen on the server.
pub async fn carry(conn: &Conn, path: String, viewer: WebSocket) {
    let Ok(channel) = conn.handle.channel_open_direct_streamlocal(path).await else {
        return;
    };
    let (mut from, mut to) = tokio::io::split(channel.into_stream());
    let (mut sink, mut stream) = viewer.split();
    let down = async {
        let mut part = vec![0; 64 * 1024];
        while let Ok(n @ 1..) = from.read(&mut part).await {
            if sink
                .send(Message::Binary(part[..n].to_vec().into()))
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = sink.close().await;
    };
    let up = async {
        while let Some(Ok(message)) = stream.next().await {
            if let Message::Binary(data) = message
                && (to.write_all(&data).await.is_err() || to.flush().await.is_err())
            {
                break;
            }
        }
    };
    tokio::select! { () = down => {}, () = up => {} }
}

/// Programs with an entry in the app menu, by name.
pub async fn programs(conn: &Conn) -> Res {
    let script = r#"
for d in "$HOME/.local/share/applications" "$HOME/.local/share/flatpak/exports/share/applications" \
  /usr/local/share/applications /usr/share/applications \
  /var/lib/flatpak/exports/share/applications /var/lib/snapd/desktop/applications; do
  for f in "$d"/*.desktop; do
    [ -r "$f" ] || continue
    echo "[file] ${f##*/}"
    sed '/^\[Desktop Action/,$d' "$f" | grep -E '^(Name|Exec|Icon|Terminal|NoDisplay|Hidden|Type|OnlyShowIn)='
  done
done; exit 0"#;
    let mut found = parse(&checked(conn.exec(script).await?)?);
    let names: Vec<_> = found.iter().map(|(_, icon)| quote(icon)).collect();
    // Pictures by name in the usual places, sharp ones first. Not too many
    // and not too large: they all travel at once.
    let script = format!(
        r#"left=3000000; for i in {}; do
  echo "[icon]"; hit=
  case $i in
    /*) hit=$i;;
    ?*) for p in hicolor/scalable/apps hicolor/128x128/apps hicolor/256x256/apps hicolor/64x64/apps hicolor/48x48/apps ../pixmaps; do
      for r in /usr/share/icons /usr/local/share/icons /var/lib/flatpak/exports/share/icons "$HOME/.local/share/icons"; do
        for e in .svg .png ''; do [ -z "$hit" ] && [ -f "$r/$p/$i$e" ] && hit=$r/$p/$i$e; done
      done
    done;;
  esac
  [ -n "$hit" ] && [ -r "$hit" ] || continue
  size=$(wc -c < "$hit"); [ "$size" -le 300000 ] && [ "$size" -le $left ] || continue
  left=$((left - size)); base64 < "$hit" | tr -d '\n'; echo
done; exit 0"#,
        names.join(" ")
    );
    // Without pictures, the programs still work.
    if !names.is_empty()
        && let Ok(out) = conn.exec(&script).await
    {
        for ((program, _), data) in found.iter_mut().zip(out.stdout.split("[icon]\n").skip(1)) {
            program.icon = picture(data.trim());
        }
    }
    Ok(Reply::Programs(found.into_iter().map(|f| f.0).collect()))
}

/// The type comes from the first bytes, not from the server's word for it.
fn picture(data: &str) -> Option<String> {
    let bytes = BASE64_STANDARD.decode(data).ok()?;
    let kind = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).contains("<svg") {
        "image/svg+xml"
    } else {
        return None;
    };
    Some(format!("data:{kind};base64,{data}"))
}

fn parse(text: &str) -> Vec<(Program, String)> {
    let mut seen = HashMap::new();
    for part in text.split("[file] ").skip(1) {
        let (file, body) = part.split_once('\n').unwrap_or((part, ""));
        let get = |key: &str| {
            body.lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                .unwrap_or_default()
        };
        let on = |key: &str| get(key).eq_ignore_ascii_case("true");
        // A user's own entry stands in for the system's, also to hide it.
        let entry = seen.entry(file).or_insert(None);
        if entry.is_some() {
            continue;
        }
        let usable = get("Type") == "Application"
            && !on("NoDisplay")
            && !on("Hidden")
            && get("OnlyShowIn").is_empty();
        let (name, command) = (get("Name"), plain(get("Exec")));
        let program = (usable && !name.is_empty() && !command.is_empty()).then(|| {
            let program = Program {
                name: name.into(),
                command,
                terminal: on("Terminal"),
                icon: None,
            };
            (program, get("Icon").to_owned())
        });
        *entry = Some(program);
    }
    let mut list: Vec<_> = seen.into_values().flatten().flatten().collect();
    list.sort_by_key(|(p, _)| p.name.to_lowercase());
    list
}

/// Drops the places for files and the like, such as `%U`.
fn plain(command: &str) -> String {
    let mut out = String::new();
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '%' => {
                if chars.next() == Some('%') {
                    out.push('%');
                }
            }
            c => out.push(c),
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_script() {
        let mut r = Reader::default();
        let ready = Said::Ready {
            env: "DISPLAY=':1' XAUTHORITY='/tmp/a/auth'".into(),
            socket: "/tmp/a/screen".into(),
        };
        assert_eq!(
            r.feed(b"ready :1 /tmp/a/screen /tmp/a/auth\nwindows\n0x01  0 host "),
            [ready]
        );
        let shown = vec![
            Shown {
                id: "0x01".into(),
                title: "My  Title".into(),
            },
            Shown {
                id: "0x02".into(),
                title: "".into(),
            },
        ];
        assert_eq!(
            r.feed(b"My  Title\n0x02 -1 host \nend\n"),
            [Said::Event(ScreenEvent::Windows(shown))]
        );
        assert_eq!(
            r.feed(b"windows\n\nend\nover\n"),
            [
                Said::Event(ScreenEvent::Windows(vec![])),
                Said::Event(ScreenEvent::Over)
            ]
        );
    }

    #[test]
    fn menu_entries() {
        let text = "[file] t.desktop\nName=Telegram\nExec=/snap/bin/telegram-desktop -- %U\nIcon=/x.png\nTerminal=false\nType=Application\n\
                    [file] b.desktop\nName=Hidden\nExec=b\nNoDisplay=true\nType=Application\n\
                    [file] b.desktop\nName=Shown\nExec=b\nType=Application\n\
                    [file] a.desktop\nName=a top\nExec=top 100%%\nTerminal=true\nType=Application\n";
        let list = parse(text);
        let names: Vec<_> = list
            .iter()
            .map(|(p, _)| (p.name.as_str(), p.command.as_str(), p.terminal))
            .collect();
        assert_eq!(
            names,
            [
                ("a top", "top 100%", true),
                ("Telegram", "/snap/bin/telegram-desktop --", false)
            ]
        );
        assert_eq!(list[1].1, "/x.png");
    }
}
