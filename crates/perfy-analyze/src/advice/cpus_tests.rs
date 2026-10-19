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
                    VCache::None => assert!(r.l3_mib <= 32 * u16::from(r.ccds), "{t}"),
                    VCache::OnlyCcd => assert!(r.ccds == 1 && r.l3_mib >= 64, "{t}"),
                    VCache::OneOfTwo => assert!(r.ccds == 2 && r.l3_mib == 128, "{t}"),
                    VCache::EveryCcd => assert!(r.ccds == 2 && r.l3_mib == 192, "{t}"),
                }
                assert_eq!(t.contains("X3D"), r.vcache != VCache::None, "{t}");
            }
            CpuVendor::Intel => {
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
        (m.spec.l3_mib, m.spec.power, m.spec.tjmax_c, m.spec.vcache),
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
