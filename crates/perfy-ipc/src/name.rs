//! Pipe names (ipc.md §1, §5): the production names, the console-host names `perfy-dev-<pid>-<random>` and
//! `perfy-test-<uuid>`, and the refusal of names starting with `Perfy.` outside the installed services
//! (threat-model TM-32).

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

/// The UI pipe of the installed service.
pub const UI_PIPE: &str = "Perfy.Ui.v1";
/// The agent pipe of the installed service.
pub const AGENT_PIPE: &str = "Perfy.Agent.v1";
/// The broker pipe of the installed broker service.
pub const BROKER_PIPE: &str = "Perfy.Broker.v1";

/// Why a console-host pipe name is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadName(pub &'static str);

impl std::fmt::Display for BadName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for BadName {}

fn lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// True for a lower-case UUID text `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`.
fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(p, n)| p.len() == n && lower_hex(p))
}

/// Checks a console-host pipe name (`--pipe`, `PERFY_PIPE`): `perfy-dev-<pid>-<random>` (decimal pid, 8 to
/// 32 lower-case hexadecimal digits) or `perfy-test-<uuid>`. Names starting with `Perfy.` (any case; pipe
/// names are case-insensitive) belong to the installed services.
pub fn check_console_name(name: &str) -> Result<(), BadName> {
    if name
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("perfy."))
    {
        return Err(BadName(
            "pipe names starting with Perfy. are reserved for the installed services",
        ));
    }
    let ok = if let Some(uuid) = name.strip_prefix("perfy-test-") {
        is_uuid(uuid)
    } else if let Some(rest) = name.strip_prefix("perfy-dev-") {
        match rest.split_once('-') {
            Some((pid, random)) => {
                (1..=10).contains(&pid.len())
                    && pid.bytes().all(|b| b.is_ascii_digit())
                    && (8..=32).contains(&random.len())
                    && lower_hex(random)
            }
            None => false,
        }
    } else {
        false
    };
    if ok {
        Ok(())
    } else {
        Err(BadName(
            "console-host pipe names are perfy-dev-<pid>-<random hex> or perfy-test-<uuid>",
        ))
    }
}

/// A random 64-bit value: the standard library's per-process random hash keys, a counter and the time.
/// Unique names only, not secrets (the pipe's DACL protects it).
fn random_u64() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.write_u32(std::process::id());
    h.finish()
}

/// A fresh `perfy-test-<uuid>` name.
pub fn test_name() -> String {
    let (a, b) = (random_u64(), random_u64());
    format!(
        "perfy-test-{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xffff,
        b >> 48,
        b & 0xffff_ffff_ffff
    )
}

/// A fresh `perfy-dev-<pid>-<random>` name for this process.
pub fn dev_name() -> String {
    format!("perfy-dev-{}-{:016x}", std::process::id(), random_u64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_names_are_valid_and_distinct() {
        let (a, b) = (test_name(), test_name());
        assert_ne!(a, b);
        assert_eq!(check_console_name(&a), Ok(()), "{a}");
        assert_eq!(check_console_name(&dev_name()), Ok(()));
    }

    #[test]
    fn production_and_malformed_names_are_refused() {
        for bad in [
            UI_PIPE,
            AGENT_PIPE,
            BROKER_PIPE,
            "perfy.ui.v1",
            "PERFY.anything",
            "",
            "perfy-test-",
            "perfy-test-0123",
            "perfy-test-0123456g-0000-0000-0000-000000000000",
            "perfy-test-01234567-0000-0000-0000-000000000000-x",
            "perfy-test-ABCDEF01-0000-0000-0000-000000000000",
            "perfy-dev-12",
            "perfy-dev-12-abc",
            "perfy-dev-x-0123456789abcdef",
            "perfy-dev-12-0123456789abcdef\\x",
            "other",
        ] {
            assert!(check_console_name(bad).is_err(), "{bad:?}");
        }
        assert!(
            check_console_name("Perfy.Ui.v1")
                .unwrap_err()
                .0
                .contains("reserved")
        );
        assert_eq!(
            check_console_name("perfy-test-01234567-89ab-cdef-0123-456789abcdef"),
            Ok(())
        );
        assert_eq!(check_console_name("perfy-dev-4242-0123abcd"), Ok(()));
    }
}
