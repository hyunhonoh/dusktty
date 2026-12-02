//! A WSL pane's shell on a terminal of its own inside WSL, held by `dusktty-wsl`
//! (`wsl-relay/`, built into dusktty.exe for x86_64 and aarch64 and written out to
//! the local app data folder for WSL to run) and spoken to over wsl.exe's stdin and
//! stdout. Windows' pseudo console (ConPTY)
//! is left out: it drops keys it can't read and can't say which program is in front,
//! so a dropped ssh left its mouse reports on at the WSL prompt. When the relay
//! can't start, the pane falls back to ConPTY.
//!
//! Frames both ways are a kind byte, a little-endian u32 length and that many bytes;
//! `wsl-relay/src/main.rs` says what each kind carries.

// Only Windows runs WSL; the frames are tested everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub const INPUT: u8 = 1;
pub const SIZE: u8 = 2;

pub const OUTPUT: u8 = 1;
pub const STATE: u8 = 2;
pub const EXIT: u8 = 3;
pub const HELLO: u8 = 4;

/// What the relay last said about its terminal.
#[derive(Default)]
pub struct State {
    running: AtomicBool,
    password: AtomicBool,
    cwd: Mutex<Option<String>>,
    command: Mutex<Vec<String>>,
}

impl State {
    /// Whether a program other than the shell is in front.
    pub fn running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    /// Whether the terminal reads a line without echoing it: a password.
    pub fn password(&self) -> bool {
        self.password.load(Ordering::Relaxed)
    }

    /// The shell's folder, a Linux path.
    pub fn cwd(&self) -> Option<String> {
        self.cwd.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The command line of the program in front, empty when the shell is.
    pub fn command(&self) -> Vec<String> {
        self.command.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Takes in a STATE frame; true when a program has just given the terminal back.
    pub fn update(&self, payload: &[u8]) -> bool {
        let [running, password, rest @ ..] = payload else { return false };
        let mut words = rest.split(|&b| b == 0).map(|w| String::from_utf8_lossy(w).into_owned());
        let cwd = words.next().filter(|c| !c.is_empty());
        *self.cwd.lock().unwrap_or_else(|e| e.into_inner()) = cwd;
        *self.command.lock().unwrap_or_else(|e| e.into_inner()) = words.filter(|w| !w.is_empty()).collect();
        self.password.store(*password != 0, Ordering::Relaxed);
        let was = self.running.swap(*running != 0, Ordering::Relaxed);
        was && *running == 0
    }
}

pub fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// The first whole frame in `buf`, taken out of it.
pub fn take_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let len = u32::from_le_bytes(buf.get(1..5)?.try_into().ok()?) as usize;
    let payload = buf.get(5..5 + len)?.to_vec();
    let kind = buf[0];
    buf.drain(..5 + len);
    Some((kind, payload))
}

pub fn size_frame(size: crate::backend::Size) -> Vec<u8> {
    let px = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    let mut payload = Vec::with_capacity(8);
    for v in [size.cols, size.rows, px(size.width_px), px(size.height_px)] {
        payload.extend_from_slice(&v.to_le_bytes());
    }
    frame(SIZE, &payload)
}

#[cfg(windows)]
pub use windows::{run, Wsl};

#[cfg(windows)]
mod windows {
    use std::io::{Read, Write};
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{mpsc as std_mpsc, Arc};
    use std::thread;

    use tokio::sync::mpsc;

    use super::*;
    use crate::backend::{Cmd, Event, Size};
    use crate::lang::t;

    /// No console window for wsl.exe: it talks over pipes.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Run inside WSL: the relay for this machine's kind of processor, copied out of
    /// Windows' folders if WSL can't run it from there.
    const START: &str = r#"h="$(wslpath -u "$0")-$(uname -m)" || exit 127
[ -x "$h" ] || { c="${XDG_CACHE_HOME:-$HOME/.cache}/dusktty-wsl"; mkdir -p "${c%/*}" && cp "$h" "$c" && chmod +x "$c" && h="$c"; }
exec "$h" "$@""#;

    /// The relays this build carries, by what `uname -m` says in WSL.
    #[cfg(wsl_relay)]
    const RELAYS: &[(&str, &[u8])] = &[
        ("x86_64", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/wsl-relay/dist/dusktty-wsl-x86_64"))),
        ("aarch64", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/wsl-relay/dist/dusktty-wsl-aarch64"))),
    ];
    #[cfg(not(wsl_relay))]
    const RELAYS: &[(&str, &[u8])] = &[];

    /// A pane that only opens a shell in WSL.
    pub struct Wsl {
        distro: Option<String>,
        cwd: Option<String>,
    }

    impl Wsl {
        /// For a WSL shell (`wsl.exe -d Ubuntu --cd ~`) when this build has the relay.
        pub fn of(command: Option<&str>) -> Option<Wsl> {
            let (distro, cwd) = crate::wsl::shell_parts(command?)?;
            (!RELAYS.is_empty()).then_some(Wsl { distro, cwd })
        }
    }

    /// The relays written out where WSL can reach them, once a version: their path
    /// without the `-x86_64` ending.
    fn unpacked() -> Option<PathBuf> {
        static UNPACKED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
        UNPACKED
            .get_or_init(|| {
                let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
                let dir = local.join("dusktty").join("wsl-relay").join(env!("CARGO_PKG_VERSION"));
                std::fs::create_dir_all(&dir).ok()?;
                for (arch, bytes) in RELAYS {
                    let path = dir.join(format!("dusktty-wsl-{arch}"));
                    if std::fs::read(&path).ok().as_deref() != Some(*bytes) {
                        let part = path.with_extension("part");
                        std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &path)).ok()?;
                    }
                }
                Some(dir.join("dusktty-wsl"))
            })
            .clone()
    }

    /// Runs the pane through the relay. When it can't start, the commands come back
    /// for ConPTY to take over.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        wsl: &Wsl,
        term: &str,
        size: Size,
        early: &[Vec<u8>],
        state: Arc<State>,
        pid: &AtomicI32,
        events: mpsc::Sender<Event>,
        mut cmds: mpsc::UnboundedReceiver<Cmd>,
    ) -> Result<(), mpsc::UnboundedReceiver<Cmd>> {
        let Some(relay) = unpacked() else {
            crate::log::log!("WSL relay couldn't be written out: using ConPTY");
            return Err(cmds);
        };
        let mut command = Command::new("wsl.exe");
        if let Some(distro) = &wsl.distro {
            command.args(["-d", distro]);
        }
        command.args(["--cd", wsl.cwd.as_deref().unwrap_or("~"), "--exec", "sh", "-c", START]);
        command.arg(&relay).arg(term);
        command.args([size.cols, size.rows].map(|v| v.to_string()));
        command.args([size.width_px, size.height_px].map(|v| v.to_string()));
        command.arg(env!("CARGO_PKG_VERSION"));
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                crate::log::log!("WSL relay: wsl.exe didn't start ({e})");
                return Err(cmds);
            }
        };
        let (Some(mut stdin), Some(stdout), Some(mut stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            return Err(cmds);
        };
        let complaint = thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.by_ref().take(4096).read_to_string(&mut text);
            text
        });
        let (hello, greeted) = std_mpsc::channel();
        let output = events.clone();
        let reader = thread::Builder::new()
            .name("wsl-reader".into())
            .spawn(move || read(stdout, &state, &output, hello))
            .expect("relay thread");
        if greeted.recv() != Ok(true) {
            let _ = child.kill();
            let _ = child.wait();
            let why = complaint.join().unwrap_or_default();
            crate::log::log!("WSL relay didn't start, using ConPTY: {}", why.trim());
            return Err(cmds);
        }
        pid.store(child.id() as i32, Ordering::Relaxed);
        crate::log::log!("WSL shell started through the relay (wsl.exe pid {})", child.id());
        for bytes in early {
            let _ = stdin.write_all(&frame(INPUT, bytes));
        }
        let _ = stdin.flush();
        let waiter = thread::Builder::new()
            .name("wsl-wait".into())
            .spawn(move || {
                let _ = child.wait();
                let exited = reader.join().unwrap_or(false);
                let why = complaint.join().unwrap_or_default();
                let event = match exited {
                    true => Event::Exited,
                    false => Event::Closed(t!("pty.unknown_state", error = why.trim())),
                };
                let _ = events.blocking_send(event);
            })
            .expect("relay thread");
        while let Some(cmd) = cmds.blocking_recv() {
            let bytes = match cmd {
                Cmd::Input(bytes) => frame(INPUT, &bytes),
                Cmd::Resize(size) => size_frame(size),
            };
            // If the relay is gone the waiter says so.
            let _ = stdin.write_all(&bytes).and_then(|()| stdin.flush());
        }
        // The pane was closed: the end of its input tells the relay to hang up.
        drop(stdin);
        drop(waiter);
        Ok(())
    }

    /// Hands the relay's frames on until it ends; whether it said the shell exited.
    fn read(mut stdout: impl Read, state: &State, events: &mpsc::Sender<Event>, hello: std_mpsc::Sender<bool>) -> bool {
        let mut hello = Some(hello);
        let mut buf = vec![0; 64 * 1024];
        let mut frames = Vec::new();
        let mut exited = false;
        'reading: loop {
            let n = match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            frames.extend_from_slice(&buf[..n]);
            while let Some((kind, payload)) = take_frame(&mut frames) {
                let event = match kind {
                    HELLO => {
                        if let Some(hello) = hello.take() {
                            let _ = hello.send(true);
                        }
                        continue;
                    }
                    OUTPUT => Event::Output(payload),
                    // Before the output that follows: it may be the shell's prompt.
                    STATE if state.update(&payload) => Event::ProgramEnded,
                    EXIT => {
                        exited = true;
                        continue;
                    }
                    _ => continue,
                };
                if events.blocking_send(event).is_err() {
                    break 'reading;
                }
            }
        }
        if let Some(hello) = hello {
            let _ = hello.send(false);
        }
        exited
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_and_states() {
        let mut buf = frame(OUTPUT, b"hi");
        buf.extend(frame(STATE, b"\x01\x00/home/me\x00ssh\x00host\x00"));
        buf.extend_from_slice(&[EXIT, 4, 0]);
        assert_eq!(take_frame(&mut buf), Some((OUTPUT, b"hi".to_vec())));
        let (kind, payload) = take_frame(&mut buf).unwrap();
        assert_eq!(kind, STATE);
        let state = State::default();
        assert!(!state.update(&payload));
        assert!(state.running());
        assert_eq!(state.cwd().as_deref(), Some("/home/me"));
        assert_eq!(state.command(), ["ssh", "host"]);
        // Half a frame waits for the rest.
        assert_eq!(take_frame(&mut buf), None);
        assert!(state.update(b"\x00\x00/home/me\x00"));
        assert!(!state.running() && state.command().is_empty());
    }
}
