//! Embeds `app.manifest` into the `perfy-broker` executable through the MSVC linker and, with feature
//! `rmsdk`, compiles the first-party Ryzen Master shim (`shim/`) against the SDK headers of the
//! user-installed public Ryzen Master Monitoring SDK.
//!
//! The SDK folder comes only from `PERFY_RMSDK_DIR`, a development build input that is never read at run
//! time; `AMDRMSDKPATH` (a board vendor utility's copy of the full SDK, another header flavour) is never read.
//! A missing folder or header with the feature on is a build error. No SDK library is linked: the helper loads the verified
//! DLLs itself (perfy_win::vendor) and hands the shim the address of `GetPlatform`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // The custom-action DLL links the whole C runtime statically, the UCRT included (architecture.md §7.4,
        // threat model TM-54): it runs as SYSTEM in the installer's custom-action server and must not resolve
        // VCRUNTIME140.dll or the UCRT through any search path. `+crt-static` (DEC-186) already names the static
        // libraries; these arguments keep the DLL fully static should that flag ever change.
        for arg in [
            "/NODEFAULTLIB:msvcrt.lib",
            "/NODEFAULTLIB:vcruntime.lib",
            "/NODEFAULTLIB:ucrt.lib",
            "/DEFAULTLIB:libcmt.lib",
            "/DEFAULTLIB:libvcruntime.lib",
            "/DEFAULTLIB:libucrt.lib",
        ] {
            println!("cargo:rustc-link-arg-cdylib={arg}");
        }
        // DEC-186, the hybrid CRT: the VC runtime is linked in (`+crt-static`, .cargo/config.toml) and the Universal
        // CRT comes from Windows (ucrtbase.dll through its API sets), which ships and services it on every Windows 11.
        for arg in ["/NODEFAULTLIB:libucrt.lib", "/DEFAULTLIB:ucrt.lib"] {
            println!("cargo:rustc-link-arg-bins={arg}");
        }
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
        let manifest = std::path::Path::new(&dir).join("app.manifest");
        for bin in ["perfy-broker", "rm_probe"] {
            println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg-bin={bin}=/MANIFESTINPUT:{}",
                manifest.display()
            );
        }
    }
    #[cfg(feature = "rmsdk")]
    rmsdk::compile_shim();
}

#[cfg(feature = "rmsdk")]
mod rmsdk {
    use std::path::{Path, PathBuf};

    /// The SDK headers the shim includes (directly or through each other).
    const HEADERS: [&str; 5] = [
        "IPlatform.h",
        "IDeviceManager.h",
        "IDevice.h",
        "ICPUEx.h",
        "DeviceType.h",
    ];

    /// First-party shim sources.
    const SOURCES: [&str; 3] = ["shim/rm_shim.h", "shim/rm_shim.cpp", "shim/rm_fake.cpp"];

    fn sdk_include() -> PathBuf {
        println!("cargo:rerun-if-env-changed=PERFY_RMSDK_DIR");
        let Some(dir) = std::env::var_os("PERFY_RMSDK_DIR") else {
            panic!(
                "feature `rmsdk` needs PERFY_RMSDK_DIR: the folder of the public Ryzen Master \
                 Monitoring SDK 3.1.1.5478 (the one holding include\\IPlatform.h)"
            );
        };
        let include = Path::new(&dir).join("include");
        for header in HEADERS {
            let path = include.join(header);
            assert!(
                path.is_file(),
                "PERFY_RMSDK_DIR has no include\\{header}; is it the public Monitoring SDK folder?"
            );
            println!("cargo:rerun-if-changed={}", path.display());
        }
        include
    }

    /// The compiler settings shared by the shim and its test double.
    fn build(include: &Path) -> cc::Build {
        let mut external = std::ffi::OsString::from("/external:I");
        external.push(include.as_os_str());
        let mut b = cc::Build::new();
        b.cpp(true)
            .std("c++17")
            // DEC-186: /MT, as the Rust code (`+crt-static`); the executables take the UCRT from Windows.
            .static_crt(true)
            .include("shim")
            // SDK headers as external headers: their warnings are not ours to fix.
            .flag(&external)
            .flag("/external:W0")
            .flag("/EHsc")
            .flag("/guard:cf")
            .flag("/permissive-")
            .flag("/utf-8")
            .warnings(true)
            .warnings_into_errors(true);
        b
    }

    pub fn compile_shim() {
        let include = sdk_include();
        for source in SOURCES {
            println!("cargo:rerun-if-changed={source}");
        }
        // The production shim: linked into every target of the crate through cc's link directive.
        build(&include)
            .file("shim/rm_shim.cpp")
            .compile("perfy_rm_shim");
        // The test double (SG1-F06): its own library, without a link directive, so that only the
        // `#[link(name = "perfy_rm_fake")]` block of the cfg(test) module in src/rmsdk.rs links it and
        // the broker executable never contains it.
        build(&include)
            .file("shim/rm_fake.cpp")
            .cargo_metadata(false)
            .compile("perfy_rm_fake");
    }
}
