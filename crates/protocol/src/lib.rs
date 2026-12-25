//! Messages exchanged between the browser desktop and the gateway.
//!
//! Text frames carry JSON [`Request`]s and [`ServerMsg`]s. Binary frames carry
//! terminal bytes, prefixed with the terminal id (see [`encode_term`]). Web
//! pages use them too: JPEG pictures one way, JSON [`WebInput`]s the other.

use serde::{Deserialize, Serialize};

/// Largest file the text editor will open.
pub const MAX_EDIT_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u32,
    pub call: Call,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Auth {
    Agent,
    Password(String),
    Key {
        path: String,
        passphrase: Option<String>,
    },
}

// Hand-written so that secrets can never reach a log line.
impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Auth::Agent => "Agent",
            Auth::Password(_) => "Password(..)",
            Auth::Key { .. } => "Key(..)",
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Call {
    Servers,
    SaveServer(Server),
    ForgetServer {
        name: String,
    },
    Connect {
        /// Jump hosts in order, then the server itself.
        route: Vec<Login>,
        /// Host keys the user has just approved.
        trust: Vec<Trusted>,
    },
    ListDir {
        path: String,
    },
    ReadFile {
        path: String,
    },
    /// `expected_mtime` guards against overwriting someone else's edit.
    WriteFile {
        path: String,
        content: String,
        expected_mtime: Option<u32>,
    },
    CreateDir {
        path: String,
    },
    Rename {
        from: String,
        to: String,
    },
    Delete {
        path: String,
    },
    /// Copies or moves into the folder `to`. Never overwrites: a taken name is
    /// reported as [`Failure::Exists`], or avoided when `keep_both` is set.
    Paste {
        paths: Vec<String>,
        to: String,
        cut: bool,
        keep_both: bool,
    },
    Stats,
    Processes,
    Kill {
        pid: u32,
        force: bool,
    },
    Services,
    Service {
        name: String,
        action: ServiceAction,
    },
    ServiceLogs {
        name: String,
    },
    /// Moves one item to the user's Trash, where Ubuntu's own desktop would.
    Trash {
        path: String,
    },
    TrashList,
    /// Puts an item back where it was. `name` is its name inside the Trash.
    TrashRestore {
        name: String,
    },
    TrashDelete {
        name: String,
    },
    TrashEmpty,
    /// Files and folders below `path` whose name contains `text`.
    Search {
        path: String,
        text: String,
    },
    /// Packs items of one folder into a new `.tar.gz` there.
    Compress {
        folder: String,
        names: Vec<String>,
        archive: String,
    },
    /// Unpacks into a new folder next to the archive.
    Extract {
        path: String,
    },
    Properties {
        path: String,
    },
    SetMode {
        path: String,
        mode: u32,
    },
    /// What takes up space directly inside a folder.
    Usage {
        path: String,
    },
    /// Packages matching `text`, or everything installed if it is empty.
    Software {
        text: String,
    },
    Updates,
    /// Facts about the machine, for Settings.
    Details,
    /// Ports that programs on the server listen on.
    Ports,
    /// Starts a web page, or takes over one that another page opened. Its
    /// pictures come as binary frames, and [`WebInput`]s go back as such.
    /// `scale` is the number of screen pixels per CSS pixel.
    WebOpen {
        page: u32,
        start: WebStart,
        scale: f64,
    },
    WebClose {
        page: u32,
    },
    /// Forgets sign-ins, cookies and history. Closes all pages.
    WebClear,
    /// Graphical programs installed on the server.
    Programs,
    /// Starts a virtual screen and a program on it. Its size is in the
    /// server's pixels, `scale` of which make one CSS pixel.
    ScreenOpen {
        screen: u32,
        command: String,
        width: u32,
        height: u32,
        scale: u32,
    },
    ScreenOrder {
        screen: u32,
        window: String,
        order: Order,
    },
    ScreenClose {
        screen: u32,
    },
    /// Fails with [`Failure::NoScreen`] if there cannot be one.
    ScreenCheck,
    /// `scale` is that of [`Call::ScreenOpen`], for programs started there.
    TermOpen {
        term: u32,
        cols: u32,
        rows: u32,
        scale: u32,
    },
    TermResize {
        term: u32,
        cols: u32,
        rows: u32,
    },
    TermClose {
        term: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Login {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trusted {
    pub host: String,
    pub fingerprint: String,
}

/// How to sign in, without any secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    #[default]
    Agent,
    Key(String),
    Password,
}

/// A jump host. Missing parts are taken from the server's own settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hop {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub key: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub method: Method,
    pub hops: Vec<Hop>,
    /// Comes from the SSH config, so it cannot be removed here.
    #[serde(default)]
    pub from_config: bool,
    /// Why this entry cannot be used, if so.
    #[serde(default)]
    pub unsupported: Option<String>,
}

/// `name` or `[name]:port`, the way known_hosts writes it.
pub fn host_label(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_owned()
    } else {
        format!("[{host}]:{port}")
    }
}

/// Reads OpenSSH's ProxyJump form: `[user@]host[:port]`, separated by commas.
pub fn parse_hops(text: &str) -> Result<Vec<Hop>, String> {
    let parse = |part: &str| {
        let bad = || format!("\u{201c}{part}\u{201d} is not a valid jump host. Use user@host:port");
        let (user, address) = match part.rsplit_once('@') {
            Some((user, address)) => (Some(user), address),
            None => (None, part),
        };
        let (host, port) = if let Some(rest) = address.strip_prefix('[') {
            let (host, rest) = rest.split_once(']').ok_or_else(bad)?;
            (
                host,
                rest.strip_prefix(':')
                    .or(rest.is_empty().then_some("22"))
                    .ok_or_else(bad)?,
            )
        } else if address.matches(':').count() > 1 {
            (address, "22")
        } else {
            address.split_once(':').unwrap_or((address, "22"))
        };
        let invalid = |s: &str| s.is_empty() || s.contains(char::is_whitespace);
        if invalid(host) || user.is_some_and(invalid) {
            return Err(bad());
        }
        Ok(Hop {
            host: host.to_owned(),
            port: port.parse().map_err(|_| bad())?,
            user: user.map(str::to_owned),
            key: None,
        })
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    text.split(',').map(|part| parse(part.trim())).collect()
}

pub fn format_hops(hops: &[Hop]) -> String {
    hops.iter()
        .map(|h| {
            let user = h.user.as_ref().map(|u| format!("{u}@")).unwrap_or_default();
            let v6 = h.host.contains(':');
            let host = if v6 {
                format!("[{}]", h.host)
            } else {
                h.host.clone()
            };
            let port = if h.port == 22 {
                String::new()
            } else {
                format!(":{}", h.port)
            };
            format!("{user}{host}{port}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What was typed into the browser's address bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// Starts with a slash.
    pub path: String,
    /// An ordinary internet address, which needs no tunnel.
    pub public: bool,
}

/// Reads `3000`, `localhost:3000/admin`, `10.0.0.5:8080` or a full address.
pub fn parse_address(text: &str) -> Result<Site, String> {
    let text = text.trim();
    let bad = || format!("\u{201c}{text}\u{201d} is not an address. Try localhost:3000");
    let (secure, rest) = match text.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("http") => (false, rest),
        Some((s, rest)) if s.eq_ignore_ascii_case("https") => (true, rest),
        Some(_) => return Err(bad()),
        None => (false, text),
    };
    let (place, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    let only_port = !place.is_empty() && place.bytes().all(|b| b.is_ascii_digit());
    let (host, port) = if only_port {
        ("localhost", Some(place))
    } else if let Some(v6) = place.strip_prefix('[') {
        let (host, after) = v6.split_once(']').ok_or_else(bad)?;
        (
            host,
            if after.is_empty() {
                None
            } else {
                Some(after.strip_prefix(':').ok_or_else(bad)?)
            },
        )
    } else {
        place
            .split_once(':')
            .map_or((place, None), |(h, p)| (h, Some(p)))
    };
    let fits = |c: char| c.is_ascii_alphanumeric() || ".-_:".contains(c);
    if host.is_empty() || !host.chars().all(fits) || path.contains(char::is_whitespace) {
        return Err(bad());
    }
    let inside = ["local", "internal", "lan", "localhost", "home", "corp"];
    let public = port.is_none()
        && host.parse::<std::net::IpAddr>().is_err()
        && host
            .rsplit_once('.')
            .is_some_and(|(_, end)| !inside.contains(&end));
    let port = match port {
        Some(p) => p.parse().ok().filter(|p| *p != 0).ok_or_else(bad)?,
        None if secure => 443,
        None => 80,
    };
    Ok(Site {
        secure,
        host: host.to_owned(),
        port,
        path,
        public,
    })
}

/// What to open for text typed into the address bar: an address, or a search.
pub fn browse(text: &str) -> String {
    let text = text.trim();
    let full = text.starts_with("http://") || text.starts_with("https://");
    if full && !text.contains(char::is_whitespace) {
        return text.to_owned();
    }
    if let Ok(site) = parse_address(text) {
        let number = text.parse::<u16>().is_ok();
        let named = text.contains(['.', ':', '/']) || site.host == "localhost";
        if number {
            return format!("http://localhost:{}/", site.port);
        } else if named {
            return format!("{}://{text}", if site.public { "https" } else { "http" });
        }
    }
    let mut words = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
            words.push(b as char);
        } else {
            words.push_str(&format!("%{b:02X}"));
        }
    }
    format!("https://duckduckgo.com/?q={words}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerMsg {
    Reply {
        id: u32,
        result: Result<Reply, Failure>,
    },
    TermClosed {
        term: u32,
    },
    Web {
        page: u32,
        event: WebEvent,
    },
    Screen {
        screen: u32,
        event: ScreenEvent,
    },
    Disconnected {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebStart {
    Address(String),
    /// The id from [`WebEvent::Popup`].
    Popup(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseKind {
    Down,
    Up,
    Move,
}

/// What the user does in a web page. Without `Debug`: it holds what is typed.
#[derive(Clone, Serialize, Deserialize)]
pub enum WebInput {
    Go(String),
    Back,
    Forward,
    Reload,
    Stop,
    /// Which style websites should use.
    Dark(bool),
    /// In CSS pixels. Zero while hidden.
    Size {
        width: u32,
        height: u32,
        scale: f64,
    },
    Mouse {
        kind: MouseKind,
        x: f64,
        y: f64,
        button: i16,
        buttons: u16,
        clicks: i32,
        mods: u8,
    },
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        mods: u8,
    },
    /// `command` is an editing command, such as `selectAll`.
    Key {
        down: bool,
        repeat: bool,
        key: String,
        code: String,
        number: u32,
        text: String,
        mods: u8,
        command: String,
    },
    Insert(String),
    /// An entry of the last [`WebEvent::Choices`].
    Choose(u32),
    Answer {
        ok: bool,
        text: String,
    },
    /// A file on the server.
    Attach(String),
    SignIn(Option<(String, String)>),
    Find {
        text: String,
        back: bool,
    },
    /// The last picture is on screen, so the next one may come.
    Drawn,
}

/// The screen that programs started in a terminal draw on.
pub const SHARED_SCREEN: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Order {
    Show,
    Close,
    Kill,
}

/// A window of a program on a virtual screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenEvent {
    Windows(Vec<Shown>),
    /// The program ended without showing anything. This is what it said.
    Ended(String),
    Over,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub name: String,
    pub command: String,
    /// Runs in a terminal instead of drawing windows.
    pub terminal: bool,
    /// As a `data:` address.
    pub icon: Option<String>,
}

/// The bits of `mods` in [`WebInput`].
pub const ALT: u8 = 1;
pub const CTRL: u8 = 2;
pub const META: u8 = 4;
pub const SHIFT: u8 = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebEvent {
    State {
        url: String,
        title: String,
        back: bool,
        forward: bool,
        loading: bool,
    },
    Cursor(String),
    Copied(String),
    /// A drop-down list was opened: label, and whether it can be chosen.
    Choices(Vec<(String, bool)>),
    Menu {
        link: Option<String>,
        text: bool,
    },
    /// The page asks something: `confirm`, `prompt` and so on.
    Ask {
        kind: String,
        message: String,
        default: String,
    },
    Attach,
    SignIn {
        site: String,
    },
    Popup {
        id: String,
    },
    Found(bool),
    /// A download is now at this path on the server.
    Saved {
        path: String,
    },
    Notice(String),
    /// The page closed itself.
    Closed,
    Crashed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    /// Never seen this host: ask the user to approve the fingerprint.
    UnknownHost(Trusted),
    /// The key differs from the recorded one. Must not be bypassed from the UI.
    HostKeyChanged(Trusted),
    /// The file changed on the server since it was opened.
    Conflict,
    /// These names are already taken in the destination folder.
    Exists(Vec<String>),
    /// On another disk than the Trash: can only be deleted for good.
    NoTrash,
    /// The server lacks what graphical programs need.
    NoScreen,
    Message(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Reply {
    Done,
    /// `screen` says whether graphical programs can be started in it.
    Terminal {
        screen: bool,
    },
    /// `warning` explains why SSH config entries may be missing.
    Servers {
        servers: Vec<Server>,
        warning: Option<String>,
    },
    Connected {
        session: String,
        home: String,
        os: String,
        hostname: String,
    },
    Dir {
        path: String,
        entries: Vec<Entry>,
    },
    File {
        content: String,
        mtime: Option<u32>,
    },
    Saved {
        mtime: Option<u32>,
    },
    Stats(Stats),
    Processes(Vec<Process>),
    Services(Vec<Service>),
    Logs(String),
    /// The name it was given inside the Trash.
    Trashed {
        name: String,
    },
    Trash(Vec<Trashed>),
    /// Names are relative to the searched folder. `more` means it was cut off.
    Found {
        entries: Vec<Entry>,
        more: bool,
    },
    /// The path of what was made.
    Made {
        path: String,
    },
    Properties(Properties),
    Usage(Vec<Usage>),
    Software {
        packages: Vec<Package>,
        more: bool,
    },
    Updates(Vec<Update>),
    Details(Box<Details>),
    Ports(Vec<Port>),
    Programs(Vec<Program>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trashed {
    pub name: String,
    /// Where it was before.
    pub path: String,
    /// Seconds since 1970.
    pub deleted: Option<u32>,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Properties {
    pub mode: u32,
    pub is_dir: bool,
    pub owner: String,
    pub group: String,
    pub mtime: Option<u32>,
    pub size: u64,
    /// Space on disk, with everything inside.
    pub used_kb: u64,
    /// What a link points to.
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub name: String,
    pub is_dir: bool,
    pub kb: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    pub summary: String,
    /// The installed version.
    pub installed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    pub name: String,
    pub from: String,
    pub to: String,
    pub security: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Details {
    pub kernel: String,
    pub arch: String,
    pub cpu: String,
    pub cores: u32,
    pub mem_total_kb: u64,
    pub time: String,
    pub timezone: String,
    pub gateway: String,
    pub dns: Vec<String>,
    /// Interface and address, such as `eth0` and `10.0.0.5/24`.
    pub addresses: Vec<(String, String)>,
    pub disks: Vec<Disk>,
    pub users: Vec<User>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    pub device: String,
    pub mount: String,
    pub total_kb: u64,
    pub used_kb: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub name: String,
    pub home: String,
    pub shell: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Port {
    pub port: u16,
    /// Where to reach it from the server itself.
    pub host: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: Option<u32>,
    pub mode: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    /// Cumulative jiffies; usage is the change between two samples.
    pub cpu_busy: u64,
    pub cpu_total: u64,
    pub mem_total_kb: u64,
    pub mem_available_kb: u64,
    pub disk_total_kb: u64,
    pub disk_used_kb: u64,
    pub load1: f32,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    pub user: String,
    pub rss_kb: u64,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    pub name: String,
    pub active: String,
    pub sub: String,
    pub description: String,
}

pub fn encode_term(term: u32, data: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + data.len());
    frame.extend_from_slice(&term.to_le_bytes());
    frame.extend_from_slice(data);
    frame
}

pub fn decode_term(frame: &[u8]) -> Option<(u32, &[u8])> {
    let (id, data) = frame.split_first_chunk::<4>()?;
    Some((u32::from_le_bytes(*id), data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn term_frames_round_trip() {
        assert_eq!(
            decode_term(&encode_term(7, b"ls\n")),
            Some((7, &b"ls\n"[..]))
        );
        assert_eq!(decode_term(&encode_term(7, b"")), Some((7, &b""[..])));
        assert_eq!(decode_term(b"abc"), None);
    }

    #[test]
    fn jump_hosts() {
        let text = "ops@bastion:2222, 10.0.0.1, root@[fe80::1]:23";
        let hops = parse_hops(text).unwrap();
        assert_eq!((hops[0].user.as_deref(), hops[0].port), (Some("ops"), 2222));
        assert_eq!((hops[1].user.as_deref(), hops[1].port), (None, 22));
        assert_eq!((hops[2].host.as_str(), hops[2].port), ("fe80::1", 23));
        assert_eq!(format_hops(&hops), text);
        assert_eq!(parse_hops("  "), Ok(vec![]));
        for bad in ["a,,b", "@host", "host:x", "a b", "[::1", "host:99999"] {
            assert!(parse_hops(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn addresses() {
        let read = |t: &str| {
            let s = parse_address(t).unwrap();
            (s.secure, s.host, s.port, s.path, s.public)
        };
        let own = |secure, host: &str, port, path: &str, public| {
            (secure, host.to_owned(), port, path.to_owned(), public)
        };
        assert_eq!(read(" 3000 "), own(false, "localhost", 3000, "/", false));
        assert_eq!(
            read("localhost:8080/a?b=1"),
            own(false, "localhost", 8080, "/a?b=1", false)
        );
        assert_eq!(
            read("http://10.0.0.5"),
            own(false, "10.0.0.5", 80, "/", false)
        );
        assert_eq!(
            read("https://db.internal/x"),
            own(true, "db.internal", 443, "/x", false)
        );
        assert_eq!(
            read("https://[::1]:9443?q"),
            own(true, "::1", 9443, "/?q", false)
        );
        assert_eq!(
            read("ubuntu.com/server"),
            own(false, "ubuntu.com", 80, "/server", true)
        );
        for bad in [
            "",
            "file:///etc",
            "a b",
            "user@host",
            "x:99999",
            "x:0",
            "[::1",
            "javascript:alert(1)",
        ] {
            assert!(parse_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn address_bar() {
        for (typed, opened) in [
            ("3000", "http://localhost:3000/"),
            ("localhost", "http://localhost"),
            ("grafana:3000/d", "http://grafana:3000/d"),
            ("10.0.0.5/x?y=1", "http://10.0.0.5/x?y=1"),
            ("ubuntu.com/server", "https://ubuntu.com/server"),
            ("https://me:pw@db.lan/", "https://me:pw@db.lan/"),
            ("nginx", "https://duckduckgo.com/?q=nginx"),
            (
                "what is ssh?",
                "https://duckduckgo.com/?q=what%20is%20ssh%3F",
            ),
            (
                "file:///etc/passwd",
                "https://duckduckgo.com/?q=file%3A%2F%2F%2Fetc%2Fpasswd",
            ),
        ] {
            assert_eq!(browse(typed), opened);
        }
    }

    #[test]
    fn secrets_are_not_debug_printed() {
        let auth = Auth::Password("hunter2".into());
        assert!(!format!("{auth:?}").contains("hunter2"));
    }
}
