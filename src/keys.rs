//! Ghostty's `keybind = trigger=action` lines: `cmd+left=text:\x01`,
//! `cmd+shift+n=new_window`. Actions dusktty has no use for are skipped, not errors:
//! a Ghostty config is read as is.

use crate::workspace::{Action, Direction};

#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    pub trigger: Trigger,
    pub action: KeyAction,
}

/// A key and its modifiers, the key named as GPUI names it ("left", "a", "=").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub key: String,
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum KeyAction {
    /// Bytes sent to the program as if typed.
    Text(Vec<u8>),
    Run(Action),
    /// The default meaning is removed; the key goes to the program.
    Unbind,
    /// The key does nothing.
    Ignore,
}

impl Trigger {
    pub fn matches(&self, ks: &gpui::Keystroke) -> bool {
        let m = &ks.modifiers;
        ks.key == self.key && m.platform == self.cmd && m.control == self.ctrl && m.alt == self.alt && m.shift == self.shift
    }

    /// `cmd+shift+n` (Ghostty) or `cmd-shift-n` (GPUI, `sep` = '-').
    fn parse(text: &str, sep: char) -> Result<Trigger, String> {
        // The key itself may be the separator: `cmd++`, `cmd--`.
        let (mods, key) = match text.strip_suffix(sep) {
            Some(rest) if rest.ends_with(sep) || rest.is_empty() => (rest.strip_suffix(sep).unwrap_or(""), sep.to_string()),
            _ => match text.rsplit_once(sep) {
                Some((mods, key)) => (mods, key.to_string()),
                None => ("", text.to_string()),
            },
        };
        let mut t = Trigger { key: key_name(&key).ok_or_else(|| crate::lang::t!("keys.unknown_key", key = key))?, cmd: false, ctrl: false, alt: false, shift: false };
        for m in mods.split(sep).filter(|m| !m.is_empty()) {
            match m {
                "cmd" | "command" | "super" => t.cmd = true,
                "ctrl" | "control" => t.ctrl = true,
                "alt" | "opt" | "option" => t.alt = true,
                "shift" => t.shift = true,
                _ => return Err(crate::lang::t!("keys.unknown_modifier", modifier = m)),
            }
        }
        Ok(t)
    }

    /// A GPUI binding string such as `cmd-shift-d`.
    pub fn from_gpui(text: &str) -> Option<Trigger> {
        Trigger::parse(text, '-').ok()
    }
}

/// Ghostty's key names to GPUI's.
fn key_name(key: &str) -> Option<String> {
    let key = key.strip_prefix("physical:").unwrap_or(key);
    let named = match key {
        "left" | "arrow_left" => "left",
        "right" | "arrow_right" => "right",
        "up" | "arrow_up" => "up",
        "down" | "arrow_down" => "down",
        "enter" | "return" => "enter",
        "tab" => "tab",
        "escape" | "esc" => "escape",
        "backspace" => "backspace",
        "delete" => "delete",
        "space" => "space",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "home" => "home",
        "end" => "end",
        "insert" => "insert",
        "equal" => "=",
        "minus" => "-",
        "plus" => "+",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "semicolon" => ";",
        "apostrophe" | "quote" => "'",
        "grave_accent" | "backquote" => "`",
        "bracket_left" | "left_bracket" => "[",
        "bracket_right" | "right_bracket" => "]",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.into());
    }
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=20).contains(n)) {
        return Some(format!("f{n}"));
    }
    let key = key.strip_prefix("key_").or_else(|| key.strip_prefix("digit_")).unwrap_or(key);
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Some(c.to_lowercase().to_string()),
        _ => None,
    }
}

/// One `keybind` value. `Ok(None)` for actions dusktty doesn't have, key sequences
/// (`ctrl+a>c`), and `clear`.
pub fn parse_binding(value: &str) -> Result<Option<Binding>, String> {
    if value == "clear" {
        return Ok(None);
    }
    // The trigger ends at the first `=` that isn't the key itself (`cmd+==…`).
    let split = value
        .char_indices()
        .filter(|&(i, c)| c == '=' && i > 0)
        .find(|&(i, _)| !value[..i].ends_with('+') || value[..i].ends_with("++"))
        .map(|(i, _)| i)
        .ok_or_else(|| crate::lang::t!("keys.format").to_string())?;
    let (trigger, action) = (&value[..split], &value[split + 1..]);
    // Prefixes that only matter to Ghostty's own windows.
    let mut trigger = trigger;
    for prefix in ["global:", "all:", "unconsumed:", "performable:"] {
        trigger = trigger.strip_prefix(prefix).unwrap_or(trigger);
    }
    if trigger.contains('>') {
        return Ok(None);
    }
    let trigger = Trigger::parse(trigger, '+')?;
    let Some(action) = parse_action(action)? else { return Ok(None) };
    Ok(Some(Binding { trigger, action }))
}

fn parse_action(action: &str) -> Result<Option<KeyAction>, String> {
    let (name, arg) = action.split_once(':').unwrap_or((action, ""));
    let run = |a| Ok(Some(KeyAction::Run(a)));
    match name {
        "text" => Ok(Some(KeyAction::Text(unescape(arg)?))),
        "csi" => Ok(Some(KeyAction::Text([b"\x1b[".as_slice(), &unescape(arg)?].concat()))),
        "esc" => Ok(Some(KeyAction::Text([b"\x1b".as_slice(), &unescape(arg)?].concat()))),
        "unbind" => Ok(Some(KeyAction::Unbind)),
        "ignore" => Ok(Some(KeyAction::Ignore)),
        "new_tab" => run(Action::NewTab),
        "new_window" => run(Action::NewWindow),
        "new_split" => run(Action::Split(match arg {
            "down" | "up" => gpui::Axis::Vertical,
            _ => gpui::Axis::Horizontal,
        })),
        "close_surface" => run(Action::ClosePane),
        "goto_split" => match arg {
            "left" => run(Action::Focus(Direction::Left)),
            "right" => run(Action::Focus(Direction::Right)),
            "up" | "top" => run(Action::Focus(Direction::Up)),
            "down" | "bottom" => run(Action::Focus(Direction::Down)),
            "previous" => run(Action::CyclePane(false)),
            "next" => run(Action::CyclePane(true)),
            _ => Ok(None),
        },
        "clear_screen" => run(Action::ClearScreen),
        "reset" => run(Action::ResetTerminal),
        "reload_config" => run(Action::ReloadSettings),
        "open_config" => run(Action::OpenConfigFile),
        "next_tab" => run(Action::NextTab),
        "previous_tab" => run(Action::PrevTab),
        "goto_tab" => match arg.parse::<usize>() {
            Ok(n) if n >= 1 => run(Action::GoToTab(n - 1)),
            _ => Ok(None),
        },
        "increase_font_size" => run(Action::Zoom(1)),
        "decrease_font_size" => run(Action::Zoom(-1)),
        "reset_font_size" => run(Action::Zoom(0)),
        "toggle_command_palette" => run(Action::CommandPalette),
        "start_search" | "search" => run(Action::Find),
        "copy_to_clipboard" => run(Action::Copy),
        "paste_from_clipboard" => run(Action::Paste),
        "jump_to_prompt" => match arg.parse::<isize>() {
            Ok(n) => run(Action::JumpToPrompt(n)),
            _ => Ok(None),
        },
        // dusktty's own; Ghostty has none.
        "toggle_broadcast_input" => run(Action::ToggleBroadcast),
        _ => Ok(None),
    }
}

/// Zig string escapes, as Ghostty reads `text:` actions: `\x01`, `\n`, `\u{1f600}`.
fn unescape(s: &str) -> Result<Vec<u8>, String> {
    let bad = || crate::lang::t!("keys.escape", text = s);
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buf = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        match chars.next().ok_or_else(bad)? {
            'n' => out.push(b'\n'),
            'r' => out.push(b'\r'),
            't' => out.push(b'\t'),
            'e' => out.push(0x1b),
            '\\' => out.push(b'\\'),
            '\'' => out.push(b'\''),
            '"' => out.push(b'"'),
            'x' => {
                let hex: String = chars.by_ref().take(2).collect();
                out.push(u8::from_str_radix(&hex, 16).map_err(|_| bad())?);
            }
            'u' => {
                let rest: String = chars.by_ref().take_while(|&c| c != '}').collect();
                let code = rest.strip_prefix('{').and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32).ok_or_else(bad)?;
                let mut buf = [0; 4];
                out.extend_from_slice(code.encode_utf8(&mut buf).as_bytes());
            }
            _ => return Err(bad()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(key: &str, cmd: bool, shift: bool) -> gpui::Keystroke {
        gpui::Keystroke {
            modifiers: gpui::Modifiers { platform: cmd, shift, ..Default::default() },
            key: key.into(),
            key_char: None,
        }
    }

    #[test]
    fn ghostty_bindings() {
        let b = parse_binding(r"cmd+left=text:\x01").unwrap().unwrap();
        assert!(b.trigger.matches(&ks("left", true, false)));
        assert!(!b.trigger.matches(&ks("left", true, true)));
        assert_eq!(b.action, KeyAction::Text(vec![1]));

        let b = parse_binding("cmd+shift+n=new_window").unwrap().unwrap();
        assert_eq!(b.action, KeyAction::Run(Action::NewWindow));
        assert!(b.trigger.matches(&ks("n", true, true)));

        // `=` as the key, and in the text.
        let b = parse_binding("cmd+==text:a=b").unwrap().unwrap();
        assert_eq!(b.trigger.key, "=");
        assert_eq!(b.action, KeyAction::Text(b"a=b".to_vec()));

        assert_eq!(parse_binding("ctrl+a>c=new_tab").unwrap(), None);
        assert_eq!(parse_binding("cmd+k=clear_screen").unwrap().unwrap().action, KeyAction::Run(Action::ClearScreen));
        assert_eq!(parse_binding("cmd+k=toggle_quick_terminal").unwrap(), None);
        assert!(parse_binding("cmd+wat=new_tab").is_err());
        assert_eq!(unescape(r"\u{1f600}\e[A").unwrap(), "😀\x1b[A".as_bytes());
    }

    #[test]
    fn gpui_binding_strings() {
        assert_eq!(Trigger::from_gpui("cmd--").map(|t| t.key), Some("-".into()));
        let t = Trigger::from_gpui("cmd-shift-[").unwrap();
        assert!(t.cmd && t.shift && t.key == "[");
    }
}
