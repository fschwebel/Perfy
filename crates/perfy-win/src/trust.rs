//! Authenticode verification of a file through an open handle, offline: `WinVerifyTrust` with
//! `WINTRUST_ACTION_GENERIC_VERIFY_V2`, no UI, no revocation check and cache-only URL retrieval, so it
//! never touches the network (SG1-11). Embedded signatures go through `WINTRUST_FILE_INFO.hFile`,
//! catalog signatures through `CryptCATAdmin*` and `WINTRUST_CATALOG_INFO`; the leaf signer's display
//! name comes from the provider data of the verified state.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{wide_until_nul, wide_z};
use crate::error::{Error, Result};
use crate::sha256::hex;
use std::fmt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Cryptography::Catalog::{
    CATALOG_INFO, CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext,
};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_SHA256_ALGORITHM, CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW,
};
use windows_sys::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE, WTD_DISABLE_MD2_MD4,
    WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
    WTD_UI_NONE, WTD_UICONTEXT_EXECUTE, WTHelperGetProvCertFromChain,
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};

/// Where the signature of a vendor file lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureKind {
    /// Embedded Authenticode signature (Ryzen Master SDK, PawnIOLib, PresentMon).
    Embedded,
    /// Signature through a system catalog (ADLX and ADL in System32).
    Catalog,
}

/// Why a signature was not accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustFailure {
    /// `WinVerifyTrust` returned this status (for example `TRUST_E_NOSIGNATURE` 0x800B0100 or
    /// `TRUST_E_BAD_DIGEST` 0x80096010).
    Untrusted { status: u32 },
    /// No system catalog lists the file's hash.
    NotInCatalog,
    /// The signature verified but no leaf signer name could be read.
    NoSigner,
    /// An API on the way failed.
    Os(Error),
}

impl fmt::Display for TrustFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Untrusted { status } => write!(f, "WinVerifyTrust status 0x{status:08X}"),
            Self::NotInCatalog => write!(f, "no system catalog lists the file"),
            Self::NoSigner => write!(f, "no leaf signer"),
            Self::Os(e) => write!(f, "{e}"),
        }
    }
}

/// Status of a `WinVerifyTrust` call (0 = trusted).
const TRUSTED: i32 = 0;
/// Longest hash `CryptCATAdminCalcHashFromFileHandle2` may return.
const MAX_HASH: u32 = 64;

/// The provider flags of every verification: no revocation check, no network retrieval, no MD2/MD4.
const OFFLINE_FLAGS: u32 =
    WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE | WTD_DISABLE_MD2_MD4;

fn base_data(union_choice: u32) -> WINTRUST_DATA {
    WINTRUST_DATA {
        cbStruct: u32::try_from(size_of::<WINTRUST_DATA>()).unwrap_or(0),
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: union_choice,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: OFFLINE_FLAGS,
        dwUIContext: WTD_UICONTEXT_EXECUTE,
        ..Default::default()
    }
}

/// The leaf signer's simple display name (the certificate CN) of a verified state.
fn signer_name(state: HANDLE) -> Option<String> {
    // SAFETY: `state` is the hWVTStateData of a VERIFY call that has not been closed yet.
    let prov = unsafe { WTHelperProvDataFromStateData(state) };
    if prov.is_null() {
        return None;
    }
    // SAFETY: `prov` is the provider data returned above and stays valid until the state is closed.
    let signer = unsafe { WTHelperGetProvSignerFromChain(prov, 0, 0, 0) };
    if signer.is_null() {
        return None;
    }
    // SAFETY: `signer` is a signer of `prov`, valid until the state is closed; index 0 is the leaf.
    let cert = unsafe { WTHelperGetProvCertFromChain(signer, 0) };
    if cert.is_null() {
        return None;
    }
    // SAFETY: `cert` points to a CRYPT_PROVIDER_CERT owned by the provider data (alive until the state
    // is closed); the structure is plain data and copied out.
    let cert = unsafe { cert.read() };
    if cert.pCert.is_null() {
        return None;
    }
    // SAFETY: size query with a null buffer of length 0; `cert.pCert` is a live certificate context.
    let units = unsafe {
        CertGetNameStringW(
            cert.pCert,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
        )
    };
    if units <= 1 || units > 4096 {
        return None;
    }
    let mut buf = vec![0u16; usize::try_from(units).ok()?];
    // SAFETY: `buf` is writable for `units` UTF-16 units and outlives the call.
    let written = unsafe {
        CertGetNameStringW(
            cert.pCert,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            std::ptr::null(),
            buf.as_mut_ptr(),
            units,
        )
    };
    if written <= 1 {
        return None;
    }
    Some(wide_until_nul(&buf))
}

/// Runs VERIFY on `data`, reads the signer if trusted, and always runs CLOSE.
///
/// `data` must point (through its union) to file or catalog information that stays alive for the call.
fn verify_and_close(data: &mut WINTRUST_DATA) -> std::result::Result<String, TrustFailure> {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    // SAFETY: `action` and `data` are valid for the call; `data.cbStruct` is its size and its union
    // pointer refers to information the caller keeps alive. INVALID_HANDLE_VALUE as the window means
    // "no interactive user".
    let status = unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut action,
            std::ptr::from_mut(data).cast(),
        )
    };
    let result = if status == TRUSTED {
        signer_name(data.hWVTStateData).ok_or(TrustFailure::NoSigner)
    } else {
        Err(TrustFailure::Untrusted {
            status: status.cast_unsigned(),
        })
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: the same structure with the CLOSE action releases the state allocated by VERIFY.
    unsafe {
        WinVerifyTrust(
            INVALID_HANDLE_VALUE,
            &mut action,
            std::ptr::from_mut(data).cast(),
        )
    };
    result
}

fn verify_embedded(
    path_z: &[u16],
    file: BorrowedHandle<'_>,
) -> std::result::Result<String, TrustFailure> {
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: u32::try_from(size_of::<WINTRUST_FILE_INFO>()).unwrap_or(0),
        pcwszFilePath: path_z.as_ptr(),
        hFile: file.as_raw_handle(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = base_data(WTD_CHOICE_FILE);
    data.Anonymous.pFile = &mut info;
    verify_and_close(&mut data)
}

/// A catalog administrator context for SHA-256 catalogs, released on drop.
struct CatAdmin(isize);

impl CatAdmin {
    fn acquire() -> Result<Self> {
        let mut h = 0isize;
        // SAFETY: `h` is a valid out pointer; a null subsystem selects the system catalogs; the
        // algorithm name is a static NUL-terminated string; no strong-sign policy.
        let ok = unsafe {
            CryptCATAdminAcquireContext2(
                &mut h,
                std::ptr::null(),
                BCRYPT_SHA256_ALGORITHM,
                std::ptr::null(),
                0,
            )
        };
        if ok == 0 {
            return Err(Error::last("CryptCATAdminAcquireContext2"));
        }
        Ok(Self(h))
    }
}

impl Drop for CatAdmin {
    fn drop(&mut self) {
        // SAFETY: `self.0` was acquired by CryptCATAdminAcquireContext2 and is released once.
        unsafe { CryptCATAdminReleaseContext(self.0, 0) };
    }
}

/// A catalog context, released through its administrator context on drop.
struct CatInfo<'a> {
    admin: &'a CatAdmin,
    info: isize,
}

impl Drop for CatInfo<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.info` came from CryptCATAdminEnumCatalogFromHash on `self.admin`, which is
        // still alive (borrowed), and is released once.
        unsafe { CryptCATAdminReleaseCatalogContext(self.admin.0, self.info, 0) };
    }
}

fn catalog_hash(admin: &CatAdmin, file: BorrowedHandle<'_>) -> Result<Vec<u8>> {
    let mut size = 0u32;
    // SAFETY: size query: null buffer, `size` is a valid out pointer, `file` is a live handle.
    let ok = unsafe {
        CryptCATAdminCalcHashFromFileHandle2(
            admin.0,
            file.as_raw_handle(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        let e = Error::last("CryptCATAdminCalcHashFromFileHandle2");
        if e.code() != Some((crate::CodeKind::Win32, ERROR_INSUFFICIENT_BUFFER)) {
            return Err(e);
        }
    }
    if size == 0 || size > MAX_HASH {
        return Err(Error::Malformed {
            api: "CryptCATAdminCalcHashFromFileHandle2",
            what: "hash size",
        });
    }
    let mut hash = vec![0u8; usize::try_from(size).unwrap_or(0)];
    // SAFETY: `hash` is writable for `size` bytes; `size` is a valid in/out pointer.
    let ok = unsafe {
        CryptCATAdminCalcHashFromFileHandle2(
            admin.0,
            file.as_raw_handle(),
            &mut size,
            hash.as_mut_ptr(),
            0,
        )
    };
    if ok == 0 {
        return Err(Error::last("CryptCATAdminCalcHashFromFileHandle2"));
    }
    hash.truncate(usize::try_from(size).unwrap_or(0));
    Ok(hash)
}

fn verify_catalog(
    path_z: &[u16],
    file: BorrowedHandle<'_>,
) -> std::result::Result<String, TrustFailure> {
    let admin = CatAdmin::acquire().map_err(TrustFailure::Os)?;
    let mut hash = catalog_hash(&admin, file).map_err(TrustFailure::Os)?;
    let hash_len = u32::try_from(hash.len()).unwrap_or(0);
    // SAFETY: `hash` is readable for `hash_len` bytes; a null previous context starts the search.
    let info = unsafe {
        CryptCATAdminEnumCatalogFromHash(admin.0, hash.as_ptr(), hash_len, 0, std::ptr::null_mut())
    };
    if info == 0 {
        return Err(TrustFailure::NotInCatalog);
    }
    let cat = CatInfo {
        admin: &admin,
        info,
    };
    let mut catalog = CATALOG_INFO {
        cbStruct: u32::try_from(size_of::<CATALOG_INFO>()).unwrap_or(0),
        wszCatalogFile: [0; 260],
    };
    // SAFETY: `cat.info` is a live catalog context; `catalog` is a valid out structure with cbStruct set.
    let ok = unsafe { CryptCATCatalogInfoFromContext(cat.info, &mut catalog, 0) };
    if ok == 0 {
        return Err(TrustFailure::Os(Error::last(
            "CryptCATCatalogInfoFromContext",
        )));
    }
    let tag = wide_z(&hex(&hash));
    let mut info = WINTRUST_CATALOG_INFO {
        cbStruct: u32::try_from(size_of::<WINTRUST_CATALOG_INFO>()).unwrap_or(0),
        dwCatalogVersion: 0,
        pcwszCatalogFilePath: catalog.wszCatalogFile.as_ptr(),
        pcwszMemberTag: tag.as_ptr(),
        pcwszMemberFilePath: path_z.as_ptr(),
        hMemberFile: file.as_raw_handle(),
        pbCalculatedFileHash: hash.as_mut_ptr(),
        cbCalculatedFileHash: hash_len,
        pcCatalogContext: std::ptr::null_mut(),
        hCatAdmin: admin.0,
    };
    let mut data = base_data(WTD_CHOICE_CATALOG);
    data.Anonymous.pCatalog = &mut info;
    let result = verify_and_close(&mut data);
    drop(cat);
    result
}

/// Verifies the signature of the file opened as `file` (whose path is the NUL-terminated `path_z`) and
/// returns the leaf signer's display name. Never touches the network.
pub fn verify(
    path_z: &[u16],
    file: BorrowedHandle<'_>,
    kind: SignatureKind,
) -> std::result::Result<String, TrustFailure> {
    if path_z.last() != Some(&0) {
        return Err(TrustFailure::Os(Error::Malformed {
            api: "WinVerifyTrust",
            what: "path is not NUL-terminated",
        }));
    }
    match kind {
        SignatureKind::Embedded => verify_embedded(path_z, file),
        SignatureKind::Catalog => verify_catalog(path_z, file),
    }
}
