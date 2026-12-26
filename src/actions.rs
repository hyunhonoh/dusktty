//! The app's commands as GPUI actions, so the menu bar and the keyboard shortcuts are
//! one thing: a shortcut is the menu item's key, and the menu shows it.

use gpui::{actions, KeyBinding, Menu, MenuItem};

use crate::config::Config;
use crate::lang::t;
use crate::keys::Trigger;

actions!(
    dusktty,
    [
        Quit,
        About,
        ShowLogs,
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        OpenSettings,
        NewWindow,
        NewTab,
        SplitRight,
        SplitDown,
        ClosePane,
        Copy,
        Paste,
        Find,
        CommandPalette,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        PrevTab,
        NextTab,
        Connect,
        OpenLayout,
        SaveLayout,
        Download,
        ChooseTheme,
        ChooseFont,
        ReloadSettings,
        OpenConfigFile,
        ClearScreen,
        ResetTerminal,
        PrevPane,
        NextPane,
        SelectAll,
        ToggleFullScreen,
        ToggleSplitZoom,
        ToggleBroadcast,
        PrevPrompt,
        NextPrompt,
        SecureKeyboardEntry,
    ]
);

/// macOS shortcuts (Ghostty's), less any key the user's `keybind` lines take over.
/// Elsewhere the workspace reads the keys itself.
pub fn key_bindings(config: &Config) -> Vec<KeyBinding> {
    let taken = |keys: &str| Trigger::from_gpui(keys).is_some_and(|t| config.keybinds.iter().any(|b| b.trigger == t));
    let mut bindings = Vec::new();
    if !cfg!(target_os = "macos") {
        // Not Ctrl+Q, which programs in the terminal use (and which would end every pane at once).
        if !taken("ctrl-shift-q") {
            bindings.push(KeyBinding::new("ctrl-shift-q", Quit, None));
        }
        return bindings;
    }
    macro_rules! bind {
        ($($keys:literal => $action:expr),* $(,)?) => {
            $(if !taken($keys) {
                bindings.push(KeyBinding::new($keys, $action, None));
            })*
        };
    }
    bind! {
        "cmd-q" => Quit,
        "cmd-h" => Hide,
        "alt-cmd-h" => HideOthers,
        "cmd-m" => Minimize,
        "cmd-," => OpenSettings,
        "cmd-n" => NewWindow,
        "cmd-t" => NewTab,
        "cmd-d" => SplitRight,
        "cmd-shift-d" => SplitDown,
        "cmd-w" => ClosePane,
        "cmd-c" => Copy,
        "cmd-v" => Paste,
        "cmd-f" => Find,
        "cmd-shift-p" => CommandPalette,
        "cmd-=" => ZoomIn,
        "cmd--" => ZoomOut,
        "cmd-0" => ZoomReset,
        "cmd-shift-[" => PrevTab,
        "cmd-shift-]" => NextTab,
        "cmd-shift-o" => Connect,
        "cmd-shift-l" => OpenLayout,
        "cmd-k" => ClearScreen,
        "cmd-[" => PrevPane,
        "cmd-]" => NextPane,
        "cmd-a" => SelectAll,
        "ctrl-cmd-f" => ToggleFullScreen,
        "cmd-shift-enter" => ToggleSplitZoom,
        "alt-cmd-i" => ToggleBroadcast,
        "cmd-up" => PrevPrompt,
        "cmd-down" => NextPrompt,
    }
    bindings
}

/// The menu bar, in the language chosen.
pub fn menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "dusktty".into(),
            items: vec![
                MenuItem::action(t!("menu.about"), About),
                MenuItem::separator(),
                MenuItem::action(t!("menu.settings"), OpenSettings),
                MenuItem::action(t!("menu.open_config"), OpenConfigFile),
                MenuItem::action(t!("menu.reload"), ReloadSettings),
                MenuItem::separator(),
                MenuItem::action(t!("menu.secure"), SecureKeyboardEntry),
                MenuItem::separator(),
                MenuItem::action(t!("menu.hide"), Hide),
                MenuItem::action(t!("menu.hide_others"), HideOthers),
                MenuItem::action(t!("menu.show_all"), ShowAll),
                MenuItem::separator(),
                MenuItem::action(t!("menu.quit"), Quit),
            ],
        },
        Menu {
            name: t!("menu.shell").into(),
            items: vec![
                MenuItem::action(t!("menu.new_window"), NewWindow),
                MenuItem::action(t!("menu.new_tab"), NewTab),
                MenuItem::action(t!("menu.connect"), Connect),
                MenuItem::action(t!("menu.download"), Download),
                MenuItem::separator(),
                MenuItem::action(t!("menu.open_layout"), OpenLayout),
                MenuItem::action(t!("menu.save_layout"), SaveLayout),
                MenuItem::separator(),
                MenuItem::action(t!("menu.split_right"), SplitRight),
                MenuItem::action(t!("menu.split_down"), SplitDown),
                MenuItem::action(t!("menu.broadcast"), ToggleBroadcast),
                MenuItem::separator(),
                MenuItem::action(t!("menu.close_pane"), ClosePane),
            ],
        },
        Menu {
            name: t!("menu.edit").into(),
            items: vec![
                MenuItem::action(t!("menu.copy"), Copy),
                MenuItem::action(t!("menu.paste"), Paste),
                MenuItem::action(t!("menu.select_all"), SelectAll),
                MenuItem::separator(),
                MenuItem::action(t!("menu.clear"), ClearScreen),
                MenuItem::action(t!("menu.reset"), ResetTerminal),
                MenuItem::action(t!("menu.find"), Find),
                MenuItem::separator(),
                MenuItem::action(t!("menu.prev_prompt"), PrevPrompt),
                MenuItem::action(t!("menu.next_prompt"), NextPrompt),
            ],
        },
        Menu {
            name: t!("menu.view").into(),
            items: vec![
                MenuItem::action(t!("menu.palette"), CommandPalette),
                MenuItem::separator(),
                MenuItem::action(t!("menu.theme"), ChooseTheme),
                MenuItem::action(t!("menu.font"), ChooseFont),
                MenuItem::separator(),
                MenuItem::action(t!("menu.zoom_in"), ZoomIn),
                MenuItem::action(t!("menu.zoom_out"), ZoomOut),
                MenuItem::action(t!("menu.zoom_reset"), ZoomReset),
                MenuItem::separator(),
                MenuItem::action(t!("menu.zoom_split"), ToggleSplitZoom),
                MenuItem::action(t!("menu.full_screen"), ToggleFullScreen),
            ],
        },
        Menu {
            name: t!("menu.window").into(),
            items: vec![
                MenuItem::action(t!("menu.minimize"), Minimize),
                MenuItem::action(t!("menu.zoom"), Zoom),
                MenuItem::separator(),
                MenuItem::action(t!("menu.prev_pane"), PrevPane),
                MenuItem::action(t!("menu.next_pane"), NextPane),
                MenuItem::separator(),
                MenuItem::action(t!("menu.prev_tab"), PrevTab),
                MenuItem::action(t!("menu.next_tab"), NextTab),
            ],
        },
        Menu { name: t!("menu.help").into(), items: vec![MenuItem::action(t!("menu.show_logs"), ShowLogs)] },
    ]
}

/// Makes the Window menu the one where the Mac lists the open windows. GPUI does this
/// only for a menu titled "Window", which the Korean menus aren't. After `set_menus`.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2's msg_send! checks a cfg that no longer exists
pub fn mark_windows_menu() {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    let Ok(title) = std::ffi::CString::new(t!("menu.window")) else { return };
    // SAFETY: plain AppKit calls on the main thread; every object is checked for nil.
    unsafe {
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        let main: *mut Object = msg_send![app, mainMenu];
        if main.is_null() {
            return;
        }
        let title: *mut Object = msg_send![class!(NSString), stringWithUTF8String: title.as_ptr()];
        let item: *mut Object = msg_send![main, itemWithTitle: title];
        if item.is_null() {
            return;
        }
        let menu: *mut Object = msg_send![item, submenu];
        if !menu.is_null() {
            let () = msg_send![app, setWindowsMenu: menu];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn mark_windows_menu() {}

/// The Mac's standard About panel: the icon, the version, what dusktty is made with.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2's msg_send! checks a cfg that no longer exists
pub fn show_about() {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    const ICON: &[u8] = include_bytes!("../assets/icon-512.png");
    let credits = t!("about.credits");
    unsafe {
        let string = |text: &str| -> *mut Object {
            let text = std::ffi::CString::new(text).unwrap_or_default();
            msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()]
        };
        let data: *mut Object = msg_send![class!(NSData), dataWithBytes: ICON.as_ptr() length: ICON.len()];
        let icon: *mut Object = msg_send![class!(NSImage), alloc];
        let icon: *mut Object = msg_send![icon, initWithData: data];
        // Small, centered, in the secondary label color (which follows dark mode).
        let font: *mut Object = msg_send![class!(NSFont), systemFontOfSize: 11.0f64];
        let color: *mut Object = msg_send![class!(NSColor), secondaryLabelColor];
        let paragraph: *mut Object = msg_send![class!(NSMutableParagraphStyle), new];
        // NSTextAlignmentCenter: 1 on Apple silicon (UIKit's values), 2 on Intel.
        let center: isize = if cfg!(target_arch = "aarch64") { 1 } else { 2 };
        let () = msg_send![paragraph, setAlignment: center];
        let attribute_keys = [string("NSFont"), string("NSColor"), string("NSParagraphStyle")];
        let attribute_values = [font, color, paragraph];
        let attributes: *mut Object = msg_send![class!(NSDictionary),
            dictionaryWithObjects: attribute_values.as_ptr() forKeys: attribute_keys.as_ptr() count: 3usize];
        let attributed: *mut Object = msg_send![class!(NSAttributedString), alloc];
        let attributed: *mut Object = msg_send![attributed, initWithString: string(credits) attributes: attributes];
        let version = string(env!("CARGO_PKG_VERSION"));
        let keys = [string("ApplicationName"), string("ApplicationVersion"), string("Version"), string("Credits"), string("ApplicationIcon")];
        let values = [string("dusktty"), version, string(""), attributed, icon];
        let count: usize = if icon.is_null() { 4 } else { 5 };
        let options: *mut Object =
            msg_send![class!(NSDictionary), dictionaryWithObjects: values.as_ptr() forKeys: keys.as_ptr() count: count];
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        let () = msg_send![app, orderFrontStandardAboutPanelWithOptions: options];
        let () = msg_send![app, activateIgnoringOtherApps: true];
    }
}

#[cfg(not(target_os = "macos"))]
pub fn show_about() {}
