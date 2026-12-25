//! A real browser for the desktop: Chrome, running hidden on this computer
//! with a profile of its own. All its traffic goes through the SSH connection,
//! so it browses as if it sat on the server. We steer it over a private pipe
//! with the DevTools protocol, and it sends pictures of its pages.

use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use axum::extract::ws::Message;
use base64::{Engine, prelude::BASE64_STANDARD};
use cssh_protocol::{Failure, MouseKind, ServerMsg, WebEvent, WebInput, WebStart, encode_term};
use russh_sftp::protocol::OpenFlags;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
    time::Instant,
};

use crate::{
    forward::{self, Proxy},
    http::random_token,
    ssh::{Conn, fail},
};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
const QUALITY: u32 = 85;
const STILL_QUALITY: u32 = 95;
/// How long a page must be quiet before it counts as still.
const STILL: Duration = Duration::from_millis(250);

fn find_chrome() -> Option<PathBuf> {
    if let Some(own) = std::env::var_os("CSSH_BROWSER") {
        return Some(own.into());
    }
    let home = std::env::home_dir().unwrap_or_default();
    let mac = [
        "Google Chrome",
        "Chromium",
        "Brave Browser",
        "Microsoft Edge",
    ]
    .map(|n| format!("Applications/{n}.app/Contents/MacOS/{n}"));
    let linux = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
        "microsoft-edge",
    ];
    let path = std::env::var_os("PATH").unwrap_or_default();
    let on_path = linux
        .iter()
        .flat_map(|n| std::env::split_paths(&path).map(move |p| p.join(n)));
    mac.iter()
        .flat_map(|m| [Path::new("/").join(m), home.join(m)])
        .chain(on_path)
        .find(|p| p.is_file())
}

/// The pipe to Chrome. Messages are JSON, each ended by a zero byte.
struct Pipe {
    out: mpsc::UnboundedSender<Vec<u8>>,
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    /// By session, which is Chrome's word for being attached to one page.
    pages: Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>,
}

impl Pipe {
    fn write(&self, session: &str, method: &str, params: Value) -> u64 {
        let id = self.next.fetch_add(1, Relaxed);
        let mut message = json!({ "id": id, "method": method, "params": params });
        if !session.is_empty() {
            message["sessionId"] = session.into();
        }
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        let _ = self.out.send(bytes);
        id
    }

    /// Without waiting: a page that shows a question answers nothing else.
    fn tell(&self, session: &str, method: &str, params: Value) {
        self.write(session, method, params);
    }

    async fn ask(&self, session: &str, method: &str, params: Value) -> Result<Value, Failure> {
        let (sender, answer) = oneshot::channel();
        let id = {
            let mut waiting = self.waiting.lock().unwrap();
            let id = self.write(session, method, params);
            waiting.insert(id, sender);
            id
        };
        match tokio::time::timeout(ANSWER_TIMEOUT, answer).await {
            Ok(Ok(answer)) => answer.map_err(fail),
            Ok(Err(_)) => Err(fail("The browser stopped")),
            Err(_) => {
                self.waiting.lock().unwrap().remove(&id);
                Err(fail("The browser did not answer"))
            }
        }
    }
}

struct Page {
    session: String,
    target: String,
    input: mpsc::UnboundedSender<WebInput>,
}

pub struct Browser {
    pipe: Pipe,
    conn: Arc<Conn>,
    out: mpsc::Sender<Message>,
    child: tokio::sync::Mutex<Child>,
    pages: Mutex<HashMap<u32, Page>>,
    /// Attached pages by Chrome's id. Those without an owner are pop-ups.
    targets: Mutex<HashMap<String, String>>,
    /// Held while we open a page, to tell ours from pop-ups.
    opening: tokio::sync::Mutex<()>,
    /// The page last used, which is the one that opens pop-ups and downloads.
    last: AtomicU32,
    stopped: AtomicBool,
    /// For files on their way to or from the server.
    folder: PathBuf,
    /// Removed at the end if another desktop holds the server's own profile.
    borrowed: Option<PathBuf>,
    _lock: Option<File>,
    _proxy: Proxy,
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
        if let Some(profile) = &self.borrowed {
            let _ = std::fs::remove_dir_all(profile);
        }
    }
}

fn private_dir(path: &Path) -> Result<(), Failure> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(fail)
}

/// The profile for a server, and the lock that keeps others off it.
fn own_profile(path: &Path) -> Result<Option<File>, Failure> {
    private_dir(path)?;
    let lock = File::create(path.join("in-use")).map_err(fail)?;
    Ok(lock.try_lock().is_ok().then_some(lock))
}

impl Browser {
    /// `scale` is the number of screen pixels per CSS pixel.
    pub async fn start(
        conn: &Arc<Conn>,
        out: mpsc::Sender<Message>,
        profile: &Path,
        scale: f64,
    ) -> Result<Arc<Self>, Failure> {
        let chrome = find_chrome().ok_or_else(|| {
            fail("The Web Browser needs Google Chrome, Chromium, Brave or Edge on this computer. Install one, then try again.")
        })?;
        let proxy = forward::open(conn).await?;
        let lock = own_profile(profile)?;
        let borrowed = lock
            .is_none()
            .then(|| std::env::temp_dir().join(format!("cssh-web-{}", random_token())));
        let profile = borrowed.as_deref().unwrap_or(profile);
        // A gateway stopped with Ctrl+C cannot clean up, so this does.
        let folder = profile.join("cssh-files");
        let _ = std::fs::remove_dir_all(&folder);
        private_dir(&folder)?;

        // A person uses this browser, but sites turn away "HeadlessChrome".
        let version = Command::new(&chrome)
            .arg("--version")
            .output()
            .await
            .map_err(fail)?;
        let version = String::from_utf8_lossy(&version.stdout).into_owned();
        let major = version
            .split_whitespace()
            .find_map(|w| w.split_once('.')?.0.parse::<u32>().ok())
            .unwrap_or(150);
        let system = if cfg!(target_os = "macos") {
            "Macintosh; Intel Mac OS X 10_15_7"
        } else {
            "X11; Linux x86_64"
        };

        // The pipe is on descriptors 3 and 4, so no other program can take
        // over the browser, as it could through a debugging port.
        let mut child = Command::new("/bin/sh")
            .args(["-c", r#"exec "$0" "$@" 3<&0 4>&1 </dev/null >/dev/null 2>&1"#])
            .arg(chrome)
            .args(["--headless=new", "--remote-debugging-pipe", "--no-first-run", "--no-default-browser-check"])
            .args(["--disable-background-networking", "--disable-component-update", "--disable-sync"])
            .args(["--disable-extensions", "--hide-crash-restore-bubble"])
            // Everything through the server: pages, this server's own
            // localhost, names, and no direct video-call connections.
            .arg(format!("--proxy-server=socks5://127.0.0.1:{}", proxy.port))
            .arg("--proxy-bypass-list=<-loopback>")
            .arg("--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1")
            .arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp")
            .arg("--disable-quic")
            .arg(format!("--force-device-scale-factor={scale}"))
            .arg(format!(
                "--user-agent=Mozilla/5.0 ({system}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
            ))
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| fail(format!("Could not start the browser: {e}")))?;
        let mut to = child.stdin.take().expect("piped");
        let mut from = BufReader::with_capacity(256 * 1024, child.stdout.take().expect("piped"));

        let (sender, mut outgoing) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                if to.write_all(&message).await.is_err() {
                    break;
                }
            }
        });
        let mut refused = proxy.refused.clone();
        let browser = Arc::new(Self {
            pipe: Pipe {
                out: sender,
                next: AtomicU64::new(1),
                waiting: Mutex::default(),
                pages: Mutex::default(),
            },
            conn: conn.clone(),
            out,
            child: tokio::sync::Mutex::new(child),
            pages: Mutex::default(),
            targets: Mutex::default(),
            opening: tokio::sync::Mutex::default(),
            last: AtomicU32::new(0),
            stopped: AtomicBool::new(false),
            folder,
            borrowed,
            _lock: lock,
            _proxy: proxy,
        });

        let weak = Arc::downgrade(&browser);
        tokio::spawn(async move {
            let mut message = Vec::new();
            while from.read_until(0, &mut message).await.is_ok_and(|n| n > 0) {
                message.pop();
                let Some(browser) = weak.upgrade() else {
                    return;
                };
                if let Ok(value) = serde_json::from_slice(&message) {
                    browser.receive(value);
                }
                message.clear();
            }
            if let Some(browser) = weak.upgrade() {
                browser.stopped.store(true, Relaxed);
                browser.pipe.waiting.lock().unwrap().clear();
                browser.pipe.pages.lock().unwrap().clear();
            }
        });
        let weak = Arc::downgrade(&browser);
        tokio::spawn(async move {
            if refused.wait_for(|r| *r).await.is_ok()
                && let Some(browser) = weak.upgrade()
            {
                let text = "This server does not let SSH reach websites through it. Its administrator can allow that with AllowTcpForwarding in sshd_config.";
                browser
                    .emit(browser.last.load(Relaxed), WebEvent::Notice(text.into()))
                    .await;
            }
        });

        let only_pages = json!([{ "type": "page" }, { "exclude": true }]);
        let pipe = &browser.pipe;
        pipe.ask(
            "",
            "Target.setDiscoverTargets",
            json!({ "discover": true, "filter": only_pages }),
        )
        .await?;
        pipe.tell(
            "",
            "Browser.setDownloadBehavior",
            json!({ "behavior": "allowAndName", "downloadPath": browser.folder, "eventsEnabled": true }),
        );
        let attach = json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": only_pages });
        // Held so that Chrome's own first page is not taken for a pop-up.
        let opening = browser.opening.lock().await;
        pipe.ask("", "Target.setAutoAttach", attach).await?;
        browser.targets.lock().unwrap().clear();
        drop(opening);
        Ok(browser)
    }

    /// Forgets everything kept for a server. Its browser must have stopped.
    pub fn clear(profile: &Path) -> Result<(), Failure> {
        if !profile.exists() {
            return Ok(());
        }
        let Some(_lock) = own_profile(profile)? else {
            return Err(fail(
                "Another window uses this browser. Disconnect it first.",
            ));
        };
        std::fs::remove_dir_all(profile).map_err(fail)
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Relaxed)
    }

    /// Lets Chrome save its profile. Dropping alone would cut it short.
    pub async fn stop(&self) {
        self.pages.lock().unwrap().clear();
        self.pipe.tell("", "Browser.close", json!({}));
        let mut child = self.child.lock().await;
        if tokio::time::timeout(Duration::from_secs(4), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
    }

    async fn emit(&self, page: u32, event: WebEvent) {
        let text = serde_json::to_string(&ServerMsg::Web { page, event })
            .expect("messages always serialise");
        let _ = self.out.send(Message::Text(text.into())).await;
    }

    async fn show(&self, page: u32, picture: &Value) -> Option<Vec<u8>> {
        let picture = BASE64_STANDARD.decode(picture["data"].as_str()?).ok()?;
        let _ = self
            .out
            .send(Message::Binary(encode_term(page, &picture).into()))
            .await;
        Some(picture)
    }

    fn receive(self: &Arc<Self>, mut value: Value) {
        if let Some(id) = value["id"].as_u64() {
            if let Some(waiting) = self.pipe.waiting.lock().unwrap().remove(&id) {
                let _ = waiting.send(match value["error"]["message"].as_str() {
                    Some(e) => Err(e.to_owned()),
                    None => Ok(value["result"].take()),
                });
            }
            return;
        }
        if let Some(session) = value["sessionId"].as_str() {
            if let Some(page) = self.pipe.pages.lock().unwrap().get(session) {
                let _ = page.send(value);
            }
            return;
        }
        let params = &value["params"];
        let text = |name: &str| params[name].as_str().unwrap_or_default().to_owned();
        match value["method"].as_str().unwrap_or_default() {
            "Target.attachedToTarget" => {
                let target = params["targetInfo"]["targetId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                self.targets
                    .lock()
                    .unwrap()
                    .insert(target.clone(), text("sessionId"));
                let browser = self.clone();
                tokio::spawn(async move {
                    drop(browser.opening.lock().await);
                    // Still there means that no page of ours took it.
                    if browser.targets.lock().unwrap().contains_key(&target) {
                        browser
                            .emit(browser.last.load(Relaxed), WebEvent::Popup { id: target })
                            .await;
                    }
                });
            }
            "Target.detachedFromTarget" => {
                let session = text("sessionId");
                self.targets.lock().unwrap().retain(|_, s| *s != session);
                if let Some(page) = self.pipe.pages.lock().unwrap().remove(&session) {
                    let _ = page.send(json!({ "method": "closed" }));
                }
            }
            // The title changed, or the address.
            "Target.targetInfoChanged" => {
                let target = &params["targetInfo"]["targetId"];
                for page in self.pipe.pages.lock().unwrap().values() {
                    let _ = page.send(json!({ "method": "info", "params": { "target": target } }));
                }
            }
            "Browser.downloadWillBegin" => {
                // Named by its id until it is complete.
                let name = self.folder.join(format!("{}.name", text("guid")));
                let _ = std::fs::write(name, text("suggestedFilename"));
            }
            "Browser.downloadProgress" if params["state"] == "completed" => {
                let (browser, id) = (self.clone(), text("guid"));
                tokio::spawn(async move {
                    let event = match browser.save(&id).await {
                        Ok(path) => WebEvent::Saved { path },
                        Err(e) => WebEvent::Notice(format!(
                            "The download could not be saved on the server: {}",
                            say(&e)
                        )),
                    };
                    browser.emit(browser.last.load(Relaxed), event).await;
                });
            }
            "Browser.downloadProgress" if params["state"] == "canceled" => {
                let id = text("guid");
                let _ = std::fs::remove_file(self.folder.join(format!("{id}.name")));
                let _ = std::fs::remove_file(self.folder.join(id));
            }
            _ => {}
        }
    }

    /// Moves a finished download into Downloads on the server.
    async fn save(&self, id: &str) -> Result<String, Failure> {
        let (from, label) = (self.folder.join(id), self.folder.join(format!("{id}.name")));
        let name = clean_name(&std::fs::read_to_string(&label).unwrap_or_default());
        let result = async {
            let sftp = &self.conn.sftp;
            let folder = format!("{}/Downloads", self.conn.home.trim_end_matches('/'));
            if sftp.metadata(folder.as_str()).await.is_err() {
                sftp.create_dir(folder.as_str()).await.map_err(fail)?;
            }
            let mut n = 0;
            let path = loop {
                let path = format!("{folder}/{}", numbered(&name, n));
                if sftp.symlink_metadata(path.as_str()).await.is_err() {
                    break path;
                }
                n += 1;
            };
            // Under another name first, so that a half file never looks whole.
            let part = format!("{path}.{}.part", &random_token()[..8]);
            let copied = async {
                let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
                let mut to = sftp
                    .open_with_flags(part.as_str(), flags)
                    .await
                    .map_err(fail)?;
                let mut from = tokio::fs::File::open(&from).await.map_err(fail)?;
                tokio::io::copy(&mut from, &mut to).await.map_err(fail)?;
                to.shutdown().await.map_err(fail)?;
                sftp.rename(part.as_str(), path.as_str())
                    .await
                    .map_err(fail)
            }
            .await;
            if copied.is_err() {
                let _ = sftp.remove_file(part.as_str()).await;
            }
            copied.map(|()| path)
        }
        .await;
        let _ = std::fs::remove_file(from);
        let _ = std::fs::remove_file(label);
        result
    }

    /// Brings a file from the server here, for a page that wants one.
    async fn fetch(&self, path: &str) -> Result<PathBuf, Failure> {
        let meta = self.conn.sftp.metadata(path).await.map_err(fail)?;
        if !meta.file_type().is_file() {
            return Err(fail("Only regular files can be uploaded"));
        }
        // The page sees the name, so it must be the real one.
        let folder = self.folder.join(random_token());
        private_dir(&folder)?;
        let to = folder.join(clean_name(path.rsplit('/').next().unwrap_or_default()));
        let mut from = self.conn.sftp.open(path).await.map_err(fail)?;
        let mut file = tokio::fs::File::create(&to).await.map_err(fail)?;
        tokio::io::copy(&mut from, &mut file).await.map_err(fail)?;
        file.flush().await.map_err(fail)?;
        Ok(to)
    }

    pub fn input(&self, page: u32, input: WebInput) {
        if !matches!(input, WebInput::Drawn | WebInput::Size { .. }) {
            self.last.store(page, Relaxed);
        }
        if let Some(page) = self.pages.lock().unwrap().get(&page) {
            let _ = page.input.send(input);
        }
    }

    pub async fn open(self: &Arc<Self>, page: u32, start: WebStart) -> Result<(), Failure> {
        let guard = self.opening.lock().await;
        let (target, address) = match start {
            WebStart::Popup(target) => (target, None),
            WebStart::Address(address) => {
                let params = json!({ "url": "about:blank", "newWindow": true });
                let made = self.pipe.ask("", "Target.createTarget", params).await?;
                (
                    made["targetId"].as_str().unwrap_or_default().to_owned(),
                    Some(address),
                )
            }
        };
        let session = self
            .targets
            .lock()
            .unwrap()
            .remove(&target)
            .ok_or_else(|| fail("This page was closed"))?;
        let (to_page, events) = mpsc::unbounded_channel();
        self.pipe
            .pages
            .lock()
            .unwrap()
            .insert(session.clone(), to_page);
        drop(guard);
        let (input, inputs) = mpsc::unbounded_channel();
        if let Some(address) = address {
            let _ = input.send(WebInput::Go(address));
        }
        self.pages.lock().unwrap().insert(
            page,
            Page {
                session: session.clone(),
                target: target.clone(),
                input,
            },
        );
        self.last.store(page, Relaxed);
        let view = View {
            browser: self.clone(),
            page,
            session,
            target,
            loading: Arc::default(),
            size: Arc::default(),
        };
        tokio::spawn(view.run(inputs, events));
        Ok(())
    }

    pub fn close(&self, page: u32) {
        if let Some(page) = self.pages.lock().unwrap().remove(&page) {
            // Without the page's own "leave?" question: its tab is gone.
            self.pipe
                .tell("", "Target.closeTarget", json!({ "targetId": page.target }));
        }
    }
}

fn say(e: &Failure) -> String {
    match e {
        Failure::Message(text) => text.clone(),
        other => format!("{other:?}"),
    }
}

/// Websites suggest file names. Only the name counts, never a folder.
fn clean_name(name: &str) -> String {
    let name: String = name
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let mut name = name.trim().trim_start_matches('.').to_owned();
    while name.len() > 200 {
        name.pop();
    }
    if name.is_empty() {
        "download".into()
    } else {
        name
    }
}

/// `a.txt`, then `a (1).txt` and so on.
fn numbered(name: &str, n: u32) -> String {
    match (n, name.rsplit_once('.')) {
        (0, _) => name.to_owned(),
        (n, Some((stem, end))) => format!("{stem} ({n}).{end}"),
        (n, None) => format!("{name} ({n})"),
    }
}

/// One page and the tab that shows it.
struct View {
    browser: Arc<Browser>,
    page: u32,
    session: String,
    target: String,
    loading: Arc<AtomicBool>,
    size: Arc<Mutex<Size>>,
}

/// What the page's size should be, and how often it had to be set again.
#[derive(Clone, Copy, Default, PartialEq)]
struct Size {
    width: u32,
    height: u32,
    scale: f64,
    repairs: u32,
}

fn metrics(width: u32, height: u32, scale: f64) -> Value {
    json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": false })
}

/// Reads it from the picture's frame header.
fn jpeg_width(bytes: &[u8]) -> Option<u16> {
    let mut at = 2;
    loop {
        let [0xff, kind, high, low] = *bytes.get(at..at + 4)? else {
            return None;
        };
        if matches!(kind, 0xc0..=0xc2) {
            return Some(u16::from_be_bytes([
                *bytes.get(at + 7)?,
                *bytes.get(at + 8)?,
            ]));
        }
        at += 2 + usize::from(u16::from_be_bytes([high, low]));
    }
}

impl View {
    fn tell(&self, method: &str, params: Value) {
        self.browser.pipe.tell(&self.session, method, params);
    }

    async fn emit(&self, event: WebEvent) {
        self.browser.emit(self.page, event).await;
    }

    async fn run(
        self,
        mut inputs: mpsc::UnboundedReceiver<WebInput>,
        mut events: mpsc::UnboundedReceiver<Value>,
    ) {
        for method in ["Page.enable", "Runtime.enable", "Inspector.enable"] {
            self.tell(method, json!({}));
        }
        self.tell(
            "Emulation.setFocusEmulationEnabled",
            json!({ "enabled": true }),
        );
        self.tell(
            "Runtime.addBinding",
            json!({ "name": "csshTell", "executionContextName": "cssh" }),
        );
        let beside = json!({ "source": include_str!("browser.js"), "worldName": "cssh", "runImmediately": true });
        self.tell("Page.addScriptToEvaluateOnNewDocument", beside);
        let inside = json!({ "source": include_str!("copy.js"), "runImmediately": true });
        self.tell("Page.addScriptToEvaluateOnNewDocument", inside);
        self.tell(
            "Page.setInterceptFileChooserDialog",
            json!({ "enabled": true }),
        );
        // Only documents, for sites that ask for a name and password.
        let documents =
            json!({ "patterns": [{ "resourceType": "Document" }], "handleAuthRequests": true });
        self.tell("Fetch.enable", documents);
        self.tell("Runtime.runIfWaitingForDebugger", json!({}));

        let mut state = Seen::default();
        loop {
            tokio::select! {
                input = inputs.recv() => match input {
                    Some(input) => self.act(input, &mut state).await,
                    None => break,
                },
                event = events.recv() => match event {
                    Some(event) if event["method"] == "closed" => {
                        self.emit(WebEvent::Closed).await;
                        break;
                    }
                    Some(event) => self.seen(event, &mut state).await,
                    None => {
                        self.emit(WebEvent::Crashed).await;
                        break;
                    }
                },
                () = tokio::time::sleep_until(state.still.unwrap_or_else(Instant::now)), if state.still.is_some() => {
                    state.still = None;
                    state.taken = Some(Instant::now());
                    self.take_still();
                }
            }
        }
        self.browser
            .pages
            .lock()
            .unwrap()
            .retain(|_, p| p.session != self.session);
        self.browser
            .pipe
            .pages
            .lock()
            .unwrap()
            .remove(&self.session);
    }

    async fn act(&self, input: WebInput, state: &mut Seen) {
        match input {
            // Nothing else: file: would show this computer, not the server.
            WebInput::Go(url) if url.starts_with("http://") || url.starts_with("https://") => {
                self.tell("Page.navigate", json!({ "url": url }));
            }
            WebInput::Go(_) => {}
            WebInput::Back => self.travel(-1),
            WebInput::Forward => self.travel(1),
            WebInput::Reload => self.tell("Page.reload", json!({})),
            WebInput::Dark(dark) => {
                let value = if dark { "dark" } else { "light" };
                let features = json!([{ "name": "prefers-color-scheme", "value": value }]);
                self.tell("Emulation.setEmulatedMedia", json!({ "features": features }));
            }
            WebInput::Stop => self.tell("Page.stopLoading", json!({})),
            WebInput::Size { width: 0, .. } | WebInput::Size { height: 0, .. } => {
                self.tell("Page.stopScreencast", json!({}));
                (state.still, state.shown) = (None, false);
            }
            WebInput::Size { width, height, scale } => {
                let (width, height) = (width.min(8000), height.min(8000));
                *self.size.lock().unwrap() = Size { width, height, scale, repairs: 0 };
                self.tell("Page.stopScreencast", json!({}));
                self.tell("Emulation.setDeviceMetricsOverride", metrics(width, height, scale));
                self.tell("Page.bringToFront", json!({}));
                self.tell("Page.startScreencast", json!({ "format": "jpeg", "quality": QUALITY }));
                (state.still, state.shown) = (Some(Instant::now() + STILL), true);
            }
            WebInput::Mouse { kind, x, y, button, buttons, clicks, mods } => {
                let kind = match kind {
                    MouseKind::Down => "mousePressed",
                    MouseKind::Up => "mouseReleased",
                    MouseKind::Move => "mouseMoved",
                };
                let button = match button {
                    0 => "left",
                    1 => "middle",
                    2 => "right",
                    3 => "back",
                    4 => "forward",
                    _ => "none",
                };
                self.tell(
                    "Input.dispatchMouseEvent",
                    json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": clicks, "modifiers": mods }),
                );
            }
            WebInput::Wheel { x, y, dx, dy, mods } => self.tell(
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "modifiers": mods }),
            ),
            WebInput::Key { down, repeat, key, code, number, text, mods, command } => {
                let kind = match (down, text.is_empty()) {
                    (false, _) => "keyUp",
                    (true, true) => "rawKeyDown",
                    (true, false) => "keyDown",
                };
                let mut params = json!({
                    "type": kind, "key": key, "code": code, "windowsVirtualKeyCode": number,
                    "modifiers": mods, "autoRepeat": repeat, "isKeypad": code.starts_with("Numpad"),
                });
                if down {
                    params["text"] = text.into();
                    if !command.is_empty() {
                        params["commands"] = json!([command]);
                    }
                }
                self.tell("Input.dispatchKeyEvent", params);
            }
            WebInput::Insert(text) => self.tell("Input.insertText", json!({ "text": text })),
            WebInput::Choose(at) => self.tell(
                "Runtime.evaluate",
                json!({ "expression": format!("csshChoose({at})"), "contextId": state.list, "userGesture": true }),
            ),
            WebInput::Answer { ok, text } => {
                self.tell("Page.handleJavaScriptDialog", json!({ "accept": ok, "promptText": text }));
            }
            WebInput::Attach(path) => {
                let Some(field) = state.field.take() else { return };
                let (browser, session, page) = (self.browser.clone(), self.session.clone(), self.page);
                tokio::spawn(async move {
                    match browser.fetch(&path).await {
                        Ok(file) => {
                            let params = json!({ "files": [file], "backendNodeId": field });
                            browser.pipe.tell(&session, "DOM.setFileInputFiles", params);
                        }
                        Err(e) => {
                            let text = format!("{path} could not be uploaded: {}", say(&e));
                            browser.emit(page, WebEvent::Notice(text)).await;
                        }
                    }
                });
            }
            WebInput::SignIn(who) => {
                let Some(request) = state.sign_in.take() else { return };
                let answer = match who {
                    Some((user, password)) => {
                        json!({ "response": "ProvideCredentials", "username": user, "password": password })
                    }
                    None => json!({ "response": "CancelAuth" }),
                };
                self.tell("Fetch.continueWithAuth", json!({ "requestId": request, "authChallengeResponse": answer }));
            }
            WebInput::Find { text, back } => {
                let find = format!("find({}, false, {back}, true)", Value::from(text));
                let (browser, session, page) = (self.browser.clone(), self.session.clone(), self.page);
                tokio::spawn(async move {
                    let found = browser.pipe.ask(&session, "Runtime.evaluate", json!({ "expression": find })).await;
                    if let Ok(found) = found {
                        browser.emit(page, WebEvent::Found(found["result"]["value"] == true)).await;
                    }
                });
            }
            WebInput::Drawn => {
                if let Some(id) = state.pictures.pop_front() {
                    self.tell("Page.screencastFrameAck", json!({ "sessionId": id }));
                }
            }
        }
    }

    /// Chrome now and then drops the last picture before a page goes still,
    /// and would leave an old one on screen. This one is also sharper.
    fn take_still(&self) {
        let (browser, session, page) = (self.browser.clone(), self.session.clone(), self.page);
        let size = self.size.clone();
        tokio::spawn(async move {
            let params = json!({ "format": "jpeg", "quality": STILL_QUALITY });
            let before = *size.lock().unwrap();
            let Ok(picture) = browser
                .pipe
                .ask(&session, "Page.captureScreenshot", params)
                .await
            else {
                return;
            };
            let Some(picture) = browser.show(page, &picture).await else {
                return;
            };
            let Size {
                width,
                height,
                scale,
                repairs,
            } = before;
            let wrong = jpeg_width(&picture)
                .is_some_and(|w| (f64::from(w) - f64::from(width) * scale).abs() > 2.0);
            // A size set just as the page changes to another site gets lost.
            // Setting the same one again does nothing, so pass by another.
            let again = {
                let mut now = size.lock().unwrap();
                let again = wrong && repairs < 3 && *now == before;
                if again {
                    now.repairs += 1;
                }
                again
            };
            if again {
                for height in [height + 1, height] {
                    browser.pipe.tell(
                        &session,
                        "Emulation.setDeviceMetricsOverride",
                        metrics(width, height, scale),
                    );
                }
                browser
                    .pipe
                    .tell(&session, "Page.stopScreencast", json!({}));
                browser.pipe.tell(
                    &session,
                    "Page.startScreencast",
                    json!({ "format": "jpeg", "quality": QUALITY }),
                );
                // Looks once more, also if no picture follows.
                tokio::time::sleep(STILL * 2).await;
                if let Ok(picture) = browser
                    .pipe
                    .ask(
                        &session,
                        "Page.captureScreenshot",
                        json!({ "format": "jpeg", "quality": STILL_QUALITY }),
                    )
                    .await
                {
                    browser.show(page, &picture).await;
                }
            }
        });
    }

    fn travel(&self, by: i64) {
        let (browser, session) = (self.browser.clone(), self.session.clone());
        tokio::spawn(async move {
            let Ok(past) = browser
                .pipe
                .ask(&session, "Page.getNavigationHistory", json!({}))
                .await
            else {
                return;
            };
            let at = past["currentIndex"].as_i64().unwrap_or(0) + by;
            let entry = usize::try_from(at)
                .ok()
                .and_then(|at| past["entries"].get(at));
            if let Some(entry) = entry.filter(|e| !blank(e)) {
                browser.pipe.tell(
                    &session,
                    "Page.navigateToHistoryEntry",
                    json!({ "entryId": entry["id"] }),
                );
            }
        });
    }

    /// Tells the desktop what the address bar and buttons should show.
    fn refresh(&self) {
        let (browser, session, page) = (self.browser.clone(), self.session.clone(), self.page);
        let loading = self.loading.clone();
        tokio::spawn(async move {
            let Ok(past) = browser
                .pipe
                .ask(&session, "Page.getNavigationHistory", json!({}))
                .await
            else {
                return;
            };
            let at = past["currentIndex"].as_u64().unwrap_or(0) as usize;
            let Some(entries) = past["entries"].as_array() else {
                return;
            };
            let Some(now) = entries.get(at) else { return };
            let text = |name: &str| now[name].as_str().unwrap_or_default().to_owned();
            let event = WebEvent::State {
                url: if blank(now) {
                    String::new()
                } else {
                    text("url")
                },
                title: text("title"),
                back: at > 0 && !blank(&entries[at - 1]),
                forward: at + 1 < entries.len(),
                loading: loading.load(Relaxed),
            };
            browser.emit(page, event).await;
        });
    }

    async fn seen(&self, event: Value, state: &mut Seen) {
        let params = &event["params"];
        let text = |name: &str| params[name].as_str().unwrap_or_default().to_owned();
        match event["method"].as_str().unwrap_or_default() {
            "Page.screencastFrame" => {
                state.pictures.extend(params["sessionId"].as_i64());
                self.browser.show(self.page, params).await;
                // Taking a still can cause a picture. That must not go on forever.
                if state.taken.is_none_or(|t| t.elapsed() > STILL) {
                    state.still = Some(Instant::now() + STILL);
                }
            }
            "Page.frameStartedLoading" if params["frameId"] == self.target => {
                self.loading.store(true, Relaxed);
                self.refresh();
            }
            "Page.frameStoppedLoading" if params["frameId"] == self.target => {
                self.loading.store(false, Relaxed);
                if state.shown {
                    state.still = Some(Instant::now() + STILL);
                }
                self.refresh();
            }
            "Page.frameNavigated" | "Page.navigatedWithinDocument" => {
                self.size.lock().unwrap().repairs = 0;
                self.refresh();
            }
            "info" if params["target"] == self.target => self.refresh(),
            "Page.javascriptDialogOpening" => {
                let (kind, message, default) =
                    (text("type"), text("message"), text("defaultPrompt"));
                self.emit(WebEvent::Ask {
                    kind,
                    message,
                    default,
                })
                .await;
            }
            "Page.fileChooserOpened" => {
                state.field = params["backendNodeId"].as_i64();
                self.emit(WebEvent::Attach).await;
            }
            "Fetch.requestPaused" => self.tell(
                "Fetch.continueRequest",
                json!({ "requestId": params["requestId"] }),
            ),
            "Fetch.authRequired" => {
                state.sign_in = Some(text("requestId"));
                let site = params["authChallenge"]["origin"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                self.emit(WebEvent::SignIn { site }).await;
            }
            "Inspector.targetCrashed" => self.emit(WebEvent::Crashed).await,
            "Runtime.bindingCalled" => {
                let Ok(note) = serde_json::from_str::<Value>(&text("payload")) else {
                    return;
                };
                let value = &note["value"];
                let word = || value.as_str().unwrap_or_default().to_owned();
                match note["kind"].as_str().unwrap_or_default() {
                    "cursor" => self.emit(WebEvent::Cursor(word())).await,
                    "copied" => self.emit(WebEvent::Copied(word())).await,
                    "choices" => {
                        state.list = params["executionContextId"].as_i64();
                        if let Ok(list) = serde_json::from_value(value.clone()) {
                            self.emit(WebEvent::Choices(list)).await;
                        }
                    }
                    "menu" => {
                        let link = value["link"].as_str().map(str::to_owned);
                        self.emit(WebEvent::Menu {
                            link,
                            text: value["text"] == true,
                        })
                        .await;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// What later input refers to.
#[derive(Default)]
struct Seen {
    /// Sent but not yet drawn. Each needs its own answer, or Chrome stops.
    pictures: VecDeque<i64>,
    /// When to take a still, and when the last one was taken.
    still: Option<Instant>,
    taken: Option<Instant>,
    /// The tab is in front.
    shown: bool,
    list: Option<i64>,
    field: Option<i64>,
    sign_in: Option<String>,
}

fn blank(entry: &Value) -> bool {
    entry["url"] == "about:blank"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_width() {
        let picture = [
            0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xc0, 0, 17, 8, 0, 9, 6, 0x64, 3,
        ];
        assert_eq!(jpeg_width(&picture), Some(1636));
        assert_eq!(jpeg_width(&picture[..12]), None);
        assert_eq!(jpeg_width(b"nonsense"), None);
    }

    #[test]
    fn download_names() {
        assert_eq!(clean_name("../../.ssh/authorized_keys"), "authorized_keys");
        assert_eq!(clean_name(".bashrc"), "bashrc");
        assert_eq!(clean_name("a\nb.txt"), "ab.txt");
        assert_eq!(clean_name("x/.."), "download");
        assert_eq!(numbered("a.tar.gz", 0), "a.tar.gz");
        assert_eq!(numbered("a.txt", 2), "a (2).txt");
        assert_eq!(numbered("a", 1), "a (1)");
    }
}
