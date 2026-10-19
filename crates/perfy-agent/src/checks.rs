//! Start checks of the supervisor and the worker (architecture.md §3.3, §6; SG2-41): the token must not be elevated,
//! and its user must be a configured reader.
//!
//! - The readers come from `HKLM\SOFTWARE\Perfy` `ReaderSid` (written by the installer), read through one handle
//!   whose owner must be SYSTEM or Administrators and on which no other trustee holds a write right (the
//!   collector's own check, SG2 B1-F03).
//! - A console-host target has no installed configuration: the reader is the pipe's owner, which the client checks
//!   against the current user before writing a byte (ipc.md §5).

/// The admin-only settings key and the readers' value (architecture.md §4; the collector reads the same).
pub const SETTINGS_KEY: &str = r"SOFTWARE\Perfy";
pub const READER_VALUE: &str = "ReaderSid";

/// Why the agent must not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The token is elevated (an administrator's full token).
    Elevated,
    /// The token user is not a configured reader.
    NotAReader(String),
    /// The settings could not be read or are not protected.
    Settings(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Elevated => f.write_str("the agent never runs elevated"),
            Refusal::NotAReader(why) => write!(f, "this account is not a Perfy reader ({why})"),
            Refusal::Settings(why) => write!(f, r"HKLM\{SETTINGS_KEY}: {why}"),
        }
    }
}

/// The token check: not elevated.
pub fn not_elevated(elevated: bool) -> Result<(), Refusal> {
    if elevated {
        Err(Refusal::Elevated)
    } else {
        Ok(())
    }
}

/// The reader check against the settings key as `perfy_win::reg::hklm_key_strings` read it.
pub fn is_reader(
    user: &str,
    found: Result<Option<perfy_win::reg::KeyStrings>, String>,
) -> Result<(), Refusal> {
    let found = found.map_err(Refusal::Settings)?;
    let Some(perfy_win::reg::KeyStrings { descriptor, value }) = found else {
        return Err(Refusal::NotAReader("Perfy is not installed".to_owned()));
    };
    let parsed = perfy_win::secdesc::parse(&descriptor)
        .ok_or_else(|| Refusal::Settings("malformed security descriptor".to_owned()))?;
    perfy_win::secdesc::key_writable_only_by(
        &parsed,
        &[
            perfy_win::secdesc::SYSTEM,
            perfy_win::secdesc::ADMINISTRATORS,
        ],
    )
    .map_err(|p| Refusal::Settings(p.to_string()))?;
    let readers = value.unwrap_or_default();
    if readers.iter().any(|r| r.trim().eq_ignore_ascii_case(user)) {
        Ok(())
    } else {
        Err(Refusal::NotAReader(format!(
            "{READER_VALUE} lists {} other account(s)",
            readers.len()
        )))
    }
}

/// The checks of this process for the installed service (`console` false) or a console host (`true`).
pub fn this_process(console: bool) -> Result<(), Refusal> {
    let token = perfy_win::process::token_dump()
        .map_err(|e| Refusal::Settings(format!("the token cannot be read: {e}")))?;
    not_elevated(token.elevated)?;
    if console {
        return Ok(());
    }
    is_reader(
        &token.user,
        perfy_win::reg::hklm_key_strings(SETTINGS_KEY, READER_VALUE).map_err(|e| e.to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_win::reg::KeyStrings;
    use perfy_win::sddl::SecurityDescriptor;

    const ME: &str = "S-1-5-21-1-2-3-1001";

    fn key(sddl: &str, readers: &[&str]) -> Result<Option<KeyStrings>, String> {
        Ok(Some(KeyStrings {
            descriptor: SecurityDescriptor::from_sddl(sddl)
                .unwrap()
                .bytes()
                .to_vec(),
            value: Some(readers.iter().map(|s| (*s).to_owned()).collect()),
        }))
    }

    const ADMIN_ONLY: &str = "O:BAD:P(A;;KA;;;SY)(A;;KA;;;BA)(A;;KR;;;BU)";

    #[test]
    fn an_elevated_token_is_refused() {
        assert_eq!(not_elevated(true), Err(Refusal::Elevated));
        assert_eq!(not_elevated(false), Ok(()));
    }

    #[test]
    fn os_only_a_listed_reader_of_a_protected_key_passes() {
        assert_eq!(is_reader(ME, key(ADMIN_ONLY, &[ME])), Ok(()));
        assert_eq!(
            is_reader(&ME.to_ascii_lowercase(), key(ADMIN_ONLY, &[ME])),
            Ok(())
        );
        assert!(matches!(
            is_reader(ME, key(ADMIN_ONLY, &["S-1-5-21-1-2-3-1002"])),
            Err(Refusal::NotAReader(_))
        ));
        assert!(matches!(
            is_reader(ME, Ok(None)),
            Err(Refusal::NotAReader(_))
        ));
        // Users may write the key: whatever it lists is not trusted.
        assert!(matches!(
            is_reader(
                ME,
                key("O:BAD:P(A;;KA;;;SY)(A;;KA;;;BA)(A;;KA;;;BU)", &[ME])
            ),
            Err(Refusal::Settings(_))
        ));
        assert!(matches!(
            is_reader(ME, Err("access denied".to_owned())),
            Err(Refusal::Settings(_))
        ));
    }
}

#[cfg(test)]
mod hw_tests {
    use super::*;

    /// This machine (hw tier; Perfy installed, the user as its reader): the production checks pass for this
    /// non-elevated test process, through the installed key's descriptor and `ReaderSid` (read only).
    #[test]
    fn hw_the_installed_settings_accept_this_user_as_a_reader() {
        assert_eq!(this_process(false), Ok(()));
    }
}
