//! dusktty-wsl: runs the user's shell on a terminal of its own inside WSL and relays
//! it to dusktty over stdin and stdout. A WSL pane then doesn't go through Windows'
//! pseudo console (ConPTY), which drops keys it can't read (kitty keyboard protocol)
//! and hides which program is in front, so modes a dropped ssh left on stayed on.
//!
//! Frames both ways are a kind byte, a little-endian u32 length and that many bytes
//! (`src/relay.rs` in dusktty is the other end):
//! - from dusktty: INPUT (bytes for the terminal), SIZE (columns, rows, width and
//!   height in pixels, little-endian u16s); the end of stdin closes the pane.
//! - to dusktty: HELLO first, OUTPUT (bytes from the terminal), STATE (what the
//!   terminal is doing, sent when it changes, before the output that follows it),
//!   EXIT (the shell's status as a little-endian i32) last.
//!
//! Arguments: TERM, columns, rows, width, height, dusktty's version.

use std::ffi::{CString, OsString};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::time::{Duration, Instant};

const INPUT: u8 = 1;
const SIZE: u8 = 2;

const OUTPUT: u8 = 1;
const STATE: u8 = 2;
const EXIT: u8 = 3;
const HELLO: u8 = 4;

/// The protocol's version, in HELLO.
const VERSION: u8 = 1;

/// How long the output of a shell that has exited is still read: a program left in
/// the background may keep the terminal open forever.
const DRAIN: Duration = Duration::from_millis(300);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or_default();
    let number = |i: usize, default: u16| arg(i).parse().unwrap_or(default);
    let size = libc::winsize { ws_col: number(1, 80), ws_row: number(2, 24), ws_xpixel: number(3, 0), ws_ypixel: number(4, 0) };
    let mut out = io::stdout().lock();
    if send(&mut out, HELLO, &[VERSION]).is_err() {
        return;
    }
    let status = match Terminal::open(arg(0), arg(5), &size) {
        Ok(terminal) => terminal.relay(&mut out),
        Err(e) => {
            let _ = send(&mut out, OUTPUT, format!("dusktty-wsl: {e}\r\n").as_bytes());
            1
        }
    };
    let _ = send(&mut out, EXIT, &status.to_le_bytes());
}

fn send(out: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    out.write_all(&[kind])?;
    out.write_all(&(payload.len() as u32).to_le_bytes())?;
    out.write_all(payload)?;
    out.flush()
}

struct Terminal {
    master: libc::c_int,
    shell: libc::pid_t,
}

impl Terminal {
    /// A new terminal with the user's login shell on it.
    fn open(term: &str, version: &str, size: &libc::winsize) -> io::Result<Terminal> {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty fills in two descriptors; the size is read only.
        if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), size as *const _ as *mut _) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let shell = login_shell();
        let name = shell.rsplit('/').next().unwrap_or("sh");
        let program = CString::new(shell.as_str()).map_err(io::Error::other)?;
        // A login shell, as WSL starts it: `-bash`.
        let argv0 = CString::new(format!("-{name}")).map_err(io::Error::other)?;
        let env = environment(term, version);
        // SAFETY: the child only calls async-signal-safe functions before exec; this
        // program has a single thread.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            // SAFETY: in the child, on descriptors it owns, then exec or exit.
            unsafe {
                libc::setsid();
                libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
                for fd in 0..3 {
                    libc::dup2(slave, fd);
                }
                libc::close(slave);
                libc::close(master);
                let argv = [argv0.as_ptr(), std::ptr::null()];
                let envp: Vec<*const libc::c_char> = env.iter().map(|e| e.as_ptr()).chain([std::ptr::null()]).collect();
                libc::execve(program.as_ptr(), argv.as_ptr(), envp.as_ptr());
                libc::_exit(127);
            }
        }
        // SAFETY: the child has its own copy; ours would keep the terminal open.
        unsafe { libc::close(slave) };
        Ok(Terminal { master, shell: pid })
    }

    /// Relays until the shell ends or dusktty goes away; the shell's status.
    fn relay(&self, out: &mut impl Write) -> i32 {
        let mut stdin = io::stdin().lock();
        let mut frames = Vec::new();
        let mut pending: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut state = State::default();
        let mut exited: Option<(i32, Instant)> = None;
        // SAFETY: our own descriptor; writes to it must not wait on a shell that
        // isn't reading while its output waits on us.
        unsafe { libc::fcntl(self.master, libc::F_SETFL, libc::fcntl(self.master, libc::F_GETFL) | libc::O_NONBLOCK) };
        loop {
            if let Some((status, at)) = exited {
                if at.elapsed() >= DRAIN {
                    return status;
                }
            }
            let mut fds = [
                libc::pollfd { fd: self.master, events: libc::POLLIN | if pending.is_empty() { 0 } else { libc::POLLOUT }, revents: 0 },
                libc::pollfd { fd: 0, events: if exited.is_some() { 0 } else { libc::POLLIN }, revents: 0 },
            ];
            // SAFETY: two valid pollfds.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, 100) };
            if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return 1;
            }
            if exited.is_none() {
                if let Some(status) = self.reaped() {
                    exited = Some((status, Instant::now()));
                }
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                // SAFETY: reading into our own buffer.
                let n = unsafe { libc::read(self.master, buf.as_mut_ptr().cast(), buf.len()) };
                if n > 0 {
                    // Before the output: it may be the shell's prompt after a program
                    // that left its modes on.
                    if self.report(&mut state, out).is_err() || send(out, OUTPUT, &buf[..n as usize]).is_err() {
                        return self.hang_up();
                    }
                } else if exited.is_some() {
                    // Everything on the terminal has closed it.
                    return exited.map_or(0, |(status, _)| status);
                }
            } else if ready == 0 && self.report(&mut state, out).is_err() {
                return self.hang_up();
            }
            if fds[0].revents & libc::POLLOUT != 0 && !pending.is_empty() {
                // SAFETY: writing from our own buffer.
                let n = unsafe { libc::write(self.master, pending.as_ptr().cast(), pending.len()) };
                if n > 0 {
                    pending.drain(..n as usize);
                }
            }
            if fds[1].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => return self.hang_up(),
                    Ok(n) => frames.extend_from_slice(&buf[..n]),
                }
                while let Some((kind, payload)) = take_frame(&mut frames) {
                    match kind {
                        INPUT => pending.extend_from_slice(&payload),
                        SIZE if payload.len() >= 8 => {
                            let at = |i: usize| u16::from_le_bytes([payload[i], payload[i + 1]]);
                            let size = libc::winsize { ws_col: at(0), ws_row: at(2), ws_xpixel: at(4), ws_ypixel: at(6) };
                            // SAFETY: our own terminal and a valid winsize.
                            unsafe { libc::ioctl(self.master, libc::TIOCSWINSZ, &size) };
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// The shell's status if it has exited.
    fn reaped(&self) -> Option<i32> {
        let mut status = 0;
        // SAFETY: our own child.
        if unsafe { libc::waitpid(self.shell, &mut status, libc::WNOHANG) } != self.shell {
            return None;
        }
        Some(if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 128 + libc::WTERMSIG(status) })
    }

    /// dusktty closed the pane: hang up on the shell, as a terminal window closing does.
    fn hang_up(&self) -> i32 {
        // SAFETY: signals to our own child's session.
        unsafe {
            let front = libc::tcgetpgrp(self.master);
            if front > 0 {
                libc::kill(-front, libc::SIGHUP);
            }
            libc::kill(-self.shell, libc::SIGHUP);
        }
        0
    }

    /// Sends the terminal's state if it has changed.
    fn report(&self, last: &mut State, out: &mut impl Write) -> io::Result<()> {
        let now = State::of(self.master, self.shell, last);
        if now != *last {
            *last = now;
            send(out, STATE, &last.encode())?;
        }
        Ok(())
    }
}

/// What dusktty can't see from Windows: the program in front, how the terminal reads,
/// and the shell's folder.
#[derive(Default, PartialEq)]
struct State {
    /// The process group in front, when it isn't the shell's.
    front: Option<libc::pid_t>,
    /// Its command line.
    command: Vec<Vec<u8>>,
    /// The terminal doesn't echo but reads whole lines: a password is asked for.
    password: bool,
    cwd: Vec<u8>,
}

impl State {
    fn of(master: libc::c_int, shell: libc::pid_t, last: &State) -> State {
        // SAFETY: plain queries on our own terminal; termios is plain data.
        let group = unsafe { libc::tcgetpgrp(master) };
        let front = (group > 0 && group != shell).then_some(group);
        // Read again until the program has started: just after the shell forks, the
        // group is still the shell's copy (`-bash`).
        let started = |command: &[Vec<u8>]| command.first().is_some_and(|w| !w.starts_with(b"-"));
        let command = match front {
            Some(group) if last.front == Some(group) && started(&last.command) => last.command.clone(),
            Some(group) => std::fs::read(format!("/proc/{group}/cmdline"))
                .map(|line| line.split(|&b| b == 0).filter(|w| !w.is_empty()).map(<[u8]>::to_vec).collect())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        let password = unsafe { libc::tcgetattr(master, &mut t) } == 0 && t.c_lflag & libc::ECHO == 0 && t.c_lflag & libc::ICANON != 0;
        let cwd = std::fs::read_link(format!("/proc/{shell}/cwd")).map(|p| p.into_os_string().into_vec()).unwrap_or_default();
        State { front, command, password, cwd }
    }

    /// Whether a program is in front, whether a password is asked for, the shell's
    /// folder, then the program's words, each ended by a 0 byte.
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.front.is_some() as u8, self.password as u8];
        out.extend_from_slice(&self.cwd);
        out.push(0);
        for word in &self.command {
            out.extend_from_slice(word);
            out.push(0);
        }
        out
    }
}

/// The first whole frame in `buf`, taken out of it.
fn take_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let len = u32::from_le_bytes(buf.get(1..5)?.try_into().ok()?) as usize;
    let frame: Vec<u8> = buf.get(..5 + len)?.to_vec();
    buf.drain(..5 + len);
    Some((frame[0], frame[5..].to_vec()))
}

/// The user's shell from the password database, as `login` would start it.
fn login_shell() -> String {
    // SAFETY: getpwuid's result is read at once, before any other call could reuse it.
    let shell = unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_shell.is_null() {
            None
        } else {
            std::ffi::CStr::from_ptr((*pw).pw_shell).to_str().ok().map(str::to_string)
        }
    };
    shell.filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into())
}

/// The shell's environment: WSL's, with the terminal's own variables. TERM falls back
/// to xterm-256color when this system has no description of dusktty's.
fn environment(term: &str, version: &str) -> Vec<CString> {
    let term = if !term.is_empty() && has_terminfo(term) { term } else { "xterm-256color" };
    let ours = [("TERM", term), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "dusktty"), ("TERM_PROGRAM_VERSION", version)];
    let mut env: Vec<CString> = std::env::vars_os()
        .filter(|(key, _)| !ours.iter().any(|(k, _)| key == k))
        .filter_map(|(key, value)| {
            let mut entry: OsString = key;
            entry.push("=");
            entry.push(value);
            CString::new(entry.into_vec()).ok()
        })
        .collect();
    env.extend(ours.iter().filter_map(|(k, v)| CString::new(format!("{k}={v}")).ok()));
    env
}

fn has_terminfo(name: &str) -> bool {
    let Some(first) = name.chars().next() else { return false };
    let home = std::env::var("HOME").map(|h| format!("{h}/.terminfo")).unwrap_or_default();
    let dirs = [std::env::var("TERMINFO").unwrap_or_default(), home, "/etc/terminfo".into(), "/lib/terminfo".into(), "/usr/share/terminfo".into()];
    dirs.iter().filter(|d| !d.is_empty()).any(|d| {
        std::path::Path::new(&format!("{d}/{first}/{name}")).exists() || std::path::Path::new(&format!("{d}/{:x}/{name}", first as u32)).exists()
    })
}
