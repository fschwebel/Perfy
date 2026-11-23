//! The CPU facts table: names as Windows writes them find their row, other texts find none, and every row is
//! consistent with its own family (cores, threads, CCDs, V-Cache, power figures).

#![allow(clippy::arithmetic_side_effects)]

use super::*;

fn found(name: &str) -> Option<(&'static str, bool)> {
    find(name).map(|m| (m.spec.token, m.without_igpu))
}

#[test]
fn names_as_windows_writes_them_find_their_row() {
    for (name, token, without_igpu) in [
        ("AMD Ryzen 9 9950X3D 16-Core Processor", "9950X3D", false),
        ("AMD Ryzen 9 9950X3D2 16-Core Processor", "9950X3D2", false),
        ("AMD Ryzen 7 9800X3D 8-Core Processor", "9800X3D", false),
        ("AMD Ryzen 7 7700X 8-Core Processor", "7700X", false),
        ("AMD Ryzen 5 8600G w/ Radeon 760M Graphics", "8600G", false),
        ("13th Gen Intel(R) Core(TM) i9-13900K", "13900K", false),
        ("13th Gen Intel(R) Core(TM) i9-13900KF", "13900K", true),
        ("12th Gen Intel(R) Core(TM) i5-12400F", "12400", true),
        ("Intel(R) Core(TM) i7-14700K", "14700K", false),
        ("Intel(R) Core(TM) Ultra 9 285K", "285K", false),
        ("Intel(R) Core(TM) Ultra 7 265KF", "265K", true),
        // CPU-SUPPORT: the AWS g4dn processor of the T4 sessions, as Windows Server 2025 named it.
        (
            "Intel(R) Xeon(R) Platinum 8259CL CPU @ 2.50GHz",
            "8259CL",
            false,
        ),
    ] {
        assert_eq!(found(name), Some((token, without_igpu)), "{name}");
    }
}

#[test]
fn other_texts_find_no_row() {
    for name in [
        "",
        "AMD Ryzen 5 7600 6-Core Processor",
        "AMD Ryzen 9 9950X3D216-Core Processor",
        "AMD Ryzen 9 19950X3D",
        "AMD Ryzen 285K",
        "Intel(R) Core(TM) i9-7950X",
        "Intel(R) Core(TM) i9-13900KS",
        "13th Gen Intel(R) Core(TM) i9-13900KFF",
        "AMD Intel 13900K",
        "Genuine 13900K",
        "9800X3D",
        "AMD EPYC 8259CL",
        // A Xeon's trailing F names another part (with a fabric), not a desktop variant without graphics.
        "Intel(R) Xeon(R) Platinum 8259CLF CPU @ 2.50GHz",
        "Intel(R) Xeon(R) Platinum 8259 CPU @ 2.50GHz",
    ] {
        assert_eq!(found(name), None, "{name:?}");
    }
}

#[test]
fn an_f_variant_has_no_integrated_graphics_and_says_so_in_its_name() {
    let m = find("13th Gen Intel(R) Core(TM) i5-13600KF").expect("row");
    assert_eq!(m.name(), "Core i5-13600KF");
    assert_eq!(m.igpu(), Igpu::None);
    let m = find("13th Gen Intel(R) Core(TM) i5-13600K").expect("row");
    assert_eq!(m.name(), "Core i5-13600K");
    assert_eq!(m.igpu(), Igpu::Uhd770);
}

/// N3A-F04 (BC-1620): each row's socket is its vendor's, and the larger processors of a socket are those of the same
/// vendor and socket with more cores; the largest of each socket has none.
#[test]
fn the_larger_processors_of_a_socket_share_its_vendor_and_socket() {
    for r in TABLE {
        let amd = matches!(r.socket, Socket::Am4 | Socket::Am5);
        assert_eq!(amd, r.vendor == CpuVendor::Amd, "{}", r.token);
    }
    // A server row names no purchase: it has no larger row of its socket to name either.
    for r in TABLE.iter().filter(|r| r.server()) {
        assert_eq!(r.larger_on_socket().count(), 0, "{}", r.token);
    }
    let larger = |name: &str| -> Vec<&'static str> {
        find(name)
            .expect("row")
            .spec
            .larger_on_socket()
            .map(|s| s.token)
            .collect()
    };
    for top in [
        "AMD Ryzen 9 7950X 16-Core Processor",
        "AMD Ryzen 9 9950X3D 16-Core Processor",
        "AMD Ryzen 9 5950X 16-Core Processor",
        "13th Gen Intel(R) Core(TM) i9-13900K",
        "Intel(R) Core(TM) Ultra 9 285K",
    ] {
        assert_eq!(larger(top), Vec::<&str>::new(), "{top}");
    }
    assert_eq!(larger("AMD Ryzen 7 5800X3D 8-Core Processor"), ["5950X"]);
    assert!(larger("AMD Ryzen 7 7700X 8-Core Processor").contains(&"9950X"));
    assert!(!larger("AMD Ryzen 7 7700X 8-Core Processor").contains(&"5950X"));
    assert_eq!(
        larger("12th Gen Intel(R) Core(TM) i9-12900K"),
        ["14700K", "13900K", "14900K"]
    );
}

#[test]
fn tokens_are_unique_and_upper_case() {
    for (i, a) in TABLE.iter().enumerate() {
        assert_eq!(a.token, a.token.to_ascii_uppercase(), "{}", a.token);
        assert!(a.name.ends_with(a.token), "{} names {}", a.name, a.token);
        for b in TABLE.iter().skip(i.saturating_add(1)) {
            assert_ne!(a.token, b.token);
        }
    }
}

#[test]
fn every_row_is_consistent_with_its_family() {
    for r in TABLE {
        let t = r.token;
        match r.vendor {
            CpuVendor::Amd => {
                assert_eq!(r.e_cores, 0, "{t}");
                assert_eq!(u16::from(r.threads), u16::from(r.p_cores) * 2, "{t}: SMT");
                assert!(matches!(r.ccds, 1 | 2), "{t}");
                assert!(!r.tvb && r.microcode.is_none(), "{t}");
                let Power::Amd { tdp_w, ppt_w } = r.power else {
                    panic!("{t}: AMD power figures");
                };
                assert!(ppt_w.is_none_or(|p| p >= tdp_w), "{t}");
                match r.vcache {
                    VCache::None => assert!(r.l3_mib() <= 32 * u32::from(r.ccds), "{t}"),
                    VCache::OnlyCcd => assert!(r.ccds == 1 && r.l3_mib() >= 64, "{t}"),
                    VCache::OneOfTwo => assert!(r.ccds == 2 && r.l3_mib() == 128, "{t}"),
                    VCache::EveryCcd => assert!(r.ccds == 2 && r.l3_mib() == 192, "{t}"),
                }
                assert_eq!(t.contains("X3D"), r.vcache != VCache::None, "{t}");
            }
            CpuVendor::Intel if r.server() => {
                // Xeon: Hyper-Threading on every core, no E-cores or graphics, the TDP only, no TjMax, no D1 group.
                assert_eq!((r.ccds, r.vcache, r.e_cores), (0, VCache::None, 0), "{t}");
                assert_eq!(u16::from(r.threads), u16::from(r.p_cores) * 2, "{t}");
                assert!(
                    matches!(r.power, Power::Server { tdp_w: Some(w), ctdp_w: (None, None) } if w > 0),
                    "{t}"
                );
                assert_eq!(r.intel_limit_bound_w(), None, "{t}");
                assert_eq!((r.tjmax_c, r.tvb, r.microcode), (None, false, None), "{t}");
                assert_eq!(r.igpu, Igpu::None, "{t}");
                assert_ne!(r.provenance, OFFLINE, "{t}: a server row names its sources");
            }
            CpuVendor::Intel if r.mobile() => {
                // Laptop (cpu-support.md §1.2): Hyper-Threading on the P-cores, TjMax 100 °C, no TVB, no D1 group,
                // integrated graphics, Intel's pages as the source, and no limit bound for D14 or X.power.
                assert_eq!((r.ccds, r.vcache), (0, VCache::None), "{t}");
                assert_eq!(
                    u16::from(r.threads),
                    u16::from(r.p_cores) * 2 + u16::from(r.e_cores),
                    "{t}"
                );
                assert_eq!(
                    (r.tjmax_c, r.tvb, r.microcode),
                    (Some(100), false, None),
                    "{t}"
                );
                assert_ne!(r.igpu, Igpu::None, "{t}");
                assert_eq!(r.provenance.source, INTEL_MOBILE.source, "{t}");
                assert_eq!(r.provenance.as_of, (2026, 11, 11), "{t}");
                assert_eq!(r.intel_limit_bound_w(), None, "{t}");
                assert_eq!(r.larger_on_socket().count(), 0, "{t}");
                match r.power {
                    // 12th and 13th generation: processor base power and maximum turbo power, nothing else.
                    Power::Intel {
                        base_w,
                        turbo_w,
                        tau_s,
                        default_profile_w,
                    } => {
                        assert!(r.hybrid(), "{t}");
                        assert!(matches!((base_w, turbo_w), (15, 55) | (28, 64)), "{t}");
                        assert_eq!((tau_s, default_profile_w), (None, None), "{t}");
                    }
                    // 8th to 11th generation: TDP and configurable TDP.
                    Power::Server { tdp_w, ctdp_w } => {
                        assert!(!r.hybrid(), "{t}");
                        assert!(tdp_w.is_some() || ctdp_w != (None, None), "{t}");
                    }
                    Power::Amd { .. } => panic!("{t}: AMD figures on an Intel row"),
                }
            }
            CpuVendor::Intel => {
                assert_eq!(r.provenance, OFFLINE, "{t}");
                assert_eq!((r.ccds, r.vcache), (0, VCache::None), "{t}");
                let ht = u16::from(r.p_cores) * 2 + u16::from(r.e_cores);
                let no_ht = u16::from(r.p_cores) + u16::from(r.e_cores);
                let arrow = r.generation == ARL;
                assert_eq!(u16::from(r.threads), if arrow { no_ht } else { ht }, "{t}");
                let Power::Intel {
                    base_w,
                    turbo_w,
                    default_profile_w,
                    ..
                } = r.power
                else {
                    panic!("{t}: Intel power figures");
                };
                assert!(base_w <= turbo_w, "{t}");
                let raptor = r.generation == RPL || r.generation == RPL_R;
                assert_eq!(default_profile_w.is_some(), raptor, "{t}: profiles of 2024");
                assert_eq!(r.microcode.is_some(), raptor, "{t}: D1 group");
                assert!(r.intel_limit_bound_w().is_some_and(|b| b >= turbo_w), "{t}");
                assert_eq!(r.tjmax_c, Some(if arrow { 105 } else { 100 }), "{t}");
            }
        }
    }
}

#[test]
fn the_9950x3d_row_is_the_one_of_the_platform_facts() {
    let m = find("AMD Ryzen 9 9950X3D 16-Core Processor").expect("row");
    assert_eq!(
        (m.spec.l3_mib(), m.spec.power, m.spec.tjmax_c, m.spec.vcache),
        (
            128,
            Power::Amd {
                tdp_w: 170,
                ppt_w: Some(200)
            },
            Some(95),
            VCache::OneOfTwo
        )
    );
    assert_eq!(
        m.summary(),
        "Ryzen 9 9950X3D (Zen 5): 16 cores, 32 threads, 2 CCDs, V-Cache on one, 128 MiB L3, TDP 170 W, PPT 200 W, \
         TjMax 95 °C, integrated graphics Radeon graphics (2 compute units) (AMD and Intel product specifications, \
         as of 2026-10-15; offline knowledge, not checked at the vendor page)"
    );
}

/// CPU-SUPPORT (2026-11-09): the Xeon Platinum 8259CL of the T4 sessions, a part Intel made for AWS: its figures,
/// the TDP as its only power figure (no limit for D14 or X.power to compare with), no TjMax (no thermal limit for the
/// classifier from the table), and its own sources in its evidence line.
#[test]
fn the_xeon_platinum_8259cl_row_names_its_figures_and_its_sources() {
    let m = find("Intel(R) Xeon(R) Platinum 8259CL CPU @ 2.50GHz").expect("row");
    assert!(m.spec.server() && !m.spec.hybrid());
    assert_eq!(
        (m.spec.cores(), m.spec.threads, m.spec.l3_kib, m.spec.socket),
        (24, 48, 36_608, Socket::Lga3647)
    );
    assert_eq!(m.spec.intel_limit_bound_w(), None);
    assert_eq!(m.spec.tjmax_c, None);
    assert_eq!(
        m.summary(),
        "Xeon Platinum 8259CL (Cascade Lake, 2nd generation Xeon Scalable): 24 cores, 48 threads, 35.75 MiB L3, \
         TDP 210 W, integrated graphics none (AWS instance specifications and PassMark and OpenBenchmarking \
         listings, as of 2026-11-09; a custom part that Intel's product pages do not list; the TDP is from \
         listings that cite no source, one of which says 165 W)"
    );
}

/// 221c: laptop processors as Windows names them find their row, a laptop row has no `F` variant, and its socket is
/// the soldered one.
#[test]
fn laptop_names_as_windows_writes_them_find_their_row() {
    for (name, token) in [
        ("Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz", "8250U"),
        ("Intel(R) Core(TM) i3-8130U CPU @ 2.20GHz", "8130U"),
        ("Intel(R) Core(TM) i7-8665U CPU @ 1.90GHz", "8665U"),
        ("Intel(R) Core(TM) i5-10210U CPU @ 1.60GHz", "10210U"),
        ("11th Gen Intel(R) Core(TM) i7-1165G7 @ 2.80GHz", "1165G7"),
        ("12th Gen Intel(R) Core(TM) i5-1235U", "1235U"),
        ("12th Gen Intel(R) Core(TM) i7-1260P", "1260P"),
        ("13th Gen Intel(R) Core(TM) i7-1365U", "1365U"),
    ] {
        assert_eq!(found(name), Some((token, false)), "{name}");
        let m = find(name).expect("row");
        assert!(m.spec.mobile() && m.spec.socket.soldered(), "{name}");
        assert!(!m.spec.server(), "{name}");
    }
    for name in [
        "Intel(R) Core(TM) i5-8250UF CPU @ 1.60GHz",
        "Intel(R) Core(TM) i5-8250 CPU @ 1.60GHz",
        "11th Gen Intel(R) Core(TM) i7-1165G",
        "Intel(R) Core(TM) i5-8259U CPU @ 2.30GHz",
    ] {
        assert_eq!(found(name), None, "{name:?}");
    }
}

/// 221c: the figures read at Intel's product pages on 2026-11-11, per row: (token, cores, threads, L3 MiB, power,
/// graphics).
#[test]
fn laptop_rows_hold_the_figures_of_intels_pages() {
    let u15 = Power::Server {
        tdp_w: Some(15),
        ctdp_w: (Some(10), Some(25)),
    };
    let up3 = Power::Server {
        tdp_w: None,
        ctdp_w: (Some(12), Some(28)),
    };
    let bt = |base_w, turbo_w| Power::Intel {
        base_w,
        turbo_w,
        tau_s: None,
        default_profile_w: None,
    };
    let rows: [(&str, u8, u8, u32, Power, Igpu); 29] = [
        (
            "8130U",
            2,
            4,
            4,
            Power::Server {
                tdp_w: Some(15),
                ctdp_w: (Some(10), None),
            },
            Igpu::Uhd620,
        ),
        ("8250U", 4, 8, 6, u15, Igpu::Uhd620),
        ("8350U", 4, 8, 6, u15, Igpu::Uhd620),
        ("8550U", 4, 8, 8, u15, Igpu::Uhd620),
        ("8650U", 4, 8, 8, u15, Igpu::Uhd620),
        ("8265U", 4, 8, 6, u15, Igpu::Uhd8thGen),
        ("8365U", 4, 8, 6, u15, Igpu::Uhd8thGen),
        ("8565U", 4, 8, 8, u15, Igpu::Uhd8thGen),
        ("8665U", 4, 8, 8, u15, Igpu::Uhd8thGen),
        ("10210U", 4, 8, 6, u15, Igpu::Uhd10thGen),
        ("10310U", 4, 8, 6, u15, Igpu::Uhd10thGen),
        ("10510U", 4, 8, 8, u15, Igpu::Uhd10thGen),
        ("10610U", 4, 8, 8, u15, Igpu::Uhd10thGen),
        ("1135G7", 4, 8, 8, up3, Igpu::IrisXe80),
        ("1145G7", 4, 8, 8, up3, Igpu::IrisXe80),
        ("1165G7", 4, 8, 12, up3, Igpu::IrisXe96),
        ("1185G7", 4, 8, 12, up3, Igpu::IrisXe96),
        ("1235U", 10, 12, 12, bt(15, 55), Igpu::IrisXeEligible80),
        ("1245U", 10, 12, 12, bt(15, 55), Igpu::IrisXeEligible80),
        ("1255U", 10, 12, 12, bt(15, 55), Igpu::IrisXeEligible96),
        ("1265U", 10, 12, 12, bt(15, 55), Igpu::IrisXeEligible96),
        ("1240P", 12, 16, 12, bt(28, 64), Igpu::IrisXeEligible80),
        ("1260P", 12, 16, 18, bt(28, 64), Igpu::IrisXeEligible96),
        ("1335U", 10, 12, 12, bt(15, 55), Igpu::IrisXeEligible80),
        ("1345U", 10, 12, 12, bt(15, 55), Igpu::IrisXeEligible80),
        ("1355U", 10, 12, 12, bt(15, 55), Igpu::IrisXeEligible96),
        ("1365U", 10, 12, 12, bt(15, 55), Igpu::IrisXeEligible96),
        ("1340P", 12, 16, 12, bt(28, 64), Igpu::IrisXeEligible80),
        ("1360P", 12, 16, 18, bt(28, 64), Igpu::IrisXeEligible96),
    ];
    for (token, cores, threads, l3, power, igpu) in rows {
        let r = TABLE.iter().find(|r| r.token == token).expect("laptop row");
        assert_eq!(
            (r.cores(), r.threads, r.l3_mib(), r.power, r.igpu),
            (cores, threads, l3, power, igpu),
            "{token}"
        );
    }
    assert_eq!(TABLE.iter().filter(|r| r.mobile()).count(), rows.len());
}

/// 221c: a laptop row's evidence line says it is a mobile part and names Intel's figures and pages.
#[test]
fn a_laptop_row_names_its_figures_and_its_source() {
    let m = find("Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz").expect("row");
    assert_eq!(
        m.summary(),
        "Core i5-8250U (Kaby Lake R, 8th generation, mobile): 4 cores, 8 threads, 6 MiB L3, TDP 15 W, configurable \
         TDP 10 to 25 W, TjMax 100 °C, integrated graphics UHD Graphics 620 (Intel product specification pages \
         (intel.com), as of 2026-11-11; checked at Intel's product page; the PC maker sets the power limits of a \
         laptop processor)"
    );
    let tiger = find("11th Gen Intel(R) Core(TM) i7-1165G7 @ 2.80GHz").expect("row");
    assert!(
        tiger
            .summary()
            .contains("4 cores, 8 threads, 12 MiB L3, configurable TDP 12 to 28 W, TjMax 100 °C"),
        "{}",
        tiger.summary()
    );
    let alder = find("12th Gen Intel(R) Core(TM) i5-1235U").expect("row");
    assert!(
        alder.summary().starts_with(
            "Core i5-1235U (Alder Lake, 12th generation, mobile): 2P + 8E cores, 12 threads, 12 MiB L3, base power \
             15 W, maximum turbo power 55 W, TjMax 100 °C"
        ),
        "{}",
        alder.summary()
    );
    let kaby = find("Intel(R) Core(TM) i3-8130U CPU @ 2.20GHz").expect("row");
    assert!(
        kaby.summary()
            .contains("TDP 15 W, configurable TDP-down 10 W,"),
        "{}",
        kaby.summary()
    );
}

#[test]
fn the_l3_reads_in_whole_or_fractional_mebibytes() {
    let size = |token: &str| {
        TABLE
            .iter()
            .find(|r| r.token == token)
            .expect("row")
            .l3_text()
    };
    assert_eq!(size("13900K"), "36 MiB");
    assert_eq!(size("8259CL"), "35.75 MiB");
    let half = CpuSpec {
        l3_kib: 1536,
        ..*TABLE.first().expect("row")
    };
    assert_eq!(half.l3_text(), "1.5 MiB");
}

#[test]
fn an_intel_row_names_its_limits_and_the_highest_of_them() {
    let m = find("13th Gen Intel(R) Core(TM) i9-13900K").expect("row");
    assert_eq!(m.spec.intel_limit_bound_w(), Some(253));
    assert!(m.spec.hybrid() && m.spec.tvb);
    assert!(
        m.summary().starts_with(
            "Core i9-13900K (Raptor Lake, 13th generation): 8P + 16E cores, 32 threads, 36 MiB L3, base power \
             125 W, maximum turbo power 253 W, default profile PL1 253 W and PL2 253 W, TjMax 100 °C"
        ),
        "{}",
        m.summary()
    );
    let alder = find("12th Gen Intel(R) Core(TM) i9-12900K").expect("row");
    assert_eq!(
        alder.spec.intel_limit_bound_w(),
        Some(241),
        "maximum turbo power"
    );
    let amd = find("AMD Ryzen 7 7700X 8-Core Processor").expect("row");
    assert_eq!(amd.spec.intel_limit_bound_w(), None);
}

#[test]
fn the_intel_microcode_fix_is_a_lower_bound_marked_unverified() {
    let f = MicrocodeGroup::RaptorLakeVmin.fix();
    assert_eq!(f.value.revision, 0x12F);
    assert_eq!(f.as_of.to_string(), "2026-10-15");
    assert!(
        f.caveat
            .as_deref()
            .is_some_and(|c| c.starts_with("unverified")),
        "{:?}",
        f.caveat
    );
    assert!(!f.lower_bound_provenance().contains("valid until"));
    assert_eq!(MicrocodeGroup::RaptorLakeVmin.models(), [0xB7, 0xBF]);
}

#[test]
fn the_vendor_comes_from_whole_words_of_the_name() {
    assert_eq!(name_vendor("AMD Ryzen 7 7700X"), Some(CpuVendor::Amd));
    assert_eq!(
        name_vendor("Intel(R) Core(TM) Ultra 9 285K"),
        Some(CpuVendor::Intel)
    );
    assert_eq!(
        name_vendor("Intel(R) Xeon(R) w5-2455X"),
        Some(CpuVendor::Intel)
    );
    assert_eq!(name_vendor("AMDX Coreless"), None);
    assert_eq!(name_vendor("Virtual CPU"), None);
}

/// 382/T1-02: the 13th and 14th generation desktop models of 65 W or more, by model number, and no other processor.
#[test]
fn raptor_lake_desktop_names_are_told_by_their_model_number() {
    for name in [
        "13th Gen Intel(R) Core(TM) i7-13700",
        "13th Gen Intel(R) Core(TM) i5-13400F",
        "Intel(R) Core(TM) i9-14900KS",
        "Intel(R) Core(TM) i7-14700KF",
    ] {
        assert!(raptor_lake_desktop_name(name), "{name}");
    }
    for name in [
        "12th Gen Intel(R) Core(TM) i5-12400F",
        "13th Gen Intel(R) Core(TM) i7-1360P",
        "13th Gen Intel(R) Core(TM) i9-13900HX",
        "13th Gen Intel(R) Core(TM) i5-13400T",
        "13th Gen Intel(R) Core(TM) i3-13100",
        "Intel(R) Core(TM) Ultra 9 285K",
        "AMD Ryzen 9 9950X3D 16-Core Processor",
        "",
    ] {
        assert!(!raptor_lake_desktop_name(name), "{name}");
    }
}

#[test]
fn arbitrary_names_never_panic() {
    perfy_testkit::prop::check("cpus-arbitrary-names", 5_000, |rng, _| {
        let pieces = [
            "AMD", "Intel(R)", "Core(TM)", "Ryzen", "i9-", "13900K", "F", "X3D", "9950", "2",
            "Ultra", " ", "-", "\u{202e}", "é", "\0", "(", ")", "KF", "8-Core",
        ];
        let mut s = String::new();
        for _ in 0..rng.below(12) {
            let i = usize::try_from(rng.below(pieces.len() as u64)).unwrap_or(0);
            s.push_str(pieces.get(i).copied().unwrap_or(""));
        }
        let m = find(&s);
        if let Some(m) = m
            && m.summary().is_empty()
        {
            return Err(format!("{s:?}: empty summary"));
        }
        Ok(())
    });
}

/// BUILD.cpu's purchase text reads the larger processors of the same socket as the table has them (item 426): each has
/// more hardware threads than the processor it is larger than, every Intel row with larger ones has hybrid ones among
/// them, and no AMD row does, so the "E-cores also speed up" sentence follows the vendor and the larger parts alike.
#[test]
fn the_larger_processors_of_a_socket_have_more_threads_and_their_vendors_core_kinds() {
    for spec in TABLE {
        let larger: Vec<&CpuSpec> = spec.larger_on_socket().collect();
        for l in &larger {
            assert!(l.threads > spec.threads, "{} < {}", l.name, spec.name);
        }
        if larger.is_empty() {
            continue;
        }
        let any_hybrid = larger.iter().any(|l| l.hybrid());
        match spec.vendor {
            CpuVendor::Intel => assert!(any_hybrid, "{} has no hybrid larger part", spec.name),
            CpuVendor::Amd => assert!(!any_hybrid, "{} has a hybrid larger part", spec.name),
        }
    }
}
