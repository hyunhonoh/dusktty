//! `~/.ssh/config`, read the way OpenSSH reads it: `Host` blocks matched against the
//! name given, the first value found for each key winning, `Include` read in place.
//! Also the one change dusktty makes to `known_hosts`: dropping a server's old key.
//! On Windows `~/.ssh` may be a WSL distribution's (`ssh-config = wsl`, `wsl.rs`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use data_encoding::BASE64_MIME;
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;

use crate::wsl::SshHome;

/// What the config says about one destination.
#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    /// The address to connect to (`HostName`, else the name given).
    pub hostname: String,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub identity_files: Vec<PathBuf>,
    /// `IdentitiesOnly yes`: only the keys named here, none of the agent's others.
    pub identities_only: bool,
    pub known_hosts: Vec<PathBuf>,
    pub strict: Strict,
    /// `ProxyJump a,b`: hosts to go through, first to last.
    pub proxy_jump: Option<String>,
    /// `LocalForward` and `DynamicForward` lines.
    pub forwards: Vec<Forward>,
    /// Lines dusktty couldn't use, to say so in the pane.
    pub problems: Vec<String>,
}

/// A port on this machine whose connections go through the SSH connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    /// The local address to listen on: `127.0.0.1` unless the line names one.
    pub bind: String,
    pub port: u16,
    /// Where each connection goes from the server (`LocalForward`); `None` is a SOCKS
    /// proxy where the client names the place (`DynamicForward`).
    pub to: Option<(String, u16)>,
}

impl Forward {
    /// `localhost:8080 → db:5432`, for the pane.
    pub fn describe(&self) -> String {
        let from = format!("{}:{}", if self.bind == "127.0.0.1" { "localhost" } else { &self.bind }, self.port);
        match &self.to {
            Some((host, port)) => format!("{from} → {host}:{port}"),
            None => format!("{from} (SOCKS)"),
        }
    }
}

/// `StrictHostKeyChecking`: what to do with a server never seen before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strict {
    /// Refuse it.
    Yes,
    /// Show its key and ask (the default).
    Ask,
    /// Take it and remember it.
    AcceptNew,
    /// Take it.
    No,
}

/// The lines that apply to `name`, from `~/.ssh/config`.
pub fn resolve(name: &str) -> Host {
    let home = crate::wsl::ssh_home();
    let text = read(&home, &home.local("~/.ssh/config"), 0);
    resolve_in(&home, &text, name)
}

/// The names of the `Host` entries that are one host (no wildcards), in file order.
/// Not for the UI thread: a WSL distribution's may take starting it.
pub fn names() -> Vec<String> {
    let home = crate::wsl::ssh_home();
    names_in(&read(&home, &home.local("~/.ssh/config"), 0))
}

/// The file with every `Include` replaced by what it names, as OpenSSH reads it: an
/// included file's lines before its first `Host` belong to the block it was included in.
fn read(home: &SshHome, path: &Path, depth: usize) -> String {
    let Ok(text) = fs::read_to_string(path) else { return String::new() };
    if depth > 8 {
        return String::new();
    }
    let mut out = String::new();
    for line in text.lines() {
        match split(line) {
            Some((key, value)) if key.eq_ignore_ascii_case("include") => {
                // Marked, so the block in force before the Include is back after it.
                out.push_str(INCLUDE_START);
                out.push('\n');
                for word in words(value) {
                    for file in expand_include(home, &word) {
                        out.push_str(&read(home, &file, depth + 1));
                        out.push('\n');
                    }
                }
                out.push_str(INCLUDE_END);
                out.push('\n');
            }
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

/// Around an included file's lines in the text `read` returns.
const INCLUDE_START: &str = "\u{1}include-start";
const INCLUDE_END: &str = "\u{1}include-end";

/// An `Include` argument as files: `~` expanded, relative to `~/.ssh`, and a `*` in
/// the file name matched against the folder.
fn expand_include(home: &SshHome, word: &str) -> Vec<PathBuf> {
    let relative = !word.starts_with(['~', '/']) && !Path::new(word).is_absolute();
    let path = if relative { home.local(&format!("~/.ssh/{word}")) } else { home.local(word) };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let Some(dir) = path.parent() else { return Vec::new() };
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| glob(&name, n)))
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

fn resolve_in(home: &SshHome, text: &str, name: &str) -> Host {
    let mut host = Host {
        hostname: name.to_string(),
        port: None,
        user: None,
        identity_files: Vec::new(),
        identities_only: false,
        known_hosts: Vec::new(),
        strict: Strict::Ask,
        proxy_jump: None,
        forwards: Vec::new(),
        problems: Vec::new(),
    };
    let mut seen: Vec<String> = Vec::new();
    let mut hostname = None;
    let mut known_hosts = None;
    let mut strict = None;
    let mut identities_only = None;
    // Lines before the first `Host` apply to every host.
    let mut applies = true;
    // As OpenSSH: after an Include, the block in force before it applies again.
    let mut outer = Vec::new();
    for line in text.lines() {
        if line == INCLUDE_START {
            outer.push(applies);
            continue;
        }
        if line == INCLUDE_END {
            applies = outer.pop().unwrap_or(applies);
            continue;
        }
        let Some((key, value)) = split(line) else { continue };
        let key = key.to_ascii_lowercase();
        match key.as_str() {
            "host" => {
                applies = matches(&words(value), name);
                continue;
            }
            // Conditions dusktty can't judge (exec, canonical, ...): their lines are left out.
            "match" => {
                applies = value.trim().eq_ignore_ascii_case("all");
                continue;
            }
            _ => {}
        }
        if !applies {
            continue;
        }
        let first = !seen.contains(&key);
        if first {
            seen.push(key.clone());
        }
        let value = unquote(value.trim());
        match key.as_str() {
            "hostname" if first => hostname = Some(value),
            "port" if first => host.port = value.parse().ok(),
            "user" if first => host.user = Some(value),
            "identityfile" => host.identity_files.push(PathBuf::from(value)),
            "identitiesonly" if first => identities_only = Some(yes(&value)),
            "userknownhostsfile" if first => known_hosts = Some(value),
            "stricthostkeychecking" if first => {
                strict = Some(match value.to_ascii_lowercase().as_str() {
                    "yes" => Strict::Yes,
                    "no" | "off" => Strict::No,
                    "accept-new" => Strict::AcceptNew,
                    _ => Strict::Ask,
                })
            }
            "proxyjump" if first => host.proxy_jump = Some(value).filter(|v| !v.eq_ignore_ascii_case("none")),
            "localforward" | "dynamicforward" => {
                let local = key == "localforward";
                match parse_forward(&value, local) {
                    Some(forward) => host.forwards.push(forward),
                    None => host.problems.push(crate::lang::t!("hosts.bad_forward", kind = if local { "LocalForward" } else { "DynamicForward" }, value = value)),
                }
            }
            _ => {}
        }
    }
    if let Some(h) = hostname {
        host.hostname = h.replace("%h", name);
    }
    host.identities_only = identities_only.unwrap_or(false);
    host.strict = strict.unwrap_or(Strict::Ask);
    let expand = |text: &str| -> PathBuf {
        let local_user = home.user.clone().unwrap_or_default();
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('d') => out.push_str(&home.home),
                Some('h') => out.push_str(&host.hostname),
                Some('n') => out.push_str(name),
                Some('p') => out.push_str(&host.port.unwrap_or(22).to_string()),
                Some('r') => out.push_str(host.user.as_deref().unwrap_or(&local_user)),
                Some('u') => out.push_str(&local_user),
                Some('%') => out.push('%'),
                Some(other) => {
                    out.push('%');
                    out.push(other);
                }
                None => out.push('%'),
            }
        }
        home.local(&out)
    };
    host.identity_files = host.identity_files.iter().map(|p| expand(&p.to_string_lossy())).collect();
    host.known_hosts = match known_hosts {
        Some(files) => words(&files).iter().map(|f| expand(f)).collect(),
        None => vec![home.local("~/.ssh/known_hosts")],
    };
    host
}

/// A port forwarded by hand from the palette: `8080` (that port on the server),
/// `8080:db:5432` (as `ssh -L`) or `8080 db:5432` (as `LocalForward`), and
/// `socks 1080` or `-D 1080` for a SOCKS proxy.
pub fn parse_forward_request(text: &str) -> Option<Forward> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("socks").or_else(|| text.strip_prefix("-D")) {
        return parse_forward(rest.trim(), false);
    }
    if let Ok(port) = text.parse::<u16>() {
        return parse_forward(&format!("{port} localhost:{port}"), true).filter(|f| f.port != 0);
    }
    if !text.contains(char::is_whitespace) {
        let mut parts = text.rsplitn(3, ':');
        let (port, host, listen) = (parts.next()?, parts.next()?, parts.next()?);
        return parse_forward(&format!("{listen} {host}:{port}"), true).filter(|f| f.port != 0);
    }
    parse_forward(text, true).filter(|f| f.port != 0)
}

/// `[bind:]port host:hostport` (`LocalForward`) or `[bind:]port` (`DynamicForward`).
/// Unix socket paths aren't supported.
fn parse_forward(value: &str, local: bool) -> Option<Forward> {
    let parts = words(value);
    let (listen, to) = match (local, parts.as_slice()) {
        (true, [listen, to]) => (listen, Some(to)),
        (false, [listen]) => (listen, None),
        _ => return None,
    };
    let (bind, port) = match split_port(listen) {
        Some((bind, port)) => (bind, port),
        None => (String::new(), listen.parse().ok()?),
    };
    let bind = match bind.as_str() {
        "" | "localhost" => "127.0.0.1".to_string(),
        "*" => "0.0.0.0".to_string(),
        _ => bind,
    };
    let to = match to {
        Some(to) => Some(split_port(to).filter(|(host, _)| !host.is_empty())?),
        None => None,
    };
    Some(Forward { bind, port, to })
}

/// `host:port` or `[v6]:port`.
fn split_port(text: &str) -> Option<(String, u16)> {
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once("]:")?;
            (host, port)
        }
        None => text.rsplit_once(':')?,
    };
    Some((host.to_string(), port.parse().ok().filter(|p| *p != 0)?))
}

fn names_in(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = split(line) else { continue };
        if !key.eq_ignore_ascii_case("host") {
            continue;
        }
        for word in words(value) {
            if !word.contains(['*', '?', '!']) && !names.contains(&word) {
                names.push(word);
            }
        }
    }
    names
}

/// `Key value` or `Key=value`, skipping blank lines and comments.
fn split(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let at = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let (key, rest) = line.split_at(at);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    Some((key, rest))
}

/// Space-separated words, a quoted one kept whole.
fn words(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in value.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn unquote(value: &str) -> String {
    value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value).to_string()
}

fn yes(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "yes" | "true" | "on")
}

/// A `Host` line's patterns: one must match, and none of the `!` ones.
fn matches(patterns: &[String], name: &str) -> bool {
    let mut any = false;
    for pattern in patterns {
        match pattern.strip_prefix('!') {
            Some(p) if glob(p, name) => return false,
            Some(_) => {}
            None => any |= glob(pattern, name),
        }
    }
    any
}

/// `*` any run of characters, `?` any one; case-insensitive, as host names are.
fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// What a `known_hosts` file says about one host: its keys, and keys marked
/// `@revoked` (never to be accepted, for any host they name).
#[derive(Debug, Default)]
pub struct Remembered {
    pub keys: Vec<russh::keys::PublicKey>,
    pub revoked: Vec<russh::keys::PublicKey>,
}

/// The keys `path` remembers for `host` on `port`, as OpenSSH reads the file: a line
/// it can't read is skipped rather than spoiling the rest, hashed names are matched,
/// `@cert-authority` lines are left alone. A missing file remembers nothing.
pub fn remembered(path: &Path, host: &str, port: u16) -> io::Result<Remembered> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Remembered::default()),
        Err(e) => return Err(e),
    };
    Ok(remembered_in(&text, host, port))
}

fn remembered_in(text: &str, host: &str, port: u16) -> Remembered {
    let name = if port == 22 { host.to_string() } else { format!("[{host}]:{port}") };
    let mut found = Remembered::default();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let mut hosts = fields.next().unwrap_or_default();
        let revoked = hosts == "@revoked";
        if revoked {
            hosts = fields.next().unwrap_or_default();
        }
        if hosts.is_empty() || hosts.starts_with(['#', '@']) {
            continue;
        }
        let (Some(_kind), Some(key)) = (fields.next(), fields.next()) else { continue };
        if !hosts.split(',').any(|entry| names_host(entry, &name)) {
            continue;
        }
        let Ok(key) = russh::keys::parse_public_key_base64(key) else { continue };
        if revoked { found.revoked.push(key) } else { found.keys.push(key) }
    }
    found
}

/// Takes `host` (port `port`) off every `known_hosts` line, before its new key is
/// added: a line naming other hosts too keeps them, a line left with no host goes.
/// Returns the line numbers that changed.
pub fn forget_host_key(path: &Path, host: &str, port: u16) -> io::Result<Vec<usize>> {
    let text = fs::read_to_string(path)?;
    let (kept, changed) = without_host(&text, host, port);
    if !changed.is_empty() {
        crate::config::write_whole(path, kept.as_bytes())?;
    }
    Ok(changed)
}

fn without_host(text: &str, host: &str, port: u16) -> (String, Vec<usize>) {
    let name = if port == 22 { host.to_string() } else { format!("[{host}]:{port}") };
    let mut out = String::with_capacity(text.len());
    let mut changed = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let mut fields = line.splitn(3, ' ');
        let (Some(hosts), Some(kind), Some(rest)) = (fields.next(), fields.next(), fields.next()) else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        // Comments, and `@cert-authority` / `@revoked` lines, stay as they are.
        if hosts.starts_with(['#', '@']) {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let others: Vec<&str> = hosts.split(',').filter(|entry| !names_host(entry, &name)).collect();
        if others.len() == hosts.split(',').count() {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        changed.push(n + 1);
        if !others.is_empty() {
            out.push_str(&format!("{} {kind} {rest}\n", others.join(",")));
        }
    }
    (out, changed)
}

/// One `known_hosts` host entry: a name, or `|1|salt|hash` for a hashed one.
fn names_host(entry: &str, name: &str) -> bool {
    let Some(hashed) = entry.strip_prefix("|1|") else { return entry == name };
    let mut parts = hashed.split('|');
    let (Some(Ok(salt)), Some(Ok(hash))) =
        (parts.next().map(|p| BASE64_MIME.decode(p.as_bytes())), parts.next().map(|p| BASE64_MIME.decode(p.as_bytes())))
    else {
        return false;
    };
    Hmac::<Sha1>::new_from_slice(&salt).is_ok_and(|mac| mac.chain_update(name).verify_slice(&hash).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here() -> SshHome {
        SshHome::here()
    }

    const CONFIG: &str = "
User everyone-default-is-later

Host node1
    HostName 127.0.0.1
    Port 2201
Host node2
    HostName 127.0.0.1
    Port 2202
Host node1 node2
    User root
    StrictHostKeyChecking no
    UserKnownHostsFile /dev/null
    IdentityFile ~/.ssh/id_ed25519
    IdentitiesOnly yes

Host github-*  !github-skip
    HostName=github.com
    User git

Match exec \"true\"
    User never

Host *
    User fallback
    IdentityFile ~/.ssh/id_%r
    Port 2222
";

    #[test]
    fn first_value_wins_across_blocks() {
        let h = resolve_in(&here(), CONFIG, "node1");
        assert_eq!((h.hostname.as_str(), h.port), ("127.0.0.1", Some(2201)));
        // The line before any `Host` applies to all, and comes first.
        assert_eq!(h.user.as_deref(), Some("everyone-default-is-later"));
        assert_eq!(h.strict, Strict::No);
        assert!(h.identities_only);
        assert_eq!(h.known_hosts, vec![PathBuf::from("/dev/null")]);
        let home = crate::config::home().unwrap();
        assert_eq!(h.identity_files, vec![home.join(".ssh/id_ed25519"), home.join(".ssh/id_everyone-default-is-later")]);
    }

    #[test]
    fn patterns_and_negation() {
        let text = CONFIG.replacen("User everyone-default-is-later", "", 1);
        let h = resolve_in(&here(), &text, "github-work");
        assert_eq!((h.hostname.as_str(), h.user.as_deref(), h.port), ("github.com", Some("git"), Some(2222)));
        let skip = resolve_in(&here(), &text, "github-skip");
        assert_eq!((skip.hostname.as_str(), skip.user.as_deref()), ("github-skip", Some("fallback")));
        assert_eq!(skip.strict, Strict::Ask);
        assert_eq!(skip.known_hosts, vec![crate::config::home().unwrap().join(".ssh/known_hosts")]);
    }

    #[test]
    fn lines_after_an_include_are_back_in_the_outer_block() {
        let text = format!("{INCLUDE_START}\nHost orb\n  User orbuser\n{INCLUDE_END}\nUser me\nHost x\n  Port 2\n");
        assert_eq!(resolve_in(&here(), &text, "anything").user.as_deref(), Some("me"));
        assert_eq!(resolve_in(&here(), &text, "orb").user.as_deref(), Some("orbuser"));
    }

    #[test]
    fn host_names_for_the_palette() {
        assert_eq!(names_in(CONFIG), vec!["node1", "node2"]);
    }

    #[test]
    fn old_key_comes_off_only_that_host() {
        // A hashed line for [127.0.0.1]:2201, made with `ssh-keygen -H`'s scheme.
        let salt = [7u8; 20];
        let mac = Hmac::<Sha1>::new_from_slice(&salt).unwrap().chain_update("[127.0.0.1]:2201").finalize().into_bytes();
        let hashed = format!("|1|{}|{}", data_encoding::BASE64.encode(&salt), data_encoding::BASE64.encode(&mac));
        let text = format!(
            "# comment\n{hashed} ssh-ed25519 OLD\nother.host,[127.0.0.1]:2201 ssh-ed25519 OLD2 me@mac\n\
             [127.0.0.1]:2201 ssh-rsa KEEP\n[127.0.0.1]:2203 ssh-ed25519 KEEP2\n"
        );
        // Every key type goes: a server reinstalled may come back with another kind.
        let (kept, changed) = without_host(&text, "127.0.0.1", 2201);
        assert_eq!(changed, vec![2, 3, 4]);
        assert_eq!(kept, "# comment\nother.host ssh-ed25519 OLD2 me@mac\n[127.0.0.1]:2203 ssh-ed25519 KEEP2\n");
    }

    #[test]
    fn forwards_typed_by_hand() {
        let f = |text: &str| parse_forward_request(text).map(|f| f.describe());
        assert_eq!(f("8080").as_deref(), Some("localhost:8080 → localhost:8080"));
        assert_eq!(f("8080:db:5432").as_deref(), Some("localhost:8080 → db:5432"));
        assert_eq!(f("*:8080:db:5432").as_deref(), Some("0.0.0.0:8080 → db:5432"));
        assert_eq!(f(" 9000 db:5432 ").as_deref(), Some("localhost:9000 → db:5432"));
        assert_eq!(f("socks 1080").as_deref(), Some("localhost:1080 (SOCKS)"));
        assert_eq!(f("-D 1080").as_deref(), Some("localhost:1080 (SOCKS)"));
        for bad in ["", "0", "abc", "8080:db", "99999", "8080 db"] {
            assert_eq!(f(bad), None, "{bad}");
        }
    }

    #[test]
    fn forwards() {
        let f = |v: &str, local| parse_forward(v, local);
        assert_eq!(f("8181 localhost:81", true), Some(Forward { bind: "127.0.0.1".into(), port: 8181, to: Some(("localhost".into(), 81)) }));
        assert_eq!(f("*:5432 [fd00::5]:5432", true).unwrap().bind, "0.0.0.0");
        assert_eq!(f("[fd00::5]:5432 db:1", true).unwrap().to, Some(("db".into(), 1)));
        assert_eq!(f("1080", false), Some(Forward { bind: "127.0.0.1".into(), port: 1080, to: None }));
        assert_eq!(f("0.0.0.0:1080", false).unwrap().bind, "0.0.0.0");
        for (bad, local) in [("8181", true), ("/tmp/sock /tmp/remote", true), ("x y z", true), ("abc", false), ("80 host", true)] {
            assert!(f(bad, local).is_none(), "{bad}");
        }
        let text = "Host t\n  LocalForward 1 a:2\n  DynamicForward 3\n  LocalForward nope\nHost *\n  LocalForward 4 b:5\n";
        let h = resolve_in(&here(), text, "t");
        assert_eq!(h.forwards.iter().map(|f| f.port).collect::<Vec<_>>(), vec![1, 3, 4]);
        assert_eq!(h.problems.len(), 1);
        assert_eq!(h.forwards[0].describe(), "localhost:1 → a:2");
    }

    #[test]
    fn a_bad_line_spoils_nothing_and_revoked_keys_are_known() {
        let key = "AAAAC3NzaC1lZDI1NTE5AAAAIFTb3IZPRLDevn6OrtURuoZqLM2fqys6+yeQ1mPt6ZV0";
        let text = format!(
            "[127.0.0.1]:2201 127.0.0.1:2201 SSH-2.0-OpenSSH_9.6p1\n\
             garbage\n\
             [127.0.0.1]:2201 ssh-ed25519 {key}\n\
             @revoked [127.0.0.1]:2201 ssh-ed25519 {key}\n\
             @cert-authority *.example ssh-ed25519 {key}\n\
             other ssh-ed25519 {key}\n"
        );
        let found = remembered_in(&text, "127.0.0.1", 2201);
        assert_eq!((found.keys.len(), found.revoked.len()), (1, 1));
        assert!(remembered_in(&text, "elsewhere", 22).keys.is_empty());
    }

    #[test]
    fn globs() {
        assert!(glob("*", "anything"));
        assert!(glob("node?", "NODE1"));
        assert!(glob("*.example.com", "a.b.example.com"));
        assert!(!glob("*.example.com", "example.com"));
        assert!(glob("ssh_*", "ssh_config"));
    }
}
