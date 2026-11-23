//! Disk fill level provider (docs/design/sensors.md section 6.3, DEC-147, SSD-FILL), source `volume`, every 60 s:
//! `disk.fill`, the used share of each physical disk's fixed volumes, for the SSD fill advice (advisor.md D11), and
//! (item 419) `disk.free`, the free bytes of the same volumes together, for the free space advice on the Windows drive
//! (advisor.md D17), from the same space queries.
//!
//! The volumes of a disk are the drive letters of the inventory's `disk.N.volumes` ([`letters_on`], shared with
//! `inventory::disk_volume_items`): the fixed local letters (`perfy_win::volume::fixed_drive_letters`; removable,
//! network, `subst` and optical drives are left out) whose disk extents (`perfy_win::volume::disk_numbers`)
//! include one of the disk's numbers. The fill level is the sum over those letters of size minus free bytes over
//! the sum of their sizes (`GetDiskFreeSpaceExW`, total free bytes whatever the quotas); the free space is the sum of
//! their free bytes. A volume spanning two disks counts on each. A letter whose extents cannot be read is on no disk
//! (as in the inventory). Disks are keyed `disk/<model>/<serial>` exactly as by the PDH provider
//! ([`super::disk::keyed_disks`]) and resolved again at every sample (BC-04). No privilege: zero-access handles and
//! the space query of a drive root.
//!
//! A disk sample is left out (invalid, both series) with a reason ([`NoFill`]): no fixed volume (no flag), or a
//! volume whose space cannot be read (missing, access denied, a locked BitLocker volume) or whose sizes are absurd
//! (no size, more free than size, more than 2^60 bytes): SOURCE_ERROR, and the other disks are still sampled.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::metrics;
use perfy_model::status::ReasonCode;
use perfy_win::volume::{self, Space};

/// Source of the fill level and free space series.
pub const SOURCE: &str = "volume";
/// The fill level series.
pub const METRIC: &str = "disk.fill";
/// The free space series (item 419).
pub const METRIC_FREE: &str = "disk.free";
/// Sampling period: 60 s (a fill level changes over hours; one space query per volume per minute).
const PERIOD_US: i64 = 60_000_000;
/// A volume larger than 2^60 bytes (1 EiB) is no drive (the plausible range of byte sizes, DEC-125).
const MAX_VOLUME_BYTES: u64 = 1 << 60;

/// Why a disk has no fill level this tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoFill {
    /// No fixed volume is on the disk (a raw or data-less disk, or its volumes are on removable media).
    NoVolume,
    /// The space of a volume could not be read: its letter and the error.
    Unreadable { letter: u8, error: perfy_win::Error },
    /// A volume reported sizes no drive has: its letter.
    AbsurdSize { letter: u8 },
    /// The described disk is not found now (removed, or its descriptor cannot be read).
    Gone,
}

impl NoFill {
    /// The flag of the left-out sample: none when the disk simply has no volume, else a source error.
    pub fn flags(&self) -> SampleFlags {
        match self {
            NoFill::NoVolume => SampleFlags::NONE,
            NoFill::Unreadable { .. } | NoFill::AbsurdSize { .. } | NoFill::Gone => {
                SampleFlags::SOURCE_ERROR
            }
        }
    }
}

/// The letters of the volumes on a disk answering at `numbers`, in letter order, each once: every upper-case
/// letter of `volumes` (letter, disk numbers of its extents) with an extent on one of them.
pub fn letters_on(numbers: &[u32], volumes: &[(u8, Vec<u32>)]) -> Vec<u8> {
    let mut letters: Vec<u8> = volumes
        .iter()
        .filter(|(l, on)| l.is_ascii_uppercase() && on.iter().any(|n| numbers.contains(n)))
        .map(|(l, _)| *l)
        .collect();
    letters.sort_unstable();
    letters.dedup();
    letters
}

/// What one disk's volumes give at one tick: their used share and their free bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    /// The used share of the volumes together (0 to 1), `disk.fill`.
    pub fill: f64,
    /// The free bytes of the volumes together, `disk.free` (item 419).
    pub free: f64,
}

/// The used share (0 to 1) and the free bytes of the volumes `letters`, from `space` of each; the first volume that
/// cannot be read or has absurd sizes leaves the whole disk out (a share or a free space of the other volumes would
/// not be the disk's).
pub fn level(
    letters: &[u8],
    space: impl Fn(u8) -> Result<Space, perfy_win::Error>,
) -> Result<Level, NoFill> {
    if letters.is_empty() {
        return Err(NoFill::NoVolume);
    }
    let (mut used, mut total, mut free) = (0u128, 0u128, 0u128);
    for &letter in letters {
        let s = space(letter).map_err(|error| NoFill::Unreadable { letter, error })?;
        if s.total == 0 || s.total > MAX_VOLUME_BYTES || s.free > s.total {
            return Err(NoFill::AbsurdSize { letter });
        }
        // At most 26 letters of at most 2^60 bytes each: the u128 sums cannot overflow; checked all the same.
        let volume_used = u128::from(s.total.saturating_sub(s.free));
        used = used
            .checked_add(volume_used)
            .ok_or(NoFill::AbsurdSize { letter })?;
        total = total
            .checked_add(u128::from(s.total))
            .ok_or(NoFill::AbsurdSize { letter })?;
        free = free
            .checked_add(u128::from(s.free))
            .ok_or(NoFill::AbsurdSize { letter })?;
    }
    // The sums are below 2^65, exact enough in f64 for a share on a 0.1 % grid and for bytes on a 1 MiB grid.
    Ok(Level {
        fill: used as f64 / total as f64,
        free: free as f64,
    })
}

/// The used share (0 to 1) of the volumes `letters` ([`level`]).
pub fn fill(
    letters: &[u8],
    space: impl Fn(u8) -> Result<Space, perfy_win::Error>,
) -> Result<f64, NoFill> {
    level(letters, space).map(|l| l.fill)
}

/// One disk found now: its entity and the letters of its fixed volumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub entity: EntityKey,
    pub letters: Vec<u8>,
}

/// Every physical disk with the letters of its fixed volumes (none for a disk without one).
fn survey() -> Vec<Found> {
    let volumes: Vec<(u8, Vec<u32>)> = volume::fixed_drive_letters()
        .into_iter()
        .filter_map(|l| volume::disk_numbers(l).ok().map(|n| (l, n)))
        .collect();
    super::disk::keyed_disks()
        .into_iter()
        .map(|(entity, d)| Found {
            entity,
            letters: letters_on(&d.numbers, &volumes),
        })
        .collect()
}

/// The entities of `found` that have a fixed volume: the disks the provider describes.
fn with_volumes(found: &[Found]) -> Vec<EntityKey> {
    found
        .iter()
        .filter(|f| !f.letters.is_empty())
        .map(|f| f.entity.clone())
        .collect()
}

/// The sample of each described disk from the disks found now: its fill level and free space, or why it is left out.
pub fn samples(
    described: &[EntityKey],
    found: &[Found],
    space: impl Fn(u8) -> Result<Space, perfy_win::Error>,
) -> Vec<Result<Level, NoFill>> {
    described
        .iter()
        .map(|e| match found.iter().find(|f| f.entity == *e) {
            Some(f) => level(&f.letters, &space),
            None => Err(NoFill::Gone),
        })
        .collect()
}

/// The fill level and the free space of every physical disk with a fixed volume. The series are described as the
/// fill level of each disk, then the free space of each disk, in the same disk order: the samples of disk `i` are at
/// `i` and at `i` plus the number of disks.
pub struct DiskFill {
    disks: Vec<EntityKey>,
    /// Why each disk's last sample was left out (`None`: it was written), for tests and diagnostics.
    reasons: Vec<Option<NoFill>>,
    /// The set was rebuilt after a tick found a disk with a volume not described (BC-460).
    changed: bool,
}

impl DiskFill {
    /// The provider: `Unavailable{NotPresent}` when no disk has a fixed volume.
    pub fn new() -> Result<DiskFill, ProviderError> {
        Self::of(&survey())
    }

    fn of(found: &[Found]) -> Result<DiskFill, ProviderError> {
        let disks = with_volumes(found);
        if disks.is_empty() {
            return Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no physical disk with a fixed volume".to_owned(),
            });
        }
        Ok(DiskFill {
            reasons: vec![None; disks.len()],
            disks,
            changed: false,
        })
    }

    /// Why each described disk's last sample was left out, in description order.
    pub fn reasons(&self) -> &[Option<NoFill>] {
        &self.reasons
    }

    /// Writes one tick from the disks found now and the space query `space`.
    fn write(
        &mut self,
        found: &[Found],
        space: impl Fn(u8) -> Result<Space, perfy_win::Error>,
        out: &mut FrameWriter,
    ) {
        let results = samples(&self.disks, found, space);
        self.reasons = results.iter().map(|r| r.as_ref().err().cloned()).collect();
        // The free space of disk `i` follows the fill levels of every disk ([`DiskFill`]).
        let n = results.len();
        for (i, r) in results.iter().enumerate() {
            let free_at = n.saturating_add(i);
            match r {
                Ok(l) => {
                    out.put(i, l.fill);
                    out.put(free_at, l.free);
                }
                Err(why) => {
                    out.invalid(i, why.flags());
                    out.invalid(free_at, why.flags());
                }
            }
        }
        // A disk with a volume found but not described: rebuilt after the tick is written (BC-460); the
        // runtime describes again before the next.
        let mine = with_volumes(found);
        if super::adds_entity(&self.disks, &mine) {
            self.reasons = vec![None; mine.len()];
            self.disks = mine;
            self.changed = true;
        }
    }
}

impl Provider for DiskFill {
    fn source(&self) -> &str {
        SOURCE
    }

    /// The fill level of each disk, then the free space of each disk (item 419), in the same disk order.
    fn describe(&self) -> Vec<SeriesDesc> {
        [METRIC, METRIC_FREE]
            .into_iter()
            .flat_map(|metric| {
                self.disks
                    .iter()
                    .filter_map(move |e| metrics::desc(metric, e.clone(), SOURCE).ok())
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence {
            period_us: PERIOD_US,
            lane: Lane::Slow,
        }
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let found = survey();
        self.write(&found, volume::letter_space, out);
        Ok(())
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if *event == RuntimeEvent::DeviceChange {
            let mine = with_volumes(&survey());
            if mine.is_empty() {
                return;
            }
            self.reasons = vec![None; mine.len()];
            self.disks = mine;
            self.changed = false;
        }
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// `crate::provider::Factory` for the fill level provider.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(DiskFill::new()?))
}

#[cfg(test)]
#[path = "disk_fill_tests.rs"]
mod tests;
