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

#[cfg(test)]
mod tests {
    use super::*;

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
