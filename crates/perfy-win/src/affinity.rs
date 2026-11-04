//! Thread affinity for per-core reads (cpu-support.md §4.2): pin the calling thread to one logical processor, read
//! the logical processor it runs on, and rank the cores by their lowest logical processor (the core rank that the
//! PawnIO helper's per-core indexes and the collector's `coreK` share, cpu-support.md §5.1 rule 3).
//!
//! The PawnIO helper runs IntelMSR's `ioctl_read_msr` on the calling thread *(likely; checked at T5)*, so a
//! per-core MSR is read on the core the thread runs on: the helper pins its thread to the core's first logical
//! processor, checks [`current_processor`] before and after the read, and restores the affinity afterwards.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::cpu::{GroupMask, Topology};
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Kernel::PROCESSOR_NUMBER;
use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessorNumberEx, GetCurrentThread, GetThreadGroupAffinity, SetThreadGroupAffinity,
};

/// A logical processor: its processor group and its number in the group (0-63).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lp {
    pub group: u16,
    pub number: u8,
}

/// A thread's group affinity, as `GetThreadGroupAffinity` returns it (kept to restore it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Affinity {
    pub group: u16,
    pub mask: u64,
}

/// The first (lowest) logical processor of each core, in core-rank order: cores sorted by their lowest logical
/// processor in (group, number) order. Cores without a logical processor are left out; the same logical processor
/// listed by two cores is kept once, at its first core.
pub fn core_first_lps(t: &Topology) -> Vec<Lp> {
    let first = |masks: &[GroupMask]| {
        masks
            .iter()
            .filter(|m| m.mask != 0)
            .map(|m| Lp {
                group: m.group,
                number: u8::try_from(m.mask.trailing_zeros()).unwrap_or(u8::MAX),
            })
            .min()
    };
    let mut out: Vec<Lp> = t
        .cores
        .iter()
        .filter_map(|c| first(&c.processors))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The calling thread's group affinity.
pub fn thread_affinity() -> Result<Affinity> {
    let mut a = GROUP_AFFINITY {
        Mask: 0,
        Group: 0,
        Reserved: [0; 3],
    };
    // SAFETY: no arguments; returns the calling thread's pseudo-handle (never closed).
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: `thread` is valid for the calling thread; `a` is a writable GROUP_AFFINITY that outlives the call.
    let ok = unsafe { GetThreadGroupAffinity(thread, &mut a) };
    if ok == 0 {
        // SAFETY: reads the calling thread's last-error value; no preconditions.
        return Err(Error::win32("GetThreadGroupAffinity", unsafe {
            GetLastError()
        }));
    }
    Ok(Affinity {
        group: a.Group,
        mask: u64::try_from(a.Mask).unwrap_or(0),
    })
}

/// Sets the calling thread's group affinity; returns the previous one.
pub fn set_thread_affinity(to: Affinity) -> Result<Affinity> {
    let new = GROUP_AFFINITY {
        Mask: usize::try_from(to.mask).unwrap_or(0),
        Group: to.group,
        Reserved: [0; 3],
    };
    let mut old = GROUP_AFFINITY {
        Mask: 0,
        Group: 0,
        Reserved: [0; 3],
    };
    // SAFETY: no arguments; returns the calling thread's pseudo-handle (never closed).
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: `thread` is valid for the calling thread; `new` is a valid GROUP_AFFINITY (reserved words zero) and
    // `old` a writable one, both outliving the call. An invalid group or mask fails the call (no effect).
    let ok = unsafe { SetThreadGroupAffinity(thread, &new, &mut old) };
    if ok == 0 {
        // SAFETY: reads the calling thread's last-error value; no preconditions.
        return Err(Error::win32("SetThreadGroupAffinity", unsafe {
            GetLastError()
        }));
    }
    Ok(Affinity {
        group: old.Group,
        mask: u64::try_from(old.Mask).unwrap_or(0),
    })
}

/// Pins the calling thread to `lp`; returns the previous affinity. A number of 64 or more is refused.
pub fn pin_thread(lp: Lp) -> Result<Affinity> {
    let mask = 1u64
        .checked_shl(u32::from(lp.number))
        .ok_or(Error::Malformed {
            api: "SetThreadGroupAffinity",
            what: "a processor number of 64 or more",
        })?;
    set_thread_affinity(Affinity {
        group: lp.group,
        mask,
    })
}

/// The logical processor the calling thread runs on now: its group and its number in that group, both from one
/// `GetCurrentProcessorNumberEx` call (N3B-F07; cpu-support.md section 4.2). `None` for a number of 64 or more,
/// which a processor group cannot have.
pub fn current_processor() -> Option<Lp> {
    let mut p = PROCESSOR_NUMBER::default();
    // SAFETY: `p` is a writable PROCESSOR_NUMBER (integer fields only, any bytes valid) that outlives the call; the
    // function has no other precondition and no failure return.
    unsafe { GetCurrentProcessorNumberEx(&mut p) };
    (p.Number < 64).then_some(Lp {
        group: p.Group,
        number: p.Number,
    })
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::cpu::Core;

    fn core(masks: &[(u16, u64)]) -> Core {
        Core {
            smt: masks.iter().map(|m| m.1.count_ones()).sum::<u32>() > 1,
            efficiency_class: 0,
            processors: masks
                .iter()
                .map(|&(group, mask)| GroupMask { group, mask })
                .collect(),
        }
    }

    /// Cores are ranked by their lowest logical processor, whatever order the records come in (an Arrow Lake part
    /// may interleave P-cores and E-core clusters, cpu-support.md §5.1).
    #[test]
    fn cores_are_ranked_by_their_lowest_logical_processor() {
        let t = Topology {
            cores: vec![
                core(&[(0, 0b1100)]),
                core(&[(1, 0b1)]),
                core(&[(0, 0b11)]),
                core(&[(0, 0b1_0000)]),
                core(&[]),
                core(&[(0, 0)]),
            ],
            ..Topology::default()
        };
        let lp = |group, number| Lp { group, number };
        assert_eq!(core_first_lps(&t), [lp(0, 0), lp(0, 2), lp(0, 4), lp(1, 0)]);
        assert!(core_first_lps(&Topology::default()).is_empty());
    }

    /// This thread can be pinned to the logical processor it runs on, reads that processor back while pinned, and
    /// gets its affinity back (no other thread is touched).
    #[test]
    fn os_a_thread_is_pinned_and_restored() {
        let before = thread_affinity().unwrap();
        let here = current_processor().unwrap();
        let previous = pin_thread(here).unwrap();
        assert_eq!(previous, before);
        for _ in 0..100 {
            assert_eq!(current_processor(), Some(here));
        }
        set_thread_affinity(before).unwrap();
        assert_eq!(thread_affinity().unwrap(), before);
        assert!(
            pin_thread(Lp {
                group: 0,
                number: 64
            })
            .is_err()
        );
    }

    /// N3B-F07: pinned to each logical processor of its group in turn, the thread reads that processor back,
    /// group included, from `GetCurrentProcessorNumberEx` (the sleep makes the scheduler move it first).
    #[test]
    fn os_the_current_processor_is_the_pinned_one_in_its_group() {
        let before = thread_affinity().unwrap();
        let mut checked = Vec::new();
        for number in 0..64u8 {
            if before.mask & 1u64.checked_shl(u32::from(number)).unwrap_or(0) == 0 {
                continue;
            }
            let lp = Lp {
                group: before.group,
                number,
            };
            pin_thread(lp).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1));
            assert_eq!(current_processor(), Some(lp));
            checked.push(lp);
        }
        set_thread_affinity(before).unwrap();
        assert!(!checked.is_empty());
    }

    /// N4-WIN-04: `current_processor` takes the group and the number from one `GetCurrentProcessorNumberEx` call
    /// (N3B-F07). With one processor group, as on this machine, the os_ test above also passes with the old two
    /// reads (the thread's affinity group and `GetCurrentProcessorNumber`), so this scan keeps them out of the
    /// function's body.
    #[test]
    fn current_processor_reads_its_group_and_number_from_one_call() {
        let src = include_str!("affinity.rs");
        let start = src
            .find("pub fn current_processor() -> Option<Lp> {")
            .unwrap();
        assert!(
            start < src.find("mod tests {").unwrap(),
            "the function, not this test"
        );
        let rest = &src[start..];
        let body = &rest[..rest.find("\n}\n").unwrap()];
        assert_eq!(
            body.matches("GetCurrentProcessorNumber").count(),
            1,
            "{body}"
        );
        assert!(body.contains("GetCurrentProcessorNumberEx("), "{body}");
        for old in ["GetThreadGroupAffinity", "thread_affinity("] {
            assert!(!body.contains(old), "{old} in current_processor: {body}");
        }
    }
}
