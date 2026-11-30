//! Files to and from the machine a remote pane is on, over SFTP on that pane's own
//! connection (no second login). Files dropped on the pane go up; a path typed in the
//! palette comes down to `~/Downloads`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use russh_sftp::client::SftpSession;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use crate::lang::t;
use crate::ssh::Connection;

/// What a transfer tells the window.
pub enum Update {
    /// How far it is, for a message that keeps being replaced.
    Progress(String),
    /// Finished; `reveal` is a downloaded file to show in the Finder.
    Done { text: String, reveal: Option<PathBuf> },
    Failed(String),
    /// A file (or folder) of that name is already there: replace it (or merge into it,
    /// replacing files of the same names)?
    Replace { name: String, folder: bool, reply: oneshot::Sender<bool> },
}

type Updates = mpsc::UnboundedSender<Update>;

/// How often the progress message changes.
const TICK: Duration = Duration::from_millis(150);
const CHUNK: usize = 256 * 1024;

/// `paths` into `dir` on the server (its home folder if `None`), folders with
/// everything in them.
pub fn upload(connection: Connection, paths: Vec<PathBuf>, dir: Option<String>, updates: Updates) {
    crate::ssh::spawn(async move {
        let result = async {
            let sftp = connection.sftp().await?;
            let home = sftp.canonicalize(".").await.map_err(why)?;
            let dir = dir.unwrap_or_else(|| home.clone());
            let total: u64 = paths.iter().map(|p| local_size(p)).sum();
            let mut progress = Progress::new(total, &updates);
            let mut sent = Vec::new();
            let mut links = 0;
            for path in &paths {
                let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
                let target = format!("{}/{name}", dir.trim_end_matches('/'));
                if sftp.try_exists(target.clone()).await.unwrap_or(false) {
                    let (reply, answer) = oneshot::channel();
                    let _ = updates.send(Update::Replace { name: name.clone(), folder: path.is_dir(), reply });
                    if !answer.await.unwrap_or(false) {
                        progress.skip(local_size(path));
                        continue;
                    }
                }
                put(&sftp, path, &target, &mut progress, &mut links).await?;
                sent.push(target);
            }
            let _ = sftp.close().await;
            let mut text = match sent.as_slice() {
                [] => t!("transfer.none").to_string(),
                [one] => t!("transfer.uploaded_one", path = tilde(one, &home)),
                many => t!("transfer.uploaded_many", count = many.len(), path = tilde(&dir, &home)),
            };
            if links > 0 {
                text.push_str(&t!("transfer.links_skipped", count = links));
            }
            Ok::<_, String>(text)
        }
        .await;
        let _ = updates.send(match result {
            Ok(text) => Update::Done { text, reveal: None },
            Err(e) => Update::Failed(t!("transfer.upload_failed", error = e)),
        });
    });
}

/// One local file or folder to `target`. Symbolic links inside a folder are skipped
/// (counted in `links`): one could point at `~/.ssh`, or back up the tree.
async fn put(sftp: &SftpSession, path: &Path, target: &str, progress: &mut Progress<'_>, links: &mut usize) -> Result<(), String> {
    if path.is_dir() {
        if !sftp.try_exists(target.to_string()).await.unwrap_or(false) {
            sftp.create_dir(target.to_string()).await.map_err(|e| format!("{target}: {}", why(e)))?;
        }
        let mut entries: Vec<PathBuf> =
            std::fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))?.flatten().map(|e| e.path()).collect();
        entries.sort();
        for entry in entries {
            let Some(name) = entry.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            if std::fs::symlink_metadata(&entry).is_ok_and(|m| m.file_type().is_symlink()) {
                *links += 1;
                progress.skip(local_size(&entry));
                continue;
            }
            Box::pin(put(sftp, &entry, &format!("{target}/{name}"), progress, links)).await?;
        }
        return Ok(());
    }
    // Written beside it and renamed over it at the end, so a dropped connection
    // leaves the server's old file whole and no half file under the real name.
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let partial = format!("{target}.dusktty-part");
    let copied = async {
        let mut local = tokio::fs::File::open(path).await.map_err(|e| format!("{}: {e}", path.display()))?;
        let mut remote = sftp.create(partial.clone()).await.map_err(|e| format!("{target}: {}", why(e)))?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = local.read(&mut buf).await.map_err(|e| format!("{}: {e}", path.display()))?;
            if n == 0 {
                break;
            }
            remote.write_all(&buf[..n]).await.map_err(|e| format!("{target}: {e}"))?;
            progress.add(n as u64, &name, t!("transfer.uploading"));
        }
        remote.shutdown().await.map_err(|e| format!("{target}: {e}"))
    }
    .await;
    if let Err(e) = copied {
        let _ = sftp.remove_file(partial).await;
        return Err(e);
    }
    // Plain SFTP rename won't replace a file, so the old one goes first.
    if sftp.try_exists(target.to_string()).await.unwrap_or(false) {
        sftp.remove_file(target.to_string()).await.map_err(|e| format!("{target}: {}", why(e)))?;
    }
    sftp.rename(partial, target.to_string()).await.map_err(|e| format!("{target}: {}", why(e)))
}

/// `path` on the server (relative to `dir`, else to the home folder) into
/// `~/Downloads`, under a new name if one is taken.
pub fn download(connection: Connection, path: String, dir: Option<String>, updates: Updates) {
    crate::ssh::spawn(async move {
        let result = async {
            let sftp = connection.sftp().await?;
            let home = sftp.canonicalize(".").await.map_err(why)?;
            let remote = if path.starts_with('/') {
                path.clone()
            } else if let Some(rest) = path.strip_prefix("~/") {
                format!("{home}/{rest}")
            } else {
                format!("{}/{path}", dir.unwrap_or_else(|| home.clone()).trim_end_matches('/'))
            };
            let meta = sftp.metadata(remote.clone()).await.map_err(|e| format!("{}: {}", tilde(&remote, &home), why(e)))?;
            if meta.is_dir() {
                return Err(t!("transfer.no_folders", path = tilde(&remote, &home)));
            }
            let name = local_name(remote.rsplit('/').next().unwrap_or_default());
            let downloads = dirs::download_dir()
                .or_else(|| crate::config::home().map(|home| home.join("Downloads")))
                .ok_or(t!("common.no_home"))?;
            tokio::fs::create_dir_all(&downloads).await.map_err(|e| format!("{}: {e}", downloads.display()))?;
            let mut progress = Progress::new(meta.len(), &updates);
            // Into a hidden part file, given its real name only when complete.
            let partial = downloads.join(format!(".{name}.dusktty-part"));
            let copied = async {
                let mut file = sftp.open(remote.clone()).await.map_err(|e| format!("{}: {}", tilde(&remote, &home), why(e)))?;
                let mut out = tokio::fs::File::create(&partial).await.map_err(|e| format!("{}: {e}", partial.display()))?;
                let mut buf = vec![0u8; CHUNK];
                loop {
                    let n = file.read(&mut buf).await.map_err(|e| format!("{}: {e}", tilde(&remote, &home)))?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n]).await.map_err(|e| format!("{}: {e}", partial.display()))?;
                    progress.add(n as u64, &name, t!("transfer.downloading"));
                }
                out.flush().await.map_err(|e| e.to_string())
            }
            .await;
            let _ = sftp.close().await;
            if let Err(e) = copied {
                let _ = std::fs::remove_file(&partial);
                return Err(e);
            }
            let local = free_name(&downloads, &name);
            if let Err(e) = std::fs::rename(&partial, &local) {
                let _ = std::fs::remove_file(&partial);
                return Err(format!("{}: {e}", local.display()));
            }
            quarantine(&local);
            Ok::<_, String>(local)
        }
        .await;
        let _ = updates.send(match result {
            Ok(local) => {
                let shown = local.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                Update::Done { text: t!("transfer.downloaded", name = shown), reveal: Some(local) }
            }
            Err(e) => Update::Failed(t!("transfer.download_failed", error = e)),
        });
    });
}

/// An SFTP error in a few words.
fn why(e: russh_sftp::client::error::Error) -> String {
    use russh_sftp::client::error::Error;
    use russh_sftp::protocol::StatusCode;
    match e {
        Error::Status(s) if s.status_code == StatusCode::NoSuchFile => t!("transfer.no_such").into(),
        Error::Status(s) if s.status_code == StatusCode::PermissionDenied => t!("transfer.denied").into(),
        Error::Status(s) if !s.error_message.is_empty() => s.error_message,
        Error::Timeout => t!("transfer.timeout").into(),
        other => other.to_string(),
    }
}

/// Bytes moved out of all there are, said every so often.
struct Progress<'a> {
    total: u64,
    done: u64,
    last: Instant,
    updates: &'a Updates,
}

impl<'a> Progress<'a> {
    fn new(total: u64, updates: &'a Updates) -> Self {
        Progress { total, done: 0, last: Instant::now() - TICK, updates }
    }

    fn add(&mut self, bytes: u64, name: &str, doing: &str) {
        self.done += bytes;
        if self.last.elapsed() >= TICK {
            self.last = Instant::now();
            let percent = (self.done * 100).checked_div(self.total).unwrap_or(100);
            let _ = self.updates.send(Update::Progress(format!("{name} {doing} {percent}% ({})", size(self.done))));
        }
    }

    fn skip(&mut self, bytes: u64) {
        self.total = self.total.saturating_sub(bytes);
    }
}

/// A file's size, or everything in a folder.
fn local_size(path: &Path) -> u64 {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| local_size(&e.path())).sum(),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// Marks a downloaded file as from the internet, as browsers do, so the Finder asks
/// before opening an app or script from the server (Gatekeeper; on Windows the
/// Mark of the Web).
fn quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let when = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let value = format!("0081;{when:x};dusktty;");
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return };
        // SAFETY: valid C strings and a buffer of the given length.
        unsafe {
            libc::setxattr(path.as_ptr(), c"com.apple.quarantine".as_ptr(), value.as_ptr().cast(), value.len(), 0, 0);
        }
    }
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let _ = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = path;
}

/// A remote file's name as a local one: never a way out of the folder. On Windows a
/// name from a Unix server may hold `\\` (a separator there) or `:` (a hidden stream),
/// end in dots or spaces (which Windows drops, leaving the mark of the web on another
/// file), or be a device name like `NUL`.
fn local_name(name: &str) -> String {
    let name: String = if cfg!(windows) {
        let name: String = name.chars().map(|c| if "\\:*?\"<>|".contains(c) || c.is_control() { '-' } else { c }).collect();
        let name = name.trim_end_matches(['.', ' ']).to_string();
        if reserved_on_windows(&name) { format!("_{name}") } else { name }
    } else {
        name.to_string()
    };
    if matches!(name.trim_matches(['.', ' ']), "") { "download".into() } else { name }
}

/// Names Windows keeps for devices, whatever the extension: `CON`, `nul.txt`, `COM1`.
pub fn reserved_on_windows(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
}

/// Whether anything is at `path`, a broken symlink included (which `exists` misses).
fn taken(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// `name` in `dir`, or `name (2)` and so on if that is taken, as browsers do.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !taken(&first) {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !taken(p)).unwrap_or(first)
}

/// A remote path with the home folder written as `~`.
fn tilde(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{} KB", b >> 10),
        b => format!("{b} B"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_device_names() {
        for name in ["CON", "nul.txt", "Com1", "lpt9.tar.gz", "aux "] {
            assert!(reserved_on_windows(name), "{name}");
        }
        for name in ["console", "COM0", "COM10", "nul-x", "a.nul", "LPT"] {
            assert!(!reserved_on_windows(name), "{name}");
        }
    }

    #[test]
    fn names_and_sizes() {
        assert_eq!(tilde("/root/a/b.txt", "/root"), "~/a/b.txt");
        assert_eq!(tilde("/root", "/root"), "~");
        assert_eq!(tilde("/rootless/x", "/root"), "/rootless/x");
        assert_eq!(size(512), "512 B");
        assert_eq!(size(3 << 20), "3.0 MB");
        let dir = std::env::temp_dir().join(format!("dusktty-free-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.log"), "").unwrap();
        std::fs::write(dir.join("a (2).log"), "").unwrap();
        assert_eq!(free_name(&dir, "a.log"), dir.join("a (3).log"));
        assert_eq!(free_name(&dir, "b"), dir.join("b"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
