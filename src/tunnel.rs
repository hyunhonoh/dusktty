//! Ports on this machine carried over an SSH connection: `LocalForward` (each
//! connection goes to one place from the server) and `DynamicForward` (a SOCKS5
//! proxy, the client names the place). They live as long as the connection.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use russh::client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use crate::hosts::Forward;

/// Listens on every forward's port. What opened and what didn't, in a line each, for
/// the pane; the open ones with their tasks, to stop when the connection ends.
pub async fn start<H: client::Handler + 'static>(
    handle: &Arc<client::Handle<H>>,
    forwards: &[Forward],
) -> (Vec<String>, Vec<(Forward, JoinHandle<()>)>) {
    let mut lines = Vec::new();
    let mut open_ones = Vec::new();
    for forward in forwards {
        match open(handle, forward).await {
            Ok(task) => {
                lines.push(crate::lang::t!("tunnel.open", forward = forward.describe()));
                open_ones.push((forward.clone(), task));
            }
            Err(e) => lines.push(crate::lang::t!("tunnel.failed", forward = forward.describe(), error = e)),
        }
    }
    (lines, open_ones)
}

/// Listens on one forward's port; the task serves it until it is aborted.
pub async fn open<H: client::Handler + 'static>(handle: &Arc<client::Handle<H>>, forward: &Forward) -> Result<JoinHandle<()>, String> {
    let listener = TcpListener::bind((forward.bind.as_str(), forward.port)).await.map_err(|e| e.to_string())?;
    Ok(tokio::spawn(serve(listener, handle.clone(), forward.to.clone())))
}

async fn serve<H: client::Handler + 'static>(listener: TcpListener, handle: Arc<client::Handle<H>>, to: Option<(String, u16)>) {
    while let Ok((socket, peer)) = listener.accept().await {
        let _ = socket.set_nodelay(true);
        let handle = handle.clone();
        let to = to.clone();
        tokio::spawn(async move {
            match to {
                Some((host, port)) => {
                    let _ = carry(&handle, socket, peer, &host, port).await;
                }
                None => {
                    let _ = socks(&handle, socket, peer).await;
                }
            }
        });
    }
}

/// One connection, both ways, over a channel to `host:port` from the server.
async fn carry<H: client::Handler>(
    handle: &client::Handle<H>,
    mut socket: TcpStream,
    peer: SocketAddr,
    host: &str,
    port: u16,
) -> std::io::Result<()> {
    let channel = handle
        .channel_open_direct_tcpip(host, port.into(), peer.ip().to_string(), peer.port().into())
        .await
        .map_err(std::io::Error::other)?;
    let mut stream = channel.into_stream();
    tokio::io::copy_bidirectional(&mut socket, &mut stream).await?;
    Ok(())
}

/// A SOCKS5 CONNECT without authentication (RFC 1928), the place resolved on the server.
async fn socks<H: client::Handler>(handle: &client::Handle<H>, mut socket: TcpStream, peer: SocketAddr) -> std::io::Result<()> {
    // Greeting: version, then the authentication methods offered.
    let mut head = [0u8; 2];
    socket.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Ok(());
    }
    let mut methods = vec![0u8; head[1] as usize];
    socket.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        // No method we take.
        return socket.write_all(&[5, 0xff]).await;
    }
    socket.write_all(&[5, 0]).await?;

    // Request: version, command, reserved, address type, address, port.
    let mut request = [0u8; 4];
    socket.read_exact(&mut request).await?;
    let host = match request[3] {
        1 => {
            let mut ip = [0u8; 4];
            socket.read_exact(&mut ip).await?;
            Ipv4Addr::from(ip).to_string()
        }
        3 => {
            let len = socket.read_u8().await? as usize;
            let mut name = vec![0u8; len];
            socket.read_exact(&mut name).await?;
            String::from_utf8_lossy(&name).into_owned()
        }
        4 => {
            let mut ip = [0u8; 16];
            socket.read_exact(&mut ip).await?;
            Ipv6Addr::from(ip).to_string()
        }
        // Address type not supported.
        _ => return reply(&mut socket, 8).await,
    };
    let port = socket.read_u16().await?;
    if request[1] != 1 {
        // Only CONNECT; no BIND or UDP.
        return reply(&mut socket, 7).await;
    }
    let channel = match handle.channel_open_direct_tcpip(host, port.into(), peer.ip().to_string(), peer.port().into()).await {
        Ok(channel) => channel,
        // The server couldn't or wouldn't reach it: "host unreachable".
        Err(_) => return reply(&mut socket, 4).await,
    };
    reply(&mut socket, 0).await?;
    let mut stream = channel.into_stream();
    tokio::io::copy_bidirectional(&mut socket, &mut stream).await?;
    Ok(())
}

/// A SOCKS5 reply with no bound address to report.
async fn reply(socket: &mut TcpStream, code: u8) -> std::io::Result<()> {
    socket.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}
