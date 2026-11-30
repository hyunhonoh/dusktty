//! Secure keyboard entry: while it is on, other programs can't read what is typed
//! (keyboard loggers, or any app allowed to watch the keyboard). On by hand from the
//! menu, as in the Mac's Terminal, or by itself while a password is asked for
//! (`macos-auto-secure-input`, as in Ghostty). It is only kept on while a dusktty
//! window is in front, so it never blocks the keyboard of other apps.

use std::sync::atomic::{AtomicBool, Ordering};

/// Turned on from the menu; kept across starts.
static MANUAL: AtomicBool = AtomicBool::new(false);
/// What was last asked of the system.
static ON: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn EnableSecureEventInput() -> i32;
    fn DisableSecureEventInput() -> i32;
}

fn flag_file() -> Option<std::path::PathBuf> {
    Some(crate::layout::state_dir()?.join("secure-keyboard-entry"))
}

/// Reads whether it was turned on by hand last time.
pub fn load() {
    MANUAL.store(flag_file().is_some_and(|f| f.exists()), Ordering::Relaxed);
}

pub fn manual() -> bool {
    MANUAL.load(Ordering::Relaxed)
}

pub fn set_manual(on: bool) {
    MANUAL.store(on, Ordering::Relaxed);
    if let Some(file) = flag_file() {
        if on {
            let _ = file.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(&file, b"");
        } else {
            let _ = std::fs::remove_file(&file);
        }
    }
    mark_menu(on);
}

/// Whether it is on now.
pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Turns it on or off. The system counts the calls, so each change is made once.
pub fn set(on: bool) {
    if ON.swap(on, Ordering::Relaxed) == on {
        return;
    }
    crate::log::log!("secure keyboard entry {}", if on { "on" } else { "off" });
    #[cfg(target_os = "macos")]
    // SAFETY: plain calls without arguments, balanced by the swap above.
    unsafe {
        if on {
            EnableSecureEventInput();
        } else {
            DisableSecureEventInput();
        }
    }
}

/// The check mark beside the menu item.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2's msg_send! checks a cfg that no longer exists
pub fn mark_menu(on: bool) {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    unsafe {
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        let bar: *mut Object = msg_send![app, mainMenu];
        if bar.is_null() {
            return;
        }
        let first: *mut Object = msg_send![bar, itemAtIndex: 0isize];
        let menu: *mut Object = if first.is_null() { first } else { msg_send![first, submenu] };
        if menu.is_null() {
            return;
        }
        let title = std::ffi::CString::new(crate::lang::t!("menu.secure")).unwrap_or_default();
        let title: *mut Object = msg_send![class!(NSString), stringWithUTF8String: title.as_ptr()];
        let item: *mut Object = msg_send![menu, itemWithTitle: title];
        if !item.is_null() {
            let () = msg_send![item, setState: isize::from(on)];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn mark_menu(_: bool) {}
