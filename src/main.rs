//! dusktty: a terminal for the Mac. libghostty-vt keeps the terminal state, GPUI draws it,
//! and each pane runs a local shell on a pseudo-terminal or a remote one over SSH.

// No console window beside the terminal's own on Windows (debug builds keep it, for logs).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod alert;
mod args;
mod backend;
mod boxes;
mod cli;
mod config;
mod fonts;
mod ghostty_keys;
mod gpu;
mod hosts;
mod input;
mod keyboard;
mod keys;
mod lang;
mod layout;
mod links;
mod log;
mod palette;
mod pty;
mod relay;
mod secure;
mod settings;
mod ssh;
mod term;
mod transfer;
mod tunnel;
mod ui;
mod workspace;
mod wsl;

use gpui::{App, Application, WindowAppearance};

use std::sync::atomic::{AtomicBool, Ordering};

use actions::Quit;
use config::Current;
use workspace::{Launch, Start, Workspace};

/// Set when quitting, so the windows closing with the app don't count as closed by hand.
static QUITTING: AtomicBool = AtomicBool::new(false);
/// Cleared when started for one PuTTY-style address: that run neither keeps its
/// windows nor forgets the session of the everyday ones.
static OWNS_SESSION: AtomicBool = AtomicBool::new(true);

fn main() {
    log::init();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // The language first (it may be given on the command line too), so every message
    // from here on is in it; the command line is read again for its messages.
    let (settings, _) = config::Config::load(&cli::parse(&raw).settings, false);
    lang::set(&settings.language);
    let cli = cli::parse(&raw);
    OWNS_SESSION.store(cli.target.is_none(), Ordering::Relaxed);
    // The arguments may hold a password (-pw); only how many there are is logged.
    log::log!("dusktty {} starting, {} arguments", env!("CARGO_PKG_VERSION"), raw.len());
    gpu::software();

    Application::new().run(move |cx: &mut App| {
        log::log!("app running");
        let current = Current::load(cli.settings.clone(), is_dark(cx.window_appearance()));
        log::log!("settings read ({} problems)", current.problems.len());
        for problem in &current.problems {
            log::log!("settings: {problem}");
        }
        let config = current.config.clone();
        let mut notices = current.problems.clone();
        notices.extend(cli.problems.iter().cloned());
        set_dock_icon();
        cx.bind_keys(actions::key_bindings(&config));
        cx.set_global(current);

        // What the first pane runs: a PuTTY-style address, -e, or the config's command.
        let first = match &cli.target {
            Some(target) => Launch::Remote(cli::ssh_spec(target)),
            None => Launch::Local(pty::Spec {
                command: cli.command.clone().or_else(|| config.command.clone()),
                cwd: first_cwd(&config),
                ..Default::default()
            }),
        };

        cx.on_window_closed(|cx| {
            // The window that had it on can't turn it off any more; another one in
            // front turns it back on at its next check.
            secure::set(false);
            if cx.windows().is_empty() {
                // Every window closed by hand: next time starts fresh.
                if !QUITTING.load(Ordering::Relaxed) && OWNS_SESSION.load(Ordering::Relaxed) {
                    layout::forget_session();
                }
                cx.quit();
            }
        })
        .detach();
        // After the key or menu event that asked for it is done with its window, so
        // every window can be read.
        cx.on_action(|_: &Quit, cx| {
            cx.defer(|cx| {
                save_session(cx);
                cx.quit();
            })
        });
        // Quit from the Dock or at log-out comes here without the Quit action.
        cx.on_app_quit(|cx| {
            if !QUITTING.load(Ordering::Relaxed) {
                save_session(cx);
            }
            async {}
        })
        .detach();
        cx.on_action(|_: &actions::OpenSettings, cx| settings::open(cx));
        cx.on_action(|_: &actions::About, _| actions::show_about());
        cx.on_action(|_: &actions::ShowLogs, _| log::show());
        cx.on_action(|_: &actions::Hide, cx| cx.hide());
        cx.on_action(|_: &actions::HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &actions::ShowAll, cx| cx.unhide_other_apps());
        cx.set_menus(actions::menus());
        actions::mark_windows_menu();
        cx.observe_global::<Current>(apply_language).detach();
        secure::load();
        secure::mark_menu(secure::manual());
        cx.on_action(|_: &actions::SecureKeyboardEntry, _| secure::set_manual(!secure::manual()));

        // A layout asked for, the windows from the last quit, or one shell.
        let asked = cli.command.is_none() && cli.target.is_none() && cli.layout.is_none();
        let session = (asked && config.restore_windows).then(layout::load_session).flatten();
        if let Some(name) = &cli.layout {
            match layout::load(name) {
                Ok(layout) => workspace::open_window(cx, config, notices, Start::Layout(layout), None),
                Err(e) => {
                    notices.push(e);
                    workspace::open_window(cx, config, notices, Start::Pane(first), None);
                }
            }
        } else if let Some(session) = session {
            for (i, window) in session.windows.into_iter().enumerate() {
                let notices = if i == 0 { std::mem::take(&mut notices) } else { Vec::new() };
                workspace::open_window(cx, config.clone(), notices, Start::Layout(window), None);
            }
        } else {
            workspace::open_window(cx, config, notices, Start::Pane(first), None);
        }
        cx.activate(true);
    });
}

/// The language the settings name, if it changed: the menus now, the windows on their
/// next draw.
pub fn apply_language(cx: &mut App) {
    if lang::set(&cx.global::<Current>().config.language) {
        log::log!("language now {}", lang::code());
        cx.set_menus(actions::menus());
        actions::mark_windows_menu();
        secure::mark_menu(secure::manual());
        cx.refresh_windows();
    }
}

/// The open windows, kept for the next start (`window-save-state`).
fn save_session(cx: &mut App) {
    let windows: Vec<layout::Layout> = cx
        .windows()
        .into_iter()
        .filter_map(|w| w.downcast::<Workspace>())
        .filter_map(|handle| handle.update(cx, |workspace, window, cx| workspace.snapshot(window, cx)).ok())
        .collect();
    keep_session(windows, cx);
}

/// Keeps `windows` for the next start, if `window-save-state` wants that, and marks the
/// app as quitting (so the windows closing after this don't forget it).
pub fn keep_session(windows: Vec<layout::Layout>, cx: &App) {
    QUITTING.store(true, Ordering::Relaxed);
    if !OWNS_SESSION.load(Ordering::Relaxed) {
        return;
    }
    if !cx.global::<Current>().config.restore_windows {
        layout::forget_session();
        return;
    }
    if windows.is_empty() {
        layout::forget_session();
    } else if let Err(e) = layout::save_session(&layout::Session { windows }) {
        eprintln!("dusktty: {}", lang::t!("main.session_failed", error = e));
    }
}

/// The app's icon in the Dock and the app switcher, also when the binary runs on its
/// own rather than from `dusktty.app` (`cargo run`).
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2's msg_send! checks a cfg that no longer exists
fn set_dock_icon() {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    const ICON: &[u8] = include_bytes!("../assets/icon-512.png");
    unsafe {
        let data: *mut Object = msg_send![class!(NSData), dataWithBytes: ICON.as_ptr() length: ICON.len()];
        let image: *mut Object = msg_send![class!(NSImage), alloc];
        let image: *mut Object = msg_send![image, initWithData: data];
        if image.is_null() {
            return;
        }
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        let () = msg_send![app, setApplicationIconImage: image];
    }
}

#[cfg(not(target_os = "macos"))]
fn set_dock_icon() {}

pub fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

/// `working-directory`: a path, `home`, or `inherit` (where dusktty was started from).
fn first_cwd(config: &config::Config) -> Option<std::path::PathBuf> {
    match config.working_directory.as_deref()? {
        "home" => None,
        "inherit" => std::env::current_dir().ok(),
        path => Some(match config::after_tilde(path).zip(config::home()) {
            Some((rest, home)) => home.join(rest),
            None => path.into(),
        }),
    }
}
