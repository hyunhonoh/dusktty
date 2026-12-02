//! Panes that are shells on another machine, over SSH (russh) on a tokio runtime.
//!
//! One login per destination: further panes to the same place (a split of a remote
//! pane, a layout naming the host twice) open another shell channel on the connection
//! already there.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::agent::client::AgentClient;
use russh::keys::agent::AgentIdentity;
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{cipher, kex, mac, ChannelMsg, Disconnect, MethodKind, Preferred};
use russh_sftp::client::SftpSession;
use tokio::sync::{mpsc, oneshot, Notify};

use crate::lang::t;
use crate::backend::{Cmd, Event, Size};
use crate::hosts::{self, Strict};
use crate::tunnel;

/// Where to connect: a `~/.ssh/config` name or an address, with what the command line
/// or the user added. The password (PuTTY's `-pw`) stays in memory only.
#[derive(Clone, PartialEq)]
pub struct Spec {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub password: Option<String>,
    /// Whose `~/.ssh` it reads (`ssh-config = auto` follows the pane it was opened
    /// from); `None` until it is opened.
    pub home: Option<crate::wsl::SshConfig>,
}

impl fmt::Debug for Spec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Spec({})", self.destination())
    }
}

impl Spec {
    /// `[user@]host[:port]`, or `[user@][address]:port` for IPv6.
    pub fn parse(text: &str) -> Option<Spec> {
        let text = text.trim();
        let (user, rest) = match text.rsplit_once('@') {
            Some((user, rest)) if !user.is_empty() => (Some(user.to_string()), rest),
            Some(_) => return None,
            None => (None, text),
        };
        let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
            let (host, after) = inner.split_once(']')?;
            let port = match after.strip_prefix(':') {
                Some(p) => Some(p.parse().ok()?),
                None if after.is_empty() => None,
                None => return None,
            };
            (host, port)
        } else {
            match rest.split_once(':') {
                Some((host, port)) if !port.contains(':') => (host, Some(port.parse().ok()?)),
                // More than one colon: a bare IPv6 address.
                Some(_) => (rest, None),
                None => (rest, None),
            }
        };
        if host.is_empty() || host.contains(char::is_whitespace) {
            return None;
        }
        Some(Spec { host: host.to_string(), user, port, password: None, home: None })
    }

    /// The destination as written back to a layout and shown on a tab, never the password.
    pub fn destination(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        let mut out = match &self.user {
            Some(user) => format!("{user}@{host}"),
            None => host,
        };
        if let Some(port) = self.port {
            out.push_str(&format!(":{port}"));
        }
        out
    }
}

type Events = mpsc::Sender<Event>;

/// One pane's ends of the channels: what the shell sends it, what it sends the shell.
pub struct Pane {
    pub events: Events,
    pub cmds: mpsc::UnboundedReceiver<Cmd>,
}

/// What the panes ask of their connection.
enum Request {
    /// Another shell.
    Pane(Pane),
    /// An SFTP session on a channel of its own, for moving files.
    Sftp(oneshot::Sender<Result<SftpSession, String>>),
    /// A port forwarded by hand, while the connection is open.
    Forward(hosts::Forward, oneshot::Sender<Result<(), String>>),
    /// Stops the forward on this local address and port.
    Unforward(String, u16, oneshot::Sender<bool>),
    /// The forwards open now, from the config or by hand.
    Forwards(oneshot::Sender<Vec<hosts::Forward>>),
}

impl Request {
    /// The connection can't serve it: say why to whoever asked.
    async fn refuse(self, reason: &str) {
        match self {
            Request::Pane(pane) => {
                let _ = pane.events.send(Event::Disconnected(reason.into())).await;
            }
            Request::Sftp(reply) => {
                let _ = reply.send(Err(reason.into()));
            }
            Request::Forward(_, reply) => {
                let _ = reply.send(Err(reason.into()));
            }
            Request::Unforward(_, _, reply) => {
                let _ = reply.send(false);
            }
            Request::Forwards(reply) => {
                let _ = reply.send(Vec::new());
            }
        }
    }
}

/// A pane's hold on its connection. The connection ends when the last pane on it closes.
#[derive(Clone)]
pub struct Connection(mpsc::UnboundedSender<Request>);

impl Connection {
    fn open(&self, pane: Pane) {
        if let Err(mpsc::error::SendError(Request::Pane(pane))) = self.0.send(Request::Pane(pane)) {
            let _ = pane.events.try_send(Event::Disconnected(t!("ssh.dropped_no_shell").into()));
        }
    }

    /// An SFTP session on this connection, once it is logged in: no second login.
    pub async fn sftp(&self) -> Result<SftpSession, String> {
        let (reply, answer) = oneshot::channel();
        self.0.send(Request::Sftp(reply)).map_err(|_| t!("ssh.dropped").to_string())?;
        answer.await.map_err(|_| t!("ssh.dropped").to_string())?
    }

    /// Starts forwarding a local port over this connection (as `LocalForward` or
    /// `DynamicForward` would), until it is stopped or the connection ends.
    pub async fn forward(&self, forward: hosts::Forward) -> Result<(), String> {
        let (reply, answer) = oneshot::channel();
        self.0.send(Request::Forward(forward, reply)).map_err(|_| t!("ssh.dropped").to_string())?;
        answer.await.map_err(|_| t!("ssh.dropped").to_string())?
    }

    /// Stops the forward listening on `bind:port`; whether there was one.
    pub async fn unforward(&self, bind: String, port: u16) -> bool {
        let (reply, answer) = oneshot::channel();
        self.0.send(Request::Unforward(bind, port, reply)).is_ok() && answer.await.unwrap_or(false)
    }

    /// The forwards open on this connection now.
    pub async fn forwards(&self) -> Vec<hosts::Forward> {
        let (reply, answer) = oneshot::channel();
        if self.0.send(Request::Forwards(reply)).is_err() {
            return Vec::new();
        }
        answer.await.unwrap_or_default()
    }
}

/// Runs `task` on the SSH runtime (file transfers, which outlive the call that starts them).
pub fn spawn(task: impl std::future::Future<Output = ()> + Send + 'static) {
    runtime().spawn(task);
}

async fn open_sftp(handle: &client::Handle<Client>) -> Result<SftpSession, String> {
    let channel = handle.channel_open_session().await.map_err(|e| t!("ssh.sftp_channel", error = e))?;
    channel.request_subsystem(true, "sftp").await.map_err(|e| t!("ssh.sftp_subsystem", error = e))?;
    SftpSession::new(channel.into_stream()).await.map_err(|e| t!("ssh.sftp_start", error = e))
}

/// Connections by destination, for more panes to the same place. Weak, so they don't
/// keep a connection open after its last pane.
static CONNECTIONS: Mutex<Option<HashMap<String, mpsc::WeakUnboundedSender<Request>>>> = Mutex::new(None);

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("dusktty-ssh")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

/// A shell at `spec` for `pane`: on the connection already open there, else on a new one
/// that logs in by talking to the user through this pane.
pub fn open(spec: Spec, term: String, pane: Pane) -> Connection {
    let key = spec.destination();
    let mut connections = CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let connections = connections.get_or_insert_with(HashMap::new);
    connections.retain(|_, weak| weak.upgrade().is_some_and(|tx| !tx.is_closed()));
    if let Some(tx) = connections.get(&key).and_then(|weak| weak.upgrade()) {
        let connection = Connection(tx);
        connection.open(pane);
        return connection;
    }
    let (tx, more) = mpsc::unbounded_channel::<Request>();
    connections.insert(key, tx.downgrade());
    runtime().spawn(run(spec, term, pane, more));
    Connection(tx)
}

async fn run(spec: Spec, term: String, first: Pane, mut more: mpsc::UnboundedReceiver<Request>) {
    let dead = Arc::new(Notify::new());
    let destination = spec.destination();
    crate::log::log!("ssh {destination}: connecting");
    let Session { handle, jumps, host } = match connect(spec, &first.events, dead.clone()).await {
        Ok(session) => {
            crate::log::log!("ssh {destination}: logged in");
            session
        }
        Err(reason) => {
            crate::log::log!("ssh {destination}: not connected: {reason}");
            let _ = first.events.send(Event::Disconnected(reason)).await;
            // Panes asked for while logging in have nothing to run on.
            more.close();
            while let Some(request) = more.recv().await {
                request.refuse(t!("ssh.not_logged_in")).await;
            }
            return;
        }
    };
    // Said before the shell starts, so it stays above the server's first output.
    for problem in &host.problems {
        notice(&first.events, problem.clone()).await;
    }
    let (lines, open_ones) = tunnel::start(&handle, &host.forwards).await;
    let mut tunnels = Tunnels(open_ones);
    for line in lines {
        crate::log::log!("ssh {destination}: {line}");
        notice(&first.events, line).await;
    }
    let term: Arc<str> = term.into();
    // Keys typed between the login questions (a password retyped too early) must not
    // reach the shell. Only the pane's size is kept.
    let Pane { events, mut cmds } = first;
    let mut size = None;
    while let Ok(cmd) = cmds.try_recv() {
        if let Cmd::Resize(s) = cmd {
            size = Some(s);
        }
    }
    tokio::spawn(shell(handle.clone(), term.clone(), Pane { events, cmds }, size, false, dead.clone()));
    loop {
        tokio::select! {
            request = more.recv() => match request {
                Some(Request::Pane(pane)) => {
                    tokio::spawn(shell(handle.clone(), term.clone(), pane, None, true, dead.clone()));
                }
                Some(Request::Sftp(reply)) => {
                    let handle = handle.clone();
                    tokio::spawn(async move {
                        let _ = reply.send(open_sftp(&handle).await);
                    });
                }
                Some(Request::Forward(forward, reply)) => {
                    let taken = tunnels.0.iter().any(|(f, _)| f.bind == forward.bind && f.port == forward.port);
                    let result = if taken {
                        Err(t!("forward.taken").to_string())
                    } else {
                        tunnel::open(&handle, &forward).await.map(|task| tunnels.0.push((forward.clone(), task)))
                    };
                    crate::log::log!("ssh {destination}: forward {}: {}", forward.describe(), if result.is_ok() { "open" } else { "failed" });
                    let _ = reply.send(result);
                }
                Some(Request::Unforward(bind, port, reply)) => {
                    let at = tunnels.0.iter().position(|(f, _)| f.bind == bind && f.port == port);
                    if let Some(at) = at {
                        let (forward, task) = tunnels.0.remove(at);
                        task.abort();
                        crate::log::log!("ssh {destination}: forward {}: closed", forward.describe());
                    }
                    let _ = reply.send(at.is_some());
                }
                Some(Request::Forwards(reply)) => {
                    let _ = reply.send(tunnels.0.iter().map(|(f, _)| f.clone()).collect());
                }
                // Every pane on it closed.
                None => break,
            },
            () = dead.notified() => {
                crate::log::log!("ssh {destination}: connection dropped");
                // A pane opened from now on connects anew.
                more.close();
                while let Some(request) = more.recv().await {
                    request.refuse(t!("ssh.dropped")).await;
                }
                return;
            }
        }
    }
    crate::log::log!("ssh {destination}: closed (no panes left)");
    let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
    for jump in jumps.iter().rev() {
        let _ = jump.disconnect(Disconnect::ByApplication, "", "").await;
    }
}

/// A logged-in connection, with the ones to the jump hosts it runs through.
struct Session {
    handle: Arc<client::Handle<Client>>,
    /// First hop first; they have to stay open under the connection.
    jumps: Vec<client::Handle<Client>>,
    /// The destination's `~/.ssh/config` lines, for its tunnels.
    host: hosts::Host,
}

/// The tunnels' listeners, closed with the connection so the ports are free for the
/// next one.
struct Tunnels(Vec<(hosts::Forward, tokio::task::JoinHandle<()>)>);

impl Drop for Tunnels {
    fn drop(&mut self) {
        for (_, task) in &self.0 {
            task.abort();
        }
    }
}

/// One server on the way: what `~/.ssh/config` says about it, and how to log in.
struct Hop {
    /// As named (`node1`), for messages.
    label: String,
    host: hosts::Host,
    /// Whose `~/.ssh` it reads.
    home: crate::wsl::SshHome,
    port: u16,
    user: String,
    password: Option<String>,
}

impl Hop {
    fn new(spec: &Spec, home: &crate::wsl::SshHome) -> Result<Hop, String> {
        let host = hosts::resolve(home, &spec.host);
        let port = spec.port.or(host.port).unwrap_or(22);
        let user = spec
            .user
            .clone()
            .or_else(|| host.user.clone())
            .or_else(|| home.user.clone())
            .ok_or(t!("ssh.no_user"))?;
        Ok(Hop { label: spec.destination(), host, home: home.clone(), port, user, password: spec.password.clone() })
    }
}

/// russh's safe defaults, with the older algorithms PuTTY still speaks appended at
/// the lowest priority: a server that offers anything newer gets that, and an old one
/// (DSA host key, SHA-1 Diffie-Hellman, CBC and 3DES ciphers) can still be reached.
fn preferred() -> Preferred {
    let defaults = Preferred::default();

    let mut kex_list = defaults.kex.to_vec();
    let at = kex_list.iter().position(|k| *k == kex::EXTENSION_SUPPORT_AS_CLIENT).unwrap_or(kex_list.len());
    kex_list.splice(at..at, [kex::DH_GEX_SHA1, kex::DH_G14_SHA1, kex::DH_G1_SHA1]);

    let mut ciphers = defaults.cipher.to_vec();
    ciphers.extend([cipher::AES_256_CBC, cipher::AES_192_CBC, cipher::AES_128_CBC, cipher::TRIPLE_DES_CBC]);

    let mut macs = defaults.mac.to_vec();
    macs.extend([mac::HMAC_SHA1_ETM, mac::HMAC_SHA1]);

    let mut host_keys = defaults.key.to_vec();
    host_keys.push(keys::Algorithm::Dsa);

    Preferred { kex: kex_list.into(), key: host_keys.into(), cipher: ciphers.into(), mac: macs.into(), ..defaults }
}

/// How long to wait for a server (or a jump host's way to it) to answer at all.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Log in to `spec`, through its `ProxyJump` hosts if it has any. Each hop is reached
/// over a channel of the one before (`direct-tcpip`) and logs in with its own keys and
/// answers; `-pw` is only ever offered to the destination.
async fn connect(spec: Spec, events: &Events, dead: Arc<Notify>) -> Result<Session, String> {
    // A WSL distribution's `~/.ssh` is read first off the runtime's few threads: it may
    // take starting WSL, and the other connections' traffic would wait for it.
    let from = spec.home.clone().unwrap_or_default();
    let home = {
        let from = from.clone();
        tokio::task::spawn_blocking(move || crate::wsl::ssh_home(&from)).await.map_err(|e| e.to_string())?
    };
    // Not Windows' own config and keys instead, with other host key rules.
    if let Some(why) = crate::wsl::ssh_home_problem(&from) {
        return Err(t!("ssh.wsl_unreadable", why = why));
    }
    let target = Hop::new(&spec, &home)?;
    let mut hops = Vec::new();
    if let Some(list) = &target.host.proxy_jump {
        for item in list.split(',') {
            let jump = Spec::parse(item).ok_or_else(|| t!("ssh.bad_jump", item = item))?;
            // A jump host's own ProxyJump isn't followed.
            hops.push(Hop { password: None, ..Hop::new(&jump, &home)? });
        }
        let names: Vec<&str> = hops.iter().map(|h| h.label.as_str()).collect();
        notice(events, t!("ssh.via", jumps = names.join(" → "), target = target.label)).await;
    }
    let host = target.host.clone();
    hops.push(target);

    let config = Arc::new(client::Config {
        preferred: preferred(),
        // russh's default minimum of 3072 fails on servers whose group-exchange moduli
        // stop at 2048 bits; 2048 is as low as it goes.
        gex: client::GexParams::new(2048, 4096, 8192).map_err(|e| e.to_string())?,
        // Keeps idle sessions from being dropped by firewalls, and notices a dead
        // connection (sleep, a VM stopped) after three unanswered probes.
        keepalive_interval: Some(Duration::from_secs(30)),
        ..Default::default()
    });
    let mut through: Vec<client::Handle<Client>> = Vec::new();
    for hop in &hops {
        let failed = |e: &dyn fmt::Display| t!("ssh.connect_failed", host = hop.label, error = e);
        // Only reaching the server is timed: the login after it may wait on the user
        // (a host key to accept, a password).
        let mut handle = match through.last() {
            None => {
                let address = (hop.host.hostname.as_str(), hop.port);
                let socket = match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(address)).await {
                    Ok(Ok(socket)) => socket,
                    Ok(Err(e)) => return Err(failed(&unreachable(&e))),
                    Err(_) => return Err(failed(&t!("ssh.no_answer"))),
                };
                // Keystrokes go out as typed, not gathered into fewer packets.
                let _ = socket.set_nodelay(true);
                handshake(config.clone(), socket, hop, events, &dead).await?
            }
            Some(previous) => {
                let open = previous.channel_open_direct_tcpip(hop.host.hostname.as_str(), hop.port.into(), "127.0.0.1", 0);
                let channel = match tokio::time::timeout(CONNECT_TIMEOUT, open).await {
                    Ok(Ok(channel)) => channel,
                    // The hop before couldn't reach it (refused, no such name there).
                    Ok(Err(e)) => return Err(failed(&t!("ssh.jump_unreachable", error = e))),
                    Err(_) => return Err(failed(&t!("ssh.no_answer"))),
                };
                handshake(config.clone(), channel.into_stream(), hop, events, &dead).await?
            }
        };
        authenticate(&mut handle, &hop.user, &hop.host, &hop.home, hop.password.clone(), events).await.map_err(|e| {
            if through.is_empty() && hops.len() == 1 { e } else { format!("{}: {e}", hop.label) }
        })?;
        through.push(handle);
    }
    let handle = through.pop().expect("the destination is the last hop");
    Ok(Session { handle: Arc::new(handle), jumps: through, host })
}

/// Why a server couldn't be reached, in the words a person would use, with what to
/// check; the system's own message for anything else.
fn unreachable(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::ConnectionRefused => t!("ssh.refused").into(),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => t!("ssh.unreachable").into(),
        ErrorKind::TimedOut => t!("ssh.no_answer").into(),
        _ if e.to_string().contains("lookup address") => t!("ssh.no_such_host").into(),
        _ => e.to_string(),
    }
}

/// The SSH handshake on a stream to `hop`, its host key checked.
async fn handshake<R>(config: Arc<client::Config>, stream: R, hop: &Hop, events: &Events, dead: &Arc<Notify>) -> Result<client::Handle<Client>, String>
where
    R: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let handler = Client {
        hostname: hop.host.hostname.clone(),
        port: hop.port,
        known_hosts: hop.host.known_hosts.clone(),
        strict: hop.host.strict,
        events: events.clone(),
        dead: dead.clone(),
    };
    match client::connect_stream(config, stream, handler).await {
        Ok(handle) => Ok(handle),
        // The reason (a changed key, an answer of no) is already on the screen.
        Err(russh::Error::UnknownKey) => Err(t!("ssh.key_refused", host = hop.label)),
        // What the server offers, rather than russh's two long lists in English.
        Err(russh::Error::NoCommonAlgo { kind, theirs, .. }) => {
            let kind = match kind {
                russh::AlgorithmKind::Kex => t!("ssh.algo_kex"),
                russh::AlgorithmKind::Key => t!("ssh.algo_key"),
                russh::AlgorithmKind::Cipher => t!("ssh.algo_cipher"),
                russh::AlgorithmKind::Mac => t!("ssh.algo_mac"),
                russh::AlgorithmKind::Compression => t!("ssh.algo_compression"),
            };
            Err(t!("ssh.no_common", host = hop.label, kind = kind, theirs = theirs.join(", ")))
        }
        Err(e) => Err(t!("ssh.connect_failed", host = hop.label, error = e)),
    }
}

/// One shell in its own session channel, until it exits or its pane closes.
/// `size` is the pane's size when already known. `extra` is any shell after the
/// first, which some servers refuse.
async fn shell(handle: Arc<client::Handle<Client>>, term: Arc<str>, pane: Pane, size: Option<Size>, extra: bool, dead: Arc<Notify>) {
    let Pane { events, cmds } = pane;
    let event = match run_shell(&handle, &term, &events, cmds, size, extra).await {
        Ended::Exited => Event::Exited,
        Ended::Closed(reason) => Event::Closed(reason),
        Ended::Dropped(reason) => {
            dead.notify_one();
            Event::Disconnected(reason)
        }
    };
    let _ = events.send(event).await;
}

enum Ended {
    /// `exit`: the pane closes.
    Exited,
    /// The server ended the shell right away, or wouldn't start one; the pane says why.
    Closed(String),
    /// The connection went away under it; Enter connects again.
    Dropped(String),
}

/// A shell that ends this soon after starting probably had something to say
/// (an expired account, a failing profile), so its pane stays open.
const BRIEF: Duration = Duration::from_secs(5);
/// How long a shell after the first may stay silent before it counts as not served.
const SILENCE: Duration = Duration::from_secs(10);

async fn run_shell(
    handle: &client::Handle<Client>,
    term: &str,
    events: &Events,
    mut cmds: mpsc::UnboundedReceiver<Cmd>,
    size: Option<Size>,
    extra: bool,
) -> Ended {
    // The pty is sized from the pane, so wait for its first layout.
    // Keystrokes typed in the meantime are sent once the shell is up.
    let mut early_input = Vec::new();
    let size = match size {
        Some(size) => size,
        None => loop {
            match cmds.recv().await {
                Some(Cmd::Resize(size)) => break size,
                Some(Cmd::Input(bytes)) => early_input.extend(bytes),
                None => return Ended::Exited,
            }
        },
    };
    let refused = |what: &str, e: russh::Error| {
        if handle.is_closed() {
            Ended::Dropped(t!("ssh.dropped").into())
        } else {
            Ended::Closed(format!("{what}: {e}"))
        }
    };

    let channel = match handle.channel_open_session().await {
        Ok(channel) => channel,
        Err(e) => return refused(t!("ssh.shell_channel"), e),
    };
    if let Err(e) = channel.request_pty(false, term, size.cols.into(), size.rows.into(), size.width_px, size.height_px, &[]).await {
        return refused(t!("ssh.pty"), e);
    }
    if let Err(e) = channel.request_shell(true).await {
        return refused(t!("ssh.shell"), e);
    }

    // Writes wait for the server's receive window, which only opens while incoming
    // data keeps being read. So writing happens in its own task, never in the read loop.
    let (mut reader, writer) = channel.split();
    let (to_writer, mut outgoing) = mpsc::unbounded_channel::<Cmd>();
    tokio::spawn(async move {
        while let Some(cmd) = outgoing.recv().await {
            match cmd {
                Cmd::Input(bytes) => {
                    if writer.data(&bytes[..]).await.is_err() {
                        break;
                    }
                }
                Cmd::Resize(s) => {
                    let _ = writer.window_change(s.cols.into(), s.rows.into(), s.width_px, s.height_px).await;
                }
            }
        }
        // The pane was closed: end this shell, leave the connection to the others.
        let _ = writer.close().await;
    });
    if !early_input.is_empty() {
        let _ = to_writer.send(Cmd::Input(early_input));
    }

    let started = Instant::now();
    let mut exit_status = None;
    // The server ended the shell itself, as opposed to the connection going away.
    let mut ended = false;
    let mut to_writer = Some(to_writer);
    // Some servers say yes to a second shell but only ever serve the first; don't
    // leave an empty pane waiting forever.
    let silence = tokio::time::sleep(SILENCE);
    tokio::pin!(silence);
    let mut heard = false;
    loop {
        tokio::select! {
            () = &mut silence, if extra && !heard => {
                return Ended::Closed(t!("ssh.shell_silent").into());
            }
            msg = reader.wait() => match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    heard = true;
                    if events.send(Event::Output(data.to_vec())).await.is_err() {
                        // The pane is gone; the writer task closes the channel.
                        return Ended::Exited;
                    }
                }
                // The answer to the shell request.
                Some(ChannelMsg::Failure) if !heard => return Ended::Closed(t!("ssh.shell_refused").into()),
                Some(ChannelMsg::ExitStatus { exit_status: code }) => {
                    exit_status = Some(code);
                    ended = true;
                }
                Some(ChannelMsg::Eof) => {
                    ended = true;
                    // The exit status may come after the end of output; give it a moment.
                    let rest = async {
                        while let Some(msg) = reader.wait().await {
                            match msg {
                                ChannelMsg::ExitStatus { exit_status: code } => exit_status = Some(code),
                                ChannelMsg::Close => break,
                                _ => {}
                            }
                        }
                    };
                    let _ = tokio::time::timeout(Duration::from_secs(1), rest).await;
                    break;
                }
                Some(ChannelMsg::Close) => {
                    ended = true;
                    break;
                }
                None => break,
                _ => {}
            },
            cmd = cmds.recv(), if to_writer.is_some() => match cmd {
                Some(cmd) => {
                    if let Some(w) = &to_writer {
                        let _ = w.send(cmd);
                    }
                }
                // The pane was closed; the writer task closes the channel.
                None => to_writer = None,
            },
        }
    }
    if to_writer.is_none() {
        return Ended::Exited;
    }
    if !ended {
        return Ended::Dropped(t!("ssh.dropped").into());
    }
    if started.elapsed() > BRIEF {
        return Ended::Exited;
    }
    Ended::Closed(match exit_status {
        Some(code) => t!("ssh.ended_code", code = code),
        None => t!("ssh.ended").into(),
    })
}

/// What the server will still take, in OpenSSH's order: keys (the agent's, then the
/// files), then keyboard-interactive or a password typed in the pane. A password given
/// on the command line goes first, as PuTTY's `-pw` does.
async fn authenticate(
    handle: &mut client::Handle<Client>,
    user: &str,
    host: &hosts::Host,
    home: &crate::wsl::SshHome,
    password: Option<String>,
    events: &Events,
) -> Result<(), String> {
    let failed = |e: russh::Error| t!("ssh.login_error", error = e);
    let mut allowed: Vec<MethodKind> = match handle.authenticate_none(user).await.map_err(failed)? {
        AuthResult::Success => return Ok(()),
        AuthResult::Failure { remaining_methods, .. } => remaining_methods.to_vec(),
    };
    // A method was accepted but the server wants another as well (a key, then a code).
    let mut partial = false;

    if let Some(pw) = &password {
        if allowed.contains(&MethodKind::Password) {
            if take(handle.authenticate_password(user, pw).await.map_err(failed)?, &mut allowed, &mut partial) {
                return Ok(());
            }
            if !partial && !allowed.contains(&MethodKind::KeyboardInteractive) {
                notice(events, t!("ssh.pw_failed")).await;
            }
        }
    }

    if allowed.contains(&MethodKind::PublicKey) {
        let mut tried: Vec<PublicKey> = Vec::new();
        let files = key_files(host, home);
        // `IdentitiesOnly`: the agent may sign, but only for the keys named.
        let wanted: Vec<PublicKey> = files.iter().filter_map(|f| public_key(f)).collect();
        #[cfg(unix)]
        let agent = AgentClient::connect_env().await;
        // Windows' own OpenSSH agent listens on a named pipe; without it, PuTTY's
        // Pageant, where PuTTY users keep their keys.
        #[cfg(windows)]
        let agent = match AgentClient::connect_named_pipe(
            std::env::var("SSH_AUTH_SOCK")
                .ok()
                .filter(|sock| sock.starts_with(r"\\"))
                .unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".into()),
        )
        .await
        {
            Ok(agent) => Ok(agent.dynamic()),
            Err(_) => AgentClient::connect_pageant().await.map(AgentClient::dynamic),
        };
        if let Ok(mut agent) = agent {
            let identities = agent.request_identities().await.unwrap_or_default();
            for identity in identities {
                let AgentIdentity::PublicKey { key, .. } = identity else { continue };
                if host.identities_only && !wanted.contains(&key) {
                    continue;
                }
                let hash = rsa_hash(handle, &key).await;
                tried.push(key.clone());
                match handle.authenticate_publickey_with(user, key, hash, &mut agent).await {
                    Ok(result) => {
                        if take(result, &mut allowed, &mut partial) {
                            return Ok(());
                        }
                        if partial || !allowed.contains(&MethodKind::PublicKey) {
                            break;
                        }
                    }
                    Err(_) => continue,
                }
            }
        }
        for file in files {
            if partial || !allowed.contains(&MethodKind::PublicKey) {
                break;
            }
            if public_key(&file).is_some_and(|k| tried.contains(&k)) {
                continue;
            }
            let Some(key) = load_key(&file, events).await? else { continue };
            let public = key.public_key().clone();
            let hash = rsa_hash(handle, &public).await;
            tried.push(public);
            let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
            if take(handle.authenticate_publickey(user, key).await.map_err(failed)?, &mut allowed, &mut partial) {
                return Ok(());
            }
        }
    }

    // The given password answers the first hidden keyboard-interactive prompt.
    let mut unused_password = password.filter(|_| !partial);
    for attempt in 0..3 {
        if attempt > 0 {
            notice(events, t!("ssh.retry")).await;
        }
        let mut asked = false;
        if allowed.contains(&MethodKind::KeyboardInteractive) {
            let mut response = handle.authenticate_keyboard_interactive_start(user, None).await.map_err(failed)?;
            loop {
                match response {
                    KeyboardInteractiveAuthResponse::Success => return Ok(()),
                    KeyboardInteractiveAuthResponse::Failure { remaining_methods, .. } => {
                        allowed = remaining_methods.to_vec();
                        break;
                    }
                    KeyboardInteractiveAuthResponse::InfoRequest { name, instructions, prompts } => {
                        for text in [name, instructions] {
                            if !text.is_empty() {
                                notice(events, printable(&text)).await;
                            }
                        }
                        let mut answers = Vec::with_capacity(prompts.len());
                        for prompt in prompts {
                            let answer = match (prompt.echo, unused_password.take()) {
                                (false, Some(pw)) => pw,
                                (_, pw) => {
                                    unused_password = pw;
                                    asked = true;
                                    ask(events, printable(&prompt.prompt), prompt.echo).await.ok_or(t!("ssh.cancelled"))?
                                }
                            };
                            answers.push(answer);
                        }
                        response = handle.authenticate_keyboard_interactive_respond(answers).await.map_err(failed)?;
                    }
                }
            }
        }
        // Don't ask twice in one round when the server took a keyboard-interactive answer.
        if asked && allowed.contains(&MethodKind::KeyboardInteractive) {
            continue;
        }
        if allowed.contains(&MethodKind::Password) {
            let pw = ask(events, format!("{user}@{}'s password: ", host.hostname), false).await.ok_or(t!("ssh.cancelled"))?;
            if take(handle.authenticate_password(user, pw).await.map_err(failed)?, &mut allowed, &mut partial) {
                return Ok(());
            }
        } else if !allowed.contains(&MethodKind::KeyboardInteractive) {
            if allowed.contains(&MethodKind::PublicKey) {
                return Err(t!("ssh.no_key_accepted").into());
            }
            let names: Vec<&str> = allowed.iter().map(<&str>::from).collect();
            return Err(t!("ssh.methods", methods = names.join(", ")));
        }
    }
    Err(t!("ssh.login_failed").into())
}

/// Whether that logged in; if not, what the server still takes.
fn take(result: AuthResult, allowed: &mut Vec<MethodKind>, partial: &mut bool) -> bool {
    match result {
        AuthResult::Success => true,
        AuthResult::Failure { remaining_methods, partial_success } => {
            *allowed = remaining_methods.to_vec();
            *partial |= partial_success;
            false
        }
    }
}

/// `IdentityFile`s that exist, else OpenSSH's default key files.
fn key_files(host: &hosts::Host, home: &crate::wsl::SshHome) -> Vec<std::path::PathBuf> {
    let files = if host.identity_files.is_empty() {
        ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|n| home.local(&format!("~/.ssh/{n}"))).collect()
    } else {
        host.identity_files.clone()
    };
    files.into_iter().filter(|f| f.is_file()).collect()
}

/// The key's `.pub` file beside it, to know a key without opening it.
fn public_key(file: &Path) -> Option<PublicKey> {
    let mut name = file.as_os_str().to_owned();
    name.push(".pub");
    let text = std::fs::read_to_string(name).ok()?;
    keys::parse_public_key_base64(text.split_whitespace().nth(1)?).ok()
}

/// A key file, asking for its passphrase in the pane when it has one. `None`: the file
/// isn't a key dusktty can read, or the user gave up on the passphrase.
async fn load_key(file: &Path, events: &Events) -> Result<Option<keys::PrivateKey>, String> {
    match keys::load_secret_key(file, None) {
        Ok(key) => return Ok(Some(key)),
        Err(keys::Error::KeyIsEncrypted) => {}
        Err(_) => return Ok(None),
    }
    for attempt in 0..3 {
        if attempt > 0 {
            notice(events, t!("ssh.bad_passphrase")).await;
        }
        let Some(pass) = ask(events, format!("Enter passphrase for key '{}': ", file.display()), false).await else {
            return Ok(None);
        };
        if let Ok(key) = keys::load_secret_key(file, Some(&pass)) {
            return Ok(Some(key));
        }
    }
    Ok(None)
}

/// The signature hash for an RSA key (SHA-2 where the server takes it); none for others.
async fn rsa_hash(handle: &client::Handle<Client>, key: &PublicKey) -> Option<HashAlg> {
    if !matches!(key.algorithm(), keys::Algorithm::Rsa { .. }) {
        return None;
    }
    handle.best_supported_rsa_hash().await.ok().flatten().flatten()
}

struct Client {
    hostname: String,
    port: u16,
    known_hosts: Vec<std::path::PathBuf>,
    strict: Strict,
    events: Events,
    dead: Arc<Notify>,
}

impl Client {
    /// The server shows a different key than the one remembered for it: someone may
    /// be in between, or the server was rebuilt (a lab VM made again). Like PuTTY, ask,
    /// with the whole word `yes` as the only way on; then the old key is replaced.
    async fn key_changed(&self, key: &PublicKey, path: &Path) -> bool {
        let fingerprint = key.fingerprint(HashAlg::Sha256);
        let warning = t!("ssh.key_changed", algorithm = key.algorithm(), fingerprint = fingerprint, path = path.display());
        notice(&self.events, warning).await;
        // OpenSSH never lets a changed key through under these; only a person may.
        if matches!(self.strict, Strict::Yes | Strict::AcceptNew) {
            notice(&self.events, t!("ssh.strict_changed")).await;
            return false;
        }
        let question = t!("ssh.replace_question");
        if !ask(&self.events, question, true).await.is_some_and(|a| yes(&a, true)) {
            return false;
        }
        let replaced = hosts::forget_host_key(path, &self.hostname, self.port)
            .map_err(|e| e.to_string())
            .and_then(|_| keys::known_hosts::learn_known_hosts_path(&self.hostname, self.port, key, path).map_err(|e| e.to_string()));
        if let Err(e) = replaced {
            notice(&self.events, t!("ssh.replace_failed", error = e)).await;
        }
        true
    }
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            notice(&self.events, t!("ssh.certificate")).await;
            return Ok(false);
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256);
        // As OpenSSH: any remembered key that matches lets it in; remembered keys that
        // all differ (of any type, so a server can't dodge by offering another kind)
        // mean the key changed.
        let mut remembered_in = None;
        for path in &self.known_hosts {
            match hosts::remembered(path, &self.hostname, self.port) {
                Ok(found) if found.revoked.contains(key) => {
                    notice(&self.events, t!("ssh.revoked", path = path.display())).await;
                    return Ok(false);
                }
                Ok(found) if found.keys.contains(key) => return Ok(true),
                Ok(found) if !found.keys.is_empty() && remembered_in.is_none() => remembered_in = Some(path.clone()),
                Ok(_) => {}
                Err(e) => notice(&self.events, t!("ssh.known_hosts_read", path = path.display(), error = e)).await,
            }
        }
        if let Some(path) = remembered_in {
            return Ok(self.key_changed(key, &path).await);
        }
        let accept = match self.strict {
            Strict::No => true,
            Strict::Yes => {
                notice(&self.events, t!("ssh.strict_new", fingerprint = fingerprint)).await;
                false
            }
            Strict::AcceptNew => true,
            Strict::Ask => {
                let question = t!("ssh.new_question", algorithm = key.algorithm(), fingerprint = fingerprint);
                ask(&self.events, question, true).await.is_some_and(|a| yes(&a, false))
            }
        };
        if accept {
            if let Some(path) = self.known_hosts.first().filter(|p| *p != Path::new("/dev/null")) {
                if let Err(e) = keys::known_hosts::learn_known_hosts_path(&self.hostname, self.port, key, path) {
                    notice(&self.events, t!("ssh.save_failed", error = e)).await;
                }
            }
        }
        Ok(accept)
    }

    async fn disconnected(&mut self, reason: client::DisconnectReason<Self::Error>) -> Result<(), Self::Error> {
        self.dead.notify_one();
        match reason {
            client::DisconnectReason::ReceivedDisconnect(_) => Ok(()),
            client::DisconnectReason::Error(e) => Err(e),
        }
    }
}

/// A yes to a question in the pane: `y`/`yes`, also typed with the Korean layout on
/// (`ㅛ`/`ㅛㄷㄴ`). With `whole`, only the whole word counts.
fn yes(answer: &str, whole: bool) -> bool {
    let answer = answer.trim().to_lowercase();
    match whole {
        true => matches!(answer.as_str(), "yes" | "ㅛㄷㄴ"),
        false => matches!(answer.as_str(), "y" | "yes" | "ㅛ" | "ㅛㄷㄴ"),
    }
}

/// Text from the server with control characters taken out, so it can't move the
/// cursor, set the clipboard or draw a fake dusktty line. Line breaks stay.
fn printable(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || !(c.is_control() || ('\u{80}'..='\u{9f}').contains(&c)))
        .collect()
}

async fn notice(events: &Events, text: impl Into<String>) {
    let _ = events.send(Event::Notice(text.into())).await;
}

async fn ask(events: &Events, text: impl Into<String>, echo: bool) -> Option<String> {
    let (reply, answer) = oneshot::channel();
    events.send(Event::Prompt { text: text.into(), echo, reply }).await.ok()?;
    answer.await.ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_algorithms_come_last() {
        let p = preferred();
        let names: Vec<&str> = p.kex.iter().map(|k| k.as_ref()).collect();
        let g1 = names.iter().position(|n| *n == "diffie-hellman-group1-sha1").unwrap();
        let modern = names.iter().position(|n| *n == "curve25519-sha256").unwrap();
        let ext = names.iter().position(|n| *n == "ext-info-c").unwrap();
        assert!(modern < g1 && g1 < ext);
        assert_eq!(p.cipher.first().map(|c| c.as_ref()), Preferred::default().cipher.first().map(|c| c.as_ref()));
        assert_eq!(p.cipher.last().map(|c| c.as_ref()), Some("3des-cbc"));
        assert_eq!(p.mac.last().map(|m| m.as_ref()), Some("hmac-sha1"));
        assert_eq!(p.key.last(), Some(&keys::Algorithm::Dsa));
        assert!(client::GexParams::new(2048, 4096, 8192).is_ok());
    }

    #[test]
    fn destinations() {
        let s = Spec::parse("root@node1:2222").unwrap();
        assert_eq!((s.user.as_deref(), s.host.as_str(), s.port), (Some("root"), "node1", Some(2222)));
        assert_eq!(s.destination(), "root@node1:2222");
        assert_eq!(Spec::parse("node2").unwrap().destination(), "node2");
        let v6 = Spec::parse("me@[::1]:22").unwrap();
        assert_eq!((v6.host.as_str(), v6.port), ("::1", Some(22)));
        assert_eq!(v6.destination(), "me@[::1]:22");
        assert_eq!(Spec::parse("fe80::1").unwrap().port, None);
        for bad in ["", "@host", "host:port", "two words", "[::1"] {
            assert!(Spec::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn answers_and_server_text() {
        assert!(yes(" Y ", false) && yes("ㅛ", false) && yes("yes", false) && !yes("n", false));
        assert!(yes("YES", true) && yes("ㅛㄷㄴ", true) && !yes("y", true));
        assert_eq!(printable("Code:\x1b]52;c;Y3VybA==\x07 \x1b[2J\u{9b}31m\r\nok"), "Code:]52;c;Y3VybA== [2J31m\nok");
    }

    #[test]
    fn password_stays_out_of_sight() {
        let s = Spec { password: Some("secret".into()), ..Spec::parse("me@host").unwrap() };
        assert!(!format!("{s:?}").contains("secret"));
        assert!(!s.destination().contains("secret"));
    }
}
