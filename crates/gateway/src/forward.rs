//! Lets a program on this computer use the server's network, like `ssh -D`.
//! It ends together with the desktop that opened it.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use cssh_protocol::Failure;
use russh::{ChannelOpenFailure, ChannelStream};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::AbortHandle,
};

use crate::ssh::{Conn, fail};

const REACH_TIMEOUT: Duration = Duration::from_secs(20);
const GREET_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Proxy {
    pub port: u16,
    /// Turns true once the server has refused to forward connections at all.
    pub refused: watch::Receiver<bool>,
    task: AbortHandle,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Answers of SOCKS 5, see RFC 1928.
const OK: u8 = 0;
const NOT_ALLOWED: u8 = 2;
const UNREACHABLE: u8 = 4;
const REFUSED: u8 = 5;

async fn reach(
    conn: &Conn,
    host: &str,
    port: u16,
) -> Result<ChannelStream<russh::client::Msg>, u8> {
    let channel = conn
        .handle
        .channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0);
    match tokio::time::timeout(REACH_TIMEOUT, channel).await {
        Ok(Ok(channel)) => Ok(channel.into_stream()),
        Ok(Err(russh::Error::ChannelOpenFailure(
            ChannelOpenFailure::AdministrativelyProhibited,
        ))) => Err(NOT_ALLOWED),
        Ok(Err(_)) => Err(REFUSED),
        Err(_) => Err(UNREACHABLE),
    }
}

/// Reads where to connect to. Names stay names: the server looks them up.
async fn greet(socket: &mut TcpStream) -> std::io::Result<(String, u16)> {
    let odd = || std::io::Error::other("not SOCKS 5");
    let [version, methods] = [socket.read_u8().await?, socket.read_u8().await?];
    // Also ends web pages that try to talk to this port.
    if version != 5 {
        return Err(odd());
    }
    socket.read_exact(&mut vec![0; methods.into()]).await?;
    socket.write_all(&[5, 0]).await?;
    let mut head = [0u8; 4];
    socket.read_exact(&mut head).await?;
    let host = match head {
        [5, 1, _, 1] => Ipv4Addr::from(socket.read_u32().await?).to_string(),
        [5, 1, _, 4] => std::net::Ipv6Addr::from(socket.read_u128().await?).to_string(),
        [5, 1, _, 3] => {
            let mut name = vec![0; socket.read_u8().await?.into()];
            socket.read_exact(&mut name).await?;
            String::from_utf8(name).map_err(|_| odd())?
        }
        _ => return Err(odd()),
    };
    Ok((host, socket.read_u16().await?))
}

pub async fn open(conn: &Arc<Conn>) -> Result<Proxy, Failure> {
    // Loopback only, as for the gateway itself.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(fail)?;
    let port = listener.local_addr().map_err(fail)?.port();
    let conn = Arc::downgrade(conn);
    let (refuse, refused) = watch::channel(false);
    let task = tokio::spawn(async move {
        // Owns the open connections, so they end with the proxy.
        let mut open = tokio::task::JoinSet::new();
        loop {
            let mut socket = tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((socket, _)) => socket,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                },
                Some(_) = open.join_next() => continue,
            };
            let Some(conn) = conn.upgrade() else { return };
            let refuse = refuse.clone();
            open.spawn(async move {
                let _ = socket.set_nodelay(true);
                let Ok(Ok((host, port))) =
                    tokio::time::timeout(GREET_TIMEOUT, greet(&mut socket)).await
                else {
                    return;
                };
                let remote = reach(&conn, &host, port).await;
                drop(conn);
                let code = remote.as_ref().err().copied().unwrap_or(OK);
                if code == NOT_ALLOWED {
                    refuse.send_replace(true);
                }
                let sent = socket.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                if let (Ok(mut remote), Ok(())) = (remote, sent) {
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut remote).await;
                }
            });
        }
    });
    Ok(Proxy {
        port,
        refused,
        task: task.abort_handle(),
    })
}
