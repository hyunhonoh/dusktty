//! Whether windows are drawn without a graphics card: a cloud PC or a VM has none, and
//! Windows then draws with its software renderer on the CPU. Every frame redraws the
//! whole window there, so a pane flooded with output (an agent, a multiplexer) is
//! drawn less often.

/// True when the first graphics adapter (the one GPUI draws with) is software.
pub fn software() -> bool {
    use std::sync::OnceLock;
    static SOFTWARE: OnceLock<bool> = OnceLock::new();
    *SOFTWARE.get_or_init(|| {
        let software = find();
        if software {
            crate::log::log!("no graphics card: drawing on the CPU, so busy panes are drawn less often");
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
