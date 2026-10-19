//! EDID parsing for the inventory (docs/design/sensors.md section 12): identification (manufacturer and
//! product code), the monitor name, the detailed timings of the base block and of CTA-861 extensions, and the
//! display range limits.
//!
//! The serial number fields (bytes 12-15 and the 0xFF descriptor) are never read.
//!
//! Variable refresh rate: a range limits descriptor marked "range limits only" (byte 10 = 0x01, EDID 1.2 or
//! later) whose vertical range spans more than 10 Hz is taken as the adaptive-sync range, the rule the Linux
//! amdgpu driver applies to DisplayPort monitors (`amdgpu_dm_update_freesync_caps`). HDMI vendor blocks (HDMI
//! Forum VRR, AMD FreeSync over HDMI) and DisplayID adaptive-sync blocks are not parsed *(open point)*.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

/// EDID block size.
pub const BLOCK: usize = 128;
const HEADER: [u8; 8] = [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];
/// Offsets of the four 18-byte descriptors of the base block.
const DESCRIPTORS: [usize; 4] = [54, 72, 90, 108];
const DESCRIPTOR_LEN: usize = 18;
/// CTA-861 extension tag.
const CTA_TAG: u8 = 0x02;
/// Display descriptor tags.
const TAG_NAME: u8 = 0xFC;
const TAG_RANGE: u8 = 0xFD;
/// Vertical spans of a "range limits only" descriptor up to this many hertz are not counted as VRR.
const VRR_MIN_SPAN_HZ: u16 = 10;

/// One detailed timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    pub width: u32,
    pub height: u32,
    /// Vertical refresh in millihertz.
    pub refresh_mhz: u32,
}

/// The display range limits descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeLimits {
    pub v_min_hz: u16,
    pub v_max_hz: u16,
    /// Byte 10 = 0x01: "range limits only" (no timing formula).
    pub range_only: bool,
}

/// The parsed facts of one EDID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edid {
    /// Three-letter PNP manufacturer id.
    pub manufacturer: String,
    pub product: u16,
    pub version: u8,
    pub revision: u8,
    /// The monitor name descriptor, printable ASCII only.
    pub name: Option<String>,
    /// The first detailed timing of the base block (the preferred mode).
    pub preferred: Option<Timing>,
    /// Every progressive detailed timing, base block and CTA extensions, in order.
    pub timings: Vec<Timing>,
    pub range: Option<RangeLimits>,
}

fn byte(b: &[u8], i: usize) -> Option<u32> {
    b.get(i).copied().map(u32::from)
}

/// A detailed timing descriptor; `None` for a display descriptor (pixel clock 0), an interlaced timing or a
/// zero total.
pub fn parse_timing(d: &[u8]) -> Option<Timing> {
    let clock_10khz = byte(d, 0)? | (byte(d, 1)? << 8);
    if clock_10khz == 0 {
        return None;
    }
    let h_active = byte(d, 2)? | ((byte(d, 4)? & 0xF0) << 4);
    let h_blank = byte(d, 3)? | ((byte(d, 4)? & 0x0F) << 8);
    let v_active = byte(d, 5)? | ((byte(d, 7)? & 0xF0) << 4);
    let v_blank = byte(d, 6)? | ((byte(d, 7)? & 0x0F) << 8);
    if byte(d, 17)? & 0x80 != 0 {
        return None; // interlaced
    }
    let total = u64::from(h_active.checked_add(h_blank)?)
        .checked_mul(u64::from(v_active.checked_add(v_blank)?))?;
    if total == 0 || h_active == 0 || v_active == 0 {
        return None;
    }
    let clock_hz = u64::from(clock_10khz).checked_mul(10_000)?;
    let refresh_mhz = clock_hz.checked_mul(1000)?.checked_div(total)?;
    Some(Timing {
        width: h_active,
        height: v_active,
        refresh_mhz: u32::try_from(refresh_mhz).ok()?,
    })
}

/// The range limits of a 0xFD descriptor (EDID 1.4 offsets: byte 4 bits 0-1 add 255 to the minimum and
/// maximum vertical rates).
fn parse_range(d: &[u8]) -> Option<RangeLimits> {
    let flags = d.get(4).copied()?;
    let add = |bit: u8| if flags & bit != 0 { 255u16 } else { 0 };
    let v_min_hz = u16::from(d.get(5).copied()?).checked_add(add(0x01))?;
    let v_max_hz = u16::from(d.get(6).copied()?).checked_add(add(0x02))?;
    Some(RangeLimits {
        v_min_hz,
        v_max_hz,
        range_only: d.get(10).copied()? == 0x01,
    })
}

/// The text of a 0xFC name descriptor: bytes 5-17 up to the first line feed, printable ASCII, trimmed.
fn parse_name(d: &[u8]) -> Option<String> {
    let text: String = d
        .get(5..DESCRIPTOR_LEN)?
        .iter()
        .take_while(|&&c| c != 0x0A && c != 0)
        .filter(|c| c.is_ascii_graphic() || **c == b' ')
        .map(|&c| char::from(c))
        .collect();
    let text = text.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn manufacturer(b: &[u8]) -> Option<String> {
    let v = (u16::from(b.get(8).copied()?) << 8) | u16::from(b.get(9).copied()?);
    let letter = |shift: u16| -> Option<char> {
        let n = u8::try_from((v >> shift) & 0x1F).ok()?;
        if !(1..=26).contains(&n) {
            return None;
        }
        Some(char::from(b'A'.checked_add(n.checked_sub(1)?)?))
    };
    Some([letter(10)?, letter(5)?, letter(0)?].iter().collect())
}

/// The detailed timings of a CTA-861 extension block (from the offset in byte 2 to the end of the block).
fn cta_timings(block: &[u8]) -> Vec<Timing> {
    let Some(start) = block.get(2).map(|&d| usize::from(d)) else {
        return Vec::new();
    };
    if start < 4 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut at = start;
    while let Some(end) = at.checked_add(DESCRIPTOR_LEN) {
        let Some(d) = block.get(at..end) else { break };
        if end > BLOCK.saturating_sub(1)
            || d.first().copied() == Some(0) && d.get(1).copied() == Some(0)
        {
            break;
        }
        if let Some(t) = parse_timing(d) {
            out.push(t);
        }
        at = end;
    }
    out
}

/// Parses an EDID; `None` when the header, the length or the base-block checksum is wrong.
pub fn parse(b: &[u8]) -> Option<Edid> {
    let base = b.get(..BLOCK)?;
    if base.get(..8)? != HEADER {
        return None;
    }
    if base.iter().fold(0u8, |s, &x| s.wrapping_add(x)) != 0 {
        return None;
    }
    let mut edid = Edid {
        manufacturer: manufacturer(base)?,
        product: u16::from_le_bytes([*base.get(10)?, *base.get(11)?]),
        version: *base.get(18)?,
        revision: *base.get(19)?,
        name: None,
        preferred: None,
        timings: Vec::new(),
        range: None,
    };
    for (i, &at) in DESCRIPTORS.iter().enumerate() {
        let d = base.get(at..at.checked_add(DESCRIPTOR_LEN)?)?;
        if let Some(t) = parse_timing(d) {
            if i == 0 {
                edid.preferred = Some(t);
            }
            edid.timings.push(t);
            continue;
        }
        if d.first().copied() != Some(0) || d.get(1).copied() != Some(0) {
            continue; // an interlaced or invalid detailed timing
        }
        match d.get(3).copied() {
            Some(TAG_NAME) => edid.name = parse_name(d),
            Some(TAG_RANGE) => edid.range = parse_range(d),
            _ => {} // the 0xFF serial descriptor and the others are not read
        }
    }
    let extensions = usize::from(*base.get(126)?);
    for k in 1..=extensions {
        let start = k.checked_mul(BLOCK)?;
        let Some(block) = b.get(start..start.checked_add(BLOCK)?) else {
            break;
        };
        if block.first().copied() == Some(CTA_TAG) {
            edid.timings.extend(cta_timings(block));
        }
    }
    Some(edid)
}

impl Edid {
    /// The adaptive-sync range (minimum, maximum hertz), by the rule of the module documentation.
    pub fn vrr_range(&self) -> Option<(u16, u16)> {
        let r = self.range?;
        let modern = self.version > 1 || (self.version == 1 && self.revision >= 2);
        (modern && r.range_only && r.v_max_hz.saturating_sub(r.v_min_hz) > VRR_MIN_SPAN_HZ)
            .then_some((r.v_min_hz, r.v_max_hz))
    }

    /// The distinct refresh rates of the detailed timings, highest first, in millihertz rounded to 10 mHz.
    pub fn refresh_rates_mhz(&self) -> Vec<u32> {
        let mut r: Vec<u32> = self
            .timings
            .iter()
            .map(|t| (t.refresh_mhz.saturating_add(5) / 10).saturating_mul(10))
            .collect();
        r.sort_unstable_by(|a, b| b.cmp(a));
        r.dedup();
        r
    }
}

#[cfg(test)]
#[path = "edid_tests.rs"]
mod tests;
