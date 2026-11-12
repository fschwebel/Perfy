//! Memory-module part-number decoder (advisor.md §2): SMBIOS type 17 reports the JEDEC speed only, so the
//! rated overclocking profile (EXPO or XMP speed and CAS latency) comes from the part number.
//!
//! Coverage: the numbering schemes of the five vendors the design names, Samsung's DDR4 modules and Lexar's DDR4
//! laptop modules (221d), restricted to the series whose fields are documented by the vendor's naming guide or
//! product pages. Anything else, including a known
//! prefix with an unexpected field, decodes to `None` ("unknown"): the decoder never guesses. The profile kind
//! is reported only where the part number states it; elsewhere it is [`Profile::Unknown`] while the rated speed
//! and latency are still decoded.
//!
//! | Vendor | Pattern (examples) | Profile |
//! |---|---|---|
//! | Corsair | `CM<series><kit GB>GX<gen>M<modules><letter><speed><C\|Z><CL>[suffix]` (`CMK32GX5M2B6000Z30`) | `Z` EXPO, `C` XMP; series K, H, T, P, W only |
//! | G.Skill | `F5-<speed><letter><CL><tRCD><letter><module GB>GX<modules>-<series>` (`F5-6000J3038F16GX2-TZ5N`); `F4-<speed>C<CL><S\|D\|Q\|O>-<kit GB>G<series>` | DDR5 series TZ5N, FX5 EXPO; TZ5R, TZ5K, TZ5S, RS5 XMP; others unknown |
//! | Kingston | `KF5<speed/100>C<CL><B\|R><colour>[A][E][K<n>]-<GB>` (`KF560C30BBEK2-64`); `KF4...[K<n>]/<GB>`; `KVR<speed/100><form><CL>...-<GB>` | `E` EXPO, else XMP (FURY); ValueRAM JEDEC |
//! | Crucial | `CT[<n>K]<GB>G<speed/100>C<CL><U\|S>5` (`CT32G48C40U5`); `CP[<n>K]<GB>G<speed/100>C<CL>U5[B\|W]` | CT JEDEC; CP with a colour letter EXPO and XMP; CP without unknown |
//! | TeamGroup | `<FF\|FL\|TF\|CTC\|TL>...D<gen><kit GB>G<speed>HC<CL>...` (`FF3D532G6000HC38ADC01`); `TED<gen><GB>G<speed>C<CL>[nn]` | T-Force and T-Create unknown; Elite (TED) JEDEC |
//! | Samsung | `M<378\|386\|391\|392\|393\|471\|474>A<depth><4><0\|3\|4><revision><package><PCB>-C<speed>` (`M471A2K43CB1-CTD`) | JEDEC (DDR4) |
//! | Lexar | `LD4AS<GB>G-B3200GSST` and the reported `LD4AS008G-3200ST`, exact numbers only | JEDEC (DDR4-3200 CL22) |

use std::fmt;

/// The module vendor, from the part-number scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Vendor {
    Corsair,
    GSkill,
    Kingston,
    Crucial,
    TeamGroup,
    Samsung,
    Lexar,
}

impl Vendor {
    pub fn name(self) -> &'static str {
        match self {
            Vendor::Corsair => "Corsair",
            Vendor::GSkill => "G.Skill",
            Vendor::Kingston => "Kingston",
            Vendor::Crucial => "Crucial",
            Vendor::TeamGroup => "TeamGroup",
            Vendor::Samsung => "Samsung",
            Vendor::Lexar => "Lexar",
        }
    }
}

/// The profile the rated speed belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Profile {
    /// AMD EXPO.
    Expo,
    /// Intel XMP.
    Xmp,
    /// Both profiles are programmed.
    ExpoAndXmp,
    /// No overclocking profile: the rated speed is a JEDEC speed.
    Jedec,
    /// The module has a rated speed, but the part number does not say which profile carries it.
    Unknown,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Profile::Expo => "EXPO",
            Profile::Xmp => "XMP",
            Profile::ExpoAndXmp => "EXPO and XMP",
            Profile::Jedec => "JEDEC",
            Profile::Unknown => "profile kind unknown",
        }
    }
}

/// A decoded part number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Part {
    pub vendor: Vendor,
    /// 4 or 5 when the part number states it.
    pub ddr: Option<u8>,
    /// Rated data rate, MT/s.
    pub rated_mts: u32,
    pub cas_latency: Option<u32>,
    /// Size of one module in GB as the vendor writes it (binary: 32 means 32 GiB).
    pub module_gb: Option<u32>,
    /// Modules in the kit.
    pub kit_modules: Option<u32>,
    pub profile: Profile,
}

impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ", self.vendor.name())?;
        match self.ddr {
            Some(g) => write!(f, "DDR{g}-{}", self.rated_mts)?,
            None => write!(f, "{} MT/s", self.rated_mts)?,
        }
        if let Some(cl) = self.cas_latency {
            write!(f, " CL{cl}")?;
        }
        if let Some(gb) = self.module_gb {
            match self.kit_modules {
                Some(n) if n > 1 => write!(f, ", kit of {n} x {gb} GB")?,
                _ => write!(f, ", {gb} GB module")?,
            }
        }
        write!(f, " ({})", self.profile.name())
    }
}

/// A cursor over the ASCII bytes of a part number.
struct Scan<'a> {
    rest: &'a [u8],
}

impl<'a> Scan<'a> {
    fn new(text: &'a str) -> Scan<'a> {
        Scan {
            rest: text.as_bytes(),
        }
    }

    /// Consumes `lit` if the input starts with it.
    fn lit(&mut self, lit: &str) -> Option<()> {
        self.rest = self.rest.strip_prefix(lit.as_bytes())?;
        Some(())
    }

    /// Consumes exactly `n` decimal digits.
    fn digits(&mut self, n: usize) -> Option<u32> {
        let (head, tail) = self.rest.split_at_checked(n)?;
        let v = number(head)?;
        self.rest = tail;
        Some(v)
    }

    /// Consumes 1 to `max` decimal digits (as many as there are).
    fn digits_up_to(&mut self, max: usize) -> Option<u32> {
        let n = self
            .rest
            .iter()
            .take(max)
            .take_while(|b| b.is_ascii_digit())
            .count();
        if n == 0 {
            return None;
        }
        self.digits(n)
    }

    /// Consumes one upper-case letter.
    fn letter(&mut self) -> Option<u8> {
        let (&b, tail) = self.rest.split_first()?;
        if !b.is_ascii_uppercase() {
            return None;
        }
        self.rest = tail;
        Some(b)
    }

    /// Consumes `b` if it comes next.
    fn opt(&mut self, b: u8) -> bool {
        match self.rest.split_first() {
            Some((&c, tail)) if c == b => {
                self.rest = tail;
                true
            }
            _ => false,
        }
    }

    /// The rest, which must be upper-case letters and digits only (a suffix).
    fn suffix(self) -> Option<&'a str> {
        self.rest
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            .then(|| std::str::from_utf8(self.rest).ok())
            .flatten()
    }

    fn end(self) -> Option<()> {
        self.rest.is_empty().then_some(())
    }
}

fn number(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 9 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

/// Decodes `part_number` (SMBIOS strings are space-padded; case is ignored). `None`: unknown.
pub fn decode(part_number: &str) -> Option<Part> {
    let p = part_number.trim().to_ascii_uppercase();
    if p.is_empty() || p.len() > 40 || !p.is_ascii() {
        return None;
    }
    let part = corsair(&p)
        .or_else(|| gskill(&p))
        .or_else(|| kingston(&p))
        .or_else(|| crucial(&p))
        .or_else(|| teamgroup(&p))
        .or_else(|| samsung(&p))
        .or_else(|| lexar(&p))?;
    plausible(&part).then_some(part)
}

/// Rejects decodes whose fields are outside what any DDR4 or DDR5 module has.
fn plausible(p: &Part) -> bool {
    let speed = match p.ddr {
        Some(4) => (1600..=5600).contains(&p.rated_mts),
        Some(5) => (4000..=9600).contains(&p.rated_mts),
        None => (1600..=9600).contains(&p.rated_mts),
        Some(_) => false,
    };
    speed
        && p.cas_latency.is_none_or(|cl| (10..=80).contains(&cl))
        && p.module_gb.is_none_or(|gb| (1..=256).contains(&gb))
        && p.kit_modules.is_none_or(|n| (1..=8).contains(&n))
}

/// Divides a kit size by its module count when it divides evenly.
fn per_module(kit_gb: u32, modules: u32) -> Option<u32> {
    (modules > 0 && kit_gb.checked_rem(modules) == Some(0))
        .then(|| kit_gb.checked_div(modules))
        .flatten()
}

fn corsair(p: &str) -> Option<Part> {
    let mut s = Scan::new(p);
    s.lit("CM")?;
    let series = s.letter()?;
    if !matches!(series, b'K' | b'H' | b'T' | b'P' | b'W') {
        return None;
    }
    let kit_gb = s.digits_up_to(3)?;
    s.lit("GX")?;
    let ddr = s.digits(1)?;
    s.lit("M")?;
    let modules = s.digits(1)?;
    s.letter()?;
    let speed = s.digits(4)?;
    let profile = match s.letter()? {
        b'Z' => Profile::Expo,
        b'C' => Profile::Xmp,
        _ => return None,
    };
    let cl = s.digits(2)?;
    s.suffix()?;
    Some(Part {
        vendor: Vendor::Corsair,
        ddr: Some(u8::try_from(ddr).ok().filter(|g| matches!(g, 4 | 5))?),
        rated_mts: speed,
        cas_latency: Some(cl),
        module_gb: Some(per_module(kit_gb, modules)?),
        kit_modules: Some(modules),
        profile,
    })
}

fn gskill(p: &str) -> Option<Part> {
    if p.starts_with("F5-") {
        let mut s = Scan::new(p);
        s.lit("F5-")?;
        let speed = s.digits(4)?;
        s.letter()?;
        let cl = s.digits(2)?;
        s.digits(2)?;
        s.letter()?;
        let module_gb = s.digits_up_to(3)?;
        s.lit("GX")?;
        let modules = s.digits(1)?;
        s.lit("-")?;
        let series = s.suffix()?;
        let profile = if ["TZ5N", "FX5"].iter().any(|x| series.starts_with(x)) {
            Profile::Expo
        } else if ["TZ5R", "TZ5K", "TZ5S", "RS5"]
            .iter()
            .any(|x| series.starts_with(x))
        {
            Profile::Xmp
        } else {
            Profile::Unknown
        };
        return Some(Part {
            vendor: Vendor::GSkill,
            ddr: Some(5),
            rated_mts: speed,
            cas_latency: Some(cl),
            module_gb: Some(module_gb),
            kit_modules: Some(modules),
            profile,
        });
    }
    let mut s = Scan::new(p);
    s.lit("F4-")?;
    let speed = s.digits(4)?;
    s.lit("C")?;
    let cl = s.digits(2)?;
    let modules = match s.letter()? {
        b'S' => 1,
        b'D' => 2,
        b'Q' => 4,
        b'O' => 8,
        _ => return None,
    };
    s.lit("-")?;
    let kit_gb = s.digits_up_to(3)?;
    s.lit("G")?;
    s.suffix()?;
    Some(Part {
        vendor: Vendor::GSkill,
        ddr: Some(4),
        rated_mts: speed,
        cas_latency: Some(cl),
        module_gb: Some(per_module(kit_gb, modules)?),
        kit_modules: Some(modules),
        profile: Profile::Unknown,
    })
}

fn kingston(p: &str) -> Option<Part> {
    if p.starts_with("KVR") {
        return kingston_valueram(p);
    }
    let mut s = Scan::new(p);
    s.lit("KF")?;
    let ddr = s.digits(1)?;
    if !matches!(ddr, 4 | 5) {
        return None;
    }
    let speed = s.digits(2)?.checked_mul(100)?;
    s.lit("C")?;
    let cl = s.digits(2)?;
    if !matches!(s.letter()?, b'B' | b'R') {
        return None;
    }
    s.letter()?;
    // RGB (A) and EXPO (E) are accepted in either order (KF556C36BBEA-16 has E before A).
    let rgb = s.opt(b'A');
    let expo = s.opt(b'E');
    if !rgb {
        s.opt(b'A');
    }
    let modules = if s.opt(b'K') { s.digits(1)? } else { 1 };
    let separator = if ddr == 5 { "-" } else { "/" };
    s.lit(separator)?;
    let total_gb = s.digits_up_to(3)?;
    s.end()?;
    Some(Part {
        vendor: Vendor::Kingston,
        ddr: Some(u8::try_from(ddr).ok()?),
        rated_mts: speed,
        cas_latency: Some(cl),
        module_gb: Some(per_module(total_gb, modules)?),
        kit_modules: Some(modules),
        profile: if expo { Profile::Expo } else { Profile::Xmp },
    })
}

/// Kingston ValueRAM: `KVR48U40BS8-16`, `KVR32N22S8/8`, `KVR56U46BD8K2-64` (JEDEC only).
fn kingston_valueram(p: &str) -> Option<Part> {
    let mut s = Scan::new(p);
    s.lit("KVR")?;
    let speed = s.digits(2)?.checked_mul(100)?;
    if !matches!(s.letter()?, b'U' | b'S' | b'N' | b'E') {
        return None;
    }
    let cl = s.digits(2)?;
    let (body, total) = std::str::from_utf8(s.rest).ok()?.rsplit_once(['-', '/'])?;
    let total_gb = number(total.as_bytes())?;
    let modules = match body.rsplit_once('K') {
        Some((_, n)) if n.len() == 1 => number(n.as_bytes())?,
        _ => 1,
    };
    if !body
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return None;
    }
    Some(Part {
        vendor: Vendor::Kingston,
        ddr: None,
        rated_mts: speed,
        cas_latency: Some(cl),
        module_gb: Some(per_module(total_gb, modules)?),
        kit_modules: Some(modules),
        profile: Profile::Jedec,
    })
}

fn crucial(p: &str) -> Option<Part> {
    let mut s = Scan::new(p);
    let pro = if p.starts_with("CP") {
        s.lit("CP")?;
        true
    } else {
        s.lit("CT")?;
        false
    };
    let first = s.digits_up_to(3)?;
    let (modules, module_gb) = if s.opt(b'K') {
        (first, s.digits_up_to(3)?)
    } else {
        (1, first)
    };
    s.lit("G")?;
    let speed = s.digits(2)?.checked_mul(100)?;
    s.lit("C")?;
    let cl = s.digits(2)?;
    let form = s.letter()?;
    if !matches!(form, b'U' | b'S') {
        return None;
    }
    s.lit("5")?;
    let profile = match (pro, s.suffix()?) {
        (false, "") => Profile::Jedec,
        (true, "B" | "W") => Profile::ExpoAndXmp,
        (true, "") => Profile::Unknown,
        _ => return None,
    };
    Some(Part {
        vendor: Vendor::Crucial,
        ddr: Some(5),
        rated_mts: speed,
        cas_latency: Some(cl),
        module_gb: Some(module_gb),
        kit_modules: Some(modules),
        profile,
    })
}

fn teamgroup(p: &str) -> Option<Part> {
    if let Some(rest) = p.strip_prefix("TED") {
        // Elite: TED516G5600C4601 (JEDEC, one module).
        let mut s = Scan::new(rest);
        let ddr = s.digits(1)?;
        let gb = s.digits_up_to(3)?;
        s.lit("G")?;
        let speed = s.digits(4)?;
        s.lit("C")?;
        let cl = s.digits(2)?;
        if !s.rest.is_empty() {
            s.digits(2)?;
        }
        s.end()?;
        return Some(Part {
            vendor: Vendor::TeamGroup,
            ddr: Some(u8::try_from(ddr).ok().filter(|g| matches!(g, 4 | 5))?),
            rated_mts: speed,
            cas_latency: Some(cl),
            module_gb: Some(gb),
            kit_modules: Some(1),
            profile: Profile::Jedec,
        });
    }
    if !["FF", "FL", "TF", "CTC", "TL"]
        .iter()
        .any(|x| p.starts_with(x))
    {
        return None;
    }
    // The series code runs up to the first "D4" or "D5" that is followed by the size, "G" and the speed.
    let bytes = p.as_bytes();
    let at = (2..bytes.len()).find(|&i| {
        let tail = bytes.get(i..).unwrap_or_default();
        (tail.starts_with(b"D4") || tail.starts_with(b"D5"))
            && tail.get(2).is_some_and(u8::is_ascii_digit)
    })?;
    let mut s = Scan::new(p.get(at..)?);
    s.lit("D")?;
    let ddr = s.digits(1)?;
    let kit_gb = s.digits_up_to(3)?;
    s.lit("G")?;
    let speed = s.digits(4)?;
    s.lit("HC")?;
    let cl = s.digits(2)?;
    let suffix = s.suffix()?;
    let modules = if suffix.ends_with("DC01") { 2 } else { 1 };
    Some(Part {
        vendor: Vendor::TeamGroup,
        ddr: Some(u8::try_from(ddr).ok()?),
        rated_mts: speed,
        cas_latency: Some(cl),
        module_gb: Some(per_module(kit_gb, modules)?),
        kit_modules: Some(modules),
        profile: Profile::Unknown,
    })
}

/// Samsung DDR4 modules, by the "DDR4 SDRAM Module Ordering Information" of Samsung's DDR4 SDRAM Memory Product
/// Guide (May 2018; read 2026-11-11 from a copy, the Samsung URL no longer serves it): `M`, the DIMM type and data
/// bits (`378` UDIMM, `386` LRDIMM, `391` ECC UDIMM, `392` VLP RDIMM, `393` RDIMM, `471` SODIMM, `474` ECC SODIMM),
/// `A` (DDR4), the depth, `4` (16 banks, POD 1.2 V), the bit organisation (`0` x4, `3` x8, `4` x16), the component
/// revision (`M`, `A` to `G`), the package (`B`, `M`, `2` to `5`), the PCB revision (`0` to `4`), `-`, `C`
/// (commercial temperature, normal power) and the speed code. Every speed code is a JEDEC bin: no overclocking
/// profile. The module size is the depth times 64 data bits (`2K`: 2G x 64, 16 GB).
fn samsung(p: &str) -> Option<Part> {
    let mut s = Scan::new(p);
    s.lit("M")?;
    if !matches!(s.digits(3)?, 378 | 386 | 391 | 392 | 393 | 471 | 474) {
        return None;
    }
    s.lit("A")?;
    let (depth, rest) = s.rest.split_at_checked(2)?;
    // Depth in mebi-words. `52` is not in the guide's depth table, but its module tables list M471A5244CB0 as
    // 512M x 64, 4 GB.
    let words_mi: u32 = match depth {
        b"56" => 256,
        b"51" | b"52" => 512,
        b"1G" | b"1K" => 1024,
        b"2G" | b"2K" => 2048,
        b"4G" | b"4K" => 4096,
        b"8G" | b"8K" => 8192,
        b"AG" | b"AK" => 16384,
        _ => return None,
    };
    s.rest = rest;
    s.lit("4")?;
    if !matches!(s.digits(1)?, 0 | 3 | 4) {
        return None;
    }
    if !matches!(s.letter()?, b'M' | b'A'..=b'G') {
        return None;
    }
    let (&package, rest) = s.rest.split_first()?;
    if !matches!(package, b'B' | b'M' | b'2'..=b'5') {
        return None;
    }
    s.rest = rest;
    if s.digits(1)? > 4 {
        return None;
    }
    s.lit("-C")?;
    let (code, rest) = s.rest.split_at_checked(2)?;
    let (mts, cl) = match code {
        b"PB" => (2133, 15),
        b"RB" => (2133, 17),
        b"RC" => (2400, 17),
        b"TC" => (2400, 19),
        b"TD" => (2666, 19),
        b"WD" => (2666, 22),
        b"VF" => (2933, 21),
        b"YF" => (2933, 24),
        b"WE" => (3200, 22),
        b"AE" => (3200, 26),
        _ => return None,
    };
    s.rest = rest;
    s.end()?;
    Some(Part {
        vendor: Vendor::Samsung,
        ddr: Some(4),
        rated_mts: mts,
        cas_latency: Some(cl),
        module_gb: Some(words_mi.checked_mul(8)?.checked_div(1024)?),
        kit_modules: Some(1),
        profile: Profile::Jedec,
    })
}

/// Lexar DDR4-3200 SODIMM laptop memory (Lexar's product page, read 2026-11-11: DDR4-3200, CL22-22-22-52, 1.2 V,
/// standard JEDEC; part numbers LD4AS008G-B3200GSST, LD4AS016G-B3200GSST, LD4AS032G-B3200GSST). The 8 GB module
/// reports `LD4AS008G-3200ST` (PassMark's and Compuram's listings; Lexar does not say so). Lexar documents no
/// part-number fields, so only these exact numbers decode.
const LEXAR: [(&str, u32); 4] = [
    ("LD4AS008G-B3200GSST", 8),
    ("LD4AS016G-B3200GSST", 16),
    ("LD4AS032G-B3200GSST", 32),
    ("LD4AS008G-3200ST", 8),
];

fn lexar(p: &str) -> Option<Part> {
    let (_, gb) = LEXAR.iter().find(|(pn, _)| *pn == p)?;
    Some(Part {
        vendor: Vendor::Lexar,
        ddr: Some(4),
        rated_mts: 3200,
        cas_latency: Some(22),
        module_gb: Some(*gb),
        kit_modules: Some(1),
        profile: Profile::Jedec,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (part number, vendor, DDR, MT/s, CL, module GB, modules, profile).
    type Row = (
        &'static str,
        Vendor,
        Option<u8>,
        u32,
        u32,
        u32,
        u32,
        Profile,
    );

    #[rustfmt::skip]
    const KNOWN: &[Row] = &[
        ("CMK32GX5M2B6000Z30", Vendor::Corsair, Some(5), 6000, 30, 16, 2, Profile::Expo),
        ("CMK32GX5M2B5600C36", Vendor::Corsair, Some(5), 5600, 36, 16, 2, Profile::Xmp),
        ("CMH32GX5M2E6000Z36K", Vendor::Corsair, Some(5), 6000, 36, 16, 2, Profile::Expo),
        ("CMT64GX5M4B6400C32", Vendor::Corsair, Some(5), 6400, 32, 16, 4, Profile::Xmp),
        ("CMK16GX4M2B3200C16", Vendor::Corsair, Some(4), 3200, 16, 8, 2, Profile::Xmp),
        ("F5-6000J3038F16GX2-TZ5N", Vendor::GSkill, Some(5), 6000, 30, 16, 2, Profile::Expo),
        ("F5-6000J3636F16GX2-FX5", Vendor::GSkill, Some(5), 6000, 36, 16, 2, Profile::Expo),
        ("F5-6400J3239G32GX2-TZ5RK", Vendor::GSkill, Some(5), 6400, 32, 32, 2, Profile::Xmp),
        ("F5-6000J3040G32GX2-FX5", Vendor::GSkill, Some(5), 6000, 30, 32, 2, Profile::Expo),
        ("F5-6000J3040G32GX2-RS5K", Vendor::GSkill, Some(5), 6000, 30, 32, 2, Profile::Xmp),
        ("F5-6000J2836G16GX2-XY9Q", Vendor::GSkill, Some(5), 6000, 28, 16, 2, Profile::Unknown),
        ("F4-3600C16D-32GTZNC", Vendor::GSkill, Some(4), 3600, 16, 16, 2, Profile::Unknown),
        ("KF560C30BBEK2-64", Vendor::Kingston, Some(5), 6000, 30, 32, 2, Profile::Expo),
        ("KF556C36BBEA-16", Vendor::Kingston, Some(5), 5600, 36, 16, 1, Profile::Expo),
        ("KF564C32RSAK2-32", Vendor::Kingston, Some(5), 6400, 32, 16, 2, Profile::Xmp),
        ("KF436C16BBK2/32", Vendor::Kingston, Some(4), 3600, 16, 16, 2, Profile::Xmp),
        ("KVR48U40BS8-16", Vendor::Kingston, None, 4800, 40, 16, 1, Profile::Jedec),
        ("KVR56U46BD8K2-64", Vendor::Kingston, None, 5600, 46, 32, 2, Profile::Jedec),
        ("KVR32N22S8/8", Vendor::Kingston, None, 3200, 22, 8, 1, Profile::Jedec),
        ("CT32G48C40U5", Vendor::Crucial, Some(5), 4800, 40, 32, 1, Profile::Jedec),
        ("CT2K16G56C46S5", Vendor::Crucial, Some(5), 5600, 46, 16, 2, Profile::Jedec),
        ("CP2K16G60C36U5B", Vendor::Crucial, Some(5), 6000, 36, 16, 2, Profile::ExpoAndXmp),
        ("CP2K16G56C46U5", Vendor::Crucial, Some(5), 5600, 46, 16, 2, Profile::Unknown),
        ("FF3D532G6000HC38ADC01", Vendor::TeamGroup, Some(5), 6000, 38, 16, 2, Profile::Unknown),
        ("CTCED532G6000HC30DC01", Vendor::TeamGroup, Some(5), 6000, 30, 16, 2, Profile::Unknown),
        ("TF3D416G3600HC18JDC01", Vendor::TeamGroup, Some(4), 3600, 18, 8, 2, Profile::Unknown),
        ("TED516G5600C4601", Vendor::TeamGroup, Some(5), 5600, 46, 16, 1, Profile::Jedec),
        // 221d: the first five are in the module tables of Samsung's guide (16 GB 2Rx8, 8 GB 1Rx8, 4 GB 1Rx16, 8 GB
        // UDIMM); the others decode by its field tables (later parts the 2018 guide does not list).
        ("M471A2K43CB1-CTD", Vendor::Samsung, Some(4), 2666, 19, 16, 1, Profile::Jedec),
        ("M471A2K43CB1-CRC", Vendor::Samsung, Some(4), 2400, 17, 16, 1, Profile::Jedec),
        ("M471A1K43CB1-CRC", Vendor::Samsung, Some(4), 2400, 17, 8, 1, Profile::Jedec),
        ("M471A5244CB0-CTD", Vendor::Samsung, Some(4), 2666, 19, 4, 1, Profile::Jedec),
        ("M378A1K43CB2-CTD", Vendor::Samsung, Some(4), 2666, 19, 8, 1, Profile::Jedec),
        ("M471A2G43AB2-CWE", Vendor::Samsung, Some(4), 3200, 22, 16, 1, Profile::Jedec),
        ("M471A4G43AB1-CWE", Vendor::Samsung, Some(4), 3200, 22, 32, 1, Profile::Jedec),
        ("M471A1K43DB1-CVF", Vendor::Samsung, Some(4), 2933, 21, 8, 1, Profile::Jedec),
        ("M471A5143EB0-CPB", Vendor::Samsung, Some(4), 2133, 15, 4, 1, Profile::Jedec),
        ("LD4AS008G-3200ST", Vendor::Lexar, Some(4), 3200, 22, 8, 1, Profile::Jedec),
        ("LD4AS016G-B3200GSST", Vendor::Lexar, Some(4), 3200, 22, 16, 1, Profile::Jedec),
    ];

    #[test]
    fn known_part_numbers_decode_to_their_rated_profile() {
        for &(pn, vendor, ddr, mts, cl, gb, n, profile) in KNOWN {
            let want = Part {
                vendor,
                ddr,
                rated_mts: mts,
                cas_latency: Some(cl),
                module_gb: Some(gb),
                kit_modules: Some(n),
                profile,
            };
            assert_eq!(decode(pn), Some(want), "{pn}");
        }
    }

    #[test]
    fn smbios_padding_and_case_are_ignored() {
        assert_eq!(
            decode("  cmk32gx5m2b6000z30    "),
            decode("CMK32GX5M2B6000Z30")
        );
        assert!(decode("CMK32GX5M2B6000Z30").is_some());
    }

    #[test]
    fn unknown_or_malformed_part_numbers_decode_to_nothing() {
        for pn in [
            "",
            "Unknown",
            "NOT AVAILABLE",
            "M323R4GA3BB0-CQKOL", // a JEDEC OEM module without a rated profile in its number
            "HMCG88AEBUA081N",    // idem
            "CMK32GX5M2B6000Q30", // unknown profile letter
            "CMX32GX5M2B6000Z30", // series outside the table
            "CMK33GX5M2B6000Z30", // kit size not divisible by the module count
            "CMK32GX5M2B600Z30",  // three-digit speed
            "CMK32GX6M2B6000Z30", // DDR6
            "CMK32GX5M2B6000Z30-", // suffix with punctuation
            "F5-6000J3038F16GX2", // no series
            "F5-60O0J3038F16GX2-TZ5N",
            "F4-3600C16X-32GTZNC",   // unknown module-count letter
            "KF560C30XBEK2-64",      // unknown FURY line
            "KF560C30BBEK2",         // no size
            "KF660C30BBEK2-64",      // DDR6
            "KVR48X40BS8-16",        // unknown form factor
            "CT32G48C40U4",          // DDR4 scheme not covered
            "CP2K16G60C36U5X",       // unknown colour letter
            "FF3D532G6000C38ADC01",  // no HC
            "XX3D532G6000HC38ADC01", // TeamGroup prefix outside the table
            "TED516G5600C46012",
            "CMK32GX5M2B9999Z30",  // above any DDR5 speed in the table
            "CMK32GX5M2B6000Z99",  // latency out of range
            "M471A2K43CB1-CXN",    // speed code outside Samsung's guide (XN is SK hynix's)
            "M471A2K43CB1-ITD",    // temperature and power code outside the guide
            "M471A2K43CB1-CTD00",  // trailing characters
            "M471A2K43CB5-CTD",    // PCB revision outside the guide
            "M471A2K53CB1-CTD",    // banks code outside the guide
            "M471A2K48CB1-CTD",    // bit organisation outside the guide
            "M471A3K43CB1-CTD",    // depth outside the guide
            "M471B5273DH0-CK0",    // DDR3
            "M425R1GB4BB0-CQK",    // DDR5 SODIMM
            "M470A2K43CB1-CTD",    // data bits outside the guide
            "LD4AS008G-3200",      // not one of the exact Lexar numbers
            "LD4AS064G-B3200GSST", // a size Lexar does not list
        ] {
            assert_eq!(decode(pn), None, "{pn:?}");
        }
    }

    #[test]
    fn display_names_the_profile() {
        let p = decode("F5-6000J3040G32GX2-FX5").expect("known");
        assert_eq!(
            p.to_string(),
            "G.Skill DDR5-6000 CL30, kit of 2 x 32 GB (EXPO)"
        );
        let k = decode("KVR48U40BS8-16").expect("known");
        assert_eq!(
            k.to_string(),
            "Kingston 4800 MT/s CL40, 16 GB module (JEDEC)"
        );
        let s = decode("M471A2K43CB1-CTD").expect("known");
        assert_eq!(
            s.to_string(),
            "Samsung DDR4-2666 CL19, 16 GB module (JEDEC)"
        );
    }

    #[test]
    fn arbitrary_strings_never_panic_and_decoding_is_deterministic() {
        perfy_testkit::prop::check("part-number-arbitrary", 20_000, |rng, _| {
            let len = usize::try_from(rng.below(30)).unwrap_or(0);
            let alphabet = b"CMKGXZF5-0123456789TZNDQSBEUPVHRW/ ";
            let text: String = (0..len)
                .map(|_| {
                    let i = usize::try_from(rng.below(alphabet.len() as u64)).unwrap_or(0);
                    char::from(*alphabet.get(i).unwrap_or(&b'X'))
                })
                .collect();
            let a = decode(&text);
            if a != decode(&text) {
                return Err(format!("{text:?} decoded differently twice"));
            }
            if let Some(p) = a
                && !plausible(&p)
            {
                return Err(format!("{text:?} gave an implausible {p:?}"));
            }
            Ok(())
        });
    }

    /// The parser campaign of conventions.md §2.4 (10^6 arbitrary inputs).
    #[test]
    fn slow_part_number_decoder_survives_arbitrary_bytes() {
        perfy_testkit::prop::check("part-number-bytes", 1_000_000, |rng, _| {
            let len = usize::try_from(rng.below(48)).unwrap_or(0);
            let bytes = rng.bytes(len);
            let text = String::from_utf8_lossy(&bytes);
            let _ = decode(&text);
            Ok(())
        });
    }
}
