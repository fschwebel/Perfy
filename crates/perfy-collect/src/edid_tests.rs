#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_testkit::check;

/// An 18-byte detailed timing descriptor.
fn dtd(clock_10khz: u16, h: u32, h_blank: u32, v: u32, v_blank: u32) -> [u8; 18] {
    let mut d = [0u8; 18];
    d[0..2].copy_from_slice(&clock_10khz.to_le_bytes());
    d[2] = (h & 0xFF) as u8;
    d[3] = (h_blank & 0xFF) as u8;
    d[4] = (((h >> 8) << 4) | (h_blank >> 8)) as u8;
    d[5] = (v & 0xFF) as u8;
    d[6] = (v_blank & 0xFF) as u8;
    d[7] = (((v >> 8) << 4) | (v_blank >> 8)) as u8;
    d
}

fn display_descriptor(tag: u8, payload: &[u8]) -> [u8; 18] {
    let mut d = [0u8; 18];
    d[3] = tag;
    d[5..5 + payload.len()].copy_from_slice(payload);
    d
}

fn fix_checksum(block: &mut [u8]) {
    let sum = block[..127].iter().fold(0u8, |s, &x| s.wrapping_add(x));
    block[127] = 0u8.wrapping_sub(sum);
}

/// A 1.4 EDID of manufacturer "ABC", product 0x1234: 3840x2160 at 60 Hz preferred, a name, range limits
/// `v_min`-`v_max` with timing byte `range_flag`, a serial descriptor, and a CTA extension with 1920x1080 at
/// 60 Hz.
fn sample(v_min: u8, v_max: u8, range_flag: u8) -> Vec<u8> {
    let mut b = vec![0u8; 256];
    b[..8].copy_from_slice(&HEADER);
    b[8..10].copy_from_slice(&0x0443u16.to_be_bytes());
    b[10..12].copy_from_slice(&0x1234u16.to_le_bytes());
    b[12..16].copy_from_slice(&0x0BAD_F00Du32.to_le_bytes()); // serial number: never read
    b[18] = 1;
    b[19] = 4;
    b[54..72].copy_from_slice(&dtd(59_400, 3840, 560, 2160, 90));
    b[72..90].copy_from_slice(&display_descriptor(0xFC, b"Test Monitor\n"));
    let mut range = display_descriptor(0xFD, &[v_min, v_max, 30, 160, 60, range_flag]);
    range[4] = 0;
    b[90..108].copy_from_slice(&range);
    b[108..126].copy_from_slice(&display_descriptor(0xFF, b"SN-SECRET-01\n"));
    b[126] = 1;
    fix_checksum(&mut b[..128]);
    let ext = &mut b[128..256];
    ext[0] = 0x02;
    ext[1] = 3;
    ext[2] = 4;
    ext[4..22].copy_from_slice(&dtd(14_850, 1920, 280, 1080, 45));
    fix_checksum(ext);
    b
}

#[test]
fn identification_name_and_timings_are_parsed() {
    let e = parse(&sample(48, 144, 0x01)).unwrap();
    assert_eq!(e.manufacturer, "ABC");
    assert_eq!(e.product, 0x1234);
    assert_eq!((e.version, e.revision), (1, 4));
    assert_eq!(e.name.as_deref(), Some("Test Monitor"));
    assert_eq!(
        e.preferred,
        Some(Timing {
            width: 3840,
            height: 2160,
            refresh_mhz: 60_000
        })
    );
    assert_eq!(e.timings.len(), 2, "base and CTA timings");
    assert_eq!(e.refresh_rates_mhz(), vec![60_000]);
}

#[test]
fn the_serial_number_is_never_part_of_the_result() {
    let e = parse(&sample(48, 144, 0x01)).unwrap();
    let text = format!("{e:?}");
    assert!(!text.contains("SN-SECRET"), "{text}");
    assert!(
        !text.contains("195948557"),
        "the binary serial (0x0BADF00D)"
    );
}

#[test]
fn a_range_limits_only_descriptor_wider_than_10_hz_is_the_vrr_range() {
    assert_eq!(
        parse(&sample(48, 144, 0x01)).unwrap().vrr_range(),
        Some((48, 144))
    );
    assert_eq!(
        parse(&sample(48, 144, 0x00)).unwrap().vrr_range(),
        None,
        "default GTF: not a VRR range"
    );
    assert_eq!(
        parse(&sample(56, 61, 0x01)).unwrap().vrr_range(),
        None,
        "a span of 5 Hz is a fixed-rate monitor"
    );
    let e = parse(&sample(56, 61, 0x00)).unwrap();
    assert_eq!(
        e.range,
        Some(RangeLimits {
            v_min_hz: 56,
            v_max_hz: 61,
            range_only: false
        })
    );
}

#[test]
fn bad_headers_checksums_and_short_data_are_refused() {
    let good = sample(48, 144, 0x01);
    let mut bad = good.clone();
    bad[0] = 1;
    assert_eq!(parse(&bad), None, "header");
    let mut bad = good.clone();
    bad[20] ^= 1;
    assert_eq!(parse(&bad), None, "checksum");
    assert_eq!(parse(&good[..127]), None, "short");
    assert!(
        parse(&good[..128]).is_some(),
        "a missing extension block is skipped"
    );
}

#[test]
fn refresh_rates_are_rounded_and_listed_highest_first() {
    // 1920x1080: 148.5 MHz at 2200x1125 is 60 Hz; 148.35 MHz is 59.94 Hz.
    let t = parse_timing(&dtd(14_835, 1920, 280, 1080, 45)).unwrap();
    assert_eq!(t.refresh_mhz, 59_939);
    let mut e = parse(&sample(48, 144, 0x01)).unwrap();
    e.timings.push(t);
    assert_eq!(e.refresh_rates_mhz(), vec![60_000, 59_940]);
    let mut interlaced = dtd(14_850, 1920, 280, 540, 22);
    interlaced[17] = 0x80;
    assert_eq!(parse_timing(&interlaced), None);
}

#[test]
fn edid_parsing_never_panics_on_arbitrary_bytes() {
    let good = sample(48, 144, 0x01);
    check("edid-arbitrary", 20_000, |rng, _| {
        let mut b = good.clone();
        for _ in 0..1 + rng.below(8) {
            let i = rng.below(b.len() as u64) as usize;
            b[i] = rng.below(256) as u8;
        }
        let n = rng.below(b.len() as u64 + 1) as usize;
        if let Some(e) = parse(&b[..n]) {
            let _ = e.vrr_range();
            let _ = e.refresh_rates_mhz();
        }
        Ok(())
    });
}
