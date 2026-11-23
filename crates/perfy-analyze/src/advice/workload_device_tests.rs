// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::super::*;
use super::{DEVICE, is_device};
use crate::advice::Source;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

const DISCRETE: &str = "10DE:2684";
const INTEGRATED: &str = "1002:164E";

fn res(kind: ResourceKind, name: &str) -> ResourceRef {
    ResourceRef::new(kind, name)
}

fn hdd_ref(model: &str) -> ResourceRef {
    ResourceRef::disk(model, Some(Media::Hdd))
}

fn nvme_ref(model: &str) -> ResourceRef {
    ResourceRef::disk(model, Some(Media::Nvme))
}

/// `n` days of `w`, 3600 s each with one session each, LIMITED; `f` fills each day's aggregate and session.
fn days(
    w: Workload,
    n: i64,
    f: impl Fn(&mut DayAggregate, &mut SessionSummary),
) -> WorkloadTelemetry {
    let mut days = Vec::new();
    let mut sessions = Vec::new();
    for d in 0..n {
        let start = Timestamp::from_secs(NOW - d * DAY);
        let mut a = DayAggregate {
            workload: w,
            day: Date::of(start),
            seconds: 3600,
            confidence_sum: 0.85 * 3600.0,
            confidence_n: 3600,
            states: vec![(State::Limited, 3600)],
            dominant: Vec::new(),
            on: Vec::new(),
            tags: Vec::new(),
            overlaps: None,
        };
        let mut s = SessionSummary {
            workload: w,
            start,
            end: Timestamp::from_secs(NOW - d * DAY + 3600),
            seconds: 3600,
            limiters: Vec::new(),
            peaks: Vec::new(),
            means: Vec::new(),
            top: vec![("game.exe".to_owned(), 0.9)],
            fps_p50: None,
            fps_p1: None,
            game: Some("game.exe".to_owned()),
            fps_capped: None,
        };
        f(&mut a, &mut s);
        days.push(a);
        sessions.push(s);
    }
    WorkloadTelemetry {
        days,
        sessions,
        versions: vec![8],
        ..WorkloadTelemetry::empty(
            Timestamp::from_secs(NOW - 7 * DAY),
            Timestamp::from_secs(NOW),
        )
    }
}

/// Episodes of `resource` tagged `tag` (none when `tag` is `None`) during `w`, one per day in `on`.
fn episodes(
    resource: &ResourceRef,
    tag: Option<Tag>,
    w: Option<Workload>,
    on: &[i64],
) -> Vec<EpisodeSummary> {
    on.iter()
        .map(|d| EpisodeSummary {
            resource: resource.clone(),
            start: Timestamp::from_secs(NOW - d * DAY),
            end: Timestamp::from_secs(NOW - d * DAY + 120),
            sustained: true,
            tags: {
                let mut t = Tags::default();
                if let Some(tag) = tag {
                    t.insert(tag);
                }
                t
            },
            workload: w,
            top: vec![("game.exe".to_owned(), 0.9)],
        })
        .collect()
}

fn run(t: &WorkloadTelemetry) -> WorkloadAdvice {
    evaluate(&WorkloadInputs {
        now: Timestamp::from_secs(NOW),
        telemetry: t,
        day0: None,
        inventory: None,
        facts: &PlatformFacts::builtin(),
        history: None,
        power_limits: None,
    })
}

/// The item of `rule`, in a workload's section or among the cross-workload items.
fn find(a: &WorkloadAdvice, rule: RuleKey) -> TelemetryItem {
    a.sections
        .iter()
        .flat_map(|s| s.items.iter())
        .chain(a.cross.iter())
        .find(|i| i.rule == rule)
        .cloned()
        .unwrap_or_else(|| panic!("{rule:?} in {}", a.render()))
}

/// The values of an item's device lines.
fn devices(item: &TelemetryItem) -> Vec<&str> {
    item.evidence
        .iter()
        .filter(|e| is_device(e))
        .map(|e| e.value.as_str())
        .collect()
}

/// A device line reads `telemetry device` on the wire and in the report.
#[test]
fn a_device_line_is_a_telemetry_line_named_device() {
    let line = Evidence::telemetry(DEVICE, "GPU 10DE:2684");
    assert!(is_device(&line));
    assert_eq!(line.source.text(), "telemetry device");
    assert!(!is_device(&Evidence::telemetry("data period", "x")));
    assert!(!is_device(&Evidence::inventory("device", "x")));
}

/// D-18 (item 396): a GPU-bound game names the graphics card that limited it most, as its PCI vendor and device ids,
/// not the integrated GPU that limited a few seconds; once, whatever the days.
#[test]
fn a_gpu_item_names_the_card_that_limited_the_workload_most() {
    let t = days(Workload::Game, 4, |a, _| {
        a.dominant = vec![
            (res(ResourceKind::Gpu, INTEGRATED), 300),
            (res(ResourceKind::Gpu, DISCRETE), 2500),
        ];
        a.on = vec![(res(ResourceKind::Gpu, INTEGRATED), 3000)];
    });
    let item = find(&run(&t), RuleKey::GameGpu);
    assert_eq!(devices(&item), ["GPU 10DE:2684"]);
}

/// D-18: a VRAM item names the card whose graphics memory was full most, written as the card (`GPU`), so that GPU
/// and VRAM items name one card alike.
#[test]
fn a_vram_item_names_the_card_whose_memory_was_full() {
    let t = days(Workload::Game, 4, |a, _| {
        a.dominant = vec![(res(ResourceKind::Gpu, DISCRETE), 1800)];
        a.on = vec![
            (res(ResourceKind::Vram, INTEGRATED), 100),
            (res(ResourceKind::Vram, DISCRETE), 900),
        ];
        a.tags = vec![(Tag::Spill, 300)];
    });
    let item = find(&run(&t), RuleKey::GameVram);
    assert_eq!(devices(&item), ["GPU 10DE:2684"]);
}

/// D-18: the drives of X.nvme are the NVMe drives of its throttling episodes, by model, in name order; a hard disk
/// episode in the same seconds is not one of them. The lines follow the cause and when lines.
#[test]
fn x_nvme_names_its_nvme_drives_after_the_cause_and_when() {
    let mut t = days(Workload::Other, 1, |_, _| {});
    t.sessions.clear();
    for (resource, on) in [
        (nvme_ref("Fixture NVMe B"), &[0, 1][..]),
        (nvme_ref("Fixture NVMe A"), &[2][..]),
        (hdd_ref("Fixture HDD"), &[0][..]),
    ] {
        t.episodes
            .extend(episodes(&resource, Some(Tag::NvmeThermal), None, on));
    }
    let item = find(&run(&t), RuleKey::CrossNvme);
    assert_eq!(
        devices(&item),
        ["DISK Fixture NVMe A", "DISK Fixture NVMe B"]
    );
    let sources: Vec<&Source> = item.evidence.iter().take(4).map(|e| &e.source).collect();
    assert_eq!(
        sources,
        [
            &Source::Cause,
            &Source::When,
            &Source::Telemetry(DEVICE.to_owned()),
            &Source::Telemetry(DEVICE.to_owned())
        ]
    );
}

/// D-18: X.hdd names the hard disk of its write-slowdown episodes.
#[test]
fn x_hdd_names_its_hard_disk() {
    let mut t = days(Workload::Other, 1, |_, _| {});
    t.sessions.clear();
    t.episodes = episodes(&hdd_ref("Fixture HDD"), Some(Tag::SmrCliff), None, &[0, 2]);
    let item = find(&run(&t), RuleKey::CrossHdd);
    assert_eq!(devices(&item), ["DISK Fixture HDD"]);
}

/// D-18: GAME.disk names the hard disk that limited the game; when none limited a second of the rollups and the item
/// rests on stutter while the game read from a hard disk, that disk.
#[test]
fn game_disk_names_the_hard_disk_the_game_waited_for() {
    let limited = days(Workload::Game, 3, |a, _| {
        a.dominant = vec![(hdd_ref("WDC WD80EAAZ-00BXBB0"), 600)];
    });
    assert_eq!(
        devices(&find(&run(&limited), RuleKey::GameDisk)),
        ["DISK WDC WD80EAAZ-00BXBB0"]
    );
    let mut reads = days(Workload::Game, 3, |a, _| {
        a.tags = vec![(Tag::StutterDisk, 120)];
    });
    reads.episodes = episodes(&hdd_ref("WDC WD60EZAZ"), None, Some(Workload::Game), &[1]);
    let item = find(&run(&reads), RuleKey::GameDisk);
    assert!(
        item.summary.contains("read its data from a hard disk"),
        "{}",
        item.summary
    );
    assert_eq!(devices(&item), ["DISK WDC WD60EZAZ"]);
}

/// D-18: an item about no one device (the processor's main thread here) has no device line, and a resource without a
/// name gives none.
#[test]
fn an_item_about_no_one_device_or_an_unnamed_one_has_no_device_line() {
    let cpu = days(Workload::Game, 4, |a, _| {
        a.dominant = vec![(res(ResourceKind::Cpu1T, ""), 2500)];
    });
    let item = find(&run(&cpu), RuleKey::GameCpu1t);
    assert!(devices(&item).is_empty(), "{:?}", item.evidence);
    let unnamed = days(Workload::Game, 4, |a, _| {
        a.dominant = vec![(res(ResourceKind::Gpu, ""), 2500)];
    });
    let item = find(&run(&unnamed), RuleKey::GameGpu);
    assert!(devices(&item).is_empty(), "{:?}", item.evidence);
}

/// Every GPU and VRAM rule is about one graphics card and every disk rule about drives; [`super::about`] lists each
/// rule once (the match is exhaustive).
#[test]
fn the_gpu_vram_and_disk_rules_are_about_a_device() {
    use super::{About, about};
    for rule in [
        RuleKey::GameGpu,
        RuleKey::VrGpu,
        RuleKey::RenderGpu,
        RuleKey::GameGpuPower,
    ] {
        assert_eq!(about(rule), About::Card(ResourceKind::Gpu), "{rule:?}");
    }
    for rule in [RuleKey::GameVram, RuleKey::AiVram, RuleKey::RenderVram] {
        assert_eq!(about(rule), About::Card(ResourceKind::Vram), "{rule:?}");
    }
    for rule in [RuleKey::GameDisk, RuleKey::CrossNvme, RuleKey::CrossHdd] {
        assert_eq!(about(rule), About::Drives, "{rule:?}");
    }
    for rule in [
        RuleKey::AiWrongGpu,
        RuleKey::CrossNetwork,
        RuleKey::GameDisplay,
    ] {
        assert_eq!(about(rule), About::Nothing, "{rule:?}");
    }
}

/// A resource with no seconds names no card or drive.
#[test]
fn a_resource_without_seconds_is_not_the_busiest() {
    let list = [(res(ResourceKind::Gpu, DISCRETE), 0)];
    assert_eq!(super::busiest(&list, ResourceKind::Gpu), None);
    let list = [
        (res(ResourceKind::Gpu, INTEGRATED), 0),
        (res(ResourceKind::Gpu, DISCRETE), 1),
    ];
    assert_eq!(super::busiest(&list, ResourceKind::Gpu), Some(DISCRETE));
}

/// GAME.disk without a hard disk in the rollups names the hard disks of the game's sessions that limited it for a
/// second or more and of the game's disk episodes: not a hard disk with none, not an NVMe drive, not another
/// workload's episode.
#[test]
fn game_disk_names_only_the_game_s_hard_disks_that_waited() {
    let mut t = days(Workload::Game, 3, |a, s| {
        a.tags = vec![(Tag::StutterDisk, 120)];
        s.limiters = vec![
            (nvme_ref("Fixture NVMe"), 100),
            (hdd_ref("Fixture HDD idle"), 0),
            (hdd_ref("Fixture HDD limiting"), 50),
        ];
    });
    t.episodes = [
        (hdd_ref("Fixture HDD of a build"), Workload::Build),
        (nvme_ref("Fixture NVMe episode"), Workload::Game),
        (hdd_ref("Fixture HDD episode"), Workload::Game),
    ]
    .iter()
    .flat_map(|(r, w)| episodes(r, None, Some(*w), &[1]))
    .collect();
    let item = find(&run(&t), RuleKey::GameDisk);
    assert_eq!(
        devices(&item),
        ["DISK Fixture HDD episode", "DISK Fixture HDD limiting"]
    );
}

/// The card of a GPU item is read from the GPU seconds first, the card of a VRAM item from the graphics memory's: with
/// the integrated GPU limiting and the discrete card's memory full, each names its own.
#[test]
fn a_gpu_item_and_a_vram_item_read_their_own_resource_first() {
    let t = days(Workload::Game, 4, |a, _| {
        a.dominant = vec![(res(ResourceKind::Gpu, INTEGRATED), 2500)];
        a.on = vec![(res(ResourceKind::Vram, DISCRETE), 900)];
        a.tags = vec![(Tag::Spill, 300)];
    });
    let advice = run(&t);
    assert_eq!(
        devices(&find(&advice, RuleKey::GameGpu)),
        ["GPU 1002:164E"],
        "the GPU seconds"
    );
    assert_eq!(
        devices(&find(&advice, RuleKey::GameVram)),
        ["GPU 10DE:2684"],
        "the memory seconds"
    );
}

/// GAME.disk from stutter while loading needs a minute of it and a hard disk the game used: one that limited some
/// gaming seconds, one that limited a session for a second or more, or one the game read from.
#[test]
fn game_disk_from_stutter_needs_a_minute_and_a_hard_disk_the_game_used() {
    let fires = |stutter: u64, f: &dyn Fn(&mut DayAggregate, &mut SessionSummary)| {
        let t = days(Workload::Game, 3, |a, s| {
            a.tags = vec![(Tag::StutterDisk, stutter)];
            f(a, s);
        });
        run(&t)
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .any(|i| i.rule == RuleKey::GameDisk)
    };
    let hdd_limiting = |_: &mut DayAggregate, s: &mut SessionSummary| {
        s.limiters = vec![(hdd_ref("Fixture HDD"), 50)];
    };
    // 60 s of stutter over three days.
    assert!(fires(20, &hdd_limiting));
    assert!(!fires(19, &hdd_limiting), "under a minute of stutter");
    // A disk that is not a hard disk, or a hard disk that limited no second, is not the game's hard disk.
    assert!(!fires(20, &|_, s| {
        s.limiters = vec![(nvme_ref("Fixture NVMe"), 100)];
    }));
    assert!(!fires(20, &|_, s| {
        s.limiters = vec![(hdd_ref("Fixture HDD"), 0)];
    }));
    // A hard disk that limited a few gaming seconds, below the item's own share, counts.
    assert!(fires(20, &|a, _| {
        a.dominant = vec![(hdd_ref("Fixture HDD"), 30)];
    }));
}

/// The step names the games of the sessions a hard disk limited, not the games of the other sessions.
#[test]
fn the_game_disk_step_names_the_games_a_hard_disk_limited() {
    let mut t = days(Workload::Game, 3, |a, _| {
        a.dominant = vec![(hdd_ref("Fixture HDD"), 600)];
    });
    let limiters = [
        vec![(hdd_ref("Fixture HDD"), 50)],
        vec![(nvme_ref("Fixture NVMe"), 100)],
        vec![(hdd_ref("Fixture HDD"), 0)],
    ];
    for (i, (s, l)) in t.sessions.iter_mut().zip(limiters).enumerate() {
        s.game = Some(["limited.exe", "nvme.exe", "idle.exe"][i].to_owned());
        s.limiters = l;
    }
    let item = find(&run(&t), RuleKey::GameDisk);
    let step = item
        .actions
        .iter()
        .chain(item.purchase.iter().map(|p| &p.text))
        .find(|x| x.contains("install folders"))
        .expect("the move step")
        .clone();
    assert!(step.contains("(limited.exe)"), "{step}");
}

/// GAME.disk names the programs of the game's episodes on a hard disk, or on a disk with stutter while loading, not
/// those of another workload or of a disk with neither.
#[test]
fn game_disk_names_the_programs_of_the_games_disk_episodes() {
    let mut t = days(Workload::Game, 3, |a, _| {
        a.dominant = vec![(hdd_ref("Fixture HDD"), 600)];
    });
    let with = |resource: &ResourceRef, tag: Option<Tag>, w: Workload, image: &str| {
        let mut e = episodes(resource, tag, Some(w), &[1]);
        for x in &mut e {
            x.top = vec![(image.to_owned(), 0.9)];
        }
        e
    };
    t.episodes = [
        with(
            &hdd_ref("Fixture HDD"),
            None,
            Workload::Game,
            "hddreader.exe",
        ),
        with(
            &nvme_ref("Fixture NVMe"),
            Some(Tag::StutterDisk),
            Workload::Game,
            "stutterer.exe",
        ),
        with(&nvme_ref("Fixture NVMe"), None, Workload::Game, "plain.exe"),
        with(
            &hdd_ref("Fixture HDD"),
            None,
            Workload::Build,
            "builder.exe",
        ),
    ]
    .concat();
    let item = find(&run(&t), RuleKey::GameDisk);
    let cause = item
        .evidence
        .iter()
        .find(|e| e.source == Source::Cause)
        .expect("a cause line")
        .value
        .clone();
    assert!(
        cause.contains("hddreader.exe") && cause.contains("stutterer.exe"),
        "{cause}"
    );
    assert!(
        !cause.contains("plain.exe") && !cause.contains("builder.exe"),
        "{cause}"
    );
}
