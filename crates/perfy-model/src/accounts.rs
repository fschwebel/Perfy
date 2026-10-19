//! Security identifiers and pipe rights shared by the components that create an object and those that verify
//! it (BC-72: one definition in a crate both sides depend on). Text only; no FFI.

/// `S-1-5-18`, LocalSystem: the broker's account and the owner of the broker pipe.
pub const SYSTEM_SID: &str = "S-1-5-18";

/// `NT SERVICE\Perfy`, the service SID of the collector (`S-1-5-80-` and the SHA-1 of the upper-case service
/// name `PERFY`, architecture.md §3.1): the token user of the collector service, the owner of the UI and agent
/// pipes, and the only client of the broker pipe.
pub const COLLECTOR_SERVICE_SID: &str =
    "S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743";

/// The rights of every Perfy pipe client: `FILE_GENERIC_READ | FILE_WRITE_DATA` (ipc.md §3), never
/// `GENERIC_WRITE` or `FILE_APPEND_DATA` (= `FILE_CREATE_PIPE_INSTANCE`).
pub const PIPE_CLIENT_MASK: u32 = 0x0012_008B;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_values_are_the_design_values() {
        assert_eq!(
            COLLECTOR_SERVICE_SID,
            "S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743"
        );
        assert_eq!(
            PIPE_CLIENT_MASK,
            0x0012_0089 | 0x2,
            "FILE_GENERIC_READ | FILE_WRITE_DATA"
        );
        assert_eq!(PIPE_CLIENT_MASK & 0x4, 0, "no FILE_APPEND_DATA");
    }
}
