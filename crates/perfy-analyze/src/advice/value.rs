//! Parsers of inventory values (external input: SMBIOS, registry and device strings as the collector wrote
//! them). Each returns `None` on anything it does not recognise; no value is ever guessed.

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// A size written by the collector's `bytes_text` (`16 GiB`, `256 MiB`, `16188.5 MiB`, `1000 B`), also `KiB`
/// and whole `GB` / `MB` (SI) as SMBIOS tools write them.
pub fn bytes(text: &str) -> Option<u64> {
    let (number, unit) = text.trim().split_once(' ')?;
    let scale: u64 = match unit.trim() {
        "B" => 1,
        "KiB" => KIB,
        "MiB" => MIB,
        "GiB" => GIB,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        _ => return None,
    };
    let (whole, frac) = number.split_once('.').unwrap_or((number, ""));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let frac_ok = if number.contains('.') {
        digits(frac) && frac.len() <= 3
    } else {
        true
    };
    if !digits(whole) || !frac_ok {
        return None;
    }
    let whole: u64 = whole.parse().ok()?;
    let mut out = whole.checked_mul(scale)?;
    if !frac.is_empty() {
        let f: u64 = frac.parse().ok()?;
        let denominator = 10u64.checked_pow(u32::try_from(frac.len()).ok()?)?;
        out = out.checked_add(f.checked_mul(scale)?.checked_div(denominator)?)?;
    }
    Some(out)
}

/// A transfer rate in MT/s: `4800`, `4800 MT/s` or `4800 MHz` (older SMBIOS tools; for DDR the SMBIOS 3.x
/// value is MT/s). Zero means unknown in SMBIOS and gives `None`.
pub fn mts(text: &str) -> Option<u32> {
    let t = text.trim();
    let number = t
        .strip_suffix("MT/s")
        .or_else(|| t.strip_suffix("MHz"))
        .unwrap_or(t)
        .trim();
    let v: u32 = (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| number.parse().ok())
        .flatten()?;
    (1..=20_000).contains(&v).then_some(v)
}

/// A voltage in millivolts: `1100 mV` or `1.1 V` / `1.10 V`. Zero means unknown in SMBIOS and gives `None`.
pub fn millivolts(text: &str) -> Option<u32> {
    let t = text.trim();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let v = if let Some(mv) = t.strip_suffix("mV") {
        let mv = mv.trim();
        if !digits(mv) {
            return None;
        }
        mv.parse::<u32>().ok()?
    } else {
        let v = t.strip_suffix('V')?.trim();
        let (whole, frac) = v.split_once('.').unwrap_or((v, ""));
        let frac_ok = !v.contains('.') || (digits(frac) && frac.len() <= 3);
        if !digits(whole) || !frac_ok {
            return None;
        }
        let padded = format!("{frac:0<3}");
        whole
            .parse::<u32>()
            .ok()?
            .checked_mul(1000)?
            .checked_add(padded.parse::<u32>().ok()?)?
    };
    (1..=5000).contains(&v).then_some(v)
}

/// A hexadecimal revision: `0x0B404027` or `0B404027` (at most 16 digits).
pub fn hex(text: &str) -> Option<u64> {
    let t = text.trim();
    let digits = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

/// A non-negative decimal count.
pub fn count(text: &str) -> Option<u64> {
    let t = text.trim();
    (!t.is_empty() && t.len() <= 19 && t.bytes().all(|b| b.is_ascii_digit()))
        .then(|| t.parse().ok())
        .flatten()
}

/// The pagefile entries of a `custom` `pagefile.config` (`C:\pagefile.sys 20480 40960; D:\pagefile.sys 0 0`):
/// each entry's initial and maximum size in MiB (the registry's "MB"); `None` when one entry does not parse.
pub fn pagefile_sizes(config: &str) -> Option<Vec<(String, u64, u64)>> {
    let mut out = Vec::new();
    for entry in config.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let fields: Vec<&str> = entry.split_whitespace().collect();
        let [path, initial, maximum] = fields.as_slice() else {
            return None;
        };
        out.push(((*path).to_owned(), count(initial)?, count(maximum)?));
    }
    Some(out)
}

/// Bytes as GiB with one decimal (`76.3 GiB`), as the UI writes memory amounts everywhere.
pub fn gib_text(b: u64) -> String {
    format!("{:.1} GiB", b as f64 / GIB as f64)
}

/// `n` with its digits in groups of three, separated by a narrow no-break space (U+202F), as the SI brochure
/// writes large numbers: `229 376` (LUI-61).
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    let mut left = digits.len();
    for c in digits.chars() {
        if left != digits.len() && left.is_multiple_of(3) {
            out.push('\u{202F}');
        }
        out.push(c);
        left = left.saturating_sub(1);
    }
    out
}

/// Bytes moved per transfer by one memory channel (64 bits: one DDR4 module, or the two 32-bit subchannels of a DDR5
/// module).
pub const DRAM_BYTES_PER_CHANNEL: f64 = 8.0;
/// The channels assumed when the inventory does not tell which ones the modules use: a desktop's two.
pub const DRAM_CHANNELS_ASSUMED: u32 = 2;
/// Bytes moved per transfer by a dual-channel desktop memory system (2 × 64-bit channels).
pub const DRAM_BYTES_PER_TRANSFER: f64 = DRAM_BYTES_PER_CHANNEL * DRAM_CHANNELS_ASSUMED as f64;

/// `bw_dram` (ai-inference.md §3) with two channels assumed: 16 B × MT/s, bytes/s (76.8 GB/s at 4800 MT/s, 96 GB/s at
/// 6000). The advice reads the channels the modules use ([`memory_channels`], [`dram_bandwidth_on`]).
pub fn dram_bandwidth(mts: u32) -> f64 {
    dram_bandwidth_on(mts, DRAM_CHANNELS_ASSUMED)
}

/// The theoretical system memory bandwidth of `channels` 64-bit channels at `mts`, bytes/s: 8 B × channels × MT/s
/// (38.4 GB/s on one channel at 4800 MT/s, 76.8 GB/s on two).
pub fn dram_bandwidth_on(mts: u32, channels: u32) -> f64 {
    DRAM_BYTES_PER_CHANNEL * f64::from(channels) * f64::from(mts) * 1e6
}

/// The memory channels the installed modules use, as Memory slots reads them (each module's bank locator, else its
/// device locator, [`super::slots::channel_of`]): the number of distinct channels when every module's channel is
/// known, one for a single module; `None` when Perfy cannot tell (no module, a channel not named, or fewer modules
/// listed than `memory.count`), where the advice assumes [`DRAM_CHANNELS_ASSUMED`] and says so. T4-15, T1-06
/// (BC-3110): the bandwidth was 16 B × MT/s whatever the population, twice the real one with one module or with every
/// module on one channel.
pub fn memory_channels(inv: super::rules::Inv<'_>) -> Option<u32> {
    let population = channel_population(inv)?;
    u32::try_from(population.len()).ok().filter(|n| *n > 0)
}

/// The modules on each channel the installed modules use, read as [`memory_channels`] reads the channels (`[2]`: two
/// modules on one channel; `[1, 1]`: one module on each of two channels); `None` when Perfy cannot tell. Item 387
/// (BC-3110): D2's official speed counts the modules per channel from these, not from the number of modules, so two
/// modules on channel A are two per channel.
pub fn channel_population(inv: super::rules::Inv<'_>) -> Option<Vec<u32>> {
    let modules = inv.indices("memory");
    let listed = u64::try_from(modules.len()).ok()?;
    if listed == 0
        || inv
            .get("memory.count")
            .and_then(count)
            .is_some_and(|n| n != listed)
    {
        return None;
    }
    if listed == 1 {
        return Some(vec![1]);
    }
    let mut channels: Vec<(String, u32)> = Vec::new();
    for i in &modules {
        let bank = inv.get(&format!("memory.{i}.bank"));
        let locator = inv.get(&format!("memory.{i}.locator"));
        match super::slots::channel_of(bank, locator) {
            super::slots::Channel::Known(p) => {
                match channels.iter_mut().find(|(c, _)| *c == p.channel) {
                    Some((_, n)) => *n = n.saturating_add(1),
                    None => channels.push((p.channel, 1)),
                }
            }
            super::slots::Channel::Unknown(_) => return None,
        }
    }
    Some(channels.into_iter().map(|(_, n)| n).collect())
}

/// "one channel", "two channels", "4 channels".
pub fn channels_text(channels: u32) -> String {
    match channels {
        1 => "one channel".to_owned(),
        2 => "two channels".to_owned(),
        n => format!("{n} channels"),
    }
}

/// `bw_vram` (ai-inference.md §3) from a GPU fact's or ADLX's `VRAMBandwidth` in GB/s, bytes/s.
pub fn vram_bandwidth(gbps: u32) -> f64 {
    f64::from(gbps) * 1e9
}

/// The token-rate ceiling of a placement (ai-inference.md §4.4, AI-D1): one token reads every resident weight
/// once, so with `vram_bytes` in VRAM and `ram_bytes` read from system memory
/// `time per token ≥ vram_bytes / bw_vram + ram_bytes / bw_dram` and the ceiling is its inverse, in tokens/s.
/// The sizes stand in for the weights (`vram_p` and `shared_p` include the KV cache), so the ceiling is a lower
/// bound of the true ceiling; a mixture-of-experts model reads only its active experts per token and can exceed it
/// further (T4-04). `None` without bytes, or without a positive bandwidth for a part that has bytes.
pub fn token_ceiling(vram_bytes: u64, ram_bytes: u64, bw_vram: f64, bw_dram: f64) -> Option<f64> {
    let part = |bytes: u64, bw: f64| match bytes {
        0 => Some(0.0),
        b => (bw.is_finite() && bw > 0.0).then(|| b as f64 / bw),
    };
    let seconds = part(vram_bytes, bw_vram)? + part(ram_bytes, bw_dram)?;
    (seconds > 0.0).then(|| 1.0 / seconds)
}

/// The ceiling now and with each fix of ai-inference.md §4.4, tokens/s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CeilingGains {
    pub now: f64,
    /// Everything in VRAM (`ram_bytes` moved to VRAM): a smaller model or quantisation, a shorter context, or
    /// closing the programs that hold VRAM. `None` when the model already is all in VRAM.
    pub all_in_vram: Option<f64>,
    /// The memory profile: system memory bandwidth × `expo` (the profile's speed over the configured one, 1.25 from
    /// DDR5-4800 to 6000). `None` without a part in system memory.
    pub expo: Option<f64>,
}

/// [`token_ceiling`] now and with each fix; `None` when the ceiling now has no value.
pub fn ceiling_gains(
    vram_bytes: u64,
    ram_bytes: u64,
    bw_vram: f64,
    bw_dram: f64,
    expo: f64,
) -> Option<CeilingGains> {
    let now = token_ceiling(vram_bytes, ram_bytes, bw_vram, bw_dram)?;
    let offloaded = ram_bytes > 0;
    Some(CeilingGains {
        now,
        all_in_vram: offloaded
            .then(|| token_ceiling(vram_bytes.saturating_add(ram_bytes), 0, bw_vram, bw_dram))
            .flatten(),
        expo: offloaded
            .then(|| token_ceiling(vram_bytes, ram_bytes, bw_vram, bw_dram * expo))
            .flatten(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_numbers_are_grouped_by_three_digits() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(4096), "4\u{202F}096");
        assert_eq!(grouped(229_376), "229\u{202F}376");
        assert_eq!(grouped(1_234_567), "1\u{202F}234\u{202F}567");
    }

    #[test]
    fn bytes_read_the_collector_formats() {
        assert_eq!(bytes("16 GiB"), Some(16 * GIB));
        assert_eq!(bytes("256 MiB"), Some(256 * MIB));
        assert_eq!(bytes("16188.5 MiB"), Some(16188 * MIB + MIB / 2));
        assert_eq!(bytes("2021.8 MiB"), Some(2021 * MIB + 8 * MIB / 10));
        assert_eq!(bytes("1000 B"), Some(1000));
        assert_eq!(bytes("32 GB"), Some(32_000_000_000));
        for bad in [
            "",
            "16",
            "16GiB",
            "16 gib",
            "-1 GiB",
            "1.2.3 MiB",
            "1. MiB",
            ".5 MiB",
            "1.2345 MiB",
            "99999999999999999999 GiB",
            "18446744073709551615 GiB",
        ] {
            assert_eq!(bytes(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn bytes_read_the_smbios_units() {
        assert_eq!(bytes("512 KiB"), Some(512 * 1024));
        assert_eq!(bytes("640 MB"), Some(640_000_000));
    }

    #[test]
    fn numbers_take_plain_digits_up_to_their_width() {
        // A sign is no digit: `str::parse` and `from_str_radix` would take it.
        for signed in ["+4800", "+4800 MT/s"] {
            assert_eq!(mts(signed), None, "{signed:?}");
        }
        assert_eq!(hex("+1F"), None);
        assert_eq!(count("+5"), None);
        // Sixteen hexadecimal digits fill a u64 and parse; a seventeenth is refused even with leading zeros.
        assert_eq!(hex("0xFEDCBA9876543210"), Some(0xFEDC_BA98_7654_3210));
        assert_eq!(hex("00000000000000001"), None);
        // A count has at most 19 digits, also when 20 would fit in a u64.
        assert_eq!(
            count("9999999999999999999"),
            Some(9_999_999_999_999_999_999)
        );
        assert_eq!(count("10000000000000000000"), None);
    }

    #[test]
    fn rates_voltages_hex_and_counts() {
        assert_eq!(mts("4800 MT/s"), Some(4800));
        assert_eq!(mts("6000"), Some(6000));
        assert_eq!(mts("3200 MHz"), Some(3200));
        for bad in ["", "0", "MT/s", "48 00", "-4800", "fast", "99999"] {
            assert_eq!(mts(bad), None, "{bad:?}");
        }
        assert_eq!(millivolts("1100 mV"), Some(1100));
        assert_eq!(millivolts("1.1 V"), Some(1100));
        assert_eq!(millivolts("1.35 V"), Some(1350));
        for bad in ["", "0 mV", "1,1 V", "1.1", "V", "1.1234 V", "9 V", "1. V"] {
            assert_eq!(millivolts(bad), None, "{bad:?}");
        }
        assert_eq!(hex("0x0B404027"), Some(0x0B40_4027));
        assert_eq!(hex("0b404032"), Some(0x0B40_4032));
        for bad in ["", "0x", "0xZZ", "0x11112222333344445"] {
            assert_eq!(hex(bad), None, "{bad:?}");
        }
        assert_eq!(count(" 746 "), Some(746));
        assert_eq!(count("7.5"), None);
    }

    #[test]
    fn pagefile_sizes_parse_custom_entries_only() {
        assert_eq!(
            pagefile_sizes(r"C:\pagefile.sys 20480 40960; D:\pagefile.sys 0 0"),
            Some(vec![
                (r"C:\pagefile.sys".to_owned(), 20_480, 40_960),
                (r"D:\pagefile.sys".to_owned(), 0, 0),
            ])
        );
        assert_eq!(pagefile_sizes(r"?:\pagefile.sys"), None);
        assert_eq!(pagefile_sizes(r"C:\pagefile.sys x 1"), None);
        assert_eq!(pagefile_sizes(""), Some(vec![]));
        assert_eq!(gib_text(81_940_000_000), "76.3 GiB");
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6 * b.abs().max(1.0)
    }

    /// AI.3: the bandwidths of this machine: RX 9070 640 GB/s, DDR5 at 4800 MT/s 76.8 GB/s, at 6000 96 GB/s.
    #[test]
    fn bandwidths_of_the_reference_machine() {
        assert!(close(vram_bandwidth(640), 640e9));
        assert!(close(dram_bandwidth(4800), 76.8e9));
        assert!(close(dram_bandwidth(6000), 96e9));
        assert!(close(dram_bandwidth_on(4800, 1), 38.4e9));
        assert!(close(dram_bandwidth_on(4800, 4), 153.6e9));
    }

    fn snapshot(items: &[(&str, &str)]) -> perfy_model::inventory::Snapshot {
        let items = items
            .iter()
            .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
            .collect();
        perfy_model::inventory::Snapshot::new(perfy_model::time::Timestamp::from_secs(0), items)
            .expect("snapshot")
    }

    fn channels_of(items: &[(&str, &str)]) -> Option<u32> {
        let s = snapshot(items);
        memory_channels(super::super::rules::Inv(Some(&s)))
    }

    /// T4-15, T1-06 (BC-3110): the channels come from the modules' locators, as Memory slots reads them; two modules
    /// on channel A are one channel, not the two the bandwidth assumed.
    #[test]
    fn the_channels_are_read_from_the_modules_locators() {
        let a1 = [
            ("memory.0.bank", "P0 CHANNEL A"),
            ("memory.0.locator", "DIMMA2"),
        ];
        assert_eq!(channels_of(&a1), Some(1), "one module");
        let two = [
            ("memory.0.bank", "P0 CHANNEL A"),
            ("memory.1.bank", "P0 CHANNEL B"),
            ("memory.count", "2"),
        ];
        assert_eq!(channels_of(&two), Some(2));
        let one_channel = [
            ("memory.0.bank", "P0 CHANNEL A"),
            ("memory.0.locator", "DIMMA1"),
            ("memory.1.bank", "P0 CHANNEL A"),
            ("memory.1.locator", "DIMMA2"),
        ];
        assert_eq!(channels_of(&one_channel), Some(1), "both on channel A");
        let intel = [
            ("memory.0.locator", "Controller0-ChannelA-DIMM1"),
            ("memory.1.locator", "Controller1-ChannelA-DIMM1"),
        ];
        assert_eq!(channels_of(&intel), Some(2), "one channel per controller");
        let unnamed = [
            ("memory.0.locator", "DIMM 0"),
            ("memory.1.locator", "DIMM 1"),
        ];
        assert_eq!(channels_of(&unnamed), None, "no channel named");
        let missing = [("memory.0.bank", "P0 CHANNEL A"), ("memory.count", "2")];
        assert_eq!(channels_of(&missing), None, "a module not listed");
        assert_eq!(channels_of(&[]), None, "no module");
        let population = |items: &[(&str, &str)]| {
            let s = snapshot(items);
            channel_population(super::super::rules::Inv(Some(&s)))
        };
        assert_eq!(population(&one_channel), Some(vec![2]), "two on channel A");
        assert_eq!(population(&two), Some(vec![1, 1]));
        assert_eq!(population(&a1), Some(vec![1]));
        assert_eq!(population(&unnamed), None);
        assert_eq!(channels_text(1), "one channel");
        assert_eq!(channels_text(4), "4 channels");
    }

    /// AI.3: a 21.4 GB placement on the RX 9070, 15.1 GB in VRAM and 6.3 GB in system memory at 4800 MT/s:
    /// 15.1 / 640 + 6.3 / 76.8 = 0.105625 s per token, about 9.5 tokens/s; all in VRAM 21.4 / 640 s, about
    /// 29.9 tokens/s; with EXPO (96 GB/s) 0.089219 s, about 11.2 tokens/s.
    #[test]
    fn the_ceiling_of_a_partial_offload_and_its_fixes() {
        let (vram, dram) = (vram_bandwidth(640), dram_bandwidth(4800));
        let g = ceiling_gains(15_100_000_000, 6_300_000_000, vram, dram, 1.25).expect("ceiling");
        assert!(close(g.now, 1.0 / 0.105_625), "{}", g.now);
        assert!(close(g.all_in_vram.expect("all in VRAM"), 640.0 / 21.4));
        assert!(close(
            g.expo.expect("EXPO"),
            1.0 / (15.1 / 640.0 + 6.3 / 96.0)
        ));
        assert!(g.now < g.expo.unwrap_or(0.0) && g.expo < g.all_in_vram);
    }

    #[test]
    fn a_model_all_in_vram_has_the_vram_ceiling_and_no_fix() {
        let g = ceiling_gains(
            12_000_000_000,
            0,
            vram_bandwidth(640),
            dram_bandwidth(4800),
            1.25,
        )
        .expect("ceiling");
        assert!(close(g.now, 640.0 / 12.0));
        assert_eq!((g.all_in_vram, g.expo), (None, None));
        // CPU inference: every byte from system memory.
        let cpu = token_ceiling(0, 8_000_000_000, vram_bandwidth(640), dram_bandwidth(4800))
            .expect("CPU ceiling");
        assert!(close(cpu, 76.8 / 8.0));
    }

    #[test]
    fn a_ceiling_needs_bytes_and_the_bandwidth_of_each_part() {
        assert_eq!(token_ceiling(0, 0, 640e9, 76.8e9), None);
        assert_eq!(token_ceiling(1, 0, 0.0, 76.8e9), None);
        assert_eq!(token_ceiling(1, 1, 640e9, f64::NAN), None);
        assert!(
            token_ceiling(1_000_000_000, 0, 640e9, 0.0).is_some(),
            "no RAM part"
        );
    }
}
