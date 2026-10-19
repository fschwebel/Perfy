//! The pinned PresentMon console executable (M8.1, DEC-95; docs/security/dependencies.md section 11.1).
//!
//! The installer puts [`FILE_NAME`] into the install folder with the FrameTiming feature; the collector starts
//! it only after the vendor checks of security-architecture.md section 3 passed on a held handle: the path,
//! one link, admin-only file and ancestors, this SHA-256, no version resource (the release has none, so the
//! release is bound to the file by the hash alone), and an embedded Authenticode signature whose leaf signer is
//! [`SIGNER`]. `cargo xtask msi` refuses to package any other file, and xtask's own copy of the pin
//! (`xtask/src/presentmon.rs`) is checked against this one by a test.

/// The PresentMon release (GitHub `GameTechDev/PresentMon`, tag `v2.5.1`).
pub const RELEASE: &str = "2.5.1";
/// File name of the executable in the install folder (the release asset's name).
pub const FILE_NAME: &str = "PresentMon-2.5.1-x64.exe";
/// SHA-256 of the executable, lower-case hex.
pub const SHA256_HEX: &str = "9bec3083069f58f911e6a512f4806db51a27bd096103087bc1d05ef54c80a191";
/// [`SHA256_HEX`] as bytes.
pub const SHA256: [u8; 32] = decode(SHA256_HEX);
/// The leaf signer's simple display name.
pub const SIGNER: &str = "Intel Corporation";

/// Decodes 64 lower-case hex digits at compile time (a malformed pin fails the build).
// DEC-136: evaluated at compile time only (`SHA256` is a const), so the panic is a build error, never a runtime one.
#[allow(clippy::panic)]
const fn decode(hex: &str) -> [u8; 32] {
    const fn nibble(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("the pin is not lower-case hex"),
        }
    }
    let b = hex.as_bytes();
    assert!(b.len() == 64, "the pin is not 64 hex digits");
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = (nibble(b[2 * i]) << 4) | nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pin_decodes_to_the_hex_digest() {
        let back: String = SHA256.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(back, SHA256_HEX);
        assert!(FILE_NAME.contains(RELEASE));
    }
}
