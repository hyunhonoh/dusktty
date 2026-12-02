// Gives dusktty.exe its icon. GPUI loads icon resource 1 for the window and the taskbar.
// Only on a Windows host, where the SDK's rc.exe is; cross checks from the Mac skip it.
//
// A Windows build also carries the WSL relay (`wsl-relay/`) when it has been built
// into `wsl-relay/dist/dusktty-wsl-x86_64` and `-aarch64` (`scripts/wsl-relay.sh`, or
// the Windows workflow); without them WSL panes go through ConPTY, unless
// DUSKTTY_WSL_RELAY=required (the workflow) makes that an error.
fn main() {
    println!("cargo:rerun-if-changed=assets/dusktty.ico");
    println!("cargo::rustc-check-cfg=cfg(wsl_relay)");
    println!("cargo:rerun-if-env-changed=DUSKTTY_WSL_RELAY");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if windows {
        let relays = ["x86_64", "aarch64"].map(|arch| format!("wsl-relay/dist/dusktty-wsl-{arch}"));
        for relay in &relays {
            println!("cargo:rerun-if-changed={relay}");
        }
        if relays.iter().all(|r| std::path::Path::new(r).is_file()) {
            println!("cargo:rustc-cfg=wsl_relay");
        } else if std::env::var("DUSKTTY_WSL_RELAY").as_deref() == Ok("required") {
            panic!("no WSL relay in wsl-relay/dist: run scripts/wsl-relay.sh first");
        } else {
            println!("cargo:warning=no WSL relay in wsl-relay/dist: WSL panes will go through ConPTY");
        }
    }
    if cfg!(windows) && windows {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("assets/dusktty.ico", "1");
        res.compile().expect("compiling the Windows resources");
    }
}
