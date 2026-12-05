//! Shell integration: the shell marks where each prompt starts and each command
//! runs (OSC 133), so the scrollback can be moved through by command (Cmd+Up and
//! Cmd+Down). For zsh, the Mac's shell, in panes on this machine; other shells and
//! servers can send the marks themselves.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use portable_pty::CommandBuilder;

static ENABLED: AtomicBool = AtomicBool::new(true);

/// `shell-integration = none` turns it off.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

#[cfg_attr(windows, allow(dead_code))]
const ZSHENV: &str = include_str!("../shell-integration/zsh/.zshenv");

/// Points a zsh about to start at the integration. zsh reads `.zshenv` from
/// `ZDOTDIR` first; ours puts the user's `ZDOTDIR` back and reads their own files
/// before adding its hooks, as Ghostty does.
#[cfg_attr(windows, allow(dead_code))]
pub fn apply(cmd: &mut CommandBuilder, shell: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let name = shell.rsplit('/').next().unwrap_or(shell).trim_start_matches('-');
    if name != "zsh" {
        return;
    }
    let Some(dir) = zsh_dir() else { return };
    if let Some(theirs) = cmd.get_env("ZDOTDIR").map(|v| v.to_os_string()) {
        cmd.env("DUSKTTY_ZDOTDIR", theirs);
    }
    cmd.env("ZDOTDIR", dir);
}

/// The folder holding our `.zshenv`, written when missing or from another version.
/// Once per run: panes start their shells on threads of their own, together when a
/// layout opens.
#[cfg_attr(windows, allow(dead_code))]
fn zsh_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(write_zsh_dir).clone()
}

#[cfg_attr(windows, allow(dead_code))]
fn write_zsh_dir() -> Option<PathBuf> {
    let dir = crate::layout::state_dir()?.join("shell-integration").join("zsh");
    let file = dir.join(".zshenv");
    if std::fs::read_to_string(&file).ok().as_deref() != Some(ZSHENV) {
        std::fs::create_dir_all(&dir).ok()?;
        // Whole or not at all, for a shell another dusktty is starting meanwhile.
        let part = dir.join(format!(".zshenv.{}", std::process::id()));
        std::fs::write(&part, ZSHENV).ok()?;
        std::fs::rename(&part, &file).ok()?;
    }
    Some(dir)
}

#[cfg(test)]
mod tests {
    use libghostty_vt::terminal::ScrollViewport;
    use libghostty_vt::Terminal;

    /// Prompts marked as our zsh hooks mark them: moving by command puts the
    /// viewport's top on each prompt in turn.
    #[test]
    fn prompts_marked_like_the_hooks_can_be_jumped_to() {
        let mut term = Terminal::new(40, 5).unwrap();
        term.resize(40, 5, 8, 16).unwrap();
        for command in 0..3 {
            term.vt_write(format!("\x1b]133;A\x07% \x1b]133;B\x07cmd{command}\r\n\x1b]133;C\x07").as_bytes());
            for line in 0..10 {
                term.vt_write(format!("output {line}\r\n").as_bytes());
            }
            term.vt_write(b"\x1b]133;D;0\x07");
        }
        term.vt_write(b"\x1b]133;A\x07% \x1b]133;B\x07");
        // 3 commands of 11 lines each, then the last prompt: rows 0, 11, 22 are prompts.
        let top = |term: &Terminal| term.scrollbar().unwrap().offset;
        let bottom = top(&term);
        term.scroll_viewport(ScrollViewport::DeltaPrompt(-1)).unwrap();
        assert_eq!(top(&term), 22);
        term.scroll_viewport(ScrollViewport::DeltaPrompt(-1)).unwrap();
        assert_eq!(top(&term), 11);
        term.scroll_viewport(ScrollViewport::DeltaPrompt(1)).unwrap();
        assert_eq!(top(&term), 22);
        assert!(bottom > 22);
    }
}
