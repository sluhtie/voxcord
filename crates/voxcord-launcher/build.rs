//! Builds the macOS settings dylib (`native/macos/voxcord_settings.m`) at compile time, so the
//! launcher ships it inside its own binary. End users then need no Xcode / Command Line Tools:
//! only the build machine (developer Mac or CI runner) runs clang.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let src = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../native/macos/voxcord_settings.m");
    println!("cargo:rerun-if-changed={}", src.display());

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }

    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("libvoxcord_settings.dylib");
    let status = Command::new("clang")
        .args([
            "-arch",
            "arm64",
            "-shared",
            "-O2",
            "-fobjc-arc",
            // Deploy back to 12.0 so CGWindowListCreateImage (used for permission-free own-window
            // modal auto-detection) stays source-available: it is merely deprecated below 15.0,
            // but obsoleted (a hard compile error) at newer deployment targets.
            "-mmacosx-version-min=12.0",
            "-framework",
            "Cocoa",
            "-framework",
            "CoreGraphics",
            "-framework",
            "WebKit",
            "-install_name",
            "@loader_path/libvoxcord_settings.dylib",
            "-o",
        ])
        .arg(&out)
        .arg(&src)
        .status()
        .expect("failed to run clang for native/macos/voxcord_settings.m (install Xcode Command Line Tools)");
    assert!(
        status.success(),
        "clang failed to compile native/macos/voxcord_settings.m ({status})"
    );
}
