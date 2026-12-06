//! The security descriptors of the data tree `C:\ProgramData\Perfy` (architecture.md §4, threat model §9.3):
//! the one definition used by the installer's custom action, which creates the tree, and by the collector,
//! which verifies it exactly at every start (C2-F04). The owner is not part of the definition: the custom
//! action leaves it to its token's default (SYSTEM or Administrators) and both sides accept either.

/// The service's rights on the root: read and traverse, on the folder only.
pub const ROOT_SERVICE_MASK: u32 = 0x0012_00A9;
/// The service's rights in `data` and `logs`: modify without WRITE_DAC or WRITE_OWNER, inherited.
pub const SUB_SERVICE_MASK: u32 = 0x0013_01BF;
/// The service's rights on `config.toml`: read.
pub const CONFIG_SERVICE_MASK: u32 = 0x0012_0089;

/// One entry of the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// `C:\ProgramData\Perfy`.
    Root,
    /// `data` and `logs`.
    Sub,
    /// `config.toml`.
    Config,
}

/// The protected DACL (`D:P...`) of `entry`: full control for each of `admins` (inherited by folders), then
/// the service's ACE.
pub fn dacl(entry: Entry, admins: &[String], service: &str) -> String {
    let (admin_flags, service_ace) = match entry {
        Entry::Root => (
            "OICI",
            format!("(A;;0x{ROOT_SERVICE_MASK:08X};;;{service})"),
        ),
        Entry::Sub => (
            "OICI",
            format!("(A;OICI;0x{SUB_SERVICE_MASK:08X};;;{service})"),
        ),
        Entry::Config => ("", format!("(A;;0x{CONFIG_SERVICE_MASK:08X};;;{service})")),
    };
    let admins: String = admins
        .iter()
        .map(|sid| format!("(A;{admin_flags};FA;;;{sid})"))
        .collect();
    format!("D:P{admins}{service_ace}")
}

/// The start of the name the installer gives a data tree it sets aside (`Perfy.quarantine-<UTC>-<16 hex>`, next to
/// the root in `C:\ProgramData`): a tree that is not exactly Perfy's at an install or upgrade (architecture.md §4).
pub const QUARANTINE_PREFIX: &str = "Perfy.quarantine-";

/// Whether `name` is exactly a quarantine name: [`QUARANTINE_PREFIX`], a UTC stamp `yyyymmddThhmmssZ`, `-` and 16
/// lower-case hexadecimal digits. One definition for the installer, which makes and purges them, and the collector
/// and the window, which name them (487, R475-F3).
pub fn is_quarantine_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(QUARANTINE_PREFIX) else {
        return false;
    };
    rest.len() == 16 + 1 + 16
        && rest.bytes().enumerate().all(|(i, c)| match i {
            8 => c == b'T',
            15 => c == b'Z',
            16 => c == b'-',
            0..=14 => c.is_ascii_digit(),
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
        })
}

/// The newest quarantine names among `names` (the highest in name order, which is the order of their UTC stamps), at
/// most `max`, in name order, and how many more there were. At most `max + 1` names are held while `names` is read
/// (R475b-2): anyone may create folders next to the data folder, so the listing is not collected whole; and names
/// stamped in 1970 no longer push the newest set-aside tree out of the list.
pub fn quarantine_names(
    names: impl IntoIterator<Item = String>,
    max: usize,
) -> (Vec<String>, usize) {
    let mut kept = std::collections::BTreeSet::new();
    let mut more = 0usize;
    for name in names.into_iter().filter(|n| is_quarantine_name(n)) {
        kept.insert(name);
        if kept.len() > max {
            kept.pop_first();
            more = more.saturating_add(1);
        }
    }
    (kept.into_iter().collect(), more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_names_are_exactly_the_installers() {
        assert!(is_quarantine_name(
            "Perfy.quarantine-20261204T120000Z-0123456789abcdef"
        ));
        for bad in [
            "Perfy",
            "Perfy.quarantine-",
            "Perfy.quarantine-20261204T120000Z-0123456789ABCDEF",
            "Perfy.quarantine-20261204T120000Z-0123456789abcde",
            "Perfy.quarantine-20261204X120000Z-0123456789abcdef",
            "perfy.quarantine-20261204T120000Z-0123456789abcdef",
        ] {
            assert!(!is_quarantine_name(bad), "{bad}");
        }
        let (found, more) = quarantine_names(
            [
                "Perfy",
                "Perfy.quarantine-20261205T120000Z-00000000000000bb",
                "Perfy.quarantine-20261204T120000Z-00000000000000aa",
                "Perfy.quarantine-old",
            ]
            .map(str::to_owned),
            1,
        );
        assert_eq!(
            (found, more),
            (
                vec!["Perfy.quarantine-20261205T120000Z-00000000000000bb".to_owned()],
                1
            )
        );
    }

    /// Regression (R475b-2): with more quarantine names than the limit, the newest are kept and the others counted,
    /// whatever the order of the listing, so names stamped in 1970 do not hide the newest one. Before, the lowest names were kept, after collecting the whole listing.
    #[test]
    fn the_newest_quarantine_names_are_kept_and_the_others_counted() {
        let decoy = |i: usize| format!("Perfy.quarantine-19700101T000000Z-{i:016x}");
        let newest = "Perfy.quarantine-20261206T120000Z-0123456789abcdef".to_owned();
        let mut names: Vec<String> = (0..70).map(decoy).collect();
        names.insert(35, newest.clone());
        let (found, more) = quarantine_names(names.clone(), 8);
        assert_eq!(found.len(), 8);
        assert_eq!(found.last(), Some(&newest));
        assert_eq!(found.first(), Some(&decoy(63)));
        assert_eq!(more, 63);
        names.reverse();
        assert_eq!(quarantine_names(names, 8), (found, more));
        assert_eq!(
            quarantine_names([newest.clone()], 0),
            (Vec::<String>::new(), 1)
        );
    }

    /// The three DACLs with the production SIDs, as the design states them (architecture.md §4). Both the
    /// custom action and the collector build their descriptors through [`dacl`], so this pins both.
    #[test]
    fn the_production_dacls_are_the_design_strings() {
        let admins = ["S-1-5-18".to_owned(), "S-1-5-32-544".to_owned()];
        let service = "S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743";
        assert_eq!(
            dacl(Entry::Root, &admins, service),
            format!(
                "D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;;0x001200A9;;;{service})"
            )
        );
        assert_eq!(
            dacl(Entry::Sub, &admins, service),
            format!(
                "D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;OICI;0x001301BF;;;{service})"
            )
        );
        assert_eq!(
            dacl(Entry::Config, &admins, service),
            format!("D:P(A;;FA;;;S-1-5-18)(A;;FA;;;S-1-5-32-544)(A;;0x00120089;;;{service})")
        );
    }
}
