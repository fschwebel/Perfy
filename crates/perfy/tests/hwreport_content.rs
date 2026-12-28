//! The content that format 2 of the hardware report adds (compatibility.md §5, DEC-248): the Readings section and its
//! allow-list, the inventory families `battery`, `os`, `sleep`, `platform` and `usb`, the Network row by kind and
//! description, the broker's chip IDs line, the vendor files' versions, the vendor GPU libraries that this computer
//! has no GPU for, and the workload classifier and collector lines.
//!
//! Privacy is the point of these tests: a fixture holds a user name in a path, a program name, a battery serial
//! number, an adapter alias, a virtual adapter's VPN description and a USB instance ID with a serial number, and the
//! whole report holds none of them. Goldens are compared here, as in `tests/hwreport.rs`; `PERFY_BLESS=1` rewrites
//! them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy::cli::hwchip::{ChipIds, ChipRead, Slot};
use perfy::cli::hwfiles::{State as Files, VendorFiles};
use perfy::cli::hwreadings::{self, SeriesReading};
use perfy::cli::hwreport::{Extras, FORMAT, FORMAT_LINE, HardwareInput, render};
use perfy::cli::redact::Redactor;
use perfy::ui::local::{NvmlState, RuntimeState};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::status::SourceStatus;
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};
use perfy_wire::ui::{
    BuildId, CatalogEntry, CatalogReply, Column, DiagnosticsReply, InventoryItem, InventoryKey,
    InventorySnapshot, ProviderDiag, QuickCheck, Reply, Request, SeriesData, SeriesEnvelope,
    ServiceState, SourceEntry, StatusReply, Tier,
};
use std::collections::BTreeMap;
use std::path::Path;

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var("PERFY_BLESS").as_deref() == Ok("1") {
        std::fs::write(&path, actual).expect("golden written");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (run with PERFY_BLESS=1)", path.display()))
        .replace("\r\n", "\n");
    assert_eq!(
        expected,
        actual,
        "{} differs (PERFY_BLESS=1 rewrites it)",
        path.display()
    );
}

/// 2026-10-31T12:00:00Z.
const GENERATED: i64 = 1_793_448_000;

fn fake_redactor() -> Redactor {
    Redactor::new(
        Some("Jdoe"),
        Some("DESKTOP-ABC123"),
        &[Path::new(r"C:\Users\Jdoe")],
    )
}

// --- The catalogue and the values ----------------------------------------------------------------------------

const NET_GUID: &str = "{12345678-9abc-def0-1234-56789abcdef0}";
const GPU_ID: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_05721043&REV_C0\6&2F4A91C&0&00000001";

fn entry(id: u32, metric: &str, entity: &EntityKey, source: &str, unit: Unit) -> CatalogEntry {
    CatalogEntry {
        id: SeriesId(id),
        desc: SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(metric).expect("metric"),
                entity: entity.clone(),
                source: SourceName::new(source).expect("source"),
            },
            unit,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(0.1).expect("resolution"),
            counter_bits: None,
        },
    }
}

/// What the service's catalogue holds on a desktop with a Wi-Fi card: the hardware sensors, and series that the
/// report must never list (a per-program series, the workload classifier's, the frame timing's, disk and network
/// traffic, the session's and the collector's own, the CPU load).
fn catalogue() -> Vec<CatalogEntry> {
    let pkg = EntityKey::cpu_package(0);
    let ccd = EntityKey::cpu_ccd(0, 0);
    let lp0 = EntityKey::cpu_logical(0, 0, 0, 0);
    let lp1 = EntityKey::cpu_logical(0, 0, 0, 1);
    let temp4 = EntityKey::chip("nct6687d-r.temp4").expect("chip");
    let fan1 = EntityKey::chip("nct6687d-r.fan1").expect("chip");
    let vin0 = EntityKey::chip("nct6687d-r.vin0").expect("chip");
    let dimm = EntityKey::chip("spd5118-50").expect("chip");
    let kraken = EntityKey::chip("kraken").expect("chip");
    let gpu = EntityKey::gpu(GPU_ID).expect("gpu");
    let ssd = EntityKey::disk("WD_BLACK SN850X 4000GB", "0001").expect("disk");
    let net = EntityKey::net(NET_GUID).expect("net");
    let sys = EntityKey::system();
    let proc_game = EntityKey::parse("chip/cyberpunk2077.exe").expect("chip");
    let list: Vec<(&str, &EntityKey, &str, Unit)> = vec![
        ("cpu.tctl", &pkg, "pawnio", Unit::Celsius),
        ("cpu.tctl", &pkg, "rmsdk", Unit::Celsius),
        ("cpu.temp.ccd", &ccd, "pawnio", Unit::Celsius),
        ("cpu.power.package", &pkg, "emi", Unit::Watt),
        ("cpu.freq.actual", &lp0, "pdh-cpu", Unit::Hertz),
        ("cpu.freq.actual", &lp1, "pdh-cpu", Unit::Hertz),
        ("board.temp", &temp4, "pawnio", Unit::Celsius),
        (
            "board.fan.speed",
            &fan1,
            "pawnio",
            Unit::RevolutionsPerMinute,
        ),
        ("board.voltage", &vin0, "pawnio", Unit::Volt),
        ("mem.dimm.temp", &dimm, "pawnio", Unit::Celsius),
        ("cooler.temp.coolant", &kraken, "kraken", Unit::Celsius),
        ("gpu.temp", &gpu, "adlx", Unit::Celsius),
        ("gpu.power.board", &gpu, "adlx", Unit::Watt),
        ("disk.temp", &ssd, "nvme", Unit::Celsius),
        ("battery.charge", &sys, "battery", Unit::Ratio),
        ("power.ac", &sys, "battery", Unit::Count),
        ("net.wifi.rssi", &net, "wlan", Unit::DecibelMilliwatt),
        // Never listed.
        ("cpu.busy", &lp0, "pdh-cpu", Unit::Ratio),
        ("proc.count", &sys, "nt-proc", Unit::Count),
        ("proc.threads", &proc_game, "nt-proc", Unit::Count),
        ("gpu.proc.first.local", &gpu, "d3dkmt", Unit::Byte),
        ("gpu.util.3d", &gpu, "pdh", Unit::Ratio),
        ("frame.fps", &sys, "presentmon", Unit::Count),
        ("label.workload", &sys, "analytics", Unit::Count),
        ("label.state", &sys, "analytics", Unit::Count),
        ("session.game_mode", &sys, "agent", Unit::Count),
        ("self.cpu.time", &sys, "collector", Unit::Second),
        ("disk.read.bytes", &ssd, "pdh", Unit::BytePerSecond),
        ("disk.write.bytes", &ssd, "pdh", Unit::BytePerSecond),
        ("net.rx", &net, "iphlp", Unit::BytePerSecond),
        ("net.tx", &net, "iphlp", Unit::BytePerSecond),
    ];
    list.into_iter()
        .enumerate()
        .map(|(i, (metric, entity, source, unit))| {
            entry(
                u32::try_from(i + 1).expect("id"),
                metric,
                entity,
                source,
                unit,
            )
        })
        .collect()
}

fn id_of(catalogue: &[CatalogEntry], metric: &str, source: &str) -> SeriesId {
    catalogue
        .iter()
        .find(|e| e.desc.key.metric.as_str() == metric && e.desc.key.source.as_str() == source)
        .map(|e| e.id)
        .unwrap_or_else(|| panic!("{metric} from {source}"))
}

fn column(index: u16, first: f32, min: f32, max: f32, last: f32) -> Column {
    Column {
        index,
        first,
        min,
        max,
        last,
    }
}

fn one(index: u16, v: f32) -> Vec<Column> {
    vec![column(index, v, v, v, v)]
}

/// The service's answers: the catalogue, and for `QuerySeries` the columns of `values` (a series without an entry has
/// no sample). Every request is recorded.
struct Service {
    catalogue: Vec<CatalogEntry>,
    values: BTreeMap<SeriesId, Vec<Column>>,
    requests: Vec<Request>,
}

impl Service {
    fn ask(&mut self, request: Request) -> Result<Reply, String> {
        self.requests.push(request.clone());
        match request {
            Request::Catalog { .. } => Ok(Reply::Catalog(CatalogReply::Full {
                epoch: 1,
                series: self.catalogue.clone(),
            })),
            Request::QuerySeries(q) => Ok(Reply::SeriesData(SeriesData {
                tier: Tier::Raw,
                series: q
                    .ids
                    .iter()
                    .filter_map(|id| {
                        self.values.get(id).map(|columns| SeriesEnvelope {
                            id: *id,
                            columns: columns.clone(),
                            gaps: Vec::new(),
                        })
                    })
                    .collect(),
            })),
            _ => Err("not answered".to_owned()),
        }
    }

    fn readings(
        &mut self,
        inventory: Option<&InventorySnapshot>,
    ) -> Result<Vec<SeriesReading>, String> {
        let catalogue = self.catalogue.clone();
        hwreadings::from_pipe(
            &mut |r| self.ask(r),
            &catalogue,
            inventory,
            Timestamp::from_secs(GENERATED),
        )
    }
}

/// The values of a desktop at rest.
fn service() -> Service {
    let catalogue = catalogue();
    let mut values = BTreeMap::new();
    let mut put = |metric: &str, source: &str, columns: Vec<Column>| {
        values.insert(id_of(&catalogue, metric, source), columns);
    };
    // Three seconds of data with a spread: last 52.5, lowest 40, highest 61.
    put(
        "cpu.tctl",
        "pawnio",
        vec![
            column(0, 40.0, 40.0, 40.0, 40.0),
            column(300, 50.0, 49.0, 61.0, 55.0),
            column(599, 52.5, 52.5, 52.5, 52.5),
        ],
    );
    put("cpu.tctl", "rmsdk", one(599, 52.0));
    put("cpu.temp.ccd", "pawnio", one(599, 48.0));
    put("cpu.power.package", "emi", one(599, 31.4));
    put("board.temp", "pawnio", one(599, 35.0));
    put("board.fan.speed", "pawnio", one(599, 1180.0));
    put("board.voltage", "pawnio", one(599, 1.104));
    put("mem.dimm.temp", "pawnio", one(599, 41.5));
    put("cooler.temp.coolant", "kraken", one(599, 31.0));
    put("gpu.temp", "adlx", one(599, 44.0));
    put("gpu.power.board", "adlx", one(599, 18.0));
    put("net.wifi.rssi", "wlan", one(599, -58.0));
    put("battery.charge", "battery", one(599, 0.8));
    // Series that must never be asked for, with values that would show if they were.
    put("proc.count", "nt-proc", one(599, 311.0));
    put("frame.fps", "presentmon", one(599, 144.0));
    put("disk.read.bytes", "pdh", one(599, 5_000_000.0));
    Service {
        catalogue,
        values,
        requests: Vec::new(),
    }
}

// --- The other answers ----------------------------------------------------------------------------------------

const SOURCES: [&str; 18] = [
    "pdh-cpu",
    "pdh-mem",
    "emi",
    "nt-proc",
    "pdh",
    "d3dkmt",
    "nvme",
    "iphlp",
    "collector",
    "agent",
    "kraken",
    "adlx",
    "adl",
    "nvml",
    "rmsdk",
    "pawnio",
    "presentmon",
    "battery",
];

fn status() -> StatusReply {
    StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: false,
        sources: SOURCES
            .iter()
            .map(|s| SourceEntry {
                source: SourceName::new(s).expect("name"),
                status: SourceStatus::Ok,
            })
            .collect(),
    }
}

fn diagnostics() -> DiagnosticsReply {
    DiagnosticsReply {
        proto_version: 6,
        build_id: BuildId::new("0.1.0+test").expect("build"),
        uptime_us: 7_200_000_000,
        last_stage_commit: None,
        db_bytes: 0,
        wal_bytes: 0,
        quick_check: QuickCheck::NotRun,
        providers: SOURCES
            .iter()
            .enumerate()
            .map(|(i, s)| ProviderDiag {
                source: SourceName::new(s).expect("name"),
                status: SourceStatus::Ok,
                samples: 100 + i as u64,
                cpu_time_us: 0,
            })
            .collect(),
        process_cpu_time_us: 0,
        working_set_bytes: 0,
        private_bytes: 0,
        stored_samples: 0,
        stored_sample_bytes: 0,
    }
}

fn snapshot(facts: &[(&str, &str)]) -> InventorySnapshot {
    InventorySnapshot {
        taken_at: Timestamp::from_secs(GENERATED - 3600),
        items: facts
            .iter()
            .map(|(k, v)| InventoryItem {
                key: InventoryKey::new(k).expect("key"),
                value: (*v).to_owned(),
            })
            .collect(),
    }
}

/// A desktop with an AMD GPU, a wired and a Wi-Fi adapter and 13 virtual ones, the families of format 2, and facts
/// that the report must leave out: a serial number of the battery, an instance ID of a USB device, an adapter's alias,
/// a virtual adapter's description, a path with a user name, and a program name.
const FACTS: [(&str, &str); 60] = [
    ("battery.count", "1"),
    ("battery.source", "driver"),
    ("battery.0.name", "DELL 7FDGH"),
    ("battery.0.maker", "SMP"),
    ("battery.0.chemistry", "Li-ion"),
    ("battery.0.kind", "system"),
    ("battery.0.units", "mWh"),
    ("battery.0.design", "52.0 Wh"),
    ("battery.0.serial", "4EXAMPLESERIAL123"),
    ("battery.0.unique_id", "UNIQUE-0A1B2C3D"),
    ("bios.date", "2025-06-03"),
    ("bios.vendor", "American Megatrends International, LLC."),
    ("bios.version", "1.A60"),
    ("board.manufacturer", "Micro-Star International Co., Ltd."),
    ("board.product", "MPG X870E CARBON WIFI (MS-7E49)"),
    ("cpu.family", "0x1A"),
    ("cpu.model", "0x44"),
    ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
    ("cpu.vendor", "AuthenticAMD"),
    ("disk.0.model", "WD_BLACK SN850X 4000GB"),
    ("disk.count", "1"),
    ("gpu.0.device", "1002:7550"),
    ("gpu.0.kind", "discrete"),
    ("gpu.0.name", "AMD Radeon RX 9070"),
    ("memory.0.type", "DDR5"),
    ("memory.count", "1"),
    ("net.count", "5"),
    ("net.0.alias", "Marie Curie VPN"),
    ("net.0.entity", "net/{12345678-9abc-def0-1234-56789abcdef0}"),
    ("net.0.kind", "wired"),
    ("net.0.physical", "yes"),
    ("net.0.description", "Realtek PCIe 2.5GbE Family Controller"),
    ("net.1.alias", "Wi-Fi"),
    ("net.1.kind", "wifi"),
    ("net.1.physical", "yes"),
    ("net.1.description", "Intel(R) Wi-Fi 6E AX211 160MHz"),
    ("net.2.kind", "other"),
    ("net.2.physical", "no"),
    ("net.2.description", "NordLynx Tunnel"),
    ("net.3.description", "TAP-Windows Adapter V9"),
    ("net.virtual_count", "13"),
    ("os.build", "26100.4061"),
    ("os.edition", "Professional"),
    ("os.version", "25H2"),
    ("os.product_key", "AAAAA-BBBBB-CCCCC-DDDDD-EEEEE"),
    ("os.owner", "Marie Curie"),
    ("path.000.dir", r"C:\Users\Jdoe\bin"),
    ("game.0.name", "Cyberpunk2077.exe"),
    ("platform.count", "2"),
    ("platform.0.role", "host"),
    ("platform.0.id", "1022:14D8"),
    ("platform.0.rev", "0x00"),
    ("platform.0.name", "AMD PCI Root Complex"),
    ("platform.1.role", "smbus"),
    ("platform.1.id", "1022:790B"),
    ("sleep.modern_standby", "no"),
    ("usb.count", "1"),
    ("usb.0.id", "1E71:2007"),
    ("usb.0.name", "NZXT Kraken X73"),
    ("usb.0.instance", r"USB\VID_1E71&PID_2007\5&2A3B4C5D&0&3"),
];

const SERIAL_AND_USERS: [&str; 12] = [
    "4EXAMPLESERIAL123",
    "UNIQUE-0A1B2C3D",
    "AAAAA-BBBBB-CCCCC-DDDDD-EEEEE",
    "Marie Curie",
    "Jdoe",
    "Cyberpunk",
    "NordLynx",
    "TAP-Windows",
    "2A3B4C5D",
    r"USB\VID_",
    "12345678-9abc",
    "DESKTOP-ABC123",
];

fn extras_files() -> VendorFiles {
    VendorFiles {
        pawnio: Files::Files(vec![
            ("PawnIOLib.dll".into(), "2.2.0.0".into()),
            ("PawnIOUtil.exe".into(), "2.2.0.0".into()),
        ]),
        modules: Files::Files(vec![
            ("AMDFamily17.bin".into(), "0a1b2c3d4e5f".into()),
            ("LpcIO.bin".into(), "1a2b3c4d5e6f".into()),
            ("SmbusPIIX4.bin".into(), "2a3b4c5d6e7f".into()),
        ]),
        rmsdk: Files::Files(vec![
            ("Device.dll".into(), "3.1.1.5478".into()),
            ("Platform.dll".into(), "3.1.1.5478".into()),
            ("AMDRyzenMasterDriver.sys".into(), "3.2.0.0".into()),
        ]),
        presentmon: Files::Files(vec![(
            "PresentMon-2.6.0-x64.exe".into(),
            "no version resource".into(),
        )]),
    }
}

fn chips() -> ChipRead {
    ChipRead::Logged {
        ids: ChipIds {
            at_2e: Slot::Id(0xD802),
            at_4e: Slot::None,
        },
    }
}

/// The report of `facts`, `status` and the readings, files and chips given, redacted with fake identifiers.
fn report_of(
    status: &StatusReply,
    facts: &[(&str, &str)],
    readings: Result<&[SeriesReading], String>,
    files: Option<&VendorFiles>,
    chips: Option<&ChipRead>,
) -> String {
    let (diagnostics, inventory) = (diagnostics(), snapshot(facts));
    let series: Vec<SeriesDesc> = catalogue().into_iter().map(|e| e.desc).collect();
    let runtimes = vec![(
        "amdadlx64.dll".to_owned(),
        RuntimeState::Audited("2025.1022.1532.2001".to_owned()),
    )];
    let redactor = fake_redactor();
    render(&HardwareInput {
        agent_session: perfy::ui::agent_session::AgentSession::Console,
        status: Ok(status),
        diagnostics: Ok(&diagnostics),
        series: Ok(series.iter().collect()),
        inventory: Ok(Some(&inventory)),
        runtimes: Some(&runtimes),
        nvml: Some(&NvmlState::Missing),
        windows: Ok("10.0.26100".to_owned()),
        connected: true,
        generated: Timestamp::from_secs(GENERATED),
        version: "0.1.0-test",
        redactor: Some(&redactor),
        extras: Extras {
            readings,
            files,
            chips,
        },
    })
}

/// The report of this desktop with every part read.
fn full_report() -> String {
    let mut service = service();
    let readings = service.readings(Some(&snapshot(&FACTS))).expect("readings");
    report_of(
        &status(),
        &FACTS,
        Ok(&readings),
        Some(&extras_files()),
        Some(&chips()),
    )
}

/// The lines of the section whose heading is `## <name>`, without it.
fn section<'t>(text: &'t str, name: &str) -> Vec<&'t str> {
    let mut lines = text.lines().skip_while(|l| *l != format!("## {name}"));
    lines.next();
    lines.next();
    lines.take_while(|l| !l.starts_with("## ")).collect()
}

// --- Format 2 -----------------------------------------------------------------------------------------------------

#[test]
fn the_report_is_of_format_2_and_its_golden_is_the_whole_content() {
    assert_eq!(FORMAT, 2);
    assert_eq!(FORMAT_LINE, "- Report: hardware, format 2");
    let text = full_report();
    assert!(text.contains(&format!("\n{FORMAT_LINE}\n")), "{text}");
    golden("hwreport-content.md", &text);
}

// --- HRS-2: Readings -------------------------------------------------------------------------------------------

#[test]
fn only_the_sensors_of_the_allow_list_are_asked_for_and_listed() {
    let mut service = service();
    let readings = service.readings(None).expect("readings");
    let asked: Vec<SeriesId> = service
        .requests
        .iter()
        .filter_map(|r| match r {
            Request::QuerySeries(q) => Some(q.ids.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(!asked.is_empty());
    for id in &asked {
        let metric = service
            .catalogue
            .iter()
            .find(|e| e.id == *id)
            .map(|e| e.desc.key.metric.as_str().to_owned())
            .expect("a catalogue series");
        assert!(hwreadings::allowed(&metric), "{metric} was asked for");
    }
    let text = full_report();
    let listed = section(&text, "Readings").join("\n");
    for never in [
        "proc.count",
        "proc.threads",
        "gpu.proc",
        "gpu.util",
        "frame.fps",
        "label.",
        "session.",
        "self.cpu",
        "disk.read",
        "disk.write",
        "net.rx",
        "net.tx",
        "cpu.busy",
        "cyberpunk",
        "311",
        "144",
    ] {
        assert!(!listed.contains(never), "{never}:\n{listed}");
    }
    for metric in [
        "cpu.tctl",
        "cpu.temp.ccd",
        "cpu.power.package",
        "board.temp",
        "board.fan.speed",
        "board.voltage",
        "mem.dimm.temp",
        "cooler.temp.coolant",
        "gpu.temp",
        "gpu.power.board",
        "net.wifi.rssi",
        "battery.charge",
    ] {
        assert!(
            listed.contains(&metric.replace('_', "\\_")),
            "{metric}:\n{listed}"
        );
    }
    assert_eq!(
        readings.len(),
        asked.len(),
        "one reading per series asked for"
    );
}

/// The renderer applies the allow-list again: series that a caller hands it with other metrics are not listed.
#[test]
fn the_renderer_drops_what_the_allow_list_does_not_name() {
    let mut service = service();
    let mut readings = service.readings(None).expect("readings");
    let template = readings.first().cloned().expect("a reading");
    for metric in [
        "proc.count",
        "gpu.proc.first.local",
        "frame.fps",
        "label.workload",
        "session.game_mode",
        "self.cpu.time",
        "disk.read.bytes",
        "net.rx",
        "cpu.busy",
    ] {
        readings.push(SeriesReading {
            metric: metric.to_owned(),
            entity_label: "Cyberpunk2077.exe".to_owned(),
            ..template.clone()
        });
    }
    let text = report_of(&status(), &FACTS, Ok(&readings), None, None);
    let listed = section(&text, "Readings").join("\n");
    assert!(!listed.contains("Cyberpunk"), "{listed}");
    for metric in [
        "proc.count",
        "frame.fps",
        "label.workload",
        "net.rx",
        "cpu.busy",
    ] {
        assert!(
            !listed.contains(&metric.replace('_', "\\_")),
            "{metric}:\n{listed}"
        );
    }
}

#[test]
fn a_row_gives_the_last_value_the_lowest_the_highest_and_the_samples() {
    let text = full_report();
    let rows = section(&text, "Readings");
    let row = rows
        .iter()
        .find(|l| l.contains("Board temp4") && l.contains("board.temp"))
        .expect("the board input's row");
    assert!(
        row.ends_with("| 35.0 °C | 35.0 °C | 35.0 °C | 1 |"),
        "{row}"
    );
    // Tctl of the board sensors: three columns over the window.
    let tctl = rows
        .iter()
        .find(|l| l.contains("| cpu.tctl | pawnio |"))
        .expect("Tctl");
    assert!(
        tctl.ends_with("| 52.5 °C | 40.0 °C | 61.0 °C | 3 |"),
        "{tctl}"
    );
    // The units are the window's: rpm, volt, dBm, watt, percent.
    for (needle, value) in [
        ("board.fan.speed", "1180 rpm"),
        ("board.voltage", "1.104 V"),
        ("net.wifi.rssi", "-58 dBm"),
        ("cpu.power.package", "31.4 W"),
        ("battery.charge", "80 %"),
    ] {
        let row = rows.iter().find(|l| l.contains(needle)).expect(needle);
        assert!(row.contains(value), "{needle}: {row}");
    }
    // The query asks one column per second for the 10 minutes before now.
    let mut service = service();
    service.readings(None).expect("readings");
    let Some(Request::QuerySeries(q)) = service
        .requests
        .iter()
        .find(|r| matches!(r, Request::QuerySeries(_)))
    else {
        panic!("a QuerySeries");
    };
    assert_eq!(q.px, 600);
    assert_eq!(q.to, Timestamp::from_secs(GENERATED));
    assert_eq!(q.from, Timestamp::from_secs(GENERATED - 600));
}

/// A series that gave no sample in the window is listed with no value; values that are not numbers read "invalid";
/// huge values keep the invariant form.
#[test]
fn a_series_without_a_sample_and_absurd_values_are_written_plainly() {
    let mut service = service();
    let catalogue = service.catalogue.clone();
    let mut set = |metric: &str, source: &str, columns: Vec<Column>| {
        service
            .values
            .insert(id_of(&catalogue, metric, source), columns);
    };
    set(
        "cpu.tctl",
        "pawnio",
        vec![column(5, f32::NAN, f32::NAN, f32::NAN, f32::NAN)],
    );
    set(
        "cpu.tctl",
        "rmsdk",
        vec![column(
            5,
            1.0,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::INFINITY,
        )],
    );
    set("board.temp", "pawnio", one(599, f32::MAX));
    set("board.fan.speed", "pawnio", one(599, -f32::MAX));
    set("gpu.temp", "adlx", one(599, 1.0e-30));
    service
        .values
        .remove(&id_of(&catalogue, "disk.temp", "nvme"));
    let readings = service.readings(None).expect("readings");
    let text = report_of(&status(), &FACTS, Ok(&readings), None, None);
    let rows = section(&text, "Readings");
    let find = |needle: &str| *rows.iter().find(|l| l.contains(needle)).expect(needle);
    assert!(find("| cpu.tctl | pawnio |").contains("| invalid | invalid | invalid | 1 |"));
    assert!(find("| cpu.tctl | rmsdk |").contains("| invalid | invalid | invalid | 1 |"));
    assert!(find("| disk.temp | nvme |").contains("| no sample | - | - | 0 |"));
    for needle in ["| board.temp |", "| board.fan.speed |", "| gpu.temp |"] {
        let row = find(needle);
        assert!(!row.contains(['\u{a0}', '\u{202f}', '\u{2212}']), "{row}");
        assert!(!row.to_ascii_lowercase().contains("nan"), "{row}");
    }
}

#[test]
fn an_unreachable_service_or_a_failed_request_says_why_and_the_rest_of_the_report_stays() {
    let mut service = service();
    let catalogue = service.catalogue.clone();
    // The service does not answer the values (a request that timed out), or answers another reply.
    for failing in ["the request timed out", "the service closed the pipe"] {
        let got = hwreadings::from_pipe(
            &mut |r| match r {
                Request::QuerySeries(_) => Err(failing.to_owned()),
                other => service.ask(other),
            },
            &catalogue,
            None,
            Timestamp::from_secs(GENERATED),
        );
        assert_eq!(got, Err(failing.to_owned()));
        let text = report_of(
            &status(),
            &FACTS,
            got.as_ref().map(Vec::as_slice).map_err(Clone::clone),
            None,
            None,
        );
        assert_eq!(
            section(&text, "Readings")[0],
            format!("Not read: {failing}.")
        );
        // The other sections are all there.
        for heading in [
            "## Hardware support",
            "## Sources",
            "## Vendor runtimes and drivers",
            "## Inventory",
        ] {
            assert!(text.contains(heading), "{heading}");
        }
    }
    let odd = hwreadings::from_pipe(
        &mut |_| Ok(Reply::Inventory(None)),
        &catalogue,
        None,
        Timestamp::from_secs(GENERATED),
    );
    assert!(odd.is_err(), "{odd:?}");
    // A reply that names a series that was not asked for is refused whole.
    let foreign = hwreadings::from_pipe(
        &mut |r| match r {
            Request::QuerySeries(_) => Ok(Reply::SeriesData(SeriesData {
                tier: Tier::Raw,
                series: vec![SeriesEnvelope {
                    id: SeriesId(9999),
                    columns: one(1, 1.0),
                    gaps: Vec::new(),
                }],
            })),
            _ => Err("no".to_owned()),
        },
        &catalogue,
        None,
        Timestamp::from_secs(GENERATED),
    );
    assert!(foreign.is_err(), "{foreign:?}");
    // No series of the allow-list at all.
    let none = report_of(&status(), &FACTS, Ok(&[]), None, None);
    assert_eq!(
        section(&none, "Readings")[0],
        "No hardware sensor series in the service's catalogue."
    );
}

/// A computer with many cores: the section stops at 380 rows, says how many series it left out, and lists the sensors
/// of single cores and threads last, so that the board's and the graphics card's come first.
#[test]
fn the_section_is_capped_and_says_what_was_cut() {
    let mut catalogue = catalogue();
    let base = u32::try_from(catalogue.len()).expect("count") + 1;
    for lp in 0..600u16 {
        catalogue.push(entry(
            base + u32::from(lp),
            "cpu.freq.actual",
            &EntityKey::cpu_logical(0, lp / 64, lp / 2, lp),
            "pdh-cpu",
            Unit::Hertz,
        ));
    }
    let mut service = Service {
        catalogue,
        values: BTreeMap::new(),
        requests: Vec::new(),
    };
    let readings = service.readings(None).expect("readings");
    let text = report_of(&status(), &FACTS, Ok(&readings), None, None);
    let lines = section(&text, "Readings");
    assert!(lines.len() <= 400, "{} lines", lines.len());
    let table: Vec<&&str> = lines.iter().filter(|l| l.starts_with("| ")).collect();
    assert_eq!(table.len(), 1 + hwreadings::MAX_ROWS);
    let last = lines
        .iter()
        .rev()
        .find(|l| !l.is_empty())
        .copied()
        .unwrap_or_default();
    assert!(
        last.starts_with(|c: char| c.is_ascii_digit())
            && last.contains("more series are not listed"),
        "{last}"
    );
    // The board's and the graphics card's rows are in; the per-thread clocks are what was cut.
    let joined = lines.join("\n");
    assert!(joined.contains("board.fan.speed") && joined.contains("gpu.temp"));
}

// --- HRS-3: scope ------------------------------------------------------------------------------------------------

#[test]
fn the_families_of_format_2_are_listed_by_their_named_keys_only() {
    let text = full_report();
    let inventory = section(&text, "Inventory").join("\n");
    for fact in [
        "- battery.count: 1",
        "- battery.0.name: DELL 7FDGH",
        "- battery.0.maker: SMP",
        "- battery.0.design: 52.0 Wh",
        "- os.build: 26100.4061",
        "- os.edition: Professional",
        "- sleep.modern\\_standby: no",
        "- platform.0.id: 1022:14D8",
        "- platform.0.name: AMD PCI Root Complex",
        "- usb.0.id: 1E71:2007",
        "- usb.0.name: NZXT Kraken X73",
        "- net.0.kind: wired",
        "- net.0.physical: yes",
        "- net.0.description: Realtek PCIe 2.5GbE Family Controller",
        "- net.virtual\\_count: 13",
    ] {
        assert!(inventory.contains(fact), "{fact}:\n{inventory}");
    }
    for heading in [
        "### battery",
        "### os",
        "### sleep",
        "### platform",
        "### usb",
    ] {
        assert!(inventory.contains(heading), "{heading}");
    }
    // A key of these families that the report does not name is left out and counted: it could hold a serial number,
    // an instance ID, an owner or a product key.
    for key in [
        "battery.0.serial",
        "battery.0.unique_id",
        "os.product_key",
        "os.owner",
        "usb.0.instance",
    ] {
        assert!(!inventory.contains(&key.replace('_', "\\_")), "{key}");
    }
    assert!(
        inventory.contains("Left out, not hardware:") && inventory.contains("battery (2)"),
        "{inventory}"
    );
    assert!(
        inventory.contains("descriptions of network adapters that are not hardware: 2"),
        "{inventory}"
    );
}

#[test]
fn the_classifier_and_the_collector_are_named_in_one_line_and_reads_are_explained() {
    let text = full_report();
    let sources = section(&text, "Sources");
    let table: Vec<&&str> = sources.iter().filter(|l| l.starts_with("| ")).collect();
    for row in &table {
        assert!(
            !row.starts_with("| collector |") && !row.starts_with("| analytics |"),
            "{row}"
        );
    }
    let other = sources
        .iter()
        .find(|l| l.starts_with("Other sources"))
        .expect("a line of other sources");
    assert!(other.contains("collector (Perfy collector): ok"), "{other}");
    assert!(other.contains(" reads"), "{other}");
    assert!(
        sources.iter().any(|l| l.starts_with(
            "Reads: the number of samples the source has given since the service started."
        )),
        "{sources:?}"
    );
    // The summary still counts every source of the status, the collector's included.
    assert!(text.contains("18 sources listed"), "{text}");
}

// --- The Network row ------------------------------------------------------------------------------------------

#[test]
fn the_network_row_names_the_hardware_adapters_by_kind_and_counts_the_virtual_ones() {
    let text = full_report();
    let support = section(&text, "Hardware support").join("\n");
    assert!(
        support.contains(
            "- Network: Supported (Wired: Realtek PCIe 2.5GbE Family Controller; Wi-Fi: Intel\\(R\\) Wi-Fi 6E AX211 160MHz; 13 virtual adapters)"
        ),
        "{support}"
    );
    for private in [
        "Marie Curie",
        "<interface-alias>",
        "NordLynx",
        "TAP-Windows",
    ] {
        let row = support
            .lines()
            .find(|l| l.starts_with("- Network"))
            .expect("the row");
        assert!(!row.contains(private), "{private}: {row}");
    }
    // Without the new facts the row reads as before: the aliases, redacted.
    let old: Vec<(&str, &str)> = FACTS
        .iter()
        .copied()
        .filter(|(k, _)| {
            !(k.ends_with(".physical") || k.ends_with(".description") || *k == "net.virtual_count")
        })
        .collect();
    let text = report_of(&status(), &old, Err("x".to_owned()), None, None);
    let row = section(&text, "Hardware support")
        .into_iter()
        .find(|l| l.starts_with("- Network"))
        .expect("the row");
    assert_eq!(row, r"- Network: Supported (\<interface-alias\>)");
}

// --- HRS-5: chip IDs ------------------------------------------------------------------------------------------

#[test]
fn the_chip_ids_line_is_under_the_board_sensors_row() {
    let text = full_report();
    let support = section(&text, "Hardware support");
    let at = support
        .iter()
        .position(|l| l.starts_with("- BIOS and board"))
        .expect("the row");
    let lines: Vec<&&str> = support
        .iter()
        .skip(at + 1)
        .take_while(|l| l.starts_with("  - "))
        .collect();
    assert!(
        lines.iter().any(|l| **l
            == "  - Super I/O chip IDs the hardware sensors service read: at 0x2E 0xD802; at 0x4E no chip answered \\(from the Application log\\)"),
        "{lines:?}"
    );
    // R431-F06: no time of the broker's start or wake in the line.
    let chip_line = lines.iter().find(|l| l.contains("chip IDs")).expect("line");
    assert!(
        !chip_line.contains("logged") && !chip_line.contains("2026"),
        "{chip_line}"
    );
    let state = |chips: Option<&ChipRead>| {
        report_of(&status(), &FACTS, Err("x".to_owned()), None, chips)
            .lines()
            .find(|l| l.contains("Super I/O chip IDs"))
            .map(str::to_owned)
            .expect("a chip line")
    };
    assert_eq!(
        state(Some(&ChipRead::NotLogged)),
        "  - Super I/O chip IDs the hardware sensors service read: not logged"
    );
    assert_eq!(
        state(None),
        "  - Super I/O chip IDs the hardware sensors service read: not checked"
    );
    // The reason of a failure is escaped and redacted like any text of the report.
    let hostile = ChipRead::NotRead(
        "the Application log was not read: [x](http://evil.example) C:\\Users\\Jdoe\\x <b>"
            .to_owned(),
    );
    let line = state(Some(&hostile));
    for bad in ["](", "http://", "Jdoe", "<b>"] {
        assert!(!line.contains(bad), "{bad}: {line}");
    }
}

// --- HRS-8: versions -----------------------------------------------------------------------------------------

#[test]
fn the_versions_of_the_vendor_files_are_listed_and_the_header_no_longer_leaves_them_out() {
    let text = full_report();
    let vendor = section(&text, "Vendor runtimes and drivers").join("\n");
    for line in [
        "- PawnIO: PawnIOLib.dll 2.2.0.0, PawnIOUtil.exe 2.2.0.0",
        "- PawnIO modules \\(file, first 12 digits of the SHA-256\\): AMDFamily17.bin 0a1b2c3d4e5f, LpcIO.bin 1a2b3c4d5e6f, SmbusPIIX4.bin 2a3b4c5d6e7f",
        "- Ryzen Master SDK: Device.dll 3.1.1.5478, Platform.dll 3.1.1.5478, AMDRyzenMasterDriver.sys 3.2.0.0",
        "- PresentMon: PresentMon-2.6.0-x64.exe no version resource",
    ] {
        assert!(vendor.contains(line), "{line}:\n{vendor}");
    }
    let not_included = text
        .lines()
        .find(|l| l.starts_with("- Not included:"))
        .expect("the line");
    assert_eq!(
        not_included,
        "- Not included: register snapshots of the board sensor chips (they need the hardware sensors service)"
    );
    for gone in ["PawnIO", "PresentMon", "readings", "Ryzen"] {
        assert!(!not_included.contains(gone), "{gone}");
    }
    // A part that could not be read says so and leaves the others.
    let files = VendorFiles {
        rmsdk: Files::NotRead("C:\\Users\\Jdoe\\sdk was refused".to_owned()),
        ..extras_files()
    };
    let text = report_of(&status(), &FACTS, Err("x".to_owned()), Some(&files), None);
    assert!(text.contains("- Ryzen Master SDK: not read"), "{text}");
    assert!(!text.contains("Jdoe"), "{text}");
    assert!(text.contains("- PawnIO: PawnIOLib.dll 2.2.0.0"));
}

// --- Vendor GPU libraries --------------------------------------------------------------------------------------

/// An Intel and NVIDIA computer: AMD's libraries have no GPU to read (`not used: no AMD GPU`), NVIDIA's has one.
#[test]
fn the_gpu_libraries_of_a_vendor_without_a_gpu_here_are_not_used() {
    let facts: Vec<(&str, &str)> = vec![
        ("gpu.0.device", "8086:A780"),
        ("gpu.0.kind", "integrated"),
        ("gpu.1.device", "10DE:2684"),
        ("gpu.1.kind", "discrete"),
        ("gpu.1.name", "NVIDIA GeForce RTX 4090"),
    ];
    let text = report_of(&status(), &facts, Err("x".to_owned()), None, None);
    let cell = |id: &str| {
        text.lines()
            .find(|l| l.starts_with(&format!("| {id} |")))
            .and_then(|l| l.split(" | ").nth(2))
            .expect(id)
            .to_owned()
    };
    assert_eq!(cell("adlx"), "not used: no AMD GPU");
    assert_eq!(cell("adl"), "not used: no AMD GPU");
    assert_eq!(cell("nvml"), "ok");
    assert!(
        text.lines()
            .find(|l| l.starts_with("Summary: "))
            .is_some_and(|l| l.contains("with no device on this computer: adlx, adl")),
        "{text}"
    );
    // An AMD computer: the NVIDIA library is not used, AMD's read ok.
    let amd = report_of(&status(), &FACTS, Err("x".to_owned()), None, None);
    let cell_amd = |id: &str| {
        amd.lines()
            .find(|l| l.starts_with(&format!("| {id} |")))
            .and_then(|l| l.split(" | ").nth(2))
            .expect(id)
            .to_owned()
    };
    assert_eq!(cell_amd("adlx"), "ok");
    assert_eq!(cell_amd("nvml"), "not used: no NVIDIA GPU");
    // A library that fails is not hidden: the status as received stays.
    let mut failing = status();
    for e in &mut failing.sources {
        if e.source.as_str() == "adlx" {
            e.status = SourceStatus::Unavailable {
                reason: perfy_model::status::ReasonCode::SignatureInvalid,
                detail: String::new(),
            };
        }
    }
    let text = report_of(&failing, &facts, Err("x".to_owned()), None, None);
    assert!(
        text.lines()
            .find(|l| l.starts_with("| adlx |"))
            .is_some_and(|l| l.contains("unavailable")),
        "{text}"
    );
    // Without GPUs in the inventory nothing is claimed.
    let text = report_of(
        &status(),
        &[("cpu.name", "x")],
        Err("x".to_owned()),
        None,
        None,
    );
    assert!(
        text.lines()
            .filter(|l| l.starts_with("| adlx |") || l.starts_with("| nvml |"))
            .all(|l| l.contains("| ok |")),
        "{text}"
    );
}

// --- Privacy -------------------------------------------------------------------------------------------------------

/// Nothing that names a person, a unit, a program or an activity is in the report, whatever the inputs hold: a user
/// name in a path, a program name, a battery serial number, an adapter's alias, a virtual adapter's description and a
/// USB instance ID with a serial number.
#[test]
fn the_whole_report_holds_no_user_unit_or_program_identifier() {
    let mut service = service();
    // The inventory is also what names the devices of the readings.
    let inventory = snapshot(&FACTS);
    let readings = service.readings(Some(&inventory)).expect("readings");
    let hostile_files = VendorFiles {
        pawnio: Files::NotRead(
            r"C:\Users\Jdoe\AppData\Local\PawnIO\PawnIOLib.dll: access denied".to_owned(),
        ),
        ..extras_files()
    };
    let hostile_chips = ChipRead::NotRead(
        r"the Application log was not read: C:\Users\Jdoe\x on DESKTOP-ABC123".to_owned(),
    );
    let text = report_of(
        &status(),
        &FACTS,
        Ok(&readings),
        Some(&hostile_files),
        Some(&hostile_chips),
    );
    for private in SERIAL_AND_USERS {
        assert!(!text.contains(private), "{private} in the report:\n{text}");
    }
    // The aliases are only the placeholder.
    assert!(text.contains("\\<interface-alias\\>"), "{text}");
    // The same holds when the report is not redacted, except for what redaction exists for: the facts that are not
    // listed stay out whatever the redaction.
    let plain = {
        let (diagnostics, inventory) = (diagnostics(), snapshot(&FACTS));
        let series: Vec<SeriesDesc> = catalogue().into_iter().map(|e| e.desc).collect();
        render(&HardwareInput {
            agent_session: perfy::ui::agent_session::AgentSession::Console,
            status: Ok(&status()),
            diagnostics: Ok(&diagnostics),
            series: Ok(series.iter().collect()),
            inventory: Ok(Some(&inventory)),
            runtimes: None,
            nvml: None,
            windows: Ok("10.0.26100".to_owned()),
            connected: true,
            generated: Timestamp::from_secs(GENERATED),
            version: "0.1.0-test",
            redactor: None,
            extras: Extras {
                readings: Ok(&readings),
                files: Some(&extras_files()),
                chips: Some(&chips()),
            },
        })
    };
    for private in [
        "4EXAMPLESERIAL123",
        "UNIQUE-0A1B2C3D",
        "AAAAA-BBBBB-CCCCC-DDDDD-EEEEE",
        "Cyberpunk",
        "NordLynx",
        "TAP-Windows",
        "2A3B4C5D",
    ] {
        assert!(!plain.contains(private), "{private} in the plain report");
    }
    // Every cell of the Readings table is a name Perfy writes, a number and a unit: no free text.
    for row in section(&text, "Readings")
        .iter()
        .filter(|l| l.starts_with("| "))
    {
        assert!(row.is_ascii() || row.contains('°'), "{row}");
        assert!(!row.contains("http"), "{row}");
    }
}

/// A caught regression: with the whole `net` family listed, a virtual adapter's description entered the report.
#[test]
fn a_description_without_a_physical_adapter_is_never_listed() {
    let facts: Vec<(&str, &str)> = vec![
        ("net.count", "2"),
        ("net.0.physical", "yes"),
        ("net.0.kind", "wired"),
        ("net.0.description", "Realtek PCIe GbE"),
        ("net.1.physical", "no"),
        ("net.1.description", "NordLynx Tunnel"),
        (
            "net.2.description",
            "Description of an adapter with no bus fact",
        ),
    ];
    let text = report_of(&status(), &facts, Err("x".to_owned()), None, None);
    assert!(text.contains("Realtek PCIe GbE"));
    assert!(
        !text.contains("NordLynx") && !text.contains("no bus fact"),
        "{text}"
    );
}

/// R431-F04: a MAC address at the end of an entity label (a disk model) was not redacted in the Readings: the label
/// was redacted after it was joined to the metric label by ": ", and a MAC address followed by a colon was no MAC.
/// With `:` and with `-`, in the Readings and in the whole report.
#[test]
fn a_mac_address_ending_an_entity_label_is_redacted_in_the_readings() {
    for mac in ["00:1A:2B:3C:4D:5E", "00-1A-2B-3C-4D-5E"] {
        let disk = EntityKey::disk(&format!("Vendor SSD {mac}"), "0001").expect("disk");
        let catalogue = vec![entry(1, "disk.temp", &disk, "nvme", Unit::Celsius)];
        let mut service = Service {
            catalogue,
            values: BTreeMap::from([(SeriesId(1), one(599, 42.0))]),
            requests: Vec::new(),
        };
        let readings = service.readings(None).expect("readings");
        assert!(readings[0].entity_label.contains(mac), "{:?}", readings[0]);
        let text = report_of(&status(), &FACTS, Ok(&readings), None, None);
        let rows = section(&text, "Readings");
        let row = rows.iter().find(|l| l.contains("disk.temp")).expect("row");
        assert!(
            row.starts_with(r"| Vendor SSD \<mac\>: Temperature |"),
            "{row}"
        );
        assert!(!text.contains("1A:2B") && !text.contains("1A-2B"), "{text}");
    }
}
