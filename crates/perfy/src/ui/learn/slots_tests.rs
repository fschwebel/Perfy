use super::*;
use crate::ui::format::NumberStyle;
use crate::ui::learn::text::{Piece, Slot, Text};

fn facts(list: &[(&str, &str)]) -> BTreeMap<String, String> {
    list.iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn profile() -> FormatProfile {
    FormatProfile::with_style(NumberStyle::Point, crate::ui::tz::TimeZone::utc())
}

fn named_value(list: &[(&str, &str)], name: &str) -> Option<String> {
    let f = facts(list);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    value(&Slot::Named(name.to_owned()), &m, &profile())
}

/// The gallery machine's CPU facts: two CCDs of 8 cores, V-Cache on CCD 0.
const X3D: [(&str, &str); 14] = [
    ("cpu.vendor", "AuthenticAMD"),
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("cpu.pkg0.ccd0.kind", "ccd"),
    ("cpu.pkg0.ccd0.cores", "8"),
    ("cpu.pkg0.ccd0.lps", "16"),
    ("cpu.pkg0.ccd0.l3_bytes", "100663296"),
    ("cpu.pkg0.ccd1.kind", "ccd"),
    ("cpu.pkg0.ccd1.cores", "8"),
    ("cpu.pkg0.ccd1.lps", "16"),
    ("cpu.pkg0.ccd1.l3_bytes", "33554432"),
    ("gpu.0.name", "AMD Radeon(TM) Graphics"),
    ("gpu.0.kind", "integrated"),
    ("gpu.1.name", "AMD Radeon RX 9070"),
    ("gpu.1.kind", "discrete"),
];

#[test]
fn the_named_slots_of_a_v_cache_desktop() {
    let v = |n: &str| named_value(&X3D, n);
    assert_eq!(
        v("cpu_name").as_deref(),
        Some("AMD Ryzen 9 9950X3D 16-Core Processor")
    );
    assert_eq!(v("core_count").as_deref(), Some("16"));
    assert_eq!(v("thread_count").as_deref(), Some("32"));
    assert_eq!(v("ccd_count").as_deref(), Some("2"));
    assert_eq!(v("ccd_cores").as_deref(), Some("8"));
    assert_eq!(v("vcache_ccd").as_deref(), Some("0"));
    assert_eq!(v("vcache_l3").as_deref(), Some("96\u{a0}MiB"));
    assert_eq!(v("other_ccd").as_deref(), Some("1"));
    assert_eq!(v("other_l3").as_deref(), Some("32\u{a0}MiB"));
    assert_eq!(v("render_gpu").as_deref(), Some("AMD Radeon RX 9070"));
    assert_eq!(v("gpu_count"), None, "no device ids");
    assert_eq!(v("p_core_count"), None);
    assert_eq!(v("unknown_slot"), None);
}

#[test]
fn the_named_slots_of_other_machines() {
    let hybrid = [
        ("cpu.vendor", "GenuineIntel"),
        ("cpu.pkg0.ccd0.kind", "p_cores"),
        ("cpu.pkg0.ccd0.cores", "8"),
        ("cpu.pkg0.ccd0.lps", "16"),
        ("cpu.pkg0.ccd0.l3_bytes", "37748736"),
        ("cpu.pkg0.ccd1.kind", "e_cluster"),
        ("cpu.pkg0.ccd1.cores", "4"),
        ("cpu.pkg0.ccd1.lps", "4"),
        ("cpu.pkg0.ccd1.l3_bytes", "37748736"),
        ("gpu.0.device", "1414:008C"),
        ("gpu.0.name", "Microsoft Basic Render Driver"),
        ("gpu.0.kind", "discrete"),
        ("gpu.1.device", "8086:A780"),
        ("gpu.1.name", "Intel(R) UHD Graphics 770"),
        ("gpu.1.kind", "integrated"),
        ("gpu.1.dedicated_bytes", "134217728"),
        ("display.0.refresh_rates", "60.00, 143.98 Hz"),
        ("display.1.refresh_rates", "30.00, 60.00 Hz"),
        ("memory.0.size", "16 GiB"),
        ("memory.1.size", "16384 MiB"),
    ];
    let v = |n: &str| named_value(&hybrid, n);
    assert_eq!(v("core_count").as_deref(), Some("12"));
    assert_eq!(v("thread_count").as_deref(), Some("20"));
    assert_eq!(v("p_core_count").as_deref(), Some("8"));
    assert_eq!(v("e_core_count").as_deref(), Some("4"));
    assert_eq!(v("ccd_count"), None);
    assert_eq!(v("vcache_ccd"), None);
    assert_eq!(v("render_gpu").as_deref(), Some("Intel UHD Graphics 770"));
    assert_eq!(v("render_gpu_vram").as_deref(), Some("128\u{a0}MiB"));
    assert_eq!(v("render_gpu_vendor").as_deref(), Some("Intel"));
    assert_eq!(v("gpu_count").as_deref(), Some("1"));
    assert_eq!(v("display_refresh_max").as_deref(), Some("143.98\u{a0}Hz"));
    assert_eq!(v("memory_total").as_deref(), Some("32\u{a0}GiB"));
}

#[test]
fn a_text_with_an_absent_slot_is_absent() {
    let f = facts(&X3D);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    let text = |slot: Slot| {
        Text(vec![
            Piece::Words("Value: ".to_owned()),
            Piece::Slot(slot),
            Piece::Words(".".to_owned()),
        ])
    };
    let p = profile();
    assert_eq!(
        fill(
            &text(Slot::Fact("cpu.pkg0.ccd0.l3_bytes".to_owned())),
            &m,
            &p
        )
        .as_deref(),
        Some("Value: 96\u{a0}MiB.")
    );
    assert_eq!(
        fill(&text(Slot::Count("cpu.pkg0.ccd*.kind".to_owned())), &m, &p).as_deref(),
        Some("Value: 2.")
    );
    assert_eq!(
        fill(&text(Slot::Fact("bios.version".to_owned())), &m, &p),
        None
    );
    assert_eq!(
        fill(&text(Slot::Named("display_refresh_max".to_owned())), &m, &p),
        None
    );
    assert_eq!(
        fill(
            &text(Slot::Count("gpu.*.kind".to_owned())),
            &Machine::NONE,
            &p
        ),
        None
    );
}

#[test]
fn hostile_values_are_absent_or_escaped() {
    let hostile = [
        ("cpu.vendor", "AuthenticAMD"),
        ("cpu.name", "<b>CPU</b>\u{202e}gpj.exe\n"),
        ("cpu.pkg0.ccd0.kind", "ccd"),
        ("cpu.pkg0.ccd0.cores", "NaN"),
        ("cpu.pkg0.ccd0.lps", "18446744073709551615"),
        ("cpu.pkg0.ccd0.l3_bytes", "18446744073709551615"),
        ("cpu.pkg0.ccd1.kind", "ccd"),
        ("cpu.pkg0.ccd1.cores", "-8"),
        ("cpu.pkg0.ccd1.l3_bytes", "-1"),
        ("gpu.0.name", "[link](http://x)"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.dedicated_bytes", "0"),
        ("display.0.refresh_rates", "NaN, inf, -60, 1e9 Hz"),
        ("memory.0.size", "18446744073709551615 GiB"),
        ("memory.1.size", "16 GiB"),
    ];
    let v = |n: &str| named_value(&hostile, n);
    let name = v("cpu_name").expect("a name");
    assert!(
        !name.contains('\u{202e}') && !name.contains('\n'),
        "{}",
        name.escape_debug()
    );
    assert_eq!(v("core_count"), None);
    assert_eq!(v("thread_count"), None);
    assert_eq!(v("ccd_cores"), None);
    assert_eq!(v("vcache_l3"), None);
    assert_eq!(v("render_gpu").as_deref(), Some("[link](http://x)"));
    assert_eq!(v("render_gpu_vram"), None);
    assert_eq!(v("display_refresh_max"), None);
    assert_eq!(v("memory_total"), None);
    let f = facts(&hostile);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    let huge = value(
        &Slot::Fact("cpu.pkg0.ccd0.l3_bytes".to_owned()),
        &m,
        &profile(),
    );
    assert!(
        huge.as_deref().is_some_and(|h| h.ends_with("GiB")),
        "{}",
        huge.unwrap_or_default()
    );
    assert_eq!(
        value(
            &Slot::Fact("cpu.pkg0.ccd1.l3_bytes".to_owned()),
            &m,
            &profile()
        ),
        None
    );
    let long = "x".repeat(10_000);
    let f = facts(&[("cpu.name", long.as_str())]);
    let m = Machine {
        facts: Some(&f),
        sources: None,
    };
    let shown = value(&Slot::Named("cpu_name".to_owned()), &m, &profile()).expect("a value");
    assert!(shown.len() <= MAX_VALUE, "{}", shown.len());
}

#[test]
fn sizes_read_as_the_window_writes_memory() {
    let p = profile();
    assert_eq!(bytes_text(&p, 100_663_296), "96\u{a0}MiB");
    assert_eq!(bytes_text(&p, 17_179_869_184), "16\u{a0}GiB");
    assert_eq!(bytes_text(&p, 16_974_888_960), "15.8\u{a0}GiB");
    assert_eq!(bytes_text(&p, 2048), "2\u{a0}KiB");
    assert_eq!(bytes_text(&p, 0), "0\u{a0}KiB");
}

#[test]
fn source_count_counts_the_sources_that_deliver() {
    use perfy_model::status::ReasonCode;
    let mut s = BTreeMap::new();
    s.insert("a".to_owned(), SourceStatus::Ok);
    s.insert(
        "b".to_owned(),
        SourceStatus::Degraded {
            reason: ReasonCode::Transient,
            detail: String::new(),
        },
    );
    s.insert(
        "c".to_owned(),
        SourceStatus::Disabled {
            reason: ReasonCode::DisabledByConfig,
        },
    );
    let m = Machine {
        facts: None,
        sources: Some(&s),
    };
    assert_eq!(
        value(&Slot::Named("source_count".to_owned()), &m, &profile()).as_deref(),
        Some("2")
    );
}

#[test]
fn every_named_slot_is_known_and_none_panics_on_random_facts() {
    let p = profile();
    perfy_testkit::check("learn-slots", 3_000, |rng, _| {
        let mut f = BTreeMap::new();
        const KEYS: [&str; 10] = [
            "cpu.vendor",
            "cpu.pkg0.ccd0.l3_bytes",
            "cpu.pkg0.ccd1.l3_bytes",
            "cpu.pkg0.ccd0.cores",
            "cpu.pkg0.ccd0.kind",
            "gpu.0.kind",
            "gpu.0.name",
            "gpu.0.dedicated_bytes",
            "display.0.refresh_rates",
            "memory.0.size",
        ];
        const VALUES: [&str; 9] = [
            "AuthenticAMD",
            "ccd",
            "discrete",
            "8",
            "100663296",
            "NaN",
            "-1",
            "60.00, 144.00 Hz",
            "99999999999999999999 GiB",
        ];
        for _ in 0..rng.below(10) {
            f.insert(
                KEYS[rng.below(KEYS.len() as u64) as usize].to_owned(),
                VALUES[rng.below(VALUES.len() as u64) as usize].to_owned(),
            );
        }
        let m = Machine {
            facts: Some(&f),
            sources: None,
        };
        for name in NAMES.iter().chain(more::NAMES.iter()) {
            if let Some(v) = value(&Slot::Named((*name).to_owned()), &m, &p)
                && v.len() > MAX_VALUE
            {
                return Err(format!("{name} is {} bytes", v.len()));
            }
        }
        Ok(())
    });
}

/// Item 458 (j): a lesson gives the page file's setting in the words Components shows ("automatic" was the stored
/// token); a value it does not know stays as it is.
#[test]
fn the_page_file_setting_reads_as_components_says_it() {
    let fact = |mode: &str| {
        let f = facts(&[("pagefile.mode", mode)]);
        let m = Machine {
            facts: Some(&f),
            sources: None,
        };
        value(&Slot::Fact("pagefile.mode".to_owned()), &m, &profile())
    };
    assert_eq!(
        [
            fact("automatic"),
            fact("system managed"),
            fact("custom"),
            fact("none")
        ],
        [
            Some("managed by Windows on all drives".to_owned()),
            Some("size managed by Windows".to_owned()),
            Some("custom size".to_owned()),
            Some("none".to_owned()),
        ]
    );
}
