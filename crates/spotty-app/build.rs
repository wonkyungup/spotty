//! Puts Spotty's icon into the Windows executable, where Explorer, the
//! taskbar and gpui's windows (resource 1) all find it. macOS takes its
//! icon from the app bundle instead, so there is nothing to do there.

fn main() {
    println!("cargo:rerun-if-changed=assets/spotty.rc");
    println!("cargo:rerun-if-changed=assets/spotty.ico");
    // The target's OS, not the host's: this script runs on the build machine.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/spotty.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
