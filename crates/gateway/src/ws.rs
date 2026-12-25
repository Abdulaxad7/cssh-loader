//! One WebSocket per desktop: routes calls and terminal bytes.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::extract::ws::{Message, WebSocket};
use cssh_protocol::{
    Call, Failure, Reply, Request, SHARED_SCREEN, ScreenEvent, ServerMsg, WebStart, decode_term,
    encode_term,
};
use futures_util::{SinkExt, StreamExt};
use russh::ChannelMsg;
use tokio::sync::mpsc;

use crate::{
    browser::Browser,
    http::{App, random_token},
    remote,
    screen::{self, Screen, Size},
    software,
    ssh::{Conn, Target, fail, quote},
    tools, trash,
};

enum TermCmd {
    Input(Vec<u8>),
    Resize(u32, u32),
}

struct Desktop {
    app: Arc<App>,
    session: String,
    out: mpsc::Sender<Message>,
    conn: Mutex<Option<Arc<Conn>>>,
    /// Dropping a sender ends its terminal.
    terms: Mutex<HashMap<u32, mpsc::Sender<TermCmd>>>,
    /// Started with the first web page. `profile` is where it keeps its data.
    browser: tokio::sync::Mutex<Option<Arc<Browser>>>,
    screens: Mutex<HashMap<u32, Screen>>,
    /// Held while the screen for terminals starts, so that there is only one.
    sharing: tokio::sync::Mutex<()>,
    profile: Mutex<PathBuf>,
}

pub async fn serve(app: Arc<App>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (out, mut outgoing) = mpsc::channel::<Message>(256);
    let writer = tokio::spawn(async move {
        while let Some(message) = outgoing.recv().await {
            if sink.send(message).await.is_err() {
                break;
            }
        }
    });
    let desktop = Arc::new(Desktop {
        app,
        session: random_token(),
        out,
        conn: Mutex::default(),
        terms: Mutex::default(),
        browser: tokio::sync::Mutex::default(),
        screens: Mutex::default(),
        sharing: tokio::sync::Mutex::default(),
        profile: Mutex::default(),
    });

    while let Some(Ok(message)) = stream.next().await {
        match message {
            Message::Text(text) => match serde_json::from_str::<Request>(&text) {
                // Each call runs on its own so a slow one never blocks typing.
                Ok(request) => drop(tokio::spawn(desktop.clone().answer(request))),
                Err(e) => tracing::warn!("ignoring a malformed request: {e}"),
            },
            Message::Binary(frame) => {
                let Some((id, data)) = decode_term(&frame) else {
                    continue;
                };
                if desktop.terms.lock().unwrap().contains_key(&id) {
                    desktop.to_term(id, TermCmd::Input(data.to_vec())).await;
                // Not while it starts or stops: that must not hold up terminals.
                } else if let (Ok(slot), Ok(input)) =
                    (desktop.browser.try_lock(), serde_json::from_slice(data))
                    && let Some(browser) = &*slot
                {
                    browser.input(id, input);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    desktop.app.conns.lock().unwrap().remove(&desktop.session);
    desktop.terms.lock().unwrap().clear();
    let screens: Vec<u32> = desktop
        .screens
        .lock()
        .unwrap()
        .drain()
        .map(|s| s.0)
        .collect();
    for screen in screens {
        desktop
            .app
            .screens
            .lock()
            .unwrap()
            .remove(&(desktop.session.clone(), screen));
    }
    let browser = desktop.browser.lock().await.take();
    if let Some(browser) = browser {
        browser.stop().await;
    }
    let conn = desktop.conn.lock().unwrap().take();
    if let Some(conn) = conn {
        let _ = conn
            .handle
            .disconnect(russh::Disconnect::ByApplication, "closed", "")
            .await;
    }
    writer.abort();
}

impl Desktop {
    async fn send(&self, message: &ServerMsg) {
        let text = serde_json::to_string(message).expect("messages always serialise");
        let _ = self.out.send(Message::Text(text.into())).await;
    }

    async fn answer(self: Arc<Self>, request: Request) {
        let result = self.call(request.call).await;
        self.send(&ServerMsg::Reply {
            id: request.id,
            result,
        })
        .await;
    }

    fn conn(&self) -> Result<Arc<Conn>, Failure> {
        self.conn
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| fail("Not connected"))
    }

    async fn to_term(&self, term: u32, cmd: TermCmd) {
        let sender = self.terms.lock().unwrap().get(&term).cloned();
        if let Some(sender) = sender {
            let _ = sender.send(cmd).await;
        }
    }

    async fn call(self: &Arc<Self>, call: Call) -> Result<Reply, Failure> {
        let call = match call {
            Call::Connect { route, trust } => {
                let known_hosts = self.app.known_hosts.clone();
                return self
                    .connect(Target {
                        route,
                        trust,
                        known_hosts,
                    })
                    .await;
            }
            Call::Servers => return self.app.servers.list().await,
            Call::SaveServer(server) => return self.app.servers.save(server).await,
            Call::ForgetServer { name } => return self.app.servers.forget(&name).await,
            other => other,
        };
        let conn = &*self.conn()?;
        match call {
            Call::Connect { .. }
            | Call::Servers
            | Call::SaveServer(_)
            | Call::ForgetServer { .. } => {
                unreachable!("handled above")
            }
            Call::ListDir { path } => remote::list_dir(conn, &path).await,
            Call::ReadFile { path } => remote::read_file(conn, &path).await,
            Call::WriteFile {
                path,
                content,
                expected_mtime,
            } => remote::write_file(conn, &path, &content, expected_mtime).await,
            Call::CreateDir { path } => conn
                .sftp
                .create_dir(path)
                .await
                .map_err(fail)
                .map(|()| Reply::Done),
            Call::Rename { from, to } => conn
                .sftp
                .rename(from, to)
                .await
                .map_err(fail)
                .map(|()| Reply::Done),
            Call::Delete { path } => remote::delete(conn, &path).await,
            Call::Paste {
                paths,
                to,
                cut,
                keep_both,
            } => remote::paste(conn, &paths, &to, cut, keep_both).await,
            Call::Stats => remote::stats(conn).await,
            Call::Processes => remote::processes(conn).await,
            Call::Kill { pid, force } => remote::kill(conn, pid, force).await,
            Call::Services => remote::services(conn).await,
            Call::Service { name, action } => remote::service(conn, &name, action).await,
            Call::ServiceLogs { name } => remote::service_logs(conn, &name).await,
            Call::Trash { path } => trash::put(conn, &path).await,
            Call::TrashList => trash::list(conn).await,
            Call::TrashRestore { name } => trash::restore(conn, &name).await,
            Call::TrashDelete { name } => trash::delete(conn, &name).await,
            Call::TrashEmpty => trash::empty(conn).await,
            Call::Search { path, text } => tools::search(conn, &path, &text).await,
            Call::Compress {
                folder,
                names,
                archive,
            } => tools::compress(conn, &folder, &names, &archive).await,
            Call::Extract { path } => tools::extract(conn, &path).await,
            Call::Properties { path } => tools::properties(conn, &path).await,
            Call::SetMode { path, mode } => tools::set_mode(conn, &path, mode).await,
            Call::Usage { path } => tools::usage(conn, &path).await,
            Call::Software { text } => software::find(conn, &text).await,
            Call::Updates => software::updates(conn).await,
            Call::Details => remote::details(conn).await,
            Call::Ports => remote::ports(conn).await,
            Call::WebOpen { page, start, scale } => self.open_web(page, start, scale).await,
            Call::WebClose { page } => {
                if let Some(browser) = &*self.browser.lock().await {
                    browser.close(page);
                }
                Ok(Reply::Done)
            }
            Call::WebClear => {
                let mut browser = self.browser.lock().await;
                if let Some(browser) = browser.take() {
                    browser.stop().await;
                }
                let profile = self.profile.lock().unwrap().clone();
                Browser::clear(&profile).map(|()| Reply::Done)
            }
            Call::Programs => screen::programs(conn).await,
            Call::ScreenOpen {
                screen,
                command,
                width,
                height,
                scale,
            } => self
                .open_screen(
                    screen,
                    &command,
                    Size {
                        width,
                        height,
                        scale,
                    },
                )
                .await
                .map(|_| Reply::Done),
            Call::ScreenOrder {
                screen,
                window,
                order,
            } => {
                if let Some(screen) = self.screens.lock().unwrap().get(&screen) {
                    screen.order(&window, order);
                }
                Ok(Reply::Done)
            }
            Call::ScreenCheck => screen::check(conn).await,
            Call::ScreenClose { screen } => {
                self.forget_screen(screen);
                Ok(Reply::Done)
            }
            Call::TermOpen {
                term,
                cols,
                rows,
                scale,
            } => self.open_term(term, cols, rows, scale).await,
            Call::TermResize { term, cols, rows } => {
                self.to_term(term, TermCmd::Resize(cols, rows)).await;
                Ok(Reply::Done)
            }
            Call::TermClose { term } => {
                self.terms.lock().unwrap().remove(&term);
                Ok(Reply::Done)
            }
        }
    }

    async fn connect(self: &Arc<Self>, target: Target) -> Result<Reply, Failure> {
        if self.conn.lock().unwrap().is_some() {
            return Err(fail("Already connected"));
        }
        let profile = target
            .route
            .last()
            .map(|l| self.app.servers.browser_profile(&l.user, &l.host, l.port));
        *self.profile.lock().unwrap() = profile.unwrap_or_default();
        let conn = Arc::new(Conn::open(target).await?);
        let (hostname, os) = remote::describe(&conn).await?;
        let home = conn.home.clone();
        *self.conn.lock().unwrap() = Some(conn.clone());
        self.app
            .conns
            .lock()
            .unwrap()
            .insert(self.session.clone(), Arc::downgrade(&conn));

        let (watched, desktop) = (Arc::downgrade(&conn), Arc::downgrade(self));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let (Some(conn), Some(desktop)) = (watched.upgrade(), desktop.upgrade()) else {
                    return;
                };
                if conn.handle.is_closed() {
                    let reason = "The connection to the server was lost".to_owned();
                    desktop.send(&ServerMsg::Disconnected { reason }).await;
                    return;
                }
            }
        });
        Ok(Reply::Connected {
            session: self.session.clone(),
            home,
            os,
            hostname,
        })
    }

    async fn open_web(&self, page: u32, start: WebStart, scale: f64) -> Result<Reply, Failure> {
        let conn = self.conn()?;
        // Held while it starts, so that two pages share one browser.
        let mut slot = self.browser.lock().await;
        let browser = match slot.as_ref().filter(|b| !b.stopped()) {
            Some(browser) => browser.clone(),
            None => {
                let profile = self.profile.lock().unwrap().clone();
                let new = Browser::start(&conn, self.out.clone(), &profile, scale.clamp(1.0, 4.0))
                    .await?;
                slot.insert(new).clone()
            }
        };
        drop(slot);
        browser.open(page, start).await.map(|()| Reply::Done)
    }

    fn forget_screen(&self, screen: u32) {
        self.screens.lock().unwrap().remove(&screen);
        self.app
            .screens
            .lock()
            .unwrap()
            .remove(&(self.session.clone(), screen));
    }

    /// Returns the shell words that make programs draw on it.
    async fn open_screen(
        self: &Arc<Self>,
        screen: u32,
        command: &str,
        size: Size,
    ) -> Result<String, Failure> {
        let conn = self.conn()?;
        let (seen, mut events) = mpsc::unbounded_channel();
        let new = Screen::start(&conn, command, size, seen).await?;
        let env = new.env.clone();
        self.app
            .screens
            .lock()
            .unwrap()
            .insert((self.session.clone(), screen), new.socket.clone());
        self.screens.lock().unwrap().insert(screen, new);
        let desktop = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(desktop) = desktop.upgrade() else {
                    return;
                };
                let over = event == ScreenEvent::Over;
                desktop.send(&ServerMsg::Screen { screen, event }).await;
                if over {
                    return desktop.forget_screen(screen);
                }
            }
        });
        Ok(env)
    }

    /// For programs started in a terminal. None if the server cannot do it;
    /// the terminal then works as ever.
    async fn shared_screen(self: &Arc<Self>, scale: u32) -> Option<String> {
        let _guard = self.sharing.lock().await;
        let known = self
            .screens
            .lock()
            .unwrap()
            .get(&SHARED_SCREEN)
            .map(|s| s.env.clone());
        match known {
            Some(env) => Some(env),
            // Takes its real size once there is a window for it.
            None => self
                .open_screen(
                    SHARED_SCREEN,
                    "",
                    Size {
                        width: 1280,
                        height: 800,
                        scale,
                    },
                )
                .await
                .ok(),
        }
    }

    async fn open_term(
        self: &Arc<Self>,
        term: u32,
        cols: u32,
        rows: u32,
        scale: u32,
    ) -> Result<Reply, Failure> {
        let screen = self.shared_screen(scale).await;
        let has_screen = screen.is_some();
        let channel = self
            .conn()?
            .handle
            .channel_open_session()
            .await
            .map_err(fail)?;
        channel
            .request_pty(false, "xterm-256color", cols, rows, 0, 0, &[])
            .await
            .map_err(fail)?;
        match screen {
            None => channel.request_shell(false).await,
            // A login shell, with the greeting that sshd shows by itself
            // only when it is not told what to run.
            Some(env) => {
                let script = format!(
                    "[ -e ~/.hushlogin ] || cat /run/motd.dynamic /etc/motd 2>/dev/null; export {env}; exec \"${{SHELL:-/bin/sh}}\" -l"
                );
                channel.exec(false, format!("sh -c {}", quote(&script))).await
            }
        }
        .map_err(fail)?;
        let (mut output, input) = channel.split();
        let (sender, mut commands) = mpsc::channel(64);
        self.terms.lock().unwrap().insert(term, sender);

        let out = self.out.clone();
        let desktop = Arc::downgrade(self);
        tokio::spawn(async move {
            let writer = async {
                while let Some(cmd) = commands.recv().await {
                    let sent = match cmd {
                        TermCmd::Input(data) => input.data_bytes(data).await,
                        TermCmd::Resize(cols, rows) => input.window_change(cols, rows, 0, 0).await,
                    };
                    if sent.is_err() {
                        break;
                    }
                }
                let _ = input.close().await;
            };
            let reader = async {
                while let Some(message) = output.wait().await {
                    if let ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } =
                        message
                    {
                        let frame = encode_term(term, &data);
                        if out.send(Message::Binary(frame.into())).await.is_err() {
                            break;
                        }
                    }
                }
            };
            // Separate futures: a flood of output must not hold back Ctrl+C.
            tokio::select! { () = writer => {}, () = reader => {} }
            if let Some(desktop) = desktop.upgrade() {
                desktop.terms.lock().unwrap().remove(&term);
                desktop.send(&ServerMsg::TermClosed { term }).await;
            }
        });
        Ok(Reply::Terminal { screen: has_screen })
    }
}
