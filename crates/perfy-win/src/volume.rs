//! Free space of the volume that holds a folder (`GetDiskFreeSpaceExW`), for the console host's disk-space guard
//! (`--min-free-gb`, M2c capture), and of the fixed volumes of each disk for its fill level (`disk.fill`,
//! SSD-FILL: [`letter_space`], [`fixed_drive_letters`]). The path is checked with [`crate::netpath::check`] first:
//! a network path is never passed to the API (BC-74).
//!
//! Drive letters of the local volumes and the disks each one occupies, for the inventory's `disk.N.volumes` and
//! `disk.N.system` ([`local_drive_letters`], [`disk_numbers`], [`system_drive_letter`]). No privilege: the volume
//! is opened with zero access (`device::Access::Query`) and asked only `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`
//! (`FILE_ANY_ACCESS`). No call after `GetDriveTypeW` reaches a network drive (`DRIVE_REMOTE` is left out before
//! any call that could reach it, BC-74); whether `GetDriveTypeW` itself opens the root of an unusual mapping (a
//! `subst` of a UNC path) is not documented by Microsoft, and the service does not see per-logon mappings
//! (R21-F02, accepted). The volume GUID names `GetVolumeNameForVolumeMountPointW` returns are dropped at once.

use crate::bytes::{AlignedBuf, u32_at, wide_z};
use crate::device::{self, ControlCode};
use crate::error::{Error, Result};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeNameForVolumeMountPointW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;

/// `DRIVE_REMOVABLE` and `DRIVE_FIXED` (fileapi.h).
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
/// Size of `VOLUME_DISK_EXTENTS` before its first `DISK_EXTENT` (a DWORD count, padded to 8 bytes).
const EXTENTS_HEADER: usize = 8;
/// Size of one `DISK_EXTENT` (DWORD disk number padded to 8 bytes, two LARGE_INTEGERs).
const EXTENT_SIZE: usize = 24;
/// Reply buffer: room for 170 extents, far more than a spanned volume has.
const EXTENTS_BUFFER: usize = 4096;
/// `\\?\Volume{GUID}\` plus its NUL is 50 units.
const VOLUME_NAME_UNITS: u32 = 64;

/// Space of a volume, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    /// Free bytes the calling account may use (quotas applied).
    pub available: u64,
    /// Size of the volume.
    pub total: u64,
    /// Free bytes of the volume, whatever the quotas (SSD-FILL: the drive's own free space).
    pub free: u64,
}

/// The space of the volume that holds `folder` (an existing folder on a local drive).
pub fn space(folder: &str) -> Result<Space> {
    crate::netpath::check(folder).map_err(|_| Error::Unsupported {
        api: "GetDiskFreeSpaceExW",
        what: "a path that is not on a local drive",
    })?;
    let wide = crate::bytes::wide_z(folder);
    let mut available = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; the three out pointers are valid,
    // aligned u64 locals.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &raw mut available,
            &raw mut total,
            &raw mut free,
        )
    };
    if ok == 0 {
        return Err(Error::last("GetDiskFreeSpaceExW"));
    }
    Ok(Space {
        available,
        total,
        free,
    })
}

/// The space of the volume of drive `letter` (`X:\`, an upper-case letter A to Z), for the drive fill level
/// (SSD-FILL). FILL-HARDEN (N2-review-2026-10-14-fill L1): the letter must pass the checks of
/// [`fixed_drive_letters`] again here (a fixed drive whose root is a volume mount point), so that a letter remapped
/// since the caller's survey, or another caller's letter, never sends the query to a `subst`, removable, optical or
/// network drive; a network drive is also refused by [`space`] (BC-74).
pub fn letter_space(letter: u8) -> Result<Space> {
    if !letter.is_ascii_uppercase() {
        return Err(Error::Unsupported {
            api: "GetDiskFreeSpaceExW",
            what: "a drive that is not a letter A to Z",
        });
    }
    if !is_volume_letter(letter, false) {
        return Err(Error::Unsupported {
            api: "GetDiskFreeSpaceExW",
            what: "a drive that is not a fixed local volume",
        });
    }
    space(&format!(r"{}:\", char::from(letter)))
}

/// The letters (`b'C'`) of the local volumes in letter order: drives `GetDriveTypeW` reports as fixed or
/// removable that are a volume mount point (`GetVolumeNameForVolumeMountPointW` succeeds), which leaves out
/// network drives, `subst` drives, optical drives and letters without a volume.
pub fn local_drive_letters() -> Vec<u8> {
    drive_letters(true)
}

/// The letters of the fixed local volumes ([`local_drive_letters`] without the removable ones), for the drive
/// fill level (SSD-FILL): a card reader or a USB stick is not a disk Perfy judges, and its space query could wait
/// for media.
pub fn fixed_drive_letters() -> Vec<u8> {
    drive_letters(false)
}

fn drive_letters(removable: bool) -> Vec<u8> {
    // SAFETY: no precondition.
    let mask = unsafe { GetLogicalDrives() };
    (0u8..26)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| b'A'.saturating_add(i))
        .filter(|&letter| is_volume_letter(letter, removable))
        .collect()
}

/// Whether drive `letter` is a local volume: `GetDriveTypeW` reports it fixed (or removable, with `removable`) and
/// its root is a volume mount point (`GetVolumeNameForVolumeMountPointW` succeeds, which a `subst` drive fails).
fn is_volume_letter(letter: u8, removable: bool) -> bool {
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: `root` is a NUL-terminated root path that outlives the call.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    if kind != DRIVE_FIXED && !(removable && kind == DRIVE_REMOVABLE) {
        return false;
    }
    let mut name = [0u16; VOLUME_NAME_UNITS as usize];
    // SAFETY: `root` is NUL-terminated; `name` is writable for its length (a small constant) and both outlive the
    // call.
    unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), VOLUME_NAME_UNITS) != 0
    }
}

/// The disk numbers of a `VOLUME_DISK_EXTENTS` reply, one per extent, in reply order; `None` when the reply is
/// shorter than its extent count says.
pub fn parse_disk_extents(b: &[u8]) -> Option<Vec<u32>> {
    let count = usize::try_from(u32_at(b, 0)?).ok()?;
    (0..count)
        .map(|i| u32_at(b, i.checked_mul(EXTENT_SIZE)?.checked_add(EXTENTS_HEADER)?))
        .collect()
}

/// The numbers of the disks volume `letter` occupies (`\\.\X:` opened with zero access,
/// `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`), sorted, each once: one disk for a basic volume, several for a spanned
/// or striped dynamic volume.
pub fn disk_numbers(letter: u8) -> Result<Vec<u32>> {
    if !letter.is_ascii_uppercase() {
        return Err(Error::Unsupported {
            api: "IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS",
            what: "a drive that is not a letter A to Z",
        });
    }
    let path = wide_z(&format!(r"\\.\{}:", char::from(letter)));
    let handle = device::open(&path, device::Access::Query)?;
    let mut out = AlignedBuf::zeroed(EXTENTS_BUFFER);
    device::ioctl(
        &handle,
        ControlCode::VolumeGetVolumeDiskExtents,
        &[],
        &mut out,
        EXTENTS_BUFFER,
    )?;
    let mut numbers = parse_disk_extents(out.bytes()).ok_or(Error::Malformed {
        api: "IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS",
        what: "reply shorter than its extent count",
    })?;
    numbers.sort_unstable();
    numbers.dedup();
    Ok(numbers)
}

/// Longest Windows folder path read, in UTF-16 units.
const WINDOWS_FOLDER_UNITS: u32 = 1024;

/// The letter of the volume that holds the Windows folder (`GetSystemWindowsDirectoryW`), upper case.
pub fn system_drive_letter() -> Result<u8> {
    let mut buf = vec![0u16; WINDOWS_FOLDER_UNITS as usize];
    // SAFETY: `buf` is writable for `WINDOWS_FOLDER_UNITS` units and outlives the call.
    let n = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), WINDOWS_FOLDER_UNITS) };
    if n == 0 || n >= WINDOWS_FOLDER_UNITS {
        return Err(Error::last("GetSystemWindowsDirectoryW"));
    }
    drive_letter_of(&buf).ok_or(Error::Malformed {
        api: "GetSystemWindowsDirectoryW",
        what: "a Windows folder without a drive letter",
    })
}

/// The drive letter (upper case) a path in UTF-16 starts with (`C:\...`), else `None`.
fn drive_letter_of(path: &[u16]) -> Option<u8> {
    match path.get(..2)? {
        &[l, c] if c == u16::from(b':') => u8::try_from(l)
            .ok()
            .filter(u8::is_ascii_alphabetic)
            .map(|l| l.to_ascii_uppercase()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `VOLUME_DISK_EXTENTS` reply with one extent per disk number.
    fn extents(disks: &[u32]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&u32::try_from(disks.len()).expect("count").to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        for (i, d) in disks.iter().enumerate() {
            b.extend_from_slice(&d.to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(&(u64::try_from(i).expect("i") << 20).to_le_bytes());
            b.extend_from_slice(&(1u64 << 30).to_le_bytes());
        }
        b
    }

    #[test]
    fn a_basic_volume_reply_gives_its_disk() {
        assert_eq!(parse_disk_extents(&extents(&[1])), Some(vec![1]));
    }

    #[test]
    fn a_spanned_volume_reply_gives_every_extent_disk() {
        assert_eq!(
            parse_disk_extents(&extents(&[2, 0, 2])),
            Some(vec![2, 0, 2])
        );
    }

    #[test]
    fn a_reply_shorter_than_its_count_is_refused() {
        let mut b = extents(&[0, 1]);
        b.truncate(EXTENTS_HEADER + EXTENT_SIZE);
        assert_eq!(parse_disk_extents(&b), None);
        assert_eq!(parse_disk_extents(&[]), None);
        let mut huge = extents(&[]);
        huge[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse_disk_extents(&huge), None);
    }

    #[test]
    fn a_windows_folder_gives_its_drive_letter() {
        let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(drive_letter_of(&wide(r"c:\Windows")), Some(b'C'));
        assert_eq!(drive_letter_of(&wide(r"D:\WINDOWS")), Some(b'D'));
        assert_eq!(drive_letter_of(&wide(r"\\?\C:\Windows")), None);
        assert_eq!(drive_letter_of(&wide("1:")), None);
        assert_eq!(drive_letter_of(&wide("C")), None);
    }

    #[test]
    fn the_extents_query_needs_no_access_right() {
        let code = ControlCode::VolumeGetVolumeDiskExtents.code();
        assert_eq!(code, 0x0056_0000);
        assert_eq!((code >> 14) & 3, 0, "FILE_ANY_ACCESS");
    }

    #[test]
    fn only_drive_letters_are_opened() {
        for bad in [b'c', b'1', b'\\', 0] {
            assert!(
                matches!(disk_numbers(bad), Err(Error::Unsupported { .. })),
                "{bad}"
            );
        }
    }

    #[test]
    fn os_the_system_volume_is_a_local_drive_on_a_physical_disk() {
        let system = system_drive_letter().expect("system drive");
        let expected = std::env::var("SystemDrive").expect("SystemDrive");
        assert_eq!(
            char::from(system).to_string() + ":",
            expected.to_ascii_uppercase()
        );
        assert!(local_drive_letters().contains(&system));
        let disks = disk_numbers(system).expect("disk extents of the system volume");
        assert!(!disks.is_empty());
        for n in disks {
            crate::storage::Disk::open(n).expect("the extent's disk opens");
        }
    }

    #[test]
    fn os_the_temporary_folder_has_a_volume_with_free_space() {
        let dir = perfy_testkit::TestDir::new("volume-space");
        let s = space(dir.path().to_str().expect("UTF-8")).expect("space");
        assert!(s.total > 0);
        assert!(s.available <= s.total, "{s:?}");
        assert!(s.available <= s.free && s.free <= s.total, "{s:?}");
    }

    /// SSD-FILL: the fixed letters are local letters, the system drive among them, and each has a size.
    #[test]
    fn os_the_fixed_letters_are_local_volumes_with_a_size() {
        let fixed = fixed_drive_letters();
        let local = local_drive_letters();
        assert!(fixed.iter().all(|l| local.contains(l)), "{fixed:?}");
        let system = system_drive_letter().expect("system drive");
        assert!(fixed.contains(&system));
        let s = letter_space(system).expect("space of the system drive");
        assert!(s.total > 0 && s.free <= s.total, "{s:?}");
    }

    /// A `subst` drive of a folder for the life of the guard (System32 `subst.exe`, this logon session only).
    struct Subst(u8);

    impl Subst {
        /// Maps the highest free letter from D to Z to `folder`; `None` when every letter is taken.
        fn new(folder: &std::path::Path) -> Option<Subst> {
            // SAFETY: no precondition.
            let used = unsafe { GetLogicalDrives() };
            let letter = (3u8..26)
                .rev()
                .find(|i| used & (1 << i) == 0)
                .map(|i| b'A' + i)?;
            let status = std::process::Command::new(subst_exe())
                .arg(format!("{}:", char::from(letter)))
                .arg(folder)
                .status()
                .expect("subst.exe runs");
            assert!(status.success(), "subst: {status:?}");
            Some(Subst(letter))
        }
    }

    impl Drop for Subst {
        fn drop(&mut self) {
            let _ = std::process::Command::new(subst_exe())
                .arg(format!("{}:", char::from(self.0)))
                .arg("/D")
                .status();
        }
    }

    fn subst_exe() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32")
            .join("subst.exe")
    }

    /// FILL-HARDEN (N2-review-2026-10-14-fill L1): a `subst` drive of a local folder is a fixed drive without a
    /// volume mount point: it is not a fixed volume letter, and its space is refused before the query (before, a
    /// caller passing it got the space of the folder's volume).
    #[test]
    fn os_a_subst_letter_is_refused_before_the_space_query() {
        let dir = perfy_testkit::TestDir::new("volume-subst");
        let Some(subst) = Subst::new(dir.path()) else {
            return; // every letter is taken
        };
        assert!(!fixed_drive_letters().contains(&subst.0));
        assert!(
            matches!(
                letter_space(subst.0),
                Err(Error::Unsupported {
                    what: "a drive that is not a fixed local volume",
                    ..
                })
            ),
            "{:?}",
            letter_space(subst.0)
        );
    }

    #[test]
    fn only_drive_letters_are_asked_for_their_space() {
        for bad in [b'c', b'1', b'\\', 0] {
            assert!(
                matches!(letter_space(bad), Err(Error::Unsupported { .. })),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_network_path_is_never_queried() {
        assert!(matches!(
            space(r"\\127.0.0.1\c$\"),
            Err(Error::Unsupported { .. })
        ));
        assert!(matches!(space("relative"), Err(Error::Unsupported { .. })));
    }

    #[test]
    fn a_missing_folder_is_an_os_error() {
        let dir = perfy_testkit::TestDir::new("volume-missing");
        let missing = dir.join("missing");
        assert!(matches!(
            space(missing.to_str().expect("UTF-8")),
            Err(Error::Os { .. })
        ));
    }
}
