//! Typing starts in English (`start-in-english`): a command line never starts in
//! Hangul, and a stray `ㅣㄴ` for `ls` is easy to type after another app. Only when
//! dusktty opens; switching back and forth later is left to the user.

use std::sync::atomic::{AtomicBool, Ordering};

static DONE: AtomicBool = AtomicBool::new(false);

/// Once per run, with the first window: on the Mac the keyboard becomes the Latin
/// layout last used (ABC, U.S.); on Windows the window's IME goes to its English mode.
pub fn english_at_start(window: &gpui::Window) {
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        mac::select_latin();
    }
    #[cfg(windows)]
    windows::alphanumeric(window);
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = window;
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    #[link(name = "Carbon", kind = "framework")]
    extern "C" {
        fn TISCopyCurrentASCIICapableKeyboardInputSource() -> *mut c_void;
        fn TISSelectInputSource(source: *mut c_void) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(object: *const c_void);
    }

    pub fn select_latin() {
        // SAFETY: the copied source is released once, after use; null is checked.
        unsafe {
            let source = TISCopyCurrentASCIICapableKeyboardInputSource();
            if !source.is_null() {
                TISSelectInputSource(source);
                CFRelease(source);
            }
        }
    }
}

/// Windows: fixes two things in how GPUI hands Korean input over, by watching the
/// window's messages. The 한/영 key: GPUI finds no key name for VK_HANGUL and drops it
/// before the IME sees it, so the key is handed to the IME (or the mode switched, when
/// the IME didn't take the key) here. Composition: when a syllable is
/// finished and the next one starts in the same message, GPUI shows the new one first
/// and then the finished one, which wipes the new one out; the message is split here
/// so the finished text comes first. Every window that takes typing calls this.
/// Watching the messages also paces frames without a graphics card (`gpu.rs`).
#[cfg(windows)]
pub fn watch_window(window: &gpui::Window) {
    windows::watch_window(window);
}

#[cfg(not(windows))]
pub fn watch_window(_window: &gpui::Window) {}

#[cfg(windows)]
mod windows {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// `IME_CMODE_NATIVE`: Hangul (or kana) rather than Latin letters.
    const NATIVE: u32 = 1;
    const VK_HANGUL: usize = 0x15;
    const VK_HANJA: usize = 0x19;
    /// What a key the IME has taken arrives as; `ImmGetVirtualKey` gives the real one.
    const VK_PROCESSKEY: usize = 0xE5;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_NCDESTROY: u32 = 0x0082;
    const WM_PAINT: u32 = 0x000F;
    const WM_IME_COMPOSITION: u32 = 0x010F;
    /// The `GCS_*` flags of the finished text, and of the text still being composed.
    const RESULT_FLAGS: isize = 0x0010 | 0x0800 | 0x1000 | 0x2000; // RESULTREADCLAUSE, RESULTSTR, RESULTCLAUSE, RESULTREADSTR
    const RESULT_STR: isize = 0x0800;
    const COMP_STR: isize = 0x0008;
    const GWLP_WNDPROC: i32 = -4;

    #[link(name = "imm32")]
    extern "system" {
        fn ImmGetContext(hwnd: isize) -> isize;
        fn ImmReleaseContext(hwnd: isize, himc: isize) -> i32;
        fn ImmGetConversionStatus(himc: isize, conversion: *mut u32, sentence: *mut u32) -> i32;
        fn ImmSetConversionStatus(himc: isize, conversion: u32, sentence: u32) -> i32;
        fn ImmGetVirtualKey(hwnd: isize) -> u32;
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: [i32; 2],
    }

    #[link(name = "user32")]
    extern "system" {
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn ValidateRect(hwnd: isize, rect: *const [i32; 4]) -> i32;
        fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
        fn CallWindowProcW(previous: isize, hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    }

    /// Each watched window's own window procedure, which every message still goes to.
    static PREVIOUS: Mutex<Option<HashMap<isize, isize>>> = Mutex::new(None);

    fn hwnd_of(window: &gpui::Window) -> Option<isize> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
            _ => None,
        }
    }

    /// Changes the window's IME conversion mode: `to` gives the new one from the old.
    fn convert(hwnd: isize, to: impl FnOnce(u32) -> u32) {
        // SAFETY: the window is ours and alive; the context is released after use.
        unsafe {
            let himc = ImmGetContext(hwnd);
            if himc == 0 {
                return;
            }
            let (mut conversion, mut sentence) = (0, 0);
            if ImmGetConversionStatus(himc, &mut conversion, &mut sentence) != 0 {
                let new = to(conversion);
                if new != conversion {
                    ImmSetConversionStatus(himc, new, sentence);
                }
            }
            ImmReleaseContext(hwnd, himc);
        }
    }

    pub fn alphanumeric(window: &gpui::Window) {
        if let Some(hwnd) = hwnd_of(window) {
            convert(hwnd, |c| c & !NATIVE);
        }
    }

    pub fn watch_window(window: &gpui::Window) {
        let Some(hwnd) = hwnd_of(window) else { return };
        let mut previous = PREVIOUS.lock().unwrap_or_else(|e| e.into_inner());
        let previous = previous.get_or_insert_with(HashMap::new);
        if previous.contains_key(&hwnd) {
            return;
        }
        // SAFETY: replaces the window procedure of our own window with one that hands
        // every message on to it (kept in PREVIOUS until the window is gone).
        let old = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, procedure as *const () as isize) };
        if old != 0 {
            previous.insert(hwnd, old);
        }
    }

    extern "system" fn procedure(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
        // GPUI paints on every display refresh it asks for; without a graphics card
        // one that comes too soon is skipped, and the next refresh asks again.
        if msg == WM_PAINT && crate::gpu::too_soon(hwnd) {
            // SAFETY: our own window; marks it painted so Windows stops asking.
            unsafe { ValidateRect(hwnd, std::ptr::null()) };
            return 0;
        }
        if msg == WM_NCDESTROY {
            crate::gpu::forget(hwnd);
        }
        if msg == WM_KEYDOWN && wparam == VK_HANGUL {
            crate::log::log!("한/영 key: switched here");
            convert(hwnd, |c| c ^ NATIVE);
            return 0;
        }
        // Some IMEs take the 한/영 and 한자 keys themselves, and GPUI drops them without
        // passing them on; TranslateMessage hands them to the IME as other programs do.
        if msg == WM_KEYDOWN && wparam == VK_PROCESSKEY {
            // SAFETY: asks about our own window's key message being handled.
            let key = unsafe { ImmGetVirtualKey(hwnd) } as usize;
            if key == VK_HANGUL || key == VK_HANJA {
                crate::log::log!("{} key: handed to the IME", if key == VK_HANGUL { "한/영" } else { "한자" });
                let message = Msg { hwnd, message: msg, wparam, lparam, time: 0, pt: [0, 0] };
                // SAFETY: a key message for our own window, as GPUI itself sends one.
                unsafe { TranslateMessage(&message) };
                return 0;
            }
        }
        let both = msg == WM_IME_COMPOSITION && lparam & RESULT_STR != 0 && lparam & COMP_STR != 0;
        let old = {
            let mut previous = PREVIOUS.lock().unwrap_or_else(|e| e.into_inner());
            let map = previous.get_or_insert_with(HashMap::new);
            if msg == WM_NCDESTROY { map.remove(&hwnd) } else { map.get(&hwnd).copied() }
        };
        let painting = (msg == WM_PAINT).then(|| (std::time::Instant::now(), crate::gpu::presented()));
        let result = match old {
            // SAFETY: the procedure the window had before ours, with its own arguments
            // (split in two for a composition message that carries both kinds).
            Some(old) if both => unsafe {
                CallWindowProcW(old, hwnd, msg, wparam, lparam & RESULT_FLAGS);
                CallWindowProcW(old, hwnd, msg, wparam, lparam & !RESULT_FLAGS)
            },
            // SAFETY: as above.
            Some(old) => unsafe { CallWindowProcW(old, hwnd, msg, wparam, lparam) },
            // SAFETY: the system's own handling, for a window not (or no longer) known.
            None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        };
        // Most frames asked for have nothing new to draw; only drawn ones count.
        if let Some((started, before)) = painting {
            if crate::gpu::presented() != before {
                crate::gpu::drawn(hwnd, started);
            }
        }
        result
    }
}
