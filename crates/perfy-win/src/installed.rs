//! The installed Perfy product and its setup (211c, DEC-194): the ProductCode of the installed package, read from
//! Windows Installer's registration of its UpgradeCode (`HKLM\SOFTWARE\Classes\Installer\UpgradeCodes\<packed
//! UpgradeCode>`, whose value names are the packed ProductCodes of the related products), without `msi.dll` (the
//! window's import allow-list has no `msi.dll`). Read-only.
//!
//! Windows Installer packs a GUID `{AAAAAAAA-BBBB-CCCC-DDEE-FFGGHHIIJJKK}` as the 32 hexadecimal digits of the first
//! three groups reversed and each following byte with its two digits swapped ([`pack`], [`unpack`]).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_WOW64_64KEY, RegCloseKey, RegEnumValueW,
    RegOpenKeyExW,
};

/// Perfy's UpgradeCode (`installer/perfy.wxs`).
pub const PERFY_UPGRADE_CODE: &str = "{C369DA8C-23C8-403C-84DD-C049264E65D2}";

/// Most related products read (one is expected; a second is an interrupted upgrade).
const MAX_PRODUCTS: u32 = 8;

/// Whether `text` is a braced GUID of upper-case hexadecimal digits, as Windows Installer writes a ProductCode.
pub fn is_product_code(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 38
        && b.first() == Some(&b'{')
        && b.last() == Some(&b'}')
        && b.iter().enumerate().all(|(i, c)| match i {
            0 | 37 => true,
            9 | 14 | 19 | 24 => *c == b'-',
            _ => c.is_ascii_digit() || (b'A'..=b'F').contains(c),
        })
}

/// The 32 digits of a braced GUID in Windows Installer's packed order; `None` for anything else.
pub fn pack(guid: &str) -> Option<String> {
    if !is_product_code(&guid.to_ascii_uppercase()) {
        return None;
    }
    let digits: Vec<char> = guid
        .to_ascii_uppercase()
        .chars()
        .filter(char::is_ascii_hexdigit)
        .collect();
    if digits.len() != 32 {
        return None;
    }
    let mut out = String::with_capacity(32);
    for (start, len) in [(0usize, 8usize), (8, 4), (12, 4)] {
        out.extend(digits.get(start..start.checked_add(len)?)?.iter().rev());
    }
    for pair in digits.get(16..32)?.chunks(2) {
        out.push(*pair.get(1)?);
        out.push(*pair.first()?);
    }
    Some(out)
}

/// The braced GUID of 32 packed digits ([`pack`] reversed); `None` for anything else.
pub fn unpack(packed: &str) -> Option<String> {
    let digits: Vec<char> = packed.to_ascii_uppercase().chars().collect();
    if digits.len() != 32 || !digits.iter().all(char::is_ascii_hexdigit) {
        return None;
    }
    let group = |start: usize, len: usize| -> Option<String> {
        Some(
            digits
                .get(start..start.checked_add(len)?)?
                .iter()
                .rev()
                .collect(),
        )
    };
    let mut tail = String::with_capacity(16);
    for pair in digits.get(16..32)?.chunks(2) {
        tail.push(*pair.get(1)?);
        tail.push(*pair.first()?);
    }
    Some(format!(
        "{{{}-{}-{}-{}-{}}}",
        group(0, 8)?,
        group(8, 4)?,
        group(12, 4)?,
        tail.get(0..4)?,
        tail.get(4..16)?
    ))
}

struct KeyGuard(HKEY);

impl Drop for KeyGuard {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by RegOpenKeyExW and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// The ProductCodes registered for `upgrade_code` (a braced GUID), at most [`MAX_PRODUCTS`]; empty when none is
/// installed. Value names that are not packed GUIDs are skipped.
pub fn products_of(upgrade_code: &str) -> Result<Vec<String>> {
    let packed = pack(upgrade_code).ok_or(Error::Unsupported {
        api: "RegOpenKeyExW",
        what: "an UpgradeCode that is not a braced GUID",
    })?;
    let path = wide_z(&format!(
        r"SOFTWARE\Classes\Installer\UpgradeCodes\{packed}"
    ));
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `path` is NUL-terminated and outlives the call; `key` is a valid out pointer.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if status != ERROR_SUCCESS {
        return Err(Error::win32("RegOpenKeyExW", status));
    }
    let key = KeyGuard(key);
    let mut out = Vec::new();
    for index in 0..MAX_PRODUCTS {
        let mut name = [0u16; 64];
        let mut len = name.len() as u32;
        // SAFETY: `name` holds `len` units; the type, data and data size pointers are null (not asked for).
        let status = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != ERROR_SUCCESS {
            return Err(Error::win32("RegEnumValueW", status));
        }
        let text = String::from_utf16_lossy(name.get(..len as usize).unwrap_or_default());
        if let Some(code) = unpack(&text) {
            out.push(code);
        }
    }
    Ok(out)
}

/// The ProductCode of the installed Perfy: the one product registered for [`PERFY_UPGRADE_CODE`]; `None` when
/// Perfy is not installed by its package.
pub fn perfy_product_code() -> Result<Option<String>> {
    Ok(products_of(PERFY_UPGRADE_CODE)?.into_iter().next())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The packed form Windows Installer writes for Perfy's UpgradeCode (the order of MsiEnumRelatedProducts'
    /// registry key), and back.
    #[test]
    fn perfy_upgrade_code_packs_as_windows_installer_writes_it() {
        assert_eq!(
            pack(PERFY_UPGRADE_CODE).as_deref(),
            Some("C8AD963C8C32C30448DD0C9462E4562D")
        );
        assert_eq!(
            unpack("C8AD963C8C32C30448DD0C9462E4562D").as_deref(),
            Some(PERFY_UPGRADE_CODE)
        );
    }

    #[test]
    fn only_braced_guids_and_32_digits_are_read() {
        for bad in [
            "",
            "{C369DA8C-23C8-403C-84DD-C049264E65D}",
            "C369DA8C-23C8-403C-84DD-C049264E65D2",
            "{G369DA8C-23C8-403C-84DD-C049264E65D2}",
        ] {
            assert_eq!(pack(bad), None, "{bad}");
        }
        for bad in [
            "",
            "C8AD963C8C32C30448DD0C9462E4562",
            "Z8AD963C8C32C30448DD0C9462E4562D",
        ] {
            assert_eq!(unpack(bad), None, "{bad}");
        }
        assert!(is_product_code("{11111111-2222-4333-8444-555555555555}"));
        assert!(!is_product_code(
            "{11111111-2222-4333-8444-555555555555} /qn"
        ));
        assert!(!is_product_code("{11111111-2222-4333-8444-55555555555g}"));
    }

    /// An UpgradeCode no product registers reads as no product (the key does not exist), without an error.
    #[test]
    fn os_an_unregistered_upgrade_code_has_no_product() {
        assert_eq!(
            products_of("{00000000-0000-4000-8000-000000000211}").unwrap(),
            Vec::<String>::new()
        );
    }
}
