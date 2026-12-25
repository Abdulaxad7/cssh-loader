//! Local web server: static files, access checks, uploads and downloads.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

use axum::{
    Router,
    body::Body,
    extract::{Query, Request, State, WebSocketUpgrade},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use futures_util::TryStreamExt;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio_util::io::{ReaderStream, StreamReader};
use tower_http::services::ServeDir;

use crate::{screen, servers::Store, ssh::Conn, ws};

pub struct App {
    port: u16,
    token: String,
    pub known_hosts: PathBuf,
    pub servers: Store,
    /// Live connections, so that file transfers can find theirs.
    pub conns: Mutex<HashMap<String, Weak<Conn>>>,
    /// Sockets of virtual screens on the servers, by session and number.
    pub screens: Mutex<HashMap<(String, u32), String>>,
}

pub fn random_token() -> String {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).expect("the system random source is unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn router(
    port: u16,
    token: String,
    assets: PathBuf,
    known_hosts: PathBuf,
    servers: Store,
) -> Router {
    let app = Arc::new(App {
        port,
        token,
        known_hosts,
        servers,
        conns: Mutex::default(),
        screens: Mutex::default(),
    });
    Router::new()
        .route("/ws", get(upgrade))
        .route("/screen", get(screen))
        .route("/file", get(download).put(upload))
        .fallback_service(ServeDir::new(assets))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// Keeps out other local users (token), DNS rebinding (Host) and other
/// websites open in the same browser (Origin).
async fn guard(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let text = |name| {
        headers
            .get(name)
            .and_then(|v: &HeaderValue| v.to_str().ok())
    };
    let allowed = [
        format!("127.0.0.1:{}", app.port),
        format!("localhost:{}", app.port),
    ];
    let Some(host) = text(header::HOST).filter(|h| allowed.iter().any(|a| a == h)) else {
        return (StatusCode::FORBIDDEN, "Unexpected host").into_response();
    };
    let same_origin = match text(header::ORIGIN) {
        Some(origin) => origin == format!("http://{host}"),
        None => !matches!(request.uri().path(), "/ws" | "/screen") && request.method().is_safe(),
    };
    if !same_origin {
        return (StatusCode::FORBIDDEN, "Unexpected origin").into_response();
    }

    // Cookies are shared between ports, so the name carries ours.
    let cookie = format!("cssh_{}", app.port);
    if request.uri().query() == Some(&format!("token={}", app.token)) {
        let value = format!("{cookie}={}; Path=/; HttpOnly; SameSite=Strict", app.token);
        return ([(header::SET_COOKIE, value)], Redirect::to("/")).into_response();
    }
    let expected = format!("{cookie}={}", app.token);
    let known = text(header::COOKIE).is_some_and(|c| c.split("; ").any(|c| c == expected));
    if !known {
        return (
            StatusCode::UNAUTHORIZED,
            "Open the link printed by the gateway",
        )
            .into_response();
    }

    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn upgrade(State(app): State<Arc<App>>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| ws::serve(app, socket))
}

#[derive(Deserialize)]
struct ScreenQuery {
    session: String,
    screen: u32,
}

async fn screen(
    State(app): State<Arc<App>>,
    Query(q): Query<ScreenQuery>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, HttpError> {
    let conn = find(&app, &q.session)?;
    let path = app
        .screens
        .lock()
        .unwrap()
        .get(&(q.session, q.screen))
        .cloned();
    let path = path.ok_or((StatusCode::NOT_FOUND, "This program has ended".into()))?;
    Ok(upgrade.on_upgrade(move |socket| async move { screen::carry(&conn, path, socket).await }))
}

#[derive(Deserialize)]
struct FileQuery {
    session: String,
    path: String,
    #[serde(default)]
    overwrite: bool,
}

type HttpError = (StatusCode, String);

fn bad(e: impl std::fmt::Display) -> HttpError {
    (StatusCode::BAD_REQUEST, e.to_string())
}

fn find(app: &App, session: &str) -> Result<Arc<Conn>, HttpError> {
    let conns = app.conns.lock().unwrap();
    conns
        .get(session)
        .and_then(Weak::upgrade)
        .ok_or((StatusCode::NOT_FOUND, "This session has ended".into()))
}

async fn download(
    State(app): State<Arc<App>>,
    Query(q): Query<FileQuery>,
) -> Result<Response, HttpError> {
    let conn = find(&app, &q.session)?;
    let meta = conn.sftp.metadata(q.path.as_str()).await.map_err(bad)?;
    if !meta.file_type().is_file() {
        return Err(bad("Only regular files can be downloaded"));
    }
    let file = conn.sftp.open(q.path.as_str()).await.map_err(bad)?;
    let name: String =
        q.path
            .rsplit('/')
            .next()
            .unwrap_or("file")
            .bytes()
            .fold(String::new(), |mut out, b| {
                if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                    out.push(b as char)
                } else {
                    out.push_str(&format!("%{b:02X}"))
                }
                out
            });
    // Always an attachment: a remote page must never run on our origin.
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename*=UTF-8''{name}"),
        ),
    ];
    Ok((
        headers,
        Body::from_stream(ReaderStream::with_capacity(file, 64 * 1024)),
    )
        .into_response())
}

/// Uploads to a temporary sibling first, so that an interrupted transfer never
/// leaves a half-written file under the real name.
async fn upload(
    State(app): State<Arc<App>>,
    Query(q): Query<FileQuery>,
    body: Body,
) -> Result<StatusCode, HttpError> {
    let conn = find(&app, &q.session)?;
    let sftp = &conn.sftp;
    let existing = sftp.metadata(q.path.as_str()).await.ok();
    if existing.is_some() && !q.overwrite {
        return Err((
            StatusCode::CONFLICT,
            "A file with this name already exists".into(),
        ));
    }
    if existing.as_ref().is_some_and(|m| !m.file_type().is_file()) {
        return Err(bad("Only regular files can be replaced"));
    }
    let part = format!("{}.{}.part", q.path, &random_token()[..8]);
    let result = async {
        let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE;
        let mut file = sftp
            .open_with_flags(part.as_str(), flags)
            .await
            .map_err(bad)?;
        let mut reader = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
        tokio::io::copy_buf(&mut reader, &mut file)
            .await
            .map_err(bad)?;
        file.shutdown().await.map_err(bad)?;
        if let Some(old) = &existing {
            let mut mode = FileAttributes::empty();
            mode.permissions = old.permissions;
            sftp.set_metadata(part.as_str(), mode).await.map_err(bad)?;
            if !sftp
                .posix_rename(part.as_str(), q.path.as_str())
                .await
                .map_err(bad)?
            {
                return Err(bad(
                    "This server cannot replace files safely. Delete the old one first",
                ));
            }
        } else {
            sftp.rename(part.as_str(), q.path.as_str())
                .await
                .map_err(bad)?;
        }
        Ok(StatusCode::CREATED)
    }
    .await;
    if result.is_err() {
        let _ = sftp.remove_file(part.as_str()).await;
    }
    result
}
