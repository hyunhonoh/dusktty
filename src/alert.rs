//! Getting attention from outside the window: the Dock icon bouncing (the taskbar
//! button flashing on Windows), and the system's notifications.

/// Bounces the Dock icon once, if dusktty isn't the app in front.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2's msg_send! checks a cfg that no longer exists
pub fn request_attention(_: &gpui::Window) {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    // NSInformationalRequest: once, not until the app is activated.
    const INFORMATIONAL: isize = 10;
    unsafe {
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        let _: isize = msg_send![app, requestUserAttention: INFORMATIONAL];
    }
}

/// Flashes the window's taskbar button until the window comes to the front.
#[cfg(windows)]
pub fn request_attention(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// FLASHWINFO.
    #[repr(C)]
    struct FlashInfo {
        size: u32,
        hwnd: isize,
        flags: u32,
        count: u32,
        timeout: u32,
    }
    /// FLASHW_TRAY | FLASHW_TIMERNOFG.
    const TRAY_UNTIL_FRONT: u32 = 0x2 | 0xC;
    #[link(name = "user32")]
    extern "system" {
        fn FlashWindowEx(info: *const FlashInfo) -> i32;
    }

    if window.is_window_active() {
        return;
    }
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let info = FlashInfo {
        size: std::mem::size_of::<FlashInfo>() as u32,
        hwnd: handle.hwnd.get(),
        flags: TRAY_UNTIL_FRONT,
        count: 0,
        timeout: 0,
    };
    // SAFETY: a filled-in FLASHWINFO for our own live window.
    unsafe { FlashWindowEx(&info) };
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn request_attention(_: &gpui::Window) {}

#[cfg(target_os = "macos")]
#[link(name = "UserNotifications", kind = "framework")]
extern "C" {}

/// A notification in the system's Notification Center. The first one asks for
/// permission; until it is given, notifications are dropped. Only from `dusktty.app`:
/// a bare binary has no bundle for the system to post as.
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn notify(title: &str, body: &str) {
    use block::ConcreteBlock;
    use objc::runtime::{Class, Object, BOOL, NO};
    use objc::{class, msg_send, sel, sel_impl};
    unsafe {
        let bundle: *mut Object = msg_send![class!(NSBundle), mainBundle];
        let id: *mut Object = msg_send![bundle, bundleIdentifier];
        let Some(centers) = Class::get("UNUserNotificationCenter") else { return };
        if id.is_null() {
            return;
        }
        let center: *mut Object = msg_send![centers, currentNotificationCenter];
        let (title, body) = (title.to_string(), body.to_string());
        // The center lives as long as the app; passed as a number to cross threads.
        let center_at = center as usize;
        let then = ConcreteBlock::new(move |granted: BOOL, _error: *mut Object| {
            if granted != NO {
                post(center_at as *mut Object, &title, &body);
            }
        })
        .copy();
        // UNAuthorizationOptionAlert | UNAuthorizationOptionSound.
        let () = msg_send![center, requestAuthorizationWithOptions: 6usize completionHandler: &*then];
    }
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
unsafe fn post(center: *mut objc::runtime::Object, title: &str, body: &str) {
    use objc::runtime::{Class, Object};
    use objc::{class, msg_send, sel, sel_impl};
    let string = |text: &str| -> *mut Object {
        let text = std::ffi::CString::new(text).unwrap_or_default();
        msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()]
    };
    let (Some(contents), Some(requests)) = (Class::get("UNMutableNotificationContent"), Class::get("UNNotificationRequest")) else {
        return;
    };
    let content: *mut Object = msg_send![contents, new];
    let () = msg_send![content, setTitle: string(title)];
    let () = msg_send![content, setBody: string(body)];
    let uuid: *mut Object = msg_send![class!(NSUUID), UUID];
    let name: *mut Object = msg_send![uuid, UUIDString];
    let nothing: *mut Object = std::ptr::null_mut();
    let request: *mut Object = msg_send![requests, requestWithIdentifier: name content: content trigger: nothing];
    let () = msg_send![center, addNotificationRequest: request withCompletionHandler: nothing];
    let () = msg_send![content, release];
}

#[cfg(not(target_os = "macos"))]
pub fn notify(_: &str, _: &str) {}
