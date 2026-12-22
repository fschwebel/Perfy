//! Item 517: the machine facts of a recompute's range (`InputStream::open`: Explain and the relabel replay), read one
//! inventory snapshot at a time, with the rows the read left out (BC-3329).

use super::*;
use crate::advice_measure_tests::peak_private_bytes;
use perfy_model::inventory::{self, Item, Snapshot};
use perfy_store::db::{Access, open};
use perfy_testkit::{Rng, TestDir};

/// A time of the stores of these tests, in seconds.
const T0: i64 = 1_790_000_000;

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

/// A store whose inventory table holds `rows`: (seconds after [`T0`], the stored blob).
fn store(dir: &TestDir, rows: &[(i64, Vec<u8>)]) -> StoreView {
    let db = dir.join("perfy.db");
    let conn = open(&db, Access::ReadWrite).expect("create");
    conn.execute_batch("BEGIN").expect("begin");
    for (s, data) in rows {
        conn.execute(
            "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
            (at(*s).micros(), data.as_slice()),
        )
        .expect("row");
    }
    conn.execute_batch("COMMIT").expect("commit");
    drop(conn);
    StoreView::open(&db).expect("view")
}

/// The stored blob of a snapshot of `items` (any order) taken `s` seconds after [`T0`].
fn snapshot_blob(s: i64, mut items: Vec<Item>) -> Vec<u8> {
    items.sort_by(|a, b| a.key.cmp(&b.key));
    perfy_store::inventory::encode(&Snapshot::new(at(s), items).expect("snapshot"))
}

/// The facts of `[from, to)`, in seconds after [`T0`], as the recompute reads them.
fn facts(view: &StoreView, from: i64, to: i64) -> Facts {
    InputStream::open(view, at(from), at(to), at(to), References::Ignore)
        .expect("stream")
        .1
}

/// What the read of the facts left out, in a form that the store's counts of item 519 give too: the rows refused, the
/// reason of the newest, whether the read was cut, and whether no snapshot in effect at the start decodes.
type LeftOutSummary = (usize, Option<DecodeError>, bool, bool);

/// The facts the recompute reads, in a form that compares: in effect at the start, the snapshots of the range and
/// what the read left out.
type Read = (MachineFacts, Vec<(Timestamp, MachineFacts)>, LeftOutSummary);

/// Item 517 (fails before the fix): over 100 stored snapshots of 4 096 short items (53 KB stored, about 0.4 MB
/// decoded), the read of the recompute's facts gains less than 12 MiB of private bytes (`peak_private_bytes`: nextest
/// runs the test in a process of its own): it maps each snapshot to its facts as the store decodes it, so it holds one
/// decoded snapshot at a time. Measured on 2026-12-21 (test profile, three runs each): 0.07 to 0.65 MB, and 40.8 to
/// 41.1 MB with the read that held the snapshots of the range before it mapped them.
#[test]
fn the_recompute_holds_one_decoded_inventory_snapshot_at_a_time() {
    let dir = TestDir::new("recompute-facts-one-at-a-time");
    let items: Vec<Item> = (0..inventory::MAX_ITEMS)
        .map(|i| Item::new(&format!("noise.{i:04}"), "1").expect("item"))
        .collect();
    let blob = snapshot_blob(0, items);
    let rows: Vec<(i64, Vec<u8>)> = (0..100).map(|s| (s, blob.clone())).collect();
    let view = store(&dir, &rows);
    let (read, gained) = peak_private_bytes(|| facts(&view, 0, 200).snapshots.len());
    assert_eq!(
        (read, gained < 12 << 20),
        (100, true),
        "+{gained} bytes of private bytes"
    );
}

/// One drawn item of an ordinary snapshot: an entry of `choices`.
fn pick<'a>(rng: &mut Rng, choices: &[&'a str]) -> &'a str {
    choices
        .get(rng.below(choices.len() as u64) as usize)
        .copied()
        .unwrap_or_default()
}

/// The items of an ordinary snapshot, as the collector writes them: up to 3 GPUs, 4 disks (models with a double space
/// at times), 3 displays and 3 core groups, the processor and a fact the classifier does not read.
fn ordinary_items(rng: &mut Rng) -> Vec<Item> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for n in 0..rng.below(4) {
        let device = format!("{:04X}:{:04X}", rng.below(0x1_0000), rng.below(0x1_0000));
        pairs.push((format!("gpu.{n}.device"), device));
        let kind = pick(rng, &["discrete", "integrated", "unknown"]);
        pairs.push((format!("gpu.{n}.kind"), kind.to_owned()));
        let bytes = rng.below(1 << 36);
        pairs.push((format!("gpu.{n}.dedicated_bytes"), bytes.to_string()));
        pairs.push((
            format!("gpu.{n}.hags"),
            pick(rng, &["on", "off"]).to_owned(),
        ));
    }
    let words = [
        "Fixture", "SSD", "HDD", "X100", "4000GB", "Generic", "Flash", "Disk",
    ];
    for n in 0..rng.below(5) {
        let model: Vec<&str> = (0..=rng.below(3)).map(|_| pick(rng, &words)).collect();
        let gap = pick(rng, &[" ", " ", "  "]);
        pairs.push((format!("disk.{n}.model"), model.join(gap)));
        let class = pick(rng, &["nvme", "ssd", "hdd", "unknown"]);
        pairs.push((format!("disk.{n}.class"), class.to_owned()));
    }
    let displays = rng.below(4);
    pairs.push(("display.count".to_owned(), displays.to_string()));
    for n in 0..displays {
        let mode = pick(
            rng,
            &["2560x1440 143.98 Hz", "1920x1080 60 Hz", "3840x2160 120 Hz"],
        );
        pairs.push((format!("display.{n}.mode"), mode.to_owned()));
        let vrr = pick(rng, &["48-144 Hz", "not advertised"]);
        pairs.push((format!("display.{n}.vrr"), vrr.to_owned()));
    }
    for c in 0..rng.below(4) {
        let l3 = pick(rng, &["33554432", "100663296"]);
        pairs.push((format!("cpu.pkg0.ccd{c}.l3_bytes"), l3.to_owned()));
        let kind = pick(rng, &["ccd", "cores", "p_cores", "e_cluster"]);
        pairs.push((format!("cpu.pkg0.ccd{c}.kind"), kind.to_owned()));
        let class = pick(rng, &["0", "1"]);
        pairs.push((
            format!("cpu.pkg0.ccd{c}.efficiency_class"),
            class.to_owned(),
        ));
    }
    let vendor = pick(rng, &["AuthenticAMD", "GenuineIntel"]);
    pairs.push(("cpu.vendor".to_owned(), vendor.to_owned()));
    let name = pick(
        rng,
        &["Fixture 8-Core Processor", "Fixture(R) Core(TM) X-100"],
    );
    pairs.push(("cpu.name".to_owned(), name.to_owned()));
    pairs.push(("wsl.config".to_owned(), rng.below(1000).to_string()));
    pairs
        .iter()
        .map(|(k, v)| Item::new(k, v).expect("item"))
        .collect()
}

/// Blobs that do not decode, each for its own reason: a version byte the build does not know, an item count beyond
/// the blob, a blob cut inside its first key.
const UNDECODABLE: [&[u8]; 3] = [&[0x09], &[0x01, 0x05], &[0x01, 0x01, 0x04, b'g', b'p']];

/// Why the first of [`UNDECODABLE`] is refused.
const VERSION: DecodeError = DecodeError::Invalid("inventory snapshot version");

/// Why the second of [`UNDECODABLE`] is refused.
const COUNT: DecodeError = DecodeError::Invalid("inventory item count beyond the blob");

/// A history of 1 to 12 rows from 0 to 299 s after [`T0`]: ordinary snapshots, one row in five that does not decode.
fn history(rng: &mut Rng) -> Vec<(i64, Vec<u8>)> {
    (0..=rng.below(12))
        .map(|_| {
            let s = rng.range_i64(0, 299);
            let blob = if rng.chance(0.2) {
                UNDECODABLE
                    .get(rng.below(UNDECODABLE.len() as u64) as usize)
                    .map_or_else(Vec::new, |b| b.to_vec())
            } else {
                snapshot_blob(s, ordinary_items(rng))
            };
            (s, blob)
        })
        .collect()
}

/// Item 517: on random histories of ordinary snapshots and rows that do not decode, before, within and after the range
/// `[100, 200)`, the facts the recompute reads equal those of the snapshots read whole and then mapped, as the read
/// before the fix did, and the rows it left out are those the read counted with the newest one's reason (BC-3329: they
/// were dropped); no snapshot is in effect at the start when a row before the range is refused and none there decodes
/// (at most 13 rows: the read examines every row before the range). The campaign meets ranges with a snapshot in
/// effect at their start, with snapshots within them and with refused rows.
#[test]
fn the_facts_read_equal_those_of_the_snapshots_read_whole() {
    let mut met = (0u32, 0u32, 0u32);
    perfy_testkit::check("recompute_facts_of_ordinary_histories", 32, |rng, case| {
        let dir = TestDir::new(&format!("recompute-facts-ordinary-{case}"));
        let rows = history(rng);
        let view = store(&dir, &rows);
        let read = facts(&view, 100, 200);
        let whole = view
            .inventory_history_with(at(100), at(200), |s| s)
            .map_err(|e| e.to_string())?;
        let before_range = |refused: bool| {
            rows.iter()
                .any(|(s, blob)| *s < 100 && UNDECODABLE.contains(&blob.as_slice()) == refused)
        };
        let expected: Read = (
            whole
                .before
                .map(|s| MachineFacts::from_items(s.items()))
                .unwrap_or_default(),
            whole
                .within
                .iter()
                .map(|s| (s.taken_at, MachineFacts::from_items(s.items())))
                .collect(),
            (
                whole.skipped as usize,
                whole.reason,
                whole.truncated,
                before_range(true) && !before_range(false),
            ),
        );
        met.0 += u32::from(expected.0 != MachineFacts::default());
        met.1 += u32::from(!expected.1.is_empty());
        met.2 += u32::from(expected.2.0 > 0);
        let left = &read.left_out;
        let got: Read = (
            read.facts,
            read.snapshots,
            (
                left.rows.len(),
                left.newest().cloned(),
                left.unread_from.is_some(),
                left.start_unread,
            ),
        );
        if got == expected {
            Ok(())
        } else {
            Err(format!("read {got:?}\nexpected {expected:?}"))
        }
    });
    // BC-3412: what the campaign met, only when it ran every case.
    if perfy_testkit::prop::whole_campaigns() {
        assert!(met.0 > 0 && met.1 > 0 && met.2 > 0, "{met:?}");
    }
}

/// Item 517 (BC-3329): the read names the rows it left out, which Explain and the relabel's log then name. A row that
/// does not decode before the range, newer than the snapshot in effect at its start, and one among the 1 001 rows
/// within it: 2 refused, by time with their reasons, the newer one's named; the read ends at 1 000 rows of the range,
/// so the snapshots of 999 are applied and the last row is not read.
#[test]
fn the_read_names_the_rows_it_refused_and_a_range_with_more_rows_than_it_reads() {
    let dir = TestDir::new("recompute-facts-left-out");
    let wsl = |v: &str| vec![Item::new("wsl.config", v).expect("item")];
    let mut rows = vec![
        (50, snapshot_blob(50, wsl("before"))),
        (60, UNDECODABLE[0].to_vec()),
    ];
    rows.extend((0..1001).map(|n| match n {
        500 => (100 + n, UNDECODABLE[1].to_vec()),
        _ => (100 + n, snapshot_blob(100 + n, wsl(&n.to_string()))),
    }));
    let view = store(&dir, &rows);
    let read = facts(&view, 100, 2000);
    assert_eq!(
        (read.snapshots.len(), read.left_out.clone(), read.left_out.text()),
        (
            999,
            FactsLeftOut {
                rows: vec![(at(60), Some(VERSION)), (at(600), Some(COUNT))],
                start_unread: false,
                unread_from: Some(at(1100)),
            },
            Some(
                "2 stored inventory snapshot(s) could not be read (the newest: invalid data: inventory item count \
                 beyond the blob): their machine facts were not applied; more than 1000 inventory snapshots are \
                 stored in the range: the machine facts of those after the first 1000 were not applied"
                    .to_owned()
            )
        )
    );
}

/// Item 517 (517-correctness-2): the read examines the 16 newest rows before the range for the snapshot in effect at
/// its start. Behind 15 refused rows the snapshot stored before them still applies; behind 16 none does: the recompute
/// starts without machine facts (the defaults), and the note says so, where it named only the refused rows.
#[test]
fn behind_16_refused_rows_the_recompute_starts_without_facts_and_says_so() {
    let start = |behind: i64| {
        let dir = TestDir::new(&format!("recompute-facts-start-{behind}"));
        let named = vec![Item::new("cpu.name", "Fixture 8-Core Processor").expect("item")];
        let mut rows = vec![(10, snapshot_blob(10, named))];
        rows.extend((0..behind).map(|n| (20 + n, UNDECODABLE[0].to_vec())));
        let read = facts(&store(&dir, &rows), 100, 200);
        (
            read.facts.cpu_name.is_some(),
            read.left_out.start_unread,
            read.left_out.text(),
        )
    };
    let refused = |n: u32| {
        format!(
            "{n} stored inventory snapshot(s) could not be read (the newest: invalid data: inventory snapshot \
             version): their machine facts were not applied"
        )
    };
    assert_eq!(
        (start(15), start(16)),
        (
            (true, false, Some(refused(15))),
            (
                false,
                true,
                Some(format!(
                    "{}; no row read before the range decodes (at most the 16 newest are read), so the recompute \
                     started without machine facts",
                    refused(16)
                ))
            )
        )
    );
}

/// Item 517 (517-correctness-1): a replay that stepped the seconds up to `last` names only what it could have applied:
/// the rows left out that were taken before `last`, the newest of them by its reason, and the cut of the read when its
/// first unread row is before `last`; a replay that stepped no second names nothing. The relabel's read reaches 24 h
/// past its block, where its replay often ends minutes after it.
#[test]
fn a_replay_names_only_the_rows_left_out_before_the_last_second_it_stepped() {
    let left = FactsLeftOut {
        rows: vec![(at(10), Some(VERSION)), (at(20), Some(COUNT))],
        start_unread: false,
        unread_from: Some(at(30)),
    };
    let named = |last: Option<i64>| left.clone().stepped_until(last.map(at)).text();
    assert_eq!(
        [named(Some(20)), named(Some(31)), named(None)],
        [
            Some(
                "1 stored inventory snapshot(s) could not be read (the newest: invalid data: inventory snapshot \
                 version): their machine facts were not applied"
                    .to_owned()
            ),
            Some(
                "2 stored inventory snapshot(s) could not be read (the newest: invalid data: inventory item count \
                 beyond the blob): their machine facts were not applied; more than 1000 inventory snapshots are \
                 stored in the range: the machine facts of those after the first 1000 were not applied"
                    .to_owned()
            ),
            None
        ]
    );
}

/// The items of a snapshot whose facts take the most memory that the caps of `MachineFacts::from_items` allow:
/// `MAX_GPU_FACTS` GPUs and `MAX_DISK_FACTS` disks whose device ids and models fill an item's 1 024 bytes,
/// `MAX_GROUP_FACTS` core groups with an L3 size and as many with a kind under the longest entity keys, `MAX_DISPLAYS`
/// displays and a processor name of 1 024 bytes (547 items at the caps of 2026-12-21).
fn largest_facts_items() -> Vec<Item> {
    use perfy_analyze::mapper::{MAX_DISK_FACTS, MAX_DISPLAYS, MAX_GPU_FACTS, MAX_GROUP_FACTS};
    let long = |c: char| c.to_string().repeat(inventory::MAX_VALUE);
    let mut pairs: Vec<(String, String)> = Vec::new();
    for n in 0..MAX_GPU_FACTS {
        pairs.push((format!("gpu.{n}.device"), long('d')));
        pairs.push((format!("gpu.{n}.kind"), "integrated".to_owned()));
        pairs.push((format!("gpu.{n}.dedicated_bytes"), u64::MAX.to_string()));
        pairs.push((format!("gpu.{n}.hags"), "on".to_owned()));
    }
    for n in 0..MAX_DISK_FACTS {
        pairs.push((format!("disk.{n}.model"), long('m')));
        pairs.push((format!("disk.{n}.class"), "hdd".to_owned()));
    }
    let groups = u32::try_from(MAX_GROUP_FACTS).unwrap_or(u32::MAX);
    for c in 65_536_u32.saturating_sub(groups)..=65_535 {
        pairs.push((
            format!("cpu.pkg65535.ccd{c}.l3_bytes"),
            u64::MAX.to_string(),
        ));
        pairs.push((format!("cpu.pkg65534.ccd{c}.kind"), "e_cluster".to_owned()));
    }
    pairs.push(("display.count".to_owned(), MAX_DISPLAYS.to_string()));
    for n in 0..MAX_DISPLAYS {
        pairs.push((
            format!("display.{n}.mode"),
            "3840x2160 239.99 Hz".to_owned(),
        ));
        pairs.push((format!("display.{n}.vrr"), "48-240 Hz".to_owned()));
    }
    pairs.push(("cpu.name".to_owned(), long('n')));
    pairs.push(("cpu.vendor".to_owned(), "GenuineIntel".to_owned()));
    let mut items: Vec<Item> = pairs
        .iter()
        .map(|(k, v)| Item::new(k, v).expect("item"))
        .collect();
    items.sort_by(|a, b| a.key.cmp(&b.key));
    items
}

/// Item 517: the facts of `MAX_HISTORY` + 1 snapshots at the caps of `MachineFacts::from_items`, all held as a replay
/// holds the facts of its range, take less than 60 MB of private bytes (`peak_private_bytes`): the bound that
/// mapper.rs, analytics.md §3.1 and §14, storage.md §4 and TM-91 state as about 54 KB per snapshot, so that a raised
/// cap, or a text kept with more capacity than its cut, fails here until they are revised (85.0 MB with 256 core
/// groups, 2026-12-21); prints the figure. The facts of one such snapshot list every device and core group up to the
/// caps and the displays up to `MAX_DISPLAYS`.
#[test]
fn slow_the_facts_of_1001_snapshots_at_the_caps_take_less_than_60_mb() {
    use perfy_analyze::mapper::{MAX_DISK_FACTS, MAX_DISPLAYS, MAX_GPU_FACTS, MAX_GROUP_FACTS};
    let items = largest_facts_items();
    let one = MachineFacts::from_items(&items);
    let listed = (
        one.gpus.len(),
        one.disks.len(),
        one.ccd_l3.len(),
        one.ccd_groups.len(),
        one.displays.len(),
    );
    let (held, gained) = peak_private_bytes(|| {
        (0..=MAX_HISTORY)
            .map(|_| MachineFacts::from_items(&items))
            .collect::<Vec<_>>()
    });
    let each = gained / held.len() as u64;
    eprintln!(
        "the facts of {} snapshots at the caps: +{:.1} MB of private bytes, {each} B each",
        held.len(),
        gained as f64 / 1e6
    );
    let caps = (
        MAX_GPU_FACTS as usize,
        MAX_DISK_FACTS as usize,
        MAX_GROUP_FACTS,
        MAX_GROUP_FACTS,
        MAX_DISPLAYS,
    );
    assert_eq!(
        (listed, gained < 60_000_000),
        (caps, true),
        "+{gained} bytes"
    );
}

/// Item 562 (BC-3476): Explain over the facts of `MAX_HISTORY` + 1 snapshots at the caps holds one copy of them, so
/// that building them and explaining a second takes less than 75 MB of private bytes (`peak_private_bytes`). The
/// facts are built inside the measurement as the read builds them, 54 MB; the engine took a clone of them before the
/// item, which made 108 MB, above DEC-81's 100 MB. Snapshots taken after the range's last second stay pending in the
/// engine for the whole replay, the largest hold. Prints the figure.
#[test]
fn slow_explain_over_the_facts_of_1001_snapshots_at_the_caps_holds_one_copy() {
    use crate::analytics::tests::{Harness, T0 as DAY, second};
    let mut h = Harness::new("recompute-explain-facts-one-copy", true);
    for t in 0..20 {
        h.feed(&second(t, 9));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let mut data = read(
        &view,
        Timestamp::from_secs(DAY),
        Timestamp::from_secs(DAY + 20),
    )
    .expect("read");
    let items = largest_facts_items();
    let (explained, gained) = peak_private_bytes(|| {
        data.facts = MachineFacts::from_items(&items);
        data.snapshots = (0..=MAX_HISTORY)
            .map(|n| {
                (
                    Timestamp::from_secs(DAY + 100 + i64::try_from(n).unwrap_or(0)),
                    MachineFacts::from_items(&items),
                )
            })
            .collect();
        data.explain(Timestamp::from_secs(DAY + 10)).is_some()
    });
    eprintln!(
        "Explain over the facts of {} snapshots at the caps: +{:.1} MB of private bytes",
        MAX_HISTORY + 1,
        gained as f64 / 1e6
    );
    assert_eq!(
        (explained, gained < 75_000_000),
        (true, true),
        "+{gained} bytes"
    );
}
