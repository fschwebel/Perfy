//! The Ryzen Master Monitoring SDK allow-list of the production helper (security-architecture.md §3 and §4,
//! gate item SG3b-06): the driver service and its image, `Device.dll` and `Platform.dll` (SHA-256 and version)
//! and their signer. The values are those the user pinned for M0b.5 in the committed step scripts
//! (`scripts/admin/steps/rm-probe.ps1`, checked against the installed files by
//! `scripts/dev/check-rm-probe-pins.ps1`) and recorded in docs/hardware/capabilities.md §5; the test
//! `the_pins_are_the_audited_step_script_pins` keeps the two in step. Changing a value is a change of the
//! allow-list: it needs a diff review before the broker runs as a service (security-architecture.md §12).
//!
//! The SDK folder is not pinned here: it comes from the admin-only setting `RmsdkDir` (`RMSDK_DIR` of the
//! installer), never from an environment variable.
//!
//! [`PAWNIO`] (M9.1, security-architecture.md §6, gate item SG5-05): the PawnIO 2.2.0 installation the user made
//! (the driver service `PawnIO` and its image, `PawnIOLib.dll` with its version and signer) and the three official
//! signed modules of release 0.2.11 that the PawnIO helper loads. Hash pins are mandatory for vendor code run as
//! SYSTEM (DEC-101). The module pins equal `xtask/src/pawnio.rs` (test `the_broker_holds_the_same_module_pins`
//! there), which fetches and checks the release outside the repository; the installation values were read
//! read-only on 2026-10-05 (docs/security/dependencies.md §11.2). The PawnIO folder comes from the admin-only
//! setting `PawnioDir` (`PAWNIO_DIR`), never from an environment variable.

/// The only SDK folder the broker service takes from its settings (`RmsdkDir`): the `bin` folder of the
/// allow-listed build. The installer accepts only this value for `RMSDK_DIR` (`setup::plan::RMSDK_DIR`; the test
/// `the_pinned_folders_are_the_installer_ones` keeps the two equal, BC-72); the broker checks it again (SG5-F15,
/// BC-70).
pub const RMSDK_DIR: &str = r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin";

/// The only PawnIO folder the broker service takes from its settings (`PawnioDir`): where the user installed
/// PawnIO 2.2.0 (docs/security/dependencies.md §11.2; `setup::plan::PAWNIO_DIR`, SG5-F15).
pub const PAWNIO_DIR: &str = r"C:\Program Files\PawnIO";

/// The pinned values of one allow-listed SDK build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RmsdkPins {
    /// The SDK's driver service (must exist and be RUNNING; Perfy never starts it).
    pub driver_service: &'static str,
    /// SHA-256 of the driver service's image.
    pub driver_sha256: [u8; 32],
    pub device_sha256: [u8; 32],
    pub device_version: [u16; 4],
    pub platform_sha256: [u8; 32],
    pub platform_version: [u16; 4],
    /// The leaf signer of both DLLs (embedded signatures).
    pub signer: &'static str,
}

/// A hexadecimal digit's value; anything else stops the build (the table is evaluated at compile time).
// Only called from the `const` tables below: a panic here is a compile error, never a run-time one.
#[allow(clippy::panic)]
const fn digit(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("not a hexadecimal digit"),
    }
}

/// 64 hexadecimal digits as 32 bytes, at compile time.
const fn sha256(text: &str) -> [u8; 32] {
    let b = text.as_bytes();
    assert!(b.len() == 64, "a SHA-256 has 64 hexadecimal digits");
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = digit(b[2 * i]) * 16 + digit(b[2 * i + 1]);
        i += 1;
    }
    out
}

/// Ryzen Master Monitoring SDK 3.1.1.5478 with the driver service `AMDRyzenMasterDriverV32`.
pub const RMSDK: RmsdkPins = RmsdkPins {
    driver_service: "AMDRyzenMasterDriverV32",
    driver_sha256: sha256("2580552296BFDF750DF74E5FCD7AC6FF50286D5F076AFD03436B5F2345A51070"),
    device_sha256: sha256("8DB02788D268AAEC250B332BF343AF49CF6562AC101F1FC2F170F0BBB81BB497"),
    device_version: [3, 1, 1, 5478],
    platform_sha256: sha256("38FB8D5D2A815DD0AD7903E5CF5C016C992F0A3BF9E2BE718B972D6BF4669C88"),
    platform_version: [3, 1, 1, 5478],
    signer: "Advanced Micro Devices",
};

impl RmsdkPins {
    /// The loader allow-list entries of `Device.dll` and `Platform.dll` in `sdk_dir` (the SDK's `bin`
    /// folder), in load order: dependencies first.
    pub fn sdk_files(&self, sdk_dir: &str) -> [(String, perfy_win::vendor::Expected<'static>); 2] {
        let entry = |name: &str, sha256: [u8; 32], version: [u16; 4]| {
            (
                format!("{sdk_dir}\\{name}"),
                perfy_win::vendor::Expected {
                    sha256,
                    version: perfy_win::pe::FileVersion(version),
                    signature: perfy_win::trust::SignatureKind::Embedded,
                    signer: self.signer,
                },
            )
        };
        [
            entry("Device.dll", self.device_sha256, self.device_version),
            entry("Platform.dll", self.platform_sha256, self.platform_version),
        ]
    }
}

/// A PawnIO module the helper uses (one module per PawnIO handle).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Module {
    /// `LpcIO`: the Super I/O (Nuvoton NCT6687D-R) through its configuration and monitor ports.
    LpcIo,
    /// `AMDFamily17`: SMN reads (families 17h to 1Ah) for Tctl and the per-CCD temperatures.
    AmdFamily17,
    /// `SmbusPIIX4`: the AMD FCH SMBus controller, for the DDR5 SPD5118 temperature sensors.
    SmbusPiix4,
    /// `IntelMSR`: read-only MSR reads on Intel CPUs (`ioctl_read_msr` of seven addresses, cpu-support.md §4.2).
    /// Not pinned yet: the pin is taken from the official release file at the CP.2 gate, so until then the helper
    /// never loads it (`Unavailable{NotPinned}`, §4.4).
    IntelMsr,
}

impl Module {
    #[cfg(test)]
    pub const ALL: [Module; 4] = [
        Module::LpcIo,
        Module::AmdFamily17,
        Module::SmbusPiix4,
        Module::IntelMsr,
    ];

    /// The bus whose mutex the module's calls and its load and close need; `None` for IntelMSR (no mutex).
    pub fn bus(self) -> Option<super::pawnio_calls::Bus> {
        use super::pawnio_calls::Bus;
        match self {
            Module::LpcIo => Some(Bus::Isa),
            Module::AmdFamily17 => Some(Bus::Pci),
            Module::SmbusPiix4 => Some(Bus::Smbus),
            Module::IntelMsr => None,
        }
    }

    /// Whether the module serves a CPU of `vendor` (the CPUID vendor string): AMDFamily17 and SmbusPIIX4 (the AMD
    /// FCH's SMBus controller) only on `AuthenticAMD` (Hygon is not admitted, cpu-support.md §4.2; N3B-F03), IntelMSR
    /// only on `GenuineIntel`; LpcIO (the board's Super I/O) on any vendor. The helper waits for no bus mutex of the
    /// others, and loads a module only for a bus it uses on its CPU (`pawnio_helper::Devices::served`, which also
    /// requires families 17h-1Ah for AMDFamily17's SMN; N4-BRK-02).
    pub fn serves(self, vendor: &str) -> bool {
        match self {
            Module::AmdFamily17 | Module::SmbusPiix4 => vendor == "AuthenticAMD",
            Module::IntelMsr => vendor == "GenuineIntel",
            Module::LpcIo => true,
        }
    }
}

/// The pin of one module file: an official signed release file, bound by size and SHA-256 (the driver checks
/// PawnIO's own signature of the blob; Perfy never builds or changes a module).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModulePin {
    pub module: Module,
    /// The release file name, also the installed name.
    pub file: &'static str,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// The pinned values of the PawnIO installation and its modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PawnioPins {
    /// The driver service (must exist and be RUNNING; Perfy never starts or installs it).
    pub driver_service: &'static str,
    /// SHA-256 of the driver image (`PawnIO.sys` 2.2.0, catalog-signed by Microsoft Windows Hardware
    /// Compatibility Publisher, in the driver store).
    pub driver_sha256: [u8; 32],
    /// `PawnIOLib.dll` 2.2.0.0.
    pub lib_sha256: [u8; 32],
    pub lib_version: [u16; 4],
    /// The leaf signer of `PawnIOLib.dll` (embedded signature; its simple display name, the certificate CN).
    pub signer: &'static str,
    /// The module release (`namazso/PawnIO.Modules` tag).
    pub modules_release: &'static str,
    pub modules: [ModulePin; 3],
}

/// PawnIO 2.2.0 with the modules of release 0.2.11.
pub const PAWNIO: PawnioPins = PawnioPins {
    driver_service: "PawnIO",
    driver_sha256: sha256("FCA6E7D58B0CF38DBB913A2B9E532F48629145D395F454B16A9F58E97B8D3940"),
    lib_sha256: sha256("D71F62627D66983BB9F5B1C269F27BCD8C1B8A46E794377A6330F84C198F4443"),
    lib_version: [2, 2, 0, 0],
    signer: "namazso.eu",
    modules_release: "0.2.11",
    modules: [
        ModulePin {
            module: Module::LpcIo,
            file: "LpcIO.bin",
            size: 18_076,
            sha256: sha256("b3896a1cab0d808fca31fe2ebcae045d59dac690da87b17c858bb8da357eb45e"),
        },
        ModulePin {
            module: Module::AmdFamily17,
            file: "AMDFamily17.bin",
            size: 10_652,
            sha256: sha256("dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91"),
        },
        ModulePin {
            module: Module::SmbusPiix4,
            file: "SmbusPIIX4.bin",
            size: 42_404,
            sha256: sha256("91f9b4b1c39e3d399ce48477a89d8f6bd3e58a2241064a4daec3a1513dff56e5"),
        },
    ],
};

impl PawnioPins {
    /// The loader allow-list entry of `PawnIOLib.dll` in the PawnIO folder `dir`.
    pub fn lib(&self, dir: &str) -> (String, perfy_win::vendor::Expected<'static>) {
        (
            format!("{dir}\\PawnIOLib.dll"),
            perfy_win::vendor::Expected {
                sha256: self.lib_sha256,
                version: perfy_win::pe::FileVersion(self.lib_version),
                signature: perfy_win::trust::SignatureKind::Embedded,
                signer: self.signer,
            },
        )
    }

    /// The pin of `module`; `None` for a module without one (IntelMSR until its pin is taken at the gate).
    #[cfg(test)]
    pub fn module(&self, module: Module) -> Option<&ModulePin> {
        self.modules.iter().find(|p| p.module == module)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SG5-F15, BC-72: the folders the broker accepts from its settings are the ones the installer accepts.
    #[test]
    fn the_pinned_folders_are_the_installer_ones() {
        let plan = include_str!("../setup/plan.rs");
        assert!(plan.contains(&format!(r#"pub const RMSDK_DIR: &str = r"{RMSDK_DIR}";"#)));
        assert!(plan.contains(&format!(r#"pub const PAWNIO_DIR: &str = r"{PAWNIO_DIR}";"#)));
    }

    #[test]
    fn each_module_has_its_own_pin() {
        for m in [Module::LpcIo, Module::AmdFamily17, Module::SmbusPiix4] {
            assert_eq!(PAWNIO.module(m).map(|p| p.module), Some(m));
        }
        let (path, lib) = PAWNIO.lib(r"C:\Program Files\PawnIO");
        assert_eq!(path, r"C:\Program Files\PawnIO\PawnIOLib.dll");
        assert_eq!(lib.signature, perfy_win::trust::SignatureKind::Embedded);
        assert_eq!(lib.version, perfy_win::pe::FileVersion([2, 2, 0, 0]));
    }

    /// cpu-support.md §4.4: IntelMSR has no pin until the gate takes it from the official release file, so the
    /// helper loads it nowhere (`Unavailable{NotPinned}`); its calls take no bus mutex, and each module serves only
    /// its vendor.
    #[test]
    fn intel_msr_is_not_pinned_and_serves_intel_only() {
        assert_eq!(PAWNIO.module(Module::IntelMsr), None);
        assert!(PAWNIO.modules.iter().all(|p| p.module != Module::IntelMsr));
        assert_eq!(Module::IntelMsr.bus(), None);
        for m in Module::ALL {
            assert_eq!(
                m.bus().map(super::super::pawnio_calls::Bus::module),
                m.bus().map(|_| m)
            );
        }
        assert!(Module::IntelMsr.serves("GenuineIntel"));
        assert!(!Module::IntelMsr.serves("AuthenticAMD"));
        assert!(Module::AmdFamily17.serves("AuthenticAMD"));
        assert!(!Module::AmdFamily17.serves("GenuineIntel"));
        assert!(!Module::AmdFamily17.serves("HygonGenuine"));
        assert!(Module::LpcIo.serves("GenuineIntel") && Module::SmbusPiix4.serves("AuthenticAMD"));
        // N3B-F03: the AMD FCH SMBus module is for AMD CPUs only.
        assert!(!Module::SmbusPiix4.serves("GenuineIntel"));
        assert!(!Module::SmbusPiix4.serves("HygonGenuine"));
    }

    /// CP2-08A: the window's hardware support card, which cannot link the broker, learns from
    /// `perfy_model::board::intel_msr::MODULE_PINNED` whether the broker has a pin for IntelMSR; a pin added without
    /// the constant, or the constant set without a pin, fails here.
    #[test]
    fn the_window_knows_whether_intel_msr_is_pinned() {
        let pinned = PAWNIO.module(Module::IntelMsr).is_some();
        assert_eq!(perfy_model::board::intel_msr::MODULE_PINNED, pinned);
    }

    /// M9.1 on this machine (read-only; nothing of PawnIO is loaded or opened): the installed `PawnIOLib.dll`
    /// passes the loader's steps 1 to 5 against the pins (held handle, one link, admin-only file and folders,
    /// SHA-256, version, embedded signature with the pinned signer), and the driver pre-flight passes (service
    /// `PawnIO` RUNNING, its image held, admin-only, with the pinned SHA-256).
    #[test]
    fn hw_the_installed_pawnio_matches_the_pins() {
        let (path, lib) = PAWNIO.lib(r"C:\Program Files\PawnIO");
        let held = perfy_win::vendor::verify(&path, &lib);
        assert!(held.is_ok(), "{path}: {:?}", held.err());
        assert_eq!(
            crate::broker::host::driver_preflight(PAWNIO.driver_service, &PAWNIO.driver_sha256),
            Ok(())
        );
    }

    /// The value of `Name = '<value>'` in the `$Pins` block of a step script.
    fn pin(script: &str, name: &str) -> String {
        script
            .lines()
            .map(str::trim)
            .find_map(|l| {
                let (key, value) = l.split_once('=')?;
                (key.trim() == name).then(|| value.trim().trim_matches('\'').to_owned())
            })
            .unwrap_or_else(|| panic!("{name} is not in the pin block"))
    }

    /// SG3b-06: the compiled allow-list is the one the user pinned and `check-rm-probe-pins.ps1` checked
    /// against the installed SDK (the M0b.5 step scripts).
    #[test]
    fn the_pins_are_the_audited_step_script_pins() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/admin/steps/rm-probe.ps1");
        let script = std::fs::read_to_string(path).unwrap();
        let hex = |b: &[u8; 32]| perfy_win::sha256::hex(b).to_ascii_uppercase();
        let ver = |v: &[u16; 4]| format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]);
        assert_eq!(pin(&script, "DriverService"), RMSDK.driver_service);
        assert_eq!(pin(&script, "DriverSha256"), hex(&RMSDK.driver_sha256));
        assert_eq!(pin(&script, "DeviceSha256"), hex(&RMSDK.device_sha256));
        assert_eq!(pin(&script, "DeviceVersion"), ver(&RMSDK.device_version));
        assert_eq!(pin(&script, "PlatformSha256"), hex(&RMSDK.platform_sha256));
        assert_eq!(
            pin(&script, "PlatformVersion"),
            ver(&RMSDK.platform_version)
        );
        assert_eq!(pin(&script, "Signer"), RMSDK.signer);
    }

    #[test]
    fn the_sdk_files_are_device_then_platform_with_embedded_signatures() {
        let [(device, d), (platform, p)] = RMSDK.sdk_files(r"C:\SDK\bin");
        assert_eq!(device, r"C:\SDK\bin\Device.dll");
        assert_eq!(platform, r"C:\SDK\bin\Platform.dll");
        assert_eq!(d.sha256[0], 0x8D);
        assert_eq!(p.version, perfy_win::pe::FileVersion([3, 1, 1, 5478]));
        assert_eq!(d.signature, perfy_win::trust::SignatureKind::Embedded);
        assert_eq!(p.signer, "Advanced Micro Devices");
    }
}
