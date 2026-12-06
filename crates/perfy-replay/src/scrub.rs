//! Scrubbing a recorded trace before it is committed (docs/dev/testing.md §5, tests/fixtures/traces/README.md):
//! machine identifiers are replaced by placeholders, process image names outside a short list of Windows and
//! toolchain names become `appNN.exe`, and the trace can be cut to some series and a time window.
//!
//! - Entity keys: a GPU keeps its PCI vendor and device ids and gets placeholder subsystem, revision and instance
//!   parts; a disk keeps its model and gets the serial `SERIAL-n`; a network interface gets the GUID
//!   `{00000000-0000-0000-0000-00000000000n}`. CPU, memory, system and chip keys carry no identifier and stay.
//!   The same key always gets the same placeholder, numbered in order of first appearance.
//! - Process rows: image names in [`KEPT_IMAGES`] stay (empty for the idle process); others are renamed in order
//!   of first appearance. PIDs, creation times and resource values stay.
//! - Selection: series whose metric (and entity, when given) is in the keep list; frames before the window end.
//!   Groups without a kept series and frames left without a sample are dropped with their process rows (the
//!   process rows ride on the 1 s frames, so keep a 1 s series to keep them).
//!
//! The output is written as a new trace (the current format version, [`crate::trace::FORMAT_VERSION`]) with the
//! caller's note; the input is read as a stream,
//! so memory stays bounded by the trace's record caps. `cargo xtask leakcheck` still checks the result before a
//! commit; the identifiers of this machine must not appear in it.

use crate::trace::{TraceError, TraceHeader, TraceReader, TraceSeries, TraceWriter};
use perfy_model::frame::GroupId;
use perfy_model::identity::{EntityKey, SeriesId, unescape_part};
use perfy_model::time::Timestamp;
use perfy_wire::codec::EncodeError;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::sync::Arc;

/// Image names kept as they are: Windows processes and the toolchain, which say nothing about the user.
pub const KEPT_IMAGES: &[&str] = &[
    "",
    "System",
    "Registry",
    "Secure System",
    "Memory Compression",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "svchost.exe",
    "dwm.exe",
    "explorer.exe",
    "fontdrvhost.exe",
    "conhost.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "MsMpEng.exe",
    "SearchIndexer.exe",
    "RuntimeBroker.exe",
    "taskhostw.exe",
    "sihost.exe",
    "audiodg.exe",
    "spoolsv.exe",
    "WmiPrvSE.exe",
    "dllhost.exe",
    "cargo.exe",
    "rustc.exe",
    "link.exe",
    "cl.exe",
    "perfy-collector.exe",
];

/// What to keep and the note of the scrubbed trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubOptions {
    /// The header note of the output (printable ASCII, 1 to 256 bytes).
    pub note: String,
    /// Series to keep, as (metric, entity key or `None` for every entity); empty keeps every series.
    pub keep: Vec<(String, Option<String>)>,
    /// Keep the frames of the first `seconds` after the first frame; `None` keeps all.
    pub seconds: Option<u64>,
}

/// What a scrub did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScrubReport {
    pub series_in: usize,
    pub series_out: usize,
    pub frames_in: u64,
    pub frames_out: u64,
    pub sections_out: u64,
    /// Entity keys replaced by placeholders.
    pub entities_replaced: usize,
    /// Distinct image names renamed.
    pub images_renamed: usize,
}

/// Placeholders, numbered in order of first appearance.
#[derive(Default)]
struct Renames {
    entities: BTreeMap<EntityKey, EntityKey>,
    gpus: usize,
    disks: usize,
    nets: usize,
    images: BTreeMap<String, Arc<str>>,
}

fn invalid(what: &'static str) -> TraceError {
    TraceError::Encode(EncodeError::Invalid(what))
}

impl Renames {
    fn entity(&mut self, key: &EntityKey) -> Result<EntityKey, TraceError> {
        if let Some(known) = self.entities.get(key) {
            return Ok(known.clone());
        }
        let text = key.as_str();
        let parts: Vec<&str> = text.split('/').collect();
        let bad = |_| invalid("entity key that cannot be rebuilt with a placeholder");
        let renamed = match parts.as_slice() {
            ["gpu", id] => {
                self.gpus = self.gpus.saturating_add(1);
                let id = unescape_part(id).unwrap_or_default();
                let ven_dev: String = match id.strip_prefix(r"PCI\") {
                    Some(rest) => rest.split('&').take(2).collect::<Vec<_>>().join("&"),
                    None => String::new(),
                };
                let ven_dev = if ven_dev.starts_with("VEN_") && ven_dev.contains("&DEV_") {
                    ven_dev
                } else {
                    "VEN_0000&DEV_0000".to_owned()
                };
                EntityKey::gpu(&format!(
                    r"PCI\{ven_dev}&SUBSYS_00000000&REV_00\0&0&0&{:08X}",
                    self.gpus
                ))
                .map_err(bad)?
            }
            ["disk", model, _serial] => {
                self.disks = self.disks.saturating_add(1);
                let model = unescape_part(model).unwrap_or_else(|| "Disk".to_owned());
                EntityKey::disk(&model, &format!("SERIAL-{}", self.disks)).map_err(bad)?
            }
            ["net", _] => {
                self.nets = self.nets.saturating_add(1);
                EntityKey::net(&format!("{{00000000-0000-0000-0000-{:012x}}}", self.nets))
                    .map_err(bad)?
            }
            _ => key.clone(),
        };
        self.entities.insert(key.clone(), renamed.clone());
        Ok(renamed)
    }

    fn image(&mut self, image: &Arc<str>) -> Arc<str> {
        if KEPT_IMAGES.contains(&&**image) {
            return Arc::clone(image);
        }
        let next = self.images.len().saturating_add(1);
        Arc::clone(
            self.images
                .entry(image.to_string())
                .or_insert_with(|| Arc::from(format!("app{next:02}.exe"))),
        )
    }
}

fn kept(options: &ScrubOptions, s: &TraceSeries) -> bool {
    options.keep.is_empty()
        || options.keep.iter().any(|(metric, entity)| {
            metric == s.desc.key.metric.as_str()
                && entity
                    .as_deref()
                    .is_none_or(|e| e == s.desc.key.entity.as_str())
        })
}

/// Reads the trace in `input`, writes the scrubbed trace to `output` and returns what was done.
pub fn scrub<R: Read, W: Write>(
    input: R,
    output: W,
    options: &ScrubOptions,
) -> Result<(ScrubReport, W), TraceError> {
    let mut reader = TraceReader::new(input)?;
    let header = reader.header().clone();
    let mut renames = Renames::default();
    let mut report = ScrubReport {
        series_in: header.series.len(),
        ..ScrubReport::default()
    };
    let mut series = Vec::new();
    for s in header.series.iter().filter(|s| kept(options, s)) {
        let mut desc = s.desc.clone();
        desc.key.entity = renames.entity(&s.desc.key.entity)?;
        series.push(TraceSeries {
            id: s.id,
            group: s.group,
            desc,
        });
    }
    report.series_out = series.len();
    report.entities_replaced = renames
        .entities
        .iter()
        .filter(|(from, to)| from != to)
        .count();
    let kept_ids: BTreeMap<SeriesId, GroupId> = series.iter().map(|s| (s.id, s.group)).collect();
    let groups_in_use: BTreeSet<GroupId> = kept_ids.values().copied().collect();
    let out_header = TraceHeader {
        origin: header.origin,
        note: options.note.clone(),
        groups: header
            .groups
            .iter()
            .filter(|g| groups_in_use.contains(&g.id))
            .copied()
            .collect(),
        series,
    };
    let mut writer = TraceWriter::new(output, &out_header)?;
    let mut end: Option<Timestamp> = None;
    while let Some(mut entry) = reader.next_entry()? {
        report.frames_in = report.frames_in.saturating_add(1);
        let window_end = *end.get_or_insert_with(|| {
            let span = options
                .seconds
                .and_then(|s| i64::try_from(s).ok())
                .map_or(i64::MAX, |s| s.saturating_mul(1_000_000));
            entry
                .frame
                .tick
                .checked_add_micros(span)
                .unwrap_or(Timestamp::from_micros(i64::MAX))
        });
        if entry.frame.tick >= window_end {
            continue;
        }
        entry
            .frame
            .samples
            .retain(|(id, _)| kept_ids.contains_key(id));
        if entry.frame.samples.is_empty() {
            continue;
        }
        if let Some(section) = &mut entry.processes {
            for row in &mut section.data.rows {
                row.image = renames.image(&row.image);
            }
        }
        writer.write_entry(&entry.frame, entry.processes.as_ref())?;
        report.frames_out = report.frames_out.saturating_add(1);
        if entry.processes.is_some() {
            report.sections_out = report.sections_out.saturating_add(1);
        }
    }
    report.images_renamed = renames.images.len();
    let output = writer.finish()?;
    Ok((report, output))
}
