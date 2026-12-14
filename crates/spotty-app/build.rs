//! Puts Spotty's icon and version information into the Windows executable.
//! Explorer, the taskbar and gpui's windows (resource 1) find the icon there;
//! Properties → Details and code signing read the product name and version.
//! macOS takes both from the app bundle instead, so there is nothing to do there.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=assets/spotty.rc");
    println!("cargo:rerun-if-changed=assets/spotty.ico");
    // The target's OS, not the host's: this script runs on the build machine.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // The resource script is written out with the crate's version filled in,
    // so the exe always carries the version Cargo builds it as.
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut parts: Vec<u16> = version.split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    parts.resize(4, 0);
    let numeric = parts.iter().map(u16::to_string).collect::<Vec<_>>().join(",");

    let template = std::fs::read_to_string("assets/spotty.rc").unwrap();
    let rc = template.replace("@VERSION_NUMERIC@", &numeric).replace("@VERSION@", &version);

    // The icon goes beside it, where rc.exe looks for it: an absolute path
    // could hold characters rc.exe cannot read.
    let out_dir = std::env::var("OUT_DIR").unwrap();
    std::fs::copy("assets/spotty.ico", Path::new(&out_dir).join("spotty.ico")).unwrap();
    let out = Path::new(&out_dir).join("spotty.rc");
    std::fs::write(&out, rc).unwrap();
    embed_resource::compile(&out, embed_resource::NONE).manifest_optional().unwrap();
}
