//! Embeds `app.manifest` into the `perfy-collector` executable through the MSVC linker.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
        let manifest = std::path::Path::new(&dir).join("app.manifest");
        println!("cargo:rustc-link-arg-bin=perfy-collector=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bin=perfy-collector=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
