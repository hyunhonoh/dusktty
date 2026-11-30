//! Whether windows are drawn without a graphics card: a cloud PC or a VM has none, and
//! Windows then draws with its software renderer on the CPU. GPUI redraws the whole
//! window every frame, and every frame for a second after each key or mouse move, so
//! there windows are drawn at most `FRAME` apart.

use std::time::Duration;

/// The least time between frames without a graphics card: about 30 a second.
pub const FRAME: Duration = Duration::from_millis(33);

/// True when the first graphics adapter (the one GPUI draws with) is software.
pub fn software() -> bool {
    use std::sync::OnceLock;
    static SOFTWARE: OnceLock<bool> = OnceLock::new();
    *SOFTWARE.get_or_init(|| {
        let software = find();
        if software {
            crate::log::log!("no graphics card: drawing on the CPU, at most 30 frames a second");
        }
        software
    })
}

#[cfg(windows)]
fn find() -> bool {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    /// The Microsoft Basic Render Driver.
    const BASIC_RENDER: (u32, u32) = (0x1414, 0x8c);
    // SAFETY: plain DXGI queries; the COM objects release themselves when dropped.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return false };
        let Ok(desc) = factory.EnumAdapters1(0).and_then(|adapter| adapter.GetDesc1()) else { return false };
        desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || (desc.VendorId, desc.DeviceId) == BASIC_RENDER
    }
}

#[cfg(not(windows))]
fn find() -> bool {
    false
}

#[cfg(windows)]
thread_local! {
    /// When each window was last drawn (windows live on the main thread).
    static LAST: std::cell::RefCell<std::collections::HashMap<isize, std::time::Instant>> = Default::default();
}

/// Whether the frame a window is asked for now (GPUI asks every display refresh)
/// comes too soon after its last one. Skipped, it is asked for again at the next.
#[cfg(windows)]
pub fn too_soon(hwnd: isize) -> bool {
    if !software() {
        return false;
    }
    LAST.with_borrow_mut(|last| {
        let now = std::time::Instant::now();
        if last.get(&hwnd).is_some_and(|at| now.duration_since(*at) < FRAME) {
            return true;
        }
        last.insert(hwnd, now);
        false
    })
}

/// A window is gone: forget when it was last drawn.
#[cfg(windows)]
pub fn forget(hwnd: isize) {
    LAST.with_borrow_mut(|last| last.remove(&hwnd));
}
