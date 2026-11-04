//! Scrubbing recorded traces: placeholders for machine identifiers and image names, series and time cuts.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod fixtures;

use fixtures::*;
use perfy_model::frame::SampleFlags;
use perfy_model::identity::EntityKey;
use perfy_model::units::Unit;
use perfy_replay::scrub::{ScrubOptions, ScrubReport, scrub};
use perfy_replay::trace::*;

const GPU: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_E4521DA2&REV_C0\6&2C3A8D11&0&00000019";
const NET: &str = "{3f2504e0-4f89-11d3-9a0c-0305e82c3301}";
const SERIAL: &str = "S6XNNS0X123456A";

/// A recorded trace with a GPU, two disks, a network interface and process rows with personal image names.
fn recorded() -> Trace {
    let gpu = EntityKey::gpu(GPU).expect("gpu");
    let disk_a = EntityKey::disk("Example NVMe 4TB", SERIAL).expect("disk");
    let disk_b = EntityKey::disk("Example NVMe 4TB", "S6XNNS0X654321B").expect("disk");
    let net = EntityKey::net(NET).expect("net");
    let header = TraceHeader {
        origin: Origin::Recorded,
        note: "recorded by perfy-collector 0.1.0, source native".into(),
        groups: vec![group(1, SECOND), group(2, 30 * SECOND)],
        series: vec![
            series(
                1,
                1,
                desc(
                    "cpu.busy",
                    EntityKey::cpu_package(0),
                    "pdh-cpu",
                    Unit::Ratio,
                    1e-3,
                ),
            ),
            series(
                2,
                1,
                desc("gpu.util.3d", gpu.clone(), "pdh", Unit::Ratio, 1e-3),
            ),
            series(3, 1, desc("net.rx", net, "iphlp", Unit::BytePerSecond, 1.0)),
            series(4, 2, desc("disk.temp", disk_a, "nvme", Unit::Celsius, 1.0)),
            series(5, 2, desc("disk.temp", disk_b, "nvme", Unit::Celsius, 1.0)),
            series(
                6,
                1,
                desc("gpu.temp.hotspot", gpu, "adlx", Unit::Celsius, 0.1),
            ),
        ],
    };
    let mut frames = Vec::new();
    let mut processes = Vec::new();
    for s in 0..60 {
        frames.push(frame(
            1,
            at(s),
            &[
                (1, Some(0.5), SampleFlags::NONE),
                (2, Some(0.25), SampleFlags::NONE),
                (3, Some(1e6), SampleFlags::NONE),
                (6, None, SampleFlags::STALE),
            ],
        ));
        if s % 30 == 0 {
            frames.push(frame(
                2,
                at(s),
                &[
                    (4, Some(41.0), SampleFlags::NONE),
                    (5, Some(39.0), SampleFlags::NONE),
                ],
            ));
        }
        processes.push(section(
            1,
            at(s),
            vec![
                process_row(100, 1, "cargo.exe"),
                process_row(200, 2, "SecretProject.exe"),
                process_row(300, 3, "JaneDoeTool.exe"),
                process_row(0, 0, ""),
            ],
        ));
    }
    Trace {
        header,
        frames,
        processes,
    }
}

fn options(keep: &[(&str, Option<&str>)], seconds: Option<u64>) -> ScrubOptions {
    ScrubOptions {
        note: "e2e: scrubbed native recording".into(),
        keep: keep
            .iter()
            .map(|(m, e)| ((*m).to_owned(), e.map(str::to_owned)))
            .collect(),
        seconds,
    }
}

fn run(trace: &Trace, options: &ScrubOptions) -> (ScrubReport, Vec<u8>) {
    let bytes = trace.to_bytes().expect("encodes");
    scrub(&bytes[..], Vec::new(), options).expect("scrubs")
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

#[test]
fn identifiers_and_personal_image_names_are_replaced() {
    let (report, bytes) = run(&recorded(), &options(&[], None));
    for secret in [
        SERIAL,
        "S6XNNS0X654321B",
        "3f2504e0",
        "E4521DA2",
        "2C3A8D11",
        "SecretProject",
        "JaneDoe",
    ] {
        assert!(!contains(&bytes, secret), "{secret} left in the output");
    }
    let t = Trace::from_bytes(&bytes).expect("a valid trace");
    assert_eq!(t.header.note, "e2e: scrubbed native recording");
    assert_eq!(t.header.origin, Origin::Recorded);
    let keys: Vec<&str> = t
        .header
        .series
        .iter()
        .map(|s| s.desc.key.entity.as_str())
        .collect();
    assert_eq!(
        keys,
        [
            "cpu/pkg0",
            r"gpu/PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0&0&0&00000001",
            "net/{00000000-0000-0000-0000-000000000001}",
            "disk/Example%20NVMe%204TB/SERIAL-1",
            "disk/Example%20NVMe%204TB/SERIAL-2",
            r"gpu/PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0&0&0&00000001",
        ],
        "one placeholder per entity, the same for every series of it"
    );
    let images: Vec<&str> = t.processes[0].data.rows.iter().map(|r| &*r.image).collect();
    assert_eq!(images, ["cargo.exe", "app01.exe", "app02.exe", ""]);
    assert_eq!(
        report,
        ScrubReport {
            series_in: 6,
            series_out: 6,
            frames_in: 62,
            frames_out: 62,
            sections_out: 60,
            entities_replaced: 4,
            images_renamed: 2,
        }
    );
    let original = recorded();
    assert_eq!(t.frames, original.frames, "values, flags and ticks stay");
}

#[test]
fn series_and_time_window_can_be_cut() {
    let keep = options(
        &[("cpu.busy", Some("cpu/pkg0")), ("disk.temp", None)],
        Some(30),
    );
    let (report, bytes) = run(&recorded(), &keep);
    let t = Trace::from_bytes(&bytes).expect("a valid trace");
    let metrics: Vec<&str> = t
        .header
        .series
        .iter()
        .map(|s| s.desc.key.metric.as_str())
        .collect();
    assert_eq!(metrics, ["cpu.busy", "disk.temp", "disk.temp"]);
    assert_eq!(
        t.frames.len(),
        31,
        "30 one-second frames and one 30 s frame"
    );
    assert!(t.frames.iter().all(|f| f.tick < at(30)));
    assert_eq!(t.processes.len(), 30);
    assert_eq!((report.series_out, report.frames_out), (3, 31));

    let only_disks = options(&[("disk.temp", None)], None);
    let (_, bytes) = run(&recorded(), &only_disks);
    let t = Trace::from_bytes(&bytes).expect("a valid trace");
    assert_eq!(t.header.groups.len(), 1, "the 1 s group has no series left");
    assert_eq!(t.frames.len(), 2);
    assert!(
        t.processes.is_empty(),
        "process rows ride on the 1 s frames, which are dropped"
    );
}

#[test]
fn scrubbing_is_deterministic_and_idempotent() {
    let opts = options(&[], None);
    let (_, once) = run(&recorded(), &opts);
    let (_, again) = run(&recorded(), &opts);
    assert_eq!(once, again);
    let (_, twice) = scrub(&once[..], Vec::new(), &opts).expect("scrubs");
    assert_eq!(twice, once, "placeholders and kept names stay as they are");
}

#[test]
fn a_bad_note_or_a_corrupt_input_is_refused() {
    let mut opts = options(&[], None);
    opts.note = "two\nlines".into();
    let bytes = recorded().to_bytes().expect("encodes");
    assert!(matches!(
        scrub(&bytes[..], Vec::new(), &opts),
        Err(TraceError::Encode(_))
    ));
    let cut = &bytes[..bytes.len() - 10];
    assert!(matches!(
        scrub(cut, Vec::new(), &options(&[], None)),
        Err(TraceError::Decode { .. })
    ));
}
