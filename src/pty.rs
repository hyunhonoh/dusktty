//! A local shell on a pseudo-terminal.
//!
//! Each pane gets three threads: one reads the shell's output, one waits for it to
//! exit, and one writes keystrokes and resizes. The UI thread never touches the
//! terminal itself, so a shell that stops reading its input can't freeze the window.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, Child, CommandBuilder, PtySize};
use tokio::sync::mpsc;

use crate::backend::{Cmd, Event, Size};
use crate::lang::t;

/// Every local shell running: its process and a copy of its terminal, to hang up
/// on when dusktty quits (the threads that would do it on a pane's close don't get
/// to run then).
#[cfg(unix)]
static LIVE: std::sync::Mutex<Vec<(i32, i32)>> = std::sync::Mutex::new(Vec::new());

/// Hangs up on every shell, as closing each pane does. For quitting.
pub fn hang_up_all() {
    #[cfg(unix)]
    for (shell, fd) in LIVE.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let _ = hang_up(*shell, *fd);
    }
}

/// The terminal closing: SIGHUP to the program in front (a job the shell started
/// in a group of its own) and to the shell's group (what a script started), not
/// only the shell. A program that ignores the hang-up (`nohup`) or left the
/// terminal (`disown`ed, a server such as tmux's or herdr's) stays. Whether the
/// shell's session was still there to hang up on.
#[cfg(unix)]
fn hang_up(shell: i32, fd: i32) -> bool {
    // Only while the terminal still belongs to the shell's session. Once the shell
    // has ended, the system has hung up on its foreground itself and the terminal
    // has no session; the shell's number may by now be another program's.
    // SAFETY: our own descriptor, open while it is asked about.
    if shell <= 0 || fd < 0 || unsafe { libc::tcgetsid(fd) } != shell {
        return false;
    }
    let front = front_group(fd);
    // SAFETY: signals to process groups started on our terminal.
    unsafe {
        if front > 0 && front != shell {
            libc::killpg(front, libc::SIGHUP);
        }
        libc::killpg(shell, libc::SIGHUP);
    }
    true
}

/// A command that fails sooner than this keeps its pane, to show what went wrong.
const BRIEF: Duration = Duration::from_secs(5);

/// Variables a parent terminal sets for its own shells; ours aren't its children.
const INHERITED: &[&str] =
    &["GHOSTTY_", "HERDR_", "TMUX", "ITERM_", "TERM_SESSION_ID", "WEZTERM_", "KITTY_", "VTE_VERSION", "ALACRITTY_", "WT_SESSION", "WT_PROFILE_ID"];

#[derive(Debug, Clone, Default)]
pub struct Spec {
    /// Run this through the login shell instead of an interactive shell.
    pub command: Option<String>,
    /// Typed into the shell once it starts, followed by Enter (`ssh node1`). When it
    /// ends the shell is still there, as with Ghostty's initial input.
    pub input: Option<String>,
    pub cwd: Option<PathBuf>,
}

/// Programs that connect to something lasting, so starting them again picks up where
/// they were: what a saved layout brings back. Anything else (a build, a script) is
/// not run again behind the user's back.
const RECONNECTING: &[&str] = &["ssh", "mosh", "et", "herdr", "tmux", "zellij"];

/// A pane's shell, as far as the window needs to know it.
pub struct Shell {
    /// Its process id once it has started, 0 before.
    pid: Arc<AtomicI32>,
    /// Our own copy of the terminal's descriptor, to ask who is in front; -1 before.
    fd: Arc<AtomicI32>,
    /// What it was started to run instead of an interactive shell.
    pub command: Option<String>,
    /// For a WSL shell held by the relay, what the relay says about its terminal.
    relay: Option<Arc<crate::relay::State>>,
}

impl Shell {
    /// The folder the shell is in now.
    pub fn cwd(&self) -> Option<PathBuf> {
        process_cwd(self.pid.load(Ordering::Relaxed))
    }

    /// The program in front of the shell, as a command line to start it again, if
    /// it is one of the [`RECONNECTING`] kind.
    pub fn reconnecting_command(&self) -> Option<String> {
        let args = match &self.relay {
            Some(relay) => Some(relay.command()).filter(|args| !args.is_empty())?,
            None => {
                let (fd, shell) = (self.fd.load(Ordering::Relaxed), self.pid.load(Ordering::Relaxed));
                if fd < 0 {
                    return None;
                }
                let group = front_group(fd);
                if group <= 0 || group == shell {
                    return None;
                }
                process_args(group)?
            }
        };
        let program = args.first()?.rsplit('/').next()?;
        if !RECONNECTING.contains(&program) {
            return None;
        }
        let args = reconnect_args(program, &args);
        Some(args.iter().map(|a| crate::cli::shell_quote(a)).collect::<Vec<_>>().join(" "))
    }

    /// Whether a program other than the shell is in front (something closing would stop).
    pub fn busy(&self) -> bool {
        if let Some(relay) = &self.relay {
            return relay.running();
        }
        let (fd, shell) = (self.fd.load(Ordering::Relaxed), self.pid.load(Ordering::Relaxed));
        if shell <= 0 {
            return false;
        }
        #[cfg(windows)]
        let _ = fd;
        #[cfg(windows)]
        return children::first(shell as u32).is_some();
        #[cfg(not(windows))]
        {
            let group = if fd >= 0 { front_group(fd) } else { 0 };
            group > 0 && group != shell
        }
    }

    /// Whether a password is being asked for: the terminal doesn't echo but still
    /// reads whole lines, as `sudo` and `ssh` set it while they ask.
    #[cfg(unix)]
    pub fn reading_password(&self) -> bool {
        let fd = self.fd.load(Ordering::Relaxed);
        if fd < 0 {
            return false;
        }
        // SAFETY: our own descriptor, open until this Shell is dropped; termios is plain data.
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut t) } != 0 {
            return false;
        }
        t.c_lflag & libc::ECHO == 0 && t.c_lflag & libc::ICANON != 0
    }

    /// ConPTY doesn't say how the program in it reads; the WSL relay does.
    #[cfg(not(unix))]
    pub fn reading_password(&self) -> bool {
        self.relay.as_ref().is_some_and(|r| r.password())
    }

    /// The Linux folder of a WSL shell held by the relay.
    pub fn wsl_cwd(&self) -> Option<String> {
        self.relay.as_ref()?.cwd()
    }

    /// Whether it runs WSL (`command = wsl.exe ~`), where Windows paths mean nothing.
    pub fn runs_wsl(&self) -> bool {
        self.windows_program().is_some_and(|p| p == "wsl")
    }

    /// Whether it runs PowerShell, which reads quotes its own way.
    pub fn runs_powershell(&self) -> bool {
        self.windows_program().is_some_and(|p| p == "powershell" || p == "pwsh")
    }

    /// On Windows, the program the pane's command starts, lowercase and without `.exe`.
    fn windows_program(&self) -> Option<String> {
        let line = self.command.as_deref().filter(|_| cfg!(windows))?;
        let program = crate::cli::windows_words(line).into_iter().next()?;
        let name = program.rsplit(['\\', '/']).next().unwrap_or_default().to_ascii_lowercase();
        Some(name.strip_suffix(".exe").map(str::to_string).unwrap_or(name))
    }

    /// Whether the shell has started (it waits for the pane's first size).
    pub fn started(&self) -> bool {
        self.pid.load(Ordering::Relaxed) > 0
    }
}

/// What of a reconnecting program's command line to run again: for ssh and mosh,
/// the connection only, not a command it was given to run there (`ssh host 'sudo
/// reboot'` comes back as `ssh host`). Passwords never: PuTTY's `-pw` is dropped.
fn reconnect_args(program: &str, args: &[String]) -> Vec<String> {
    let args = crate::cli::without_password(args);
    match program {
        "ssh" => {
            // ssh's options that take a value, so the value isn't taken for the host.
            const WITH_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";
            let mut out = Vec::new();
            let mut rest = args.iter();
            out.extend(rest.next().cloned());
            while let Some(arg) = rest.next() {
                out.push(arg.clone());
                let Some(flags) = arg.strip_prefix('-').filter(|f| !f.is_empty()) else {
                    break; // the destination; what follows is a command to run there
                };
                // `-p 22` takes the next word; `-p22` and `-tt` don't.
                if let Some(at) = flags.find(|c| WITH_VALUE.contains(c)) {
                    if at + 1 == flags.len() {
                        out.extend(rest.next().cloned());
                    }
                }
            }
            out
        }
        // mosh separates the remote command with `--`.
        "mosh" => args.iter().take_while(|a| *a != "--").cloned().collect(),
        _ => args,
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let fd = self.fd.swap(-1, Ordering::Relaxed);
        if fd >= 0 {
            // SAFETY: our own descriptor, closed once.
            unsafe { libc::close(fd) };
        }
    }
}

pub fn spawn(spec: Spec, term: String, events: mpsc::Sender<Event>, cmds: mpsc::UnboundedReceiver<Cmd>) -> Shell {
    let pid = Arc::new(AtomicI32::new(0));
    let fd = Arc::new(AtomicI32::new(-1));
    #[cfg(windows)]
    let wsl = crate::relay::Wsl::of(spec.command.as_deref());
    #[cfg(windows)]
    let relay = wsl.as_ref().map(|_| Arc::new(crate::relay::State::default()));
    #[cfg(not(windows))]
    let relay = None;
    let shell = Shell { pid: pid.clone(), fd: fd.clone(), command: spec.command.clone(), relay: relay.clone() };
    thread::Builder::new()
        .name("pty-writer".into())
        .spawn(move || {
            #[cfg(windows)]
            if let (Some(wsl), Some(relay)) = (wsl, relay) {
                let mut cmds = cmds;
                let Some((size, mut early)) = first_size(&mut cmds) else { return };
                if let Some(input) = &spec.input {
                    early.insert(0, format!("{input}\r").into_bytes());
                }
                match crate::relay::run(&wsl, &term, size, &early, relay, &pid, events.clone(), cmds) {
                    Ok(()) => return,
                    Err(cmds) => {
                        let _ = events.blocking_send(Event::Notice(t!("pty.wsl_relay_fallback").into()));
                        if spec.input.is_some() {
                            early.remove(0);
                        }
                        return run(spec, &term, &pid, &fd, events, cmds, Some((size, early)));
                    }
                }
            }
            run(spec, &term, &pid, &fd, events, cmds, None)
        })
        .expect("pty thread");
    shell
}

/// The pane's first size, and what was typed before it came.
fn first_size(cmds: &mut mpsc::UnboundedReceiver<Cmd>) -> Option<(Size, Vec<Vec<u8>>)> {
    let mut early = Vec::new();
    loop {
        match cmds.blocking_recv()? {
            Cmd::Resize(size) => return Some((size, early)),
            Cmd::Input(bytes) => early.push(bytes),
        }
    }
}

fn run(
    spec: Spec,
    term: &str,
    pid: &AtomicI32,
    shell_fd: &AtomicI32,
    events: mpsc::Sender<Event>,
    mut cmds: mpsc::UnboundedReceiver<Cmd>,
    first: Option<(Size, Vec<Vec<u8>>)>,
) {
    // Start at the pane's real size, so the first prompt isn't drawn for 80x24.
    let Some((size, mut early)) = first.or_else(|| first_size(&mut cmds)) else { return };

    let started = Instant::now();
    let pair = match native_pty_system().openpty(pty_size(size)) {
        Ok(pair) => pair,
        Err(e) => return fail(&events, t!("pty.create_failed", error = e)),
    };
    let child = match pair.slave.spawn_command(command(&spec, term)) {
        Ok(child) => child,
        Err(e) => return fail(&events, t!("pty.start_failed", error = e)),
    };
    // The shell holds the only other end now, so reading ends when it is gone.
    drop(pair.slave);
    let master = pair.master;
    let (Ok(reader), Ok(mut writer)) = (master.try_clone_reader(), master.take_writer()) else {
        return fail(&events, t!("pty.open_failed").into());
    };
    let mut killer = child.clone_killer();
    // The reader asks the terminal who is in front; its own copy of the descriptor
    // stays valid however the writer side ends.
    let front = terminal_copy(&*master);
    let shell = child.process_id().map(|pid| pid as i32);
    pid.store(shell.unwrap_or(0), Ordering::Relaxed);
    // Kept for hanging up at the end, whoever closes the other copies first.
    #[cfg(unix)]
    let live = shell.and_then(|shell| Some((shell, terminal_copy(&*master)?))).inspect(|entry| LIVE.lock().unwrap_or_else(|e| e.into_inner()).push(*entry));
    crate::log::log!("local shell started (pid {})", shell.unwrap_or(0));
    #[cfg(windows)]
    let _ = events.blocking_send(Event::Conpty);
    if let Some(fd) = terminal_copy(&*master) {
        shell_fd.store(fd, Ordering::Relaxed);
    }
    if let Some(input) = &spec.input {
        // The shell reads it when it is ready, as if typed.
        early.insert(0, format!("{input}\r").into_bytes());
    }

    let (read_done, read_finished) = std_mpsc::channel();
    let output = events.clone();
    thread::Builder::new()
        .name("pty-reader".into())
        .spawn(move || {
            read(reader, front.zip(shell), shell, &output);
            let _ = read_done.send(());
        })
        .expect("pty thread");
    thread::Builder::new()
        .name("pty-wait".into())
        .spawn(move || wait(child, spec.command.is_some(), started, read_finished, &events))
        .expect("pty thread");

    for bytes in early {
        let _ = writer.write_all(&bytes);
    }
    let _ = writer.flush();
    while let Some(cmd) = cmds.blocking_recv() {
        match cmd {
            // If the shell is gone the wait thread says so.
            Cmd::Input(bytes) => {
                let _ = writer.write_all(&bytes).and_then(|()| writer.flush());
            }
            Cmd::Resize(size) => {
                let _ = master.resize(pty_size(size));
            }
        }
    }
    // The pane was closed. Hang up on the shell as a terminal window closing does.
    drop(writer);
    // The shell itself too, unless it has ended: its number may be another's by now.
    #[cfg(unix)]
    let session = match live {
        Some((shell, fd)) => {
            let session = hang_up(shell, fd);
            LIVE.lock().unwrap_or_else(|e| e.into_inner()).retain(|entry| *entry != (shell, fd));
            // SAFETY: our own copy, closed once.
            unsafe { libc::close(fd) };
            session
        }
        None => true,
    };
    #[cfg(not(unix))]
    let session = true;
    if session {
        let _ = killer.kill();
    }
    // A job left in the background (`nohup server &`) may still hold the terminal,
    // and then its reader would wait forever. Take the terminal back from everyone,
    // as login and sshd do, so the reader sees the end and nothing is left behind.
    #[cfg(target_os = "macos")]
    if let Some(tty) = master.tty_name() {
        use std::os::unix::ffi::OsStrExt;
        extern "C" {
            fn revoke(path: *const libc::c_char) -> libc::c_int;
        }
        if let Ok(tty) = std::ffi::CString::new(tty.as_os_str().as_bytes()) {
            // SAFETY: a valid C string naming the terminal we opened.
            unsafe { revoke(tty.as_ptr()) };
        }
    }
}

/// `front`: the terminal and the shell's process, to notice a program giving the
/// terminal back to the shell.
/// `shell`: on Windows, whose child processes are the programs it runs.
fn read(mut reader: Box<dyn Read + Send>, front: Option<(libc::c_int, i32)>, shell: Option<i32>, events: &mpsc::Sender<Event>) {
    let mut buf = vec![0; 64 * 1024];
    let mut program_running = false;
    #[cfg(windows)]
    let mut program = children::Program::default();
    #[cfg(not(windows))]
    let _ = shell;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        // Before this output, as below.
        #[cfg(windows)]
        if let Some(shell) = shell {
            if program.ended(shell as u32) && events.blocking_send(Event::ProgramEnded).is_err() {
                break;
            }
        }
        if let Some((fd, shell)) = front {
            let group = front_group(fd);
            let running = group > 0 && group != shell;
            // Before this output: it may be the shell's prompt, which belongs on a
            // screen without the program's leftovers.
            if program_running && !running && events.blocking_send(Event::ProgramEnded).is_err() {
                break;
            }
            program_running = running;
        }
        if events.blocking_send(Event::Output(buf[..n].to_vec())).is_err() {
            break;
        }
    }
    if let Some((fd, _)) = front {
        // SAFETY: our own descriptor, closed once.
        unsafe { libc::close(fd) };
    }
}

fn wait(
    mut child: Box<dyn Child + Send + Sync>,
    from_command: bool,
    started: Instant,
    read_finished: std_mpsc::Receiver<()>,
    events: &mpsc::Sender<Event>,
) {
    let status = child.wait();
    // Let the last output reach the screen first. A program left running in the
    // background can keep the terminal open forever, so don't wait long.
    let _ = read_finished.recv_timeout(Duration::from_millis(300));
    let event = match status {
        // A plain shell closes however it ended: after Ctrl+D its exit code is just
        // the last command's.
        Ok(status) if from_command && !status.success() && started.elapsed() < BRIEF => {
            Event::Closed(match status.signal() {
                Some(signal) => t!("pty.ended_signal", signal = signal),
                None => t!("pty.ended_code", code = status.exit_code()),
            })
        }
        Ok(_) => Event::Exited,
        Err(e) => Event::Closed(t!("pty.unknown_state", error = e)),
    };
    let _ = events.blocking_send(event);
}

fn fail(events: &mpsc::Sender<Event>, reason: String) {
    let _ = events.blocking_send(Event::Closed(reason));
}

fn command(spec: &Spec, term: &str) -> CommandBuilder {
    let mut cmd = match &spec.command {
        #[cfg(unix)]
        Some(line) => {
            let shell = CommandBuilder::new_default_prog().get_shell();
            let mut cmd = CommandBuilder::new(&shell);
            cmd.args(["-l", "-c", line]);
            cmd
        }
        // Started directly, not through cmd, which would read `&`, `|`, `^` and `%`
        // in a password as its own; `cmd /c dir` when cmd is wanted.
        #[cfg(windows)]
        Some(line) => {
            let words = crate::cli::windows_words(line);
            let mut cmd = CommandBuilder::new(words.first().map_or("cmd", String::as_str));
            cmd.args(words.iter().skip(1));
            cmd
        }
        // The user's shell as a login shell, in the home folder unless told otherwise.
        None => {
            #[allow(unused_mut)]
            let mut cmd = CommandBuilder::new_default_prog();
            #[cfg(unix)]
            {
                let shell = cmd.get_shell();
                crate::integration::apply(&mut cmd, &shell);
            }
            cmd
        }
    };
    if let Some(cwd) = &spec.cwd {
        cmd.cwd(cwd);
    }
    let inherited: Vec<String> = cmd
        .iter_full_env_as_str()
        .map(|(key, _)| key)
        .filter(|key| INHERITED.iter().any(|prefix| key.starts_with(prefix)))
        .map(str::to_string)
        .collect();
    for key in inherited {
        cmd.env_remove(key);
    }
    cmd.env("TERM", term);
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "dusktty");
    cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    // WSL passes on only what WSLENV names: without it, programs there don't see the
    // full colors. TERM stays WSL's own, as its systems may not know ours.
    #[cfg(windows)]
    {
        let ours = "COLORTERM/u:TERM_PROGRAM/u:TERM_PROGRAM_VERSION/u";
        let wslenv = match cmd.get_env("WSLENV").and_then(|v| v.to_str()).filter(|v| !v.is_empty()) {
            Some(theirs) => format!("{theirs}:{ours}"),
            None => ours.to_string(),
        };
        cmd.env("WSLENV", wslenv);
    }
    // Opened from the Finder there is no locale, and Korean would come out broken.
    if ["LANG", "LC_ALL", "LC_CTYPE"].iter().all(|k| cmd.get_env(k).is_none()) {
        cmd.env("LANG", "en_US.UTF-8");
    }
    cmd
}

/// A process's arguments, `argv[0]` first.
#[cfg(target_os = "macos")]
fn process_args(pid: i32) -> Option<Vec<String>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: the first call only asks for the size; the second fills a buffer of it.
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    buf.truncate(size);
    // argc, the executable's path, NUL padding, then the arguments.
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?) as usize;
    let rest = &buf[4..];
    let rest = &rest[rest.iter().position(|&b| b == 0)?..];
    let rest = &rest[rest.iter().position(|&b| b != 0)?..];
    let args: Vec<String> = rest.split(|&b| b == 0).take(argc).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    (args.len() == argc && argc > 0).then_some(args)
}

#[cfg(not(target_os = "macos"))]
fn process_args(pid: i32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<String> = raw.split(|&b| b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    (!args.is_empty()).then_some(args)
}

#[cfg(target_os = "macos")]
fn process_cwd(pid: i32) -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;

    if pid <= 0 {
        return None;
    }
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: `info` is a buffer of exactly `size` bytes for this flavor.
    let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size) };
    if written != size {
        return None;
    }
    // The path is stored as rows of a fixed array; together they are one C string.
    let bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(info.pvi_cdir.vip_path.as_ptr().cast(), std::mem::size_of_val(&info.pvi_cdir.vip_path))
    };
    let path = CStr::from_bytes_until_nul(bytes).ok()?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes()))).filter(|p| p.is_dir())
}

#[cfg(not(target_os = "macos"))]
fn process_cwd(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

/// Our own copy of the terminal's descriptor, to ask who is in front. Windows'
/// ConPTY has none to ask.
/// Windows has no process group in front of a terminal: the programs a ConPTY shell
/// runs (ssh.exe from PowerShell) are its child processes.
#[cfg(windows)]
mod children {
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };

    /// Processes a shell has that aren't programs it runs.
    const HELPERS: &[&str] = &["conhost.exe", "openconsole.exe", "wslhost.exe"];

    /// How often a shell is looked at for a new program while output comes.
    const LOOK_EVERY: Duration = Duration::from_secs(1);

    /// When a process started, to tell a shell's child from a process left by an
    /// earlier one with the same id.
    fn started(pid: u32) -> Option<u64> {
        // SAFETY: a query handle, closed after reading plain data.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let got = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
            let _ = CloseHandle(process);
            got.ok()?;
            Some(((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64)
        }
    }

    /// A child process of `parent` that is a program it runs.
    pub fn first(parent: u32) -> Option<u32> {
        let born = started(parent)?;
        // SAFETY: a process snapshot walked with a correctly sized entry, then closed.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
            let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut found = None;
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            while more {
                let name = String::from_utf16_lossy(&entry.szExeFile);
                let name = name.trim_end_matches('\0').to_ascii_lowercase();
                let child = entry.th32ParentProcessID == parent && !HELPERS.contains(&name.as_str());
                if child && started(entry.th32ProcessID).is_some_and(|t| t >= born) {
                    found = Some(entry.th32ProcessID);
                    break;
                }
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
            found
        }
    }

    /// The program a shell runs, as the reader of its output last saw it.
    pub struct Program {
        running: Option<HANDLE>,
        looked: Instant,
    }

    impl Default for Program {
        fn default() -> Self {
            Program { running: None, looked: Instant::now() - LOOK_EVERY }
        }
    }

    impl Program {
        /// Whether the program running has just ended, giving the shell back.
        pub fn ended(&mut self, shell: u32) -> bool {
            if let Some(process) = self.running {
                // SAFETY: a handle we opened and still hold.
                if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
                    return false;
                }
                // SAFETY: closed once.
                let _ = unsafe { CloseHandle(process) };
                self.running = None;
                // Another (one left in the background, or the one in front) may run
                // still: then the shell isn't back yet.
                self.looked = Instant::now();
                self.running = first(shell).and_then(|pid| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.ok());
                return self.running.is_none();
            }
            if self.looked.elapsed() >= LOOK_EVERY {
                self.looked = Instant::now();
                // SAFETY: a handle only to wait on, closed when it ends or we do.
                self.running = first(shell).and_then(|pid| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.ok());
            }
            false
        }
    }

    impl Drop for Program {
        fn drop(&mut self) {
            if let Some(process) = self.running.take() {
                // SAFETY: closed once.
                let _ = unsafe { CloseHandle(process) };
            }
        }
    }
}

#[cfg(unix)]
fn terminal_copy(master: &dyn portable_pty::MasterPty) -> Option<i32> {
    // SAFETY: duplicating a descriptor we hold; the copy is the caller's.
    master.as_raw_fd().map(|fd| unsafe { libc::dup(fd) }).filter(|fd| *fd >= 0)
}

#[cfg(not(unix))]
fn terminal_copy(_: &dyn portable_pty::MasterPty) -> Option<i32> {
    None
}

/// The process group in front of the terminal `fd` (one of ours), 0 if unknown.
#[cfg(unix)]
fn front_group(fd: i32) -> i32 {
    // SAFETY: our own descriptor, open while it is asked about.
    unsafe { libc::tcgetpgrp(fd) }
}

#[cfg(not(unix))]
fn front_group(_: i32) -> i32 {
    0
}

fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: size.width_px.min(u16::MAX as u32) as u16,
        pixel_height: size.height_px.min(u16::MAX as u32) as u16,
    }
}

#[cfg(test)]
mod tests {
    use super::reconnect_args;

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn remote_commands_and_passwords_are_left_out() {
        assert_eq!(reconnect_args("ssh", &words("ssh node1")), words("ssh node1"));
        assert_eq!(reconnect_args("ssh", &words("ssh -p 2222 -i key -tt me@h sudo reboot")), words("ssh -p 2222 -i key -tt me@h"));
        assert_eq!(reconnect_args("ssh", &words("ssh -p2222 -J jump h ls -la")), words("ssh -p2222 -J jump h"));
        assert_eq!(reconnect_args("mosh", &words("mosh h -- tmux attach")), words("mosh h"));
        assert_eq!(reconnect_args("tmux", &words("tmux attach -t work")), words("tmux attach -t work"));
        assert_eq!(reconnect_args("ssh", &words("ssh -pw secret h")), words("ssh h"));
    }
}
