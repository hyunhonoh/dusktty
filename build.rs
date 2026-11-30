// Gives dusktty.exe its icon. GPUI loads icon resource 1 for the window and the taskbar.
// Only on a Windows host, where the SDK's rc.exe is; cross checks from the Mac skip it.
fn main() {
    println!("cargo:rerun-if-changed=assets/dusktty.ico");
    if cfg!(windows) && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("assets/dusktty.ico", "1");
        res.compile().expect("compiling the Windows resources");
    }
}
