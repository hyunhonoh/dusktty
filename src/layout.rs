//! Window layouts on disk: the tabs, how each is split and in what proportion, and
//! what each pane started in. Named layouts live in `~/.config/dusktty/layouts/` as
//! JSON a person can edit; the windows open when dusktty last quit are kept the same
//! way, to come back on the next start.

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::lang::t;
use crate::config;

/// One window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub tabs: Vec<Node>,
    /// Names given to the tabs by hand, in the same order; empty for one without.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// The tab in front, from 0.
    #[serde(default)]
    pub active: usize,
    /// Where the window was, for the session; a named layout opens anywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<WindowBounds>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Node {
    Pane {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// Typed into the shell when it starts (`ssh node1`); the shell stays when it ends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<String>,
        /// Run through the login shell instead of an interactive one; the pane closes
        /// when it ends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// A shell on another machine over dusktty's own SSH (`node1`, `root@host:2222`)
        /// instead of a local one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ssh: Option<String>,
        /// Whose `~/.ssh` that SSH reads (`windows`, `wsl:Ubuntu`), as `ssh-config` writes it.
        #[serde(default, rename = "ssh-config", skip_serializing_if = "Option::is_none")]
        ssh_config: Option<String>,
    },
    Split {
        /// `right` puts `second` right of `first`, `down` below it.
        direction: Direction,
        /// `first`'s share of the space.
        #[serde(default = "half")]
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Right,
    Down,
}

fn half() -> f32 {
    0.5
}

/// The session file: every window open at the last quit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub windows: Vec<Layout>,
}

pub fn layouts_dir() -> Option<PathBuf> {
    Some(config::user_config_dir()?.join("layouts"))
}

/// Names of the saved layouts, sorted.
pub fn names() -> Vec<String> {
    let Some(dir) = layouts_dir() else { return Vec::new() };
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_string))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

pub fn load(name: &str) -> Result<Layout, String> {
    let path = layouts_dir().ok_or(t!("common.no_home"))?.join(format!("{name}.json"));
    let text = fs::read_to_string(&path).map_err(|e| t!("layout.read_failed", name = name, error = e))?;
    let layout: Layout = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if layout.tabs.is_empty() {
        return Err(t!("layout.no_tabs", path = path.display()));
    }
    Ok(layout)
}

pub fn save(name: &str, layout: &Layout) -> io::Result<PathBuf> {
    let dir = layouts_dir().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, t!("common.no_home")))?;
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", file_name(name)));
    let named = Layout { bounds: None, ..layout.clone() };
    config::write_whole(&path, (serde_json::to_string_pretty(&named)? + "\n").as_bytes())?;
    Ok(path)
}

/// A layout name as a file name: path separators and the like become `-`.
fn file_name(name: &str) -> String {
    let cleaned: String = name.trim().chars().map(|c| if "/\\:*?\"<>|".contains(c) || c.is_control() { '-' } else { c }).collect();
    let device = cfg!(windows) && crate::transfer::reserved_on_windows(&cleaned);
    if cleaned.is_empty() || cleaned.starts_with('.') || device { format!("{}{cleaned}", t!("layout.file_name")) } else { cleaned }
}

/// Where dusktty keeps what it remembers between starts (not settings).
pub fn state_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        config::home()?.join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
    } else {
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).or_else(|| Some(config::home()?.join(".local/state")))?
    };
    Some(base.join("dusktty"))
}

fn session_path() -> Option<PathBuf> {
    Some(state_dir()?.join("session.json"))
}

pub fn save_session(session: &Session) -> io::Result<()> {
    let path = session_path().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, t!("common.no_home")))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    config::write_whole(&path, (serde_json::to_string_pretty(session)? + "\n").as_bytes())
}

pub fn load_session() -> Option<Session> {
    let text = fs::read_to_string(session_path()?).ok()?;
    let mut session = serde_json::from_str::<Session>(&text).ok()?;
    // A window with no tabs (a file edited by hand, or cut short) can't be opened.
    session.windows.retain(|w| !w.tabs.is_empty());
    Some(session).filter(|s| !s.windows.is_empty())
}

/// Windows closed one by one, not quit with them open: nothing to bring back.
pub fn forget_session() {
    if let Some(path) = session_path() {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hand_written_layout_reads() {
        // Four machines in a 2x2, an ssh in each pane.
        let text = r#"{
          "tabs": [{
            "split": { "direction": "right",
              "first":  { "split": { "direction": "down",
                  "first":  { "pane": { "input": "ssh node1" } },
                  "second": { "pane": { "input": "ssh node3" } } } },
              "second": { "split": { "direction": "down", "ratio": 0.6,
                  "first":  { "pane": { "input": "ssh node2" } },
                  "second": { "pane": { "input": "ssh node4", "cwd": "~/lab" } } } } }
          }]
        }"#;
        let layout: Layout = serde_json::from_str(text).unwrap();
        let Node::Split { direction, ratio, second, .. } = &layout.tabs[0] else { panic!() };
        assert_eq!((*direction, *ratio), (Direction::Right, 0.5));
        let Node::Split { ratio, second, .. } = second.as_ref() else { panic!() };
        assert_eq!(*ratio, 0.6);
        assert_eq!(**second, Node::Pane { cwd: Some("~/lab".into()), input: Some("ssh node4".into()), command: None, ssh: None, ssh_config: None });
        assert_eq!(layout.active, 0);
    }

    #[test]
    fn round_trip() {
        let layout = Layout {
            tabs: vec![
                Node::Pane { cwd: Some("/tmp".into()), input: None, command: Some("htop".into()), ssh: None, ssh_config: None },
                Node::Pane { cwd: None, input: None, command: None, ssh: Some("root@node1".into()), ssh_config: None },
            ],
            names: vec!["work".into(), String::new()],
            active: 0,
            bounds: Some(WindowBounds { x: 10.0, y: 20.0, width: 900.0, height: 560.0 }),
        };
        let text = serde_json::to_string(&Session { windows: vec![layout.clone()] }).unwrap();
        assert_eq!(serde_json::from_str::<Session>(&text).unwrap().windows[0], layout);
    }

    #[test]
    fn names_become_safe_file_names() {
        assert_eq!(file_name("lab"), "lab");
        assert_eq!(file_name("../etc/x"), "layout..-etc-x");
        assert_eq!(file_name(" 공부 "), "공부");
    }
}
