//! Embeds `app.manifest` and the application icon (`assets/icon/perfy.res`, built by `cargo xtask icon`, M5.9)
//! into the `perfy-agent` executable through the MSVC linker.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=../../assets/icon/perfy.res");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
        let dir = std::path::Path::new(&dir);
        let manifest = dir.join("app.manifest");
        // DEC-186, the hybrid CRT: the VC runtime is linked in (`+crt-static`, .cargo/config.toml) and the Universal
        // CRT comes from Windows (ucrtbase.dll through its API sets), which ships and services it on every Windows 11.
        for arg in ["/NODEFAULTLIB:libucrt.lib", "/DEFAULTLIB:ucrt.lib"] {
            println!("cargo:rustc-link-arg-bins={arg}");
        }
        println!("cargo:rustc-link-arg-bin=perfy-agent=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=perfy-agent=/MANIFESTINPUT:{}",
            manifest.display()
        );
        // A .res input is converted by the linker (CVTRES): RT_ICON 1-8 and RT_GROUP_ICON 1.
        let icon = dir.join("../../assets/icon/perfy.res");
        println!("cargo:rustc-link-arg-bin=perfy-agent={}", icon.display());
    }
}
