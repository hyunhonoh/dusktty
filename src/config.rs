//! Settings: plain `key = value` lines with Ghostty's key names, `#` starts a comment.
//!
//! Three layers, each over the one before: Ghostty's own config (read as is, so the
//! Mac terminal and dusktty look alike), `~/.config/dusktty/config`, and the command
//! line (`--key=value`). With neither file, dusktty starts in a dark bundled theme.
//! `config-file` includes are read after the file that names them, as in Ghostty.
//! Ghostty keys that don't apply here are skipped quietly; an unknown key is reported.

use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use libghostty_vt::color::{Palette, Rgb};

use crate::ghostty_keys;
use crate::lang::t;
use crate::keys::{self, Binding, KeyAction};

pub const FILE_NAME: &str = "config";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
    BlockHollow,
}

/// `confirm-close-surface`: when closing asks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmClose {
    Never,
    /// With more than one shell open (Ghostty's `true`).
    Several,
    Always,
}

/// Room around the text, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Padding {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub font: String,
    pub font_size: f32,
    /// Terminal type announced to programs.
    pub term: String,
    pub scrollback_lines: usize,
    pub scrollback_bytes: Option<usize>,
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// Color of the character under a block cursor; the cell's background if unset.
    pub cursor_text: Option<Rgb>,
    /// Selection colors; reverse video if unset.
    pub selection_background: Option<Rgb>,
    pub selection_foreground: Option<Rgb>,
    /// Palette overrides (index, color), applied over the built-in 256 colors.
    pub palette: Vec<(u8, Rgb)>,
    /// The theme in use, by name, for the settings window.
    pub theme: Option<String>,
    /// The `theme` line as written (`light:A,dark:B`), so a theme picked from the list
    /// replaces only the side in use.
    pub theme_setting: Option<String>,
    /// `theme = light:A,dark:B`: the colors change with the Mac's appearance.
    pub follows_appearance: bool,
    pub cursor_style: CursorShape,
    pub cursor_blink: bool,
    pub mouse_hide_while_typing: bool,
    pub copy_on_select: bool,
    /// `app-notifications`: "Copied" after a selection with the mouse
    /// (`no-clipboard-copy` turns it off, as in Ghostty).
    pub copy_notice: bool,
    /// `clipboard-paste-protection`: ask before a paste that would run as typed
    /// (lines, with the program not taking bracketed paste).
    pub paste_protection: bool,
    /// `image-storage-limit`: bytes of pictures a pane keeps for each screen
    /// (Ghostty's default); 0 turns pictures off.
    pub image_storage_limit: u64,
    pub padding: Padding,
    /// Spread the space left over by whole cells evenly around the text.
    pub padding_balance: bool,
    pub confirm_close: ConfirmClose,
    pub background_opacity: f32,
    /// `minimum-contrast`: 1 (off) to 21 (always black or white).
    pub minimum_contrast: f32,
    pub background_blur: bool,
    /// Where the first pane starts: a path, `home`, or `inherit` (dusktty's own folder).
    pub working_directory: Option<String>,
    /// What the first pane runs instead of the shell.
    pub command: Option<String>,
    pub keybinds: Vec<Binding>,
    /// Show the tab and split keys in the first line of a new window.
    pub shortcut_hint: bool,
    /// Read Ghostty's config underneath ours.
    pub ghostty_config: bool,
    /// `window-save-state`: bring back the windows open at the last quit.
    pub restore_windows: bool,
    /// `desktop-notifications`: programs may post notifications (OSC 9, OSC 777).
    pub desktop_notifications: bool,
    /// `macos-auto-secure-input`: secure keyboard entry while a password is asked for.
    pub auto_secure_input: bool,
    /// `language`: `ko`, `en`, or empty for the Mac's language.
    pub language: String,
    /// The keyboard in English when dusktty opens.
    pub start_in_english: bool,
    /// `ssh-config`: whose `~/.ssh` dusktty's SSH reads, Windows' or a WSL distribution's.
    pub ssh_config: crate::wsl::SshConfig,
    /// `wsl-relay`: WSL shells through dusktty's relay instead of Windows' console.
    pub wsl_relay: bool,
    /// `shell-integration`: anything but `none` marks the prompts of zsh (the
    /// only shell dusktty does this for).
    pub shell_integration: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            font: default_font().into(),
            font_size: 14.0,
            term: "xterm-256color".into(),
            scrollback_lines: 10_000,
            scrollback_bytes: None,
            foreground: Rgb { r: 0xd4, g: 0xd4, b: 0xd4 },
            background: Rgb { r: 0x1e, g: 0x1e, b: 0x1e },
            cursor: Rgb { r: 0xe8, g: 0xe8, b: 0xe8 },
            cursor_text: None,
            selection_background: None,
            selection_foreground: None,
            palette: Vec::new(),
            theme: None,
            theme_setting: None,
            follows_appearance: false,
            cursor_style: CursorShape::Block,
            cursor_blink: true,
            mouse_hide_while_typing: false,
            copy_on_select: true,
            copy_notice: true,
            paste_protection: true,
            image_storage_limit: 320_000_000,
            padding: Padding { left: 10.0, right: 10.0, top: 6.0, bottom: 6.0 },
            padding_balance: false,
            confirm_close: ConfirmClose::Several,
            background_opacity: 1.0,
            minimum_contrast: 1.0,
            background_blur: false,
            working_directory: None,
            command: None,
            keybinds: Vec::new(),
            shortcut_hint: false,
            ghostty_config: true,
            restore_windows: true,
            desktop_notifications: true,
            auto_secure_input: true,
            language: String::new(),
            start_in_english: true,
            ssh_config: crate::wsl::SshConfig::Auto,
            wsl_relay: true,
            shell_integration: true,
        }
    }
}

/// What is behind the window: nothing when it is opaque, the desktop blurred only when
/// `background-blur` asks for it (on Windows that is acrylic, which slows dragging).
pub fn window_background(config: &Config) -> gpui::WindowBackgroundAppearance {
    use gpui::WindowBackgroundAppearance as Look;
    if config.background_opacity >= 1.0 {
        Look::Opaque
    } else if config.background_blur {
        Look::Blurred
    } else {
        Look::Transparent
    }
}

/// Windows: Cascadia Mono (Windows 11, with Powerline symbols), else Consolas (see
/// `term::font_family`).
pub fn default_font() -> &'static str {
    if cfg!(windows) {
        "Cascadia Mono"
    } else if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "monospace"
    }
}

/// What a first start with no config file looks like.
const DEFAULT_THEME: &str = "theme = Catppuccin Mocha";

/// Themes built into the executable (see themes/README.md).
const BUNDLED_THEMES: &[(&str, &str)] = &[
    ("Catppuccin Mocha", include_str!("../themes/Catppuccin Mocha")),
    ("Catppuccin Macchiato", include_str!("../themes/Catppuccin Macchiato")),
    ("Catppuccin Frappe", include_str!("../themes/Catppuccin Frappe")),
    ("Catppuccin Latte", include_str!("../themes/Catppuccin Latte")),
    // Popular ones, so they are there without Ghostty installed (themes/README.md).
    ("Dracula", include_str!("../themes/Dracula")),
    ("Nord", include_str!("../themes/Nord")),
    ("Gruvbox Dark", include_str!("../themes/Gruvbox Dark")),
    ("TokyoNight", include_str!("../themes/TokyoNight")),
    ("Atom One Dark", include_str!("../themes/Atom One Dark")),
    ("Rose Pine", include_str!("../themes/Rose Pine")),
    ("Kanagawa Wave", include_str!("../themes/Kanagawa Wave")),
    ("Everforest Dark Med", include_str!("../themes/Everforest Dark Med")),
    ("GitHub Dark Default", include_str!("../themes/GitHub Dark Default")),
    ("GitHub Light Default", include_str!("../themes/GitHub Light Default")),
];

/// Old Ghostty names still found in configs; Ghostty accepts them, so do we.
const LEGACY_GHOSTTY_KEYS: &[&str] = &["background-blur-radius", "scrollback-limit"];

/// Keys of dusktty's own.
const OWN_KEYS: &[&str] = &["font", "font_size", "scrollback", "shortcut-hint", "ghostty-config", "start-in-english", "ssh-config", "wsl-relay"];

impl Config {
    /// Where the first shell starts (`working-directory`: a path, `home`, or `inherit`,
    /// where dusktty was started from); `None` for the home folder.
    pub fn first_cwd(&self) -> Option<PathBuf> {
        match self.working_directory.as_deref()? {
            "home" => None,
            "inherit" => std::env::current_dir().ok(),
            path => Some(match after_tilde(path).zip(home()) {
                Some((rest, home)) => home.join(rest),
                None => path.into(),
            }),
        }
    }

    /// Problems come back as messages to show; a bad line is skipped, so a typo never
    /// keeps the terminal from opening. `settings`: `--key=value` lines from the
    /// command line. `dark`: the Mac's appearance, for `theme = light:A,dark:B`.
    pub fn load(settings: &str, dark: bool) -> (Config, Vec<String>) {
        let mut loader = Loader { cfg: Config::default(), problems: Vec::new(), seen: Vec::new(), dark };
        let ours = our_config_path();
        let ours_text = ours.as_ref().and_then(|p| fs::read_to_string(p).ok());
        // `ghostty-config = false` in our file leaves Ghostty's out.
        let with_ghostty = ours_text.as_deref().is_none_or(|t| {
            let mut probe = Config::default();
            parse_onto(&mut probe, t, dark, |_| None);
            probe.ghostty_config
        });
        let ghostty = with_ghostty.then(ghostty_config_path).flatten();
        if ghostty.is_none() && ours_text.is_none() {
            loader.text(DEFAULT_THEME, "", None);
        }
        if let Some(path) = ghostty {
            loader.file(&path, true);
        }
        if let Some(path) = ours.filter(|_| ours_text.is_some()) {
            loader.file(&path, true);
        }
        loader.text(settings, t!("config.command_line"), None);
        (loader.cfg, loader.problems)
    }
}

struct Loader {
    cfg: Config,
    problems: Vec<String>,
    /// Files already read, so an include loop ends.
    seen: Vec<PathBuf>,
    dark: bool,
}

impl Loader {
    fn file(&mut self, path: &Path, required: bool) {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if self.seen.contains(&key) {
            return;
        }
        self.seen.push(key);
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound && !required => return,
            Err(e) => return self.problems.push(format!("{}: {e}", path.display())),
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return self.problems.push(t!("config.utf8", path = path.display()));
        };
        self.text(&text, &format!("{}: ", path.display()), path.parent());
    }

    fn text(&mut self, text: &str, label: &str, dir: Option<&Path>) {
        let (problems, includes) = parse_onto(&mut self.cfg, text, self.dark, find_theme);
        self.problems.extend(problems.into_iter().map(|p| format!("{label}{p}")));
        for include in includes {
            let (optional, name) = match include.strip_prefix('?') {
                Some(rest) => (true, rest),
                None => (false, include.as_str()),
            };
            let path = expand_home(name);
            let path = match dir {
                Some(dir) if path.is_relative() => dir.join(path),
                _ => path,
            };
            self.file(&path, !optional);
        }
    }
}

/// What follows `~/` (or `~\` on Windows) in a local path.
pub fn after_tilde(path: &str) -> Option<&str> {
    path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\").filter(|_| cfg!(windows)))
}

fn expand_home(path: &str) -> PathBuf {
    match (after_tilde(path), home()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// `~/.config/dusktty/config`, the file the settings window writes.
pub fn our_config_path() -> Option<PathBuf> {
    Some(user_config_dir()?.join(FILE_NAME))
}

/// The first of the places Ghostty reads its config from on the Mac that exists.
pub fn ghostty_config_path() -> Option<PathBuf> {
    ghostty_dirs().into_iter().flat_map(|d| [d.join("config.ghostty"), d.join("config")]).find(|p| p.is_file())
}

/// `~/.config/dusktty` (or `$XDG_CONFIG_HOME/dusktty`).
pub fn user_config_dir() -> Option<PathBuf> {
    Some(xdg_config_home()?.join("dusktty"))
}

fn xdg_config_home() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(home()?.join(".config")))
}

/// dusktty's config file in the text editor, made first if there is none.
pub fn open_in_editor() -> Result<(), String> {
    let path = ensure_our_config().map_err(|e| t!("config.create_failed", error = e))?;
    // The file has no extension for the system to pick an app by.
    #[cfg(windows)]
    let mut editor = std::process::Command::new("notepad");
    #[cfg(not(windows))]
    let mut editor = std::process::Command::new("open");
    #[cfg(not(windows))]
    editor.arg("-t");
    editor.arg(&path).spawn().map_err(|e| t!("config.open_failed", error = e))?;
    Ok(())
}

/// Replaces a file in one step: written beside it, then renamed over it, so a crash
/// or a full disk leaves the old file whole. A symlinked file (dotfiles) is written
/// where the link points, and keeps its permissions.
pub fn write_whole(path: &Path, data: &[u8]) -> io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp = target.with_file_name(format!(".{name}.dusktty-new"));
    fs::write(&temp, data)?;
    if let Ok(meta) = fs::metadata(&target) {
        let _ = fs::set_permissions(&temp, meta.permissions());
    }
    fs::rename(&temp, &target).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// The name this machine knows the user by (`USERNAME` on Windows).
pub fn local_user() -> Option<String> {
    env::var("USER").or_else(|_| env::var("USERNAME")).ok()
}

/// On Windows `USERPROFILE` first: a `HOME` set for MSYS or Cygwin would part the
/// config and `~/.ssh` from where Windows' own OpenSSH keeps them.
pub fn home() -> Option<PathBuf> {
    let (first, second) = if cfg!(windows) { ("USERPROFILE", "HOME") } else { ("HOME", "USERPROFILE") };
    env::var_os(first).or_else(|| env::var_os(second)).map(PathBuf::from)
}

fn ghostty_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home() {
        dirs.push(home.join("Library/Application Support/com.mitchellh.ghostty"));
    }
    dirs.extend(xdg_config_home().map(|d| d.join("ghostty")));
    dirs
}

/// Folders that hold theme files: ours, Ghostty's, the ones in the Ghostty app.
fn theme_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = user_config_dir().into_iter().chain(ghostty_dirs()).map(|d| d.join("themes")).collect();
    dirs.push(PathBuf::from("/Applications/Ghostty.app/Contents/Resources/ghostty/themes"));
    dirs
}

/// A theme file by path, from one of the theme folders, or built in.
fn find_theme(name: &str) -> Option<String> {
    let path = Path::new(name);
    if path.is_absolute() {
        return fs::read_to_string(path).ok();
    }
    theme_dirs()
        .iter()
        .find_map(|dir| fs::read_to_string(dir.join(name)).ok())
        .or_else(|| BUNDLED_THEMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, t)| t.to_string()))
}

/// Every theme that can be named in `theme = `, sorted.
pub fn theme_names() -> Vec<String> {
    let mut names: Vec<String> = BUNDLED_THEMES.iter().map(|(n, _)| n.to_string()).collect();
    for dir in theme_dirs() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') && entry.path().is_file() {
                names.push(name);
            }
        }
    }
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// The `theme` value with `name` in it: in a `light:A,dark:B` pair only the side the
/// Mac's appearance uses now changes, so the other mode keeps its theme.
pub fn with_theme(setting: Option<&str>, name: &str, dark: bool) -> String {
    let Some(setting) = setting.filter(|s| s.contains(':') && !Path::new(s).is_absolute()) else {
        return name.to_string();
    };
    let side = if dark { "dark" } else { "light" };
    let mut replaced = false;
    let parts: Vec<String> = setting
        .split(',')
        .map(|part| match part.trim().split_once(':') {
            Some((key, _)) if key.trim() == side => {
                replaced = true;
                format!("{side}:{name}")
            }
            _ => part.trim().to_string(),
        })
        .collect();
    if replaced {
        parts.join(",")
    } else {
        name.to_string()
    }
}

/// A theme's colors, for showing it before it is chosen.
pub struct ThemeColors {
    pub background: Rgb,
    pub foreground: Rgb,
    pub cursor: Rgb,
    pub selection: Option<(Rgb, Option<Rgb>)>,
    /// The 16 ANSI colors; ones the theme leaves out are the foreground.
    pub ansi: [Rgb; 16],
}

impl ThemeColors {
    /// The colors a config ends up with.
    pub fn of(cfg: &Config) -> ThemeColors {
        let mut ansi = [cfg.foreground; 16];
        for &(i, color) in &cfg.palette {
            if let Some(slot) = ansi.get_mut(i as usize) {
                *slot = color;
            }
        }
        ThemeColors {
            background: cfg.background,
            foreground: cfg.foreground,
            cursor: cfg.cursor,
            selection: cfg.selection_background.map(|bg| (bg, cfg.selection_foreground)),
            ansi,
        }
    }
}

pub fn theme_colors(name: &str) -> Option<ThemeColors> {
    let text = find_theme(name)?;
    let mut cfg = Config::default();
    cfg.palette.clear();
    let mut problems = Vec::new();
    for (_, key, value) in entries(&text, &mut problems) {
        if is_color_key(key) {
            let _ = apply(&mut cfg, key, value);
        }
    }
    Some(ThemeColors::of(&cfg))
}

/// Ghostty's `theme = light:A,dark:B` picks by the Mac's appearance.
pub fn theme_name(value: &str, dark: bool) -> &str {
    if !value.contains(':') || Path::new(value).is_absolute() {
        return value;
    }
    let mut chosen = value;
    for part in value.split(',') {
        match part.trim().split_once(':') {
            Some(("dark", name)) if dark => return name.trim(),
            Some(("light", name)) if !dark => return name.trim(),
            Some((_, name)) => chosen = name.trim(),
            _ => {}
        }
    }
    chosen
}

#[cfg(test)]
pub fn parse(text: &str, find_theme: impl Fn(&str) -> Option<String>) -> (Config, Vec<String>) {
    let mut cfg = Config::default();
    let (problems, _) = parse_onto(&mut cfg, text, true, find_theme);
    (cfg, problems)
}

/// Settings from `text` over those already in `cfg`. Returns the problems, and the
/// `config-file` lines for the caller to read next.
pub fn parse_onto(
    cfg: &mut Config,
    text: &str,
    dark: bool,
    find_theme: impl Fn(&str) -> Option<String>,
) -> (Vec<String>, Vec<String>) {
    let mut problems = Vec::new();
    let mut includes = Vec::new();
    let lines = entries(text, &mut problems);

    // A theme sets the starting colors; anything set directly in the same text
    // overrides it, wherever it appears (as in Ghostty).
    if let Some((n, value)) = lines.iter().rev().find(|(_, k, _)| *k == "theme").map(|(n, _, v)| (n, v)) {
        let name = theme_name(value, dark);
        match find_theme(name) {
            Some(theme) => {
                cfg.palette.clear();
                let mut theme_problems = Vec::new();
                for (_, key, value) in entries(&theme, &mut theme_problems) {
                    if is_color_key(key) {
                        let _ = apply(cfg, key, value);
                    }
                }
                cfg.theme = Some(name.to_string());
                cfg.theme_setting = Some(value.to_string());
                cfg.follows_appearance = name != *value;
            }
            None => problems.push(t!("config.theme_missing", line = n, name = name)),
        }
    }
    // Ghostty lists fallback fonts as repeated font-family lines; in each file the
    // first is the one.
    let mut font_set = false;
    for (n, key, value) in lines {
        match key {
            "theme" => {}
            "config-file" if !value.is_empty() => includes.push(value.to_string()),
            "font" | "font-family" if font_set => {}
            "font" | "font-family" if !value.is_empty() => {
                cfg.font = value.to_string();
                font_set = true;
            }
            _ => {
                if let Err(e) = apply(cfg, key, value) {
                    problems.push(t!("config.line", line = n, problem = e));
                }
            }
        }
    }
    (problems, includes)
}

/// A value without the quotes around it, when it is one quoted string
/// (`font-family = "JetBrains Mono"`). Quotes inside stay, so a Windows `command` can
/// group a path with spaces (`"C:\Program Files\Git\bin\bash.exe" -l`); there a
/// `command` that is one quoted path keeps its quotes too.
fn unquote<'a>(key: &str, value: &'a str) -> &'a str {
    let keep = cfg!(windows) && key == "command";
    match value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        Some(inner) if !keep && !inner.contains('"') => inner,
        _ => value,
    }
}

/// (line number, key, value) for each setting line.
fn entries<'a>(text: &'a str, problems: &mut Vec<String>) -> Vec<(usize, &'a str, &'a str)> {
    let text = text.trim_start_matches('\u{feff}');
    let mut out = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        match line.split_once('=') {
            Some((key, value)) => out.push((n + 1, key.trim(), unquote(key.trim(), value.trim()))),
            None => problems.push(t!("config.not_key_value", line = n + 1)),
        }
    }
    out
}

fn is_color_key(key: &str) -> bool {
    matches!(
        key,
        "foreground" | "background" | "cursor" | "cursor-color" | "cursor-text" | "selection-background"
            | "selection-foreground" | "palette"
    )
}

fn apply(cfg: &mut Config, key: &str, value: &str) -> Result<(), String> {
    let bad = |what: &str| t!("config.bad_value", what = what, value = value);
    let color = |what: &str| Rgb::parse(value).map_err(|_| bad(what));
    let flag = |what: &str| match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(bad(&format!("{what} (true/false)"))),
    };
    let points = |what: &str| -> Result<f32, String> {
        value.parse::<f32>().ok().filter(|v| (0.0..=200.0).contains(v)).ok_or_else(|| bad(what))
    };
    // `2` or `2,4`: both sides alike, or first and second.
    let pair = |what: &str| -> Result<(f32, f32), String> {
        let parse = |s: &str| s.trim().parse::<f32>().ok().filter(|v| (0.0..=200.0).contains(v));
        match value.split_once(',') {
            Some((a, b)) => parse(a).zip(parse(b)).ok_or_else(|| bad(what)),
            None => parse(value).map(|v| (v, v)).ok_or_else(|| bad(what)),
        }
    };
    match key {
        "font_size" | "font-size" => {
            cfg.font_size = value.parse().ok().filter(|s| (6.0..=72.0).contains(s)).ok_or_else(|| bad("font-size (6~72)"))?
        }
        "term" if !value.is_empty() && value.is_ascii() => cfg.term = value.to_string(),
        "term" => return Err(bad(key)),
        "scrollback" | "scrollback-limit-lines" => cfg.scrollback_lines = value.parse().map_err(|_| bad(key))?,
        "scrollback-limit-bytes" | "scrollback-limit" => cfg.scrollback_bytes = Some(value.parse().map_err(|_| bad(key))?),
        "shortcut-hint" => cfg.shortcut_hint = flag(key)?,
        "ghostty-config" => cfg.ghostty_config = flag(key)?,
        "start-in-english" => cfg.start_in_english = flag(key)?,
        "wsl-relay" => cfg.wsl_relay = flag(key)?,
        "shell-integration" => cfg.shell_integration = value != "none",
        "ssh-config" => cfg.ssh_config = crate::wsl::SshConfig::parse(value).ok_or_else(|| bad("ssh-config (auto, windows, wsl, wsl:<distribution>)"))?,
        "foreground" => cfg.foreground = color(key)?,
        "background" => cfg.background = color(key)?,
        "cursor" | "cursor-color" => cfg.cursor = color(key)?,
        "cursor-text" => cfg.cursor_text = Some(color(key)?),
        "selection-background" => cfg.selection_background = Some(color(key)?),
        "selection-foreground" => cfg.selection_foreground = Some(color(key)?),
        "palette" => {
            let (index, rgb) = Palette::parse_palette_entry(value).map_err(|_| bad("palette (N=#rrggbb)"))?;
            cfg.palette.retain(|(i, _)| *i != index.0);
            cfg.palette.push((index.0, rgb));
        }
        "cursor-style" => {
            cfg.cursor_style = match value {
                "block" => CursorShape::Block,
                "bar" => CursorShape::Bar,
                "underline" => CursorShape::Underline,
                "block_hollow" => CursorShape::BlockHollow,
                _ => return Err(bad("cursor-style (block/bar/underline/block_hollow)")),
            }
        }
        "cursor-style-blink" => cfg.cursor_blink = value.is_empty() || flag(key)?,
        "mouse-hide-while-typing" => cfg.mouse_hide_while_typing = flag(key)?,
        "clipboard-paste-protection" => cfg.paste_protection = flag(key)?,
        "image-storage-limit" => {
            cfg.image_storage_limit =
                value.parse::<u64>().ok().filter(|v| *v <= 4_294_967_295).ok_or_else(|| bad("image-storage-limit (0~4294967295)"))?
        }
        "copy-on-select" => {
            cfg.copy_on_select = match value {
                "true" | "clipboard" => true,
                "false" => false,
                _ => return Err(bad("copy-on-select (true/false/clipboard)")),
            }
        }
        // Ghostty's list; only the copy notice is ours to show (config-reload etc. aren't).
        "app-notifications" => {
            for part in value.split(',').map(str::trim) {
                match part {
                    "true" | "clipboard-copy" => cfg.copy_notice = true,
                    "false" | "no-clipboard-copy" => cfg.copy_notice = false,
                    _ => {}
                }
            }
        }
        "window-padding-x" => (cfg.padding.left, cfg.padding.right) = pair(key)?,
        "window-padding-y" => (cfg.padding.top, cfg.padding.bottom) = pair(key)?,
        "window-padding-balance" => cfg.padding_balance = flag(key)?,
        "confirm-close-surface" => {
            cfg.confirm_close = match value {
                "false" => ConfirmClose::Never,
                "true" => ConfirmClose::Several,
                "always" => ConfirmClose::Always,
                _ => return Err(bad("confirm-close-surface (true/false/always)")),
            }
        }
        "minimum-contrast" => {
            cfg.minimum_contrast =
                value.parse::<f32>().ok().filter(|v| (1.0..=21.0).contains(v)).ok_or_else(|| bad("minimum-contrast (1~21)"))?
        }
        "background-opacity" => {
            cfg.background_opacity =
                value.parse::<f32>().ok().filter(|v| (0.0..=1.0).contains(v)).ok_or_else(|| bad("background-opacity (0~1)"))?
        }
        // `true`, `false`, or a radius; dusktty blurs or doesn't.
        "background-blur" | "background-blur-radius" => {
            cfg.background_blur = match value {
                "true" => true,
                "false" => false,
                _ => points(key)? > 0.0,
            }
        }
        "window-save-state" => {
            cfg.restore_windows = match value {
                "default" | "always" => true,
                "never" => false,
                _ => return Err(bad("window-save-state (default/never/always)")),
            }
        }
        "desktop-notifications" => cfg.desktop_notifications = flag(key)?,
        "macos-auto-secure-input" => cfg.auto_secure_input = flag(key)?,
        "language" => cfg.language = value.to_string(),
        "working-directory" if !value.is_empty() => cfg.working_directory = Some(value.to_string()),
        "command" if !value.is_empty() => cfg.command = Some(value.to_string()),
        "keybind" => match keys::parse_binding(value)? {
            Some(binding) => {
                cfg.keybinds.retain(|b| b.trigger != binding.trigger);
                cfg.keybinds.push(binding);
            }
            None if value == "clear" => cfg.keybinds.clear(),
            None => {}
        },
        k if ghostty_keys::KEYS.contains(&k) || LEGACY_GHOSTTY_KEYS.contains(&k) || OWN_KEYS.contains(&k) => {}
        _ => return Err(t!("config.unknown").into()),
    }
    Ok(())
}

impl Config {
    /// The user's binding for a key, if any.
    pub fn keybind(&self, ks: &gpui::Keystroke) -> Option<&KeyAction> {
        self.keybinds.iter().find(|b| b.trigger.matches(ks)).map(|b| &b.action)
    }
}

/// `#` starts a comment at the line start or after whitespace, outside quotes,
/// so `#rrggbb` colors and font names with `#` survive.
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut prev_space = true;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '#' if !quoted && prev_space && !looks_like_color(&line[i..]) => return &line[..i],
            _ => {}
        }
        prev_space = c.is_whitespace();
    }
    line
}

fn looks_like_color(s: &str) -> bool {
    let hex = &s[1..];
    [3, 6].iter().any(|&len| {
        hex.len() >= len
            && hex.as_bytes()[..len].iter().all(u8::is_ascii_hexdigit)
            && hex[len..].chars().next().is_none_or(char::is_whitespace)
    })
}

/// Sets `key` in dusktty's config file, which is created if missing: the existing
/// line is rewritten in place (comments and order stay), or the line is added at the
/// end. Ghostty's own config is never written.
pub fn save_setting(key: &str, value: &str) -> io::Result<PathBuf> {
    let path = our_config_path().ok_or_else(|| io::Error::new(ErrorKind::NotFound, t!("common.no_home")))?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => t!("config.header").to_string(),
        Err(e) => return Err(e),
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    write_whole(&path, set_in_text(&text, key, value).as_bytes())?;
    Ok(path)
}

/// dusktty's config file, created with a short header if it isn't there yet.
pub fn ensure_our_config() -> io::Result<PathBuf> {
    let path = our_config_path().ok_or_else(|| io::Error::new(ErrorKind::NotFound, t!("common.no_home")))?;
    if !path.exists() {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&path, t!("config.header"))?;
    }
    Ok(path)
}

/// `text` with `key = value` set: the last line for `key` replaced (the first for
/// `font-family`, where later ones are fallbacks), or the line appended.
pub fn set_in_text(text: &str, key: &str, value: &str) -> String {
    let line = format!("{key} = {value}");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let is_key = |l: &str| strip_comment(l).split_once('=').is_some_and(|(k, _)| k.trim() == key);
    let found = if key == "font-family" { lines.iter().position(|l| is_key(l)) } else { lines.iter().rposition(|l| is_key(l)) };
    match found {
        Some(i) => lines[i] = line,
        None => lines.push(line),
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The settings every window uses, and what they were read with.
pub struct Current {
    pub config: Config,
    pub problems: Vec<String>,
    /// `--key=value` lines from the command line.
    pub cli: String,
    pub dark: bool,
}

impl gpui::Global for Current {}

impl Current {
    pub fn load(cli: String, dark: bool) -> Current {
        let (config, problems) = Config::load(&cli, dark);
        crate::wsl::use_for_ssh(&config.ssh_config);
        crate::relay::set_enabled(config.wsl_relay);
        crate::integration::set_enabled(config.shell_integration);
        Current { config, problems, cli, dark }
    }

    /// Read the files again (the settings window wrote one, or the Mac's appearance
    /// changed) and give every window the result.
    pub fn reload(cx: &mut gpui::App, dark: Option<bool>) {
        let current = cx.global::<Current>();
        let next = Current::load(current.cli.clone(), dark.unwrap_or(current.dark));
        Self::set(cx, next);
    }

    /// The settings with `extra` lines on top, without saving them: a theme tried in
    /// the palette. `reload` brings back what is saved.
    pub fn preview(cx: &mut gpui::App, extra: &str) {
        let current = cx.global::<Current>();
        let (config, problems) = Config::load(&format!("{}\n{extra}", current.cli), current.dark);
        let next = Current { config, problems, cli: current.cli.clone(), dark: current.dark };
        Self::set(cx, next);
    }

    fn set(cx: &mut gpui::App, next: Current) {
        cx.clear_key_bindings();
        cx.bind_keys(crate::actions::key_bindings(&next.config));
        cx.set_global(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_around_a_value() {
        assert_eq!(unquote("font-family", r#""JetBrains Mono""#), "JetBrains Mono");
        assert_eq!(unquote("command", r#""C:\Program Files\Git\bin\bash.exe" -l"#), r#""C:\Program Files\Git\bin\bash.exe" -l"#);
        assert_eq!(unquote("title", r#""a" "b""#), r#""a" "b""#);
    }

    #[test]
    fn picking_a_theme_keeps_the_other_mode() {
        let pair = Some("light:Catppuccin Latte,dark:Catppuccin Frappe");
        assert_eq!(with_theme(pair, "Dracula", true), "light:Catppuccin Latte,dark:Dracula");
        assert_eq!(with_theme(pair, "GitHub Light Default", false), "light:GitHub Light Default,dark:Catppuccin Frappe");
        assert_eq!(with_theme(Some("dark: Nord , light: Nord Light"), "Dracula", true), "dark:Dracula,light: Nord Light");
        assert_eq!(with_theme(Some("Nord"), "Dracula", true), "Dracula");
        // Only one side written: the picked theme stands alone.
        assert_eq!(with_theme(Some("light:Catppuccin Latte"), "Dracula", true), "Dracula");
        assert_eq!(with_theme(None, "Dracula", false), "Dracula");
        let dracula = theme_colors("Dracula").unwrap();
        assert_eq!((dracula.background, dracula.ansi[1]), (Rgb { r: 0x28, g: 0x2a, b: 0x36 }, Rgb { r: 0xff, g: 0x55, b: 0x55 }));
    }

    #[test]
    fn bundled_themes_read_cleanly() {
        for (name, text) in BUNDLED_THEMES {
            let (cfg, problems) = parse(text, |_| None);
            assert!(problems.is_empty(), "{name}: {problems:?}");
            assert_eq!(cfg.palette.len(), 16, "{name}");
        }
        // Found by name without any theme folder.
        let (cfg, problems) = parse("theme = Dracula", |n| BUNDLED_THEMES.iter().find(|(t, _)| *t == n).map(|(_, t)| t.to_string()));
        assert!(problems.is_empty());
        assert_eq!(cfg.background, Rgb { r: 0x28, g: 0x2a, b: 0x36 });
    }

    fn no_themes(_: &str) -> Option<String> {
        None
    }

    fn bundled(name: &str) -> Option<String> {
        BUNDLED_THEMES.iter().find(|(n, _)| *n == name).map(|(_, t)| t.to_string())
    }

    fn rgb(v: u32) -> Rgb {
        Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
    }

    #[test]
    fn empty_is_default() {
        assert_eq!(parse("", no_themes), (Config::default(), vec![]));
    }

    #[test]
    fn reads_own_keys() {
        let (cfg, problems) = parse(
            "\u{feff}# 주석\r\nfont = \"D2Coding\"\r\nfont_size = 16\r\nterm = xterm-256color\r\nscrollback = 500\r\n\
             foreground = #ffffff  # 흰색\r\nbackground = #000000\r\ncursor = #ff8800\r\n",
            no_themes,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(cfg.font, "D2Coding");
        assert_eq!(cfg.font_size, 16.0);
        assert_eq!(cfg.scrollback_lines, 500);
        assert_eq!(cfg.foreground, rgb(0xffffff));
        assert_eq!(cfg.cursor, rgb(0xff8800));
    }

    /// A full everyday Ghostty config: no problem reported.
    #[test]
    fn reads_a_ghostty_config_with_its_theme() {
        let ghostty = "theme = Catppuccin Mocha\ntheme = Catppuccin Frappe\nbackground-blur-radius = 15\n\
                       font-family = \"Example Mono\"\nfont-family = Fallback\nfont-size = 16\n\
                       term = xterm-256color\nmacos-titlebar-style = transparent\nwindow-padding-balance = true\n\
                       confirm-close-surface = false\ncursor-style = block\ncursor-style-blink = false\n\
                       mouse-hide-while-typing = true\ncopy-on-select = clipboard\n\
                       keybind = cmd+left=text:\\x01   # comment\nkeybind = cmd+right=text:\\x05\n\
                       keybind = cmd+shift+n=new_window\nshell-integration-features = sudo,ssh-terminfo,ssh-env\n\
                       cursor-color = #123456\n";
        let (cfg, problems) = parse(ghostty, bundled);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(cfg.font, "Example Mono");
        assert_eq!(cfg.theme.as_deref(), Some("Catppuccin Frappe"));
        assert_eq!(cfg.background, rgb(0x303446));
        assert_eq!(cfg.cursor, rgb(0x123456));
        assert!(cfg.background_blur && cfg.padding_balance && cfg.mouse_hide_while_typing && cfg.copy_on_select);
        assert!(!cfg.cursor_blink);
        assert_eq!(cfg.confirm_close, ConfirmClose::Never);
        assert!(cfg.copy_notice);
        let (quiet, problems) = parse("app-notifications = no-config-reload,no-clipboard-copy\n", bundled);
        assert!(problems.is_empty() && !quiet.copy_notice, "{problems:?}");
        assert_eq!(cfg.keybinds.len(), 3);
        assert_eq!(cfg.palette.len(), 16);
    }

    #[test]
    fn later_layer_wins_font_and_theme() {
        let (mut cfg, _) = parse("font-family = A\nfont-family = B\nbackground = #111111\n", bundled);
        parse_onto(&mut cfg, "font-family = C\ntheme = Catppuccin Latte\n", true, bundled);
        assert_eq!(cfg.font, "C");
        // The upper layer's theme replaces the lower layer's direct color.
        assert_eq!(cfg.background, rgb(0xeff1f5));
    }

    #[test]
    fn light_dark_theme_follows_appearance() {
        assert_eq!(theme_name("light:Catppuccin Latte,dark:Catppuccin Mocha", true), "Catppuccin Mocha");
        assert_eq!(theme_name("light:Catppuccin Latte,dark:Catppuccin Mocha", false), "Catppuccin Latte");
        assert_eq!(theme_name("Catppuccin Mocha", false), "Catppuccin Mocha");
        let (cfg, _) = parse("theme = light:Catppuccin Latte,dark:Catppuccin Mocha", bundled);
        assert!(cfg.follows_appearance);
    }

    #[test]
    fn includes_are_returned_in_order() {
        let mut cfg = Config::default();
        let (_, includes) = parse_onto(&mut cfg, "config-file = ?local.conf\nconfig-file = ~/x\n", true, no_themes);
        assert_eq!(includes, vec!["?local.conf", "~/x"]);
    }

    #[test]
    fn includes_read_after_the_file_relative_optional_and_loop_safe() {
        let dir = std::env::temp_dir().join(format!("dusktty-include-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.conf"), "font-size = 15\nconfig-file = ?missing.conf\nconfig-file = b.conf\nconfig-file = a.conf\n").unwrap();
        fs::write(dir.join("b.conf"), "font-size = 18\ncursor-style = bar\nconfig-file = missing-too.conf\n").unwrap();
        let mut loader = Loader { cfg: Config::default(), problems: Vec::new(), seen: Vec::new(), dark: true };
        loader.file(&dir.join("a.conf"), true);
        // The include comes after the file that names it, so it wins.
        assert_eq!(loader.cfg.font_size, 18.0);
        assert_eq!(loader.cfg.cursor_style, CursorShape::Bar);
        // Only the required one that is missing is a problem; the loop back to a.conf isn't.
        assert_eq!(loader.problems.len(), 1, "{:?}", loader.problems);
        assert!(loader.problems[0].contains("missing-too.conf"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn padding_takes_one_or_two_values() {
        let (cfg, problems) = parse("window-padding-x = 4,12\nwindow-padding-y = 3\n", no_themes);
        assert!(problems.is_empty());
        assert_eq!(cfg.padding, Padding { left: 4.0, right: 12.0, top: 3.0, bottom: 3.0 });
    }

    #[test]
    fn bad_lines_are_reported_and_skipped() {
        let (cfg, problems) = parse(
            "font_size = 2\nforeground = notacolor\nbackground = #102030\ntheme = Nope\njust text\npalette = 300=#fff\nfont-szie = 3",
            no_themes,
        );
        assert_eq!(problems.len(), 6, "{problems:?}");
        assert!(problems[5].contains("Unknown"));
        assert_eq!(cfg.background, rgb(0x102030));
        assert_eq!(cfg.font_size, 14.0);
    }

    #[test]
    fn writing_a_setting_keeps_the_rest() {
        let text = "# 내 설정\nfont-size = 14   # 크게\ntheme = A\nfont-family = X\nfont-family = Y\n";
        let out = set_in_text(text, "font-size", "16");
        assert_eq!(out, "# 내 설정\nfont-size = 16\ntheme = A\nfont-family = X\nfont-family = Y\n");
        let out = set_in_text(&out, "font-family", "Z");
        assert!(out.contains("font-family = Z\nfont-family = Y"));
        let out = set_in_text(&out, "cursor-style", "bar");
        assert!(out.ends_with("cursor-style = bar\n"));
        // A commented-out line is not the setting.
        assert_eq!(set_in_text("# theme = Old\n", "theme", "New"), "# theme = Old\ntheme = New\n");
    }
}
