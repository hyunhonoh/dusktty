//! PuTTY-style command line: `[-ssh] [-l user] [-pw password] [-P port] [user@]host`.
//!
//! Only the options PuTTY takes for an SSH login are accepted.
//! Anything else is rejected with a message instead of being silently ignored.

use crate::lang::t;

#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    /// `-P`; without it, what `~/.ssh/config` says, else 22.
    pub port: Option<u16>,
    pub user: Option<String>,
    pub password: Option<String>,
}

// The password never appears in debug output (test failures, a panic message).
impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .finish()
    }
}

/// Flags that only tune PuTTY/plink behavior and have no meaning here.
const IGNORED: &[&str] = &[
    "-ssh", "-2", "-4", "-6", "-v", "-batch", "-no-antispoof", "-t", "-agent", "-noagent", "-a",
    "-A", "-x", "-X", "-C",
];

pub fn parse(args: &[String]) -> Result<Target, String> {
    let mut user = None;
    let mut password = None;
    let mut port = None;
    let mut host: Option<String> = None;

    let mut it = args.iter();
    let mut position = 0;
    while let Some(arg) = it.next() {
        position += 1;
        let mut value = |name: &str| {
            position += 1;
            it.next().cloned().ok_or_else(|| t!("args.needs_value", name = name))
        };
        match arg.as_str() {
            "-l" => user = Some(value("-l")?),
            "-pw" => password = Some(value("-pw")?),
            "-P" => {
                let v = value("-P")?;
                port = Some(v.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| t!("args.bad_port", value = v))?);
            }
            a if IGNORED.contains(&a) => {}
            a if a.starts_with('@') => return Err(t!("args.saved_session").into()),
            // Named by position, not shown: an unquoted password with a space in it can
            // leave a piece that looks like an option.
            a if a.starts_with('-') && a.len() > 1 => {
                return Err(t!("args.unsupported", position = position));
            }
            a => {
                if host.is_some() {
                    // Not shown: it can be part of a password that had a space in it.
                    return Err(t!("args.after_host").into());
                }
                host = Some(a.to_string());
            }
        }
    }

    let mut host = host.ok_or(t!("args.no_host"))?;
    if let Some((u, h)) = host.rsplit_once('@') {
        // `-l` wins over `user@host`, as in PuTTY.
        if user.is_none() && !u.is_empty() {
            user = Some(u.to_string());
        }
        host = h.to_string();
    }
    if host.is_empty() {
        return Err(t!("args.no_host").into());
    }
    Ok(Target { host, port, user: user.filter(|u| !u.is_empty()), password })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Target, String> {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn putty_style() {
        let t = p(&["-ssh", "-pw", "secret", "-l", "a.b.c", "-P", "2222", "example.com"]).unwrap();
        assert_eq!(
            t,
            Target {
                host: "example.com".into(),
                port: Some(2222),
                user: Some("a.b.c".into()),
                password: Some("secret".into())
            }
        );
    }

    #[test]
    fn user_at_host_and_default_port() {
        let t = p(&["me@example.com"]).unwrap();
        assert_eq!((t.user.as_deref(), t.host.as_str(), t.port), (Some("me"), "example.com", None));
        let t = p(&["-l", "other", "me@example.com"]).unwrap();
        assert_eq!(t.user.as_deref(), Some("other"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(p(&[]).is_err());
        assert!(p(&["-P", "0", "h"]).is_err());
        assert!(p(&["-P", "x", "h"]).is_err());
        assert!(p(&["-pw"]).is_err());
        assert!(p(&["-load", "s"]).is_err());
        assert!(p(&["@saved"]).is_err());
        assert!(p(&["h", "uptime"]).is_err());
        assert!(p(&["me@"]).is_err());
    }

    #[test]
    fn ignores_plink_tuning_flags() {
        assert_eq!(p(&["-no-antispoof", "-batch", "-v", "h"]).unwrap().host, "h");
    }
}
