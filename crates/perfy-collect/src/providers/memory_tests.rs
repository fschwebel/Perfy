use super::*;
use perfy_model::time::{QpcInstant, Timestamp};

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn item(instance: &str, value: f64, status: u32) -> pdh::Sample {
    pdh::Sample {
        instance: instance.to_owned(),
        value,
        status,
    }
}

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

fn readings() -> Readings {
    let mut counters = [None; 13];
    counters[M_AVAILABLE] = Some(20.0 * GIB);
    counters[M_COMMITTED] = Some(40.0 * GIB);
    counters[M_COMMIT_LIMIT] = Some(70.0 * GIB);
    counters[M_STANDBY_RESERVE] = Some(1.0 * GIB);
    counters[M_STANDBY_NORMAL] = Some(2.0 * GIB);
    counters[M_STANDBY_CORE] = Some(3.0 * GIB);
    counters[M_MODIFIED] = Some(0.5 * GIB);
    counters[M_FREE_ZERO] = Some(14.0 * GIB);
    counters[M_STANDBY_LIFETIME] = Some(14_400.0);
    counters[M_PAGE_FAULTS] = Some(1200.0);
    counters[M_PAGES_INPUT] = Some(3.0);
    counters[M_PAGES_OUTPUT] = Some(0.0);
    counters[M_REPURPOSED] = Some(7.0);
    Readings {
        counters,
        pagefile_percent: Some(3.0),
        total: Some(64.0 * GIB),
    }
}

fn written(r: &Readings, primed: bool) -> FrameWriter {
    let mut slots = Slots::new(SERIES.len());
    derive(r, primed, &mut slots);
    let mut w = FrameWriter::new();
    slots.write(&mut w, SampleFlags::SOURCE_ERROR);
    w
}

fn entry(w: &FrameWriter, metric: &str) -> (Option<f64>, SampleFlags) {
    let i = SERIES.iter().position(|s| s.0 == metric).unwrap();
    let e = w.entries().iter().find(|e| e.0 == i).unwrap();
    (e.1, e.2)
}

#[test]
fn single_values_come_from_the_only_item_or_the_total() {
    assert_eq!(single_value(&[item("", 5.0, 0)]), Some(5.0));
    assert_eq!(
        single_value(&[
            item("\\??\\C:\\pagefile.sys", 2.0, 0),
            item("_Total", 3.0, 0)
        ]),
        Some(3.0)
    );
    assert_eq!(single_value(&[item("a", 1.0, 0), item("b", 2.0, 0)]), None);
    assert_eq!(
        single_value(&[item("", 5.0, pdh::PDH_CSTATUS_INVALID_DATA)]),
        None
    );
    // DEC-125 (BC-551): a valid but non-finite item is kept for the plausibility check (was dropped).
    assert_eq!(
        single_value(&[item("", f64::INFINITY, 0)]),
        Some(f64::INFINITY)
    );
    assert_eq!(single_value(&[]), None);
}

#[test]
fn the_first_sample_has_levels_and_invalid_rates() {
    let w = written(&readings(), false);
    assert_eq!(w.entries().len(), SERIES.len());
    for (s, _) in RATES {
        assert_eq!(
            entry(&w, SERIES[s].0),
            (None, SampleFlags::RESET),
            "{}",
            SERIES[s].0
        );
    }
    assert_eq!(
        entry(&w, "mem.available"),
        (Some(20.0 * GIB), SampleFlags::NONE)
    );
}

#[test]
fn later_samples_carry_rates_and_derived_levels() {
    let w = written(&readings(), true);
    assert_eq!(entry(&w, "mem.page_faults").0, Some(1200.0));
    assert_eq!(entry(&w, "mem.pages_input").0, Some(3.0));
    assert_eq!(entry(&w, "mem.pages_output").0, Some(0.0));
    assert_eq!(entry(&w, "mem.used").0, Some(44.0 * GIB));
    assert_eq!(entry(&w, "mem.standby").0, Some(6.0 * GIB));
    assert_eq!(entry(&w, "mem.pagefile.usage").0, Some(0.03));
    assert_eq!(entry(&w, "mem.commit.limit").0, Some(70.0 * GIB));
}

/// DEC-125 (BC-551): available above total gives a negative used memory, passed as computed for the runtime's
/// plausibility check (it was stored as 0 without a flag).
#[test]
fn a_negative_used_memory_is_kept_not_floored_at_zero() {
    let mut r = readings();
    r.total = Some(10.0 * GIB);
    let w = written(&r, true);
    assert_eq!(
        entry(&w, "mem.used"),
        (Some(-10.0 * GIB), SampleFlags::NONE)
    );
}

#[test]
fn missing_readings_are_source_errors_not_zero() {
    let mut r = readings();
    r.counters[M_STANDBY_CORE] = None;
    r.counters[M_PAGES_INPUT] = None;
    r.total = None;
    let w = written(&r, true);
    for metric in ["mem.standby", "mem.pages_input", "mem.total", "mem.used"] {
        assert_eq!(
            entry(&w, metric),
            (None, SampleFlags::SOURCE_ERROR),
            "{metric}"
        );
    }
}

#[test]
fn rate_series_read_exactly_the_rate_counters() {
    let marked: Vec<usize> = (0..COUNTERS.len()).filter(|&m| COUNTERS[m].1).collect();
    let mut rates: Vec<usize> = RATES.iter().map(|r| r.1).collect();
    rates.sort_unstable();
    assert_eq!(marked, rates);
}

#[test]
fn series_are_unique_and_on_the_memory_entity() {
    let s = describe_series().unwrap();
    assert_eq!(s.len(), SERIES.len());
    let mut names: Vec<&str> = s.iter().map(|d| d.key.metric.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), s.len());
    assert!(s.iter().all(|d| d.key.entity == EntityKey::memory()));
    assert!(s.iter().all(|d| d.key.source.as_str() == SOURCE));
    for (i, _) in RATES {
        assert_eq!(s[i].unit, Unit::PerSecond);
    }
}

// --- a PC without a page file (item 465) ------------------------------------------------------------------------

/// How a PC answers for `\Paging File(*)\% Usage`.
#[derive(Clone, Copy, Debug)]
enum PageFile {
    /// No `Paging File` object: the counter cannot be added.
    NoObject,
    /// The counter is added, and no collection holds an instance of it.
    NoInstance,
    /// The counter is added, and its read fails for want of an instance.
    NoInstanceError,
    /// A page file used at this percentage from the collection with this number on (the first is the provider's
    /// baseline); the collections before hold no instance of it.
    UsedFrom(u32, f64),
}

/// `PDH_CSTATUS_NO_OBJECT` and `PDH_CSTATUS_NO_INSTANCE` (pdh.h).
const NO_OBJECT: u32 = 0xC000_0BB8;
const NO_INSTANCE: u32 = 0x8000_07D1;

/// A PC's answers to the provider's PDH calls: every `\Memory` counter reads 1 GiB (a rate counter 1 GiB per
/// second), the page-file counter as `page` says.
struct Machine {
    page: PageFile,
    paths: Vec<String>,
    collections: u32,
}

impl Machine {
    fn new(page: PageFile) -> Machine {
        Machine {
            page,
            paths: Vec::new(),
            collections: 0,
        }
    }
}

impl Counters for Machine {
    type Id = usize;

    fn add(&mut self, path: &str) -> perfy_win::Result<usize> {
        if path == PAGEFILE_COUNTER && matches!(self.page, PageFile::NoObject) {
            return Err(perfy_win::Error::pdh("PdhAddEnglishCounterW", NO_OBJECT));
        }
        self.paths.push(path.to_owned());
        Ok(self.paths.len() - 1)
    }

    fn collect(&mut self) -> perfy_win::Result<()> {
        self.collections += 1;
        Ok(())
    }

    fn read(&self, counter: usize) -> perfy_win::Result<Vec<pdh::Sample>> {
        if self.paths[counter] != PAGEFILE_COUNTER {
            return Ok(vec![item("", GIB, 0)]);
        }
        match self.page {
            PageFile::NoObject | PageFile::NoInstance => Ok(Vec::new()),
            PageFile::NoInstanceError => Err(perfy_win::Error::pdh(
                "PdhGetFormattedCounterArrayW",
                NO_INSTANCE,
            )),
            PageFile::UsedFrom(n, _) if self.collections < n => Ok(Vec::new()),
            PageFile::UsedFrom(_, percent) => Ok(vec![
                item("\\??\\C:\\pagefile.sys", percent, 0),
                item("_Total", percent, 0),
            ]),
        }
    }
}

/// The source on a PC without a page file as `page` says: it starts, leaves `mem.pagefile.usage` out, and writes
/// every other series on each tick, none as a source error.
fn samples_without_the_page_file(page: PageFile) {
    let mut p = MemoryProvider::with(Machine::new(page)).expect("the source starts");
    let described = p.describe();
    assert!(
        described
            .iter()
            .all(|d| d.key.metric.as_str() != "mem.pagefile.usage"),
        "{page:?}: the page-file series is described"
    );
    assert_eq!(described.len(), SERIES.len() - 1, "{page:?}");
    for _ in 0..3 {
        let mut w = FrameWriter::new();
        assert!(!p.description_changed(), "{page:?}");
        p.sample(&ctx(), &mut w).expect("sample");
        assert_eq!(w.entries().len(), described.len(), "{page:?}");
        let errors: Vec<usize> = w
            .entries()
            .iter()
            .filter(|e| e.2.contains(SampleFlags::SOURCE_ERROR))
            .map(|e| e.0)
            .collect();
        assert_eq!(errors, Vec::<usize>::new(), "{page:?}");
    }
}

/// Item 465: a PC without the `Paging File` object starts the source (it was Unavailable as a whole).
#[test]
fn without_the_paging_file_object_the_other_memory_series_sample() {
    samples_without_the_page_file(PageFile::NoObject);
}

/// Item 465: a PC whose collection holds no page-file instance gets no source error for it every second.
#[test]
fn without_a_page_file_instance_the_page_file_series_is_left_out() {
    samples_without_the_page_file(PageFile::NoInstance);
}

/// Item 465: as above when the read of the page-file counter fails for want of an instance.
#[test]
fn a_page_file_read_failing_for_want_of_an_instance_leaves_the_series_out() {
    samples_without_the_page_file(PageFile::NoInstanceError);
}

/// A PC with a page file has `mem.pagefile.usage` from the start.
#[test]
fn with_a_page_file_its_usage_is_described_from_the_start() {
    let mut p = MemoryProvider::with(Machine::new(PageFile::UsedFrom(1, 3.0))).unwrap();
    assert_eq!(p.describe().len(), SERIES.len());
    let mut w = FrameWriter::new();
    p.sample(&ctx(), &mut w).unwrap();
    assert_eq!(
        entry(&w, "mem.pagefile.usage"),
        (Some(0.03), SampleFlags::NONE)
    );
}

/// A page file read only after the start (its first read failed): the series is described from the next tick on,
/// as the lane asks before each sample, and written from then on.
#[test]
fn a_page_file_first_read_after_the_start_is_described_from_the_next_tick() {
    // The baseline is collection 1; the first two samples are collections 2 and 3.
    let mut p = MemoryProvider::with(Machine::new(PageFile::UsedFrom(3, 5.0))).unwrap();
    let mut ticks = Vec::new();
    let mut w = FrameWriter::new();
    for _ in 0..3 {
        let changed = p.description_changed();
        w.clear();
        p.sample(&ctx(), &mut w).unwrap();
        ticks.push((changed, p.describe().len(), w.entries().len()));
    }
    let all = SERIES.len();
    assert_eq!(
        (ticks, entry(&w, "mem.pagefile.usage")),
        (
            vec![
                (false, all - 1, all - 1),
                (false, all, all - 1),
                (true, all, all)
            ],
            (Some(0.05), SampleFlags::NONE)
        )
    );
}

// --- this PC ----------------------------------------------------------------------------------------------------

#[test]
fn os_memory_provider_samples_twice_with_consistent_levels() {
    let mut p = MemoryProvider::new().unwrap();
    let mut first = FrameWriter::new();
    p.sample(&ctx(), &mut first).unwrap();
    assert_eq!(first.entries().len(), p.describe().len());
    for (s, _) in RATES {
        assert_eq!(
            entry(&first, SERIES[s].0),
            (None, SampleFlags::RESET),
            "BC-02"
        );
    }
    let total = entry(&first, "mem.total").0.unwrap();
    let available = entry(&first, "mem.available").0.unwrap();
    let used = entry(&first, "mem.used").0.unwrap();
    assert!(total > 0.0 && available <= total);
    assert!((used + available - total).abs() < 1.0);
    let commit = entry(&first, "mem.commit").0.unwrap();
    let limit = entry(&first, "mem.commit.limit").0.unwrap();
    assert!(commit > 0.0 && commit <= limit);

    std::thread::sleep(std::time::Duration::from_millis(200));
    let mut second = FrameWriter::new();
    p.sample(&ctx(), &mut second).unwrap();
    assert_eq!(second.entries().len(), p.describe().len());
    for (s, _) in RATES {
        let v = entry(&second, SERIES[s].0)
            .0
            .expect("rate valid on the second sample");
        assert!(v >= 0.0, "{} {v}", SERIES[s].0);
    }
}

#[test]
fn os_resume_makes_the_next_rate_sample_invalid() {
    let mut p = MemoryProvider::new().unwrap();
    let mut w = FrameWriter::new();
    p.sample(&ctx(), &mut w).unwrap();
    p.on_event(&RuntimeEvent::Resume);
    w.clear();
    p.sample(&ctx(), &mut w).unwrap();
    assert_eq!(entry(&w, "mem.page_faults"), (None, SampleFlags::RESET));
}

/// This machine: a pagefile exists. Prints the sample() duration, and the cost of the NtQSI class-5 snapshot that
/// memory compression would need (run with `--no-capture`).
#[test]
fn hw_memory_sources_and_cost() {
    let mut p = MemoryProvider::new().unwrap();
    let mut w = FrameWriter::new();
    p.sample(&ctx(), &mut w).unwrap();
    let mut times = Vec::new();
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        w.clear();
        let t0 = std::time::Instant::now();
        p.sample(&ctx(), &mut w).unwrap();
        times.push(t0.elapsed());
    }
    let pagefile = entry(&w, "mem.pagefile.usage")
        .0
        .expect("a pagefile exists");
    assert!((0.0..=1.0).contains(&pagefile));
    let t0 = std::time::Instant::now();
    let n = perfy_win::nt::processes().unwrap().len();
    let class5 = t0.elapsed();
    times.sort();
    eprintln!(
        "memory sample(): median {:?}, max {:?}; class-5 snapshot alone {class5:?} for {n} processes",
        times[times.len() / 2],
        times[times.len() - 1]
    );
}
