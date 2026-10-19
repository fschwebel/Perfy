#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use crate::edid::{RangeLimits, Timing};
use perfy_model::time::ManualClock;
use perfy_testkit::TestDir;
use std::sync::Mutex;

/// The EDID facts of this machine's monitor as parsed (scrubbed: generic manufacturer and product).
fn edid_4k60() -> Edid {
    Edid {
        manufacturer: "ABC".to_owned(),
        product: 0x1234,
        version: 1,
        revision: 3,
        name: Some("Example 4K".to_owned()),
        preferred: Some(Timing {
            width: 3840,
            height: 2160,
            refresh_mhz: 60_000,
        }),
        timings: vec![
            Timing {
                width: 3840,
                height: 2160,
                refresh_mhz: 60_000,
            },
            Timing {
                width: 3840,
                height: 2160,
                refresh_mhz: 29_970,
            },
        ],
        range: Some(RangeLimits {
            v_min_hz: 56,
            v_max_hz: 61,
            range_only: false,
        }),
    }
}

/// A scrubbed snapshot shaped like this machine's (one 4K60 monitor without VRR range, an RX 9070 with a
/// 256 MiB BAR, automatic pagefile, no `.wslconfig`, one PATH folder writable by Authenticated Users).
fn machine_like() -> Snapshot {
    let mut f = Facts::default();
    f.put("display.count", "1");
    display_items(&mut f, 0, Some(Some(&edid_4k60())));
    f.put("gpu.count", "1");
    gpu_items(
        &mut f,
        0,
        Some((0x1002, 0x7550)),
        Some(16 * GIB),
        Some(256 * MIB),
    );
    gpu_class_items(
        &mut f,
        0,
        gpu_kind(Some(0x3), Some(16 * GIB)),
        Some(16 * GIB),
        Some(true),
    );
    disk_items(
        &mut f,
        &[
            ("WD_BLACK SN850X 4000GB".to_owned(), "nvme"),
            ("WDC WD60EZAZ-00SF3B0".to_owned(), "hdd"),
        ],
    );
    disk_volume_items(
        &mut f,
        &[vec![1], vec![0]],
        &[(b'C', vec![1]), (b'D', vec![0])],
        Some(b'C'),
    );
    f.put(
        "pagefile.mode",
        pagefile_mode(&[r"?:\pagefile.sys".to_owned()]),
    );
    f.put("pagefile.config", r"?:\pagefile.sys");
    f.put("wsl.config", "absent");
    path_items(
        &mut f,
        &[
            (r"C:\WINDOWS\system32".to_owned(), PathAcl::AdminOnly),
            (
                r"C:\ExampleSDK\1.0\Bin".to_owned(),
                acl_of(Err(secdesc::AclProblem::WritableBy {
                    sid: "S-1-5-11".to_owned(),
                    mask: 0x0013_01BF,
                })),
            ),
            (
                r"C:\Users\someone\bin".to_owned(),
                PathAcl::Missing(ParentCheck {
                    parent: Some(r"C:\Users\someone".to_owned()),
                    acl: ParentAcl::Creatable("owner a local or domain account".to_owned()),
                }),
            ),
        ],
    );
    f.into_snapshot(Timestamp::from_secs(1_791_115_200))
}

fn text(s: &Snapshot) -> String {
    s.items()
        .iter()
        .map(|i| format!("{} = {}\n", i.key, i.value))
        .collect()
}

/// Golden of the snapshot items (scrubbed by construction): keys, value formats and order.
#[test]
fn a_machine_like_snapshot_matches_its_golden() {
    let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/inventory-snapshot.txt");
    perfy_testkit::golden::assert_text(&golden, &text(&machine_like()));
}

#[test]
fn display_items_say_when_there_is_no_edid_or_no_vrr_range() {
    let mut f = Facts::default();
    display_items(&mut f, 0, None);
    display_items(&mut f, 1, Some(None));
    let mut e = edid_4k60();
    e.range = Some(RangeLimits {
        v_min_hz: 48,
        v_max_hz: 144,
        range_only: true,
    });
    display_items(&mut f, 2, Some(Some(&e)));
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("display.0.edid"), Some("absent"));
    assert_eq!(s.get("display.1.edid"), Some("invalid"));
    assert_eq!(s.get("display.2.vrr"), Some("48-144 Hz"));
    assert_eq!(s.get("display.2.refresh_rates"), Some("60.00, 29.97 Hz"));
}

#[test]
fn resizable_bar_is_on_only_when_one_bar_maps_the_whole_vram() {
    let state = |vram, bar| {
        let mut f = Facts::default();
        gpu_items(&mut f, 0, None, vram, bar);
        f.into_snapshot(Timestamp::from_secs(0))
            .get("gpu.0.resizable_bar")
            .unwrap()
            .to_owned()
    };
    assert_eq!(state(Some(16 * GIB), Some(16 * GIB)), "on");
    assert_eq!(state(Some(16 * GIB), Some(32 * GIB)), "on");
    assert_eq!(state(Some(16 * GIB), Some(256 * MIB)), "off");
    assert_eq!(state(None, Some(256 * MIB)), "unknown");
    assert_eq!(state(Some(0), Some(256 * MIB)), "unknown");
    assert_eq!(bytes_text(256 * MIB), "256 MiB");
    assert_eq!(bytes_text(16 * GIB), "16 GiB");
    assert_eq!(bytes_text(1000), "1000 B");
    assert_eq!(bytes_text(16_974_905_344), "16188.5 MiB");
}

#[test]
fn hybrid_flags_decide_the_gpu_kind_before_the_memory_size() {
    use perfy_win::d3dkmt::adapter_type::{HYBRID_DISCRETE, HYBRID_INTEGRATED};
    assert_eq!(
        gpu_kind(Some(HYBRID_INTEGRATED), Some(8 * GIB)),
        Some("integrated")
    );
    assert_eq!(
        gpu_kind(Some(HYBRID_DISCRETE), Some(512 * MIB)),
        Some("discrete")
    );
    assert_eq!(gpu_kind(Some(0x3), Some(256 * MIB)), Some("integrated"));
    assert_eq!(gpu_kind(None, Some(INTEGRATED_BELOW)), Some("discrete"));
    assert_eq!(gpu_kind(Some(0x3), None), None);
}

/// UIR-23: the GPU name and the network alias are escaped and bounded; blank names give no item; each interface
/// gets its entity key, the join key of its series.
#[test]
fn gpu_names_and_network_aliases_are_escaped_items() {
    let mut facts = Facts::default();
    gpu_name_item(&mut facts, 0, Some("  AMD Radeon RX 9070 "));
    gpu_name_item(&mut facts, 1, Some("   "));
    gpu_name_item(&mut facts, 2, None);
    net_items(
        &mut facts,
        &[
            (
                "net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}".to_owned(),
                "Ethernet \u{202e}2".to_owned(),
            ),
            (
                "net/{1f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}".to_owned(),
                "x".repeat(400),
            ),
        ],
    );
    let items: Vec<(&str, &str)> = facts
        .items()
        .iter()
        .map(|i| (i.key.as_str(), i.value.as_str()))
        .collect();
    assert_eq!(items[0], ("gpu.0.name", "AMD Radeon RX 9070"));
    assert!(
        !items
            .iter()
            .any(|(k, _)| k.starts_with("gpu.1") || k.starts_with("gpu.2"))
    );
    assert!(items.contains(&("net.count", "2")));
    assert!(items.contains(&("net.0.entity", "net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}")));
    let alias = items
        .iter()
        .find(|(k, _)| *k == "net.0.alias")
        .expect("alias")
        .1;
    assert!(
        !alias.contains('\u{202e}'),
        "bidirectional controls are escaped: {alias}"
    );
    assert!(alias.starts_with("Ethernet "), "{alias}");
    let long = items
        .iter()
        .find(|(k, _)| *k == "net.1.alias")
        .expect("alias")
        .1;
    assert!(long.len() <= 256, "{}", long.len());
}

#[test]
fn disk_classes_follow_the_bus_and_the_seek_penalty() {
    use crate::providers::disk::class_name;
    assert_eq!(class_name(17, Some(true)), "nvme");
    assert_eq!(class_name(11, Some(false)), "ssd");
    assert_eq!(class_name(11, Some(true)), "hdd");
    assert_eq!(class_name(7, None), "unknown");
}

/// Volume letters per disk: letter order, a spanned volume on every disk it spans, a disk without a letter has no
/// `volumes` key, and only the system volume's disk gets `system`.
#[test]
fn each_disk_lists_its_volume_letters_and_the_system_disk_is_marked() {
    let mut f = Facts::default();
    disk_volume_items(
        &mut f,
        &[vec![1], vec![0], vec![2], vec![3, 4]],
        &[
            (b'E', vec![0]),
            (b'C', vec![1]),
            (b'D', vec![0, 2]),
            (b'F', vec![1]),
            (b'G', vec![4]),
        ],
        Some(b'C'),
    );
    let items: Vec<(&str, &str)> = f
        .items()
        .iter()
        .map(|i| (i.key.as_str(), i.value.as_str()))
        .collect();
    assert_eq!(
        items,
        [
            ("disk.0.volumes", "C: F:"),
            ("disk.0.system", "yes"),
            ("disk.1.volumes", "D: E:"),
            ("disk.2.volumes", "D:"),
            ("disk.3.volumes", "G:"),
        ]
    );
}

#[test]
fn disks_without_volumes_or_a_known_system_letter_get_no_volume_keys() {
    let mut f = Facts::default();
    disk_volume_items(&mut f, &[vec![0], vec![1]], &[(b'D', vec![1])], None);
    let keys: Vec<&str> = f.items().iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys, ["disk.1.volumes"]);
}

/// Any Windows 11 PC: the disk that holds the system drive lists its letter and is the only system disk.
#[test]
fn os_the_system_drive_is_listed_on_the_one_system_disk() {
    let s = snapshot(Timestamp::from_secs(0));
    let system = std::env::var("SystemDrive")
        .expect("SystemDrive")
        .to_ascii_uppercase();
    let count: usize = s
        .get("disk.count")
        .and_then(|c| c.parse().ok())
        .expect("disk.count");
    let marked: Vec<usize> = (0..count)
        .filter(|i| s.get(&format!("disk.{i}.system")) == Some("yes"))
        .collect();
    assert_eq!(marked.len(), 1, "{}", text(&s));
    let volumes = s
        .get(&format!("disk.{}.volumes", marked[0]))
        .expect("the system disk's volumes");
    assert!(volumes.split(' ').any(|v| v == system), "{volumes}");
}

#[test]
fn pagefile_modes_follow_the_paging_files_entries() {
    let m = |e: &[&str]| pagefile_mode(&e.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    assert_eq!(m(&[r"?:\pagefile.sys"]), "automatic");
    assert_eq!(m(&[r"C:\pagefile.sys 0 0"]), "system managed");
    assert_eq!(m(&[r"C:\pagefile.sys"]), "system managed");
    assert_eq!(m(&[r"C:\pagefile.sys 16384 32768"]), "custom");
    assert_eq!(
        m(&[r"C:\pagefile.sys 0 0", r"D:\pagefile.sys 1024 2048"]),
        "custom"
    );
    assert_eq!(m(&[]), "none");
    assert_eq!(m(&[""]), "none");
}

/// The `.wslconfig` fact is its SHA-256, never its content; a missing file or profile says so.
#[test]
fn wslconfig_is_hashed_never_copied() {
    let dir = TestDir::new("inventory-wsl");
    let profile = dir.path().to_str().unwrap();
    assert_eq!(wslconfig_value(Some(profile)), "absent");
    std::fs::write(dir.join(".wslconfig"), "[wsl2]\nmemory=16GB\n").unwrap();
    let v = wslconfig_value(Some(profile));
    assert!(v.starts_with("sha256:") && v.len() == 7 + 64, "{v}");
    assert!(!v.contains("memory"));
    assert_eq!(wslconfig_value(None), "no user profile");
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    assert_eq!(
        wslconfig_value(Some(&format!(r"{windows}\ServiceProfiles\LocalService"))),
        "no user profile"
    );
}

/// A junction made with `mklink /J` (no privilege needed).
fn junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("mklink");
    assert!(status.success(), "mklink /J failed");
}

/// R14-F01: the user owns `.wslconfig` and its folder; a file reached through a junction or with a second link is
/// not read (it could name a file the user cannot read), and a plain one is.
#[test]
fn os_a_wslconfig_behind_a_junction_or_with_a_second_link_is_not_read() {
    let dir = TestDir::new("inventory-wsl-reparse");
    let real = dir.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join(".wslconfig"), "[wsl2]\n").unwrap();
    let plain = wslconfig_value(Some(real.to_str().unwrap()));
    assert!(plain.starts_with("sha256:"), "{plain}");
    let link = dir.join("profile");
    junction(&link, &real);
    assert_eq!(wslconfig_value(Some(link.to_str().unwrap())), "unreadable");
    let linked = dir.join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::hard_link(real.join(".wslconfig"), linked.join(".wslconfig")).unwrap();
    assert_eq!(
        wslconfig_value(Some(linked.to_str().unwrap())),
        "unreadable"
    );
}

/// R14-F01: a file read that does not end (an oplock whose holder never acknowledges the break) is given up after
/// the wait, at most [`MAX_WAITING_READS`] are left waiting, and reads run again once they end.
#[test]
fn a_blocked_file_read_is_given_up_and_waiting_reads_are_bounded() {
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let blocked = Arc::new(Mutex::new(blocked));
    let started = std::time::Instant::now();
    for _ in 0..MAX_WAITING_READS {
        let blocked = Arc::clone(&blocked);
        let read = read_with_wait(Duration::from_millis(50), move || {
            let _ = blocked.lock().map(|rx| rx.recv());
            FileRead::Absent
        });
        assert_eq!(read, FileRead::TimedOut);
    }
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&ran);
    let read = read_with_wait(FILE_WAIT, move || {
        flag.store(true, Ordering::SeqCst);
        FileRead::Absent
    });
    assert_eq!(read, FileRead::TimedOut, "skipped while two reads wait");
    assert!(!ran.load(Ordering::SeqCst), "the skipped read did not run");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    drop(release);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while WAITING_READS.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        read_with_wait(FILE_WAIT, || FileRead::Absent),
        FileRead::Absent
    );
}

#[test]
fn trustees_of_accounts_are_never_written_as_sids() {
    assert_eq!(trustee("S-1-5-11"), "Authenticated Users");
    assert_eq!(trustee("S-1-5-21-1-2-3-1001"), "a local or domain account");
    assert_eq!(trustee("S-1-5-80-123"), "S-1-5-80-123");
    assert_eq!(
        acl_of(Err(secdesc::AclProblem::OwnerNotTrusted(Some(
            "S-1-5-21-1-2-3-1001".to_owned()
        ))))
        .text(),
        "writable by non-admins: owner a local or domain account"
    );
    assert_eq!(acl_of(Ok(())), PathAcl::AdminOnly);
}

#[test]
fn profile_folders_in_path_entries_are_redacted() {
    assert_eq!(
        redact_profile(r"C:\Users\someone\bin"),
        r"C:\Users\<user>\bin"
    );
    assert_eq!(redact_profile(r"c:\users\someone"), r"c:\users\<user>");
    assert_eq!(
        redact_profile(r"C:\Users\Public\bin"),
        r"C:\Users\Public\bin"
    );
    assert_eq!(
        redact_profile(r"C:\Windows\System32"),
        r"C:\Windows\System32"
    );
    assert_eq!(
        split_path(r#"C:\a;;"C:\b c" ; C:\d\"#),
        vec![r"C:\a", r"C:\b c", r"C:\d\"]
    );
}

#[test]
fn facts_replace_control_characters_and_cut_long_values() {
    let mut f = Facts::default();
    f.put("a.b", "x\ny");
    f.put("a.c", &"é".repeat(1000));
    f.put("Bad Key", "v");
    let s = f.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("a.b"), Some("x y"));
    assert!(s.get("a.c").unwrap().len() <= inventory::MAX_VALUE);
    assert_eq!(s.items().len(), 2, "the invalid key is dropped");
}

/// The thread takes a snapshot at start and one per burst of triggers (after the settle time), and stops
/// when dropped.
#[test]
fn the_thread_snapshots_at_start_and_once_per_burst_of_triggers() {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(100)));
    let taken = Arc::new(Mutex::new(Vec::new()));
    let (done, wait) = mpsc::channel();
    let sink_taken = Arc::clone(&taken);
    let task = spawn_with(
        clock,
        Pacing {
            period: Duration::from_secs(3600),
            settle: Duration::from_millis(50),
            max_settle: Duration::from_secs(3600),
            facts_interval: FACTS_INTERVAL,
        },
        |t| Snapshot::new(t, Vec::new()).unwrap(),
        move |s| {
            sink_taken.lock().unwrap().push(s.taken_at);
            let _ = done.send(());
        },
    )
    .unwrap();
    wait.recv_timeout(Duration::from_secs(10))
        .expect("start snapshot");
    let trigger = task.trigger();
    for _ in 0..5 {
        trigger.request();
    }
    wait.recv_timeout(Duration::from_secs(10))
        .expect("burst snapshot");
    drop(task);
    assert_eq!(taken.lock().unwrap().len(), 2, "one snapshot for the burst");
}

/// SG3A-F03: triggers that keep coming faster than the settle time (an agent's facts alternating) do not postpone
/// the snapshot beyond the maximum wait after the first trigger.
#[test]
fn a_stream_of_triggers_gives_a_snapshot_within_the_maximum_wait() {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(100)));
    let (done, wait) = mpsc::channel();
    let task = spawn_with(
        clock,
        Pacing {
            period: Duration::from_secs(3600),
            settle: Duration::from_secs(10),
            max_settle: Duration::from_millis(300),
            facts_interval: FACTS_INTERVAL,
        },
        |t| Snapshot::new(t, Vec::new()).unwrap(),
        move |_| {
            let _ = done.send(());
        },
    )
    .unwrap();
    wait.recv_timeout(Duration::from_secs(10))
        .expect("start snapshot");
    let trigger = task.trigger();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let feeder = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            // Every 50 ms for up to 8 s: far more often than the 10 s settle time.
            for _ in 0..160 {
                if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                trigger.request();
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    };
    let got = wait.recv_timeout(Duration::from_secs(7));
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    feeder.join().unwrap();
    assert!(got.is_ok(), "no snapshot while the triggers kept coming");
}

/// A simulated time line for the inventory loop: scripted triggers, and a fact state (a counter) that each facts
/// trigger changes, as the agent hub does before it calls the listener.
struct Simulated {
    now: Duration,
    end: Duration,
    triggers: std::collections::VecDeque<(Duration, Cause)>,
    facts: Arc<Mutex<(Duration, u64)>>,
}

impl Waiter for Simulated {
    fn now(&self) -> Duration {
        self.now
    }

    fn wait(&mut self, timeout: Duration) -> Option<Message> {
        let until = self.now + timeout;
        match self.triggers.front().copied() {
            Some((at, cause)) if at <= until && at < self.end => {
                self.triggers.pop_front();
                self.now = self.now.max(at);
                let mut facts = self.facts.lock().unwrap();
                facts.0 = self.now;
                if cause == Cause::Facts {
                    facts.1 += 1;
                }
                Some(Message::Trigger(cause))
            }
            _ if until >= self.end => {
                self.now = self.end;
                Some(Message::Stop)
            }
            _ => {
                self.now = until;
                self.facts.lock().unwrap().0 = until;
                None
            }
        }
    }
}

/// Runs the inventory loop with production pacing over `end` of simulated time; the snapshots as (time, fact
/// state at that time).
fn simulate(end: Duration, triggers: Vec<(Duration, Cause)>) -> Vec<(Duration, u64)> {
    let facts = Arc::new(Mutex::new((Duration::ZERO, 0)));
    let mut waiter = Simulated {
        now: Duration::ZERO,
        end,
        triggers: triggers.into(),
        facts: Arc::clone(&facts),
    };
    let taken = Arc::new(Mutex::new(Vec::new()));
    let clock = ManualClock::new(Timestamp::from_secs(100));
    let record = Arc::clone(&taken);
    run(
        &mut waiter,
        PACING,
        &clock,
        move |t| {
            record.lock().unwrap().push(*facts.lock().unwrap());
            Snapshot::new(t, Vec::new()).unwrap()
        },
        |_| {},
    );
    taken.lock().unwrap().clone()
}

/// SG3AR-F02: an agent that toggles Game Mode every 2 s (or just over the 2 s settle time) for a day gets at most
/// one snapshot per 10 minutes, 144 in the day (each would be stored, as each differs from the previous one).
#[test]
fn agent_facts_toggled_every_2_s_for_a_day_give_at_most_144_snapshots() {
    let day = Duration::from_secs(86_400);
    for spacing_ms in [2000, 2100] {
        let toggles = (0..)
            .map(|i| Duration::from_millis(1000 + spacing_ms * i))
            .take_while(|t| *t < day)
            .map(|t| (t, Cause::Facts))
            .collect();
        let taken = simulate(day, toggles);
        let after_start = &taken[1..];
        assert!(
            after_start.len() <= 144,
            "{} snapshots in a day, toggles every {spacing_ms} ms",
            after_start.len()
        );
        assert!(after_start.len() >= 143, "facts still reach the inventory");
        for pair in after_start.windows(2) {
            assert!(pair[1].0 - pair[0].0 >= FACTS_INTERVAL, "{pair:?}");
        }
    }
}

/// SG3AR-F02: facts that change within the interval are not lost: the next allowed snapshot has the latest state.
#[test]
fn facts_within_the_interval_go_into_the_next_allowed_snapshot() {
    let s = Duration::from_secs;
    let taken = simulate(
        s(1300),
        vec![
            (s(1), Cause::Facts),
            (s(60), Cause::Facts),
            (s(61), Cause::Facts),
        ],
    );
    assert_eq!(
        taken,
        [(s(0), 0), (s(3), 1), (s(603), 3)],
        "start, the first burst after the settle time, then the latest facts 10 minutes later"
    );
}

/// Resume and device-change snapshots are not limited by the facts interval, and include pending facts.
#[test]
fn os_events_are_not_limited_by_the_facts_interval() {
    let s = Duration::from_secs;
    let taken = simulate(
        s(1300),
        vec![
            (s(1), Cause::Facts),
            (s(30), Cause::Facts),
            (s(60), Cause::Event),
            (s(120), Cause::Event),
        ],
    );
    assert_eq!(taken, [(s(0), 0), (s(3), 1), (s(62), 2), (s(122), 2)]);
}

/// Valid anywhere: a real snapshot has valid items and the pagefile, PATH and `.wslconfig` facts, and holds
/// no SID of a local or domain account.
#[test]
fn os_snapshot_reads_every_source_without_privileges() {
    let s = snapshot(Timestamp::from_secs(0));
    for key in [
        "pagefile.mode",
        "path.entries",
        "path.writable",
        "wsl.config",
        "display.count",
        "net.count",
    ] {
        assert!(s.get(key).is_some(), "{key} in {:?}", text(&s));
    }
    assert!(s.items().iter().all(|i| !i.value.contains("S-1-5-21-")));
}

/// This machine: a 4K monitor at 60 Hz (known even while switched off), the RX 9070 with its BAR and VRAM
/// next to the integrated GPU, and a PATH whose entries were all checked. Prints the snapshot without the PATH folders (they may name software installed here).
#[test]
fn hw_this_machines_inventory() {
    let start = std::time::Instant::now();
    let s = snapshot(Timestamp::from_secs(0));
    let ms = start.elapsed().as_secs_f64() * 1e3;
    for i in s.items().iter().filter(|i| !i.key.ends_with(".dir")) {
        println!("{} = {}", i.key, i.value);
    }
    println!(
        "inventory snapshot: {} items in {ms:.1} ms",
        s.items().len()
    );
    assert!(
        s.get("display.0.mode")
            .is_some_and(|m| m.starts_with("3840x2160"))
    );
    let dgpu = (0..4)
        .find(|i| s.get(&format!("gpu.{i}.device")) == Some("1002:7550"))
        .expect("the RX 9070");
    assert!(matches!(
        s.get(&format!("gpu.{dgpu}.resizable_bar")),
        Some("on" | "off")
    ));
    assert_eq!(s.get(&format!("gpu.{dgpu}.kind")), Some("discrete"));
    let igpu = (0..4)
        .find(|i| s.get(&format!("gpu.{i}.device")) == Some("1002:13C0"))
        .expect("the integrated GPU");
    assert_eq!(s.get(&format!("gpu.{igpu}.kind")), Some("integrated"));
    assert!(s.get("path.000.acl").is_some());
    assert_eq!(s.get(&format!("gpu.{dgpu}.kind")), Some("discrete"));
    assert!(
        (0..4).any(|i| s.get(&format!("gpu.{i}.kind")) == Some("integrated")),
        "the integrated GPU"
    );
    let classes: Vec<&str> = (0..8)
        .filter_map(|i| s.get(&format!("disk.{i}.class")))
        .collect();
    assert!(
        classes.contains(&"nvme") && classes.contains(&"hdd"),
        "{classes:?}"
    );
    // C: on the NVMe system disk, D: on the hard disk (sensors.md section 6.1).
    let disk_of = |class: &str| (0..8).find(|i| s.get(&format!("disk.{i}.class")) == Some(class));
    let nvme = disk_of("nvme").expect("the NVMe disk");
    let hdd = disk_of("hdd").expect("the hard disk");
    assert!(
        s.get(&format!("disk.{nvme}.volumes"))
            .is_some_and(|v| v.split(' ').any(|l| l == "C:"))
    );
    assert_eq!(s.get(&format!("disk.{nvme}.system")), Some("yes"));
    assert!(
        s.get(&format!("disk.{hdd}.volumes"))
            .is_some_and(|v| v.split(' ').any(|l| l == "D:"))
    );
    assert_eq!(s.get(&format!("disk.{hdd}.system")), None);
    assert!(s.get("cpu.name").is_some_and(|c| c.contains("9950X3D")));
    assert_eq!(s.get("memory.count"), Some("2"));
}

fn ace(kind: u8, flags: u8, mask: u32, sid: &str) -> secdesc::Ace {
    secdesc::Ace {
        kind,
        flags,
        mask,
        sid: Some(sid.to_owned()),
    }
}

fn descriptor(owner: &str, dacl: Vec<secdesc::Ace>) -> secdesc::Descriptor {
    secdesc::Descriptor {
        owner: Some(owner.to_owned()),
        dacl: Some(dacl),
    }
}

/// A folder only a service SID can write (besides administrators) is reported as such, not as a D8 problem;
/// any user-level writer, an untrusted owner or an unknown entry type keeps the folder `Writable`.
#[test]
fn service_only_writers_are_told_apart_from_user_writers() {
    const SERVICE: &str = "S-1-5-80-1-2-3-4-5";
    const FULL: u32 = 0x001F_01FF;
    const READ: u32 = 0x0012_00A9;
    let service_only = descriptor(
        secdesc::ADMINISTRATORS,
        vec![
            ace(0, 0, FULL, secdesc::SYSTEM),
            ace(0, 0, READ, secdesc::AUTHENTICATED_USERS),
            ace(0, 0, FULL, SERVICE),
            ace(0, 0, FULL, SERVICE),
        ],
    );
    assert_eq!(
        service_writers(&service_only),
        Some(vec![SERVICE.to_owned()])
    );
    let mut with_user = service_only.clone();
    with_user
        .dacl
        .as_mut()
        .unwrap()
        .push(ace(0, 0, 0x0001_0116, secdesc::AUTHENTICATED_USERS));
    assert_eq!(service_writers(&with_user), None);
    let mut untrusted_owner = service_only.clone();
    untrusted_owner.owner = Some(SERVICE.to_owned());
    assert_eq!(service_writers(&untrusted_owner), None);
    let mut unknown_type = service_only.clone();
    unknown_type
        .dacl
        .as_mut()
        .unwrap()
        .push(ace(0x11, 0, FULL, secdesc::SYSTEM));
    assert_eq!(service_writers(&unknown_type), None);
    let inherit_only_service = descriptor(
        secdesc::SYSTEM,
        vec![
            ace(0, 0x08, FULL, SERVICE),
            ace(1, 0, FULL, secdesc::AUTHENTICATED_USERS),
        ],
    );
    assert_eq!(
        service_writers(&inherit_only_service),
        None,
        "no effective service writer"
    );
}

#[test]
fn path_items_count_service_only_folders_apart_from_writable_ones() {
    let mut facts = Facts::default();
    path_items(
        &mut facts,
        &[
            (
                r"C:\a".to_owned(),
                PathAcl::Writable("Authenticated Users".to_owned()),
            ),
            (
                r"C:\b".to_owned(),
                PathAcl::ServiceOnly("S-1-5-80-1".to_owned()),
            ),
            (r"C:\c".to_owned(), PathAcl::AdminOnly),
        ],
    );
    let s = facts.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("path.writable"), Some("1"));
    assert_eq!(s.get("path.service_writable"), Some("1"));
    assert_eq!(
        s.get("path.001.acl"),
        Some("writable by service accounts only: S-1-5-80-1")
    );
}

// --- Missing PATH folders: the nearest existing parent (D8, DEC-85) ----------------------------------------

/// `C:\` as on Windows 11 (read here on 2026-10-04): TrustedInstaller owner, `(A;;LC;;;AU)` (create folders,
/// this folder only), `(A;OICIIO;SDGXGWGR;;;AU)` (Modify on children only), SYSTEM and Administrators full
/// control, Users read and execute.
fn drive_root() -> secdesc::Descriptor {
    descriptor(
        secdesc::TRUSTED_INSTALLER,
        vec![
            ace(0, 0, 0x0000_0004, secdesc::AUTHENTICATED_USERS),
            ace(0, 0x0B, 0xE001_0000, secdesc::AUTHENTICATED_USERS),
            ace(0, 0x03, 0x001F_01FF, secdesc::SYSTEM),
            ace(0, 0x03, 0x001F_01FF, secdesc::ADMINISTRATORS),
            ace(0, 0x03, 0x0012_00A9, "S-1-5-32-545"),
        ],
    )
}

/// `C:\Program Files`-like: only administrators may create a subfolder.
fn program_files() -> secdesc::Descriptor {
    descriptor(
        secdesc::TRUSTED_INSTALLER,
        vec![
            ace(0, 0, 0x001F_01FF, secdesc::TRUSTED_INSTALLER),
            ace(0, 0, 0x0013_01BF, secdesc::SYSTEM),
            ace(0, 0, 0x0013_01BF, secdesc::ADMINISTRATORS),
            ace(0, 0, 0x0012_00A9, "S-1-5-32-545"),
        ],
    )
}

/// The folders that exist, by path; every other path does not exist; `Err` stands for an unreadable one.
fn tree(
    existing: &[(&str, Result<secdesc::Descriptor, &str>)],
) -> impl Fn(&str) -> Result<Option<secdesc::Descriptor>, String> {
    let existing: Vec<(String, Result<secdesc::Descriptor, String>)> = existing
        .iter()
        .map(|(p, d)| ((*p).to_owned(), d.clone().map_err(str::to_owned)))
        .collect();
    move |p: &str| match existing.iter().find(|(e, _)| e == p) {
        Some((_, Ok(d))) => Ok(Some(d.clone())),
        Some((_, Err(why))) => Err(why.clone()),
        None => Ok(None),
    }
}

#[test]
fn a_missing_folder_in_the_drive_root_is_creatable_by_authenticated_users() {
    let check = check_parent(r"C:\Tools\bin", tree(&[(r"C:\", Ok(drive_root()))]));
    assert_eq!(
        check.parent.as_deref(),
        Some(r"C:\"),
        "nested: the Tools folder is missing too"
    );
    assert_eq!(
        check.acl.text(),
        "creatable by non-admins: Authenticated Users (0x00000004)"
    );
}

#[test]
fn a_missing_folder_under_an_admin_only_parent_is_not_creatable() {
    let check = check_parent(
        r"C:\Program Files\Vendor\bin",
        tree(&[
            (r"C:\", Ok(drive_root())),
            (r"C:\Program Files", Ok(program_files())),
        ]),
    );
    assert_eq!(check.parent.as_deref(), Some(r"C:\Program Files"));
    assert_eq!(check.acl, ParentAcl::AdminOnly);
}

#[test]
fn an_unreadable_parent_is_reported_with_its_reason_and_never_skipped() {
    let check = check_parent(
        r"C:\Locked\bin",
        tree(&[
            (r"C:\", Ok(drive_root())),
            (r"C:\Locked", Err("access denied")),
        ]),
    );
    assert_eq!(check.parent.as_deref(), Some(r"C:\Locked"));
    assert_eq!(check.acl.text(), "unreadable: access denied");
}

#[test]
fn entries_without_an_existing_ancestor_have_no_parent() {
    for dir in [r"Q:\Tools\bin", r"Q:\", "bin", r"relative\bin"] {
        let check = check_parent(dir, tree(&[(r"C:\", Ok(drive_root()))]));
        assert_eq!(
            check,
            ParentCheck {
                parent: None,
                acl: ParentAcl::NoParent
            },
            "{dir}"
        );
    }
    assert_eq!(ancestors(r"C:\A\B\"), [r"C:\A", r"C:\"]);
}

#[test]
fn a_parent_only_a_service_may_create_in_is_told_apart() {
    const SERVICE: &str = "S-1-5-80-1-2-3-4-5";
    let mut d = program_files();
    d.dacl
        .as_mut()
        .unwrap()
        .push(ace(0, 0, 0x0000_0004, SERVICE));
    assert_eq!(
        parent_acl_of(&d),
        ParentAcl::ServiceOnly(SERVICE.to_owned())
    );
    let mut owned = program_files();
    owned.owner = Some("S-1-5-21-1-2-3-1001".to_owned());
    assert_eq!(
        parent_acl_of(&owned).text(),
        "creatable by non-admins: owner a local or domain account"
    );
    let mut odd = program_files();
    odd.dacl
        .as_mut()
        .unwrap()
        .push(ace(0x11, 0, 0x0000_0004, secdesc::SYSTEM));
    assert_eq!(
        parent_acl_of(&odd).text(),
        "unreadable: unknown ACE type 17"
    );
}

#[test]
fn path_items_record_the_parent_of_missing_folders_only() {
    let mut facts = Facts::default();
    path_items(
        &mut facts,
        &[
            (r"C:\a".to_owned(), PathAcl::AdminOnly),
            (
                r"C:\Users\someone\missing\bin".to_owned(),
                PathAcl::Missing(ParentCheck {
                    parent: Some(r"C:\Users\someone".to_owned()),
                    acl: ParentAcl::Creatable("owner a local or domain account".to_owned()),
                }),
            ),
            (
                r"Q:\bin".to_owned(),
                PathAcl::Missing(ParentCheck {
                    parent: None,
                    acl: ParentAcl::NoParent,
                }),
            ),
        ],
    );
    let s = facts.into_snapshot(Timestamp::from_secs(0));
    assert_eq!(s.get("path.000.parent"), None);
    assert_eq!(
        s.get("path.001.parent"),
        Some(r"C:\Users\<user>"),
        "redacted"
    );
    assert_eq!(
        s.get("path.001.parent_acl"),
        Some("creatable by non-admins: owner a local or domain account")
    );
    assert_eq!(s.get("path.002.parent"), None);
    assert_eq!(
        s.get("path.002.parent_acl"),
        Some("no existing parent folder")
    );
    assert_eq!(s.get("path.missing"), Some("2"));
}

/// Real folders: a missing folder two levels under a fresh temporary folder (owned by the test's user) is
/// judged on that folder, which the user may create subfolders in.
#[test]
fn os_a_missing_folder_is_judged_on_its_nearest_existing_parent() {
    let dir = TestDir::new("path-parent");
    let root = dir.path().to_str().unwrap().to_owned();
    let missing = format!(r"{root}\absent\bin");
    let PathAcl::Missing(check) = check_dir(&missing) else {
        panic!("{missing} should be missing");
    };
    assert_eq!(check.parent.as_deref(), Some(root.as_str()));
    assert_eq!(
        check.acl.text(),
        "creatable by non-admins: owner a local or domain account"
    );
    assert!(!std::path::Path::new(&missing).exists(), "nothing created");
}

/// The real ACL of the system drive's root, read and never written: on Windows 11 Authenticated Users may
/// create folders there (`(A;;LC;;;AU)`), so a missing machine PATH folder directly under it is a D8
/// Warning, while the root itself stays admin-only for the writable-folder check.
#[test]
fn os_authenticated_users_may_create_folders_in_the_system_drive_root() {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let root = format!(r"{drive}\");
    let d = folder_descriptor(&root).unwrap().expect("the root exists");
    assert_eq!(
        parent_acl_of(&d).text(),
        "creatable by non-admins: Authenticated Users (0x00000004)"
    );
    assert_eq!(check_dir(&root), PathAcl::AdminOnly);
}

// --- Network PATH entries are never opened (BC-74) --------------------------------------------------------

/// A descriptor reader that fails the test when called: the file system must not be reached.
fn never(path: &str) -> Result<Option<secdesc::Descriptor>, String> {
    panic!("the file system was asked for {path}")
}

#[test]
fn network_path_entries_never_reach_the_file_system() {
    for dir in [
        r"\\127.0.0.1\c$",
        r"\\127.0.0.1\c$\Tools\bin",
        r"\\?\UNC\127.0.0.1\c$\bin",
        r"\\.\UNC\127.0.0.1\c$\bin",
        "//127.0.0.1/c$/bin",
    ] {
        assert_eq!(
            check_dir_with(dir, netpath::check, never).text(),
            "network path: not checked",
            "{dir}"
        );
    }
    // A mapped network drive: only its drive type is asked.
    let remote = |p: &str| netpath::check_with(p, |_| netpath::DRIVE_REMOTE);
    assert_eq!(
        check_dir_with(r"Z:\Tools\bin", remote, never).text(),
        "network path: not checked"
    );
}

#[test]
fn device_and_relative_path_entries_are_not_opened_either() {
    for (dir, text) in [
        (
            r"\\?\GLOBALROOT\Device\Mup\127.0.0.1\c$",
            "device path: not checked",
        ),
        (r"\\.\pipe\x", "device path: not checked"),
        (r"\??\C:\bin", "device path: not checked"),
        ("bin", "relative path: not checked"),
        (r"\Tools", "relative path: not checked"),
        ("C:Tools", "relative path: not checked"),
    ] {
        assert_eq!(
            check_dir_with(dir, netpath::check, never).text(),
            text,
            "{dir}"
        );
    }
}

#[test]
fn a_profile_on_the_network_is_never_read_for_its_wslconfig() {
    let calls = std::cell::Cell::new(0);
    let counting = |p: &str| {
        calls.set(calls.get() + 1);
        netpath::check_with(p, |_| netpath::DRIVE_REMOTE)
    };
    assert_eq!(
        wslconfig_value_with(Some(r"\\127.0.0.1\c$\Users\x"), netpath::check),
        "network path: not checked"
    );
    assert_eq!(
        wslconfig_value_with(Some(r"H:\profile"), counting),
        "network path: not checked"
    );
    assert_eq!(calls.get(), 1, "the check runs first, once");
    assert_eq!(wslconfig_value_with(None, never_local), "no user profile");
}

fn never_local(path: &str) -> Result<(), netpath::NotLocal> {
    panic!("no path to check, got {path}")
}

/// AGENTS.md §15: a snapshot that panics is skipped and the thread takes the next one; a snapshot stuck in a
/// read does not hold the drop longer than [`STOP_WAIT`].
#[test]
fn a_panicking_snapshot_is_skipped_and_a_stuck_one_does_not_hold_the_stop() {
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Timestamp::from_secs(100)));
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (done, wait) = mpsc::channel();
    let take_calls = Arc::clone(&calls);
    let (release, stuck) = mpsc::channel::<()>();
    let stuck = Mutex::new(stuck);
    let task = spawn_with(
        clock,
        Pacing {
            period: Duration::from_secs(3600),
            settle: Duration::from_millis(50),
            max_settle: Duration::from_secs(3600),
            facts_interval: FACTS_INTERVAL,
        },
        move |t| {
            match take_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => std::panic::panic_any("injected fault: inventory"),
                2 => {
                    // Stuck until released (after the drop returned).
                    let _ = stuck.lock().unwrap().recv();
                }
                _ => {}
            }
            Snapshot::new(t, Vec::new()).unwrap()
        },
        move |s| {
            let _ = done.send(s.taken_at);
        },
    )
    .unwrap();
    let trigger = task.trigger();
    trigger.request();
    let after_panic = wait.recv_timeout(Duration::from_secs(10));
    trigger.request();
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while calls.load(std::sync::atomic::Ordering::SeqCst) < 3 {
        assert!(
            std::time::Instant::now() < end,
            "the third snapshot did not start"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = std::time::Instant::now();
    drop(task);
    let waited = started.elapsed();
    let _ = release.send(());
    assert_eq!(
        (
            after_panic.is_ok(),
            waited < STOP_WAIT + Duration::from_secs(2)
        ),
        (true, true),
        "the triggered snapshot after the panic arrived; the drop waited {waited:?}"
    );
}

/// LC-06: the volatile families are read again on this machine and replace those of the previous snapshot, taken
/// at the new time; every other fact of the previous snapshot stays as it was, `.wslconfig` too (N3L-F07: the
/// service cannot read the user's profile, so only the snapshot reads it).
#[test]
fn os_a_refresh_replaces_the_volatile_families_and_keeps_every_other_fact() {
    let previous = Snapshot::new(
        Timestamp::from_secs(1_000),
        [
            ("cpu.name", "Example CPU"),
            ("x3d.service", "an old value"),
            ("power.plan", "an old value"),
            ("pagefile.mode", "an old value"),
            ("path.entries", "99"),
            ("path.099.dir", r"C:\Old\Dir"),
            ("wsl.config", "an old value"),
            ("game_mode", "on"),
        ]
        .iter()
        .map(|(k, v)| Item::new(k, v).unwrap())
        .collect(),
    )
    .unwrap();
    let fresh = refresh_volatile(&previous, Timestamp::from_secs(2_000));
    assert_eq!(fresh.taken_at, Timestamp::from_secs(2_000));
    assert_eq!(fresh.get("cpu.name"), Some("Example CPU"));
    assert_eq!(fresh.get("game_mode"), Some("on"), "the agent's fact stays");
    assert_eq!(
        fresh.get("wsl.config"),
        Some("an old value"),
        "not read again"
    );
    for stale in ["x3d.service", "power.plan", "pagefile.mode"] {
        assert_ne!(fresh.get(stale), Some("an old value"), "{stale}");
    }
    assert_eq!(fresh.get("path.099.dir"), None, "an old PATH entry is gone");
    assert!(fresh.get("power.plan").is_some() || fresh.get("power.error").is_some());
}
