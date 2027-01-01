//! SDDL of the pipe security descriptors (ipc.md §3, §5, §6.1, §8), composed from SIDs only (never account
//! or group names, never SDDL aliases).
//!
//! Every descriptor has an explicit owner and a protected DACL (`D:P`). The creating account gets full
//! control (so a server can add instances); clients get exactly `0x0012008B` (FILE_GENERIC_READ |
//! FILE_WRITE_DATA), never GENERIC_WRITE or FILE_APPEND_DATA (= FILE_CREATE_PIPE_INSTANCE). No descriptor has
//! an INTERACTIVE, NETWORK or Everyone entry.
//!
//! The pipes a user's programs may open (UI, agent, console host) also carry a mandatory label ([`LABEL`], SG2-F11):
//! a low-integrity program has its user's SID, so the DACL admits it, and Windows' default label forbids it writing
//! only. The broker pipe has none: its DACL names SYSTEM and the collector's service alone.

use perfy_win::token::is_sid_text;

/// The rights of a pipe client: FILE_GENERIC_READ | FILE_WRITE_DATA.
pub const CLIENT_MASK: u32 = perfy_model::accounts::PIPE_CLIENT_MASK;
/// `S-1-5-18`, LocalSystem.
pub const SYSTEM: &str = perfy_model::accounts::SYSTEM_SID;
/// `S-1-5-32-544`, BUILTIN\Administrators.
pub const ADMINISTRATORS: &str = "S-1-5-32-544";
/// The mandatory label of the UI, agent and console-host pipes: a process below medium integrity (`S-1-16-8192`) may
/// neither read nor write, so it cannot open the pipe at all. It needs no privilege: the service and a console host
/// run at medium integrity or above, and a process may label what it creates up to its own level.
pub const LABEL: &str = "S:(ML;;NRNW;;;S-1-16-8192)";
/// `NT SERVICE\Perfy`, the service SID of the collector (ipc.md §4).
pub const PERFY_SERVICE: &str = perfy_model::accounts::COLLECTOR_SERVICE_SID;

/// A SID the builder refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SddlError {
    /// Not `S-1-<digits>-...` text.
    NotASid(String),
    /// A reader that is not a user account (`S-1-5-21-...` or `S-1-12-1-...`): groups such as INTERACTIVE,
    /// NETWORK or Everyone are never readers.
    NotAUser(String),
    /// The UI and agent pipes need at least one reader.
    NoReader,
}

impl std::fmt::Display for SddlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SddlError::NotASid(s) => write!(f, "{s:?} is not a SID"),
            SddlError::NotAUser(s) => write!(f, "{s} is not a user account SID"),
            SddlError::NoReader => f.write_str("no reader SID"),
        }
    }
}

impl std::error::Error for SddlError {}

fn sid(text: &str) -> Result<&str, SddlError> {
    if is_sid_text(text) {
        Ok(text)
    } else {
        Err(SddlError::NotASid(text.to_owned()))
    }
}

fn user(text: &str) -> Result<&str, SddlError> {
    let text = sid(text)?;
    if text.starts_with("S-1-5-21-") || text.starts_with("S-1-12-1-") {
        Ok(text)
    } else {
        Err(SddlError::NotAUser(text.to_owned()))
    }
}

fn client_ace(sid: &str) -> String {
    format!("(A;;0x{CLIENT_MASK:08X};;;{sid})")
}

/// Console host (ipc.md §5): owner and full control the current user, client rights for SYSTEM, [`LABEL`].
pub fn console_host(current_user: &str) -> Result<String, SddlError> {
    let u = sid(current_user)?;
    Ok(format!(
        "O:{u}D:P(A;;FA;;;{u}){}{LABEL}",
        client_ace(SYSTEM)
    ))
}

/// UI and agent pipes (ipc.md §6.1, §7.1): owner and full control `owner` (the service SID in production),
/// client rights for SYSTEM, Administrators and each reader, [`LABEL`].
pub fn ui_pipe(owner: &str, readers: &[&str]) -> Result<String, SddlError> {
    let o = sid(owner)?;
    if readers.is_empty() {
        return Err(SddlError::NoReader);
    }
    let mut text = format!(
        "O:{o}D:P(A;;FA;;;{o}){}{}",
        client_ace(SYSTEM),
        client_ace(ADMINISTRATORS)
    );
    for r in readers {
        text.push_str(&client_ace(user(r)?));
    }
    text.push_str(LABEL);
    Ok(text)
}

/// Broker pipe (ipc.md §8): owner SYSTEM, client rights for `NT SERVICE\Perfy` only. The broker builds its
/// descriptor with the same function (`perfy_wire::broker::pipe_sddl`, BC-72).
pub fn broker_pipe() -> String {
    perfy_wire::broker::pipe_sddl(SYSTEM, PERFY_SERVICE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_win::sddl::SecurityDescriptor;
    use perfy_win::secdesc;

    const READER: &str = "S-1-5-21-1-2-3-1001";

    #[test]
    fn descriptors_match_the_design_strings() {
        assert_eq!(
            ui_pipe(PERFY_SERVICE, &[READER]).unwrap(),
            format!(
                "O:{PERFY_SERVICE}D:P(A;;FA;;;{PERFY_SERVICE})(A;;0x0012008B;;;S-1-5-18)\
                 (A;;0x0012008B;;;S-1-5-32-544)(A;;0x0012008B;;;{READER})S:(ML;;NRNW;;;S-1-16-8192)"
            )
        );
        assert_eq!(
            broker_pipe(),
            format!("O:S-1-5-18D:P(A;;FA;;;S-1-5-18)(A;;0x0012008B;;;{PERFY_SERVICE})")
        );
        assert_eq!(
            console_host(READER).unwrap(),
            format!(
                "O:{READER}D:P(A;;FA;;;{READER})(A;;0x0012008B;;;S-1-5-18)S:(ML;;NRNW;;;S-1-16-8192)"
            )
        );
    }

    #[test]
    fn names_aliases_groups_and_injections_are_refused() {
        assert_eq!(console_host("SY"), Err(SddlError::NotASid("SY".to_owned())));
        assert!(console_host("S-1-5-18)(A;;FA;;;S-1-1-0").is_err());
        assert_eq!(ui_pipe(PERFY_SERVICE, &[]), Err(SddlError::NoReader));
        for group in ["S-1-5-4", "S-1-5-2", "S-1-1-0", "S-1-5-11", "S-1-5-32-545"] {
            assert_eq!(
                ui_pipe(PERFY_SERVICE, &[group]),
                Err(SddlError::NotAUser(group.to_owned())),
                "{group}"
            );
        }
    }

    /// The OS parses every descriptor into the owner, protected DACL and label (the SACL, `SE_SACL_PRESENT`) the
    /// design states.
    #[test]
    fn os_descriptors_convert_with_the_client_mask() {
        for (text, owner, aces, labelled) in [
            (
                ui_pipe(PERFY_SERVICE, &[READER]).unwrap(),
                PERFY_SERVICE,
                4,
                true,
            ),
            (broker_pipe(), SYSTEM, 2, false),
            (console_host(READER).unwrap(), READER, 2, true),
        ] {
            let sd = SecurityDescriptor::from_sddl(&text).unwrap();
            let control = secdesc::control(sd.bytes()).unwrap();
            assert_eq!(control & 0x0010 != 0, labelled, "{text}");
            let d = secdesc::parse(sd.bytes()).unwrap();
            assert_eq!(d.owner.as_deref(), Some(owner));
            let dacl = d.dacl.unwrap();
            assert_eq!(dacl.len(), aces, "{text}");
            assert_eq!(dacl[0].mask, 0x001F_01FF, "full control first");
            assert!(
                dacl[1..]
                    .iter()
                    .all(|a| a.mask == CLIENT_MASK && a.kind == 0)
            );
        }
    }
}
