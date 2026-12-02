//! WSL, on Windows: the Linux distributions installed, a tab that runs one directly (as
//! Windows Terminal's profiles do, with no PowerShell in between), and a distribution's
//! `~/.ssh` for dusktty's own SSH (`ssh-config = wsl`), read through `\\wsl.localhost`.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config;

/// Where dusktty's SSH reads `~/.ssh` from (`ssh-config`).
#[derive(Debug, Clone, Default, PartialEq)]
pub enum SshConfig {
    /// The WSL distribution's of the pane it is opened from, else this machine's
    /// (`auto`). Settled for each connection (`follow`).
    #[default]
    Auto,
    /// This machine's own (`windows`): `%USERPROFILE%\.ssh` on Windows.
    Here,
    /// A WSL distribution's (`wsl`): the default one, or the one named (`wsl:Ubuntu`).
    Wsl(Option<String>),
}

impl SshConfig {
    /// As the setting writes it.
    pub fn name(&self) -> String {
        match self {
            SshConfig::Auto => "auto".into(),
            SshConfig::Here => "windows".into(),
            SshConfig::Wsl(None) => "wsl".into(),
            SshConfig::Wsl(Some(name)) => format!("wsl:{name}"),
        }
    }

    pub fn parse(value: &str) -> Option<SshConfig> {
        match value {
            "auto" => Some(SshConfig::Auto),
            "windows" => Some(SshConfig::Here),
            "wsl" => Some(SshConfig::Wsl(None)),
            _ => value.strip_prefix("wsl:").filter(|name| !name.is_empty()).map(|name| SshConfig::Wsl(Some(name.to_string()))),
        }
    }
}

/// A Linux distribution installed in WSL.
#[derive(Debug, Clone)]
pub struct Distro {
    pub name: String,
    /// The one `wsl.exe` starts when none is named.
    pub default: bool,
    /// The user it logs in as, unless its `/etc/wsl.conf` names one.
    #[cfg_attr(not(windows), allow(dead_code))]
    uid: u32,
}

/// The distributions installed, from the registry (WSL needn't be running). Docker
/// Desktop's own are left out: they aren't for working in.
pub fn distros() -> Vec<Distro> {
    #[cfg(windows)]
    let mut all = registry::distros();
    #[cfg(not(windows))]
    let mut all: Vec<Distro> = Vec::new();
    all.retain(|d| !d.name.starts_with("docker-desktop"));
    all
}

/// The command line of a tab in `distro` (the default one for `None`), in `cwd` (a
/// Linux path) or else the home folder.
pub fn command(distro: Option<&str>, cwd: Option<&str>) -> String {
    let mut words = vec!["wsl.exe"];
    if let Some(distro) = distro {
        words.extend(["-d", distro]);
    }
    words.extend(["--cd", cwd.unwrap_or("~")]);
    words.into_iter().map(crate::cli::windows_quote).collect::<Vec<_>>().join(" ")
}

/// For a command line that only opens a shell in WSL (`wsl.exe ~`, `wsl.exe -d Ubuntu
/// --cd /srv`), the distribution (`None` inside for the default one); `None` for any
/// other command, so one with more to it (`-u root`, `htop`) is kept as it is.
pub fn distro_of(line: &str) -> Option<Option<String>> {
    shell_parts(line).map(|(distro, _)| distro)
}

/// The same for such a line, with the folder it starts in (`~` for `wsl.exe ~`).
pub fn shell_parts(line: &str) -> Option<(Option<String>, Option<String>)> {
    let words = crate::cli::windows_words(line);
    let program = words.first()?.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
    if program != "wsl" && program != "wsl.exe" {
        return None;
    }
    let (mut distro, mut cwd) = (None, None);
    let mut rest = words.iter().skip(1);
    while let Some(word) = rest.next() {
        match word.as_str() {
            "~" => cwd = Some("~".to_string()),
            "--cd" => cwd = Some(rest.next()?.clone()),
            "-d" | "--distribution" => distro = Some(rest.next()?.clone()),
            _ => return None,
        }
    }
    Some((distro, cwd))
}

/// Where `~/.ssh` is and whom to log in as by default, for dusktty's SSH.
#[derive(Debug, Clone)]
pub struct SshHome {
    /// The home folder as the config's paths are written (`/home/me` in WSL).
    pub home: String,
    /// The login name when the config names none, and `%u`.
    pub user: Option<String>,
    /// `\\wsl.localhost\Ubuntu` when it is a WSL distribution's.
    root: Option<String>,
}

impl SshHome {
    /// This machine's own.
    pub fn here() -> SshHome {
        SshHome { home: config::home().map(|h| h.display().to_string()).unwrap_or_default(), user: config::local_user(), root: None }
    }

    /// A path as the config writes it (`~/.ssh/id_ed25519`, `/home/me/.ssh/config`)
    /// as this machine opens it.
    pub fn local(&self, path: &str) -> PathBuf {
        let Some(root) = &self.root else {
            return match config::after_tilde(path) {
                Some(rest) => PathBuf::from(&self.home).join(rest),
                None => PathBuf::from(path),
            };
        };
        match path.strip_prefix("~/") {
            Some(rest) => linux_to_windows(root, &format!("{}/{rest}", self.home.trim_end_matches('/'))),
            None => linux_to_windows(root, path),
        }
    }

    /// For the log: whose folder it is.
    fn describe(&self) -> String {
        format!("{}{}", self.root.as_deref().unwrap_or_default(), self.home)
    }
}

/// A Linux path in the distribution at `root` (`\\wsl.localhost\Ubuntu`) as Windows
/// opens it: `/mnt/c/x` is `C:\x`, anything else is under `root`. `/dev/null` stays,
/// meaning no file; a relative path stays as it is.
fn linux_to_windows(root: &str, path: &str) -> PathBuf {
    if path == "/dev/null" || !path.starts_with('/') {
        return PathBuf::from(path);
    }
    if let Some(rest) = path.strip_prefix("/mnt/") {
        let mut chars = rest.chars();
        if let Some(drive) = chars.next().filter(char::is_ascii_alphabetic) {
            let after = chars.as_str();
            if after.is_empty() || after.starts_with('/') {
                let after = after.trim_start_matches('/').replace('/', "\\");
                return PathBuf::from(format!("{}:\\{after}", drive.to_ascii_uppercase()));
            }
        }
    }
    PathBuf::from(format!("{root}{}", path.replace('/', "\\")))
}

/// How long a WSL distribution that couldn't be read is left before trying again.
const RETRY: Duration = Duration::from_secs(30);

/// The `ssh-config` setting, and what came of finding each distribution's home: the
/// home, or why not and when.
struct Choice {
    setting: SshConfig,
    found: Vec<(SshConfig, Found)>,
}

/// A distribution's home, or why it couldn't be read and when.
type Found = Result<SshHome, (String, Instant)>;

impl Choice {
    /// Here or a distribution: the one meant for a connection from `from` (where
    /// `auto` follows the pane it is opened from).
    fn meant(&self, from: &SshConfig) -> SshConfig {
        match (&self.setting, from) {
            (SshConfig::Auto, SshConfig::Auto) => SshConfig::Here,
            (SshConfig::Auto, from) => from.clone(),
            (setting, _) => setting.clone(),
        }
    }

    fn found(&self, meant: &SshConfig) -> Option<&Found> {
        self.found.iter().find(|(of, _)| of == meant).map(|(_, found)| found)
    }
}

static CHOICE: Mutex<Choice> = Mutex::new(Choice { setting: SshConfig::Auto, found: Vec::new() });

/// Held while a distribution is being read, so it is read once; `CHOICE` stays free
/// for the UI thread meanwhile.
static FINDING: Mutex<()> = Mutex::new(());

/// The settings were read: where SSH reads `~/.ssh` from from now on.
pub fn use_for_ssh(setting: &SshConfig) {
    let mut choice = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
    if choice.setting != *setting {
        choice.setting = setting.clone();
        choice.found.clear();
    }
}

/// Whether `ssh_home` would answer at once: no WSL distribution to read first.
pub fn ssh_home_ready(from: &SshConfig) -> bool {
    let choice = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
    let meant = choice.meant(from);
    meant == SshConfig::Here || choice.found(&meant).is_some()
}

/// Why the WSL distribution's `~/.ssh` couldn't be read, when it is meant to be.
pub fn ssh_home_problem(from: &SshConfig) -> Option<String> {
    let choice = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
    match choice.found(&choice.meant(from)) {
        Some(Err((why, _))) => Some(why.clone()),
        _ => None,
    }
}

/// Where SSH reads `~/.ssh` from for a connection from `from`: a WSL shell's
/// distribution (`Wsl`), or this machine (`Here`). A WSL distribution that can't be
/// read gives this machine's own for a while, which nothing should connect with:
/// `ssh_home_problem` says why. Reading one that isn't running starts it, which can
/// take a few seconds: not for the UI thread.
pub fn ssh_home(from: &SshConfig) -> SshHome {
    // What is known, without waiting on a read in progress elsewhere.
    let known = || -> Result<SshHome, SshConfig> {
        let choice = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
        let meant = choice.meant(from);
        match (&meant, choice.found(&meant)) {
            (SshConfig::Here, _) => Ok(SshHome::here()),
            (_, Some(Ok(home))) => Ok(home.clone()),
            (_, Some(Err((_, when)))) if when.elapsed() < RETRY => Ok(SshHome::here()),
            _ => Err(meant),
        }
    };
    if let Ok(home) = known() {
        return home;
    }
    let _finding = FINDING.lock().unwrap_or_else(|e| e.into_inner());
    // Another thread may have read it while this one waited.
    let setting = match known() {
        Ok(home) => return home,
        Err(setting) => setting,
    };
    let SshConfig::Wsl(name) = &setting else { return SshHome::here() };
    let found = find_home(name.as_deref());
    match &found {
        Ok(home) => crate::log::log!("ssh-config = wsl: reading {}", home.describe()),
        Err(why) => crate::log::log!("ssh-config = wsl: {why}"),
    }
    let mut choice = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
    choice.found.retain(|(of, _)| *of != setting);
    choice.found.push((setting, found.clone().map_err(|why| (why, Instant::now()))));
    found.unwrap_or_else(|_| SshHome::here())
}

#[cfg(windows)]
fn find_home(name: Option<&str>) -> Result<SshHome, String> {
    let all = distros();
    let distro = match name {
        Some(name) => all.iter().find(|d| d.name.eq_ignore_ascii_case(name)).ok_or(format!("no distribution named {name}"))?,
        None => all.iter().find(|d| d.default).or(all.first()).ok_or("no distribution installed")?,
    };
    // `wsl.localhost` since Windows 11 and late Windows 10, `wsl$` before.
    for server in ["wsl.localhost", "wsl$"] {
        let root = format!(r"\\{server}\{}", distro.name);
        let Ok(passwd) = std::fs::read_to_string(format!(r"{root}\etc\passwd")) else { continue };
        let wsl_conf = std::fs::read_to_string(format!(r"{root}\etc\wsl.conf")).unwrap_or_default();
        let (user, home) = account(&passwd, &wsl_conf, distro.uid).ok_or(format!("no user {} in {}", distro.uid, distro.name))?;
        return Ok(SshHome { home, user: Some(user), root: Some(root) });
    }
    Err(format!("{}'s files can't be read", distro.name))
}

#[cfg(not(windows))]
fn find_home(_name: Option<&str>) -> Result<SshHome, String> {
    Err("WSL is Windows only".into())
}

/// The user a distribution logs in as, and its home: the one `[user] default` in
/// `/etc/wsl.conf` names, else the one with the uid WSL keeps.
#[cfg_attr(not(windows), allow(dead_code))]
fn account(passwd: &str, wsl_conf: &str, uid: u32) -> Option<(String, String)> {
    let named = default_user(wsl_conf);
    passwd.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, id, _, _, home, ..] = fields.as_slice() else { return None };
        let this = match &named {
            Some(user) => *name == user.as_str(),
            None => id.parse::<u32>() == Ok(uid),
        };
        this.then(|| (name.to_string(), home.to_string()))
    })
}

/// `default = me` under `[user]` in `/etc/wsl.conf`.
#[cfg_attr(not(windows), allow(dead_code))]
fn default_user(wsl_conf: &str) -> Option<String> {
    let mut section = String::new();
    for line in wsl_conf.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_ascii_lowercase();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if section == "user" && key.trim().eq_ignore_ascii_case("default") {
            let value = value.trim().trim_matches('"');
            return (!value.is_empty()).then(|| value.to_string());
        }
    }
    None
}

#[cfg(windows)]
mod registry {
    use super::Distro;

    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    const KEY_READ: u32 = 0x20019;
    const RRF_RT_REG_SZ: u32 = 0x2;
    const RRF_RT_REG_DWORD: u32 = 0x10;
    const LXSS: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(key: isize, subkey: *const u16, options: u32, access: u32, result: *mut isize) -> u32;
        fn RegEnumKeyExW(
            key: isize,
            index: u32,
            name: *mut u16,
            name_len: *mut u32,
            reserved: *const u32,
            class: *mut u16,
            class_len: *mut u32,
            written: *mut u64,
        ) -> u32;
        fn RegGetValueW(key: isize, subkey: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut u8, len: *mut u32) -> u32;
        fn RegCloseKey(key: isize) -> u32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// A value of `subkey` under `key`, as `flags` asks for it; its bytes.
    fn value(key: isize, subkey: &str, name: &str, flags: u32, data: &mut [u8]) -> Option<usize> {
        let mut len = data.len() as u32;
        // SAFETY: the strings end in 0 and live through the call; `len` is the buffer's size.
        let result = unsafe {
            RegGetValueW(key, wide(subkey).as_ptr(), wide(name).as_ptr(), flags, std::ptr::null_mut(), data.as_mut_ptr(), &mut len)
        };
        (result == 0).then_some(len as usize)
    }

    fn string(key: isize, subkey: &str, name: &str) -> Option<String> {
        let mut data = [0u8; 1024];
        let len = value(key, subkey, name, RRF_RT_REG_SZ, &mut data)?;
        let units: Vec<u16> = data[..len].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
    }

    fn dword(key: isize, subkey: &str, name: &str) -> Option<u32> {
        let mut data = [0u8; 4];
        value(key, subkey, name, RRF_RT_REG_DWORD, &mut data)?;
        Some(u32::from_le_bytes(data))
    }

    /// `HKCU\…\Lxss`: a key per distribution, named by its GUID, and the default's GUID.
    pub fn distros() -> Vec<Distro> {
        let mut key = 0;
        // SAFETY: opens a key for reading; closed below.
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(LXSS).as_ptr(), 0, KEY_READ, &mut key) } != 0 {
            return Vec::new();
        }
        let default = string(key, "", "DefaultDistribution");
        let mut found = Vec::new();
        for index in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let null = std::ptr::null_mut();
            // SAFETY: `len` is the buffer's size in characters; the rest is not asked for.
            if unsafe { RegEnumKeyExW(key, index, name.as_mut_ptr(), &mut len, std::ptr::null(), null, null.cast(), null.cast()) } != 0 {
                break;
            }
            let guid = String::from_utf16_lossy(&name[..len as usize]);
            let Some(distro) = string(key, &guid, "DistributionName") else { continue };
            let uid = dword(key, &guid, "DefaultUid").unwrap_or(0);
            found.push(Distro { name: distro, default: default.as_deref() == Some(guid.as_str()), uid });
        }
        // SAFETY: the key opened above.
        unsafe { RegCloseKey(key) };
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        assert_eq!(SshConfig::parse("auto"), Some(SshConfig::Auto));
        for setting in [SshConfig::Auto, SshConfig::Here, SshConfig::Wsl(None), SshConfig::Wsl(Some("Ubuntu 24".into()))] {
            assert_eq!(SshConfig::parse(&setting.name()), Some(setting));
        }
        assert_eq!(SshConfig::parse("windows"), Some(SshConfig::Here));
        assert_eq!(SshConfig::parse("wsl"), Some(SshConfig::Wsl(None)));
        assert_eq!(SshConfig::parse("wsl:Ubuntu-22.04"), Some(SshConfig::Wsl(Some("Ubuntu-22.04".into()))));
        assert_eq!(SshConfig::parse("wsl:"), None);
        assert_eq!(SshConfig::parse("linux"), None);
    }

    #[test]
    fn command_lines() {
        assert_eq!(command(Some("Ubuntu"), None), "wsl.exe -d Ubuntu --cd ~");
        assert_eq!(command(None, Some("/home/me/my dir")), r#"wsl.exe --cd "/home/me/my dir""#);
        assert_eq!(distro_of(&command(Some("Ubuntu 24"), None)), Some(Some("Ubuntu 24".into())));
        assert_eq!(distro_of("wsl.exe ~"), Some(None));
        assert_eq!(distro_of(r"C:\Windows\System32\wsl.exe --distribution Debian"), Some(Some("Debian".into())));
        assert_eq!(distro_of("wsl -e htop"), None);
        assert_eq!(distro_of("wsl.exe htop"), None);
        assert_eq!(distro_of("wsl.exe -u root ~"), None);
        assert_eq!(distro_of("powershell.exe"), None);
        assert_eq!(shell_parts(&command(None, Some("/srv/my app"))), Some((None, Some("/srv/my app".into()))));
        assert_eq!(shell_parts("wsl.exe ~"), Some((None, Some("~".into()))));
    }

    #[test]
    fn linux_paths_from_windows() {
        let home = SshHome { home: "/home/me".into(), user: Some("me".into()), root: Some(r"\\wsl.localhost\Ubuntu".into()) };
        let path = |p: &str| home.local(p).display().to_string();
        assert_eq!(path("~/.ssh/config"), r"\\wsl.localhost\Ubuntu\home\me\.ssh\config");
        assert_eq!(path("/etc/ssh/ssh_known_hosts"), r"\\wsl.localhost\Ubuntu\etc\ssh\ssh_known_hosts");
        assert_eq!(path("/mnt/c/Users/me/.ssh/id_rsa"), r"C:\Users\me\.ssh\id_rsa");
        assert_eq!(path("/mnt/d"), r"D:\");
        assert_eq!(path("/mnt/wsl/x"), r"\\wsl.localhost\Ubuntu\mnt\wsl\x");
        assert_eq!(path("/dev/null"), "/dev/null");
    }

    #[test]
    fn the_user_wsl_logs_in_as() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\nme:x:1000:1000:Me,,,:/home/me:/bin/bash\nother:x:1001:1001::/srv/other:/bin/sh\n";
        assert_eq!(account(passwd, "", 1000), Some(("me".into(), "/home/me".into())));
        assert_eq!(account(passwd, "", 0), Some(("root".into(), "/root".into())));
        let conf = "[boot]\nsystemd=true\n# default = nobody\n[user]\ndefault = \"other\"\n";
        assert_eq!(account(passwd, conf, 1000), Some(("other".into(), "/srv/other".into())));
        assert_eq!(account(passwd, "[user]\ndefault=ghost\n", 1000), None);
    }
}
