//! dusktty's own log: what it did and how long things took, for finding out why
//! something was slow or failed. One file a day in `~/Library/Logs/dusktty`, kept a
//! day. Never what is typed or shown in a terminal, never a password.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// How long log files are kept.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

static FILE: Mutex<Option<File>> = Mutex::new(None);

/// When dusktty started, for timings in the log.
pub fn started() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

pub fn dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("dusktty").join("logs"));
    }
    let home = crate::config::home()?;
    Some(if cfg!(target_os = "macos") { home.join("Library/Logs/dusktty") } else { home.join(".local/state/dusktty/logs") })
}

/// The log folder in the Finder (Explorer on Windows).
pub fn show() {
    if let Some(dir) = dir() {
        let opener = if cfg!(windows) { "explorer" } else { "open" };
        let _ = std::process::Command::new(opener).arg(dir).spawn();
    }
}

/// Opens today's file, after removing files older than a day.
pub fn init() {
    started();
    let Some(dir) = dir() else { return };
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let now = SystemTime::now();
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age > KEEP);
        if old && entry.file_name().to_string_lossy().ends_with(".log") {
            let _ = fs::remove_file(entry.path());
        }
    }
    let (date, _) = local_time();
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(dir.join(format!("dusktty-{date}.log"))) {
        *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    }
}

/// One line: the time of day, seconds since start, and the message.
pub fn write(message: &str) {
    let mut file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(file) = file.as_mut() else { return };
    let (_, time) = local_time();
    let since = started().elapsed().as_secs_f64();
    let _ = writeln!(file, "{time} +{since:.3}s [{}] {message}", std::process::id());
}

/// `log!("opened {name}")`: a line in the log, formatted like `format!`.
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::write(&format!($($arg)*)) };
}
pub(crate) use log;

/// Today as `2026-11-29` and now as `14:03:21.456`, in local time.
fn local_time() -> (String, String) {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    #[cfg(unix)]
    unsafe {
        libc::localtime_r(&secs, &mut tm)
    };
    #[cfg(windows)]
    unsafe {
        libc::localtime_s(&mut tm, &secs)
    };
    (
        format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday),
        format!("{:02}:{:02}:{:02}.{:03}", tm.tm_hour, tm.tm_min, tm.tm_sec, now.subsec_millis()),
    )
}
