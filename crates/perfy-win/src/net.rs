//! IP Helper: interface table and per-interface counters (`GetIfTable2`, `GetIfEntry2`) and TCP
//! statistics (`GetTcpStatisticsEx2`), docs/design/sensors.md section 7.
//!
//! Interface GUIDs and MAC addresses are identifiers: the GUID is kept for the collector's
//! `net/<InterfaceGuid>` identity, the physical address is never copied out.

use crate::bytes::guid_to_u128;
use crate::error::{Error, Result};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfEntry2, GetIfTable2, GetTcpStatisticsEx2, MIB_IF_ROW2, MIB_IF_TABLE2,
    MIB_TCPSTATS2,
};

/// `AF_INET` and `AF_INET6` (ws2def.h); defined here so that perfy-win needs no WinSock feature.
pub const AF_INET: u32 = 2;
pub const AF_INET6: u32 = 23;

/// Most rows read from one interface table.
const MAX_ROWS: usize = 4096;

/// The counters and state of one interface (no addresses, no description).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub luid: u64,
    pub index: u32,
    /// `InterfaceGuid` as a 128-bit value (identity; never written to logs or result files).
    pub guid: u128,
    /// IANA `ifType` (6 Ethernet, 71 IEEE 802.11, 24 loopback, ...).
    pub if_type: u32,
    /// `HardwareInterface` flag.
    pub hardware: bool,
    /// `IF_OPER_STATUS` (1 up, 2 down, ...).
    pub oper_status: i32,
    pub media_connect_state: i32,
    pub physical_medium: i32,
    pub transmit_link_speed: u64,
    pub receive_link_speed: u64,
    pub in_octets: u64,
    pub out_octets: u64,
    pub in_errors: u64,
    pub out_errors: u64,
    pub in_discards: u64,
    pub out_discards: u64,
}

fn from_row(r: &MIB_IF_ROW2) -> Interface {
    // SAFETY: NET_LUID_LH is a union of a u64 and a bit-field view of the same 8 bytes; every bit
    // pattern is a valid u64.
    let luid = unsafe { r.InterfaceLuid.Value };
    Interface {
        luid,
        index: r.InterfaceIndex,
        guid: guid_to_u128(&r.InterfaceGuid),
        if_type: r.Type,
        hardware: r.InterfaceAndOperStatusFlags._bitfield & 1 != 0,
        oper_status: r.OperStatus,
        media_connect_state: r.MediaConnectState,
        physical_medium: r.PhysicalMediumType,
        transmit_link_speed: r.TransmitLinkSpeed,
        receive_link_speed: r.ReceiveLinkSpeed,
        in_octets: r.InOctets,
        out_octets: r.OutOctets,
        in_errors: r.InErrors,
        out_errors: r.OutErrors,
        in_discards: r.InDiscards,
        out_discards: r.OutDiscards,
    }
}

/// Frees a table returned by `GetIfTable2`.
struct MibTable(*mut MIB_IF_TABLE2);

impl Drop for MibTable {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a successful GetIfTable2 and is freed exactly once.
        unsafe { FreeMibTable(self.0.cast()) };
    }
}

/// Every interface (hardware and software; filter on [`Interface::hardware`]).
pub fn interfaces() -> Result<Vec<Interface>> {
    table(from_row)
}

/// Every interface with its alias (`MIB_IF_ROW2::Alias`, the name shown in Settings, which the user can
/// change: free text), UIR-23.
pub fn interfaces_named() -> Result<Vec<(Interface, String)>> {
    table(|r| (from_row(r), crate::bytes::wide_until_nul(&r.Alias)))
}

/// One interface with the two texts of its row and its filter flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Described {
    pub interface: Interface,
    /// `MIB_IF_ROW2::Alias`, the name shown in Settings, which the user can change: free text.
    pub alias: String,
    /// `MIB_IF_ROW2::Description`, the driver's text for the adapter (HRS-4): free text from a driver, which for
    /// a virtual adapter can name the software it belongs to, so a caller names only a hardware interface's.
    pub description: String,
    /// `FilterInterface` (bit 1 of the row's flags): a filter driver's binding to an adapter, not an adapter.
    pub filter: bool,
}

/// Every interface with its alias and its description.
pub fn interfaces_described() -> Result<Vec<Described>> {
    table(|r| Described {
        interface: from_row(r),
        alias: crate::bytes::wide_until_nul(&r.Alias),
        description: crate::bytes::wide_until_nul(&r.Description),
        filter: r.InterfaceAndOperStatusFlags._bitfield & 2 != 0,
    })
}

/// The rows of the interface table, each mapped by `f`.
fn table<T>(f: impl Fn(&MIB_IF_ROW2) -> T) -> Result<Vec<T>> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: `table` is a valid out pointer; on success it receives a table we free with FreeMibTable.
    let err = unsafe { GetIfTable2(&mut table) };
    if err != 0 {
        return Err(Error::win32("GetIfTable2", err));
    }
    if table.is_null() {
        return Err(Error::Malformed {
            api: "GetIfTable2",
            what: "null table",
        });
    }
    let guard = MibTable(table);
    // SAFETY: the table pointer is non-null and the API allocates the header and `NumEntries` contiguous
    // rows in one block, which stays alive until `guard` frees it, after the last use of `rows`.
    let rows = unsafe { table_rows(guard.0) };
    let out = rows.iter().map(f).collect();
    drop(guard);
    Ok(out)
}

/// The rows of a `MIB_IF_TABLE2` (at most [`MAX_ROWS`]).
///
/// # Safety
///
/// `table` points to a readable `MIB_IF_TABLE2` header followed by `NumEntries` contiguous, initialised
/// `MIB_IF_ROW2` entries starting at `Table`, all in one allocation that outlives `'a` and is not written
/// meanwhile.
unsafe fn table_rows<'a>(table: *const MIB_IF_TABLE2) -> &'a [MIB_IF_ROW2] {
    // SAFETY: the header is readable (contract); the read goes through the raw pointer, no reference.
    let n = (unsafe { (*table).NumEntries } as usize).min(MAX_ROWS);
    // SAFETY: `&raw const` derives the row pointer from `table`, whose provenance covers the whole
    // allocation, without creating a reference to the declared one-element `Table` array; a pointer from
    // `(&*table).Table.as_ptr()` would be valid for the first row only (SG1-F12, BC-26). The place is
    // inside the header (contract), so the projection is in bounds.
    let first = unsafe { &raw const (*table).Table }.cast::<MIB_IF_ROW2>();
    // SAFETY: `n` contiguous, initialised rows start at `first` in the same live allocation (contract).
    unsafe { std::slice::from_raw_parts(first, n) }
}

/// Fresh counters of one interface, by LUID.
pub fn interface(luid: u64) -> Result<Interface> {
    let mut row = MIB_IF_ROW2::default();
    row.InterfaceLuid.Value = luid;
    // SAFETY: `row` is a valid MIB_IF_ROW2 with its LUID set, as the API requires.
    let err = unsafe { GetIfEntry2(&mut row) };
    if err != 0 {
        return Err(Error::win32("GetIfEntry2", err));
    }
    Ok(from_row(&row))
}

/// System-wide TCP segment counters for one address family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcpStatistics {
    pub in_segments: u64,
    pub out_segments: u64,
    pub retransmitted_segments: u32,
    pub in_errors: u32,
    pub current_established: u32,
}

pub fn tcp_statistics(family: u32) -> Result<TcpStatistics> {
    let mut s = MIB_TCPSTATS2::default();
    // SAFETY: `s` is a valid, writable MIB_TCPSTATS2.
    let err = unsafe { GetTcpStatisticsEx2(&mut s, family) };
    if err != 0 {
        return Err(Error::win32("GetTcpStatisticsEx2", err));
    }
    Ok(TcpStatistics {
        in_segments: s.dw64InSegs,
        out_segments: s.dw64OutSegs,
        retransmitted_segments: s.dwRetransSegs,
        in_errors: s.dwInErrs,
        current_established: s.dwCurrEstab,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Regression (SG1-F12, BC-26): rows past the declared one-element `Table` array are read from a
    /// constructed table of three rows (the provenance itself needs Miri, which does not run on this
    /// target; see the SAFETY comments of `table_rows`).
    #[test]
    fn every_row_of_a_constructed_table_is_read() {
        // Storage aligned for MIB_IF_ROW2 and large enough for the header plus three rows.
        let mut storage = vec![MIB_IF_ROW2::default(); 4];
        assert!(
            std::mem::offset_of!(MIB_IF_TABLE2, Table) + 3 * size_of::<MIB_IF_ROW2>()
                <= 4 * size_of::<MIB_IF_ROW2>()
        );
        let table = storage.as_mut_ptr().cast::<MIB_IF_TABLE2>();
        // SAFETY: `table` points to the start of `storage`, aligned for the table (its alignment is the
        // row's) and large enough for the header and three rows (asserted above).
        unsafe { (*table).NumEntries = 3 };
        // SAFETY: as above; `&raw mut` keeps the provenance of `table` over the whole of `storage`.
        let first = unsafe { &raw mut (*table).Table }.cast::<MIB_IF_ROW2>();
        for i in 0..3u32 {
            let row = MIB_IF_ROW2 {
                InterfaceIndex: 10 + i,
                InOctets: u64::from(i) * 1000,
                ..MIB_IF_ROW2::default()
            };
            // SAFETY: row `i` (< 3) lies inside `storage` (asserted above) and is aligned.
            unsafe { first.wrapping_add(i as usize).write(row) };
        }
        // SAFETY: `storage` holds the header and three initialised rows and outlives `rows`.
        let rows = unsafe { table_rows(table) };
        let read: Vec<(u32, u64)> = rows
            .iter()
            .map(from_row)
            .map(|r| (r.index, r.in_octets))
            .collect();
        assert_eq!(read, [(10, 0), (11, 1000), (12, 2000)]);
    }

    #[test]
    fn os_loopback_is_listed_and_readable_by_luid() {
        let all = interfaces().unwrap();
        let lo = all
            .iter()
            .find(|i| i.if_type == 24)
            .expect("loopback interface");
        assert!(!lo.hardware);
        let again = interface(lo.luid).unwrap();
        assert_eq!(again.index, lo.index);
        assert_eq!(again.guid, lo.guid);
    }

    #[test]
    fn os_interfaces_have_their_aliases() {
        let named = interfaces_named().unwrap();
        let lo = named
            .iter()
            .find(|(i, _)| i.if_type == 24)
            .expect("loopback interface");
        assert!(!lo.1.is_empty(), "the loopback interface has an alias");
        assert_eq!(named.len(), interfaces().unwrap().len());
    }

    /// Valid on any Windows 11 PC: every interface has a description, and the software loopback interface is not
    /// a hardware interface.
    #[test]
    fn os_interfaces_have_their_descriptions() {
        let described = interfaces_described().unwrap();
        assert_eq!(described.len(), interfaces().unwrap().len());
        let lo = described
            .iter()
            .find(|d| d.interface.if_type == 24)
            .expect("loopback interface");
        assert!(!lo.interface.hardware);
        assert!(
            !lo.description.is_empty(),
            "the loopback interface has a description"
        );
        assert!(described.iter().all(|d| d.description.len() <= 4 * 257));
    }

    #[test]
    fn os_tcp_statistics_answer_for_both_families() {
        let v4 = tcp_statistics(AF_INET).unwrap();
        assert!(tcp_statistics(AF_INET6).is_ok());
        assert!(v4.retransmitted_segments as u64 <= v4.out_segments.max(u64::from(u32::MAX)));
    }
}
