//! Checks the service makes before anything else (architecture.md §3.1, threat model TM-33 and TM-35); a failed
//! check stops the service with an event and a service-specific exit code ([`crate::service::exit`]).
//!
//! - Privileges: the process token holds no privilege other than `SeChangeNotifyPrivilege` (the service's
//!   required-privilege list removes SeImpersonate and SeCreateGlobal, which the SERVICE group would bring). A
//!   token with more means the service configuration is not the installed one: the service refuses to run rather
//!   than drop them, so the misconfiguration is seen.
//! - Image: the running executable is `C:\Program Files\Perfy\perfy-collector.exe`, opened without following
//!   reparse points, with one link, and the file and every ancestor folder are admin-only
//!   (`perfy_win::vendor::HeldFile`, the checks of the vendor loader). There is no override; development uses the
//!   console host.

use perfy_win::privilege::KEPT;
use perfy_win::vendor::HeldFile;
use std::path::Path;

/// The installed folder of the service image (architecture.md §3.1 "Image rule").
pub const INSTALL_DIR: &str = r"C:\Program Files\Perfy";
/// The service image's file name.
pub const IMAGE_NAME: &str = "perfy-collector.exe";

/// `SE_PRIVILEGE_REMOVED` in a privilege's attributes.
const REMOVED: u32 = 0x4;

/// The privileges of a token (name, attributes) other than `SeChangeNotifyPrivilege`, removed ones excluded.
pub fn extra_privileges(privileges: &[(String, u32)]) -> Vec<String> {
    privileges
        .iter()
        .filter(|(name, attributes)| !name.eq_ignore_ascii_case(KEPT) && attributes & REMOVED == 0)
        .map(|(name, _)| name.clone())
        .collect()
}

/// Fails with the extra privileges of `privileges`, if any.
pub fn privileges(privileges: &[(String, u32)]) -> Result<(), String> {
    let extra = extra_privileges(privileges);
    if extra.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the service token holds privileges other than {KEPT}: {}; the service's required-privilege list is \
             not the installed one",
            extra.join(", ")
        ))
    }
}

/// Fails unless `image` is `<install_dir>\<name>` and passes the file and ancestor checks.
pub fn image(image: &Path, install_dir: &str, name: &str) -> Result<(), String> {
    let text = image
        .to_str()
        .ok_or("the image path is not valid Unicode")?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    let expected = format!(r"{install_dir}\{name}");
    if !text.eq_ignore_ascii_case(&expected) {
        return Err(format!(
            "the service runs only as {expected}, not from {text}; use the console host for development"
        ));
    }
    let mut held = HeldFile::open(&expected).map_err(|e| format!("image {expected}: {e}"))?;
    held.check_acl()
        .map_err(|e| format!("image {expected}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(list: &[(&str, u32)]) -> Vec<(String, u32)> {
        list.iter().map(|(n, a)| ((*n).to_owned(), *a)).collect()
    }

    /// TM-33: only SeChangeNotifyPrivilege may be present; a removed privilege does not count.
    #[test]
    fn only_change_notify_passes_the_privilege_check() {
        assert_eq!(privileges(&named(&[(KEPT, 3)])), Ok(()));
        assert_eq!(privileges(&[]), Ok(()));
        assert_eq!(
            privileges(&named(&[(KEPT, 3), ("SeImpersonatePrivilege", 4)])),
            Ok(())
        );
        let e = privileges(&named(&[
            (KEPT, 3),
            ("SeImpersonatePrivilege", 3),
            ("SeCreateGlobalPrivilege", 0),
        ]))
        .expect_err("refused");
        assert!(
            e.contains("SeImpersonatePrivilege, SeCreateGlobalPrivilege"),
            "{e}"
        );
    }

    /// The live check on this (non-service) process: a developer token holds more than SeChangeNotifyPrivilege,
    /// so the service would refuse to run with it.
    #[test]
    fn a_developer_token_fails_the_privilege_check() {
        let dump = perfy_win::process::token_dump().expect("token");
        assert!(dump.privileges.iter().any(|(n, _)| n == KEPT));
        assert!(privileges(&dump.privileges).is_err());
    }

    /// TM-35: the test binary runs from the build folder, which is not the install folder.
    #[test]
    fn an_image_outside_the_install_folder_is_refused() {
        let exe = std::env::current_exe().expect("test binary");
        let e = image(&exe, INSTALL_DIR, IMAGE_NAME).expect_err("refused");
        assert!(
            e.contains(r"runs only as C:\Program Files\Perfy\perfy-collector.exe"),
            "{e}"
        );
        let renamed = Path::new(r"C:\Program Files\Perfy\other.exe");
        assert!(image(renamed, INSTALL_DIR, IMAGE_NAME).is_err());
    }

    /// The file and ancestor checks run on the expected path: an admin-only file with one link passes, a missing
    /// install folder fails.
    #[test]
    fn the_file_and_ancestor_checks_run_on_the_expected_path() {
        let system = std::env::var("SystemRoot").expect("SystemRoot");
        let dir = format!(r"{system}\System32");
        let dll = Path::new(&dir).join("vcruntime140.dll");
        assert_eq!(image(&dll, &dir, "vcruntime140.dll"), Ok(()));
        if !Path::new(INSTALL_DIR).exists() {
            let e = image(
                &Path::new(INSTALL_DIR).join(IMAGE_NAME),
                INSTALL_DIR,
                IMAGE_NAME,
            )
            .expect_err("not installed");
            assert!(e.starts_with(r"image C:\Program Files\Perfy\"), "{e}");
        }
    }
}
