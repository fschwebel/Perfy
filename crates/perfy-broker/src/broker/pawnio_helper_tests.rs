//! The PawnIO helper's loop against a simulated board (no PawnIO code, no device): an NCT6687D-R behind its
//! configuration and EC ports, an SMN space with Tctl and two CCDs, an FCH SMBus on port 0 with two SPD5118 hubs.
//! The simulation checks the protocol as it goes (configuration mode, monitor device, BAR scan before EC access, the
//! page register free between reads) and records which bus mutex was held at every call.

use super::*;
use crate::broker::rmsdk_helper::{Channel, Clock};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

/// Virtual time: `sleep` advances it.
struct FakeClock {
    start: Instant,
    /// Shared with the board, which stamps its calls with it.
    offset: Rc<Cell<Duration>>,
}

impl FakeClock {
    fn new() -> FakeClock {
        FakeClock {
            start: Instant::now(),
            offset: Rc::new(Cell::new(Duration::ZERO)),
        }
    }
    fn elapsed(&self) -> Duration {
        self.offset.get()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        self.start + self.offset.get()
    }
    fn sleep(&self, d: Duration) {
        self.offset.set(self.offset.get() + d);
    }
    fn qpc(&self) -> u64 {
        u64::try_from(self.offset.get().as_micros()).unwrap()
    }
}

/// Records what the helper sends; hands out commands at given virtual times.
struct FakeChannel<'a> {
    clock: &'a FakeClock,
    sent: Vec<(Duration, Record)>,
    commands: VecDeque<(Duration, [u8; COMMAND_LEN])>,
}

impl<'a> FakeChannel<'a> {
    fn new(clock: &'a FakeClock) -> FakeChannel<'a> {
        FakeChannel {
            clock,
            sent: Vec::new(),
            commands: VecDeque::new(),
        }
    }
    fn at(mut self, secs: f64, command: Command) -> Self {
        self.commands
            .push_back((Duration::from_secs_f64(secs), command.encode()));
        self
    }
    /// The states of the statuses sent, but for the chip IDs lines ([`FakeChannel::chip_lines`]).
    fn states(&self) -> Vec<(State, Option<ReasonCode>)> {
        self.sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) if !ChipIds::is_detail(&s.detail) => Some((s.state, s.reason)),
                _ => None,
            })
            .collect()
    }
    /// The chip IDs lines sent, with their time in milliseconds.
    fn chip_lines(&self) -> Vec<(u128, String)> {
        chip_lines(&self.sent)
    }
    fn boards(&self, group: BoardGroup) -> Vec<(Duration, BoardSample)> {
        self.sent
            .iter()
            .filter_map(|(t, r)| match &r.body {
                Body::Board(b) if b.group == group => Some((*t, (**b).clone())),
                _ => None,
            })
            .collect()
    }
    /// The detail of the `Starting` status that names the devices.
    fn devices(&self) -> String {
        self.sent
            .iter()
            .find_map(|(_, r)| match &r.body {
                Body::Status(s) if s.detail.starts_with("devices ") => Some(s.detail.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }
}

impl Channel for FakeChannel<'_> {
    fn send(&mut self, record: &[u8]) -> Result<(), String> {
        let r = Record::decode(record).map_err(|e| e.to_string())?;
        assert_eq!(r.source, Source::Pawnio);
        self.sent.push((self.clock.elapsed(), r));
        Ok(())
    }
    fn poll(&mut self) -> Result<Option<[u8; COMMAND_LEN]>, String> {
        match self.commands.front() {
            Some((at, _)) if *at <= self.clock.elapsed() => {}
            _ => return Ok(None),
        }
        Ok(self.commands.pop_front().map(|(_, c)| c))
    }
}

/// The chip IDs lines in what a run sent, with their time in milliseconds; each is a `Running` status.
fn chip_lines(sent: &[(Duration, Record)]) -> Vec<(u128, String)> {
    sent.iter()
        .filter_map(|(t, r)| match &r.body {
            Body::Status(s) if s.detail.starts_with(CHIP_IDS_PREFIX) => {
                assert_eq!(
                    (s.state, s.reason, s.code),
                    (State::Running, None, 0),
                    "{s:?}"
                );
                Some((t.as_millis(), s.detail.clone()))
            }
            _ => None,
        })
        .collect()
}

/// The simulated board.
struct Board {
    /// The bus whose mutex the fake locks hold now.
    held: Rc<Cell<Option<Bus>>>,
    /// Every call with the bus held at that time.
    calls: Vec<(Call, Option<Bus>)>,
    /// The virtual time of each call (the clock of the run that shares it; zero otherwise).
    time: Rc<Cell<Duration>>,
    times: Vec<Duration>,
    // Super I/O.
    slot: Option<Slot>,
    entered: u8,
    monitor_selected: bool,
    bars_found: bool,
    chip_slot: Slot,
    /// The chip ID word the chip at `chip_slot` answers (an NCT6687D-R unless a test says another chip).
    chip_word: u16,
    /// What a slot with no chip reads (the bus floats high, or reads zero).
    empty_word: u16,
    /// No chip answers at either slot.
    no_chip: bool,
    base: u16,
    page_register: u8,
    page: u8,
    index: u8,
    image: BTreeMap<u16, u8>,
    /// Page-register reads that return busy before it reads free.
    busy_polls: u32,
    /// After this many data reads, the page register reads busy for good.
    busy_after_reads: Option<u32>,
    /// Page-register reads that return busy before each register read (a busy controller that still answers).
    busy_each: u32,
    busy_left: Option<u32>,
    /// After this many data reads, every monitor register reads 0x00 (an EC whose monitor restarts).
    zero_after_reads: Option<u32>,
    /// After the first data read of this register, these bytes change (the EC updates a value between two reads).
    change_after: Option<(u16, Vec<(u16, u8)>)>,
    // SMN.
    smn: BTreeMap<u32, u32>,
    // SMBus.
    port: u64,
    spd: BTreeMap<u8, BTreeMap<u8, u16>>,
    /// Calls that fail (as a module error) from this call number on.
    fail_from: Option<usize>,
    /// Calls that fail once each (as a module error), the first time they are made.
    fail_at: Vec<Call>,
    /// Calls that fail once each with a fatal error (what the production executor returns for a call it may
    /// not make).
    fatal_at: Vec<Call>,
    /// Every call of each of these buses fails (as a module error) from the first time to the second, in the
    /// virtual time of the run (item 452: a bus whose module call fails every cycle).
    fail_buses: Vec<(Bus, Duration, Duration)>,
}

impl Board {
    fn new(held: Rc<Cell<Option<Bus>>>) -> Board {
        let mut image = BTreeMap::new();
        // Temperature 0: 45.5 °C; voltage 0: 12.216 V (factor 12); fan 0: 1200 rpm; duty 0: 100 %.
        image.extend([(0x100, 0x2D), (0x101, 0x80), (0x120, 0x3F), (0x121, 0xA0)]);
        image.extend([(0x140, 0x04), (0x141, 0xB0), (0x160, 0xFF)]);
        let mut smn = BTreeMap::new();
        smn.insert(zen_thermal::TCTL_REGISTER, 360 << 21); // 45 °C
        smn.insert(0x0005_9B08, 0x800 | 712); // CCD 0: 40 °C
        smn.insert(0x0005_9B0C, 0x800 | 720); // CCD 1: 41 °C
        let mut spd = BTreeMap::new();
        for addr in [0x51u8, 0x53] {
            let mut regs = BTreeMap::new();
            regs.insert(0x00, 0x1851);
            regs.insert(0x1A, 0);
            regs.insert(0x31, 102 << 2); // 25.5 °C
            spd.insert(addr, regs);
        }
        Board {
            held,
            calls: Vec::new(),
            time: Rc::new(Cell::new(Duration::ZERO)),
            times: Vec::new(),
            slot: None,
            entered: 0,
            monitor_selected: false,
            bars_found: false,
            chip_slot: Slot::First,
            chip_word: 0xD592,
            empty_word: 0xFFFF,
            no_chip: false,
            base: 0x0A20,
            page_register: nct6687::PAGE_FREE,
            page: 0,
            index: 0,
            image,
            busy_polls: 0,
            busy_after_reads: None,
            busy_each: 0,
            busy_left: None,
            zero_after_reads: None,
            change_after: None,
            smn,
            port: 0,
            spd,
            fail_from: None,
            fail_at: Vec::new(),
            fatal_at: Vec::new(),
            fail_buses: Vec::new(),
        }
    }

    fn error(detail: &str) -> CallError {
        CallError {
            code: 0x8007_001F,
            detail: detail.to_owned(),
            fatal: false,
        }
    }
}

impl Exec for Board {
    fn call(&mut self, call: Call) -> Result<[u64; 3], CallError> {
        self.calls.push((call, self.held.get()));
        self.times.push(self.time.get());
        assert_eq!(
            self.held.get(),
            call.bus(),
            "{call:?} without its bus mutex"
        );
        if self.fail_from.is_some_and(|n| self.calls.len() > n) {
            return Err(Board::error("simulated module error"));
        }
        if let Some(i) = self.fail_at.iter().position(|c| *c == call) {
            self.fail_at.remove(i);
            return Err(Board::error("simulated module error"));
        }
        if self.fail_buses.iter().any(|(bus, from, until)| {
            call.bus() == Some(*bus) && (*from..*until).contains(&self.time.get())
        }) {
            return Err(Board::error("simulated module error"));
        }
        if let Some(i) = self.fatal_at.iter().position(|c| *c == call) {
            self.fatal_at.remove(i);
            return Err(CallError {
                code: 0,
                detail: "simulated fatal error".to_owned(),
                fatal: true,
            });
        }
        let configured = |b: &Board| !b.no_chip && b.entered >= 2 && b.slot == Some(b.chip_slot);
        let out = match call {
            Call::SelectSlot(s) => {
                self.slot = Some(s);
                self.entered = 0;
                0
            }
            Call::ConfigKey(s, Key::Enter) => {
                assert_eq!(self.slot, Some(s));
                self.entered += 1;
                0
            }
            Call::ConfigKey(s, Key::Exit) => {
                assert_eq!(self.slot, Some(s));
                self.entered = 0;
                self.monitor_selected = false;
                0
            }
            Call::ReadConfigWord(ConfigWord::ChipId) => {
                if configured(self) {
                    u64::from(self.chip_word)
                } else {
                    u64::from(self.empty_word)
                }
            }
            Call::SelectMonitorDevice => {
                assert!(configured(self), "device select outside configuration mode");
                self.monitor_selected = true;
                0
            }
            Call::ReadConfigWord(ConfigWord::BaseAddress) => {
                assert!(
                    self.monitor_selected,
                    "base read without the monitor device"
                );
                u64::from(self.base)
            }
            Call::FindBars => {
                assert!(configured(self));
                self.bars_found = true;
                0
            }
            Call::EcReadPage(b) => {
                assert!(
                    self.bars_found && b.get() == self.base,
                    "EC access before the BAR scan"
                );
                if self.busy_after_reads == Some(0) {
                    0x01
                } else if self.busy_polls > 0 {
                    self.busy_polls -= 1;
                    0x01
                } else if *self.busy_left.get_or_insert(self.busy_each) > 0 {
                    self.busy_left = self.busy_left.map(|n| n - 1);
                    0x01
                } else {
                    u64::from(self.page_register)
                }
            }
            Call::EcPage(_, p) => {
                self.page_register = match p {
                    Page::Free => nct6687::PAGE_FREE,
                    Page::Monitor => 0x01,
                };
                if p == Page::Monitor {
                    self.page = 1;
                }
                0
            }
            Call::EcIndex(_, r) => {
                self.index = r.get().to_le_bytes()[0];
                0
            }
            Call::EcReadData(_) => {
                assert_eq!(
                    self.page_register, 0x01,
                    "data read without the page selected"
                );
                if let Some(n) = self.busy_after_reads.as_mut() {
                    *n = n.saturating_sub(1);
                }
                self.busy_left = None;
                let addr = (u16::from(self.page) << 8) | u16::from(self.index);
                let value = match self.zero_after_reads.as_mut() {
                    Some(0) => 0,
                    Some(n) => {
                        *n -= 1;
                        u64::from(self.image.get(&addr).copied().unwrap_or(0))
                    }
                    None => u64::from(self.image.get(&addr).copied().unwrap_or(0)),
                };
                if self.change_after.as_ref().is_some_and(|(r, _)| *r == addr)
                    && let Some((_, changes)) = self.change_after.take()
                {
                    self.image.extend(changes);
                }
                value
            }
            Call::ReadSmn(r) => u64::from(self.smn.get(&r.address()).copied().unwrap_or(0)),
            Call::SmbusIdentity => return Ok([0, 0x0B00, 0x790B_1022]),
            Call::SmbusPortQuery => self.port,
            Call::SpdRead(a, r) => {
                let Some(dev) = self.spd.get(&a.get()) else {
                    return Err(Board::error("no such device"));
                };
                let reg = match r {
                    SpdRegister::DeviceType => 0x00,
                    SpdRegister::SensorConfig => 0x1A,
                    SpdRegister::Temperature => 0x31,
                };
                u64::from(dev.get(&reg).copied().unwrap_or(0))
            }
            Call::ReadMsr(m) => panic!("{m:?}: no MSR read on this AMD board"),
        };
        Ok([out, 0, 0])
    }
}

/// Fake locks: hold one bus at a time; a bus can be contended, time out at given waits, or be abandoned once.
struct FakeLocks {
    held: Rc<Cell<Option<Bus>>>,
    contended: RefCell<Vec<Bus>>,
    abandon_once: RefCell<Vec<Bus>>,
    /// The waits that time out: the bus, its wait number (from 1: the detection at start is the first) and how
    /// long that wait lasts on the shared clock.
    time_out: Vec<(Bus, usize, Duration)>,
    /// Every wait, in order.
    waits: Vec<Bus>,
    /// The virtual time (the clock of the run that shares it; unshared otherwise).
    time: Rc<Cell<Duration>>,
}

impl FakeLocks {
    fn new(held: Rc<Cell<Option<Bus>>>) -> FakeLocks {
        FakeLocks {
            held,
            contended: RefCell::new(Vec::new()),
            abandon_once: RefCell::new(Vec::new()),
            time_out: Vec::new(),
            waits: Vec::new(),
            time: Rc::new(Cell::new(Duration::ZERO)),
        }
    }
}

impl Locks for FakeLocks {
    fn with_bus<R>(&mut self, bus: Bus, f: impl FnOnce(Grant) -> R) -> Result<R, Contention> {
        assert_eq!(self.held.get(), None, "two bus mutexes held at once");
        self.waits.push(bus);
        let n = self.waits.iter().filter(|b| **b == bus).count();
        if let Some(&(_, _, lasts)) = self.time_out.iter().find(|(b, w, _)| *b == bus && *w == n) {
            self.time.set(self.time.get() + lasts);
            return Err(Contention::TimedOut);
        }
        if self.contended.borrow().contains(&bus) {
            return Err(Contention::TimedOut);
        }
        let grant = {
            let mut a = self.abandon_once.borrow_mut();
            match a.iter().position(|b| *b == bus) {
                Some(i) => {
                    a.remove(i);
                    Grant::Abandoned
                }
                None => Grant::Clean,
            }
        };
        self.held.set(Some(bus));
        let r = f(grant);
        self.held.set(None);
        Ok(r)
    }
}

/// A count of audits.
#[derive(Default)]
struct CountAudit {
    audits: u32,
    fail_at: Option<u32>,
}

impl Audit for CountAudit {
    fn audit(&mut self) -> Result<(), Failure> {
        self.audits += 1;
        if self.fail_at == Some(self.audits) {
            return Err(Failure::new(
                ReasonCode::UnsafeDirectoryAcl,
                0,
                "module audit: foreign module",
            ));
        }
        Ok(())
    }
    fn evidence(&mut self) -> String {
        "modules=9; privileges=SeChangeNotifyPrivilege".to_owned()
    }
}

fn hardware() -> Hardware<Board, FakeLocks> {
    hardware_with(&nct6687::MSI)
}

/// The simulated AMD board read with the Super I/O layout `profile`.
fn hardware_with(profile: &'static nct6687::Profile) -> Hardware<Board, FakeLocks> {
    let held = Rc::new(Cell::new(None));
    Hardware::new(
        Board::new(Rc::clone(&held)),
        FakeLocks::new(held),
        Devices::new("AuthenticAMD", (0x1A, 0x44), profile),
    )
}

fn run_for(hw: &mut Hardware<Board, FakeLocks>, stop_at: f64) -> (u8, Vec<(Duration, Record)>) {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(stop_at, Command::Stop);
    let mut audit = CountAudit::default();
    let code = run(hw, &mut audit, &mut channel, &clock, 0);
    (code, channel.sent)
}

/// The EC registers a run selected with `EcIndex`.
fn indexed(board: &Board) -> std::collections::BTreeSet<u16> {
    board
        .calls
        .iter()
        .filter_map(|(c, _)| match c {
            Call::EcIndex(_, r) => Some(r.get()),
            _ => None,
        })
        .collect()
}

/// Item 309, ING-04, one test per layout: the MSI 800-series layout reads SYS_FAN1 at 0x15E and the board's
/// voltage channels; the generic NCT6687D layout reads SYS_FAN1 at 0x144 and, of the voltages, only +12 V and
/// +5 V (the chip's factors), never the 800-series registers. Both give the fan under the same input number (2),
/// so its series keeps its entity. Failed before: every board was read with the 800-series table, so a generic
/// board's SYS_FAN1 read 0x15E (here 0 rpm) while the fan at 0x144 turned.
#[test]
fn each_super_io_layout_reads_its_own_registers() {
    for (profile, fan_at, other) in [
        (&nct6687::MSI, 0x15Eu16, 0x144u16),
        (&nct6687::GENERIC, 0x144, 0x15E),
    ] {
        let mut hw = hardware_with(profile);
        // 1500 rpm at the layout's SYS_FAN1 register, 900 rpm at the other layout's.
        hw.exec.image.extend([
            (fan_at, 0x05),
            (fan_at + 1, 0xDC),
            (other, 0x03),
            (other + 1, 0x84),
        ]);
        let (code, sent) = run_for(&mut hw, 2.5);
        assert_eq!(code, exit::OK, "{}", profile.layout);
        let fans = sent
            .iter()
            .rev()
            .find_map(|(_, r)| match &r.body {
                Body::Board(b) if b.group == BoardGroup::SuperIoFanSpeed => Some((**b).clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(fans.get(2), Some(1500.0), "{}", profile.layout);
        let read = indexed(&hw.exec);
        assert!(read.contains(&fan_at), "{}", profile.layout);
        assert!(!read.contains(&other), "{}", profile.layout);
        let board_voltages = (0x124u16..=0x13F).filter(|r| read.contains(r)).count();
        if profile == &nct6687::GENERIC {
            assert_eq!(
                board_voltages, 0,
                "generic: the board's voltage channels are not read"
            );
            assert!((0x120u16..=0x123).all(|r| read.contains(&r)));
        } else {
            assert!(board_voltages > 0);
        }
    }
}

/// Item 309, ING-04: the start says which Super I/O layout the helper reads (the first `Starting` status after
/// load's), within the wire's 64 characters.
#[test]
fn the_start_names_the_super_io_layout() {
    for (profile, want) in [
        (
            &nct6687::MSI,
            "detecting the devices; Super I/O layout MSI 800-series",
        ),
        (
            &nct6687::GENERIC,
            "detecting the devices; Super I/O layout generic",
        ),
        (
            &nct6687::COMMON,
            "detecting the devices; Super I/O layout common",
        ),
    ] {
        let (_, sent) = run_for(&mut hardware_with(profile), 0.5);
        let first = sent
            .iter()
            .find_map(|(_, r)| match &r.body {
                Body::Status(s) => Some(s.detail.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(first, want);
        assert!(want.len() <= 64);
    }
}

/// A raw SMBIOS table (`RawSMBIOSData`) of the given structures: type, formatted bytes after the header, strings.
fn smbios(structs: &[(u8, Vec<u8>, &[&str])]) -> Vec<u8> {
    let mut data = Vec::new();
    for (kind, extra, strings) in structs {
        data.push(*kind);
        data.push(u8::try_from(4 + extra.len()).unwrap());
        data.extend([0x10, 0x00]);
        data.extend(extra);
        if strings.is_empty() {
            data.extend([0, 0]);
        } else {
            for s in *strings {
                data.extend(s.as_bytes());
                data.push(0);
            }
            data.push(0);
        }
    }
    let mut out = vec![0, 3, 8, 0];
    out.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend(data);
    out
}

/// Item 309, ING-04: the board product is the type 2 structure's product string (offset 5), trimmed; an empty or
/// missing string, or no type 2 structure, gives none, which reads the generic layout. An MSI 800-series product
/// chooses the MSI layout, any other the generic one.
#[test]
fn the_board_product_chooses_the_super_io_layout() {
    let product = |structs: &[(u8, Vec<u8>, &[&str])]| {
        board_product(&perfy_win::smbios::parse(&smbios(structs)).unwrap())
    };
    // Type 2: manufacturer string 1, product string 2, version 3, serial 4.
    let msi = product(&[
        (0, vec![1, 2, 0, 0, 3], &["Vendor", "1.A50", "05/01/2026"]),
        (
            2,
            vec![1, 2, 3, 4],
            &[
                "Micro-Star International Co., Ltd.",
                " PRO B850M-A WIFI (MS-7E70) ",
                "1.0",
                "serial",
            ],
        ),
        (127, vec![], &[]),
    ]);
    assert_eq!(msi.as_deref(), Some("PRO B850M-A WIFI (MS-7E70)"));
    assert!(nct6687::profile_for(msi.as_deref()) == &nct6687::MSI);
    let other = product(&[(
        2,
        vec![1, 2],
        &["Micro-Star", "MAG B650 TOMAHAWK WIFI (MS-7D75)"],
    )]);
    assert!(nct6687::profile_for(other.as_deref()) == &nct6687::GENERIC);
    assert_eq!(
        product(&[(2, vec![1, 0], &["Micro-Star"])]),
        None,
        "no product string"
    );
    assert_eq!(
        product(&[(2, vec![1, 2], &["Micro-Star", "  "])]),
        None,
        "blank"
    );
    assert_eq!(product(&[(0, vec![1], &["Vendor"])]), None, "no type 2");
    assert!(
        nct6687::profile_for(None) == &nct6687::COMMON,
        "L2: no product, no system fans"
    );
}

/// The helper detects the three devices, reports Running with their evidence, then sends each group with the
/// simulated values; every call ran under its own bus mutex, and no two mutexes were ever held together.
#[test]
fn the_helper_detects_the_devices_and_sends_each_group() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(10.5, Command::Stop);
    let mut hw = hardware();
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 0), exit::OK);
    assert_eq!(
        channel.states(),
        [
            (State::Starting, None),
            (State::Starting, None),
            (State::Running, None)
        ]
    );
    assert_eq!(channel.devices(), "devices io=D592@0A20 ccd=2 dimm=51,53");
    let t = &channel.boards(BoardGroup::SuperIoTemperature)[0].1;
    assert_eq!(t.get(0), Some(45.5));
    let v = channel.boards(BoardGroup::SuperIoVoltage)[0]
        .1
        .get(0)
        .unwrap();
    assert!((v - 12.216).abs() < 1e-3, "{v}");
    assert_eq!(
        channel.boards(BoardGroup::SuperIoFanSpeed)[0].1.get(0),
        Some(1200.0)
    );
    assert_eq!(
        channel.boards(BoardGroup::SuperIoFanDuty)[0].1.get(0),
        Some(1.0)
    );
    let cpu = &channel.boards(BoardGroup::CpuTemperature)[0].1;
    assert_eq!(
        (cpu.get(0), cpu.get(1), cpu.get(2), cpu.get(3)),
        (Some(45.0), Some(40.0), Some(41.0), None)
    );
    let dimm = &channel.boards(BoardGroup::DimmTemperature)[0].1;
    assert_eq!(
        (dimm.get(1), dimm.get(3), dimm.get(0)),
        (Some(25.5), Some(25.5), None)
    );
    assert!(hw.exec.calls.iter().all(|(c, held)| *held == c.bus()));
    assert_eq!(audit.audits, 2, "after detection and after the last call");
    let seqs: Vec<u64> = channel.sent.iter().map(|(_, r)| r.seq).collect();
    assert_eq!(seqs, (0..seqs.len() as u64).collect::<Vec<_>>());
}

/// Cadence: Super I/O every 2 s, CPU every second, DIMMs every 5 s, each first one period after the detection
/// (R16-F01).
#[test]
fn each_bus_is_read_at_its_own_period() {
    let (_, sent) = run_for(&mut hardware(), 10.5);
    let count = |g: BoardGroup| {
        sent.iter()
            .filter(|(_, r)| matches!(&r.body, Body::Board(b) if b.group == g))
            .count()
    };
    assert_eq!(count(BoardGroup::CpuTemperature), 10);
    assert_eq!(count(BoardGroup::SuperIoTemperature), 5);
    assert_eq!(count(BoardGroup::DimmTemperature), 2);
}

/// The calls counted against the budget in each of its seconds, as [`Budget`] anchors them (a second starts at
/// the first call after the previous one ended); the restoring calls (the exit key, the page-register release
/// after a read) are outside the budget and left out.
fn budget_seconds(board: &Board) -> BudgetSeconds {
    let mut seconds: BudgetSeconds = Vec::new();
    let mut start: Option<Duration> = None;
    let mut previous: Option<Call> = None;
    for ((call, _), at) in board.calls.iter().zip(&board.times) {
        let restoring = matches!(call, Call::ConfigKey(_, Key::Exit))
            || (matches!(call, Call::EcPage(_, Page::Free))
                && matches!(previous, Some(Call::EcReadData(_))));
        previous = Some(*call);
        if restoring {
            continue;
        }
        match start {
            Some(s) if *at - s < Duration::from_secs(1) => {}
            _ => {
                start = Some(*at);
                seconds.push(Vec::new());
            }
        }
        if let Some(second) = seconds.last_mut() {
            second.push(*call);
        }
    }
    seconds
}

/// The calls of each budget second, in order.
type BudgetSeconds = Vec<Vec<Call>>;

/// Runs the helper on the MS-7E49 profile with `busy` page-register polls before each EC register read, a
/// Resume at `resume` and a Stop at `stop`; returns its exit code, the states it sent and the budget seconds.
fn run_busy(
    busy: u32,
    resume: f64,
    stop: f64,
) -> (u8, Vec<(State, Option<ReasonCode>)>, BudgetSeconds) {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(resume, Command::Resume)
        .at(stop, Command::Stop);
    let mut hw = hardware();
    hw.exec.time = Rc::clone(&clock.offset);
    hw.exec.busy_each = busy;
    let mut audit = CountAudit::default();
    let code = run(&mut hw, &mut audit, &mut channel, &clock, 0);
    (code, channel.states(), budget_seconds(&hw.exec))
}

/// R16-F01: the detection at start and at Resume reads the Super I/O, and the loop's next Super I/O cycle comes
/// one period later: no budget second holds two cycles, whether Resume comes just after a loop cycle or not.
#[test]
fn start_and_resume_read_the_super_io_once_per_budget_second() {
    assert_eq!(nct6687::MSI.registers().len(), 70, "the MS-7E49 read list");
    // The first input's low byte: read once a cycle (its high byte is read twice, ING-10).
    let first = MonitorRegister::new(nct6687::MSI.registers()[1]).unwrap();
    for resume in [2.05, 2.5, 3.5, 4.0] {
        let (code, _, seconds) = run_busy(0, resume, 8.5);
        assert_eq!(code, exit::OK, "Resume at {resume}");
        for (n, second) in seconds.iter().enumerate() {
            let cycles = second
                .iter()
                .filter(|c| matches!(c, Call::EcIndex(_, r) if *r == first))
                .count();
            assert!(
                cycles <= 1,
                "Resume at {resume}: budget second {n} holds {cycles} Super I/O cycles"
            );
        }
    }
}

/// R16-F01: with a busy controller that still answers (a few page-register polls before each read), start and
/// Resume stay within the call budget and the helper keeps running.
#[test]
fn a_busy_controller_at_start_and_resume_stays_within_the_budget() {
    for busy in [1, 3, 6, 8] {
        let (code, states, seconds) = run_busy(busy, 2.5, 6.5);
        assert_eq!(code, exit::OK, "{busy} busy polls: {states:?}");
        assert!(
            !states.iter().any(|(s, _)| *s == State::Unavailable),
            "{busy} busy polls: {states:?}"
        );
        let peak = seconds.iter().map(Vec::len).max().unwrap_or(0);
        assert!(peak <= MAX_CALLS_PER_SECOND as usize, "{busy}: {peak}");
    }
}

/// R16-F01 margin, on the MS-7E49 profile: at every busy level the loop allows (up to every EC register read free
/// only at its last poll), the busiest budget second, start and Resume included, leaves room for one more EC read
/// (the fuse cannot trip); with a controller busy up to half the poll limit, it stays below 80 % of the fuse.
#[test]
fn the_busiest_budget_second_keeps_a_margin_below_the_fuse() {
    let fuse = MAX_CALLS_PER_SECOND as usize;
    for busy in 0..EC_WAIT_POLLS {
        let (code, states, seconds) = run_busy(busy, 2.5, 6.5);
        assert_eq!(code, exit::OK, "{busy} busy polls: {states:?}");
        let peak = seconds.iter().map(Vec::len).max().unwrap_or(0);
        assert!(
            peak + EC_READ_CALLS as usize <= fuse,
            "{busy} busy polls: {peak} calls"
        );
        if busy <= EC_WAIT_POLLS / 2 {
            assert!(
                peak < fuse * 8 / 10,
                "{busy} busy polls: {peak} calls, 80 % is {}",
                fuse * 8 / 10
            );
        }
    }
}

/// The EC page register is free after every read, and the reads of one cycle stay in page 1.
#[test]
fn the_ec_page_register_is_left_free() {
    let mut hw = hardware();
    run_for(&mut hw, 2.5);
    assert_eq!(hw.exec.page_register, nct6687::PAGE_FREE);
    let writes: Vec<Call> = hw
        .exec
        .calls
        .iter()
        .map(|(c, _)| *c)
        .filter(|c| matches!(c, Call::EcPage(..)))
        .collect();
    assert_eq!(
        writes
            .iter()
            .filter(|c| matches!(c, Call::EcPage(_, Page::Monitor)))
            .count()
            * 2,
        writes
            .iter()
            .filter(|c| matches!(c, Call::EcPage(_, Page::Free)))
            .count(),
        "each page-1 selection is preceded and followed by a release"
    );
}

/// A controller that stays busy ends the cycle's reads without a write; with nothing read, each Super I/O group is
/// sent as contended (SG5-F17: not a sample without values under a Running status).
#[test]
fn a_busy_ec_skips_the_rest_of_the_cycle() {
    let mut hw = hardware();
    hw.exec.busy_polls = u32::MAX;
    let (_, sent) = run_for(&mut hw, 2.5);
    let temps = sent
        .iter()
        .find_map(|(_, r)| match &r.body {
            Body::Board(b) if b.group == BoardGroup::SuperIoTemperature => Some((**b).clone()),
            _ => None,
        })
        .unwrap();
    assert!(temps.contended, "{temps:?}");
    assert!(temps.values.iter().all(Option::is_none));
    assert!(
        !hw.exec
            .calls
            .iter()
            .any(|(c, _)| matches!(c, Call::EcIndex(..)))
    );
}

/// Whether every value of `sample` is absent and it is not contended: a refused image's group.
fn refused(sample: &BoardSample) -> bool {
    !sample.contended && sample.values.iter().all(Option::is_none)
}

/// The board records of `group` sent.
fn sent_boards(sent: &[(Duration, Record)], group: BoardGroup) -> Vec<BoardSample> {
    sent.iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Board(b) if b.group == group => Some((**b).clone()),
            _ => None,
        })
        .collect()
}

/// The FindBars calls made so far: one per Super I/O detection that found the chip.
fn scans(hw: &Hardware<Board, FakeLocks>) -> usize {
    hw.exec
        .calls
        .iter()
        .filter(|(c, _)| matches!(c, Call::FindBars))
        .count()
}

/// SG5-F05: a monitor whose registers all read 0xFF (its I/O range stopped answering) sends no value: the cycle is
/// refused (no error of the helper, item 309 security review M1) and the next one detects the chip again; values
/// come back once it answers.
#[test]
fn an_all_ones_register_image_is_refused_and_the_chip_is_detected_again() {
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    let saved = std::mem::take(&mut hw.exec.image);
    for r in nct6687::MSI.registers() {
        hw.exec.image.insert(r, 0xFF);
    }
    // The cycles are one Super I/O period apart, as the loop runs them (three whole cycles in one second would
    // approach the call budget).
    let now = Instant::now();
    let at = |k: u32| now + SUPERIO_PERIOD * k;
    let before = scans(&hw);
    for round in 1..=2 {
        let c = hw.cycle(Bus::Isa, at(round));
        assert!(matches!(c, Ok(Cycle::Refused)), "{c:?}");
        assert_eq!(hw.devices.superio, Device::Unknown, "round {round}");
    }
    assert_eq!(
        scans(&hw),
        before + 1,
        "the second cycle detected the chip again"
    );
    hw.exec.image = saved;
    match hw.cycle(Bus::Isa, at(3)) {
        Ok(Cycle::Samples(samples)) => assert_eq!(samples[0].get(0), Some(45.5)),
        other => panic!("{other:?}"),
    }
    assert_eq!(scans(&hw), before + 2, "detected again once it answers");
    assert_eq!(
        hw.devices.superio_refusals, 0,
        "a reading ends the run of refusals"
    );
}

/// Item 309, ING-05: an image whose ATX rails all read 0 V (here every monitor register reads 0x00, as an EC that
/// answers the page handshake while its monitor restarts) sends no value: the cycle is refused and the next one
/// detects the chip again; values come back once the rails read. The same with only the rails at 0 V. Failed
/// before ING-05: the image was decoded and sent (0 °C, 0 V, 0 rpm).
#[test]
fn an_image_whose_rails_read_0_v_is_refused_and_the_chip_is_detected_again() {
    for rails_only in [false, true] {
        let mut hw = hardware();
        run_for(&mut hw, 0.5);
        let saved = hw.exec.image.clone();
        if rails_only {
            // The simulated board reads 0 at +5 V and +3.3 V already; +12 V goes to 0 V too.
            hw.exec.image.extend([(0x120, 0), (0x121, 0)]);
        } else {
            hw.exec.image.clear();
        }
        let now = Instant::now();
        let at = |k: u32| now + SUPERIO_PERIOD * k;
        let before = scans(&hw);
        for round in 1..=2 {
            let c = hw.cycle(Bus::Isa, at(round));
            assert!(matches!(c, Ok(Cycle::Refused)), "{c:?}");
            assert_eq!(hw.devices.superio, Device::Unknown, "round {round}");
        }
        assert_eq!(
            scans(&hw),
            before + 1,
            "the second cycle detected the chip again"
        );
        hw.exec.image = saved;
        match hw.cycle(Bus::Isa, at(3)) {
            Ok(Cycle::Samples(samples)) => assert_eq!(samples[0].get(0), Some(45.5)),
            other => panic!("{other:?}"),
        }
    }
}

/// Item 309 security review M1 and AGENTS.md section 15: while the Super I/O image is refused cycle after cycle, the
/// helper sends its four groups without values (not contended) at each Super I/O cycle and no status, so the CPU and
/// DIMM groups keep their state, sampling at their periods. Failed before: each refusal sent Unavailable{Transient}
/// (the collector clears every PawnIO group on it) and Running again at the next CPU cycle.
#[test]
fn a_refused_super_io_image_leaves_the_other_buses_sampling() {
    // The start reads the real image, then every monitor register reads 0x00.
    let mut hw = hardware();
    hw.exec.zero_after_reads = Some(u32::try_from(nct6687::MSI.reads().len()).unwrap());
    let (code, sent) = run_for(&mut hw, 10.5);
    assert_eq!(code, exit::OK);
    let temps = sent_boards(&sent, BoardGroup::SuperIoTemperature);
    assert_eq!(temps.len(), 5, "one per Super I/O cycle");
    assert!(temps.iter().all(refused), "{temps:?}");
    for g in [
        BoardGroup::SuperIoVoltage,
        BoardGroup::SuperIoFanSpeed,
        BoardGroup::SuperIoFanDuty,
    ] {
        assert!(sent_boards(&sent, g).iter().all(refused), "{g:?}");
    }
    assert_eq!(sent_boards(&sent, BoardGroup::CpuTemperature).len(), 10);
    assert_eq!(sent_boards(&sent, BoardGroup::DimmTemperature).len(), 2);
    let states: Vec<State> = sent
        .iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Status(st) if !ChipIds::is_detail(&st.detail) => Some(st.state),
            _ => None,
        })
        .collect();
    assert_eq!(
        states,
        [State::Starting, State::Starting, State::Running],
        "no status after Running but the chip IDs lines"
    );
}

/// Item 309 security review M1: a refused image at the start (here every monitor register reads 0x00 from the
/// first read) is not an error of the start: the devices line shows the Super I/O as unknown, Running follows, the
/// CPU and DIMMs sample and the loop's Super I/O cycles try the chip again. Failed before: the start ended with
/// Unavailable{NotSupported} and exit code FAILED, and no CPU or DIMM value was sent.
#[test]
fn a_refused_image_at_the_start_still_reaches_running() {
    let mut hw = hardware();
    hw.exec.image.clear();
    let (code, sent) = run_for(&mut hw, 10.5);
    assert_eq!(code, exit::OK);
    assert_eq!(devices_line(&sent), "devices io=? ccd=2 dimm=51,53");
    assert!(
        !sent
            .iter()
            .any(|(_, r)| matches!(&r.body, Body::Status(s) if s.state == State::Unavailable))
    );
    assert_eq!(sent_boards(&sent, BoardGroup::CpuTemperature).len(), 10);
    assert_eq!(sent_boards(&sent, BoardGroup::DimmTemperature).len(), 2);
    let temps = sent_boards(&sent, BoardGroup::SuperIoTemperature);
    assert!(!temps.is_empty() && temps.iter().all(refused), "{temps:?}");
    assert_eq!(
        scans(&hw),
        1 + 5,
        "the start's detection, then one per Super I/O cycle"
    );
}

/// Item 309 security review M1: on a CPU whose other buses are not used (an Intel CPU without the IntelMSR lane),
/// a Super I/O refused cycle after cycle does not count as a failed cycle, so the helper is not ended after
/// `MAX_FAILED_CYCLES` (10 s) and cannot reach the supervisor's CrashLoop. Failed before: exit code FAILED.
#[test]
fn a_super_io_refused_alone_does_not_end_the_helper() {
    let held = Rc::new(Cell::new(None));
    let mut hw = Hardware::new(
        Board::new(Rc::clone(&held)),
        FakeLocks::new(held),
        Devices::new("GenuineIntel", (6, 0xB7), &nct6687::MSI),
    );
    hw.exec.zero_after_reads = Some(u32::try_from(nct6687::MSI.reads().len()).unwrap());
    let (code, sent) = run_for(&mut hw, 20.5);
    assert_eq!(code, exit::OK);
    assert_eq!(sent_boards(&sent, BoardGroup::SuperIoTemperature).len(), 10);
    assert!(
        !sent
            .iter()
            .any(|(_, r)| matches!(&r.body, Body::Status(s) if s.state == State::Unavailable))
    );
}

/// The Unavailable statuses of a run.
fn unavailable(sent: &[(Duration, Record)]) -> Vec<String> {
    sent.iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Status(s) if s.state == State::Unavailable => Some(s.detail.clone()),
            _ => None,
        })
        .collect()
}

/// Item 452 (review 447, E-01): a bus whose module call fails every cycle beside buses that read is held after
/// `MAX_FAILED_CYCLES` failed cycles in a row: no call and no mutex wait until the next `Resume`, its groups sent
/// without values each period, the devices line naming it `none`, while the CPU and the DIMMs keep reading.
/// Failed before: one counter served every bus and each CPU cycle reset it, so the helper sent Unavailable and
/// Running again at every Super I/O cycle (19 Unavailable statuses while the bus failed here), went on calling the
/// bus (6 878 Super I/O calls where none is made now), and never held it nor ended.
#[test]
fn a_bus_that_fails_every_cycle_is_held_and_the_others_keep_reading() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(61.0, Command::Resume)
        .at(66.5, Command::Stop);
    let mut hw = hardware();
    hw.exec.time = Rc::clone(&clock.offset);
    hw.exec.fail_buses = vec![(Bus::Isa, Duration::from_secs(1), Duration::from_secs(40))];
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 0), exit::OK);
    let limit = usize::try_from(MAX_FAILED_CYCLES).unwrap();
    // The Super I/O cycles at 2, 4, 6 and 8 s fail; the one at 10 s is the fifth and holds the bus.
    assert_eq!(unavailable(&channel.sent).len(), limit - 1);
    let held_at = Duration::from_secs(10);
    let isa_calls_while_held = hw
        .exec
        .calls
        .iter()
        .zip(&hw.exec.times)
        .filter(|((c, _), t)| c.bus() == Some(Bus::Isa) && **t > held_at && t.as_secs() < 61)
        .count();
    assert_eq!(isa_calls_while_held, 0, "no Super I/O call while held");
    let lines: Vec<String> = channel
        .sent
        .iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Status(s) if s.detail.starts_with("devices ") => Some(s.detail.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        lines,
        [
            "devices io=D592@0A20 ccd=2 dimm=51,53",
            "devices io=none ccd=2 dimm=51,53",
            "devices io=D592@0A20 ccd=2 dimm=51,53",
        ],
        "the start, the hold, the Resume's detection"
    );
    // One Super I/O period every 2 s from 2 s to 60 s: the failed ones send no sample, every later one its
    // groups without values; the CPU reads every second throughout.
    let temps = sent_boards(&channel.sent, BoardGroup::SuperIoTemperature);
    assert!(temps.iter().take(26).all(refused), "{temps:?}");
    assert_eq!(
        temps.len(),
        26 + 2,
        "26 held periods, then two read after the Resume"
    );
    assert!(
        temps.iter().skip(26).all(|s| s.get(0) == Some(45.5)),
        "read again after the Resume: {temps:?}"
    );
    let cpu = sent_boards(&channel.sent, BoardGroup::CpuTemperature);
    assert!(cpu.len() >= 64 && cpu.iter().all(|s| s.get(0) == Some(45.0)));
    // ISA mutex waits: the start, the five failed cycles, the Resume, the two cycles after it; none while held.
    let isa_waits = hw.locks.waits.iter().filter(|b| **b == Bus::Isa).count();
    assert_eq!(isa_waits, 1 + limit + 1 + 2);
    // The state sent at the hold, at 10 s.
    let at_hold: Vec<State> = channel
        .sent
        .iter()
        .filter(|(t, _)| *t == held_at)
        .filter_map(|(_, r)| match &r.body {
            Body::Status(s) => Some(s.state),
            _ => None,
        })
        .collect();
    assert_eq!(at_hold, [State::Running]);
}

/// The simulated board without a DIMM hub (`dimm=0`, a DDR4 PC) and every Super I/O and CPU call failing after the
/// start.
fn without_hubs_failing(clock: &FakeClock, buses: &[Bus]) -> Hardware<Board, FakeLocks> {
    let mut hw = hardware();
    hw.exec.spd.clear();
    hw.exec.time = Rc::clone(&clock.offset);
    hw.exec.fail_buses = buses
        .iter()
        .map(|b| (*b, Duration::from_secs(1), Duration::MAX))
        .collect();
    hw
}

/// Review of item 452, M1: a DIMM bus without a hub reads nothing, so once the CPU (5 s) and the Super I/O (10 s)
/// are held the helper ends, and the supervisor's backoff restarts it. Failed before the fix: the DIMM bus counted
/// as readable and the helper stayed `Running` with nothing to read until the next `Resume`.
#[test]
fn a_dimm_bus_without_hubs_does_not_keep_the_helper_alive() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(60.5, Command::Stop);
    let mut hw = without_hubs_failing(&clock, &[Bus::Isa, Bus::Pci]);
    let mut audit = CountAudit::default();
    assert_eq!(
        run(&mut hw, &mut audit, &mut channel, &clock, 0),
        exit::FAILED
    );
    assert!(
        channel.devices().ends_with("dimm=0"),
        "{}",
        channel.devices()
    );
    let ended = channel.sent.last().map(|(t, _)| *t).unwrap();
    assert_eq!(ended.as_secs(), 10, "the Super I/O's fifth failed cycle");
}

/// Review of item 452, m2: after the CPU is held (5 s), the Super I/O whose images are refused is held at its
/// refusal limit (30 s) and the DIMM bus has no hub: nothing is left to read, so the helper ends, with the reason.
/// A refusal hold alone never ends it (`a_super_io_refused_alone_does_not_end_the_helper`).
#[test]
fn a_hold_then_nothing_else_to_read_ends_the_helper() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(60.5, Command::Stop);
    let mut hw = without_hubs_failing(&clock, &[Bus::Pci]);
    hw.exec.zero_after_reads = Some(u32::try_from(nct6687::MSI.reads().len()).unwrap());
    let mut audit = CountAudit::default();
    assert_eq!(
        run(&mut hw, &mut audit, &mut channel, &clock, 0),
        exit::FAILED
    );
    assert_eq!(
        unavailable(&channel.sent).last().map(String::as_str),
        Some("no device left to read after failed cycles")
    );
    let ended = channel.sent.last().map(|(t, _)| *t).unwrap();
    assert_eq!(ended.as_secs(), 30, "the Super I/O's fifteenth refusal");
}

/// Item 452: a bus that fails alone (an Intel CPU without the IntelMSR lane uses the Super I/O only) leaves nothing
/// to read once held, so the helper ends after `MAX_FAILED_CYCLES` failed cycles as before, and the supervisor's
/// backoff applies.
#[test]
fn a_bus_that_fails_with_nothing_else_to_read_ends_the_helper() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(30.5, Command::Stop);
    let held = Rc::new(Cell::new(None));
    let mut hw = Hardware::new(
        Board::new(Rc::clone(&held)),
        FakeLocks::new(held),
        Devices::new("GenuineIntel", (6, 0xB7), &nct6687::MSI),
    );
    hw.exec.time = Rc::clone(&clock.offset);
    hw.exec.fail_buses = vec![(Bus::Isa, Duration::from_secs(1), Duration::MAX)];
    let mut audit = CountAudit::default();
    assert_eq!(
        run(&mut hw, &mut audit, &mut channel, &clock, 0),
        exit::FAILED
    );
    assert_eq!(
        unavailable(&channel.sent).len(),
        usize::try_from(MAX_FAILED_CYCLES).unwrap()
    );
}

/// Item 452: when every bus fails after the start, each is held after its own `MAX_FAILED_CYCLES` failed cycles
/// (the CPU at 5 s, the Super I/O at 10 s, the DIMMs at 25 s), the source never reads Running meanwhile (a hold
/// while another bus fails sends Unavailable), and the helper ends with the last one, nothing being left to read.
#[test]
fn every_bus_failing_ends_the_helper_once_each_is_held() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(60.5, Command::Stop);
    let mut hw = hardware();
    hw.exec.time = Rc::clone(&clock.offset);
    hw.exec.fail_buses = Bus::ALL
        .into_iter()
        .map(|b| (b, Duration::from_secs(1), Duration::MAX))
        .collect();
    let mut audit = CountAudit::default();
    assert_eq!(
        run(&mut hw, &mut audit, &mut channel, &clock, 0),
        exit::FAILED
    );
    let after_start: Vec<State> = channel
        .sent
        .iter()
        .filter(|(t, _)| *t >= Duration::from_secs(1))
        .filter_map(|(_, r)| match &r.body {
            Body::Status(s) => Some(s.state),
            _ => None,
        })
        .collect();
    assert!(
        !after_start.is_empty() && after_start.iter().all(|s| *s == State::Unavailable),
        "{after_start:?}"
    );
    let ended = channel.sent.last().map(|(t, _)| *t).unwrap();
    assert_eq!(ended.as_secs(), 25, "the DIMMs' fifth failed cycle");
}

/// The statuses a run sent: state, reason and detail.
fn sent_statuses(sent: &[(Duration, Record)]) -> Vec<(State, Option<ReasonCode>, String)> {
    sent.iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Status(s) => Some((s.state, s.reason, s.detail.clone())),
            _ => None,
        })
        .collect()
}

/// The longest time a run sent nothing, from its first `Running` to `end` (the end of the run).
fn longest_silence(sent: &[(Duration, Record)], end: Duration) -> Duration {
    let running = sent
        .iter()
        .position(|(_, r)| matches!(&r.body, Body::Status(s) if s.state == State::Running))
        .expect("a Running status");
    let times: Vec<Duration> = sent[running..]
        .iter()
        .map(|(t, _)| *t)
        .chain([end])
        .collect();
    times
        .windows(2)
        .map(|w| w[1].saturating_sub(w[0]))
        .max()
        .unwrap_or_default()
}

/// Review R476a, R476-A1: a start that finds nothing to read without a failed detection (an Intel PC whose board has
/// another Super I/O chip: the CPU and SMBus buses not served, no NCT6687 at either slot; an AMD PC with no NCT6687,
/// an implausible Tctl and no DIMM hub) ends with `Unavailable{NotSupported}` and the devices line, after the chip IDs
/// line as a `Starting` status, within the status burst, and sends no `Running` and no sample. Failed before: the
/// helper sent `Running`, then the chip IDs line and nothing more, which the supervisor killed as hung until
/// `CrashLoop`.
#[test]
fn a_start_with_nothing_to_read_ends_not_supported_after_the_chip_ids() {
    let held = Rc::new(Cell::new(None));
    let mut hw = Hardware::new(
        Board::new(Rc::clone(&held)),
        FakeLocks::new(held),
        Devices::new("GenuineIntel", (6, 0xB7), &nct6687::MSI),
    );
    hw.exec.chip_word = 0xD802;
    let (code, sent) = run_for(&mut hw, 10.5);
    assert_eq!(code, exit::FAILED);
    let statuses = sent_statuses(&sent);
    assert_eq!(
        statuses.get(1..),
        Some(
            &[
                (
                    State::Starting,
                    None,
                    "Super I/O chip IDs 0x2E=0xD802 0x4E=none".to_owned()
                ),
                (
                    State::Unavailable,
                    Some(ReasonCode::NotSupported),
                    "nothing to read: devices io=none ccd=none dimm=none".to_owned()
                ),
            ][..]
        ),
        "{statuses:?}"
    );
    assert!(
        sent.iter().all(|(_, r)| matches!(r.body, Body::Status(_))),
        "no sample"
    );
    assert!(statuses_over_the_burst(&sent).is_empty(), "{statuses:?}");
    let mut hw = hardware();
    hw.exec.no_chip = true;
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0xFFE0_0000);
    hw.exec.spd.clear();
    let (code, sent) = run_for(&mut hw, 10.5);
    assert_eq!(code, exit::FAILED);
    let statuses = sent_statuses(&sent);
    assert_eq!(
        statuses
            .get(1..)
            .map(|s| s.iter().map(|(_, _, d)| d.as_str()).collect::<Vec<_>>()),
        Some(vec![
            "Super I/O chip IDs 0x2E=none 0x4E=none",
            "nothing to read: devices io=none ccd=none dimm=0"
        ]),
        "{statuses:?}"
    );
}

/// R476-A1: a helper whose only reading is the DIMMs (every 5 s, longer than the supervisor's 3 s heartbeat; here no
/// NCT6687 and an implausible Tctl) sends the state in force, `Running` without a detail, after `LIVENESS` without a
/// record, so no silence reaches the heartbeat; the DIMMs keep their period and every status fits the status bucket.
/// Failed before: 4 s between the chip IDs line and the first DIMM sample, then 5 s between samples, and the supervisor
/// killed the helper as hung.
#[test]
fn the_dimms_alone_send_a_record_within_the_heartbeat() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(20.5, Command::Stop);
    let mut hw = hardware();
    hw.exec.no_chip = true;
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0xFFE0_0000);
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 0), exit::OK);
    assert_eq!(channel.devices(), "devices io=none ccd=none dimm=51,53");
    let dimms: Vec<u64> = channel
        .boards(BoardGroup::DimmTemperature)
        .iter()
        .map(|(t, _)| t.as_secs())
        .collect();
    assert_eq!(dimms, [5, 10, 15, 20]);
    let silence = longest_silence(&channel.sent, clock.elapsed());
    assert!(
        silence <= LIVENESS && silence < crate::broker::supervisor::Timings::PRODUCTION.heartbeat,
        "{silence:?}"
    );
    let statuses = sent_statuses(&channel.sent);
    assert!(
        statuses
            .iter()
            .all(|(state, _, _)| *state != State::Unavailable),
        "{statuses:?}"
    );
    assert!(
        statuses.contains(&(State::Running, None, String::new())),
        "the state in force sent again: {statuses:?}"
    );
    assert!(statuses_over_the_burst(&channel.sent).is_empty());
}

/// R476-A1: a CPU whose Tctl reads 0 at the detection and nothing else to read (no NCT6687, no DIMM hub): the start
/// reaches `Running` (`ccd=?`), the loop detects the CPU again each second and sends the state in force after
/// `LIVENESS` without a record, and once the CPU is absent after `TCTL_UNFILLED_LIMIT` detections, nothing being left
/// to read, the helper ends with `Unavailable{NotSupported}` and the devices line. Failed before: nothing after the chip
/// IDs line (the supervisor killed the helper as hung 3 s later), and no end once the CPU was absent.
#[test]
fn a_tctl_of_zeros_alone_keeps_a_record_within_the_heartbeat_then_ends_not_supported() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(40.5, Command::Stop);
    let mut hw = hardware();
    hw.exec.no_chip = true;
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0);
    hw.exec.spd.clear();
    let mut audit = CountAudit::default();
    assert_eq!(
        run(&mut hw, &mut audit, &mut channel, &clock, 0),
        exit::FAILED
    );
    assert_eq!(channel.devices(), "devices io=none ccd=? dimm=0");
    let statuses = sent_statuses(&channel.sent);
    assert_eq!(
        statuses.last(),
        Some(&(
            State::Unavailable,
            Some(ReasonCode::NotSupported),
            "nothing to read: devices io=none ccd=none dimm=0".to_owned()
        ))
    );
    let ended = channel.sent.last().map(|(t, _)| *t).unwrap();
    assert_eq!(
        ended.as_secs(),
        u64::from(TCTL_UNFILLED_LIMIT) - 1,
        "the last detection, the start's counted"
    );
    let silence = longest_silence(&channel.sent, clock.elapsed());
    assert!(silence <= LIVENESS, "{silence:?}");
    assert!(statuses_over_the_burst(&channel.sent).is_empty());
}

/// Review R476a, R476-A2: a device found absent at the start (no NCT6687, an implausible Tctl) makes its bus wait for
/// no mutex and send nothing until the next start or `Resume`, so another tool holding that bus's mutex costs no wait
/// and gives no contended sample for a device that is not there, while the DIMMs keep their period; a `Resume`
/// detects both again under their mutexes; DIMMs without a hub cost no SMBus wait either. Failed before: the ISA and
/// PCI buses waited every period (and retried each timed-out wait), sending contended Super I/O and CPU samples, and
/// the SMBus without a hub was waited for every 5 s.
#[test]
fn an_absent_device_waits_for_no_mutex_and_sends_nothing() {
    let absent = || {
        let mut hw = hardware();
        hw.exec.no_chip = true;
        hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0xFFE0_0000);
        hw
    };
    let waits = |hw: &Hardware<Board, FakeLocks>, bus: Bus| {
        hw.locks.waits.iter().filter(|b| **b == bus).count()
    };
    // Every ISA and PCI wait after the start's detections times out, as with another tool holding both mutexes.
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(10.5, Command::Stop);
    let mut hw = absent();
    hw.locks.time = Rc::clone(&clock.offset);
    hw.locks.time_out = (2..60)
        .flat_map(|n| [(Bus::Isa, n, LOCK_WAIT), (Bus::Pci, n, LOCK_WAIT)])
        .collect();
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 0), exit::OK);
    assert_eq!(channel.devices(), "devices io=none ccd=none dimm=51,53");
    assert_eq!(
        (waits(&hw, Bus::Isa), waits(&hw, Bus::Pci)),
        (1, 1),
        "the start's detections only: {:?}",
        hw.locks.waits
    );
    for group in [
        BoardGroup::SuperIoTemperature,
        BoardGroup::SuperIoVoltage,
        BoardGroup::SuperIoFanSpeed,
        BoardGroup::SuperIoFanDuty,
        BoardGroup::CpuTemperature,
    ] {
        assert!(channel.boards(group).is_empty(), "{group:?}");
    }
    let dimms: Vec<u64> = channel
        .boards(BoardGroup::DimmTemperature)
        .iter()
        .map(|(t, _)| t.as_secs())
        .collect();
    assert_eq!(dimms, [5, 10]);
    // A Resume forgets both devices and detects them again, one wait each.
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(4.5, Command::Resume)
        .at(6.5, Command::Stop);
    let mut hw = absent();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 0), exit::OK);
    assert_eq!((waits(&hw, Bus::Isa), waits(&hw, Bus::Pci)), (2, 2));
    assert_eq!(
        devices_lines(&channel.sent),
        [
            "devices io=none ccd=none dimm=51,53",
            "devices io=none ccd=none dimm=51,53"
        ]
    );
    // DIMMs without a hub (`dimm=0`) beside a Super I/O and a CPU that read.
    let mut hw = hardware();
    hw.exec.spd.clear();
    run_for(&mut hw, 10.5);
    assert_eq!(waits(&hw, Bus::Smbus), 1, "{:?}", hw.locks.waits);
}

/// Item 452: a failed cycle counts for its own bus only: a bus that fails now and then, with reads between, is
/// never held.
#[test]
fn failed_cycles_are_counted_per_bus_and_in_a_row() {
    let mut hw = hardware();
    for _ in 0..3 {
        for _ in 1..MAX_FAILED_CYCLES {
            assert!(!hw.devices.fail(Bus::Isa, "error"));
            assert!(!hw.devices.fail(Bus::Pci, "error"));
        }
        hw.devices.succeeded(Bus::Isa);
        hw.devices.succeeded(Bus::Pci);
    }
    assert!(!hw.devices.held(Bus::Isa) && !hw.devices.held(Bus::Pci));
    for _ in 1..MAX_FAILED_CYCLES {
        hw.devices.fail(Bus::Smbus, "error");
    }
    assert!(hw.devices.fail(Bus::Smbus, "HRESULT 0x8007001F"));
    assert!(hw.devices.held(Bus::Smbus) && !hw.devices.held(Bus::Isa));
    assert_eq!(
        hw.devices.dimms,
        Device::Absent("5 failed cycles in a row: HRESULT 0x8007001F".to_owned())
    );
    hw.devices.clear_failures();
    assert!(
        !hw.devices.held(Bus::Smbus),
        "a start or Resume ends the hold"
    );
    // Review of item 452, L4: an abandoned mutex detects the device again and keeps its count, so a process that
    // abandons the mutex now and then does not keep a failing bus from being held.
    for _ in 1..MAX_FAILED_CYCLES {
        hw.devices.fail(Bus::Isa, "error");
    }
    hw.devices.forget(Bus::Isa);
    assert!(hw.devices.fail(Bus::Isa, "error"), "the fifth in a row");
}

/// The `devices` lines a run sent, in order.
fn devices_lines(sent: &[(Duration, Record)]) -> Vec<String> {
    sent.iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Status(s) if s.detail.starts_with("devices ") => Some(s.detail.clone()),
            _ => None,
        })
        .collect()
}

/// The times of the statuses of a run that the supervisor's `StatusBucket` refuses, load's status taken first.
fn statuses_over_the_burst(sent: &[(Duration, Record)]) -> Vec<Duration> {
    use crate::broker::supervisor::StatusBucket;
    let t0 = Instant::now();
    let mut bucket = StatusBucket::new(t0);
    assert!(bucket.take(t0), "load's status");
    sent.iter()
        .filter(|(_, r)| matches!(r.body, Body::Status(_)))
        .filter(|(t, _)| !bucket.take(t0 + *t))
        .map(|(t, _)| *t)
        .collect()
}

/// Item 472 (R452-F6): the Super I/O's module call fails at the start's detection and at every cycle, beside a CPU
/// and DIMMs that read. The start goes on: its devices line names the Super I/O `?` and Running follows. The failed
/// detection counts as the bus's first failed cycle, so the cycles at 2, 4 and 6 s send Unavailable and the one at
/// 8 s, the fifth failure in a row, holds the bus: no call and no ISA mutex wait after it, its groups sent without
/// values each period. The CPU and the DIMMs are read from their first cycles, and every status fits the
/// supervisor's status bucket. Failed before: the start's detection ended the helper (exit FAILED, no sample), and
/// each restart by the supervisor failed the same way, the CPU and the DIMMs with it.
#[test]
fn a_bus_that_fails_at_the_start_leaves_the_others_reading() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(20.5, Command::Stop);
    let mut hw = hardware();
    hw.exec.time = Rc::clone(&clock.offset);
    hw.exec.fail_buses = vec![(Bus::Isa, Duration::ZERO, Duration::MAX)];
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 1), exit::OK);
    assert_eq!(
        devices_lines(&channel.sent),
        [
            "devices io=? ccd=2 dimm=51,53",
            "devices io=none ccd=2 dimm=51,53"
        ],
        "the start, the hold"
    );
    let limit = usize::try_from(MAX_FAILED_CYCLES).unwrap();
    assert_eq!(unavailable(&channel.sent).len(), limit - 2, "2, 4 and 6 s");
    let held_at = Duration::from_secs(8);
    let isa_calls_while_held = hw
        .exec
        .calls
        .iter()
        .zip(&hw.exec.times)
        .filter(|((c, _), t)| c.bus() == Some(Bus::Isa) && **t > held_at)
        .count();
    assert_eq!(isa_calls_while_held, 0, "no Super I/O call while held");
    let isa_waits = hw.locks.waits.iter().filter(|b| **b == Bus::Isa).count();
    assert_eq!(isa_waits, limit, "the start's detection and four cycles");
    let temps = sent_boards(&channel.sent, BoardGroup::SuperIoTemperature);
    assert_eq!(
        temps.len(),
        7,
        "one period every 2 s from 8 s to 20 s: {temps:?}"
    );
    assert!(temps.iter().all(refused), "{temps:?}");
    let cpu = sent_boards(&channel.sent, BoardGroup::CpuTemperature);
    assert!(
        cpu.len() >= 19 && cpu.iter().all(|s| s.get(0) == Some(45.0)),
        "{cpu:?}"
    );
    let dimms = sent_boards(&channel.sent, BoardGroup::DimmTemperature);
    assert!(
        dimms.len() >= 4 && dimms.iter().all(|s| s.get(1) == Some(25.5)),
        "{dimms:?}"
    );
    let refused = statuses_over_the_burst(&channel.sent);
    assert!(refused.is_empty(), "statuses over the burst at {refused:?}");
}

/// Item 472 (R452-F6) at a `Resume` (a wake from sleep): the Super I/O fails from 1 s on, is held after its five
/// failed cycles (10 s), and still fails at the `Resume`'s detection (21 s). The `Resume` goes on with the CPU and the
/// DIMMs, which keep sending their groups, and the Super I/O is held again after four more failed cycles. Failed
/// before: the `Resume`'s detection ended the helper (exit FAILED, nothing sent after it).
#[test]
fn a_bus_that_still_fails_at_a_resume_leaves_the_others_reading() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(21.0, Command::Resume)
        .at(40.5, Command::Stop);
    let mut hw = hardware();
    hw.exec.time = Rc::clone(&clock.offset);
    hw.exec.fail_buses = vec![(Bus::Isa, Duration::from_secs(1), Duration::MAX)];
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 1), exit::OK);
    assert_eq!(
        devices_lines(&channel.sent),
        [
            "devices io=D592@0A20 ccd=2 dimm=51,53",
            "devices io=none ccd=2 dimm=51,53",
            "devices io=? ccd=2 dimm=51,53",
            "devices io=none ccd=2 dimm=51,53",
        ],
        "the start, the hold, the Resume's detection, the hold after it"
    );
    let limit = usize::try_from(MAX_FAILED_CYCLES).unwrap();
    let isa_waits = hw.locks.waits.iter().filter(|b| **b == Bus::Isa).count();
    assert_eq!(isa_waits, 1 + limit + 1 + (limit - 1));
    let cpu_after_resume = sent_boards(&channel.sent, BoardGroup::CpuTemperature)
        .len()
        .saturating_sub(20);
    assert!(cpu_after_resume >= 18, "{cpu_after_resume}");
    let refused = statuses_over_the_burst(&channel.sent);
    assert!(refused.is_empty(), "statuses over the burst at {refused:?}");
}

/// The statuses of a run that name a held bus (item 473), with their time in milliseconds; each is a `Running`
/// status without a reason or code.
fn held_lines(sent: &[(Duration, Record)]) -> Vec<(u128, String)> {
    sent.iter()
        .filter_map(|(t, r)| match &r.body {
            Body::Status(s)
                if ["ISA bus held: ", "PCI bus held: ", "SMBus held: "]
                    .iter()
                    .any(|p| s.detail.starts_with(p)) =>
            {
                assert_eq!(
                    (s.state, s.reason, s.code),
                    (State::Running, None, 0),
                    "{s:?}"
                );
                Some((t.as_millis(), s.detail.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Item 473 (R452-F3): each bus held after its failed cycles is named in one `Running` status, `<bus> held: <error
/// of its last failed cycle>`, which the supervisor writes as an event. The Super I/O and the DIMMs fail from 1 s to
/// 30 s beside a CPU that reads: the Super I/O is held at 10 s while the DIMMs are failing too (its hold sends
/// Unavailable, so its line waits for a read's recovery and then for a quiet second), the DIMMs at 25 s. Each line
/// comes once the supervisor's status bucket is full again (`RESUME_QUIET` after the status before it), every status
/// fits the bucket, and after the `Resume` (31 s), which ends the holds, the buses read and no line comes. Failed
/// before: no status named a held bus (the `Running` at a hold carried the devices line, which the supervisor does
/// not publish nor write).
#[test]
fn each_held_bus_is_named_once_the_status_bucket_is_full_again() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(31.0, Command::Resume)
        .at(45.5, Command::Stop);
    let mut hw = hardware();
    hw.exec.time = Rc::clone(&clock.offset);
    let failing = (Duration::from_secs(1), Duration::from_secs(30));
    hw.exec.fail_buses = vec![
        (Bus::Isa, failing.0, failing.1),
        (Bus::Smbus, failing.0, failing.1),
    ];
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 1), exit::OK);
    let lines = held_lines(&channel.sent);
    assert_eq!(
        lines,
        [
            (12_000, "ISA bus held: simulated module error".to_owned()),
            (26_000, "SMBus held: simulated module error".to_owned()),
        ]
    );
    let statuses: Vec<(u128, String)> = channel
        .sent
        .iter()
        .filter_map(|(t, r)| match &r.body {
            Body::Status(s) => Some((t.as_millis(), s.detail.clone())),
            _ => None,
        })
        .collect();
    for (at, line) in &lines {
        let i = statuses
            .iter()
            .position(|(t, l)| t == at && l == line)
            .unwrap();
        let before = statuses[..i].last().map_or(0, |(t, _)| *t);
        assert!(
            *at >= before + RESUME_QUIET.as_millis(),
            "{line} at {at} ms, the status before it at {before} ms"
        );
    }
    let refused = statuses_over_the_burst(&channel.sent);
    assert!(refused.is_empty(), "statuses over the burst at {refused:?}");
}

/// Item 309 security review L1 and N1: a refusal that lasts detects the chip again at each of
/// `SUPERIO_REFUSAL_LIMIT` cycles (30 s), then holds the Super I/O: no detection, no read and no ISA mutex wait
/// until the next `Resume`, which detects it again, while its groups are still sent without values each period, so
/// that its series stay SOURCE_ERROR and do not turn STALE. Failed before L1: the chip was detected again every 2 s
/// without end (29 detections in a minute); before N1: the groups stopped after the 15th refusal.
#[test]
fn a_refusal_that_lasts_holds_the_super_io_until_the_next_resume() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(61.0, Command::Resume)
        .at(62.0, Command::Stop);
    let mut hw = hardware();
    hw.exec.zero_after_reads = Some(u32::try_from(nct6687::MSI.reads().len()).unwrap());
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 0), exit::OK);
    let limit = usize::try_from(SUPERIO_REFUSAL_LIMIT).unwrap();
    // A Super I/O cycle every 2 s from 2 s to 60 s: 30 periods, each with its groups without values.
    for g in [
        BoardGroup::SuperIoTemperature,
        BoardGroup::SuperIoVoltage,
        BoardGroup::SuperIoFanSpeed,
        BoardGroup::SuperIoFanDuty,
    ] {
        let sent = sent_boards(&channel.sent, g);
        assert_eq!(sent.len(), 30, "{g:?}: one per period, past the limit too");
        assert!(sent.iter().all(refused), "{g:?}");
    }
    // The start's detection, then one per refusal but the last (the cycle after it does not detect), then the
    // Resume's.
    assert_eq!(
        scans(&hw),
        1 + (limit - 1) + 1,
        "no detection between 30 s and the Resume"
    );
    // ISA mutex waits: the start, the 15 refused cycles, the Resume; none while held.
    let isa_waits = hw.locks.waits.iter().filter(|b| **b == Bus::Isa).count();
    assert_eq!(isa_waits, 1 + limit + 1, "no mutex wait while held");
    let line = channel
        .sent
        .iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Status(s) if s.detail.starts_with("devices ") => Some(s.detail.clone()),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert_eq!(
        line, "devices io=? ccd=2 dimm=51,53",
        "the Resume detected the chip again"
    );
}

/// Item 309 security review N3: when the board product is not known, the start's first status says why, within the
/// wire's 64 characters: the cause of a failed SMBIOS read, or a table without a board product; the layout is then
/// the common inputs. A known product gives the layout alone. Failed before: the status named the layout only.
#[test]
fn the_start_says_why_the_board_product_is_not_known() {
    let mut devices = Devices::new("AuthenticAMD", (0x1A, 0x44), &nct6687::MSI);
    devices.set_board(Err(perfy_win::error::Error::win32(
        "GetSystemFirmwareTable",
        5,
    )));
    assert!(devices.profile == &nct6687::COMMON);
    assert_eq!(
        devices.detecting_detail(),
        "detecting the devices; layout common; SMBIOS error 0x00000005"
    );
    devices.set_board(Ok(perfy_win::smbios::parse(&smbios(&[(
        0,
        vec![1],
        &["Vendor"],
    )]))
    .unwrap()));
    assert_eq!(
        devices.detecting_detail(),
        "detecting the devices; layout common; no board product in SMBIOS"
    );
    devices.set_board(Ok(perfy_win::smbios::parse(&smbios(&[(
        2,
        vec![1, 2],
        &["Micro-Star", "MPG X870E CARBON WIFI (MS-7E49)"],
    )]))
    .unwrap()));
    assert!(devices.profile == &nct6687::MSI);
    assert_eq!(
        devices.detecting_detail(),
        "detecting the devices; Super I/O layout MSI 800-series"
    );
    for e in [
        perfy_win::error::Error::win32("GetSystemFirmwareTable", u32::MAX),
        perfy_win::error::Error::TooLarge {
            api: "GetSystemFirmwareTable",
            needed: usize::MAX,
        },
        perfy_win::error::Error::Malformed {
            api: "GetSystemFirmwareTable",
            what: "SMBIOS structure out of bounds",
        },
    ] {
        devices.set_board(Err(e));
        let detail = devices.detecting_detail();
        assert!(detail.len() <= perfy_wire::broker::DETAIL_LEN, "{detail}");
        assert!(detail.contains("SMBIOS"), "{detail}");
    }
    // The helper sends it as its first status.
    let held = Rc::new(Cell::new(None));
    let mut devices = Devices::new("AuthenticAMD", (0x1A, 0x44), &nct6687::MSI);
    devices.set_board(Err(perfy_win::error::Error::win32(
        "GetSystemFirmwareTable",
        5,
    )));
    let mut hw = Hardware::new(Board::new(Rc::clone(&held)), FakeLocks::new(held), devices);
    let (_, sent) = run_for(&mut hw, 0.5);
    let first = sent
        .iter()
        .find_map(|(_, r)| match &r.body {
            Body::Status(s) => Some(s.detail.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        first,
        "detecting the devices; layout common; SMBIOS error 0x00000005"
    );
}

/// SG5-F17: a controller busy only after some registers sends the values it read (not contended).
#[test]
fn a_controller_busy_mid_cycle_sends_what_it_read() {
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    // One poll per register while free: the first register reads, then the page register stays busy.
    hw.exec.busy_after_reads = Some(1);
    match hw.cycle(Bus::Isa, Instant::now()) {
        Ok(Cycle::Samples(samples)) => {
            assert!(!samples[0].contended);
            assert_eq!(samples[0].get(0), None, "the pair was not read completely");
        }
        other => panic!("{other:?}"),
    }
}

/// SG5-F16: a fatal error during the DIMM detection ends it (and the helper), like one during a DIMM cycle; an
/// address without a device (a plain transfer failure) is skipped.
#[test]
fn a_fatal_error_in_the_dimm_detection_is_not_swallowed() {
    let first = SpdAddress::new(0x50).unwrap();
    let mut hw = hardware();
    hw.exec
        .fatal_at
        .push(Call::SpdRead(first, SpdRegister::DeviceType));
    let e = hw.cycle(Bus::Smbus, Instant::now()).unwrap_err();
    assert!(e.fatal, "{e:?}");
    assert!(
        !hw.exec
            .calls
            .iter()
            .any(|(c, _)| matches!(c, Call::SpdRead(a, _) if a.get() == 0x51)),
        "the detection stopped at the fatal error"
    );
    let mut hw = hardware();
    hw.exec
        .fail_at
        .push(Call::SpdRead(first, SpdRegister::DeviceType));
    assert!(hw.cycle(Bus::Smbus, Instant::now()).is_ok());
    assert_eq!(hw.devices.evidence(), "devices io=? ccd=? dimm=51,53");
}

/// SG5-02: a contended bus skips its cycle with a contended sample per group; the other buses are read. The
/// detection's retry at start (DEC-118) ends the start at 0.25 s, so the first DIMM cycle (5.25 s) and its retry
/// (5.5 s) come before the stop.
#[test]
fn a_contended_bus_sends_contended_samples_and_is_not_touched() {
    let mut hw = hardware();
    hw.locks.contended.borrow_mut().push(Bus::Smbus);
    let (code, sent) = run_for(&mut hw, 6.0);
    assert_eq!(code, exit::OK);
    let dimms: Vec<&BoardSample> = sent
        .iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Board(b) if b.group == BoardGroup::DimmTemperature => Some(&**b),
            _ => None,
        })
        .collect();
    assert!(!dimms.is_empty() && dimms.iter().all(|b| b.contended));
    assert!(
        !hw.exec
            .calls
            .iter()
            .any(|(c, _)| c.bus() == Some(Bus::Smbus))
    );
    assert!(hw.exec.calls.iter().any(|(c, _)| c.bus() == Some(Bus::Pci)));
}

/// Runs the helper with the clock shared by the board and the locks, the given waits timing out, a Resume at
/// `resume` (if any) and a Stop at `stop`; returns its exit code, what it sent and the hardware.
fn run_timing_out(
    time_out: &[(Bus, usize, Duration)],
    resume: Option<f64>,
    stop: f64,
    busy: u32,
) -> (u8, Vec<(Duration, Record)>, Hardware<Board, FakeLocks>) {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock);
    if let Some(at) = resume {
        channel = channel.at(at, Command::Resume);
    }
    let mut channel = channel.at(stop, Command::Stop);
    let mut hw = hardware();
    hw.exec.time = Rc::clone(&clock.offset);
    hw.exec.busy_each = busy;
    hw.locks.time = Rc::clone(&clock.offset);
    hw.locks.time_out = time_out.to_vec();
    let mut audit = CountAudit::default();
    let code = run(&mut hw, &mut audit, &mut channel, &clock, 0);
    (code, channel.sent, hw)
}

/// The board records of `group` sent: time in milliseconds and whether the record is contended.
fn records(sent: &[(Duration, Record)], group: BoardGroup) -> Vec<(u128, bool)> {
    sent.iter()
        .filter_map(|(t, r)| match &r.body {
            Body::Board(b) if b.group == group => Some((t.as_millis(), b.contended)),
            _ => None,
        })
        .collect()
}

/// svc2 (2026-10-10): a CPU cycle whose `Global\Access_PCI` wait times out (another tool held it for the whole
/// 100 ms) is tried again 250 ms after the wait, under the mutex, and its period gets a reading instead of a
/// contended sample; the next cycle keeps its time (one period after the timed-out attempt).
#[test]
fn a_timed_out_cpu_cycle_is_retried_within_its_period() {
    let (code, sent, hw) = run_timing_out(&[(Bus::Pci, 2, LOCK_WAIT)], None, 3.5, 0);
    assert_eq!(code, exit::OK);
    assert_eq!(
        records(&sent, BoardGroup::CpuTemperature),
        [(1350, false), (2000, false), (3000, false)]
    );
    assert!(hw.exec.calls.iter().all(|(c, held)| *held == c.bus()));
}

/// A retry whose wait times out too sends one contended sample for the period, and no third try is made.
#[test]
fn a_retry_that_times_out_again_sends_one_contended_sample_for_its_period() {
    let waits = [(Bus::Pci, 2, LOCK_WAIT), (Bus::Pci, 3, LOCK_WAIT)];
    let (code, sent, hw) = run_timing_out(&waits, None, 3.5, 0);
    assert_eq!(code, exit::OK);
    assert_eq!(
        records(&sent, BoardGroup::CpuTemperature),
        [(1450, true), (2000, false), (3000, false)]
    );
    let pci_waits = hw.locks.waits.iter().filter(|b| **b == Bus::Pci).count();
    assert_eq!(pci_waits, 5, "start, 1.0, its retry, 2.0, 3.0");
}

/// One cycle at a time per bus: a retry that the loop could not run before the bus's next cycle (here a DIMM
/// wait that stalls the loop for 1.2 s) is dropped, its period is reported as contended, and the next cycle runs
/// once.
#[test]
fn a_retry_overtaken_by_the_next_cycle_is_dropped_as_contended() {
    let waits = [
        (Bus::Pci, 6, LOCK_WAIT),
        (Bus::Smbus, 2, Duration::from_millis(1200)),
    ];
    let (code, sent, _) = run_timing_out(&waits, None, 7.0, 0);
    assert_eq!(code, exit::OK);
    assert_eq!(
        records(&sent, BoardGroup::CpuTemperature),
        [
            (1000, false),
            (2000, false),
            (3000, false),
            (4000, false),
            (6300, true),
            (6300, false)
        ]
    );
    assert_eq!(
        records(&sent, BoardGroup::DimmTemperature),
        [(6550, false)],
        "the DIMM retry after the stall"
    );
}

/// R20-F01 (the remaining gap): a retry reached more than RETRY_LATE after its time, by a loop stall that ends
/// between 1.0 s and 1.9 s after a timed-out Super I/O cycle, is not run although its wait would still end before
/// the next cycle: its period is reported as contended, and no budget second holds two Super I/O cycles. The Super
/// I/O cycle at 2.0 s times out (retry due at 2.35 s) and the CPU wait that follows stalls the loop until the given
/// time; the next Super I/O cycle is due at 4.0 s.
#[test]
fn a_retry_reached_more_than_its_lateness_limit_after_its_time_is_dropped_as_contended() {
    // The first input's low byte: read once a cycle (its high byte is read twice, ING-10).
    let first = MonitorRegister::new(nct6687::MSI.registers()[1]).unwrap();
    for stall_ms in [1000u64, 1400, 1800] {
        let waits = [
            (Bus::Isa, 2, LOCK_WAIT),
            (Bus::Pci, 3, Duration::from_millis(stall_ms)),
        ];
        let (code, sent, hw) = run_timing_out(&waits, None, 4.5, 0);
        assert_eq!(code, exit::OK);
        let reached = 2100 + u128::from(stall_ms);
        assert_eq!(
            records(&sent, BoardGroup::SuperIoTemperature),
            [(reached, true), (4000, false)],
            "stall of {stall_ms} ms"
        );
        for (n, second) in budget_seconds(&hw.exec).iter().enumerate() {
            let cycles = second
                .iter()
                .filter(|c| matches!(c, Call::EcIndex(_, r) if *r == first))
                .count();
            assert!(
                cycles <= 1,
                "stall of {stall_ms} ms: budget second {n} holds {cycles} Super I/O cycles"
            );
        }
    }
}

/// R20-F01: a retry reached late, by a loop stall that ends just before the bus's next cycle, is not run (its wait
/// would not end before that cycle): its period is reported as contended and the next Super I/O cycle runs alone in
/// its budget second. Here the Super I/O cycle at 2.0 s times out (retry due at 2.35 s) and the CPU wait that
/// follows stalls the loop until 3.95 s; the next Super I/O cycle is due at 4.0 s.
#[test]
fn a_retry_reached_just_before_the_next_cycle_is_dropped_as_contended() {
    let waits = [
        (Bus::Isa, 2, LOCK_WAIT),
        (Bus::Pci, 3, Duration::from_millis(1850)),
    ];
    let (code, sent, hw) = run_timing_out(&waits, None, 4.5, 0);
    assert_eq!(code, exit::OK);
    assert_eq!(
        records(&sent, BoardGroup::SuperIoTemperature),
        [(3950, true), (4000, false)]
    );
    // The first input's low byte: read once a cycle (its high byte is read twice, ING-10).
    let first = MonitorRegister::new(nct6687::MSI.registers()[1]).unwrap();
    for (n, second) in budget_seconds(&hw.exec).iter().enumerate() {
        let cycles = second
            .iter()
            .filter(|c| matches!(c, Call::EcIndex(_, r) if *r == first))
            .count();
        assert!(
            cycles <= 1,
            "budget second {n} holds {cycles} Super I/O cycles"
        );
    }
}

/// The retry comes 250 ms after the timed-out wait, and only when its own wait ends before the bus's next cycle.
#[test]
fn a_retry_is_made_only_when_its_wait_ends_before_the_next_cycle() {
    let t0 = Instant::now();
    let due = t0 + CPU_PERIOD;
    let ms = Duration::from_millis;
    assert_eq!(retry_time(t0 + ms(100), due), Some(t0 + ms(350)));
    assert_eq!(retry_time(t0 + ms(649), due), Some(t0 + ms(899)));
    assert_eq!(
        retry_time(t0 + ms(650), due),
        None,
        "its wait would end at the next cycle"
    );
    assert_eq!(retry_time(t0 + ms(1200), due), None);
}

/// The time of the `Starting` status that names the devices, in milliseconds.
fn devices_at(sent: &[(Duration, Record)]) -> Option<u128> {
    sent.iter().find_map(|(t, r)| match &r.body {
        Body::Status(s) if s.detail.starts_with("devices ") => Some(t.as_millis()),
        _ => None,
    })
}

/// The devices line of a run.
fn devices_line(sent: &[(Duration, Record)]) -> String {
    sent.iter()
        .find_map(|(_, r)| match &r.body {
            Body::Status(s) if s.detail.starts_with("devices ") => Some(s.detail.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// DEC-118 (BC-430): a detection at start whose `Global\Access_PCI` wait times out (another tool held it for the
/// whole 100 ms) is tried once more 250 ms after that wait, under the mutex, before the devices line: the line
/// names the CCDs instead of `ccd=?`, and the CPU cycles keep their period after the start.
#[test]
fn a_detection_timed_out_at_start_is_retried_before_the_devices_line() {
    let (code, sent, hw) = run_timing_out(&[(Bus::Pci, 1, LOCK_WAIT)], None, 3.5, 0);
    assert_eq!(code, exit::OK);
    assert_eq!(
        (devices_line(&sent).as_str(), devices_at(&sent)),
        ("devices io=D592@0A20 ccd=2 dimm=51,53", Some(350))
    );
    // The retried detection adds no status: the start stays within the supervisor's status burst (N3F-F01).
    let statuses = sent
        .iter()
        .filter(|(_, r)| matches!(&r.body, Body::Status(s) if !ChipIds::is_detail(&s.detail)))
        .count();
    assert_eq!(statuses, 3, "detecting, devices, Running");
    assert_eq!(
        records(&sent, BoardGroup::CpuTemperature),
        [(1350, false), (2350, false), (3350, false)]
    );
    assert!(hw.exec.calls.iter().all(|(c, held)| *held == c.bus()));
}

/// DEC-118: a detection whose retry at start times out too keeps `?` on the devices line (the device is not
/// known), with no third wait before that line; the loop's first CPU cycle detects the CPU and reads.
#[test]
fn a_detection_contended_through_its_retry_reports_unknown() {
    let waits = [(Bus::Pci, 1, LOCK_WAIT), (Bus::Pci, 2, LOCK_WAIT)];
    let (code, sent, hw) = run_timing_out(&waits, None, 1.5, 0);
    assert_eq!(code, exit::OK);
    assert_eq!(
        (devices_line(&sent).as_str(), devices_at(&sent)),
        ("devices io=D592@0A20 ccd=? dimm=51,53", Some(450))
    );
    assert_eq!(records(&sent, BoardGroup::CpuTemperature), [(1450, false)]);
    let pci_waits = hw.locks.waits.iter().filter(|b| **b == Bus::Pci).count();
    assert_eq!(pci_waits, 3, "start, its retry, 1.45");
}

/// DEC-118 with R16-F01: every bus's first wait at start and at Resume times out (with every other odd wait in
/// the loop), so each detection is made by its retry, on the MS-7E49 profile at several busy levels: the devices
/// line names every device, no budget second holds two Super I/O cycles, the busiest second keeps room for one
/// more EC read, and the helper keeps running.
#[test]
fn detection_retries_keep_one_super_io_cycle_per_budget_second_and_the_fuse_margin() {
    // The first input's low byte: read once a cycle (its high byte is read twice, ING-10).
    let first = MonitorRegister::new(nct6687::MSI.registers()[1]).unwrap();
    let odd: Vec<(Bus, usize, Duration)> = Bus::ALL
        .into_iter()
        .flat_map(|b| (0..40).map(move |n| (b, 2 * n + 1, LOCK_WAIT)))
        .collect();
    for busy in [0, 8, EC_WAIT_POLLS - 1] {
        let (code, sent, hw) = run_timing_out(&odd, Some(2.5), 8.5, busy);
        assert_eq!(code, exit::OK, "{busy} busy polls");
        assert_eq!(
            devices_line(&sent),
            "devices io=D592@0A20 ccd=2 dimm=51,53",
            "{busy} busy polls"
        );
        assert!(
            !sent
                .iter()
                .any(|(_, r)| matches!(&r.body, Body::Status(s) if s.state == State::Unavailable)),
            "{busy} busy polls"
        );
        let seconds = budget_seconds(&hw.exec);
        for (n, second) in seconds.iter().enumerate() {
            let cycles = second
                .iter()
                .filter(|c| matches!(c, Call::EcIndex(_, r) if *r == first))
                .count();
            assert!(
                cycles <= 1,
                "{busy}: budget second {n} holds {cycles} Super I/O cycles"
            );
        }
        let peak = seconds.iter().map(Vec::len).max().unwrap_or(0);
        assert!(
            peak + EC_READ_CALLS as usize <= MAX_CALLS_PER_SECOND as usize,
            "{busy} busy polls: {peak} calls"
        );
    }
}

/// R16-F01 with retries: every regular cycle of every bus times out and its retry reads, on the MS-7E49 profile
/// at several busy levels, with a Resume: no budget second holds two Super I/O cycles, the busiest second keeps
/// room for one more EC read, and the helper keeps running.
#[test]
fn retries_keep_one_super_io_cycle_per_budget_second_and_the_fuse_margin() {
    // The first input's low byte: read once a cycle (its high byte is read twice, ING-10).
    let first = MonitorRegister::new(nct6687::MSI.registers()[1]).unwrap();
    let even: Vec<(Bus, usize, Duration)> = Bus::ALL
        .into_iter()
        .flat_map(|b| (1..40).map(move |n| (b, 2 * n, LOCK_WAIT)))
        .collect();
    for busy in [0, 8, EC_WAIT_POLLS - 1] {
        let (code, sent, hw) = run_timing_out(&even, Some(2.5), 8.5, busy);
        assert_eq!(code, exit::OK, "{busy} busy polls");
        assert!(
            !sent
                .iter()
                .any(|(_, r)| matches!(&r.body, Body::Status(s) if s.state == State::Unavailable)),
            "{busy} busy polls"
        );
        let seconds = budget_seconds(&hw.exec);
        for (n, second) in seconds.iter().enumerate() {
            let cycles = second
                .iter()
                .filter(|c| matches!(c, Call::EcIndex(_, r) if *r == first))
                .count();
            assert!(
                cycles <= 1,
                "{busy}: budget second {n} holds {cycles} Super I/O cycles"
            );
        }
        let peak = seconds.iter().map(Vec::len).max().unwrap_or(0);
        assert!(
            peak + EC_READ_CALLS as usize <= MAX_CALLS_PER_SECOND as usize,
            "{busy} busy polls: {peak} calls"
        );
    }
}

/// SG5-02: an abandoned mutex makes the helper detect that bus's device again before it reads; a clean cycle
/// does not.
#[test]
fn an_abandoned_mutex_detects_the_device_again() {
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    let scans = |hw: &Hardware<Board, FakeLocks>| {
        hw.exec
            .calls
            .iter()
            .filter(|(c, _)| matches!(c, Call::FindBars))
            .count()
    };
    assert_eq!(scans(&hw), 1);
    let now = Instant::now();
    assert!(matches!(hw.cycle(Bus::Isa, now), Ok(Cycle::Samples(_))));
    assert_eq!(scans(&hw), 1, "a clean cycle reads only");
    hw.locks.abandon_once.borrow_mut().push(Bus::Isa);
    assert!(matches!(hw.cycle(Bus::Isa, now), Ok(Cycle::Samples(_))));
    assert_eq!(scans(&hw), 2, "detected again after the abandoned mutex");
}

/// Side-effect check: a moved SMBus port (another tool) skips the DIMM cycle as contended and reads nothing.
#[test]
fn a_moved_smbus_port_skips_the_dimm_cycle() {
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    hw.exec.port = 2;
    let before = hw.exec.calls.len();
    assert!(matches!(
        hw.cycle(Bus::Smbus, Instant::now()),
        Ok(Cycle::Contended)
    ));
    assert!(
        !hw.exec.calls[before..]
            .iter()
            .any(|(c, _)| matches!(c, Call::SpdRead(..)))
    );
}

/// The detection refuses a DIMM bus that is not on port 0, and the Super I/O of another vendor.
#[test]
fn foreign_devices_are_left_alone() {
    let mut hw = hardware();
    hw.exec.port = 1;
    hw.exec.chip_slot = Slot::Second;
    hw.exec.base = 0x0A21; // unaligned: refused
    let (_, sent) = run_for(&mut hw, 0.5);
    let detail = sent
        .iter()
        .find_map(|(_, r)| match &r.body {
            Body::Status(s) if s.detail.starts_with("devices ") => Some(s.detail.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(detail, "devices io=none ccd=2 dimm=none");
    assert!(
        !hw.exec
            .calls
            .iter()
            .any(|(c, _)| matches!(c, Call::FindBars | Call::SpdRead(..)))
    );
    // The configuration mode is left on both slots.
    let exits = hw
        .exec
        .calls
        .iter()
        .filter(|(c, _)| matches!(c, Call::ConfigKey(_, Key::Exit)))
        .count();
    assert_eq!(exits, 2);
}

/// Detection still judges a first reading by its physical range: a Tctl of 255.875 °C or a CCD of 206.875 °C
/// is not the register Perfy expects, so the CPU, or that CCD, is not used (DEC-125 keeps implausible readings
/// of a detected device, not the detection itself).
#[test]
fn detection_refuses_an_implausible_first_reading() {
    let mut hw = hardware();
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0xFFE0_0000);
    let (_, sent) = run_for(&mut hw, 0.5);
    assert_eq!(
        devices_line(&sent),
        "devices io=D592@0A20 ccd=none dimm=51,53"
    );
    let mut hw = hardware();
    hw.exec.smn.insert(0x0005_9B0C, 0x800 | 0x7FF);
    let (_, sent) = run_for(&mut hw, 0.5);
    assert_eq!(devices_line(&sent), "devices io=D592@0A20 ccd=1 dimm=51,53");
    // Item 342: a checked layout whose CCD registers all fail reads `ccd=0`, never `ccd=unchecked`.
    let mut hw = hardware();
    hw.exec.smn.insert(0x0005_9B08, 0x800 | 0x7FF);
    hw.exec.smn.insert(0x0005_9B0C, 0x800 | 0x7FF);
    let (_, sent) = run_for(&mut hw, 0.5);
    assert_eq!(devices_line(&sent), "devices io=D592@0A20 ccd=0 dimm=51,53");
}

/// DEC-125 at the broker boundary: once the devices are detected, readings outside their physical range are
/// sent as decoded (the collector stores them flagged IMPLAUSIBLE) instead of being dropped; inputs that carry
/// no reading (an open temperature input, an all-ones SMN register) stay absent.
#[test]
fn implausible_readings_of_detected_devices_are_sent_as_decoded() {
    let mut hw = hardware();
    // Voltage 0: 4.095 V times the divider 12 = 49.14 V; temperature 0: an open input (-128 °C).
    hw.exec
        .image
        .extend([(0x120, 0xFF), (0x121, 0xF0), (0x100, 0x80)]);
    // DIMM 0x53: 255.75 °C.
    if let Some(regs) = hw.exec.spd.get_mut(&0x53) {
        regs.insert(0x31, 0x3FF << 2);
    }
    let (_, sent) = run_for(&mut hw, 5.5);
    let board = |g: BoardGroup| {
        sent.iter()
            .find_map(|(_, r)| match &r.body {
                Body::Board(b) if b.group == g && !b.contended => Some(b.clone()),
                _ => None,
            })
            .unwrap()
    };
    let v = board(BoardGroup::SuperIoVoltage).get(0).unwrap();
    assert!((v - 49.14).abs() < 1e-3, "{v}");
    assert_eq!(
        board(BoardGroup::SuperIoTemperature).get(0),
        None,
        "open input"
    );
    let dimm = board(BoardGroup::DimmTemperature);
    assert_eq!((dimm.get(1), dimm.get(3)), (Some(25.5), Some(255.75)));
}

/// Item 309, ING-06: a Tctl register of zeros and an SPD5118 temperature word of 0x0000 are not readings: once
/// the devices are detected, the CPU group is sent without Tctl (its CCDs still read) and the DIMM without its
/// value (the other DIMM still reads); at detection, a Tctl of zeros leaves the CPU absent. Failed before: 0 °C
/// was sent for both.
#[test]
fn a_tctl_or_dimm_register_of_zeros_is_sent_as_absent() {
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0);
    if let Some(regs) = hw.exec.spd.get_mut(&0x53) {
        regs.insert(0x31, 0);
    }
    let now = Instant::now();
    let cpu = match hw.cycle(Bus::Pci, now) {
        Ok(Cycle::Samples(s)) => s[0].clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        (cpu.get(0), cpu.get(1), cpu.get(2)),
        (None, Some(40.0), Some(41.0))
    );
    let dimm = match hw.cycle(Bus::Smbus, now) {
        Ok(Cycle::Samples(s)) => s[0].clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!((dimm.get(1), dimm.get(3)), (Some(25.5), None));
    let mut hw = hardware();
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0);
    let (_, sent) = run_for(&mut hw, 0.5);
    // Not absent: detected again at the next cycles (security review of item 309, L3).
    assert_eq!(devices_line(&sent), "devices io=D592@0A20 ccd=? dimm=51,53");
}

/// Item 309, ING-10: a value that the EC updates between the helper's reads of its two bytes (here +12 V from
/// 1 007 mV to 1 008 mV just after its high byte was read) is left out for that cycle, not sent as 11.904 V; the
/// other inputs of the cycle are sent, and the next cycle reads the new value. Failed before: 11.904 V was sent.
#[test]
fn a_torn_two_byte_read_is_left_out_for_its_cycle() {
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    hw.exec.image.extend([(0x120, 0x3E), (0x121, 0xF0)]);
    hw.exec.change_after = Some((0x120, vec![(0x120, 0x3F), (0x121, 0x00)]));
    let now = Instant::now();
    let samples = match hw.cycle(Bus::Isa, now + SUPERIO_PERIOD) {
        Ok(Cycle::Samples(s)) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(samples[1].group, BoardGroup::SuperIoVoltage);
    assert_eq!(samples[1].get(0), None, "torn: left out");
    assert_eq!(samples[0].get(0), Some(45.5), "the other inputs are sent");
    assert_eq!(samples[2].get(0), Some(1200.0));
    let samples = match hw.cycle(Bus::Isa, now + SUPERIO_PERIOD * 2) {
        Ok(Cycle::Samples(s)) => s,
        other => panic!("{other:?}"),
    };
    let v = samples[1].get(0).unwrap();
    assert!((v - 12.096).abs() < 1e-3, "{v}");
}

/// Item 309, ING-10, the cost: an idle EC cycle on the MSI profile makes 104 EC reads (34 more than the 70
/// registers), 624 calls of which 520 count against the budget; a controller busy before every read (15 polls,
/// the most the loop allows) stops the cycle's reads at `SUPERIO_CYCLE_CALLS` and sends what it read, and the
/// helper keeps running.
#[test]
fn the_second_reads_cost_one_ec_read_per_two_byte_input_within_the_cycle_cap() {
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    let before = hw.exec.calls.len();
    assert!(matches!(
        hw.cycle(Bus::Isa, Instant::now() + SUPERIO_PERIOD),
        Ok(Cycle::Samples(_))
    ));
    let cycle = &hw.exec.calls[before..];
    let data = cycle
        .iter()
        .filter(|(c, _)| matches!(c, Call::EcReadData(_)))
        .count();
    assert_eq!((data, cycle.len()), (104, 624));
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    hw.exec.busy_each = EC_WAIT_POLLS - 1;
    let before = hw.exec.calls.len();
    match hw.cycle(Bus::Isa, Instant::now() + SUPERIO_PERIOD) {
        Ok(Cycle::Samples(s)) => assert_eq!(s[0].get(0), Some(45.5)),
        other => panic!("{other:?}"),
    }
    let cycle = &hw.exec.calls[before..];
    let data = cycle
        .iter()
        .filter(|(c, _)| matches!(c, Call::EcReadData(_)))
        .count();
    let budgeted = cycle.len() - data;
    assert_eq!(data, 90, "1 800 calls of 20 each");
    assert!(budgeted <= SUPERIO_CYCLE_CALLS as usize, "{budgeted}");
}

/// Security review of item 309, L3: a Tctl register of zeros at the detection (not filled yet, ING-06) leaves the CPU
/// unknown, not absent: the devices line shows `ccd=?`, the next cycles detect it again, and once Tctl reads the CPU
/// and its CCDs are sampled. Failed before: the CPU was absent for the whole run (`ccd=none`).
#[test]
fn a_tctl_of_zeros_at_the_detection_is_detected_again() {
    let mut hw = hardware();
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0);
    let (_, sent) = run_for(&mut hw, 0.5);
    assert_eq!(devices_line(&sent), "devices io=D592@0A20 ccd=? dimm=51,53");
    let now = Instant::now();
    assert!(matches!(
        hw.cycle(Bus::Pci, now + CPU_PERIOD),
        Ok(Cycle::Nothing)
    ));
    assert_eq!(hw.devices.cpu, Device::Unknown);
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 360 << 21);
    match hw.cycle(Bus::Pci, now + CPU_PERIOD * 2) {
        Ok(Cycle::Samples(s)) => assert_eq!((s[0].get(0), s[0].get(1)), (Some(45.0), Some(40.0))),
        other => panic!("{other:?}"),
    }
    assert_eq!(hw.devices.tctl_unfilled, 0);
}

/// Security review of item 309, L3: a Tctl register that keeps reading 0 is detected again at most
/// `TCTL_UNFILLED_LIMIT` times in a row (30 s), then the CPU is absent until the next start or `Resume`; an
/// implausible Tctl (the wrong register) is still absent at once.
#[test]
fn a_tctl_that_keeps_reading_0_is_detected_a_bounded_number_of_times() {
    let mut hw = hardware();
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0);
    run_for(&mut hw, 0.5);
    let now = Instant::now();
    for k in 1..60 {
        let _ = hw.cycle(Bus::Pci, now + CPU_PERIOD * k);
    }
    let tctl_reads = hw
        .exec
        .calls
        .iter()
        .filter(|(c, _)| matches!(c, Call::ReadSmn(SmnRegister::Tctl)))
        .count();
    assert_eq!(tctl_reads, usize::try_from(TCTL_UNFILLED_LIMIT).unwrap());
    assert!(
        matches!(hw.devices.cpu, Device::Absent(_)),
        "{:?}",
        hw.devices.cpu
    );
    let mut hw = hardware();
    hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0xFFE0_0000);
    let (_, sent) = run_for(&mut hw, 0.5);
    assert_eq!(
        devices_line(&sent),
        "devices io=D592@0A20 ccd=none dimm=51,53"
    );
}

/// Module errors from a start's first call on: every bus fails its detection, so nothing is left to read and the start
/// ends the helper, with one Unavailable status (`NotSupported`, the first bus's error) and no sample sent (item 472:
/// one bus that fails beside others that detect no longer ends it; the loop's case, each bus held after its own
/// failed cycles: `every_bus_failing_ends_the_helper_once_each_is_held`).
#[test]
fn repeated_call_errors_end_the_helper() {
    let mut hw = hardware();
    run_for(&mut hw, 0.5);
    hw.exec.fail_from = Some(hw.exec.calls.len());
    let (code, sent) = run_for(&mut hw, 30.0);
    assert_eq!(code, exit::FAILED);
    assert!(
        !sent.iter().any(|(_, r)| matches!(&r.body, Body::Board(_))),
        "ended at the start"
    );
    let unavailable: Vec<(Option<ReasonCode>, String)> = sent
        .iter()
        .filter_map(|(_, r)| match &r.body {
            Body::Status(s) if s.state == State::Unavailable => Some((s.reason, s.detail.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        unavailable,
        [(
            Some(ReasonCode::NotSupported),
            "simulated module error".to_owned()
        )]
    );
}

/// The call budget is a fuse: a sequence that would exceed it is refused whole; unused calls are given back.
#[test]
fn the_call_budget_ends_a_runaway_helper() {
    let mut b = Budget::new();
    let now = Instant::now();
    assert!(b.reserve(now, MAX_CALLS_PER_SECOND - 10));
    assert!(!b.reserve(now, 11), "over the budget: nothing reserved");
    assert!(b.reserve(now, 10));
    b.refund(5);
    assert!(b.reserve(now, 5), "refunded calls are available again");
    assert!(!b.reserve(now, 1));
    assert!(b.reserve(now + Duration::from_secs(1), 1), "a new second");
}

/// A call of another bus, a call outside a sequence or beyond what it reserved, and a restoring call that is
/// not one, are refused (fatal) before they reach the executor.
#[test]
fn a_session_refuses_a_call_of_another_bus() {
    let mut hw = hardware();
    let mut budget = Budget::new();
    hw.exec.held.set(Some(Bus::Isa));
    let mut s = Session::new(&mut hw.exec, Some(Bus::Isa), &mut budget, Instant::now());
    let e = s.sequence(1, |s| s.call(Call::SmbusIdentity)).unwrap_err();
    assert!(e.fatal, "{e:?}");
    let e = s.call(Call::SelectSlot(Slot::First)).unwrap_err();
    assert!(e.fatal && e.detail.contains("reserved"), "{e:?}");
    let e = s
        .sequence(1, |s| {
            s.call(Call::SelectSlot(Slot::First))?;
            s.call(Call::SelectSlot(Slot::First))
        })
        .unwrap_err();
    assert!(e.fatal && e.detail.contains("reserved"), "{e:?}");
    let e = s.restore(Call::SelectSlot(Slot::First)).unwrap_err();
    assert!(
        e.fatal && e.detail.contains("not a restoring call"),
        "{e:?}"
    );
    assert_eq!(
        hw.exec.calls.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
        [Call::SelectSlot(Slot::First)],
        "only the one reserved call reached the board"
    );
}

/// SG5-F04: a failed module call in configuration mode still sends the exit key, so the chip is not left in
/// configuration mode; the cycle reports the error.
#[test]
fn a_failed_call_in_configuration_mode_still_sends_the_exit_key() {
    for failing in [
        Call::ConfigKey(Slot::First, Key::Enter),
        Call::ReadConfigWord(ConfigWord::ChipId),
        Call::SelectMonitorDevice,
        Call::ReadConfigWord(ConfigWord::BaseAddress),
        Call::FindBars,
    ] {
        let mut hw = hardware();
        hw.exec.fail_at.push(failing);
        let e = hw.cycle(Bus::Isa, Instant::now()).unwrap_err();
        assert!(!e.fatal, "{failing:?}: {e:?}");
        assert_eq!(
            hw.exec.calls.last().map(|(c, _)| *c),
            Some(Call::ConfigKey(Slot::First, Key::Exit)),
            "{failing:?}: the exit key is the last call"
        );
        assert_eq!(hw.exec.entered, 0, "{failing:?}: configuration mode left");
        assert!(!hw.exec.monitor_selected, "{failing:?}");
    }
}

/// SG5-F04: a failed module call after the page register read free still releases it.
#[test]
fn a_failed_ec_call_still_releases_the_page_register() {
    let mut detected = hardware();
    run_for(&mut detected, 0.5);
    let SuperIo { base, .. } = match detected.devices.superio {
        Device::Present(io) => io,
        ref other => panic!("{other:?}"),
    };
    let register = MonitorRegister::new(0x100).unwrap();
    for failing in [
        Call::EcPage(base, Page::Free),
        Call::EcPage(base, Page::Monitor),
        Call::EcIndex(base, register),
        Call::EcReadData(base),
    ] {
        let mut hw = hardware();
        run_for(&mut hw, 0.5);
        hw.exec.fail_at.push(failing);
        let before = hw.exec.calls.len();
        assert!(hw.cycle(Bus::Isa, Instant::now()).is_err(), "{failing:?}");
        assert_eq!(hw.exec.page_register, nct6687::PAGE_FREE, "{failing:?}");
        assert_eq!(
            hw.exec.calls.last().map(|(c, _)| *c),
            Some(Call::EcPage(base, Page::Free)),
            "{failing:?}: the release is the last call"
        );
        assert!(hw.exec.calls.len() > before);
    }
}

/// SG5-F04: whatever the budget left in the second, the fuse trips between sequences: the Super I/O is never
/// left in configuration mode nor the EC page register selected, and a refused sequence makes no call.
#[test]
fn the_fuse_never_trips_between_a_selection_and_its_release() {
    let mut tripped = 0;
    for left in 0..=160 {
        let mut hw = hardware();
        let now = Instant::now();
        hw.budget.window = Some(now);
        hw.budget.calls = MAX_CALLS_PER_SECOND - left;
        let r = hw.cycle(Bus::Isa, now);
        if let Err(e) = &r {
            assert!(e.fatal, "{left}: {e:?}");
            tripped += 1;
        }
        assert_eq!(hw.exec.entered, 0, "{left}: configuration mode left");
        assert_eq!(
            hw.exec.page_register,
            nct6687::PAGE_FREE,
            "{left}: page register released"
        );
        assert!(hw.budget.calls <= MAX_CALLS_PER_SECOND, "{left}");
    }
    assert!(tripped > 100, "the fuse tripped in most runs: {tripped}");
}

/// Resume detects every device again; a failed audit ends the helper with its reason.
#[test]
fn resume_detects_again_and_a_foreign_module_ends_the_helper() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(2.5, Command::Resume)
        .at(4.5, Command::Stop);
    let mut hw = hardware();
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 0), exit::OK);
    assert_eq!(
        channel.states(),
        [
            (State::Starting, None),
            (State::Starting, None),
            (State::Running, None),
            (State::Starting, None),
            (State::Starting, None),
            (State::Running, None)
        ]
    );
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(30.0, Command::Stop);
    let mut audit = CountAudit {
        audits: 0,
        fail_at: Some(1),
    };
    assert_eq!(
        run(&mut hardware(), &mut audit, &mut channel, &clock, 0),
        exit::FAILED
    );
    assert!(channel.boards(BoardGroup::CpuTemperature).is_empty());
    assert_eq!(
        channel.states().last(),
        Some(&(State::Unavailable, Some(ReasonCode::UnsafeDirectoryAcl)))
    );
}

/// The record numbering continues after the records sent while loading.
#[test]
fn the_numbering_continues_from_the_loading_records() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(0.5, Command::Stop);
    let mut audit = CountAudit::default();
    run(&mut hardware(), &mut audit, &mut channel, &clock, 3);
    assert_eq!(channel.sent[0].1.seq, 3);
}

/// SG5-02 with the real mutex code on test names: another thread holding the Super I/O mutex makes the cycle
/// time out without a call; once released, the bus is read.
#[test]
fn os_a_held_real_mutex_makes_the_cycle_contended() {
    let me = perfy_win::token::process_user_sid().unwrap();
    let sddl = format!("D:(A;;0x1F0001;;;{me})");
    let tag = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let names = Bus::ALL.map(|b| (b, format!("Local\\perfy-test-{tag}-{b:?}")));
    let keep: Vec<_> = names
        .iter()
        .map(|(_, n)| perfy_win::busmutex::BusMutex::create(n, &sddl).unwrap().0)
        .collect();
    let held = Rc::new(Cell::new(None));
    let mut hw = Hardware::new(
        Board::new(Rc::clone(&held)),
        BusLocks::injected(names.clone()),
        Devices::new("AuthenticAMD", (0x1A, 0x44), &nct6687::MSI),
    );
    // The board checks its held-bus cell; the real locks do not set it, so mark every bus as held.
    let (tx, rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let isa = names[0].1.clone();
    let holder = std::thread::spawn(move || {
        let m = perfy_win::busmutex::BusMutex::open(&isa).unwrap().unwrap();
        let w = m.wait(Duration::from_secs(1)).unwrap();
        tx.send(()).unwrap();
        done_rx.recv().unwrap();
        drop(w);
    });
    rx.recv().unwrap();
    let now = Instant::now();
    held.set(Some(Bus::Isa));
    assert!(matches!(hw.cycle(Bus::Isa, now), Ok(Cycle::TimedOut)));
    assert!(hw.exec.calls.is_empty());
    done_tx.send(()).unwrap();
    holder.join().unwrap();
    assert!(matches!(hw.cycle(Bus::Isa, now), Ok(Cycle::Samples(_))));
    held.set(Some(Bus::Pci));
    assert!(matches!(hw.cycle(Bus::Pci, now), Ok(Cycle::Samples(_))));
    drop(keep);
}

/// cpu-support.md §9.2 (track B, done-when): on an AMD CPU the helper's calls and records are unchanged by the
/// IntelMSR work. A 5.5 s run over the simulated board against the golden recorded on the code before CS-B2
/// (`tests/fixtures/pawnio-amd-run.txt`): the count of each call kind, and the SHA-256 of the whole transcript
/// (every call with the mutex held at that time, every record with its virtual time). `PERFY_BLESS=1` rewrites it.
/// Re-recorded at item 309 for the AMD path's own changes: ING-01 (70 EC registers a cycle instead of 82: 36
/// fewer of each EC call kind over the run's three Super I/O reads; the same 17 records), ING-04 (the start's
/// first status names the Super I/O layout: the same calls and records, another transcript hash) and ING-10 (the
/// 34 high bytes read again: 104 EC reads a cycle, 312 over the run, 612 more calls; the same 17 records).
#[test]
fn the_amd_run_matches_the_golden_recorded_before_the_intel_work() {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(5.5, Command::Stop);
    let mut hw = hardware();
    let mut audit = CountAudit::default();
    let code = run(&mut hw, &mut audit, &mut channel, &clock, 0);
    let mut transcript = format!("exit {code}\n");
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for (call, held) in &hw.exec.calls {
        transcript.push_str(&format!("call {call:?} held {held:?}\n"));
        let kind = format!("{call:?}");
        let kind = kind.split(['(', ' ']).next().unwrap_or_default().to_owned();
        *kinds.entry(kind).or_default() += 1;
    }
    for (t, r) in &channel.sent {
        transcript.push_str(&format!("{t:?} {r:?}\n"));
    }
    let mut golden = format!(
        "exit {code}\ncalls {}\nrecords {}\n",
        hw.exec.calls.len(),
        channel.sent.len()
    );
    for (kind, n) in &kinds {
        golden.push_str(&format!("{kind} {n}\n"));
    }
    golden.push_str(&format!(
        "sha256 {}\n",
        perfy_win::sha256::hex(&perfy_win::sha256::sha256(transcript.as_bytes()))
    ));
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("pawnio-amd-run.txt");
    if std::env::var("PERFY_BLESS").as_deref() == Ok("1") {
        std::fs::write(&path, &golden).unwrap();
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(golden, expected);
}

use crate::broker::pawnio_calls::IntelMsr;

/// The simulated board of an Intel PC: the Super I/O and SMBus of [`Board`], and an IntelMSR stand-in that
/// answers each MSR read from `msr` on the "calling thread's" processor (`current`, moved by [`SimplePinning`]).
struct IntelBoard {
    board: Board,
    current: Rc<Cell<Option<perfy_win::affinity::Lp>>>,
    msr: fn(IntelMsr) -> Result<u64, CallError>,
    /// Every MSR read: the MSR, the processor it ran on, the bus mutex held at that time.
    msr_calls: Vec<(IntelMsr, Option<perfy_win::affinity::Lp>, Option<Bus>)>,
    /// No AMDFamily17 or SmbusPIIX4 executor: an SMN or SMBus call is refused as fatal, as `ModuleExec::call` refuses
    /// a call whose module was not loaded.
    without_amd_modules: bool,
}

impl Exec for IntelBoard {
    fn call(&mut self, call: Call) -> Result<[u64; 3], CallError> {
        match call {
            Call::ReadMsr(m) => {
                self.msr_calls
                    .push((m, self.current.get(), self.board.held.get()));
                (self.msr)(m).map(|v| [v, 0, 0])
            }
            other
                if self.without_amd_modules
                    && matches!(other.bus(), Some(Bus::Pci | Bus::Smbus)) =>
            {
                self.board.calls.push((other, self.board.held.get()));
                Err(CallError {
                    code: 0,
                    detail: format!("no executor for {:?}", other.module()),
                    fatal: true,
                })
            }
            other => self.board.call(other),
        }
    }
}

/// Pinning that moves the simulated calling thread.
struct SimplePinning(Rc<Cell<Option<perfy_win::affinity::Lp>>>);

impl crate::broker::intel_msr::Pinning for SimplePinning {
    fn pin(&mut self, lp: perfy_win::affinity::Lp) -> Result<(), String> {
        self.0.set(Some(lp));
        Ok(())
    }
    fn current(&mut self) -> Option<perfy_win::affinity::Lp> {
        self.0.get()
    }
    fn restore(&mut self) -> Result<(), String> {
        self.0.set(None);
        Ok(())
    }
}

/// [`SimplePinning`] whose restores fail at the given restore numbers (from 1), as a `SetThreadGroupAffinity` that
/// the OS refuses: the thread stays on the last processor it was pinned to.
struct FlakyPinning {
    current: Rc<Cell<Option<perfy_win::affinity::Lp>>>,
    restores: u32,
    fail_at: Vec<u32>,
}

impl crate::broker::intel_msr::Pinning for FlakyPinning {
    fn pin(&mut self, lp: perfy_win::affinity::Lp) -> Result<(), String> {
        self.current.set(Some(lp));
        Ok(())
    }
    fn current(&mut self) -> Option<perfy_win::affinity::Lp> {
        self.current.get()
    }
    fn restore(&mut self) -> Result<(), String> {
        self.restores += 1;
        if self.fail_at.contains(&self.restores) {
            return Err("SetThreadGroupAffinity failed: simulated refusal".to_owned());
        }
        self.current.set(None);
        Ok(())
    }
}

/// The Intel hardware of [`intel_hardware`] with an idle module, whose affinity restores fail at `fail_at`.
fn intel_hardware_failing_restores(fail_at: Vec<u32>) -> Hardware<IntelBoard, FakeLocks> {
    let mut hw = intel_hardware(idle_msr);
    let current = Rc::clone(&hw.exec.current);
    hw.intel.as_mut().unwrap().pinning = Box::new(FlakyPinning {
        current,
        restores: 0,
        fail_at,
    });
    hw
}

/// Idle register values of a Raptor Lake part (cpu-support.md §8.2 `idle`).
fn idle_msr(m: IntelMsr) -> Result<u64, CallError> {
    Ok(match m {
        IntelMsr::TemperatureTarget => 0x0064_0000,
        IntelMsr::RaplPowerUnit => 0x000A_0E03,
        IntelMsr::PkgPowerLimit => 0x00DC_87E8_00DC_83E8,
        IntelMsr::PackageThermStatus | IntelMsr::ThermStatus => 0x883C_0000,
        IntelMsr::PerfLimitReasons => 0,
        IntelMsr::PerfStatus => 0x2400 << 32,
    })
}

/// A module that refuses every MSR read.
fn refusing_msr(m: IntelMsr) -> Result<u64, CallError> {
    Err(CallError {
        code: 0x8007_001F,
        detail: format!("{m:?}: simulated general-protection fault"),
        fatal: false,
    })
}

/// Values that are no register's (DEC-125: decoded as read, never a panic).
fn garbage_msr(m: IntelMsr) -> Result<u64, CallError> {
    Ok(0xDEAD_BEEF_F00D_CAFE_u64.rotate_left(m.address()))
}

/// A module on a model without 0x64F: that read fails, the other six answer as [`idle_msr`].
fn no_64f(m: IntelMsr) -> Result<u64, CallError> {
    match m {
        IntelMsr::PerfLimitReasons => refusing_msr(m),
        other => idle_msr(other),
    }
}

/// An Intel PC with the Super I/O and two DIMMs of [`Board`] and two cores, with its IntelMSR lane (the module
/// loaded, as it will be once pinned).
fn intel_hardware(msr: fn(IntelMsr) -> Result<u64, CallError>) -> Hardware<IntelBoard, FakeLocks> {
    use crate::broker::intel_msr::{IntelConfig, IntelLane, ThermalFeatures};
    use perfy_win::affinity::Lp;
    let held = Rc::new(Cell::new(None));
    let current = Rc::new(Cell::new(None));
    let lane = IntelLane::new(
        Box::new(SimplePinning(Rc::clone(&current))),
        IntelConfig {
            family: 6,
            model: 0xB7,
            features: ThermalFeatures::from_eax(0x51),
            cores: vec![
                Lp {
                    group: 0,
                    number: 0,
                },
                Lp {
                    group: 0,
                    number: 2,
                },
            ],
        },
        true,
    );
    Hardware::new(
        IntelBoard {
            board: Board::new(Rc::clone(&held)),
            current,
            msr,
            msr_calls: Vec::new(),
            without_amd_modules: false,
        },
        FakeLocks::new(held),
        Devices::new("GenuineIntel", (6, 0xB7), &nct6687::MSI),
    )
    .with_intel(lane)
}

fn run_intel(hw: &mut Hardware<IntelBoard, FakeLocks>, stop_at: f64) -> (u8, FakeChannelLog) {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(stop_at, Command::Stop);
    let mut audit = CountAudit::default();
    let code = run(hw, &mut audit, &mut channel, &clock, 0);
    let log = FakeChannelLog {
        states: channel.states(),
        devices: channel.devices(),
        boards: BoardGroup::ALL
            .into_iter()
            .map(|g| (g, channel.boards(g)))
            .collect(),
    };
    (code, log)
}

/// What a run sent, kept after the channel is gone.
struct FakeChannelLog {
    states: Vec<(State, Option<ReasonCode>)>,
    devices: String,
    boards: Vec<(BoardGroup, Vec<(Duration, BoardSample)>)>,
}

impl FakeChannelLog {
    fn of(&self, g: BoardGroup) -> &[(Duration, BoardSample)] {
        self.boards
            .iter()
            .find(|(x, _)| *x == g)
            .map(|(_, v)| v.as_slice())
            .unwrap_or_default()
    }
}

/// cpu-support.md §4.2 and §4.5: on an Intel CPU the CPU bus reads no SMN register and the SMBus no DIMM
/// (AMDFamily17 and SmbusPIIX4 are AMD-only, N3B-F03), the IntelMSR lane sends the package, core temperature and
/// core voltage groups every second without any bus mutex, each core read on its own processor, and the Super I/O
/// keeps its period.
#[test]
fn an_intel_cpu_gets_the_msr_lane_and_no_smn_read() {
    let mut hw = intel_hardware(idle_msr);
    let (code, log) = run_intel(&mut hw, 4.5);
    assert_eq!(code, exit::OK);
    assert_eq!(log.devices, "devices io=D592@0A20 ccd=none dimm=none msr=2");
    assert!(
        !hw.exec
            .board
            .calls
            .iter()
            .any(|(c, _)| matches!(c, Call::ReadSmn(_)))
    );
    let package = log.of(BoardGroup::IntelPackage);
    assert_eq!(package.len(), 4, "every second from 1 s");
    let p = &package[0].1;
    assert_eq!(
        (p.get(0), p.get(1), p.get(2), p.get(3), p.get(4), p.get(5)),
        (
            Some(40.0),
            Some(100.0),
            Some(0.0),
            Some(125.0),
            Some(253.0),
            Some(28.0)
        )
    );
    let temps = &log.of(BoardGroup::IntelCoreTemperature)[0].1;
    assert_eq!(
        (temps.get(0), temps.get(1), temps.get(2)),
        (Some(40.0), Some(40.0), None)
    );
    assert_eq!(
        log.of(BoardGroup::IntelCoreVoltage)[0].1.get(1),
        Some(1.125)
    );
    assert!(
        hw.exec.msr_calls.iter().all(|(_, _, held)| held.is_none()),
        "no bus mutex"
    );
    for (m, lp, _) in &hw.exec.msr_calls {
        if matches!(m, IntelMsr::ThermStatus | IntelMsr::PerfStatus) {
            assert!(
                lp.is_some_and(|lp| [0, 2].contains(&lp.number)),
                "{m:?} on {lp:?}"
            );
        }
    }
    assert_eq!(log.of(BoardGroup::SuperIoTemperature).len(), 2);
    assert!(
        log.of(BoardGroup::DimmTemperature).is_empty(),
        "no SMBus on Intel"
    );
    assert!(
        !hw.exec
            .board
            .calls
            .iter()
            .any(|(c, _)| c.bus() == Some(Bus::Smbus))
    );
    assert!(log.of(BoardGroup::CpuTemperature).is_empty());
    assert_eq!(log.states.last(), Some(&(State::Running, None)));
}

/// Fault battery (testing.md §18, AGENTS.md §15): an IntelMSR module that refuses every read, or returns garbage,
/// leaves the Super I/O cycles working (the only bus an Intel board has, N3B-F03) and the helper Running; the
/// refusing module is read at most
/// `FAIL_LIMIT` times per MSR and core (the start's first cycle included), then held back, the devices line's mask
/// names every MSR as failed (`!7F`, N3F-F01), and every Intel value it sends is absent (N3B-F06).
#[test]
fn a_failing_or_garbage_msr_module_leaves_the_other_buses_working() {
    for (msr, refusing) in [
        (refusing_msr as fn(IntelMsr) -> Result<u64, CallError>, true),
        (garbage_msr, false),
    ] {
        let mut hw = intel_hardware(msr);
        let (code, log) = run_intel(&mut hw, 10.5);
        assert_eq!(code, exit::OK);
        assert_eq!(
            log.devices,
            if refusing {
                "devices io=D592@0A20 ccd=none dimm=none msr=2!7F"
            } else {
                "devices io=D592@0A20 ccd=none dimm=none msr=2"
            }
        );
        assert!(
            log.states.iter().all(|(s, _)| *s != State::Unavailable),
            "{:?}",
            log.states
        );
        assert_eq!(log.of(BoardGroup::SuperIoTemperature).len(), 5);
        assert!(log.of(BoardGroup::DimmTemperature).is_empty());
        assert_eq!(log.of(BoardGroup::IntelPackage).len(), 10);
        for (_, b) in log.of(BoardGroup::IntelPackage) {
            assert!(b.values.iter().flatten().all(|v| v.is_finite()));
            if refusing {
                assert!(b.values.iter().all(Option::is_none), "{b:?}");
            }
        }
        if refusing {
            let mut reads: std::collections::BTreeMap<_, u8> = std::collections::BTreeMap::new();
            for (m, lp, _) in &hw.exec.msr_calls {
                *reads.entry((*m, *lp)).or_default() += 1;
            }
            assert!(
                reads
                    .values()
                    .all(|n| *n <= crate::broker::intel_msr::FAIL_LIMIT),
                "{reads:?}"
            );
            assert_eq!(
                reads.get(&(IntelMsr::PerfLimitReasons, None)),
                Some(&crate::broker::intel_msr::FAIL_LIMIT),
                "{reads:?}"
            );
        }
    }
}

/// Item 472 on an Intel PC, whose only bus is the Super I/O: with the IntelMSR lane, a Super I/O that fails at the
/// start leaves the lane to read, so the start goes on (`io=?`), the lane's groups come every second and the Super I/O
/// is held at its fourth cycle (8 s); without the lane nothing else is left to read, and the start fails as before
/// (Unavailable with `NotSupported`, exit FAILED, no sample). Failed before: both starts failed.
#[test]
fn a_super_io_that_fails_at_the_start_leaves_the_intel_lane_reading() {
    let mut hw = intel_hardware(idle_msr);
    hw.exec.board.fail_buses = vec![(Bus::Isa, Duration::ZERO, Duration::MAX)];
    let (code, log) = run_intel(&mut hw, 10.5);
    assert_eq!(code, exit::OK);
    assert_eq!(log.devices, "devices io=? ccd=none dimm=none msr=2");
    assert_eq!(log.of(BoardGroup::IntelPackage).len(), 10);
    let superio = log.of(BoardGroup::SuperIoTemperature);
    assert!(
        superio.len() == 2 && superio.iter().all(|(_, s)| refused(s)),
        "held at 8 s, its groups without values at 8 and 10 s: {superio:?}"
    );
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(10.5, Command::Stop);
    let held = Rc::new(Cell::new(None));
    let mut hw = Hardware::new(
        Board::new(Rc::clone(&held)),
        FakeLocks::new(held),
        Devices::new("GenuineIntel", (6, 0xB7), &nct6687::MSI),
    );
    hw.exec.fail_buses = vec![(Bus::Isa, Duration::ZERO, Duration::MAX)];
    let mut audit = CountAudit::default();
    assert_eq!(
        run(&mut hw, &mut audit, &mut channel, &clock, 0),
        exit::FAILED
    );
    assert_eq!(
        channel.states(),
        [
            (State::Starting, None),
            (State::Unavailable, Some(ReasonCode::NotSupported))
        ]
    );
    assert!(
        !channel
            .sent
            .iter()
            .any(|(_, r)| matches!(r.body, Body::Board(_)))
    );
}

/// A module without one MSR (a model lacking 0x64F): the devices line names it in its mask (`!40`, bit 6, N3F-F01),
/// the other MSRs keep their values every second and the helper stays Running (N3B-F06).
#[test]
fn a_model_without_one_msr_names_it_on_the_devices_line() {
    let mut hw = intel_hardware(no_64f);
    let (code, log) = run_intel(&mut hw, 4.5);
    assert_eq!(code, exit::OK);
    assert_eq!(
        log.devices,
        "devices io=D592@0A20 ccd=none dimm=none msr=2!40"
    );
    let package = log.of(BoardGroup::IntelPackage);
    assert_eq!(package.len(), 4);
    assert!(
        package
            .iter()
            .all(|(_, p)| p.get(0) == Some(40.0) && p.get(2) == Some(0.0))
    );
    assert_eq!(log.states.last(), Some(&(State::Running, None)));
}

/// N3B-F04 (BC-2652), fault battery: an Intel model outside the list whose CPUID leaf 6 reports no thermal sensor
/// has no MSR to read: the lane is absent (`msr=none`), makes no MSR call and sends no Intel group, and the Super I/O
/// keeps its period with the helper Running.
#[test]
fn an_unlisted_model_without_a_thermal_sensor_makes_no_msr_call() {
    let mut hw = intel_hardware(idle_msr);
    let lane = hw.intel.as_mut().unwrap();
    lane.config.model = 0xAA;
    lane.config.features = crate::broker::intel_msr::ThermalFeatures::default();
    let (code, log) = run_intel(&mut hw, 4.5);
    assert_eq!(code, exit::OK);
    assert_eq!(
        log.devices,
        "devices io=D592@0A20 ccd=none dimm=none msr=none"
    );
    assert!(hw.exec.msr_calls.is_empty(), "{:?}", hw.exec.msr_calls);
    for g in [
        BoardGroup::IntelPackage,
        BoardGroup::IntelCoreTemperature,
        BoardGroup::IntelCoreVoltage,
    ] {
        assert!(log.of(g).is_empty(), "{g:?}");
    }
    assert_eq!(log.of(BoardGroup::SuperIoTemperature).len(), 2);
    assert_eq!(log.states.last(), Some(&(State::Running, None)));
}

/// N3F-F04, N3B-F02 (BC-2651), fault battery: an affinity restore that fails in the start's IntelMSR cycle is named
/// by bit 7 of the devices line's mask; nothing is sent as Unavailable, the helper reports Running, and the
/// package group comes every second.
#[test]
fn a_failed_affinity_restore_at_the_start_is_named_on_the_devices_line() {
    let mut hw = intel_hardware_failing_restores(vec![1]);
    let (code, log) = run_intel(&mut hw, 4.5);
    assert_eq!(code, exit::OK);
    assert_eq!(
        log.devices,
        "devices io=D592@0A20 ccd=none dimm=none msr=2!80"
    );
    assert!(
        log.states.iter().all(|(s, _)| *s != State::Unavailable),
        "{:?}",
        log.states
    );
    assert_eq!(log.states.last(), Some(&(State::Running, None)));
    assert_eq!(
        log.of(BoardGroup::IntelPackage).len(),
        4,
        "every second from 1 s"
    );
}

/// N3B-F02 (BC-2651), fault battery: an affinity restore that fails in a loop cycle (the second, at 2 s) keeps that
/// cycle's samples, each verified on its processor, sends no Unavailable status for the helper (the collector would
/// clear every board group) and leaves the Super I/O and IntelMSR cycles at their periods.
#[test]
fn a_failed_affinity_restore_in_the_loop_leaves_every_source_running() {
    let mut hw = intel_hardware_failing_restores(vec![3]);
    let (code, log) = run_intel(&mut hw, 10.5);
    assert_eq!(code, exit::OK);
    assert!(
        log.states.iter().all(|(s, _)| *s != State::Unavailable),
        "{:?}",
        log.states
    );
    assert_eq!(
        log.of(BoardGroup::IntelPackage).len(),
        10,
        "every second from 1 s"
    );
    let temps = log.of(BoardGroup::IntelCoreTemperature);
    assert!(
        temps
            .iter()
            .all(|(_, t)| t.get(0) == Some(40.0) && t.get(1) == Some(40.0)),
        "{temps:?}"
    );
    assert_eq!(log.of(BoardGroup::SuperIoTemperature).len(), 5);
}

/// N3F-F01: the longest Intel devices line, every MSR failing and an affinity restore failed (every bit of the mask)
/// on a CPU with 24 cores read and 999 beyond the record, keeps its whole mask within a status detail
/// (`DETAIL_LEN`). Every part but the lane's has a fixed width
/// on an Intel board: the CPU bus has no device there, and `dimm` lists no address (SmbusPIIX4 detects only the AMD
/// FCH controller, `smbus_ready`).
#[test]
fn the_longest_intel_devices_line_fits_a_status_detail() {
    use crate::broker::intel_msr::{Failing, IntelConfig, IntelLane, ThermalFeatures};
    use perfy_win::affinity::Lp;
    let cores = (0..1023u16)
        .map(|n| Lp {
            group: n / 64,
            number: u8::try_from(n % 64).unwrap(),
        })
        .collect();
    let mut lane = IntelLane::new(
        Box::new(SimplePinning(Rc::new(Cell::new(None)))),
        IntelConfig {
            family: 6,
            model: 0xB7,
            features: ThermalFeatures::from_eax(0x51),
            cores,
        },
        true,
    );
    lane.detect();
    let Device::Present(cpu) = &mut lane.device else {
        panic!("no lane device");
    };
    for m in IntelMsr::ALL {
        let failing = Failing {
            failures: 1,
            holds: 0,
            until: None,
            error: "refused".to_owned(),
        };
        cpu.failing.insert((m, Some(0)), failing);
    }
    cpu.restore_failures = 1;
    let held = Rc::new(Cell::new(None));
    let mut devices = Devices::new("GenuineIntel", (6, 0xB7), &nct6687::MSI);
    devices.superio = Device::Present(SuperIo {
        slot: Slot::First,
        base: MonitorBase::new(0x0A20).unwrap(),
        chip: 0xD592,
    });
    devices.cpu = Device::Absent("CPU vendor GenuineIntel".to_owned());
    devices.dimms = Device::Absent("SMBus controller 0x8086 at 0xefa0".to_owned());
    let hw =
        Hardware::new(Board::new(Rc::clone(&held)), FakeLocks::new(held), devices).with_intel(lane);
    let line = hw.evidence();
    assert_eq!(
        line,
        "devices io=D592@0A20 ccd=none dimm=none msr=24+999!FF"
    );
    assert!(
        line.len() <= perfy_wire::broker::DETAIL_LEN,
        "{}",
        line.len()
    );
    assert_eq!(Status::new(State::Starting, None, 0, &line).detail, line);
}

/// The statuses of a run with a `Resume` at 2.5 s and a `Stop` at 4.5 s, with their virtual times.
fn start_statuses<E: Exec>(hw: &mut Hardware<E, FakeLocks>) -> Vec<(Duration, Status)> {
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(2.5, Command::Resume)
        .at(4.5, Command::Stop);
    let mut audit = CountAudit::default();
    assert_eq!(run(hw, &mut audit, &mut channel, &clock, 1), exit::OK);
    channel
        .sent
        .into_iter()
        .filter_map(|(t, r)| match r.body {
            Body::Status(s) => Some((t, s)),
            _ => None,
        })
        .collect()
}

/// N3F-F01 (BC-2650): the supervisor charges every status of a helper run to `StatusBucket` (a burst of
/// `StatusBucket::BURST`), and a status beyond it ends the run as a flood. The first start sends load's status
/// ("PawnIOLib loaded and audited") and then the start's statuses up to `Running`, back to back; a `Resume`'s
/// start may follow a failed or recovered cycle's status in the same second. Both fit the burst on the AMD board
/// and on the Intel board with an idle module, a module without 0x64F and a module that refuses every MSR.
#[test]
fn the_start_fits_the_supervisors_status_burst() {
    use crate::broker::supervisor::StatusBucket;
    let burst = usize::try_from(StatusBucket::BURST).unwrap();
    let check = |name: &str, statuses: &[(Duration, Status)]| {
        let running = |from: usize| {
            statuses
                .iter()
                .skip(from)
                .position(|(_, s)| s.state == State::Running)
                .map(|i| from + i)
        };
        let details: Vec<&str> = statuses.iter().map(|(_, s)| s.detail.as_str()).collect();
        // Load's status, then the start's statuses up to and including Running.
        let first = running(0).unwrap_or_else(|| panic!("{name}: no Running in {details:?}"));
        let start = 1 + first + 1;
        assert!(
            start <= burst,
            "{name}: {start} statuses at the first start: {details:?}"
        );
        let t0 = Instant::now();
        let mut bucket = StatusBucket::new(t0);
        assert!(
            (0..start).all(|_| bucket.take(t0)),
            "{name}: the first start at one instant: {details:?}"
        );
        // A Resume's start, after at most one status of a cycle in the preceding second.
        let resumed = statuses
            .iter()
            .position(|(t, _)| *t >= Duration::from_millis(2500))
            .unwrap_or_else(|| panic!("{name}: nothing after the Resume: {details:?}"));
        let again =
            running(resumed).unwrap_or_else(|| panic!("{name}: no Running after the Resume"));
        let resume = 1 + (again - resumed) + 1;
        assert!(
            resume <= burst,
            "{name}: {resume} statuses at the Resume: {details:?}"
        );
    };
    check("AMD", &start_statuses(&mut hardware()));
    // Item 472: a Super I/O that fails at the start and at the Resume (and at the cycle before it) adds no status to
    // either.
    let mut failing = hardware();
    failing.exec.fail_buses = vec![(Bus::Isa, Duration::ZERO, Duration::MAX)];
    check("AMD, Super I/O failing", &start_statuses(&mut failing));
    let mut failing = intel_hardware(idle_msr);
    failing.exec.board.fail_buses = vec![(Bus::Isa, Duration::ZERO, Duration::MAX)];
    check("Intel, Super I/O failing", &start_statuses(&mut failing));
    for (name, msr) in [
        (
            "Intel, idle",
            idle_msr as fn(IntelMsr) -> Result<u64, CallError>,
        ),
        ("Intel without 0x64F", no_64f),
        ("Intel, every MSR refused", refusing_msr),
    ] {
        check(name, &start_statuses(&mut intel_hardware(msr)));
    }
}

/// N4-BRK-03 (BC-2650), the review's timeline: two loop statuses late in a budget second (a failed Super I/O cycle
/// at 0.85 s and a recovery at 0.90 s, in a budget second opened at 0 s by another bus's cycle) and the `Resume`
/// handled at 0.95 s. Every status, replayed with its virtual time into the supervisor's `StatusBucket`, is admitted,
/// because the start's first status waits [`RESUME_QUIET`] after the loop's last. Before the fix, "detecting the
/// devices" came at 0.95 s and `Running` at 1.00 s with 0.15 s of credit, which the supervisor ends as a status flood.
#[test]
fn a_resume_after_two_late_loop_statuses_fits_the_status_burst() {
    use crate::broker::supervisor::StatusBucket;
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock);
    let mut hw = hardware();
    let mut audit = CountAudit::default();
    {
        let mut out = Out::new(&mut channel, &clock, 0);
        assert!(hw.budget.reserve(clock.now(), 100));
        clock.sleep(Duration::from_millis(850));
        out.status(
            State::Unavailable,
            Some(ReasonCode::Transient),
            0,
            "the Super I/O monitor registers all read 0xFF (no answer)",
        )
        .unwrap();
        clock.sleep(Duration::from_millis(50));
        out.status(State::Running, None, 0, "").unwrap();
        clock.sleep(Duration::from_millis(50));
        assert_eq!(start(&mut hw, &mut audit, &mut out), Ok(Ok(())));
    }
    let statuses: Vec<(Duration, String)> = channel
        .sent
        .iter()
        .filter_map(|(t, r)| match &r.body {
            Body::Status(s) => Some((*t, s.detail.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(statuses.len(), 5, "{statuses:?}");
    let mut bucket = StatusBucket::new(clock.start);
    let refused: Vec<&(Duration, String)> = statuses
        .iter()
        .filter(|(t, _)| !bucket.take(clock.start + *t))
        .collect();
    assert!(refused.is_empty(), "refused {refused:?} of {statuses:?}");
}

/// Not a test on its own: the helper process of
/// `broker::supervisor::pawnio_tests::the_intel_helper_start_fits_the_status_burst` (N3F-F01). As `main` does, it
/// sends load's status first, then runs the real loop over the simulated Intel board whose module lacks 0x64F,
/// through the real child channel, on the system clock.
#[test]
#[ignore = "helper process of the PawnIO supervisor tests"]
fn fake_intel_pawnio_helper() {
    let mut channel = PipeChannel(perfy_win::helper::ChildChannel::from_environment().unwrap());
    let clock = SystemClock;
    let mut out = Out::new(&mut channel, &clock, 0);
    out.status(
        State::Starting,
        None,
        0,
        "PawnIOLib loaded and audited (24 modules)",
    )
    .unwrap();
    let seq = out.seq;
    let mut audit = CountAudit::default();
    run(
        &mut intel_hardware(no_64f),
        &mut audit,
        &mut channel,
        &clock,
        seq,
    );
}

/// Not a test on its own: the helper process of the PawnIO supervisor tests of R476-A1. As `main` does, it sends
/// load's status, runs the real loop through the real child channel on the system clock and exits with the loop's
/// code, over the simulated board `PERFY_T_PAWNIO` names: `nothing` (an Intel PC whose board has another Super I/O
/// chip: nothing to read) or `dimms-only` (an AMD board without an NCT6687 and with an implausible Tctl, whose only
/// reading is the DIMMs).
#[test]
#[ignore = "helper process of the PawnIO supervisor tests"]
fn fake_board_pawnio_helper() {
    let mut hw = match std::env::var("PERFY_T_PAWNIO").unwrap().as_str() {
        "nothing" => {
            let held = Rc::new(Cell::new(None));
            let mut hw = Hardware::new(
                Board::new(Rc::clone(&held)),
                FakeLocks::new(held),
                Devices::new("GenuineIntel", (6, 0xB7), &nct6687::MSI),
            );
            hw.exec.chip_word = 0xD802;
            hw
        }
        "dimms-only" => {
            let mut hw = hardware();
            hw.exec.no_chip = true;
            hw.exec.smn.insert(zen_thermal::TCTL_REGISTER, 0xFFE0_0000);
            hw
        }
        other => panic!("unknown board {other}"),
    };
    let mut channel = PipeChannel(perfy_win::helper::ChildChannel::from_environment().unwrap());
    let clock = SystemClock;
    let mut out = Out::new(&mut channel, &clock, 0);
    out.status(
        State::Starting,
        None,
        0,
        "PawnIOLib loaded and audited (24 modules)",
    )
    .unwrap();
    let seq = out.seq;
    let mut audit = CountAudit::default();
    let code = run(&mut hw, &mut audit, &mut channel, &clock, seq);
    std::process::exit(i32::from(code));
}

/// §8.2: on this machine (an AMD CPU) there is no IntelMSR lane and the IntelMSR module is never among the modules
/// read and loaded; on an Intel CPU the lane exists and, without a pin, is absent (`msr=none`), and only LpcIO is
/// loaded (N3B-F03: SmbusPIIX4 is the AMD FCH's module). Uses this machine's real CPU identity.
#[test]
fn os_the_real_cpu_identity_chooses_the_lane_and_the_modules() {
    let cpu = perfy_win::cpu::identity();
    let lane = intel_lane(&cpu, false);
    let modules = modules_for(&cpu.vendor, cpu.family);
    assert!(!modules.contains(&Module::IntelMsr));
    match cpu.vendor.as_str() {
        "AuthenticAMD" => {
            assert!(lane.is_none());
            let expected: &[Module] = if (0x17..=0x1A).contains(&cpu.family) {
                &[Module::LpcIo, Module::AmdFamily17, Module::SmbusPiix4]
            } else {
                &[Module::LpcIo, Module::SmbusPiix4]
            };
            assert_eq!(modules, expected, "family {:#x}", cpu.family);
        }
        "GenuineIntel" => {
            let mut lane = lane.unwrap();
            lane.detect();
            assert_eq!(lane.evidence(), " msr=none");
            assert_eq!(modules, [Module::LpcIo]);
        }
        other => assert!(lane.is_none(), "{other}"),
    }
    assert_eq!(modules_for("GenuineIntel", 0x06), [Module::LpcIo]);
    assert_eq!(modules_for("HygonGenuine", 0x18), [Module::LpcIo]);
    assert_eq!(
        modules_for("AuthenticAMD", 0x1A),
        [Module::LpcIo, Module::AmdFamily17, Module::SmbusPiix4]
    );
}

/// The modules [`modules_to_load`] chooses for a CPU of `vendor` and `family`.
fn modules_for(vendor: &str, family: u32) -> Vec<Module> {
    modules_to_load(&Devices::new(vendor, (family, 0x01), &nct6687::MSI))
        .iter()
        .map(|p| p.module)
        .collect()
}

/// N4-BRK-02 (BC-2653): AMDFamily17 is loaded only where the helper reads SMN, on `AuthenticAMD` families 17h-1Ah,
/// and for any vendor and family the modules loaded are exactly those of the buses the helper uses
/// (`Devices::served`): no module is loaded for a bus that is never read, and no bus that is read lacks its module.
#[test]
fn amd_family17_loads_only_where_the_helper_reads_smn() {
    for family in [0x15, 0x16, 0x1B] {
        assert_eq!(
            modules_for("AuthenticAMD", family),
            [Module::LpcIo, Module::SmbusPiix4],
            "family {family:#x}"
        );
    }
    for family in 0x17..=0x1A {
        assert_eq!(
            modules_for("AuthenticAMD", family),
            [Module::LpcIo, Module::AmdFamily17, Module::SmbusPiix4],
            "family {family:#x}"
        );
    }
    for vendor in ["AuthenticAMD", "GenuineIntel", "HygonGenuine", ""] {
        for family in [0x06, 0x0F, 0x10, 0x15, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0xFF] {
            let devices = Devices::new(vendor, (family, 0x01), &nct6687::MSI);
            let loaded: Vec<Bus> = modules_to_load(&devices)
                .iter()
                .filter_map(|p| p.module.bus())
                .collect();
            let served: Vec<Bus> = Bus::ALL
                .into_iter()
                .filter(|b| devices.served(*b).is_ok())
                .collect();
            assert_eq!(loaded, served, "{vendor:?} family {family:#x}");
        }
    }
}

/// The CPU bus of a Hygon (family 18h) or Intel CPU makes no SMN call and waits for no mutex: AMDFamily17 serves
/// `AuthenticAMD` only (N3B-F03).
#[test]
fn the_cpu_bus_reads_smn_on_amd_only() {
    for vendor in ["HygonGenuine", "GenuineIntel"] {
        let held = Rc::new(Cell::new(None));
        let mut hw = Hardware::new(
            Board::new(Rc::clone(&held)),
            FakeLocks::new(held),
            Devices::new(vendor, (0x18, 0x01), &nct6687::MSI),
        );
        let now = Instant::now();
        assert!(matches!(hw.cycle(Bus::Pci, now), Ok(Cycle::Nothing)));
        assert!(matches!(&hw.devices.cpu, Device::Absent(why) if why.contains("vendor")));
        assert!(hw.exec.calls.is_empty(), "{vendor}");
        assert!(hw.locks.waits.is_empty(), "{vendor}: {:?}", hw.locks.waits);
    }
}

/// N3B-F03 (BC-2653): Hygon gets neither the CPU nor the SMBus bus (no wait, no call, both devices absent with the
/// vendor); an AMD CPU of family 15h, outside 17h-1Ah, gets no CPU-bus wait and keeps its SMBus.
#[test]
fn buses_whose_module_does_not_serve_the_cpu_are_never_waited_for() {
    let run = |vendor: &str, family: u32| {
        let held = Rc::new(Cell::new(None));
        let mut hw = Hardware::new(
            Board::new(Rc::clone(&held)),
            FakeLocks::new(held),
            Devices::new(vendor, (family, 0x01), &nct6687::MSI),
        );
        let now = Instant::now();
        for bus in Bus::ALL {
            assert!(hw.cycle(bus, now).is_ok(), "{vendor} {bus:?}");
        }
        (hw.locks.waits.clone(), hw.devices.evidence(), hw.devices)
    };
    let (waits, evidence, devices) = run("HygonGenuine", 0x18);
    assert_eq!(waits, [Bus::Isa], "{evidence}");
    assert_eq!(evidence, "devices io=D592@0A20 ccd=none dimm=none");
    assert!(matches!(&devices.dimms, Device::Absent(why) if why == "CPU vendor HygonGenuine"));
    let (waits, evidence, devices) = run("AuthenticAMD", 0x15);
    assert_eq!(waits, [Bus::Isa, Bus::Smbus], "{evidence}");
    assert_eq!(evidence, "devices io=D592@0A20 ccd=none dimm=51,53");
    assert!(matches!(&devices.cpu, Device::Absent(why) if why == "CPU family 0x15"));
}

/// N3B-F03 (BC-2653): an Intel run waits for the Super I/O mutex only; the PCI and SMBus mutexes, whose modules
/// (AMDFamily17, SmbusPIIX4) do not serve the CPU, are never waited for, and the devices line names both absent.
#[test]
fn an_intel_run_waits_for_no_pci_or_smbus_mutex() {
    let mut hw = intel_hardware(idle_msr);
    let (code, log) = run_intel(&mut hw, 10.5);
    assert_eq!(code, exit::OK);
    assert!(
        hw.locks.waits.iter().all(|b| *b == Bus::Isa),
        "{:?}",
        hw.locks.waits
    );
    assert_eq!(
        hw.locks.waits.len(),
        6,
        "the detection and 5 Super I/O cycles"
    );
    assert_eq!(log.devices, "devices io=D592@0A20 ccd=none dimm=none msr=2");
}

/// N3B-F03 (BC-2653), fault battery: on an Intel board the helper loads neither AMDFamily17 nor SmbusPIIX4, and the
/// production executor refuses a call of a module it did not load as fatal (`ModuleExec::call`: no executor). With
/// an executor that does that, the helper reports Running and exits OK at the Stop, and the Super I/O and the
/// IntelMSR lane keep their periods: no SMN or SMBus call is ever made.
#[test]
fn an_intel_board_without_the_amd_modules_never_calls_them() {
    let mut hw = intel_hardware(idle_msr);
    hw.exec.without_amd_modules = true;
    let (code, log) = run_intel(&mut hw, 10.5);
    assert_eq!(code, exit::OK);
    assert!(
        log.states.iter().all(|(s, _)| *s != State::Unavailable),
        "{:?}",
        log.states
    );
    assert_eq!(log.states.last(), Some(&(State::Running, None)));
    assert_eq!(log.of(BoardGroup::SuperIoTemperature).len(), 5);
    assert_eq!(log.of(BoardGroup::IntelPackage).len(), 10);
    assert!(
        hw.exec
            .board
            .calls
            .iter()
            .all(|(c, _)| c.bus() == Some(Bus::Isa)),
        "an SMN or SMBus call was made"
    );
}

/// cpu-support.md §3.2 (CS-B5): the Zen 2 to Zen 4 CCD layouts are known but unchecked, so a Zen 4 desktop CPU
/// reads Tctl only. The test-only flag runs the same code path on them: Zen 4 reads its CCDs at the allow-listed
/// offset 0x308, and Zen 3 (offset 0x154) still reads none, because the allow-list refuses that offset until a
/// tester report (T8) checks it.
#[test]
fn unchecked_ccd_layouts_are_not_read() {
    let cycle = |cpu_id: (u32, u32), unchecked: bool| {
        let held = Rc::new(Cell::new(None));
        let mut devices = Devices::new("AuthenticAMD", cpu_id, &nct6687::MSI);
        devices.unchecked_ccd_layouts = unchecked;
        let mut hw = Hardware::new(Board::new(Rc::clone(&held)), FakeLocks::new(held), devices);
        let sampled = matches!(hw.cycle(Bus::Pci, Instant::now()), Ok(Cycle::Samples(_)));
        let smn: Vec<u32> = hw
            .exec
            .calls
            .iter()
            .filter_map(|(c, _)| match c {
                Call::ReadSmn(r) => Some(r.address()),
                _ => None,
            })
            .collect();
        (sampled, hw.devices.evidence(), smn)
    };
    let tctl_only = |smn: &[u32]| smn.iter().all(|a| *a == zen_thermal::TCTL_REGISTER);
    // Item 342: the devices line says the layout is unchecked, so that a staged check tells it from a CCD read
    // that failed (ccd=0, below).
    let (sampled, evidence, smn) = cycle((0x19, 0x61), false);
    assert!(
        sampled && evidence.contains("ccd=unchecked ") && tctl_only(&smn),
        "{evidence} {smn:x?}"
    );
    let (sampled, evidence, smn) = cycle((0x19, 0x61), true);
    assert!(sampled && evidence.contains("ccd=2"), "{evidence}");
    assert!(
        smn.contains(&0x0005_9B08) && smn.contains(&0x0005_9B0C),
        "{smn:x?}"
    );
    let (sampled, evidence, smn) = cycle((0x19, 0x21), true);
    assert!(
        sampled && evidence.contains("ccd=0") && tctl_only(&smn),
        "{evidence} {smn:x?}"
    );
    let (_, evidence, _) = cycle((0x1A, 0x44), false);
    assert!(
        evidence.contains("ccd=2"),
        "Zen 5 desktop stays read: {evidence}"
    );
}

#[test]
fn helper_arguments_name_two_plain_local_folders() {
    let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let ok = parse_args(&args(&[
        "pawnio",
        "--modules-dir",
        r"C:\Program Files\Perfy\pawnio",
        "--pawnio-dir",
        r"C:\Program Files\PawnIO",
    ]))
    .unwrap();
    assert_eq!(ok.0, r"C:\Program Files\PawnIO");
    assert_eq!(ok.1, r"C:\Program Files\Perfy\pawnio");
    for bad in [
        args(&["pawnio"]),
        args(&["rmsdk", "--modules-dir", r"C:\M", "--pawnio-dir", r"C:\P"]),
        args(&[
            "pawnio",
            "--modules-dir",
            r"C:\M",
            "--pawnio-dir",
            r"\\server\share",
        ]),
        args(&[
            "pawnio",
            "--modules-dir",
            r"C:\M\..\x",
            "--pawnio-dir",
            r"C:\P",
        ]),
        args(&["pawnio", "--pawnio-dir", r"C:\P", "--modules-dir", r"C:\M"]),
    ] {
        assert!(parse_args(&bad).is_err(), "{bad:?}");
    }
}

/// SG5-F01 (DEC-107 D2 B): the staged PawnIO batch puts the modules in
/// `%ProgramData%\PerfyAdmin-<UTC>-<8 hex>\bundle\payload\pawnio`, and `read_module` runs the ancestor check of
/// `HeldFile::check_acl` on every folder from the module file up to the volume root. `%ProgramData%` itself must
/// pass that check with its default descriptor, which lets Users create entries in it
/// (`(A;CI;DCLCRPCR;;;BU)`, mask 0x116, container-inherit but not inherit-only). Read-only: each folder is opened
/// for READ_CONTROL and its descriptor read; nothing is created and no PawnIO code is involved.
#[test]
fn os_the_staged_modules_folder_ancestors_pass_the_ancestor_check() {
    let system = perfy_win::vendor::system32().unwrap();
    let program_data = format!("{}ProgramData", &system[..3]);
    let module = format!(
        r"{program_data}\PerfyAdmin-20261005T000000Z-0123abcd\bundle\payload\pawnio\LpcIO.bin"
    );
    let ancestors = perfy_win::vendor::ancestors(&module).unwrap();
    assert!(
        ancestors
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&program_data)),
        "{ancestors:?}"
    );
    // The folders that exist outside the staging folder: %ProgramData% and the volume root.
    for folder in ancestors.iter().filter(|a| a.len() <= program_data.len()) {
        let held = perfy_win::vendor::open_folder(folder).unwrap();
        if let Err(e) = perfy_win::vendor::check_folder(&held, folder) {
            panic!("{folder}: {e}");
        }
    }
}

/// SG5-F01: the exception is for `%ProgramData%` itself only: its subfolders, other folders and the volume root
/// keep their own rules.
#[test]
fn os_only_program_data_itself_gets_the_users_entry_exception() {
    use perfy_win::secdesc::FolderPlace;
    let system = perfy_win::vendor::system32().unwrap();
    let drive = &system[..3];
    let program_data = format!("{drive}ProgramData");
    assert_eq!(
        perfy_win::vendor::folder_place(&program_data),
        FolderPlace::ProgramData
    );
    assert_eq!(
        perfy_win::vendor::folder_place(&program_data.to_ascii_uppercase()),
        FolderPlace::ProgramData
    );
    assert_eq!(
        perfy_win::vendor::folder_place(drive),
        FolderPlace::VolumeRoot
    );
    for other in [
        format!(r"{program_data}\PerfyAdmin-20261005T000000Z-0123abcd"),
        format!("{drive}ProgramData2"),
        format!(r"{drive}Program Files"),
        format!(r"{drive}Users\ProgramData"),
    ] {
        assert_eq!(
            perfy_win::vendor::folder_place(&other),
            FolderPlace::Plain,
            "{other}"
        );
    }
}

/// The source without its `#[cfg(test)]` items, each up to its own end (SG5-F19: the scan no longer stops at the
/// first lone `}` inside the item; BC-2402: nor runs past it on a brace in a literal or a comment).
fn without_test_items(src: &str) -> String {
    crate::source_scan_tests::without_test_items(src)
}

/// The test-item filter of the source scans keeps production code and drops every line of a test item (blank
/// lines stay in its place).
#[test]
fn the_source_scan_drops_whole_test_items() {
    let src = "fn a() {}\n#[cfg(test)]\n#[allow(x)]\nfn t() {\n    if x {\n    }\n    injected(1);\n}\nfn b() {}\n#[cfg(test)]\nmod m;\nfn c() {}\n";
    let kept = without_test_items(src);
    let lines: Vec<&str> = kept.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines, ["fn a() {}", "fn b() {}", "fn c() {}"]);
}

/// SG5-04: the injected mutex names exist only in test code; the helper's production path opens the production
/// names, and only `ModuleExec::call` reaches `Executor::execute` (source scans, test items left out).
#[test]
fn injected_names_and_raw_execute_stay_out_of_production_code() {
    let src = include_str!("pawnio_helper.rs");
    let production = without_test_items(src);
    assert!(
        production.contains("pub fn production()") && !production.contains("pub fn injected"),
        "the filter keeps the production code and drops the test constructor"
    );
    assert!(
        !production.contains("injected("),
        "injected names in production code"
    );
    assert_eq!(
        production.matches(".execute(").count(),
        1,
        "one call site of execute"
    );
    let ffi = include_str!("../pawnio.rs");
    assert_eq!(ffi.matches("(self.lib.execute)").count(), 1);
}

/// The closes recorded by [`Closing`]: the module and the bus mutex held at that moment.
type Closes = Rc<RefCell<Vec<(Module, Option<Bus>)>>>;

/// An executor stand-in that records, when it is closed (dropped), which bus mutex was held.
struct Closing {
    module: Module,
    held: Rc<Cell<Option<Bus>>>,
    closed: Closes,
}

impl Drop for Closing {
    fn drop(&mut self) {
        self.closed
            .borrow_mut()
            .push((self.module, self.held.get()));
    }
}

fn closing(held: &Rc<Cell<Option<Bus>>>, closed: &Closes) -> Vec<(Module, Closing)> {
    Bus::ALL
        .into_iter()
        .map(|b| {
            let module = b.module();
            let executor = Closing {
                module,
                held: Rc::clone(held),
                closed: Rc::clone(closed),
            };
            (module, executor)
        })
        .collect()
}

/// R1-F01: each executor closes (a module's unload code runs) while its own bus mutex is held.
#[test]
fn every_executor_closes_under_its_bus_mutex() {
    let held = Rc::new(Cell::new(None));
    let closed = Rc::new(RefCell::new(Vec::new()));
    let mut locks = FakeLocks::new(Rc::clone(&held));
    let unlocked = close_under_mutex(closing(&held, &closed), &mut locks);
    assert!(unlocked.is_empty(), "{unlocked:?}");
    assert_eq!(
        *closed.borrow(),
        Bus::ALL.map(|b| (b.module(), Some(b))).to_vec()
    );
}

/// R1-F01: a bus whose mutex another holder keeps through every wait still has its executor closed (the helper
/// is ending), without the mutex and reported; the other executors close under theirs.
#[test]
fn an_executor_whose_mutex_stays_held_is_closed_anyway_and_reported() {
    let held = Rc::new(Cell::new(None));
    let closed = Rc::new(RefCell::new(Vec::new()));
    let mut locks = FakeLocks::new(Rc::clone(&held));
    locks.contended.borrow_mut().push(Bus::Smbus);
    let unlocked = close_under_mutex(closing(&held, &closed), &mut locks);
    assert_eq!(
        (closed.borrow().clone(), unlocked.len()),
        (
            vec![
                (Module::LpcIo, Some(Bus::Isa)),
                (Module::AmdFamily17, Some(Bus::Pci)),
                (Module::SmbusPiix4, None),
            ],
            1
        )
    );
}

/// DEC-118 (BC-430): a module load whose bus-mutex wait times out (another tool held it for the whole 100 ms) is
/// tried once more 250 ms after that wait and runs once, under the mutex, instead of failing the start.
#[test]
fn a_module_load_whose_wait_timed_out_is_tried_once_more() {
    let clock = FakeClock::new();
    let held = Rc::new(Cell::new(None));
    let mut locks = FakeLocks::new(Rc::clone(&held));
    locks.time = Rc::clone(&clock.offset);
    locks.time_out = vec![(Bus::Smbus, 1, LOCK_WAIT)];
    let mut runs = Vec::new();
    let r = with_bus_retried(&mut locks, &clock, Bus::Smbus, |grant| {
        runs.push((clock.elapsed().as_millis(), held.get(), grant));
        7
    });
    assert_eq!(
        (r, runs, locks.waits.len()),
        (Ok(7), vec![(350, Some(Bus::Smbus), Grant::Clean)], 2)
    );
}

/// DEC-118: a module load whose retry times out too is not run, and no third wait is made (the start then fails
/// with `Contended`, and the broker restarts the helper after its backoff, as before).
#[test]
fn a_module_load_contended_through_its_retry_is_not_run() {
    let clock = FakeClock::new();
    let held = Rc::new(Cell::new(None));
    let mut locks = FakeLocks::new(held);
    locks.contended.borrow_mut().push(Bus::Isa);
    let mut runs = 0;
    let r = with_bus_retried(&mut locks, &clock, Bus::Isa, |_| runs += 1);
    assert_eq!(
        (r, runs, locks.waits.len(), clock.elapsed()),
        (Err(Contention::TimedOut), 0, 2, CONTENDED_RETRY)
    );
}

// HRS-5: the chip IDs the Super I/O detection reads, as one status line per detection.

/// The configuration-phase calls of a run (selecting a slot, the keys, the config reads, the monitor selection, the
/// BAR scan), in order: what the Super I/O detection made.
fn detection_calls(board: &Board) -> Vec<Call> {
    board
        .calls
        .iter()
        .map(|(c, _)| *c)
        .filter(|c| {
            matches!(
                c,
                Call::SelectSlot(_)
                    | Call::ConfigKey(..)
                    | Call::ReadConfigWord(_)
                    | Call::SelectMonitorDevice
                    | Call::FindBars
            )
        })
        .collect()
}

/// The calls of one slot's probe: the chip ID read, and with `nct6687` the monitor device, the base address read
/// twice and the BAR scan, then the exit key. These are the calls the detection made before this change.
fn slot_probe(slot: Slot, nct6687: bool) -> Vec<Call> {
    let mut calls = vec![
        Call::SelectSlot(slot),
        Call::ConfigKey(slot, Key::Enter),
        Call::ConfigKey(slot, Key::Enter),
        Call::ReadConfigWord(ConfigWord::ChipId),
    ];
    if nct6687 {
        calls.extend([
            Call::SelectMonitorDevice,
            Call::ReadConfigWord(ConfigWord::BaseAddress),
            Call::ReadConfigWord(ConfigWord::BaseAddress),
            Call::FindBars,
        ]);
    }
    calls.push(Call::ConfigKey(slot, Key::Exit));
    calls
}

/// Each case of the chip IDs line: an NCT6687 at 0x2E (0x4E not probed, `-`), another chip at 0x2E with no answer
/// at 0x4E (`none`), no answer at either slot (the bus floating high, or reading zero), and a chip at 0x4E only.
/// Each gives exactly one line for a 60 s run (no line per sampling cycle), once the supervisor's status bucket is
/// full again after the start, and the detection makes the same calls, in the same order, as before: probing
/// 0x2E, then 0x4E only when 0x2E held no NCT6687.
#[test]
fn the_chip_ids_are_sent_once_and_the_detection_calls_are_unchanged() {
    type Setup = fn(&mut Board);
    let both_empty = || {
        [
            slot_probe(Slot::First, false),
            slot_probe(Slot::Second, false),
        ]
        .concat()
    };
    let cases: [(&str, Setup, &str, Vec<Call>); 6] = [
        (
            "NCT6687 at 0x2E",
            |_| {},
            "Super I/O chip IDs 0x2E=0xD592 0x4E=-",
            slot_probe(Slot::First, true),
        ),
        (
            "another chip at 0x2E",
            |b| b.chip_word = 0xD802,
            "Super I/O chip IDs 0x2E=0xD802 0x4E=none",
            both_empty(),
        ),
        (
            "no answer, the bus floats high",
            |b| b.no_chip = true,
            "Super I/O chip IDs 0x2E=none 0x4E=none",
            both_empty(),
        ),
        (
            "no answer, the bus reads zero",
            |b| {
                b.no_chip = true;
                b.empty_word = 0x0000;
            },
            "Super I/O chip IDs 0x2E=none 0x4E=none",
            both_empty(),
        ),
        (
            "NCT6687 at 0x4E",
            |b| b.chip_slot = Slot::Second,
            "Super I/O chip IDs 0x2E=none 0x4E=0xD592",
            [
                slot_probe(Slot::First, false),
                slot_probe(Slot::Second, true),
            ]
            .concat(),
        ),
        (
            "another chip at 0x4E",
            |b| {
                b.chip_slot = Slot::Second;
                b.chip_word = 0xAB0C;
            },
            "Super I/O chip IDs 0x2E=none 0x4E=0xAB0C",
            both_empty(),
        ),
    ];
    for (name, setup, line, calls) in cases {
        let mut hw = hardware();
        setup(&mut hw.exec);
        let (code, sent) = run_for(&mut hw, 60.0);
        assert_eq!(code, exit::OK, "{name}");
        assert_eq!(detection_calls(&hw.exec), calls, "{name}: the calls");
        let lines = chip_lines(&sent);
        assert_eq!(
            lines.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>(),
            [line],
            "{name}"
        );
        assert!(
            lines.iter().all(|(t, _)| *t >= RESUME_QUIET.as_millis()),
            "{name}: after the start's statuses, when the status bucket is full again: {lines:?}"
        );
        // The other buses keep sampling whatever the Super I/O says.
        assert!(
            !sent_boards(&sent, BoardGroup::CpuTemperature).is_empty(),
            "{name}"
        );
        assert!(
            !sent_boards(&sent, BoardGroup::DimmTemperature).is_empty(),
            "{name}"
        );
    }
}

/// A `Resume` detects again, so it gives a line of its own: two lines for a start and a `Resume`, none between.
/// Every status of the run, the chip IDs lines and load's, goes through the supervisor's `StatusBucket` at its time
/// (load's status first): none is refused as a flood (BC-2650).
#[test]
fn a_resume_gives_one_more_chip_ids_line_and_every_status_fits_the_status_bucket() {
    use crate::broker::supervisor::StatusBucket;
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock)
        .at(2.5, Command::Resume)
        .at(9.0, Command::Stop);
    let mut hw = hardware();
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 1), exit::OK);
    let lines = channel.chip_lines();
    let line = "Super I/O chip IDs 0x2E=0xD592 0x4E=-";
    assert_eq!(
        lines.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>(),
        [line, line]
    );
    assert!(
        lines.first().is_some_and(|(t, _)| *t < 2500)
            && lines.get(1).is_some_and(|(t, _)| *t > 2500),
        "one before the Resume, one after: {lines:?}"
    );
    let t0 = Instant::now();
    let mut bucket = StatusBucket::new(t0);
    assert!(bucket.take(t0), "load's status");
    let refused: Vec<Duration> = channel
        .sent
        .iter()
        .filter(|(_, r)| matches!(r.body, Body::Status(_)))
        .filter(|(t, _)| !bucket.take(t0 + *t))
        .map(|(t, _)| *t)
        .collect();
    assert!(refused.is_empty(), "refused at {refused:?}");
}

/// One line per detection, whatever makes the detection: a Super I/O whose image was refused is detected again at
/// the next cycles (until `SUPERIO_REFUSAL_LIMIT`), and each detection says its IDs; a cycle that does not detect
/// says nothing. The statuses of that run all fit the supervisor's `StatusBucket`.
#[test]
fn each_detection_after_a_refused_image_gives_a_chip_ids_line_and_no_cycle_gives_more() {
    use crate::broker::supervisor::StatusBucket;
    let clock = FakeClock::new();
    let mut channel = FakeChannel::new(&clock).at(12.5, Command::Stop);
    let mut hw = hardware();
    hw.exec.zero_after_reads = Some(u32::try_from(nct6687::MSI.reads().len()).unwrap());
    let mut audit = CountAudit::default();
    assert_eq!(run(&mut hw, &mut audit, &mut channel, &clock, 1), exit::OK);
    let detections = scans(&hw);
    assert!(detections > 2, "the refusals detect again: {detections}");
    assert_eq!(channel.chip_lines().len(), detections);
    let t0 = Instant::now();
    let mut bucket = StatusBucket::new(t0);
    assert!(bucket.take(t0), "load's status");
    assert!(
        channel
            .sent
            .iter()
            .filter(|(_, r)| matches!(r.body, Body::Status(_)))
            .all(|(t, _)| bucket.take(t0 + *t))
    );
}

/// A detection whose chip ID read fails says no chip IDs and still leaves the configuration mode: the line is never
/// made of a value that was not read. Since item 472 a failure at the start's detection no longer ends the start when
/// other buses detect: the Super I/O's first cycle (2 s) detects it again, and that detection, which read the ID,
/// gives the line. Before item 472 the start ended the helper here (exit FAILED) and the Super I/O was read again
/// only by the supervisor's restart.
#[test]
fn a_failed_chip_id_read_gives_no_chip_ids_line_and_leaves_the_configuration_mode() {
    let mut hw = hardware();
    hw.exec.fail_at = vec![Call::ReadConfigWord(ConfigWord::ChipId)];
    let (code, sent) = run_for(&mut hw, 5.0);
    assert_eq!(code, exit::OK);
    let failed = [
        Call::SelectSlot(Slot::First),
        Call::ConfigKey(Slot::First, Key::Enter),
        Call::ConfigKey(Slot::First, Key::Enter),
        Call::ReadConfigWord(ConfigWord::ChipId),
        Call::ConfigKey(Slot::First, Key::Exit),
    ];
    assert_eq!(
        detection_calls(&hw.exec),
        [failed.to_vec(), slot_probe(Slot::First, true)].concat(),
        "the failed detection left the configuration mode, then the first cycle's"
    );
    assert_eq!(
        chip_lines(&sent),
        [(2000, "Super I/O chip IDs 0x2E=0xD592 0x4E=-".to_owned())],
        "only the detection that read the ID gives a line"
    );
}

/// The line has one shape, whatever the chip answers: at most 64 printable characters (`DETAIL_LEN`, so that the
/// status carries it whole), made of the fixed words, `0x` and four upper-case hex digits, `none` or `-`; nothing
/// else a PC could put in it. `is_detail`, which the supervisor applies before it writes the event, accepts all
/// of them and no other shape.
#[test]
fn the_chip_ids_line_has_one_bounded_shape_for_every_word() {
    for v in 0..=u16::MAX {
        for first in [Some(v), None] {
            for second in [None, Some(0x0000), Some(0xFFFF), Some(v)] {
                let line = ChipIds { first, second }.detail();
                assert!(
                    line.chars().count() <= perfy_wire::broker::DETAIL_LEN,
                    "{line}"
                );
                assert!(line.chars().all(|c| (' '..='~').contains(&c)), "{line}");
                assert!(ChipIds::is_detail(&line), "{line}");
                assert_eq!(Status::new(State::Running, None, 0, &line).detail, line);
            }
        }
    }
    let longest = ChipIds {
        first: Some(0xABCD),
        second: Some(0xABCD),
    }
    .detail();
    assert_eq!(longest, "Super I/O chip IDs 0x2E=0xABCD 0x4E=0xABCD");
    assert_eq!(longest.len(), 42);
    for bad in [
        "",
        "Super I/O chip IDs ",
        "Super I/O chip IDs 0x2E=0xd802 0x4E=-",
        "Super I/O chip IDs 0x2E=0xD80 0x4E=-",
        "Super I/O chip IDs 0x2E=0xD8020 0x4E=-",
        "Super I/O chip IDs 0x2E=0xD802 0x4E=none ",
        "Super I/O chip IDs 0x2E=0xD802 0x4E=none extra",
        "Super I/O chip IDs 0x4E=- 0x2E=-",
        "Super I/O chip IDs 0x2E=None 0x4E=-",
        "Super I/O chip IDs 0x2E=0xD802",
        "chip IDs 0x2E=0xD802 0x4E=-",
        "devices io=D592@0A20 ccd=2 dimm=51,53",
    ] {
        assert!(!ChipIds::is_detail(bad), "{bad:?}");
    }
}

/// Item 473: the held-bus line has one bounded shape. For each bus and any error (blank, short, longer than the wire's
/// detail, not ASCII) it has at most 64 printable characters, which a status carries whole and `held_bus` reads back
/// to the same bus and a non-blank error; `held_bus`, which the supervisor applies before it writes the event,
/// accepts no other shape, and the helper's other `Running` details (chip IDs, devices, evidence) are not one.
#[test]
fn the_held_bus_line_has_one_bounded_shape() {
    use perfy_wire::broker::DETAIL_LEN;
    let long = "x".repeat(100);
    for bus in Bus::ALL {
        for error in [
            "simulated module error",
            "",
            "   ",
            long.as_str(),
            "caf\u{e9} \u{1F600}",
        ] {
            let line = held_detail(bus, error);
            assert!(line.chars().count() <= DETAIL_LEN, "{line}");
            assert!(line.chars().all(|c| (' '..='~').contains(&c)), "{line}");
            assert_eq!(Status::new(State::Running, None, 0, &line).detail, line);
            let (read, rest) = held_bus(&line).unwrap_or_else(|| panic!("{line:?}"));
            assert_eq!(read, bus, "{line}");
            assert!(!rest.trim().is_empty(), "{line}");
            assert!(!ChipIds::is_detail(&line), "{line}");
        }
    }
    assert_eq!(held_detail(Bus::Isa, " "), "ISA bus held: no detail");
    assert_eq!(held_detail(Bus::Smbus, &long).len(), DETAIL_LEN);
    let too_long = format!("ISA bus held: {long}");
    for bad in [
        "",
        "ISA bus held: ",
        "ISA bus held:   ",
        "ISA bus held:x",
        "isa bus held: x",
        "SMBus  held: x",
        "USB bus held: x",
        " ISA bus held: x",
        "ISA bus held x",
        too_long.as_str(),
        "ISA bus held: caf\u{e9}",
        "ISA bus held: a\tb",
        "Super I/O chip IDs 0x2E=0xD592 0x4E=-",
        "devices io=none ccd=2 dimm=51,53",
        "modules=9; privileges=SeChangeNotifyPrivilege",
    ] {
        assert_eq!(held_bus(bad), None, "{bad:?}");
    }
    assert_eq!(
        held_event(Bus::Pci, "ReadSmn(Tctl) failed"),
        "the PCI bus (CPU temperatures) is held after 5 failed cycles in a row, until the next start or resume: \
         ReadSmn(Tctl) failed"
    );
}

/// R429-F04, "no new hardware access" as a regression test: every call of a 20 s run, with the bus mutex held at
/// that time, for each case of the chip IDs line, against the golden recorded on the code before item 429
/// (7c409ed4): the count and the SHA-256 of the whole call list. A call added, removed, reordered or moved to
/// another mutex in any of the six detections changes a hash.
#[test]
fn the_detection_call_lists_match_the_golden_recorded_before_the_chip_ids_event() {
    type Setup = fn(&mut Board);
    let cases: [(&str, Setup); 6] = [
        ("nct-first", |_| {}),
        ("other-first", |b| b.chip_word = 0xD802),
        ("none-ff", |b| b.no_chip = true),
        ("none-00", |b| {
            b.no_chip = true;
            b.empty_word = 0x0000;
        }),
        ("nct-second", |b| b.chip_slot = Slot::Second),
        ("other-second", |b| {
            b.chip_slot = Slot::Second;
            b.chip_word = 0xAB0C;
        }),
    ];
    let mut golden = String::new();
    for (name, setup) in cases {
        let mut hw = hardware();
        setup(&mut hw.exec);
        let (code, _) = run_for(&mut hw, 20.0);
        let mut transcript = String::new();
        for (call, held) in &hw.exec.calls {
            transcript.push_str(&format!("{call:?} held {held:?}\n"));
        }
        golden.push_str(&format!(
            "{name} exit {code} calls {} sha256 {}\n",
            hw.exec.calls.len(),
            perfy_win::sha256::hex(&perfy_win::sha256::sha256(transcript.as_bytes()))
        ));
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("pawnio-detection-calls.txt");
    let expected = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(golden, expected);
}

/// Item 480 (review R472, F5): the admin scripts' hold window (`$script:PawnioHoldMilliseconds` in PerfyAdmin.psm1,
/// how long the staged checks keep a PawnIO Running state before they end) covers the latest a held-bus line can
/// come after a start: a bus that fails at the start is held at its `MAX_FAILED_CYCLES`-th failure in a row, the
/// start's included, so after `MAX_FAILED_CYCLES - 1` periods of the slowest bus, and its line follows after
/// `RESUME_QUIET`. The window keeps at least 2 s over that (a failed cycle takes time too) and stays under a minute.
/// The window was set by hand from these constants; this test fails when either side changes alone.
#[test]
fn the_admin_scripts_hold_window_covers_the_latest_held_bus_line() {
    let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
    let window_ms: u64 = module
        .lines()
        .find_map(|l| l.trim().strip_prefix("$script:PawnioHoldMilliseconds = "))
        .and_then(|v| v.trim().parse().ok())
        .expect("the hold window in PerfyAdmin.psm1");
    let slowest = [CPU_PERIOD, SUPERIO_PERIOD, DIMM_PERIOD]
        .into_iter()
        .max()
        .unwrap_or_default();
    let latest = slowest * (MAX_FAILED_CYCLES - 1) + RESUME_QUIET;
    let latest_ms = u64::try_from(latest.as_millis()).unwrap_or(u64::MAX);
    assert!(
        window_ms >= latest_ms + 2_000,
        "the hold window {window_ms} ms leaves less than 2 s over the latest held-bus line, {latest_ms} ms"
    );
    assert!(window_ms <= 60_000, "the hold window {window_ms} ms");
}
