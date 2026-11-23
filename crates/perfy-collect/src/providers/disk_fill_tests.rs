#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::time::{QpcInstant, Timestamp};
use perfy_testkit::check;
use perfy_win::Error;

const GB: u64 = 1_000_000_000;
/// `ERROR_ACCESS_DENIED`, `ERROR_PATH_NOT_FOUND` (winerror.h).
const ACCESS_DENIED: u32 = 5;
const PATH_NOT_FOUND: u32 = 3;

fn space(total: u64, free: u64) -> Space {
    Space {
        available: free,
        total,
        free,
    }
}

fn entity(model: &str, serial: &str) -> EntityKey {
    EntityKey::disk(model, serial).unwrap()
}

fn found(e: &EntityKey, letters: &[u8]) -> Found {
    Found {
        entity: e.clone(),
        letters: letters.to_vec(),
    }
}

/// C: 1 000 GB with 400 GB free, D: 1 000 GB with 200 GB free, E: refused, F: missing, Z: absurd.
fn drives(letter: u8) -> Result<Space, Error> {
    match letter {
        b'C' => Ok(space(1_000 * GB, 400 * GB)),
        b'D' => Ok(space(1_000 * GB, 200 * GB)),
        b'E' => Err(Error::win32("GetDiskFreeSpaceExW", ACCESS_DENIED)),
        b'F' => Err(Error::win32("GetDiskFreeSpaceExW", PATH_NOT_FOUND)),
        _ => Ok(space(0, 0)),
    }
}

/// LD-02 (BC-2300): the window waits for a first fill sample by the period the catalogue's table gives
/// (`perfy_model::metrics::SLOW_SOURCES`).
#[test]
fn the_fill_cadence_is_the_one_the_window_waits_for() {
    assert_eq!(
        perfy_model::metrics::slow_period_us(SOURCE),
        Some(PERIOD_US)
    );
}

#[test]
fn the_fill_is_the_used_share_of_the_disks_volumes() {
    assert_eq!(fill(b"C", drives), Ok(0.6));
    assert_eq!(fill(b"CD", drives), Ok(0.7), "1 400 GB used of 2 000 GB");
}

/// Item 419: the free space is the sum of the free bytes of the disk's volumes, read by the same space queries as the
/// fill level.
#[test]
fn the_free_space_is_the_free_bytes_of_the_disks_volumes_together() {
    assert_eq!(
        level(b"C", drives),
        Ok(Level {
            fill: 0.6,
            free: (400 * GB) as f64
        })
    );
    assert_eq!(
        level(b"CD", drives),
        Ok(Level {
            fill: 0.7,
            free: (600 * GB) as f64
        }),
        "400 GB and 200 GB free"
    );
    // A full volume has no free byte, an empty one is free in full: no other value stands in for them.
    assert_eq!(level(b"C", |_| Ok(space(GB, 0))).map(|l| l.free), Ok(0.0));
    assert_eq!(
        level(b"C", |_| Ok(space(GB, GB))).map(|l| l.free),
        Ok(GB as f64)
    );
}

#[test]
fn a_disk_without_a_fixed_volume_has_no_sample_and_no_flag() {
    let r = fill(&[], drives);
    assert_eq!(r, Err(NoFill::NoVolume));
    assert_eq!(r.unwrap_err().flags(), SampleFlags::NONE);
}

/// AGENTS.md §15: a volume whose space cannot be read (access denied, a missing volume) leaves the disk's sample
/// out with its letter and error, flagged as a source error; it is never a fill of the other volumes.
#[test]
fn an_unreadable_volume_leaves_the_sample_out_with_its_reason() {
    for (letters, letter, code) in [
        (&b"CE"[..], b'E', ACCESS_DENIED),
        (b"FC", b'F', PATH_NOT_FOUND),
    ] {
        let r = fill(letters, drives);
        assert_eq!(
            r,
            Err(NoFill::Unreadable {
                letter,
                error: Error::win32("GetDiskFreeSpaceExW", code)
            })
        );
        assert_eq!(r.unwrap_err().flags(), SampleFlags::SOURCE_ERROR);
    }
}

#[test]
fn absurd_sizes_leave_the_sample_out() {
    let cases = [
        space(0, 0),
        space(10 * GB, 11 * GB),
        space(u64::MAX, 0),
        space((1 << 60) + 1, 0),
    ];
    for s in cases {
        let r = fill(b"C", |_| Ok(s));
        assert_eq!(r, Err(NoFill::AbsurdSize { letter: b'C' }), "{s:?}");
        assert_eq!(r.unwrap_err().flags(), SampleFlags::SOURCE_ERROR);
        // Item 419: no free space either, never the free bytes the volume claimed.
        assert_eq!(
            level(b"C", |_| Ok(s)),
            Err(NoFill::AbsurdSize { letter: b'C' })
        );
    }
    // The largest plausible volume, full or empty, is a share.
    assert_eq!(fill(b"C", |_| Ok(space(1 << 60, 0))), Ok(1.0));
    assert_eq!(fill(b"C", |_| Ok(space(1 << 60, 1 << 60))), Ok(0.0));
}

/// Any sizes give a share in 0-1 or a reason, never a panic, NaN or out-of-range value.
#[test]
fn any_sizes_give_a_share_or_a_reason() {
    check("disk-fill-sizes", 20_000, |rng, _| {
        let n = rng.below(27) as usize;
        let sizes: Vec<(u64, u64)> = (0..n)
            .map(|_| {
                let pick = |rng: &mut perfy_testkit::Rng| match rng.below(4) {
                    0 => 0,
                    1 => u64::MAX - rng.below(4),
                    2 => 1 << 60,
                    _ => rng.below(u64::MAX),
                };
                (pick(rng), pick(rng))
            })
            .collect();
        let letters: Vec<u8> = (0..n).map(|i| b'A' + i as u8 % 26).collect();
        let r = level(&letters, |l| {
            let (t, f) = sizes[letters.iter().position(|x| *x == l).unwrap()];
            Ok(space(t, f))
        });
        // Item 419: the free space is a byte count no larger than the volumes' sizes together (summed exactly, then
        // converted, as the provider does: the conversion keeps the order).
        let total = letters
            .iter()
            .map(|l| u128::from(sizes[letters.iter().position(|x| x == l).unwrap()].0))
            .sum::<u128>() as f64;
        match r {
            Ok(v) if !(0.0..=1.0).contains(&v.fill) => Err(format!("share {v:?} for {sizes:?}")),
            Ok(v) if !(v.free.is_finite() && v.free >= 0.0 && v.free <= total) => {
                Err(format!("free {v:?} for {sizes:?}"))
            }
            Ok(_) | Err(_) => Ok(()),
        }
    });
}

#[test]
fn the_letters_of_a_disk_are_those_with_an_extent_on_it() {
    let volumes = [
        (b'F', vec![0]),
        (b'C', vec![0]),
        (b'D', vec![1, 2]),
        (b'E', vec![1]),
        (b'c', vec![0]),
        (b'G', vec![3]),
    ];
    assert_eq!(letters_on(&[0], &volumes), b"CF");
    assert_eq!(
        letters_on(&[1], &volumes),
        b"DE",
        "a spanned volume on each disk"
    );
    assert_eq!(letters_on(&[2], &volumes), b"D");
    assert_eq!(
        letters_on(&[2, 1], &volumes),
        b"DE",
        "two paths, each letter once"
    );
    assert!(letters_on(&[9], &volumes).is_empty());
}

#[test]
fn only_disks_with_a_fixed_volume_are_described() {
    let (a, b) = (
        entity("Fixture NVMe", "SN-A"),
        entity("Fixture HDD", "SN-B"),
    );
    let p = DiskFill::of(&[found(&a, b"C"), found(&b, &[])]).unwrap();
    let descs = p.describe();
    assert_eq!(descs.len(), 2, "the fill level and the free space");
    assert_eq!(descs[0].key.entity, a);
    assert_eq!(descs[0].key.metric.as_str(), METRIC);
    assert_eq!(descs[0].key.source.as_str(), SOURCE);
    assert_eq!(descs[1].key.entity, a);
    assert_eq!(descs[1].key.metric.as_str(), METRIC_FREE);
    assert_eq!(descs[1].key.source.as_str(), SOURCE);
    assert_eq!(p.cadence().period_us, 60_000_000);
    assert_eq!(p.cadence().lane, Lane::Slow);
}

/// Item 419: the fill levels of the disks come first and their free space follows in the same disk order, so that the
/// samples of disk `i` are at `i` and at `i` plus the number of disks.
#[test]
fn the_free_space_of_each_disk_follows_the_fill_levels() {
    let (a, b) = (
        entity("Fixture NVMe", "SN-A"),
        entity("Fixture SSD", "SN-B"),
    );
    let mut p = DiskFill::of(&[found(&a, b"C"), found(&b, b"D")]).unwrap();
    let keys: Vec<(String, EntityKey)> = p
        .describe()
        .into_iter()
        .map(|d| (d.key.metric.as_str().to_owned(), d.key.entity))
        .collect();
    assert_eq!(
        keys,
        [
            (METRIC.to_owned(), a.clone()),
            (METRIC.to_owned(), b.clone()),
            (METRIC_FREE.to_owned(), a.clone()),
            (METRIC_FREE.to_owned(), b.clone()),
        ]
    );
    let mut out = FrameWriter::new();
    p.write(&[found(&a, b"C"), found(&b, b"D")], drives, &mut out);
    assert_eq!(
        out.entries(),
        &[
            (0, Some(0.6), SampleFlags::NONE),
            (2, Some((400 * GB) as f64), SampleFlags::NONE),
            (1, Some(0.8), SampleFlags::NONE),
            (3, Some((200 * GB) as f64), SampleFlags::NONE),
        ]
    );
}

#[test]
fn no_disk_with_a_fixed_volume_makes_the_source_unavailable() {
    let a = entity("Fixture NVMe", "SN-A");
    for set in [vec![], vec![found(&a, &[])]] {
        assert!(matches!(
            DiskFill::of(&set),
            Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                ..
            })
        ));
    }
}

/// One disk whose volume is refused leaves only its own sample out; the other disks are written.
#[test]
fn a_failing_disk_leaves_the_other_disks_sampled() {
    let (a, b, c) = (
        entity("Fixture NVMe", "SN-A"),
        entity("Fixture SSD", "SN-B"),
        entity("Fixture HDD", "SN-C"),
    );
    let mut p = DiskFill::of(&[found(&a, b"C"), found(&b, b"E"), found(&c, b"D")]).unwrap();
    let mut out = FrameWriter::new();
    // Disk c is gone this tick.
    p.write(&[found(&a, b"C"), found(&b, b"E")], drives, &mut out);
    // Item 419: each left-out disk leaves out its free space as well (at its index plus 3), never a 0.
    assert_eq!(
        out.entries(),
        &[
            (0, Some(0.6), SampleFlags::NONE),
            (3, Some((400 * GB) as f64), SampleFlags::NONE),
            (1, None, SampleFlags::SOURCE_ERROR),
            (4, None, SampleFlags::SOURCE_ERROR),
            (2, None, SampleFlags::SOURCE_ERROR),
            (5, None, SampleFlags::SOURCE_ERROR),
        ]
    );
    assert_eq!(p.reasons()[0], None);
    assert!(matches!(
        p.reasons()[1],
        Some(NoFill::Unreadable { letter: b'E', .. })
    ));
    assert_eq!(p.reasons()[2], Some(NoFill::Gone));
    assert!(!p.description_changed());
}

/// BC-460: a disk with a volume that appears after the description is described before the next tick.
#[test]
fn a_new_disk_with_a_volume_is_described_after_the_tick() {
    let (a, b) = (
        entity("Fixture NVMe", "SN-A"),
        entity("Fixture SSD", "SN-B"),
    );
    let mut p = DiskFill::of(&[found(&a, b"C")]).unwrap();
    let mut out = FrameWriter::new();
    p.write(&[found(&a, b"C"), found(&b, b"D")], drives, &mut out);
    assert_eq!(
        out.entries().len(),
        2,
        "the tick keeps the described indexes (one disk's fill level and free space)"
    );
    assert!(p.description_changed());
    assert_eq!(p.describe().len(), 4);
    out.clear();
    p.write(&[found(&a, b"C"), found(&b, b"D")], drives, &mut out);
    assert_eq!(out.entries()[2], (1, Some(0.8), SampleFlags::NONE));
    assert_eq!(
        out.entries()[3],
        (3, Some((200 * GB) as f64), SampleFlags::NONE)
    );
}

#[test]
fn every_row_of_the_provider_is_in_the_catalogue() {
    let spec = metrics::spec(METRIC, SOURCE).expect("catalogue row");
    assert_eq!(spec.unit, perfy_model::units::Unit::Ratio);
    assert_eq!(spec.provider, "disk_fill");
    let range = metrics::plausible_range(METRIC).expect("a plausible range");
    assert!(range.contains(0.0) && range.contains(1.0));
    // Item 419: the free space, in bytes on a 1 MiB grid, plausible up to the largest volume.
    let free = metrics::spec(METRIC_FREE, SOURCE).expect("catalogue row");
    assert_eq!(free.unit, perfy_model::units::Unit::Byte);
    assert_eq!(free.provider, "disk_fill");
    assert_eq!(free.resolution, 1_048_576.0);
    let range = metrics::plausible_range(METRIC_FREE).expect("a plausible range");
    assert!(range.contains(0.0) && range.contains((1u64 << 60) as f64));
    assert!(!range.contains(-1.0));
}

// --- os tests ----------------------------------------------------------------------------------------------

/// Any Windows 11 PC: the system disk has a fixed volume, so the provider starts and writes a share for it.
#[test]
fn os_the_system_disk_gets_a_fill_level() {
    let mut p = DiskFill::new().expect("a disk with a fixed volume");
    let n = p.describe().len();
    assert!(n >= 1);
    let mut out = FrameWriter::new();
    let ctx = TickCtx {
        tick: Timestamp::from_secs(0),
        qpc: QpcInstant(0),
        qpc_frequency: 1_000_000_000,
    };
    let t = std::time::Instant::now();
    p.sample(&ctx, &mut out).unwrap();
    eprintln!(
        "disk fill: {n} disks, sample {:.2} ms",
        t.elapsed().as_secs_f64() * 1000.0
    );
    assert_eq!(out.entries().len(), n, "one entry per described disk");
    assert!(
        out.entries()
            .iter()
            .any(|&(_, v, _)| v.is_some_and(|v| (0.0..=1.0).contains(&v))),
        "{:?}",
        p.reasons()
    );
}
