<p align="center">
  <img src="assets/icon-512.png" width="128" height="128" alt="dusktty icon">
</p>

<h1 align="center">dusktty</h1>

<p align="center">
  A Mac-first terminal built on Ghostty's terminal core.<br>
  Tabs and splits, a command palette, Ghostty config and themes, and built-in SSH in one window.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-12%2B-lightgrey" alt="macOS 12 or later">
  <img src="https://img.shields.io/badge/Windows-preview-lightgrey" alt="Windows preview">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT License"></a>
</p>

<p align="center">
  <a href="README.md">한국어</a> · <b>English</b>
</p>

## Features

- **Tabs and splits**: drag tabs to reorder, double-click to name one, drag a divider to resize, zoom a pane.
- **Command palette**: every action by name (the Korean interface also finds English names). Search and a settings window too.
- **Ghostty compatible**: reads your Ghostty config, with dusktty's own config on top. Every Ghostty theme when Ghostty is installed, 14 built in otherwise. `theme = light:A,dark:B` follows light and dark mode.
- **Layouts and restore**: save a window's layout by name and open it with `--layout=name`. The windows, tabs, splits and working folders you quit with come back next time (not the programs that were running).
- **Built-in SSH**: `~/.ssh/config`, jump hosts, tunnels (from the config, or on the spot with "Forward a Port" in the palette). More tabs and splits over one connection; files dropped on a pane go to the server, and the palette downloads. Old servers (DSA keys, SHA-1, CBC) work too.
- **Type into all panes**: press ⌘⌥I and what you type in one pane goes to every pane of the tab (the same command on several servers). While on, a server's sudo password goes to every pane too, and shows as plain text where none was asked for.
- **Jump by prompt**: ⌘↑/⌘↓ moves the scrollback to the previous or next prompt. Automatic when your login shell on macOS is zsh (shell integration; `shell-integration = none` turns it off). In SSH and Windows panes it works when the shell sends OSC 133 marks, otherwise it scrolls a page.
- **Reset terminal**: mouse reports and key modes left on by a program that died are turned off on their own; if any stay, "Reset Terminal" in the Edit menu or the palette does it (the scrollback stays).
- **Pictures**: images sent with the Kitty graphics protocol are drawn in the pane (`kitten icat`, yazi previews, over SSH too; not in Windows cmd or PowerShell panes).
- **Command line**: `-e command`, `--key=value`, and PuTTY-style addresses `[-l user] [-pw password] [-P port] [user@]host` (the password stays in memory).
- **Small things**: English input at start, secure keyboard entry while a password is asked for (Mac), a check before risky multi-line pastes, ⌘-click links (Ctrl+click on Windows).
- **Languages**: English and Korean. Add a language pack as `~/.config/dusktty/lang/<code>.json`.

## Install

On the Mac, build from source. You need Rust and [Zig](https://ziglang.org) 0.17.
libghostty isn't distributed as a ready-made library yet, so the build fetches Ghostty's source (vt-1.0.2) and
compiles its terminal core with Zig. The first build takes a while.

```sh
git clone https://github.com/hyunhonoh/dusktty && cd dusktty
scripts/bundle.sh                # target/release/dusktty.app → move it to Applications
```

**Windows is a preview.** Download the zip from [Releases](https://github.com/hyunhonoh/dusktty/releases) and run
`dusktty.exe` (unsigned, so SmartScreen warns). To build it yourself, run `cargo build --release` on Windows (`sh scripts/wsl-relay.sh` first for the WSL relay). The default shell is cmd;
each WSL distribution opens straight from the palette (Ctrl+Shift+P, "New Tab: Ubuntu (WSL)"), or always with
`command = wsl.exe ~`. A WSL pane doesn't go through Windows' pseudo console (ConPTY): a small relay carried in
dusktty.exe (written out to `%LOCALAPPDATA%\dusktty` on first use) joins it to a terminal inside WSL, so keys and the
mouse go through as typed and splits open in the same folder. If the relay can't start (antivirus, say), the pane says
so and goes through the console as before (it can be turned off in the settings: `wsl-relay = false`); for its splits to follow the folder, add
`PROMPT_COMMAND='printf "\e]7;file://%s%s\e\\" "$HOSTNAME" "$PWD"'` to `~/.bashrc` in WSL. The built-in SSH (Ctrl+Shift+O) opened from a WSL pane uses
the config, keys and known_hosts inside that WSL, and Windows' own elsewhere ("~/.ssh for the built-in SSH" in the
settings: `ssh-config = auto`, `windows` or `wsl`). WSL's ssh-agent can't be reached from Windows, so a key with a passphrase asks for it when
connecting. Quit with Ctrl+Shift+Q.

## Shortcuts

| Action | Mac | Windows |
|---|---|---|
| New tab / window | ⌘T / ⌘N | Ctrl+Shift+T / N |
| Split right / down | ⌘D / ⌘⇧D | Alt+Shift+= / - |
| Close pane | ⌘W | Ctrl+Shift+W |
| Command palette | ⌘⇧P | Ctrl+Shift+P |
| Connect / open layout | ⌘⇧O / ⌘⇧L | Ctrl+Shift+O / L |
| Find | ⌘F | Ctrl+Shift+F |
| Type into all panes | ⌘⌥I | Ctrl+Shift+I |
| Previous / next prompt | ⌘↑ / ⌘↓ | Ctrl+Shift+PgUp / PgDn |
| Settings | ⌘, | Ctrl+, |

The full list and the design are in [DESIGN.md](DESIGN.md) (Korean).

## Settings

`~/.config/dusktty/config`, in Ghostty's format (`key = value`). The settings window changes it too.

## License

MIT. Bundled themes: [themes/LICENSE](themes/LICENSE). Libraries included: [THIRD_PARTY_LICENSES.html](THIRD_PARTY_LICENSES.html).
