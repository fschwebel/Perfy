//! Embeds `app.manifest` into the `perfy-collector` executable through the MSVC linker.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
        let manifest = std::path::Path::new(&dir).join("app.manifest");
        // DEC-186, the hybrid CRT: the VC runtime is linked in (`+crt-static`, .cargo/config.toml) and the Universal
        // CRT comes from Windows (ucrtbase.dll through its API sets), which ships and services it on every Windows 11.
        for arg in ["/NODEFAULTLIB:libucrt.lib", "/DEFAULTLIB:ucrt.lib"] {
            println!("cargo:rustc-link-arg-bins={arg}");
        }
        println!("cargo:rustc-link-arg-bin=perfy-collector=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=perfy-collector=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
