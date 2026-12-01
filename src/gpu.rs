//! Whether windows are drawn without a graphics card: a cloud PC or a VM has none, and
//! Windows then draws with its software renderer on the CPU. GPUI redraws the whole
//! window every frame, so there windows are drawn at most about 30 times a second, with
//! a rest after each frame, and not again for the second after each key or mouse move
//! unless something changed (GPUI's `PRESENT_AFTER_INPUT`, patched in `vendor/gpui`).

use std::time::Duration;

/// The least time between frames without a graphics card: about 30 a second.
pub const FRAME: Duration = Duration::from_millis(33);

/// The least time from the end of a frame to the start of the next, so that slow frames
/// leave the CPU some rest.
#[cfg(windows)]
const REST: Duration = Duration::from_millis(15);

/// How early a frame may come: display refreshes don't fall exactly `FRAME` apart.
#[cfg(windows)]
const EARLY: Duration = Duration::from_millis(4);

/// True when the graphics adapter GPUI draws with (the first) is a software one.
pub fn software() -> bool {
    use std::sync::OnceLock;
    static SOFTWARE: OnceLock<bool> = OnceLock::new();
    *SOFTWARE.get_or_init(|| {
        let software = find();
        if software {
            gpui::PRESENT_AFTER_INPUT.store(false, std::sync::atomic::Ordering::SeqCst);
            crate::log::log!("no graphics card: drawing on the CPU, at most 30 frames a second");
        }
        software
    })
}

#[cfg(windows)]
fn find() -> bool {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    /// Microsoft makes no graphics cards: its adapters are the software renderer, or a
    /// VM's or remote session's display, which leave drawing to the software renderer.
    const MICROSOFT: u32 = 0x1414;
    // SAFETY: plain DXGI queries; the COM objects release themselves when dropped.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return false };
        let mut names = Vec::new();
        let mut software = None;
        for index in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(index) else { break };
            let Ok(desc) = adapter.GetDesc1() else { continue };
            names.push(String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_owned());
            software.get_or_insert(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || desc.VendorId == MICROSOFT);
        }
        crate::log::log!("graphics: {}", names.join(", "));
        software.unwrap_or(false)
    }
}

#[cfg(not(windows))]
fn find() -> bool {
    false
}

#[cfg(windows)]
thread_local! {
    /// Each window's frames (windows live on the main thread).
    static WINDOWS: std::cell::RefCell<std::collections::HashMap<isize, Frames>> = Default::default();
}

/// When a window's last frame started and ended, and what drawing it has cost lately.
#[cfg(windows)]
struct Frames {
    started: std::time::Instant,
    ended: std::time::Instant,
    since: std::time::Instant,
    count: u32,
    took: Duration,
    worst: Duration,
}

/// How often the cost of drawing a busy window is logged.
#[cfg(windows)]
const LOG_EVERY: Duration = Duration::from_secs(5);

/// Whether the frame a window is asked for now (GPUI asks every display refresh)
/// comes too soon after its last one. Skipped, it is asked for again at the next.
#[cfg(windows)]
pub fn too_soon(hwnd: isize) -> bool {
    if !software() {
        return false;
    }
    WINDOWS.with_borrow(|windows| {
        windows.get(&hwnd).is_some_and(|frames| frames.started.elapsed() + EARLY < FRAME || frames.ended.elapsed() < REST)
    })
}

/// How many frames GPUI has drawn, in all windows.
#[cfg(windows)]
pub fn presented() -> usize {
    gpui::FRAMES_PRESENTED.load(std::sync::atomic::Ordering::SeqCst)
}

/// A window drew a frame, started at `started`; a busy window's cost is logged now
/// and then.
#[cfg(windows)]
pub fn drawn(hwnd: isize, started: std::time::Instant) {
    let now = std::time::Instant::now();
    let took = now.duration_since(started);
    WINDOWS.with_borrow_mut(|windows| {
        let frames = windows.entry(hwnd).or_insert_with(|| Frames {
            started,
            ended: now,
            since: now,
            count: 0,
            took: Duration::ZERO,
            worst: Duration::ZERO,
        });
        (frames.started, frames.ended) = (started, now);
        frames.count += 1;
        frames.took += took;
        frames.worst = frames.worst.max(took);
        if now.duration_since(frames.since) < LOG_EVERY {
            return;
        }
        if frames.took >= Duration::from_millis(500) {
            crate::log::log!(
                "drawing a window, last {} s: drew {} times, {} ms in all, slowest {} ms",
                now.duration_since(frames.since).as_secs(),
                frames.count,
                frames.took.as_millis(),
                frames.worst.as_millis()
            );
        }
        (frames.since, frames.count, frames.took, frames.worst) = (now, 0, Duration::ZERO, Duration::ZERO);
    });
}

/// A window is gone: forget its frames.
#[cfg(windows)]
pub fn forget(hwnd: isize) {
    WINDOWS.with_borrow_mut(|windows| windows.remove(&hwnd));
}
