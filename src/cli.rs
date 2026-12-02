//! The command line:
//!
//! - `dusktty -e command args...` runs a command in the first pane, as in Ghostty.
//! - `dusktty --font-size=16` sets a setting for this run, any key the config file takes.
//! - `dusktty --layout=lab` opens a saved layout.
//! - `dusktty [-l user] [-pw password] [-P port] [user@]host` connects there over the
//!   built-in SSH, as PuTTY does.

use crate::args::{self, Target};
use crate::ssh;

#[derive(Debug, Default)]
pub struct Cli {
    /// What the first pane runs instead of a plain shell.
    pub command: Option<String>,
    pub target: Option<Target>,
    /// A saved layout to open instead of one shell.
    pub layout: Option<String>,
    /// `--key=value` options as config lines, applied over the config file.
    pub settings: String,
    pub problems: Vec<String>,
}

pub fn parse(args: &[String]) -> Cli {
    let mut cli = Cli::default();
    let mut putty = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-e" => {
                let words: Vec<&str> = rest.by_ref().map(String::as_str).collect();
                if words.is_empty() {
                    cli.problems.push(crate::lang::t!("cli.needs_command").into());
                } else {
                    let quote = if cfg!(windows) { windows_quote } else { shell_quote };
                    cli.command = Some(words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" "));
                }
            }
            // The word after these is their value whatever it looks like: a password
            // may start with `--` or be `-e`.
            "-pw" | "-l" | "-P" => {
                putty.push(arg.clone());
                putty.extend(rest.next().cloned());
            }
            // Added by macOS when an app is opened from the Finder on old systems.
            a if a.starts_with("-psn_") => {}
            a if a.starts_with("--layout=") => cli.layout = Some(a["--layout=".len()..].to_string()),
            a if a.starts_with("--") => match a[2..].split_once('=') {
                Some((key, value)) => {
                    cli.settings.push_str(&format!("{key} = {value}\n"));
                }
                None => cli.problems.push(crate::lang::t!("cli.bad_setting", arg = a)),
            },
            _ => putty.push(arg.clone()),
        }
    }
    if !putty.is_empty() {
        match args::parse(&putty) {
            Ok(target) => cli.target = Some(target),
            Err(e) => cli.problems.push(e),
        }
    }
    cli
}

/// A PuTTY-style address for the built-in SSH; `-pw` goes with it, in memory only.
pub fn ssh_spec(target: &Target) -> ssh::Spec {
    ssh::Spec { host: target.host.clone(), user: target.user.clone(), port: target.port, password: target.password.clone(), home: None }
}

/// A command line without PuTTY/plink's `-pw <password>`, for anything that is kept
/// (layouts, the session).
pub fn without_password(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "-pw" {
            words.next();
        } else {
            out.push(word.clone());
        }
    }
    out
}

/// The same for a command already joined into one line (`-e`), split and quoted
/// back by the rules it runs under.
pub fn line_without_password(line: &str) -> String {
    let words = if cfg!(windows) { windows_words(line) } else { shell_words(line) };
    if !words.iter().any(|w| w == "-pw") {
        return line.to_string();
    }
    let quote = if cfg!(windows) { windows_quote } else { shell_quote };
    without_password(&words).iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ")
}

/// Words of a shell command line as `sh` reads them: spaces separate, single and
/// double quotes and backslashes keep things together.
fn shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => words.extend(word.take()),
            '\'' => word.get_or_insert_with(String::new).extend(chars.by_ref().take_while(|&c| c != '\'')),
            '"' => word.get_or_insert_with(String::new).extend(chars.by_ref().take_while(|&c| c != '"')),
            '\\' => word.get_or_insert_with(String::new).extend(chars.next()),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    words
}

/// One word for `sh -c`, quoted only when it needs to be.
pub fn shell_quote(word: &str) -> String {
    let plain = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c));
    if plain {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// A word for a Windows command line, quoted as programs there read it back
/// (the C runtime's rules, as [`windows_words`] reads them).
pub fn windows_quote(word: &str) -> String {
    if !word.is_empty() && !word.contains([' ', '\t', '"']) {
        return word.to_string();
    }
    let mut out = String::from('"');
    let mut slashes = 0;
    for c in word.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                // Backslashes before a quote are doubled, and the quote escaped.
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                out.push('"');
                slashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            out.extend(std::iter::repeat_n('\\', slashes));
            slashes = 0;
            out.push(c);
        }
    }
    // Before the closing quote they are doubled too.
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// A dropped Windows path as typed into cmd or PowerShell: always quoted, so `&`,
/// `^`, `,` and the like stay part of it. cmd still expands `%NAME%` in quotes.
pub fn typed_windows_path(path: &str, powershell: bool) -> String {
    if powershell {
        format!("'{}'", path.replace('\'', "''"))
    } else {
        format!("\"{path}\"")
    }
}

/// A Windows command line split into its words, as the C runtime does
/// (`CommandLineToArgvW`): spaces split outside quotes, `\"` is a quote, and other
/// backslashes are themselves.
pub fn windows_words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted, mut started) = (Vec::new(), String::new(), false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut slashes = 1;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    slashes += 1;
                }
                if chars.peek() == Some(&'"') {
                    word.extend(std::iter::repeat_n('\\', slashes / 2));
                    if slashes % 2 == 1 {
                        chars.next();
                        word.push('"');
                    }
                } else {
                    word.extend(std::iter::repeat_n('\\', slashes));
                }
                started = true;
            }
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                word.push('"');
            }
            '"' => {
                quoted = !quoted;
                started = true;
            }
            ' ' | '\t' if !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// A Windows path as WSL sees it: `C:\\Users\\me` is `/mnt/c/Users/me`, and a file
/// inside a distribution (`\\\\wsl$\\Ubuntu\\home\\me`, `\\\\wsl.localhost\\…`) is
/// `/home/me`. None for a path WSL can't reach (another machine's share).
pub fn wsl_path(path: &str) -> Option<String> {
    let unix = |rest: &str| rest.replace('\\', "/");
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = unix(&path[2..]);
        return Some(format!("/mnt/{}/{}", (bytes[0] as char).to_ascii_lowercase(), rest.trim_start_matches('/')));
    }
    let share = path.strip_prefix(r"\\").or_else(|| path.strip_prefix("//"))?;
    let (server, rest) = share.split_once(['\\', '/'])?;
    if !server.eq_ignore_ascii_case("wsl$") && !server.eq_ignore_ascii_case("wsl.localhost") {
        return None;
    }
    // Past the distribution's name.
    let rest = rest.split_once(['\\', '/']).map_or("", |(_, rest)| rest);
    Some(format!("/{}", unix(rest)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_for_wsl() {
        assert_eq!(wsl_path(r"C:\Users\me\a b.txt").as_deref(), Some("/mnt/c/Users/me/a b.txt"));
        assert_eq!(typed_windows_path(r"C:\R&D\it's.txt", false), r#""C:\R&D\it's.txt""#);
        assert_eq!(typed_windows_path(r"C:\R&D\it's.txt", true), r"'C:\R&D\it''s.txt'");
        assert_eq!(wsl_path(r"D:\").as_deref(), Some("/mnt/d/"));
        assert_eq!(wsl_path(r"\\wsl$\Ubuntu\home\me\x").as_deref(), Some("/home/me/x"));
        assert_eq!(wsl_path(r"\\wsl.localhost\Ubuntu-22.04\etc").as_deref(), Some("/etc"));
        assert_eq!(wsl_path(r"\\server\share\x"), None);
        assert_eq!(wsl_path("relative"), None);
    }

    #[test]
    fn windows_command_lines() {
        let words = ["plink", "-pw", "a b&c|^%PATH%!'\"", r"C:\Program Files\", "", r#"x\"y"#];
        let line = words.iter().map(|w| windows_quote(w)).collect::<Vec<_>>().join(" ");
        assert_eq!(windows_words(&line), words);
        assert_eq!(windows_words(r#"wsl.exe  ~ "a ""b"" c""#), ["wsl.exe", "~", r#"a "b" c"#]);
    }

    fn p(args: &[&str]) -> Cli {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn command_after_e_takes_the_rest() {
        let cli = p(&["--font-size=16", "-e", "plink", "-ssh", "my host", "it's"]);
        // Quoted for the shell that reads it back: sh, or Windows' C runtime.
        let quoted = if cfg!(windows) { r#"plink -ssh "my host" it's"# } else { r"plink -ssh 'my host' 'it'\''s'" };
        assert_eq!(cli.command.as_deref(), Some(quoted));
        assert_eq!(cli.settings, "font-size = 16\n");
        assert_eq!(p(&["--layout=lab"]).layout.as_deref(), Some("lab"));
        assert!(cli.target.is_none() && cli.problems.is_empty());
    }

    #[test]
    fn values_after_putty_options_stay_theirs() {
        let cli = p(&["-pw", "--x=1", "-l", "-e", "-P", "22", "h"]);
        let target = cli.target.unwrap();
        assert_eq!((target.password.as_deref(), target.user.as_deref(), target.host.as_str()), (Some("--x=1"), Some("-e"), "h"));
        assert!(cli.settings.is_empty() && cli.command.is_none() && cli.problems.is_empty());
    }

    #[test]
    fn putty_address() {
        let cli = p(&["-ssh", "-pw", "secret", "-l", "me", "-P", "2222", "example.com"]);
        let target = cli.target.unwrap();
        assert_eq!((target.host.as_str(), target.port, target.user.as_deref()), ("example.com", Some(2222), Some("me")));
        let spec = ssh_spec(&target);
        assert_eq!(spec.destination(), "me@example.com:2222");
        assert_eq!(spec.password.as_deref(), Some("secret"));
        assert!(!format!("{spec:?}").contains("secret"));
    }

    #[test]
    fn passwords_come_out_of_kept_commands() {
        let cli = p(&["-e", "plink", "-ssh", "-pw", "it's secret", "-P", "22", "me@host"]);
        let line = cli.command.unwrap();
        assert!(line.contains("secret"));
        assert_eq!(line_without_password(&line), "plink -ssh -P 22 me@host");
        assert_eq!(line_without_password("htop -d 5"), "htop -d 5");
        if cfg!(windows) {
            let saved = line_without_password(r#""C:\Program Files\PuTTY\plink.exe" -load lab -pw x"#);
            assert_eq!(saved, r#""C:\Program Files\PuTTY\plink.exe" -load lab"#);
        }
    }

    #[test]
    fn problems_are_reported_not_fatal() {
        let cli = p(&["--nonsense", "-e"]);
        assert_eq!(cli.problems.len(), 2);
        assert!(p(&["-psn_0_12345"]).problems.is_empty());
    }
}
