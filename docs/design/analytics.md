# Analytics: limiter classification

Every second is labelled with a state (a dominant limiter, IDLE, UNCONSTRAINED or CAPPED) and a confidence; an active
second also with a workload, a saturation score per resource, tags and the top processes. This document specifies the
classifier in `perfy-analyze`: inputs, workload rules, scores, states, the per-second pipeline, the stored record,
Explain and the fixtures F1-F22. Advice built on these labels: [advisor.md](advisor.md); pages that show them:
[ui.md](ui.md).

Status: implemented, classifier version 20; online classifier, stored labels, Timeline and Explain since 2026-10-04
(§3.1, §8, §11, §12, §14), relabel since 2026-10-15 (§11.3), centred S̃ and hysteresis without time holds since
2026-11-18 (DEC-224, §8 c); the [P] thresholds stay provisional until calibration run B (M10, §14);
checked against the code 2026-12-31 (0.3.485)

Sources: approved plan §4.6; detailed plan §3.5; design review PA-1 to PA-13 (`wf_e72bb429-52a`); analytics research
track "spec v0" and critic (`wf_79bd1fb9-077`). Where they differ, the approved plan wins; the resolutions are listed
in §14. Milestones: M6a (offline classifier, fixtures), M6b (online classifier, Timeline, Explain, sessions), M8
(frame-timing rules), M10 (calibration).

## 1. Principles

- `classify(frames, inventory, cfg) -> (Vec<TickLabel>, Vec<Episode>)` is a pure function over 1-second signal frames.
  The online classifier in the collector and the offline recompute run the same code; Explain re-runs it with tracing.
- Every input is optional. A missing signal lowers coverage and confidence; it never panics and never counts as zero
  load.
- Classification uses busy time (`% Processor Time`), not `% Processor Utility`. Utility is shown only to match Task
  Manager.
- Faster sources are reduced to one value per second (mean or max); PresentMon frames are reduced to per-second
  medians.
- Thresholds carry a provenance tag: **[PAL]** PAL QuickSystemOverview thresholds, **[MS]** Microsoft documentation,
  **[G]** Gregg's USE method, **[P]** Perfy default that must be calibrated (M10, §14). Explain shows the tag next to
  each threshold.
- The time base and the clock are injected (UTC microseconds of the scheduled tick); tests use a manual clock.

## 2. Notation

| Symbol | Meaning |
|---|---|
| `ramp(x, a, b)` | `clamp((x - a) / (b - a), 0, 1)` |
| `[cond]` | 1 if the condition holds, else 0 |
| S | raw saturation score of a resource in one second, 0-1 |
| S̃ | median of the raw S of that resource over the second and the two before and after it (§8 c) |
| ON | hysteresis state of a resource (§8 c) |
| T | display refresh period, `1 / refresh` (16.67 ms at 60 Hz): the rate Windows ran the display at in the second, else the EDID preferred timing (§7.2) |
| F, C, G | median frame time, median CPU busy and median GPU busy minus the HAGS bias, per second (§7.2) |
| H | headroom, `1 - max(G, C) / F` |
| ACTIVE / IDLE | result of the idle gate (§8 a) |
| Interactive | user input within the last 60 s (`session.interactive`); stored, read by no classifier rule |

## 3. Inputs per second

Sources, placement and cadences are specified in [sensors.md](sensors.md); this table lists what the classifier uses.

| Signal | Source (placement) | Used by |
|---|---|---|
| `u`: mean busy over unparked logical processors | PDH `Processor Information(*)` (collector) | CPU_ALL, idle gate |
| `u_core`: mean over unparked physical cores of max(busy of the two SMT siblings) | PDH + topology | CPU_ALL, MEM_BW |
| `q`: ready threads per unparked logical processor | NtQuerySystemInformation class 5 snapshot (not the `\System` counter, which costs 3.5 ms per collect) | CPU_ALL |
| `t`: largest single-thread CPU fraction; `k`: threads of the top process at ≥ 0.9 of a CPU | per-thread time deltas from the class 5 snapshot | CPU_1T, idle gate |
| Per-CCD busy, parked flags (a CCD is parked when each of its logical processors is) | PDH, CPU sets; the V-Cache CCD is the CCD with the strictly largest L3 of the inventory (`cpu.pkgP.ccdC.l3_bytes`; CCD0 = LP 0-15 here), none on a part with one CCD or symmetric L3s | `parked_ccd`, `x3d_misplaced` |
| Core-group kind and EfficiencyClass; per group the share of logical processors unparked | inventory facts `cpu.pkgP.ccdC.kind`, `.efficiency_class` (sensors.md §12, cpu-support.md §5.2); CPU sets | `ecore_misplaced`, `ccd_split_game` (P- and E-class busy: means of the group busy weighted by the group's logical processors) |
| Intel package temperature and its limit, throttle reasons, PL1, PL2, Tau | broker IntelMSR reads (cpu-support.md §4.2) | Intel limit tags |
| CPU vendor, TjMax of the model | inventory `cpu.vendor`, else the vendor `cpu.name` names; the CPU facts table (cpu-support.md §7.5, unverified values) | thermal limit, coverage |
| Actual frequency | PDH `Actual Frequency` | `clock_deficit`, the plateau rule of `probable_power_limit` |
| PPT value and limit, Tctl, cHTC limit | public Ryzen Master SDK `GetCPUParameters` (broker helper, ≤ 1 Hz); Tctl also from PawnIO | CPU limit tags |
| Package power | Windows energy meter (RAPL via amdppm; ≠ PPT) | `probable_power_limit` |
| Foreground process (image name), input idle (the collector keeps only the derived Interactive flag), Game Mode | agent (reader session) | workload, weights (the Interactive flag: no rule) |
| Process tree, CPU time, private bytes, I/O bytes | class 5 snapshot keyed by (PID, CreateTime) | workload, attribution |
| `a` available / visible RAM, `c` commit / limit, `h` pages input/s, standby, commit limit | PDH `Memory`, `Paging File`; NtQSI 80 | MEM, COMMIT |
| Memory Compression working set | NtQSI 5 | `compression_growth` |
| Engine-class utilisation per adapter and per process (3D, Compute, Copy, VideoCodec, Other); overall utilisation per adapter | PDH `GPU Engine`; the overall one also from ADLX or NVML (agent) | GPU, workload, `encoder_bound` |
| Local and non-local GPU memory per process | PDH `GPU Process Memory` (its `Total Committed` is not collected) | VRAM, MEM_BW, AI |
| Evicted bytes per adapter/segment | not collected yet (planned: `D3DKMTQueryStatistics`, adapter, segment and node queries only) | VRAM spill |
| Board power, hotspot, memory activity, throttle status, edge temperature, fan, PCIe link | ADLX, ADL PMLog (memory activity) and NVML (throttle status and PCIe link from NVML only), in the agent | GPU tags, `vram_bw` |
| HAGS state | D3DKMT `WDDM_2_7_CAPS` (0xB on the dGPU: supported, enabled) | HAGS bias |
| Refresh rate | the rate Windows runs the display of the foreground window at (agent, `session.display.refresh`, item 406); without it the EDID/DisplayID preferred timing of the inventory (for example 3840×2160 @ 60 Hz) | CAPPED rules |
| VRR capability | EDID/DisplayID inventory (a VRR range, or none) | CAPPED rules |
| F, GPU busy, CPU busy, CPU wait per frame, dropped frames | PresentMon child (GAME/VR candidates only) | GPU, CPU_1T, CAPPED |
| Disk busy `b`, latency `L`, queue `Q`, throughput, write rate | PDH `PhysicalDisk(*)` | DISK |
| NVMe thermal-management times, composite temperature | NVMe SMART log 0x02 (every 30 s); WCTEMP is not read | `nvme_thermal` |
| rx/tx, PHY rate, RSSI | IP Helper, WLAN `rssi` opcode; TCP retransmits are not collected yet | NET |

Adapters: the classifier evaluates GPU and VRAM for adapters kept by the D3DKMT type filter (RenderSupported set,
SoftwareDevice and IndirectDisplayDevice clear), which excludes the Meta virtual monitor. A size filter is not used:
the virtual adapter reports the dGPU's dedicated size. The VRAM denominator is the D3DKMT dedicated segment size
(16 974 905 344 B for the development PC's 16 GiB card), not the registry `qwMemorySize` (17 095 983 104 B).

### 3.1 Input mapping (M6b)

`perfy_analyze::mapper` builds the `SecondInput` of each second from the stored series of the catalogue
([metrics.md](metrics.md)) and the stored process rows. The online classifier and the offline recompute (Explain,
replays) use the same mapper on the same data: the collector quantizes live values at the series resolution and
gives process rows in their stored form before mapping them, so a recomputed second gets the label the
collector stored. `mapper::READS` lists every (metric, entity form) read; the test
`every_metric_the_mapper_reads_is_in_the_catalogue` checks each against `perfy_model::metrics`.

Readings written once (item 309, DEC-223): the providers of the broker's helpers and of the agent's GPU sources
(`mapper::WRITTEN_ONCE`) write each reading once and leave the series out of the next seconds while they carry it
(one period and 0.8 s); the store records those seconds as invalid samples without a flag. The mapper holds such a
series' last value through the seconds without a sample of it, at most 2.8 s after it (`mapper::CARRY_US`: two
periods and the slack, PawnIO's measurement carried over a cycle skipped on a busy bus), so a second the helper
skipped keeps the PPT value with its limit and the thermal run, as when the providers wrote the
value again. A sample without a value but with a flag (STALE, SOURCE_ERROR, IMPLAUSIBLE) ends the hold. The online
path (`analytics::Online::analysed_values`) and the recompute (`recompute`) both leave the seconds without a sample
out of the mapper's input, so they hold alike. The hold changes labels at contended seconds; that change is covered
by classifier version 15 (DEC-224), raised in the same package.

The online classifier binds the series registered at its start and, from the next second, each series registered
later (LE-02, `perfy-collector` `analytics::extended_layout`): the agent's GPU series once an agent declares them,
the broker's board series, a device that appears. The extension keeps every instance index: a new series of a
bound entity takes that entity's index, a GPU, disk or interface that ranks after all of its kind takes the next
one, and any other new entity (a device that would rank before a bound one, a processor entity) is left out until
the service restarts, with one log line (only for series registered after the start, N4-COL-06: the start's own
layout chose what it reads; since #184 it reads every CPU package). The engine then starts again as after a change of
facts: its state restarts as after a one-second gap, so the open episodes end and the run lengths count again from
that second (N4-COL-11); the open session goes on. In 0.1.448 and earlier the binding of the start was the only one,
so no stored live label had the agent's GPU inputs (board power, hotspot, memory activity: the `power`, `thermal`
and `vram_bw` GPU tags); the relabel after the raise to version 8 computed the seconds still stored again, with
those inputs (§11.3).

Several processor packages (#184, #193, [cpu-support.md](cpu-support.md) §1.1): each package-level series (`pkg`
in the table, and the package's `cpu.busy`) is read per package. One package reads exactly as before. With several,
`CpuSignals::packages` carries each package's readings and the tag rules judge each package against its own limits,
taken as for one package (a temperature limit in the plausible range, else the model's TjMax; a power limit finite
and above 0): Tctl against its cHTC limit (the package with the least headroom), the PPT against its PPT limit, the
package power against its PPT limit (measured rule) and its PL1 and PL2 (inferred throttle reason); the throttle
mask is the OR of every package's. The single values (the clock, the package power, the Intel and SDK values) are the
clock package's, each value with its limit from that package only: the busiest package with a clock reading
(`signals::busiest_clock`, also X.cooling's clock scan), so a nearly idle package does not set the clock of an
all-core run and the plateau rule reads one package's clock, power and temperature. DPC and interrupt time are the
highest finite values. The CPU labels stay on the lowest package's entity. Labels stored on two-processor machines
before #193 carry a reference clock of package 0 (#184: the lowest clock); the 7-day reads mix both until they age
out.

| Input | From | Missing because |
|---|---|---|
| `u`, `u_core`, `unparked`, parked busy, busiest LP | `cpu.busy` (lp) and `cpu.parked` (lp): mean over unparked LPs; mean over cores of the busier unparked sibling | - |
| CCD busy, `q` (ready threads), frequency, package power, DPC and interrupt time | `cpu.busy` (ccd), `cpu.queue.ready`, `cpu.freq.actual`, `cpu.power.package`, `cpu.dpc`, `cpu.interrupt` (pkg) | - |
| SDK PPT, PPT limit, Tctl, cHTC limit | `cpu.ppt`, `cpu.ppt.limit`, `cpu.tctl`, `cpu.htc.limit` (M4b; `cpu.tctl` also from `pawnio` since M9: a source without a value in a second never erases the other's reading, BC-2740; when both have a value in a second, the Ryzen Master SDK's counts, whatever the series order, FPS-F01) | TDC, EDC and their limits are stored since M4b (`cpu.tdc`, `cpu.tdc.limit`, `cpu.edc`, `cpu.edc.limit`) but the mapper does not read them, so `tdc_limit` and `edc_limit` never fire from stored data |
| Intel package temperature and limit, throttle mask, PL1, PL2, Tau (`CpuSignals::msr`) | `cpu.temp.package`, `cpu.temp.limit`, `cpu.throttle`, `cpu.pl1.limit`, `cpu.pl2.limit`, `cpu.pl1.time` (pkg, source `pawnio`, CS-B4). The throttle mask counts only as a whole number in 0 to 2^24 − 1, and only its defined bits (`throttle::ALL`) are kept (review N3B-F09); any other stored value is no reading | no broker, no PawnIO, IntelMSR not pinned, or an AMD CPU. On an Intel CPU Explain never lists the Ryzen Master SDK as missing, and lists these reads when they have no series or gave no usable value (item 116); the CPU_ALL coverage item "SDK" is named "IntelMSR" on an Intel CPU |
| group unparked share | `cpu.parked` (lp) per core group | no parked flags |
| reference frequency (`clock_deficit`) | the classifier's own episode clock (COOLING-REF, DEC-152): the median of `cpu.freq.actual` over the first 10 s of the current CPU_ALL episode (`tags::EpisodeClock`), not an input | none before the episode's 11th second or with fewer than 5 readings in its first 10 s |
| WHEA events | - | no WHEA source |
| `a`, `c`, commit bytes and limit, `h`, standby | `mem.available` / `mem.total`, `mem.commit` / `mem.commit.limit`, `mem.pages_input`, `mem.standby` / `mem.total` | - |
| compression growth | difference of `mem.compressed` between consecutive seconds | - |
| VM commit and working set, VM cap | private bytes and working set of the `vmmem` / `VmmemWSL` rows; half of `mem.total` | the `.wslconfig` cap is not read (only its hash is kept) |
| GPU `Total Committed` | - | `GPU Process Memory` `Total Committed` is not collected |
| per-process GPU memory (local, non-local) | `gpu.proc.{first,second}.{pid,local,non_local}` (AI.1): the two processes with the most GPU memory on each adapter, joined with the row of that PID created last in the same second (as `frame.pid`); `ProcessSample::gpu_on` gives it on that adapter | a third holder and a holder without a stored row have none. Before AI.1 no per-process GPU memory existed, so the spill `s` input (§5.3), MEM_BW rule (i) (§5.4) and the AI rule's top VRAM consumer (§4) never held on stored or live data |
| engine utilisation, overall utilisation, local memory | `gpu.util.{3d,compute,copy,video_codec,other}`; `gpu.util` (the highest of its sources, and the vendor libraries' own reading apart, REL-F05, §5.3); `gpu.vram.dedicated`, else `gpu.vram.used` (ADLX or NVML) for local memory | - |
| evicted bytes, hotspot, board power, memory activity, board power cap, hotspot limit | sum of `gpu.vram.evicted` deltas (catalogued, not collected yet), `gpu.temp.hotspot` (ADLX), `gpu.power.board` (ADLX or NVML), `gpu.util.memory` (ADL PMLog or NVML, 0-1; DEC-100 item 5), `gpu.power.limit` and `gpu.temp.hotspot.limit` (ADLX, #79; with no reading of the adapter themselves) | no provider writes the evicted bytes; ADL PMLog's throttle status has no catalogue row; the other ADLX values (clocks, memory temperature, voltage) feed no signal |
| throttle status, edge temperature, fan, PCIe link (item 411) | `gpu.clock.reasons` (NVML: SW Power Cap 0x4 the power throttle status; SW or HW Thermal Slowdown 0x20, 0x40 the thermal one; 0x40 alone the HW Thermal Slowdown), `gpu.temp` (edge or die), `gpu.fan.speed` (ADLX, rpm), `gpu.fan.duty` (ADLX, or NVML's intended speed), `gpu.pcie.gen`, `gpu.pcie.width`, `gpu.pcie.gen.max`, `gpu.pcie.width.max` (NVML); none of them alone a reading of the adapter | a value of `gpu.clock.reasons` that is no mask (not a whole number in 0 to 2^32 − 1) is no reading |
| F, frame p99, fps, CPU busy, CPU wait, GPU busy, sync interval, present mode, dropped frames, presenting process | `frame.time.p50`, `frame.time.p99`, `frame.fps` (else 1 / F; used only from 0 to 10 000 fps, `MAX_FRAME_FPS`), `frame.cpu.busy`, `frame.cpu.wait`, `frame.gpu.busy` (ms = s × 1000), `frame.sync_interval` (0 to 4; -1, "unknown", is no signal), `frame.present_mode` (a whole number from 0 to 7), `frame.dropped`, `frame.pid` joined with the row of that PID created last in the same second (M8.6; without a row the key keeps CreateTime 0 and matches no foreground tree) | - |
| disk busy, `L`, `Q`, throughput, transfer size, read and write latency | `disk.busy`, operation-weighted `disk.read.latency` and `disk.write.latency`, `disk.queue`, `disk.read.bytes` + `disk.write.bytes`, bytes / (`disk.read.ops` + `disk.write.ops`) | - |
| NVMe thermal events, composite temperature | sum of `disk.throttle.time` deltas, `disk.temp` (30 s group, see below) | WCTEMP has no catalogue row |
| rx, tx, PHY rate, RSSI, errors | `net.rx`, `net.tx`, 8 × max(`net.link.rx`, `net.link.tx`), `net.wifi.rssi`, sum of `net.{rx,tx}.{errors,discards}` | TCP segments sent and retransmitted per interface (`net.tcp.retransmits` is planned, system-wide) |
| foreground process | the stored foreground row of the second (M8.13; the collector sets it from the agent's foreground image, M8.14) | none while the agent reports nothing, or when the foreground is not one of the second's stored rows |
| Game Mode, Interactive | `session.game_mode` (the user's Game Mode setting, DEC-100 item 8: off gives "Game Mode not active", on gives "unknown", never "active"), `session.interactive` (DEC-100 item 5; no rule reads it) | Game Mode being active is not collected: the GAME rule's first clause never fires from stored data; the PresentMon target rule has no Game Mode clause (SG4-F04, DEC-106 D2) |
| refresh rate of the second (`SessionSignals::refresh_hz`) | `session.display.refresh` (item 406, RD-08): the rate Windows ran the display that shows the foreground window at, a value inside `REFRESH_RANGE` (1 to 10 000 Hz; the collector stores no value once the agent's last report is older than 15 s) | seconds stored before item 406, no agent, a failed read: the CAPPED tests then read the preferred mode of the second's display (§7.2) |
| display of the second (`SessionSignals::display`) | `session.display.index` (item 466): the display that shows the foreground window, as its index in the inventory's display list, a whole number from 0 to 15 (`mapper::display_index`; the collector stores no value once the agent's last report is older than 15 s) | seconds stored before item 466, no agent, a failed read, a virtual or cloned display: the CAPPED tests read `display.0`'s facts (item 482, §7.2) |
| processes: CPU, private bytes, I/O, GPU engine use, parent, the "other" bucket | stored process rows (CPU time / 1 s, MiB, KiB; GPU engine use at 0.1 %, M8.13) and "other" bucket; the parent is the parent PID's row created last at or before the child in the same second; the "other" bucket counts in attribution totals (§10), not in the CPU shares of the workload rules (a parallel build folds most of its compilers into it). The stored GPU use is the process's busiest engine of each class over the hardware adapters, not per adapter: the mapper gives it as use on any adapter (`signals::ANY_ADAPTER`), so a rule's "dGPU 3D" reads it, and MEDIA compares it with the dGPU's adapter 3D | per-process GPU memory comes from the `gpu.proc.*` series (row above) |
| `perfy run` labels | the stored row's `perfy run` flag (DEC-99 item 4): the process provider marks the rows of the processes in the tree of an open run (the root `perfy run` named in its start mark, checked against the pipe's client process, and its descendants over the whole snapshot); the mapper labels them BUILD, or RENDER for a run started with `--workload render` (the rows' RENDER run flag, DEC-172) | other workloads are refused by `perfy run` |
| `t`, `k` | `cpu.thread.max_busy`, `cpu.thread.saturated`, given to the row with the most CPU time among those using at least `t` CPUs (else a placeholder with PID 0, never attributed) | per-row thread values and the thread ID are not stored |

- Inventory: GPUs, disks and interfaces get their classifier index from their entity key order; facts come from
  the inventory snapshot ([sensors.md](sensors.md) §12: `gpu.N.kind`, `dedicated_bytes`, `hags`, matched by
  `gpu.N.device` against the `VEN_` and `DEV_` fields of the GPU's entity key; `disk.N.class`, matched by
  `disk.N.model` against the model part of the disk's entity key; `display.count` and each listed display's
  `display.N.mode`, the EDID preferred timing, which the CAPPED tests read only in a second without the agent's
  refresh rate, and `display.N.vrr`, by index, item 482). The facts are those of the devices the collector lists
  (item 517, `MachineFacts::from_items`): the GPUs and disks below index 64 and the first 64 core groups, with a
  device id cut at a character boundary to 16 bytes (the collector writes 9) and a disk model to 513 (the longest it
  writes from the descriptor's ASCII fields), so that a replay that holds the facts of up to 1 001 snapshots holds at
  most about 54 KB of each. A snapshot applies
  from the first whole second after it was taken, and only when the inventory it gives differs from the
  inventory in use; the new inventory restarts the classifier's state, as a gap does. The offline recompute
  applies the stored snapshots by the same rule (`perfy_analyze::engine::LabelEngine`). A compute-only adapter
  (an NPU) is no GPU instance since NPU-EXCLUDE (sensors.md §5.1): it has no `gpu/` series and no `gpu.N` fact;
  seconds stored before the fix keep an NPU that set RenderSupported as a GPU instance (no stored fact identifies
  it).
  Without a fact a GPU counts as discrete with unknown
  memory, a disk with NVMe health series as flash and other disks as of unknown class (HDD formula), and an
  interface with a Wi-Fi signal series as Wi-Fi. The V-Cache CCD comes from the `cpu.pkgP.ccdC.l3_bytes` facts
  (X3D-PLACEMENT); without them no CCD has it and `x3d_misplaced` is never set. Only CCDs take part (PG-05,
  `inventory::vcache_group`): when a group's kind fact is `p_cores`, `e_cluster` or `cores` (two core types, whose
  CCXs differ in L3 without any V-Cache, or one group of every core) no group has it. Each core group gets its
  `cpu.pkgP.ccdC.kind` and `.efficiency_class` facts (none in snapshots before CS-A2: `ecore_misplaced` and
  `ccd_split_game` then never fire; readers that need a kind take `ccd` on AMD and `cores` otherwise) and its
  logical processors in the layout. The CPU vendor comes from `cpu.vendor`, else from `cpu.name`; TjMax from the CPU
  facts table row of `cpu.name`. Each GPU gets the board power cap and hotspot limit priors of its PCI device
  id (`inventory::GPU_PRIORS`, from the entity key; none for a model outside the table), the fallback for the
  measured limits of the second (#79). Not available yet: the
  pagefile disk (no disk is marked `caused_by=MEM`, §8 e); rated and learned disk throughput (no `C_obs`, so the
  throughput term of an NVMe disk has no value, §5.5); learned network throughput and the user's WAN speed (the NET
  capacity is 0.6 × PHY rate, §5.6, and `wan_bound` never fires); the 7-day PHY median (`wifi_degraded` rests on the
  RSSI alone).
- Slow groups (NVMe health every 30 s): a sample of tick `T` and period `P` is used for the seconds in
  `[T + P, T + 3P)`, so its use does not depend on when the slow frame reached the collector.

## 4. Workload tagging

Each ACTIVE second gets one workload. The first matching rule wins. "The dGPU" of a rule that reads one adapter's
own value is the render GPU of the second (`Inventory::render_gpu`, PG-06): with one discrete GPU that card; with two
or more, the one on which the presenting process (else the foreground process) holds the most local memory, else
the one with the highest graphics and compute load `g` (`GpuSignals::load`, §5.3; since version 18, BC-3142: the
activity of every engine before, so a card that only encodes could be taken for the card the frames are drawn on),
else the first in entity order (`gpu/<PnP instance id>` sorts `VEN_1002` before `VEN_10DE` whichever
card renders). The AI rule's top VRAM holder is looked up on every discrete card. The per-process engine use is
summed over adapters (row "processes" of §3), so a rule's "dGPU 3D" of a process is the same on any card.

| Order | Workload | Rule |
|---|---|---|
| 1 | VR | A VR streaming runtime has ≥ 5 % of the dGPU Video Codec engine running time: Meta's `OVRServer_x64` (Quest Link, Air Link), SteamVR's `vrserver` (it hosts the streaming drivers of Steam Link, ALVR and iVRy) or `VirtualDesktop.Streamer`. Or (#202, DEC-196, wired headsets) a VR compositor (`vrcompositor`, `OVRServer_x64`, `VarjoCompositor`, `VirtualDesktop.Streamer`, `pi_server`) has a dGPU 3D or Compute share ≥ 1 % for 5 consecutive seconds; the session survives 15 s below it. A process mapped `vr` counts on either test ([workload-coverage.md](workload-coverage.md) §7) [P]. |
| 2 | GAME | Game Mode is active (agent), or the foreground app is mapped to GAME by the user. Fallback: the foreground process presents ≥ 30 fps for ≥ 10 s, has dGPU 3D ≥ 30 %, and is not on the browser/media or RENDER seed lists; from ≥ 10 fps when it presents in flip or full-screen mode or the dGPU's own 3D use is ≥ 95 % (GAME-LOWFPS, DEC-140). |
| 3 | BUILD | ≥ 50 % of CPU time is in the compiler, linker and build-tool family or their process trees: 94 exact stems (`workload::BUILD_EXACT`; DEC-172, [workload-coverage.md](workload-coverage.md) §3): Rust (`cargo`, `rustc`, `rustdoc`, `clippy-driver`, `rust-lld`), MSVC and the Windows SDK (`cl`, `link`, `lib`, `ml64`, `rc`, `mspdbsrv`, ...), MSBuild and the C# compiler (`msbuild`, `csc`, `vbcscompiler`), CMake, Ninja and the make family, GCC and binutils, LLVM linkers, `go`, `javac`, CUDA (`nvcc`, `ptxas`, ...), shader compilers (`fxc`, `dxc`, `glslc`), Unreal's `ShaderCompileWorker` and `UnrealBuildTool`, Unity's `il2cpp` and `bee_backend`, IncrediBuild, `sccache`, `ccache`, Zig, Swift, GHC, OCaml, Delphi, Qt's generators, `protoc` and packagers; and the prefix and suffix forms `clang*`, `gcc-*`, `g++-*`, `ghc-*`, `*-gcc`, `*-g++`. Tools that outlive the process that started them (`mspdbsrv`, `vbcscompiler`, the `sccache` server) count by their own image (BC-2830). Ambiguous hosts (`java`, `node`, `dotnet`, `python`) count only inside a listed tool's tree. |
| 4 | RENDER | Rendering and encoding (DEC-172): the processes of a rendering program's tree (34 exact stems, `workload::RENDER_EXACT`, [workload-coverage.md](workload-coverage.md) §4: Blender, Cinema 4D and its `Commandline`, 3ds Max and `3dsmaxcmd`, Maya and `mayabatch`, Houdini, `hython` and `husk`, V-Ray Standalone, Arnold's `kick`, Redshift's command-line tools, Octane, KeyShot and its network worker, DaVinci Resolve, Premiere Pro, Media Encoder, After Effects and `aerender`, HandBrake and its worker, FFmpeg, x264, x265, SVT-AV1, MLT's `melt`) pass one route: **CPU**, they hold ≥ 50 % of the CPU time and use ≥ max(2, 25 % of the logical processors) CPUs (`RENDER_CPU_LOAD`, `RENDER_MIN_CPUS` [P]; the floor keeps editing out); **GPU**, their Compute engine use is ≥ 50 % (`RENDER_GPU_COMPUTE` [P]: CUDA, OptiX, HIP, oneAPI), or their 3D use is ≥ 80 % for ≥ 30 consecutive seconds (`RENDER_GPU_3D`, `RENDER_3D_SECONDS` [P]: raster renderers; a viewport that redraws on input stays out); **hardware encode**, their Video Codec use is ≥ 20 % (`RENDER_VIDEO_CODEC` [P]). Engine use is each member's busiest adapter, summed over the members (at most 1). The routes passed are the second's tags `render_cpu`, `render_gpu`, `render_hwenc`. After a passing second, up to 10 seconds that pass none stay RENDER while one of its processes runs (`RENDER_GRACE_SECONDS` [P]: the saves between an animation's frames); another workload ends the grace. |
| 5 | AI | The top VRAM or CPU consumer is a known inference runtime (seed list: `ollama*`, `llama-*`, `LM Studio*`, `lms`, `koboldcpp*`, `msty-local`, `sd-cli`, `whisper-cli`, `whisper-server`; `python*` with dGPU Compute ≥ 20 %). Prefix and suffix matches (`*`, and BUILD's `clang*`, `gcc-*`, `g++-*`, `ghc-*`, `*-gcc`, `*-g++`) skip `.tmp` images and installer, updater and uninstaller images (`setup`, `install`, `update`, `uninst` in the name; BC-314). |
| 6 | VM | `vmmem` / `VmmemWSL` takes ≥ 50 % of CPU time. |
| 7 | MEDIA | A browser or media player keeps the Video Codec engine ≥ 5 % busy (provisional [P], §14 item 7) while 3D < 20 %. |
| 8 | OTHER | Anything else. |

Workload codes (stored, append-only): 1 VR, 2 GAME, 3 BUILD, 4 AI, 5 VM, 6 MEDIA, 7 OTHER, 8 RENDER (rendering and
encoding, DEC-172); the window lists them in the rule order of this table.

- RENDER and GAME (DEC-172, Q3): an unmapped process in a rendering program's tree is no GAME candidate of the
  presenting fallback and no PresentMon target (`NoTarget::RenderApp`, logged as `render-app`), as browsers and
  players: a viewport is not a game. A `game` mapping still makes it one. RENDER after BUILD: a build and a render
  cannot both hold half of the CPU time, and a GPU render beside a CPU build is BUILD. RENDER before AI, VM and
  MEDIA: a render beside an idle model server, a virtual machine or a browser's video is RENDER.

- The app→workload map is editable. It lives in the admin-only `[analytics]` section of `config.toml` (see §14,
  item 3); seed lists are compiled in. Process trees come from parent PIDs in the class 5 snapshot, keyed by
  (PID, CreateTime). Format (M8.15, DEC-104 A): one list of image names per workload, plus `never`:

  ```toml
  [analytics]
  game = ["Sim.exe"]          # also vr, build, render, ai, media, vm, other
  never = ["Bank.exe"]        # no workload rule counts it; never a frame-timing target
  ```

  Names are compared case-insensitively beyond ASCII, as Windows compares file names (simple case folding,
  `perfy_model::config::fold_name`, SG4-F18: `Äpfel.exe` is `äpfel.exe`; no accent folding), with `.exe` optional,
  are file names only (1-255 bytes, no path, no `: * ? " < > |` or control character), at most 256 in all, each
  listed once.
- PresentMon targets only GAME/VR candidates: the foreground process when it is user-mapped to GAME, or when it is
  unmapped, has dGPU 3D ≥ 30 % and is not on the browser/media or RENDER seed lists (DEC-172). Game Mode names no target
  (SG4-F04, DEC-106 D2): the agent reports the per-user setting, On by default, which says nothing about a game running.
  The presenting test then confirms GAME after 10 s: ≥ 30 fps, or ≥ 10 fps (`GAME_LOW_MIN_FPS` [P]) when the present
  mode (`frame.present_mode`) is a flip or full-screen mode (codes 1-5; not 0 other or 6-7 composed copy, a windowed
  GDI or blt present) or the dGPU's own 3D use is ≥ 95 % (`GAME_GPU_BOUND_3D` [P], strong evidence of a GPU-bound
  game; GAME-LOWFPS, DEC-140), with the process's dGPU 3D ≥ 30 % and the seed lists excluded in both cases. Once
  confirmed, GAME survives up to 10 consecutive failing seconds
  [P] while the same process stays in the foreground (a hitch or a loading screen; LUI-35, BC-316). Desktop video
  and IDE presents therefore never feed CAPPED.
- GAME across a foreground change (GAME-FOCUS, next step 29, BC-900): a process that was GAME (mapped, or confirmed
  by presenting) stays GAME, and the rule keeps testing it as the foreground, while it keeps presenting frames
  (PresentMon frames of that process at a positive rate) and Perfy's own window (`perfy.exe`) is the foreground,
  without a time limit (the game on one screen, Perfy on another); with any other foreground, or none, for 5 s
  (`GAME_AWAY_GRACE_SECONDS`, the capture's tail), then the second's own foreground decides. Without the game's
  frames it ends at once. A process mapped `never` is never a target. This rule starts a
  capture; a running capture is held while the same process stays the foreground (and passes the session check,
  and no map moves it away), whatever its 3D use, and while Perfy's own window is the foreground and the target
  keeps presenting (GAME-FOCUS), and ends 5 s after it is no longer held that way, at once when it
  exits, its PID is reused or it fails the session check (sensors.md §8, decision of 2026-10-09, R17-F02).
- Labels and the app→workload map apply to a process and its descendants; a mapped or labelled process counts for
  its workload's rule (GAME: foreground; VR: like a VR streaming runtime for the codec share, or like a compositor for
  the dGPU 3D or Compute share (#202); BUILD and VM: CPU share; RENDER: like a rendering program; AI: top consumer;
  MEDIA: like a browser or media player). The map overrides the automatic rules both ways (M8.15): a mapped process
  counts for its own workload's rule only, the seed lists and the GAME fallback apply to unmapped processes only, and a
  `never` process counts for no rule (`OTHER` and `never` both keep a foreground from being a frame target).
- `perfy run --label <l> -- <cmd…>` marks its process tree BUILD (DEC-99 item 4: the root in the marks, the
  rows' `perfy run` flag, `perfy_collect::runs`); `perfy run -- wsl.exe …` marks WSL builds as BUILD (VM
  otherwise). `perfy run --workload render --label <l> -- <cmd…>` marks it RENDER instead (DEC-172): the start mark
  carries the workload (ipc.md §6.4, action code 5), the run's root is a render root (`perfy_collect::runs`), and
  its rows carry the RENDER run flag (`ProcessRow::run_render`; storage.md §7: stage format and process blob version
  4). BUILD stays the default without the option; any other value is refused. Recorded replay traces keep the run
  flag only, so a recorded render run replays as BUILD.
- The workload is stored as a u8 per second and per episode (per episode: the most frequent workload of its seconds,
  a tie going to the lower code).

## 5. Resources and scores

Resources: CPU_ALL, CPU_1T, MEM (physical), COMMIT, MEM_BW (inferred), GPU and VRAM per eligible adapter, DISK per
physical disk (here C: NVMe, D: SMR HDD), NET per active interface (Wi-Fi primary, Ethernet).

| Resource | Score S | Provenance |
|---|---|---|
| CPU_ALL | `max(ramp(u, .80, .97), ramp(u_core, .90, .98), [u ≥ .7] · ramp(q, 2, 10))` | [PAL] for u and q, [P] for u_core |
| CPU_1T | `ramp(t, .85, .97) · (1 - ramp(u, .6, .8)) · w`, only if `k ≤ 2` | [P] |
| MEM | `P · (.6 + .4 · ramp(h, 250, 2500))` with `P = ramp(1 - a, .90, .95)` | [PAL] (available < 10 % / 5 %), [P] |
| COMMIT | `ramp(c, .90, .98)` | [PAL] (% committed > 80/90 %), [P] |
| MEM_BW | inferred, ON when rule (i) or (ii) of §5.4 holds; confidence ≤ Medium | [P] |
| GPU | `max(ramp(g, .85, .97), ramp(rb, .80, .95))`, `g = max(3D, Compute, Other, vendor)` (vendor: the `gpu.util` of ADLX or NVML, which an engine counter can miss entirely, #83; never the Video Codec or Copy engines, REL-F05; §5.3), `rb = GPU busy / F` | [MS] for g, [P] |
| VRAM | `[spill] · max(ramp(v, .90, .98), ramp(s, .02, .10))` | [P] |
| DISK (HDD) | `max([Q ≥ 1] · ramp(b, .80, .97), [Q > 1] · ramp(L, 15, Lc))`, `Lc` = 25 ms for I/O ≤ 64 KiB, else 35 ms | [PAL], [G] |
| DISK (NVMe) | `max([Q ≥ 1] · ramp(L, 2, 10), ramp(throughput / C_obs, .80, .95))`, busy ignored | [MS] |
| NET | `ramp(u_net, .70, .95)`, `u_net = max(rx, tx) · 8 / C` | [P] |

Missing inputs (M6a): a term whose signal or gate input is missing is dropped, and S is the maximum of the remaining
terms (`None` when none remains); CPU_1T without `u` has no term (LV-03, BC-2820: it read as `u` = 0, an idle CPU).
MEM without `h` uses the lower bound `P · .6`. An HDD without a known transfer size
uses `Lc` = 35 ms. A disk of unknown class is scored with the HDD formula.

### 5.1 CPU

- `u` is the mean `% Processor Time` over unparked logical processors. `u_core` makes the score SMT-aware: 16 runtime
  threads, one per physical core, give `u ≈ 0.5` but `u_core ≈ 1`.
- CPU_1T requires `k ≤ 2`, where `k` is the number of threads of the top process using ≥ 0.9 of a CPU. With `k > 2`
  the second gets the tag `thread_pool` on CPU_ALL instead.
- Weight `w = 1` for the foreground process tree and for GAME, VR, BUILD and AI processes; `w = 0.5` otherwise. 0.5
  keeps a background spinner below the 0.6 onset, so it only yields the tag `bg_spinner`.
- Corroborators for CPU_1T (they raise confidence, not S): PresentMon CPU busy / F ≥ .9 with GPU busy / F ≤ .75; any
  single logical processor ≥ .95 busy.
- Errors (shown in Explain, no score): WHEA-Logger events (no input yet, §3.1); `% DPC Time` > 10 %, `% Interrupt
  Time` > 5 % [PAL].

### 5.2 Memory and commit

- MEM is physical pressure only: available memory, hard page-ins and compression growth. Hard faults while `P = 0`
  count as file I/O, not memory pressure.
- COMMIT is separate. On this machine commit reached 99.6 % of its limit while available memory stayed at 18.9-35.1 GB
  and pagefile use peaked at 3 %: commit-only pressure, which the advisor maps to free fixes (D4).
- Standby lifetime < 10 000 s / < 5 000 s [PAL] feeds the advisor only.

### 5.3 GPU and VRAM

- Utilisation is stored per engine class (3D, Compute, Copy, VideoCodec, Other; VideoCodec covers engine names
  `Video Codec*`, `Video Encode*` and `Video Decode*`; `Video JPEG*`, `Security*`, `Timer*` and the rest are Other),
  per adapter and per process. The overall utilisation `gpu.util` has up to three sources: PDH's is the busiest
  engine of any class (the Task Manager rule, so the Video Codec and Copy engines too), ADLX's `GPUUsage` and NVML's
  `utilization.gpu` count the graphics and compute work only. Measured on the development PC's graphics card
  (2026-11-22, a hardware HEVC encode with ffmpeg's AMF encoder): PDH Video Codec .85-.91 and 3D .013 against ADLX
  .04-.08; with the encoder saturated, PDH's `Video Codec Engine` read about 196 % on the encode's own instance
  (above the plausible 105 %, so neither that class nor PDH's overall reading reached the classifier; BC-3144) and
  ADLX .06. NVIDIA defines NVML's value as the share of the sample period with a kernel running; the encoder and
  decoder have their own calls ([NVML API reference,
  `nvmlUtilization_t`](https://docs.nvidia.com/deploy/archive/R550/nvml-api/structnvmlUtilization__t.html)). Whether
  ADLX counts a copy engine is not measured *(unverified)*.
- `g` (`GpuSignals::load`, REL-F05) is the highest of the 3D, Compute and Other engines and the vendor library's
  overall reading (ADLX or NVML, `GpuSignals::util_vendor`), so a saturated encoder or copy engine never reads as
  GPU-bound, and a load on no PDH engine class (Vulkan compute, #83: ADLX .97 while PDH's busiest engine read .008)
  still does. PDH's overall reading counts only in a second without any engine class reading (an older row), where
  `g` is the overall reading of every source. Before version 17 `g` was the highest of the overall reading of every
  source and the 3D and Compute engines, so a hardware encode scored the GPU (stored GPU score up to .47 in the
  measurement above; ON from an engine reading of about .92). The idle gate keeps its own measure (§8 a).
- `rb` uses PresentMon data of the presenting GAME process only; during VR the VR app's frame data is ignored (§7.3).
  `rb`, the HAGS bias and the PresentMon coverage terms belong to the render GPU (§4, PG-06), as do the
  quantised-but-limited override and the frame verdict's exclusions (§7.2); the MEM_BW offload rule (i) and the
  COMMIT and MEM_BW `caused_by=VRAM` marks read the discrete card the model held its memory on in its last AI second,
  else the first discrete card.
- VRAM: `v` = local usage / dedicated capacity; `s` = growth of the top GPU process's non-local usage over its
  baseline, divided by capacity. The baseline (`score::NonLocalBaseline`, item 368) is the lowest reading of the
  process's first 30 s as the top GPU process, then lowered by every later level it holds for 30 readings in a row
  (the highest reading of such a run): a game already spilling when the collector starts is judged once its
  non-local usage drops for good, and one low reading (a counter missing for a sample) does not lower it; while that
  process has no stored row (the store keeps the top rows), for at most 60 s [P] after its last one, it keeps its
  baseline and the second has no `s` (BC-471). `spill` holds when `s ≥ .02`, or adapter evicted bytes
  (`TotalBytesEvicted`, not collected yet, §3.1) are rising, or stutter coincides with non-local growth. The `s` arm
  does not hold while dedicated memory is not full (`v < .90`) and the top process computes on at least 4 saturated CPU
  threads [P]: its non-local growth is then the host-side half of a deliberate CPU/GPU split (a partial LLM offload),
  not memory the adapter had to give up (#84). `v ≥ .90` without spill gives only the tag `vram_full`: games and LLM
  runtimes fill VRAM up to their budget by design. Per-process evicted bytes are not used, because per-process D3DKMT
  queries are excluded (LP-6).

### 5.4 MEM_BW (inferred memory bandwidth)

Windows has no DRAM bandwidth counter. MEM_BW is always labelled "inferred", its confidence is at most Medium, and it
turns ON when either holds:

- (i) partial offload, for ≥ 10 s: one process holds ≥ 85 % of dedicated VRAM, AND it has ≥ 4 threads ≥ 0.9 busy, AND
  the dGPU's `g` < 0.6 (§5.3: since version 17 without the Video Codec and Copy engines, so a recording beside the
  model does not hide the offload);
- (ii) CPU inference: an AI-class process has ≥ 8 saturated threads and `u_core ≥ 0.9`.

In both cases CPU_ALL and CPU_1T are marked `caused_by=MEM_BW`. While rule (i) holds, MEM_BW itself is marked
`caused_by=VRAM` of the dGPU (D24, DEC-135): the model does not fit in VRAM, and VRAM capacity is the cause the user
can fix, so VRAM stays the dominant without relying on the tie order. For the stored S̃, MEM_BW is 1 while a rule holds
and 0 otherwise (representation fixed in M6a). An opt-in measured proxy (ETW PMC "deep CPU" mode) is backlog item B1.

### 5.5 Disks

- On the development PC, C: is an NVMe SSD and D: an SMR hard disk ("Games"). Device class comes from the storage
  descriptors.
- `C_obs` for NVMe = max(30-day P99.9 of 5-second throughput, datasheet value). Neither value is available yet
  (§3.1), so the latency term alone scores an NVMe disk.
- Microsoft's ladder for context: < 2 ms excellent, 2-5 ms very good, 6-15 ms good, 16-100 ms poor, 100-500 ms bad;
  10-15 ms per transfer is the I/O bottleneck threshold, and a spike lasting ≥ 1 min counts as a plateau [MS].

### 5.6 Network

- Capacity `C = min(0.6 × PHY rate, learned P99.9 over 10 s, user WAN speed)`. Only the PHY term has a value today:
  the learned rate is not computed and the WAN speed has no setting yet (§3.1; §14, item 3). Output Queue Length is
  ignored (always 0 under NDIS).
- Errors (Explain only): packet errors or discards > 0 [PAL].

## 6. Tags

Tags are a bitset per second. The CPU_ALL tags `ppt_limit`, `tdc_limit`, `edc_limit`, `probable_power_limit`,
`thermal_limit`, `clock_deficit`, `parked_ccd`, `pl1_limit`, `pl2_limit` and `current_limit` are set only while
CPU_ALL has S̃ ≥ .6; the others whenever their condition holds. A condition whose input is not available yet (§3.1)
never holds.

| Tag | Resource | Condition | Provenance |
|---|---|---|---|
| `ppt_limit`, `tdc_limit`, `edc_limit` | CPU_ALL | SDK value / limit ≥ .97 (`tdc_limit` and `edc_limit`: the mapper does not read their inputs, §3.1) | [P] |
| `probable_power_limit` | CPU_ALL | no SDK PPT value in the last 5 s: RAPL package power ≥ .97 × the SDK's PPT limit when it is known; with Intel broker limits (`cpu.throttle`, PL1, PL2) read in the last 5 s never (their own tags; one missing sample changes nothing, N3C-F06); else the plateau rule (inferred, CS-F01, [cpu-support.md](cpu-support.md) §6.3): in a CPU_ALL episode (S̃ ≥ .6) after its first 10 s, for the last 20 s package power within 3 % (coefficient of variation), the package actual frequency ≤ .92 × the episode reference (the median over its first 10 s, from ≥ 5 readings, `tags::EpisodeClock`), `u` ≥ .9 and, when a package temperature and its limit are known, the temperature below the limit − 5 °C; without them Explain says "a power or a temperature limit" (N3C-F09). No constant prior | [P] |
| `thermal_limit` | CPU_ALL | AMD: Tctl ≥ the SDK's cHTC limit, else the model's TjMax of the CPU facts table, − 2 °C for ≥ 3 samples; without either limit never from the temperature alone (CS-F02). A limit outside 50-150 °C (cHTC, Intel limit, TjMax; also a GPU hotspot limit and an NVMe WCTEMP) is no limit and the next source counts (`signals::temperature_limit_c`, N3C-F04). Intel: `cpu.throttle` bit 0 (the processor's own thermal throttling) in ≥ 3 of the last 5 samples; without the broker never | [P] |
| `clock_deficit` | CPU_ALL | package actual frequency (a reading above 0 and at most 20 GHz, `signals::clock_mhz`, as for the episode clock, the plateau rule and the cross scan, N3C-F05) < 0.9 × the episode reference: the median actual frequency over the first 10 s of the current CPU_ALL episode (S̃ ≥ .6), from ≥ 5 readings, set from the episode's 11th second (COOLING-REF, DEC-152). Deterministic online and offline (the state restarts with the episode and on a gap); the reference is stored as `label.clock.reference` (§11.1), which a recompute starting inside the episode takes (N3C-F01). An episode that starts hot has a lower reference, so its deficit is smaller (a documented limitation; X.cooling adds a learned cool-start clock) | [P] |
| `parked_ccd` | CPU_ALL | fewer CPUs unparked than the PC has logical processors, parked CPUs < 5 % busy, `q ≥ 2` | [P] |
| `thread_pool` | CPU_ALL | top process has `k > 2` saturated threads (CPU_1T not allowed) | [P] |
| `bg_spinner` | CPU_1T | saturated thread with `w = 0.5` | [P] |
| `x3d_misplaced` (inferred) | CPU_1T / CPU_ALL | a GAME process presents and uses ≥ 60 % of CPU time, and a CCD without V-Cache is not parked while busy ≥ 2 × the V-Cache CCD, for ≥ 30 s; never without a V-Cache CCD in the inventory (X3D-PLACEMENT; Game Mode off alone no longer sets it, D5 reports it) | [P] |
| `paging` | MEM | `h ≥ 250` pages/s while `P > 0` (available < 10 %; hard faults without pressure are file I/O, §5.2; BC-312) | [P] |
| `compression_growth` | MEM | Memory Compression working set grows ≥ 50 MB/s | [P] |
| `standby_depleted` | MEM | standby < 2 % of RAM | [P] |
| `commit_high` | COMMIT | `c ≥ .9` | [PAL] |
| `pagefile_grew` | COMMIT | the commit limit increased | - |
| `vm_at_cap` | COMMIT | VM working set ≥ 95 % of its cap for ≥ 60 s; the cap is half of the RAM, WSL's default (the `.wslconfig` cap is not read, §3.1) | [P] |
| `power` | GPU | board power ≥ .97 × the cap: the agent's measured limit (`gpu.power.limit`, ADLX manual power tuning, 1-2000 W), else the per-model prior by PCI device id (`inventory::GPU_PRIORS`: 1002:7550 304 W), else no tag from board power (#79; nothing is learned); or the driver's throttle status: an NVIDIA card's clock-event reason SW Power Cap, 0x4 of `gpu.clock.reasons` (item 411, G-04: "the clocks have been optimized to ensure not to exceed currently set power limits", NVML API Reference, R550, read 2026-11-23; an NVIDIA card has no prior, so the reason is its only route to the tag). ADL PMLog's throttle status is not read (§3.1; RDNA 4 does not offer it, GP-03). The prior is the cap at the default power slider (0 %), so while the measured limit is missing (no agent, before its first read, after a failed tuning read until a good re-read) a slider moved from 0 % is judged early (raised) or late (lowered) (`inventory::GPU_PRIORS`, N4-GPUCAP-01) | [P] |
| `thermal` | GPU | hotspot ≥ limit − 3 °C, the limit being the agent's measured one (`gpu.temp.hotspot.limit`, ADLX hotspot range maximum), else the per-model prior (1002:7550 110 °C), each only within 50-150 °C (`signals::temperature_limit_c`); or the driver's throttle status: an NVIDIA card's SW or HW Thermal Slowdown (0x20, 0x40 of `gpu.clock.reasons`, item 411) | [P] |
| `stutter` | GPU | frame-time p99 / p50 ≥ 2 | [P] |
| `encoder_bound` | GPU (VR, streaming) | VideoCodec ≥ 0.90 for ≥ 5 s; never leads to GPU-purchase advice | [P] |
| `vram_bw` | GPU | memory activity (ADL PMLog `INFO_ACTIVITY_MEM`, or NVML's memory utilisation) ≥ 0.8 while GPU is ON | [P] |
| `vsync_quantised` | GPU or CPU | see §7.2 | [P] |
| `vram_full` | VRAM | `v ≥ .90` without spill | [P] |
| `spill` | VRAM | the spill condition of §5.3 holds | [P] |
| `smr_cliff` | DISK (HDD) | a write run ≥ 20 MB/s lasting ≥ 30 s; B0 = P90 write rate over its first 60 s; `W < .3 · B0` and `b ≥ .9` and (write latency ≥ 100 ms or `Q ≥ 4`) on ≥ 20 of the last 30 samples; 249: once started, the run continues through busy (`b ≥ .9`) seconds that still write ≥ 1 MB/s, and a hit needs reads < 5 MB/s | [P] |
| `stutter_disk` | DISK (HDD) | stutter coincides with a read latency ≥ 50 ms of an HDD, whatever process reads (per-process latency needs ETW) | [P] |
| `nvme_thermal` | DISK (NVMe) | the SMART thermal-management T1 or T2 time increases (`disk.throttle.time`), or composite ≥ WCTEMP − 3 °C (WCTEMP is not read, §3.1, so the times alone decide) | [P] |
| `retrans` | NET | retransmitted / sent ≥ 2 % (no input yet, §3.1) | [P] |
| `wifi_degraded` | NET | RSSI < −67 dBm, or PHY < 50 % of its 7-day median (not computed yet, §3.1), while NET is ON | [P] |
| `wan_bound` | NET | throughput ≥ 90 % of the user's WAN rate while NET is ON (that rate has no setting yet, §3.1) | [P] |
| `air_link` | NET (VR) | Wi-Fi tx ≥ 50 Mbit/s during a VR session; otherwise the session is USB Link | [P] |
| `offload` | VRAM, MEM_BW (AI) | AI workload, P on a discrete GPU: `shared_p` (P's non-local GPU memory above its baseline since P was first seen after the last gap: the lowest reading of its first 30 s, then every later level held for 30 s in seconds in which P holds memory on its adapter, `score::NonLocalBaseline`, item 368; the store keeps the two processes with the most GPU memory per card, so a runtime that frees all its GPU memory and keeps running is not seen at 0 and does not lower it, while one whose process ends at an unload starts a new baseline) ≥ 0.5 GB, or P has ≥ 4 saturated threads while `vram_p` ≥ 85 % of the VRAM left to it ([ai-inference.md](ai-inference.md) §4.1) | [P] |
| `prefill` | GPU (AI) | P's compute engine use ≥ .7 and memory activity < .6 ([ai-inference.md](ai-inference.md) §4.2) | [P] |
| `generate` | GPU (AI) | memory activity ≥ .7, or MEM_BW on ([ai-inference.md](ai-inference.md) §4.2) | [P] |
| `wrong_gpu` | GPU (AI) | P holds the most GPU memory, ≥ 0.5 GB, on an integrated GPU while a discrete GPU exists ([ai-inference.md](ai-inference.md) §4.5) | [P] |
| `vram_taken` | VRAM (AI) | `offload` and `vram_others` (the adapter's local memory in use minus `vram_p`) ≥ 1 GB; Explain names the holders by image name ([ai-inference.md](ai-inference.md) §4.5) | [P] |
| `kv_growth` | VRAM (AI) | `offload`, absent at the session's first `generate` second, with `vram_p` ≥ 1 GB above its value then; a drop of 1 GB (model unload) starts a new reference ([ai-inference.md](ai-inference.md) §4.5) | [P] |
| `cpu_split` | MEM_BW, CPU_ALL (AI) | `offload` with P's saturated threads ≥ half the logical processors (every physical core of an SMT CPU) ([ai-inference.md](ai-inference.md) §4.5, AI-D3) | [P] |
| `ecore_misplaced` | CPU_1T, CPU_ALL (inferred) | Intel hybrid part without a V-Cache CCD (N3C-F08); a GAME process presents, is the foreground and uses ≥ 60 % of CPU time; E-class busy ≥ .40 and ≥ 2 × P-class busy; P-class busy ≤ .30; ≥ 50 % of the P-core logical processors unparked; for ≥ 30 s ([cpu-support.md](cpu-support.md) §6.3) | [P] |
| `ccd_split_game` | CPU_1T, CPU_ALL (inferred) | AMD, ≥ 2 CCDs, no V-Cache CCD; a GAME process presents and uses ≥ 60 % of CPU time; every CCD busy ≥ .25 and the least busy ≥ .5 × the busiest; for ≥ 30 s; information only | [P] |
| `pl1_limit` | CPU_ALL | `cpu.throttle` bit 3 (PL1) in ≥ 3 of the last 5 samples; a sample with bit 2 alone counts when package power is within ± 3 % of PL1 (inferred, and worded so in Explain; with PL1 and PL2 within 3 % of each other only PL1 counts, N3C-F07) | [P] |
| `pl2_limit` | CPU_ALL | bit 4 (PL2) in ≥ 3 of the last 5 samples; a sample with bit 2 alone counts when package power ≥ .97 × PL2 (inferred) | [P] |
| `current_limit` | CPU_ALL | bit 5 (current or electrical limit) in ≥ 3 of the last 5 samples | [P] |
| `prochot` | CPU_ALL | bit 1 (PROCHOT) with bit 0 clear in ≥ 3 of the last 5 samples: the board slows the processor; not gated on CPU_ALL | [P] |
| `render_cpu` | CPU_ALL | a RENDER second whose CPU route passed (§4): the rendering programs hold ≥ 50 % of the CPU time on ≥ max(2, 25 % of the logical processors) CPUs | [P] |
| `render_gpu` | GPU | a RENDER second whose GPU route passed (§4): Compute ≥ 50 %, or 3D ≥ 80 % for ≥ 30 s | [P] |
| `render_hwenc` | GPU | a RENDER second whose hardware-encode route passed (§4): Video Codec ≥ 20 % | [P] |
| `gpu_hw_thermal` | GPU | an NVIDIA card's clock-event reasons hold HW Thermal Slowdown (0x40 of `gpu.clock.reasons`): "reducing the core clocks by a factor of 2 or more", an indicator that the temperature is too high (NVML API Reference, R550); HW Slowdown (0x8) is not read, since NVIDIA lists heat, an external power brake, a power draw too high and a performance-state change among its causes | - |
| `gpu_fan_stopped` | GPU | the card at its temperature limit (the `thermal` condition) while its fan reads 0: `gpu.fan.speed` ≤ 0.5 rpm (ADLX; 0 in its zero-rpm mode, which a card at its limit is not in), else, without an rpm reading, `gpu.fan.duty` ≤ 0.5 % (NVML's intended speed) | [P] |
| `gpu_hot_gap` | GPU | the hotspot at its limit (hotspot ≥ limit − 3 °C, from the hotspot reading, not the throttle status) and ≥ 30 °C above the edge temperature (`gpu.temp`; `tags::GPU_HOT_GAP_C`); it describes, GPU cooling judges nothing from it | [P] |
| `pcie_slow` | GPU | GPU ON (cards lower the link while they idle, by design) while the current PCIe link generation or width (`gpu.pcie.gen`, `gpu.pcie.width`, NVML) is below the highest the card and the system allow (`gpu.pcie.gen.max`, `gpu.pcie.width.max`, NVML's `MaxPcieLinkGeneration` and `MaxPcieLinkWidth`, item 411); readings outside generations 1-8 and widths 1-32, or a current value above its maximum, are none | [P] |

Tag codes (bit positions of `label.tags`) are append-only: `ppt_limit` 0 to `air_link` 30 in the order of this
table, then the AI tags `offload` 31 to `cpu_split` 37 (AI-D4: additive, no format change; a build that does not
know a code drops its bit when reading).

CPU support tags ([cpu-support.md](cpu-support.md) §6.3, CS-A4): `ecore_misplaced` 38, `ccd_split_game` 39,
`pl1_limit` 40, `pl2_limit` 41, `current_limit` 42 and `prochot` 43, after the AI codes (DEC-150 added a label reason,
not a tag). `ecore_misplaced` and `ccd_split_game` describe CPU_1T and CPU_ALL; the four others CPU_ALL. `pl1_limit`,
`pl2_limit` and `current_limit` are gated on CPU_ALL S̃ ≥ .6 like the other limit tags; `prochot` is not.

RENDER tags (DEC-172): `render_cpu` 44, `render_gpu` 45 and `render_hwenc` 46, after the CPU support codes. They tell a
CPU render, a GPU render and a hardware export apart by measured use (both `render_cpu` and `render_gpu`: a hybrid
render); a RENDER second of the grace (§4) has none.

GPU tags of item 411 (G-05, G-12; classifier version 19): `gpu_hw_thermal` 47, `gpu_fan_stopped` 48, `gpu_hot_gap` 49
and `pcie_slow` 50, after the RENDER codes. They describe the GPU (its episodes carry them); X.gpucooling and X.pcie
read them (advisor.md §6.2).

`% Performance Limit` and its flags stayed at 100 and 0 in every local sample (power and thermal limiting act inside the
SMU), so they are stored (`cpu.performance.limit`, `cpu.performance.limit.flags`) but create no tag, and Explain does
not show them.

## 7. States

| State | When |
|---|---|
| IDLE | the idle gate fails; no other label is computed, except the tag `bg_spinner` (§6) and a confidence (§9) |
| LIMITED | at least one resource is ON; the record names the dominant resource and the ON-mask |
| CAPPED | nothing eligible is ON and a CAPPED rule holds (§7.2); the reason code gives the kind (vsync, app limiter or spin-waiting limiter) |
| UNCONSTRAINED | ACTIVE, nothing eligible ON, no CAPPED rule |

"Eligible" leaves out the ON resources that the frame verdict excludes (§7.1); they stay in the ON-mask.

### 7.1 Dominant resource

- Dominant = highest S̃ among ON resources that are neither suppressed nor marked `caused_by` a resource that is ON.
  Suppressed and caused resources stay in the ON-mask.
- Ties within .05 resolve in this order: VRAM > MEM > DISK > COMMIT > MEM_BW > CPU_1T > CPU_ALL > GPU > NET. The
  COMMIT and MEM_BW positions are provisional (§14, item 5). A VR second uses the order of §7.3, with CPU_1T after
  the GPU.
- **Frame verdict** (BC-311, LUI-12; DEC-36: GPU busy versus frame time separates CPU-bound from GPU-bound frames).
  With usable frame data (§5.3: the GAME's presenting process, never VR), the frames decide between the CPU and the
  discrete GPU: GPU-bound when `GPU busy / F ≥ .9` and `C / F ≤ .75` (or quantised with G > T), CPU-bound when
  `C / F ≥ .9` and `GPU busy / F ≤ .75` (or quantised with C > T), capped when a CAPPED rule of §7.2 holds on the
  frames. GPU-bound frames exclude CPU_1T and CPU_ALL, CPU-bound frames the discrete GPU, capped frames all three
  (Explain: `excluded by frame timing`). Unlike suppression, a frame-excluded resource is never the dominant, even
  when no other resource is ON: the state is then CAPPED or UNCONSTRAINED. Thresholds [P], from the CPU_1T
  corroborator (§5.1). Without a verdict (no frames, or both sides busy for most of the frame) the scores and the
  tie order decide as before. Live capture of 2026-10-09: a render thread spinning at .97 while the GPU was busy
  .94 of each frame scored CPU_1T 1 and GPU 1, and the tie order labelled 282 game seconds CPU_1T (F3b).

### 7.2 CAPPED, `vsync_quantised` and headroom (M8)

Definitions per second: T = 1 / refresh; F = median frame time; C = median CPU busy; G = median GPU busy − h, where
h is the HAGS bias: a 0.5 ms prior while `WDDM_2_7_CAPS` shows HAGS enabled, calibrated during M8/M10 runs.

The refresh (RD-08, item 408, version 18; `Inventory::display_of`) is the rate Windows ran the display that shows
the foreground window at in that second (`session.display.refresh`), and only without it (seconds stored before item
406, no agent, a failed read, a report older than 15 s) that display's EDID preferred timing (`display.N.mode`). The
preferred timing can say 60 Hz on a monitor Windows runs at 144 Hz (BC-3160): vsync at 144 fps was then no CAPPED
second (F 6.9 ms is no multiple of 16.7 ms); the other way round, a monitor that prefers 144 Hz run at 60 Hz had a
72 fps frame time taken for two periods (`vsync_quantised` on a GPU without vsync). The VRR flag
stays the inventory's. Item 482 (version 20, BC-2640): the preferred timing and the VRR flag are those of the display
that showed the foreground window in that second (`session.display.index`, `display.N.mode` and `display.N.vrr` of
the snapshot in effect), `display.0`'s only without an index; before, one report could judge a second with the
game's display's rate and the primary display's VRR flag. The agent's index and the inventory's display list can
disagree for the time the inventory takes to record a change of the displays (an agent fact change is recorded at
most every 10 minutes, SG3AR-F02): an index the snapshot does not list (a display connected since) reads no display's
preferred timing or VRR flag, as the GAME advice reads no EDID fact for it (R483-F1). The spin-waiting limiter's
display target (below) is the same rate.
The series follows the
foreground window, which is the game in GAME seconds (GAME-FOCUS keeps a game in GAME for at most 5 s behind
another app); a game shown on another display than the foreground window is judged against the foreground's
display, a case no test covers *(unverified)*.

- **CAPPED (vsync)** iff nothing eligible is ON (§7), F is quantised, that is within ±3 % of n·T for an integer n ≥ 1
  in a second without a sync interval of 0 (§14, item 6), and `max(G, C) ≤ 0.85 · T`.
- **CAPPED (app limiter)** iff nothing eligible is ON, F is not quantised, `CPU wait / F ≥ 0.25`, and `G / F < 0.8`.
- **CAPPED (spin-waiting limiter)** (SPIN-CAP, DEC-150) iff nothing eligible is ON, neither rule above holds, the
  frames are not quantised but limited, and the second ends a run of 10 consecutive seconds with usable frame data
  [P] in which: the second's own F is within ±1.5 % [P] of a target period (the display refresh, or a common cap of
  30, 60, 72, 90, 120, 144, 165 or 240 fps; the nearest), its `C / F ≥ 0.9` [P] (the limiter spins on the CPU
  instead of waiting, whatever the CPU wait) and at most 2 % [P] of its frames are dropped (`frame.dropped`; no
  check without the series); at least 8 of the 10 seconds [P] meet the same conditions for that target; and the
  p10 and p90 (nearest rank) of the run's F are within ±6 % [P] of the target. A second without usable frame data,
  an IDLE second or a gap restarts the run. Reason `CAPPED_SPIN`. A CPU-bound game rarely holds its frame time
  within 1.5 % of a round rate for 10 s, so the run separates the two. While the run holds, a spinning second whose
  F missed the target but is within ±6 % [P] of it (an excursion) gets the capped frame verdict (§7.1: the CPU and
  the discrete GPU are excluded from the dominant choice) but not the reason `CAPPED_SPIN`: it is UNCONSTRAINED when
  nothing else is ON, and its headroom stays `1 - max(G, C) / F` (decided 2026-10-15, N3S-F02). A second that
  already holds the vsync or the app-limiter rule keeps that rule. Calibration evidence:
  [../dev/runs/calibration-2026-10-14-game.md](../dev/runs/calibration-2026-10-14-game.md) (a 60 fps cap on a 60 Hz
  display, F p50 16.7 ms, p90 17.6 ms, CPU busy 16.5 ms, CPU wait 0.1 ms, GPU busy 14.4 ms: 53 % of the hour was
  labelled CPU_1T before this rule).
- **Quantised but limited**: if F ≈ n·T with n ≥ 2 and G > T, GPU is ON with S = 1 and the tag `vsync_quantised`. If C
  > T instead, the same applies to CPU_1T or CPU_ALL. A GPU that misses 16.7 ms and is quantised to 33.3 ms is
  therefore labelled GPU, not CAPPED.
- **Headroom** `H = 1 - max(G, C) / F` is stored per second whenever usable frame data exists (§5.3). It drives the
  display advice (a ≥ 120 Hz VRR display would allow up to `1 / (1 - H)` times the frame rate). In a `CAPPED_SPIN`
  second the CPU's busy time is the limiter's spin, so H comes from the busiest other side: `H = 1 - GPU busy / F`, with
  GPU busy as reported (no HAGS bias subtracted, so the gain is not overstated); 14.4 of 16.7 ms gives H ≈ 0.14.

### 7.3 VR rules

While the workload is VR (confidence at most Medium):

- the VR app's PresentMon metrics are ignored for CAPPED, for CPU_1T corroboration and for `rb` (PresentMon sees only
  the 60 Hz desktop mirror, and ASW halving hides GPU limits);
- desktop CAPPED cannot occur; a second with nothing eligible ON is UNCONSTRAINED with the reason `VR_NO_FRAMES`;
- the GPU is scored as in §5.3, without the `rb` term; `encoder_bound` and `air_link` as in §6;
- ties within .05 resolve in this order (REL-F21, version 17, `label::tie_rank_vr`): VRAM > MEM > DISK > COMMIT >
  MEM_BW > CPU_ALL > GPU > CPU_1T > NET. Without a frame verdict, a render thread that spins while it waits for the
  GPU scores CPU_1T as high as the GPU (F3b on the desktop), and the order of §7.1 made CPU_1T the dominant of a
  GPU-bound headset game (F13c). CPU_ALL keeps its place before the GPU; CPU_1T is suppressed whenever CPU_ALL is
  ON, so their order never decides.

Headset-side frame timing is not read: Meta's ASW state, adaptive GPU scale, dropped-frame counts and GPU time could
show a GPU limit that ASW hides, and a VR app that runs at its headset's refresh rate. The report of the M8 VR spike
([../dev/runs/N3-vr-spike.md](../dev/runs/N3-vr-spike.md), 2026-10-16) recommends leaving it out; the decision is open
(U28 in [../dev/PROGRESS.md](../dev/PROGRESS.md)), and these rules stay as above until then.

## 8. Pipeline (per second)

a) **Idle gate.** The second is ACTIVE if any holds: busy ≥ .10; `t ≥ .5` counting only threads with `w = 1`;
   the GPU activity ≥ .15 (`GpuSignals::busy`: the highest of the overall reading of every source and the 3D and
   Compute engines, so every engine counts, the Video Codec and Copy engines too, and a hardware encode or decode
   alone keeps the second ACTIVE for the workload rules; it was `g` before version 17, Explain's line
   `GPU activity`); an app presents ≥ 10 fps; a disk has `b ≥ .2` or ≥ 50 MB/s; a network has `u_net ≥ .1`; MEM
   S > 0.
   Otherwise it is IDLE (§7). Process data is kept every second while ACTIVE and every 10 s while IDLE.
   A second without CPU busy time and without a process section (a collection stall: only `emi`, `nvme` and `power`
   reached the store) cannot be told IDLE, since a missing signal never counts as zero load (§1): unless another
   condition holds it is **unlabelled** and the label series get no value for it (`TickLabel::is_labelled`,
   `record::values`; LV-03, BC-2820). A run of at most 5 such seconds (`SHORT_STALL_SECONDS`, the smoothing
   window) gives every resource a missing score and keeps its hysteresis, so a build stays LIMITED across a short
   stall (LV-SR-03); a longer run is a gap, as seconds the online classifier dropped: the next judged second resets
   the classifier. Off the 10 s grid the store thins an IDLE second's process section; such a second
   is marked as thinned and judged (`SecondInput::processes_thinned`, `pipeline::judged`; LV-SR-01: a PC without
   per-CPU busy time otherwise kept 1 idle label in 10): online the sink marks the seconds it thins, and a replay the
   seconds off the grid without stored rows whose stored label is IDLE with a confidence above 0. Other inputs never
   stand in for the missing section, since GPU, disk or memory readings can still arrive during a stall
   (RND-SR-01). Before, such a second was stored as IDLE with confidence 0. `CLASSIFIER_VERSION` 10 covers this
   change with the BUILD list extension and the RENDER workload (DEC-172); the relabel of DEC-153 rewrites the
   stored seconds of older versions.
   History stored by builds before RND-SR-01 keeps, at that relabel, the IDLE label of a partial stall's seconds on a
   PC without per-CPU busy time: a replay cannot tell them from thinned seconds, and only IDLE at confidence 0
   becomes unlabelled (RND-SR-09).

   Online (M6b, `perfy-collector` `analytics.rs`): the frame sink maps each second of the 1 s group, runs this
   gate on the runtime's supervisor thread and sets it as the keep hint of the second's process rows; the
   second, with the rows the store keeps, goes through a bounded queue (64 seconds, never waited on: a full
   queue drops the second, which the classifier sees as a gap) to the analytics thread, which classifies it and
   sends its record to the writer thread (which it may wait on, never the reverse). The console host and the
   service run it with the native source; replays (`--source replay:<trace>`) run it too, and there the sink
   waits for room in the queue instead of dropping a second, so a replay at maximum speed labels every second.

b) **Workload** (§4).

c) **Smoothing and hysteresis** (DEC-224, item 322). S̃(t) = median of the raw S of t − 2 … t + 2, centred on its
   second, so that a label lines up with the raw curves (a trailing median of the last 5 described the load of
   about 2 s earlier). OFF → ON when S̃ ≥ .6; ON → OFF when S̃ < .4; between the two the state is kept (the
   hysteresis band), with no time hold: a resource is never ON below .4 and always ON from .6. The median alone
   keeps a spike of 1 or 2 s from turning a resource ON. Missing raw S are left out of the median (an even count
   uses the mean of the two middle values); a resource without any raw S in its window is OFF. IDLE seconds count
   as raw S = 0. A tick that does not follow the previous one by exactly 1 s restarts smoothing, hysteresis, run
   counters and open episode runs.
   The label of second t is settled when the input of t + 2 arrives (`pipeline::LOOKAHEAD`): on arrival a second
   advances every state its raw scores read (workload, VRAM baseline, commit window, MEM_BW rules, spin run, the
   AI placement and phase), and its S̃, ON-mask, causes that read the ON-mask, dominant, confidence, tags,
   attribution and episode runs are computed once its look-ahead is there, in input order
   (`Classifier::push`). The end of a run settles the seconds still waiting with the samples that exist (the
   median of t − 2 … the last second): a gap, an unjudged second that is not a short stall, a restart of the
   classifier (new facts, a new configuration or layout), the collector's stop and, when the console host serves its
   pipe after a replay, the trace's last second of the 1 s group (`Classifier::flush`, `LabelEngine::finish`;
   item 332, `analytics::EndTap`). A hold of recording (#88, Settings' Stop recording) settles them too: at the
   hold, the analytics thread is asked to label them once it has classified the last second queued before the hold,
   and it has the writer commit those labels (item 544, `LabelEngine::flush`, `Online::flush_labels`); no second
   follows until the release, so they would otherwise wait for it. The request never makes the runtime wait: on the
   service, an analytics queue that is full at the hold (the classifier more than 64 s behind) refuses its message,
   and the thread still labels them once it has caught up, while recording is held. That flush settles the labels
   only: the open episode runs and the open session go on, and the first second after the release continues them or
   ends them by the merge gaps (§8 d, a session's 60 s), as the same gap without the hold does. The flushed seconds
   keep the labels settled without their look-ahead: after a gap they equal what the gap alone settles, and a release
   with no missed second (Stop then Start recording within the same second) does not settle them again, so on input
   that changes at the hold they can differ from a run without the hold. A suspend leaves them to the first second
   after the resume (nothing reads the store during the sleep). The online classifier therefore writes each label
   about 2 s after its second, which shows the same moment as the trailing median did; the window's live label is
   stale only after 5 s (`LABEL_STALE_US`).

d) **Episodes.** Bounds = the surrounding run of raw S ≥ .4. Shorter than 10 s → counted as a transient, not an
   episode. Same resource with a gap ≤ 15 s → merged. ≥ 60 s → sustained [MS]. Only runs during which the resource
   was ON become episodes.

e) **Causality.**
   - A pagefile disk is marked `caused_by=MEM` when MEM is ON and `h ≥ 250` (never from stored data: no input says
     yet which disk holds a pagefile, §3.1).
   - GPU is marked `caused_by=VRAM` when VRAM is ON and `s ≥ .02`.
   - CPU_1T is suppressed when CPU_ALL is ON.
   - The frame verdict (§7.1) excludes CPU_1T and CPU_ALL, or the discrete GPU, or all three.
   - COMMIT is marked `caused_by=VRAM` when growth of GPU Process Memory `Total Committed` explains ≥ 50 % of commit
     growth (never from stored data: that counter is not collected, §3.1), and `caused_by=VM` when the private bytes
     of `vmmem`/`VmmemWSL` explain ≥ 50 % of it. Growth is measured over the last 60 s (provisional, §14 item 9).
   - CPU_ALL and CPU_1T are marked `caused_by=MEM_BW` when MEM_BW is ON.
   - MEM_BW is marked `caused_by=VRAM` (the dGPU's) while rule (i) holds (D24, DEC-135), giving the chain
     VRAM -> MEM_BW -> CPU that Explain shows.

f) **Dominant and active set** (§7.1), or a CAPPED/UNCONSTRAINED state (§7.2).

g) **Confidence** (§9).

h) **Attribution** (§10).

## 9. Confidence

- Coverage per resource = Σ weight of available signals / Σ weight:

  | Resource | Signal weights |
  |---|---|
  | CPU_ALL | busy .5, queue .2, parking .1, SDK .2 (on an Intel CPU: IntelMSR) |
  | CPU_1T | thread times .6, PresentMon .3, per-CPU busy .1 |
  | MEM | available .4, pages input .3, commit .2, compression .1 |
  | COMMIT | commit / limit .6, commit limit .2, GPU `Total Committed` .1, VM commit .1 |
  | MEM_BW | thread times .4, per-process VRAM .3, dGPU utilisation .2, `u_core` .1 |
  | GPU | utilisation .5, PresentMon .3, ADLX .2 (board power or hotspot, from any source) |
  | VRAM | local .5, non-local .3, PresentMon .2 |
  | DISK | latency .4, busy .2, queue .2, device class .2 |
  | NET | throughput .5, capacity .3, errors .2 |

  The COMMIT and MEM_BW weights are provisional (§14, item 5). PresentMon counts in the denominator only while the
  workload is GAME (PresentMon targets only GAME candidates, and VR frame data is ignored), and for GPU and VRAM only
  on the render GPU (§4).
- Per-second confidence = `coverage · (.6 + .4 · ramp(S̃_dom − S̃_second, 0, .3)) · f`, where `f = 1` if ≥ 2
  independent signals pass onset, else `.8`. `S̃_second` leaves out the suppressed, the caused
  and the frame-excluded resources. A CAPPED or UNCONSTRAINED second has no dominant: its coverage is the mean over the
  resources that were measured, its margin is `.6 − max S̃` instead of `S̃_dom − S̃_second`, and `f = 1`. The confidence
  of an IDLE second is the share of the idle gate's conditions (§8 a) that had an input.
- Episode confidence = mean per-second confidence `· min(1, √(duration / 30 s))`.
- Classes: High ≥ .75, Medium ≥ .5, otherwise Low. Caps: MEM_BW and VR at most Medium (value capped at .74). A second
  whose coverage is too low to support a label gets the reason `LOW_COVERAGE` (coverage < .5, provisional [P],
  §14 item 7).
- The agent's values of a GPU whose edge temperature disagrees with D3DKMT's are stored as invalid samples (STALE,
  then SOURCE_ERROR; [ipc.md](ipc.md) §7.3), so the classifier treats them as missing and advice does not use them.

## 10. Process attribution

- Each second keeps the union of the top 8 processes by CPU time, private bytes, I/O bytes and GPU engine use, plus an
  "other" bucket (CPU time, private bytes and I/O bytes of the rest).
- Inputs: CPU time; GPU engine use per process (PDH), 3D plus Compute; local plus non-local GPU memory per process
  (VRAM); private bytes; I/O bytes.
- Episode share = process consumption / total; processes at ≥ 5 % are listed.
- CPU_1T names the process of the busiest thread; the thread ID is not stored (§3.1).
- DISK: share of the I/O bytes of all processes in the second; the I/O of a process is not split by disk.
- MEM / COMMIT: share of the private bytes (no hard-fault attribution without ETW).
- NET: unattributed (per-process network needs ETW; backlog B2).
- `vmmem` / `VmmemWSL` are labelled VM. The foreground process comes from the agent.

## 11. Stored outputs

### 11.1 Per-second record

Computed online in the collector for every second the idle gate can judge (§8 a), IDLE included, and stored with the
raw data:

| Field | Type | Content |
|---|---|---|
| t | i64 µs UTC | scheduled tick |
| state | u8 | IDLE, LIMITED, UNCONSTRAINED, CAPPED |
| dominant | u8 | resource id, when LIMITED |
| ON-mask | bitset | resources ON |
| S̃ | u8 per resource | quantised median score |
| tags | bitset | §6 |
| confidence | u8 | §9 |
| reason | u8 | label reason code, below |
| workload | u8 | §4 |
| headroom | u8 | H, when usable frame data exists |

Stored form (M6b, `perfy_analyze::record`): the record is a set of series of the sample group `labels` (id 10,
1 s), source `analytics`, catalogued as the `label.*` rows of [metrics.md](metrics.md), written for every second,
IDLE included: `label.state`, `label.workload` (missing while IDLE), `label.reason` (missing without a reason),
`label.confidence`, `label.headroom`, `label.tags` (the bitset as an integer, bit = tag code) and
`label.version` (`perfy_analyze::record::CLASSIFIER_VERSION`, 20 since 482 (BC-2640: the CAPPED tests and the
spin-waiting limiter's target read the preferred mode and VRR flag of the display that showed the foreground window in
the second, `session.display.index`, `display.0`'s only without an index and none for an index the snapshot does not
list, so on a PC with two or more displays the state, reason, headroom, `vsync_quantised` tag and dominant resource of
GAME seconds with frame data and no running rate can change); 19 since 411 (tags only, G-04, G-05, G-12: NVIDIA's
clock-event reasons set the GPU `power` tag (SW Power Cap) and `thermal` tag (SW or HW Thermal Slowdown), which an
NVIDIA card never had, and the GPU tags `gpu_hw_thermal`, `gpu_fan_stopped`, `gpu_hot_gap` and `pcie_slow` are new;
states, roles and dominant resources are unchanged); 18 since 408 (RD-08: the CAPPED tests and the spin-waiting
limiter's display target read the rate Windows ran the display at in the second, else the EDID preferred timing, so the
state, reason, headroom, `vsync_quantised` tag and dominant resource of GAME seconds with frame data can change;
BC-3142: with two or more discrete GPUs `Inventory::render_gpu` picks the card by its load `g`, so the GAME fallback and
the frame-related rules can read another card and seconds can move between GAME and the workloads after it); 17 since
404 (REL-F05: `g` is the highest of the 3D, Compute and Other engines and the vendor library's overall reading, without
the Video Codec and Copy engines, in the GPU score and MEM_BW rule (i), so the GPU score, state and dominant resource of
seconds of every workload can change; REL-F21: a VR tie between the GPU and CPU_1T goes to the GPU, so the dominant
resource of VR seconds can change; the idle gate and the workload rules are unchanged); 16 since 368 (the VRAM `s`
baseline and the `offload` tag's `shared_p` baseline are lowered over the process's whole run by every level it holds
for 30 s, not set over its first 30 s only, so the VRAM score, state, dominant resource and the `spill` and `offload`
tags of seconds with a top GPU process can change; BC-3067); 15 since 322 (DEC-224: S̃ centred on its second and the
hysteresis without time holds, so the state, roles, dominant resource and tags of seconds of every workload can change;
the same raise covers 309, DEC-223: a written-once 1 s reading held across its gap, so that a contended second keeps its
`ppt_limit` tag and its thermal run); 14 since 308 (a drive whose inventory model holds a whitespace run its entity key
collapses gets its class and the tags that need one, so its DISK score, state and dominant resource can change; labels
of machines without such a drive unchanged; BC-2952); 13 since 249 (tags only: the `smr_cliff` write run continues
through busy seconds that still write at 1 MB/s or more, and a hit needs reads below 5 MB/s; AR-08); 12 since #202 (VR
by a compositor's dGPU 3D or Compute share for wired headsets, and the `vr` mapping counted on it; DEC-196); 11
since #200 (VR by SteamVR's server and Virtual Desktop's streamer as well as Meta's runtime, AI by `lms`, `msty-local`,
`sd-cli`, `whisper-cli` and `whisper-server`; workload-coverage.md §6-§7); 10 since DEC-172 (the BUILD list of §4, the
RENDER workload and its tags, RENDER runs of `perfy run --workload render`, rendering programs out of the GAME fallback)
and LV-03 (a second the idle gate cannot judge is unlabelled, LV-SR-01, LV-SR-03 and RND-SR-01 included; §8 a); 9 since
TCTL (FPS-F01, tags only: the Tctl of a second is the Ryzen Master SDK's when it has one, else PawnIO's, and a source
without a value does not erase the other's reading, BC-2740); 8 since PG-06 (with two or more discrete GPUs the
frame-related rules read the card the frames are drawn on, `Inventory::render_gpu`, and the AI rules the card the model
is on; and PG-05, tags only: no V-Cache CCD among groups whose kind is not `ccd`, so no `x3d_misplaced` on AMD parts
with two core types; labels with one discrete GPU and one core type unchanged); 7 since AI-GPU-IDLE (#83: `g` includes
the overall GPU utilisation), AI-OFFLOAD-SPILL (#84: host buffers of a CPU/GPU split are not a spill below full VRAM)
and GPU-POWER-CAP (#79: the GPU `power` and `thermal` tags from the agent's measured limits, else the per-model priors);
6 since CPU-SUPPORT A6 and A7, COOLING-REF and the classifier review's fixes N3C-F04 to N3C-F08, tags only; 5 since
SPIN-CAP; 4 since X3D-PLACEMENT; 3 since GAME-FOCUS and GAME-LOWFPS; 2 since the AI rules and D24; 1 before) on `sys`;
per resource, on its entity (CPU_ALL and CPU_1T on the CPU package, MEM, COMMIT and MEM_BW on `mem`, GPU and VRAM on the
GPU, DISK on the disk, NET on the interface), `label.score.<kind>` (S̃ at 0.1 %, the ratio resolution, instead of a u8)
and `label.role.<kind>` (0 OFF, 1 ON, 2 ON but suppressed or `caused_by` another ON resource, 3 dominant; the dominant
resource and the ON-mask are read from the roles); with CPU_ALL, `label.clock.reference` on the CPU package: the
reference clock of the current CPU_ALL run (`tags::EpisodeClock`, at 0.5 MHz, exact for a median of 1 MHz readings;
missing outside a run and in its first 10 s), which Explain, the cross scan and the cool-start read of X.cooling take
instead of rebuilding it from a part of the run (N3C-F01). As series, the records get the store's crash safety (stage
rows), sealing, day compaction, the raw retention (30 days by default), numeric rollups (a mean role or S̃ per minute)
and range queries without code of their own; the label rollups, episodes and sessions of §11.2 have their own tables.
Top processes are not repeated in the record: they are the stored process rows of the second (§10, storage.md §5).

Label reason codes (u8; distinct from the collector's u16 source `ReasonCode`):

| Code | Meaning |
|---|---|
| `DOMINANT_MAX` | dominant = highest S̃ |
| `TIE_BREAK` | within .05 of another ON resource; resolved by the tie order |
| `SUPPRESSED` | a higher-scoring resource was suppressed or marked `caused_by` |
| `CAPPED_VSYNC` | CAPPED (vsync) rule |
| `CAPPED_APP` | CAPPED (app limiter) rule |
| `VSYNC_QUANTISED` | GPU or CPU ON through the quantisation rule |
| `VR_NO_FRAMES` | VR active without usable frame data |
| `LOW_COVERAGE` | coverage too low for a confident label |
| `CAPPED_SPIN` | CAPPED (spin-waiting limiter) rule (code 9, SPIN-CAP) |

### 11.2 Episodes, sessions, rollups

- Episodes: resource, start, end, sustained flag, tags, confidence, workload, top processes.
- Sessions: workload sessions (GAME, VR, BUILD, AI, …) → episodes → events. When a session ends, a summary is
  stored: duration, limiter shares, peaks, top processes, and fps p50 / p1 for games.
- Implementation (M6b, `perfy_analyze::session`, provisional [P]): every workload except OTHER makes sessions; a
  session holds the ACTIVE seconds of its workload; a gap (IDLE, OTHER or unlabelled seconds) of at most 60 s
  continues it, a longer gap ends it at its last second, and a second of another workload than OTHER ends it at once
  (sessions never overlap); sessions with fewer than 60 seconds of their workload are not stored; an open
  session, like an open episode, ends when the collector stops, or at a replay's last second when the console host
  serves its pipe on (item 332). Summary: seconds of the workload, seconds per
  state, seconds per dominant resource (the limiter shares), the highest S̃ per resource, the mean S̃ per resource
  over its ON seconds with their count (DEC-99 item 5, summary version 2), the images with at
  least 5 % of the session's CPU time (top 8, the "other" bucket in the total), and for GAME the median and 1st
  percentile of the per-second frame rate and the game (GAME-TARGET, item 274, summary version 3): the image of the
  process the GAME label named in most of the session's seconds (`WorkloadTagger::game_target`: the process the rule
  tested as the foreground for a user mapping or a presenting streak, GAME-FOCUS included, else the PresentMon target
  when the second has frames; none for Game Mode alone, which names no process, SG4-F04), ties to the first image by
  lower-case name, none when no second named one. The advisor names games from it, not from the busiest program,
  which a build running beside the game can lead ([advisor.md](advisor.md) §6.2). D-15 (item 391, summary version
  4): for GAME also the number of CAPPED seconds with a frame rate and their median frame rate (nearest rank, none
  when the count is 0), the frame rate a frame cap or vsync held, which the whole session's median mixes with its
  uncapped time; GAME.display decides from it ([advisor.md](advisor.md) §6.2). Summaries stored before carry no
  such figure: not measured, never zero.
- Storage (M6b, `perfy_store::labels`): tables `episode` (resource kind, entity key, start, end, sustained,
  tags, confidence, workload, classifier version, top images) and `workload_session` (workload, start, end,
  seconds, version, summary blob), written by the analytics thread through the writer thread and committed with
  the next stage row (a crash loses at most the rows of the last stage interval, which the restarted classifier
  could not finish anyway), or before a seal that stores their ticks (BC-2500), or, at the end of the input that a
  replay host names, by a flush that the analytics thread queues after the end's records (item 332: no tick follows,
  so no stage row would); kept forever unless the history size in Settings bounds the whole history. The kill harness
  checks that the stored rows are exactly those queued before the committed frames.
- Label rollups (L1 = 60 s, L2 = 3600 s): seconds per state × dominant × workload; ON-seconds per resource; seconds per
  tag; mean confidence; classifier version; since D-17 (item 391, blob version 2) the seconds of two overlaps that
  the other counts cannot give, each a tag and a resource role in the same second: `air_link` with a network
  interface ON (VR.airlink) and `ecore_misplaced` with CPU_1T or CPU_ALL dominant (GAME.ecores). The advice shares a
  bucket's overlaps among its workloads as it shares its tags; rollups stored before carry none (not measured, never
  zero), and the two items then keep their two shares of the whole workload time ([advisor.md](advisor.md) §6.2).
  Retention by default ([storage.md](storage.md) §10; the history size in Settings changes it): raw 30 days, L1 365
  days; L2, label rollups, events, episodes and sessions forever. The labels therefore outlive the raw data there.
  Implementation (M6b): `perfy_store::label_rollup`, built by the daily job from the stored per-second records
  (by default both levels are kept forever, L1 included: about 20-40 B per non-empty minute, some 30 KB per active day
  and 11 MB per year at most *(estimate)*; version 2 adds 1 B per non-empty bucket and about 3 B per overlap it holds);
  raw retention waits for
  them ([storage.md](storage.md) §10).
- The classifier is versioned. The offline recompute over raw data uses the same code and records its version.

### 11.3 Relabel after a classifier change (RELABEL, DEC-153)

After an upgrade that raises `CLASSIFIER_VERSION`, the collector relabels the stored seconds of an older version from
the stored measurements, in the background: newest first, at below-normal priority within an extra CPU budget, paused
under load and on battery, resumed after a restart. Advice, Timeline and Compare then read today's rules.

Status: implemented 2026-10-15 (RELABEL); it runs in the installed service (its relabel to classifier version 7: check
a of [review-notes/live-audit-0.1.448-2026-11-01.md](review-notes/live-audit-0.1.448-2026-11-01.md)).

- **Which seconds.** A second of a sealed block of the `labels` group whose `label.version` is below
  `CLASSIFIER_VERSION`, or missing while `label.state` is present. Sealed blocks only: the older seconds of the open
  block (before the upgrade's restart) are relabelled after their seal, at most 4 h later. Raw retention bounds it
  (30 days by default): older days keep their label rollups, episodes and sessions with their version. A second whose
  inputs are gone (no stored tick of the analysed 1 s group, or its block quarantined) keeps its label and version, and
  so does a second of a process block of the analysed group that does not decode, stored or moved to quarantine (item
  513, L3, BC-977, BC-3401: its process rows are unknown, and the replay would read it as a second without
  processes; `recompute::NotRead`, `recompute::undecodable_blocks`), a second of a stored block of the analysed group
  in which the samples of a series whose values can change the labels do not decode (item 528: the series would read
  as missing; `Layout::feeds_labels`), and a second off the IDLE grid without stored process rows whose stored
  `label.state`, or `label.confidence` while its state is IDLE, does not decode (item 528: whether the store thinned
  its rows, RND-SR-01, is unknown). A block of the analysed group whose ticks row does not decode has no second the
  replay can read, so its seconds keep their labels too; a block
  left with such seconds is recorded in `job_state` (`relabel/kept/<block start µs>/<tick count>` = the version; a
  compaction that changes the block makes it pending again) and not tried again for that version. A block that
  cannot be planned is recorded the same way. The relabel adds no tick: a second the online classifier did not
  label (queue full) stays unlabelled.
- **Unit and order.** One sealed block of the `labels` group (a day block after compaction, otherwise a 4 h block),
  newest first, one transaction each. The recent weeks, which Advice weights most, are right first.
- **Replay.** The label engine of the offline recompute (§12, `recompute.rs`) over the stored inputs, streamed in
  slices of 30 min with one short read view per slice (an open read transaction would keep the WAL from being
  checkpointed); no view is open while the relabel paces or pauses: the block's old chunks are read in batches of
  about `relabel::OLD_CHUNKS_READ` (4 MiB), each in its own view that first finds the block's ticks row unchanged,
  and its `label.version` chunk the one the plan read with the block (item 604: otherwise the block is listed
  again, so no batch is read from the state after another rewrite of the block),
  and each view is dropped before its chunks are patched (N3R-F02, N3R-F01; item 574: the chunks of an ordinary
  block take one view, and the plan holds at most `relabel::OLD_CHUNKS_HELD`, 25 608 248 bytes, of old chunks at
  once, where reading every chunk in one view held up to about 278 MB with 26 label series at their caps). The plan
  keeps the decoded sealed blocks of each series' last read from one slice to the next (item 260, P-F20;
  `perfy_store::kept_blocks`, at most `relabel::KEPT_BLOCKS`, 32 MiB, dropped at the replay's end and freed by an Advice
  evaluation that takes the read turn, item 563): a slice whose rows hold the same bytes as a kept block uses it instead
  of decoding the 4 h block or the day chunk again, so a block is decoded once per plan, not once per slice. The rows
  are still fetched in each slice's own view, and decoding is a function of their bytes, so the plan is the same (test
  `a_plan_with_kept_blocks_equals_a_plan_that_decodes_each_read`); the marks and the transaction of the rewrite do not
  change. Measured on the reads alone (`slow_bench_relabel_reads_of_a_day`, release, 200 series of a 1 Hz group, 30 min
  slices): 4 h blocks 1.54 s before, 0.63 s kept (peak 4.5 MiB); a compacted day 10.8 s before, 0.99 s kept (peak 25.3
  MiB). Process blocks are still decoded per slice. It starts at a warm-up W = block start − 1 h (or the first stored
  second), labels the block, then continues on sealed data (the tail, at most 24 h) until every episode run and workload
  session that began at a relabelled second of the block has ended (one that began at a second of the current version is
  not the block's and is not waited for, N3R-F10), or no second came for longer than the two merge gaps (76 s: the next
  second ends them, as the collector's stop did). Only the seconds with a stored label are stepped: a second the online
  classifier did not label (its queue was full) was a gap for it. A change of the stored `label.version` across a gap in
  the seconds is a restart by another build (an upgrade): the replay ends its episodes and its session there, as the
  online classifier did at its stop; a change without a gap is a later block the relabel already rewrote (newest first)
  and continues the replay. The stored `label.clock.reference` values are not read (an older build wrote them, or none):
  the replay rebuilds the reference from what it sees. A block whose tail reaches unsealed data while an episode or
  session of the block is open waits for the next seal (the worker plans it again once the seal marks moved; a block
  merged into its day block meanwhile is no longer waited for, so the pass ends, N3R-F10); older blocks go first
  meanwhile.
- **Determinism.** A relabelled second equals what the online classifier of this build writes when it runs over the
  same stored inputs from W on (each second settled with the two after it, as online; the replay reads on past a
  block until its older seconds are settled). Every state behind a per-second label is at most 300 s deep
  (smoothing, hysteresis,
  the 60 s windows, the AI absence of 300 s), except two tied to a run that began before W and still lasts at the
  block start: the CPU_ALL reference clock (`clock_deficit`, the plateau rule) and the spin-limiter run (DEC-150),
  which the replay rebuilds from W. The non-local baselines of the VRAM `s` and of `offload` (item 368) also reach
  back to the start of their process's run: a lower level the process held before W lowered the online baseline,
  not the replay's, so a relabelled second can read less `s` or `shared_p` than the online one did (the 30 s start
  baseline before version 16 had the same limit for a process that started before W). Episodes and sessions belong to
  the block of their start; the tail gives their end. The store records neither a collector restart nor a restart of the
  analytics engine; the replay reads them from its episodes and sessions, and only at a gap of the stepped seconds (item
  607's review, BC-3721; item 627, BC-3730; `relabel::Restarts`). The online classifier merges two runs of one key
  (sessions: the workload; episodes: the resource and the entity) separated by at most its merge gap (60 s, 15 s),
  except where it ends them: its stop ends the episodes and the session; a restart of its engine (an inventory snapshot
  that changes the facts, the LE-02 rebind, a configuration reload, the restart after a caught panic) ends the episodes
  and keeps the session. So two stored rows of one key, the second starting after a gap of the stepped seconds and at
  most the merge gap after the first ends, show an end in that gap. Split sessions show a stop: the replay ends its
  episodes and its session there, as at a version change. Split episodes under a session that goes on show an engine
  restart (seconds the online queue dropped at the restart make the gap): the replay ends its episodes there and
  continues its session. A split shows one restart, at the first gap after the earlier row's end, so seconds dropped
  within the merge gap after a stop (the load of a start) do not read as a second stop. A gap the online classifier
  continued (seconds it never got, a stall of the inputs) shows one row across it and is continued by the replay too. A
  stored row across the gap (begun at or before its last second, ended after the next one) shows that the online
  classifier went on there (item 626, BC-3721): an episode across it, that its engine did not restart, whatever the
  split rows show (a short switch to another workload in the gap or right after it ends the session and begins a new one
  of the same workload within 60 s, which the replay's session tracker does too; test
  `a_short_switch_of_workload_after_a_gap_is_not_a_stop`: before the fix the replay cut the live episode in two at
  the gap); a session across it, that the collector did not stop. A crash writes no row, so no split shows it: the
  replay finds its tail instead (Look-ahead, below), and a gap right after a crash's tail shows a stop unless a row is
  across it, stored or held open by the online classifier (an unlabelled run cut by its length inside a run of ticks
  is no crash's tail, below). The online classifier writes an episode or a session only when it ends, so a row it
  still holds open is in no stored row: after each message, its thread notes the start of its open session and the
  earliest start of its open episodes in two atomics shared with the relabel worker (`relabel_worker::LiveLoad`,
  `note_open`; it never waits for the relabel), and each plan reads that note, then has the writer commit what its
  queue holds, and only then opens its first read view. The plan gives the read turn back for that commit (no view is
  open yet) and takes it again before the view, so a writer slow to commit never holds an Explain or an Advice
  evaluation behind the relabel for that commit; the flush is queued without waiting for room in the writer's queue
  (`try_flush`, asked again every 100 ms while the queue is full, BC-2203), and the wait for room and for the commit is
  at most 30 s in all, after which the plan is a transient error. The full-disk check before each block also runs
  without the turn (at most 10 s in all), and the one writer request made with the turn held, a series registration
  inside a replay step (views are open), is queued the same way and waits at most 30 s in all, the wait for room
  included (item 626's fourth review, BC-2203: the check, then made with the turn held, and the registration made a
  blocking send to the writer's bounded queue before their time-outs started, so while the queue was full the relabel
  held its turn with no time limit; test `a_writer_slow_to_answer_the_full_disk_check_does_not_hold_the_read_turn`).
  A row that the note no longer shows open was queued before the note, so the
  flush commits it and the plan reads it; a row open since the last stepped second before a gap, or earlier, is across
  that gap (a row opened during the gap is not; item 626's second review, BC-3850). A noted row counts only when it
  starts after the analysed group's last stored tick when the process started (`relabel_worker::stored_floor`, read
  from the writer before its thread starts: its last tick in the open block, or the last microsecond before its
  sealed-until mark): with the wall clock behind the stored records at the start (a reset CMOS clock before Windows
  Time corrects it, a date set back), the online classifier labels ticks that the writer refuses and holds rows that
  begin before the stored data, and such a row, counted as across every gap after its start, hid every stop and
  engine restart of the stored runs while it stayed open, so the plans joined rows across crashes and restarts and
  stored a restart's part twice where it lay in a current block (item 626's fourth review, BC-3861; tests
  `an_open_row_that_starts_at_or_before_the_stored_data_does_not_count` and
  `a_row_held_open_from_before_the_stored_data_does_not_keep_the_block_pending`). The analytics thread gives every
  open episode start and the floor applies before the earliest is taken (`LiveLoad::note_open_starts`), so an episode
  held open from before the stored data does not hide one opened after the floor on stored ticks (item 626's fifth
  review, BC-3862: the earliest of all was taken first, fell at or before the floor, and no episode counted while the
  early one stayed open; test `an_episode_held_from_before_the_stored_data_does_not_hide_one_opened_after_it`). The
  floor is the open block's last tick after a crash, whose staged ticks are replayed into the open block, and the
  latest time when the sealed-until mark cannot be read, so that no open row counts (test
  `the_floor_is_the_open_blocks_last_tick_or_the_latest_time_when_the_seal_mark_cannot_be_read`). A row open on the
  stored timeline starts at a tick of this process that the writer accepted, so after the floor. On the service the
  case arises under a session that does not pause the relabel (VM, MEDIA, AI or BUILD; a GAME or VR second pauses it
  for 70 s); its tests drive the plan directly, with a GAME session from the F10d fixture, the rule being the same for
  every workload: `a_session_held_open_across_a_crash_tails_gap_makes_the_plan_wait` (before the fix the session open
  across two dropped seconds and a stall of the ticks past the block was cut at the gap and the plan completed, so the
  live row written when it ended was deleted by the rewrite or stored beside the cut row, where the plan now waits for
  it), `a_row_held_open_since_the_last_second_before_the_gap_is_across_it`,
  `the_worker_reads_the_rows_held_open_before_it_flushes_the_writer` (the worker over the same store: the block stays
  pending with the note, and is rewritten without it, or when the note is read after the flush),
  `a_writer_slow_to_commit_the_live_rows_does_not_hold_the_read_turn`,
  `the_flush_for_the_live_rows_is_bounded_on_a_full_queue` and
  `a_writer_that_does_not_commit_the_live_rows_makes_each_plan_transient`. A rule on the gap's length was not used
  instead: the service's first restart after a failure waits 5 s, but a stall of the inputs can last longer, so such a
  rule would still read a long stall as a crash. At a crash's stop, the rewrite also stores the episodes and the
  session that the crash lost: the session ended at its last labelled second,
  the episodes at its last stored second, as the replay's engine settles the tail's two look-ahead seconds at the
  stop (the episodes count those seconds, which have no stored label; item 626's review) (test
  `a_relabel_after_a_crash_at_the_block_boundary_stores_no_row_twice`, which asserts both ends: before the fix the
  replay continued them across the crash, and with the next block current the restart's 23 minutes were stored
  twice). Where the replay continues a row across a restart that the rows do not show and the online classifier began
  another row of the key past the block, the rewrite replaces that row when the replay's row contains it (starts at or
  before it and ends at or after it; item 626, `perfy_store::relabel` `delete_replaced_rows`): its seconds were stored
  twice before. A row past the block that runs on past the replay's row stays, so that none of its seconds is lost,
  and so does a row that starts in the block, has a second past its last tick (ends after the last tick + 1 s, the
  end of the block's last second) and runs on past every replay row of its key (item 607's rule, corrected on
  2026-12-28 and 2026-12-29, BC-3720, below); each stays beside the replay's row, its seconds up to
  that row's end stored twice. A plan reads
  these rows once, with one search of each table over its end index (each row that ends after W, as the rewrite's
  delete reads the rows that end after its first run's start), and keeps at most 65,536 per table
  (`relabel::ROW_SPANS_MAX`, 2 MiB each as read), those that end first in `[W, tail limit + 61 s)`. It holds them for
  the replay as three sorted arrays of 8-byte values per table, 32 bytes a row, and a bit for each of a row's two
  nodes of the tree (item 613, BC-3857: a node without a start is told from one at `i64::MIN`, which the earlier
  `i64::MIN` for none confused at a gap whose next second is `i64::MIN`, a case only the generated tests give):
  2 113 536 bytes per table at the bound, 4 227 072 for both; building them takes 40 more bytes a row of one table,
  2.5 MiB at the bound, freed before the replay begins; item 629, BC-3736, test
  `the_restart_rule_holds_32_bytes_and_two_bits_a_row`), and answers each gap of the stepped seconds
  by binary searches over them: the latest start of each row's key within the merge gap after the row's end is
  computed once, and a gap reads the largest of those of the rows that end in its window in a maximum tree (item 629,
  BC-3723). The scan before it read every stored start up to the merge gap past each gap, so a crafted store of dense
  sub-second ticks (each a gap) beside 131,072 rows cost about 100 s of CPU per plan (estimated). Test
  `a_plan_over_dense_ticks_beside_many_rows_reads_a_bounded_number_of_values_per_gap`: 900 ticks 1 ms apart beside
  20,000 rows of each table, 92 values read per gap where the scan read 100,000; the answers are the scan's (test
  `the_restart_rule_answers_each_gap_as_the_scan_did`, 30,000 random cases of 32 gaps since item 613, 3,000 before,
  and 3,000,000 run once on 2026-12-29; the generator gives gaps whose next second is `i64::MIN`, and
  `a_row_without_a_later_start_of_its_key_is_told_from_one_at_the_earliest_time` pins the case). The cases the rows
  do not show, and what each costs:
  - An engine restart without a gap (a caught panic, `Worker::restart`; the LE-02 rebind, `Worker::rebind`; a change
    of facts; a configuration reload): the replay continues the episodes the online engine ended there, and the
    rewrite replaces the online rows of each key that its row contains (past the block) or overlaps (in the block,
    where the online row ends at or before the block's last tick + 1 s or the replay's row ends at or after it) with
    that one row: one episode where the online store had two, each second past the block in the replay's row (tests
    `an_engine_restart_at_a_gap_of_dropped_seconds_keeps_the_live_session` and
    `a_relabel_after_an_engine_restart_without_a_gap_past_the_block_stores_no_row_twice`; before item 626 an online
    episode begun past the block was stored twice). An online episode past the block that ends after the replay's
    (the restarted engine ending it later) stays beside it: its seconds up to the end of the replay's row are stored
    twice (read in the code, not run). So does an online episode that starts in the block and ends past it after the
    replay's row of its key (the warm replay's run ended before the cold online one): before the correction of
    2026-12-28 (BC-3720) the rewrite deleted it on the overlap alone, and the replay's later row of its key, which
    starts past the block, is not inserted, so its seconds past the replay's row were in no row while the next block's
    labels, current and never relabelled, still showed them (test
    `a_current_row_that_runs_on_past_the_block_and_the_rewritten_row_stays`: a VRAM episode of 23:30 to 00:40 against
    a replay's row of 23:30 to 23:58 lost 42 minutes before the fix). An inventory snapshot is replayed, so its
    restart also happens in the replay.
    At the other restarts the online engine began a cold classifier (`LabelEngine::finish` replaces it: smoothing,
    hysteresis, the run counters, the VRAM baselines and the memory-bandwidth rules start again), where the replay's
    goes on warm: the labels after the restart can differ for up to 300 s, and the VRAM `s` and the spill and offload
    tags of a process that runs on for the rest of its run (labels of a warm classifier; item 627's review). The
    same holds for an engine restart at a gap of dropped seconds where no episode was open: no split shows it, and
    the replay resets at the gap only what the classifier resets at any gap, keeping the VRAM baselines and the
    memory-bandwidth rules.
  - A stop that no row shows: the restarted classifier began no row of a key open at the stop within the merge gap
    (60 s for sessions, 15 s for episodes), or the split rows are past `ROW_SPANS_MAX`. The replay continues its open
    rows across the stop; its session tracker ends the session at its last second of the workload when another
    workload or 60 s without it follows, the end the stop gave it. Where the restarted classifier began a row of the
    same key later (a workload whose rule takes longer than the merge gap from a cold start), the replay's row joins
    the online rows of the stop and of the restart, over the seconds of both and the stop's gap (rows joined across a
    stop; test `a_relabel_past_the_row_bound_stores_no_row_twice`: before item 626 the restart's rows past the block
    were stored twice); an online row that runs on past the replay's stays beside it (a row stored twice up to the end
    of the replay's row; read in the code, not run). The replay keeps across the gap what the classifier keeps at a gap
    (the VRAM baselines, the memory-bandwidth rules), where the restarted online classifier began cold: the labels
    after the stop can differ, for up to 300 s and longer for the VRAM baselines (labels of a warm classifier). A
    session that ends at the gap's first second, with another of its workload begun within 60 s after the gap, reads
    as a stop, although a switch of workload during dropped seconds ends it at that second too; an episode or a
    session across the gap overrules it (the case of a short switch, below).
  - A crash whose tail the store does not hold (its last labels committed with their seconds, or the seconds lost with
    them): as a stop that no row shows, above (the replay's rows of the episodes and the session open at the crash
    join those the restarted classifier began, or end where their workload or resource did).
  - A drop in the last seconds of a run, followed by a gap of the ticks, reads as a crash's tail (Look-ahead, below):
    with no row across the gap, stored or held open (no episode or session open there), the replay starts a cold
    engine there, where the online classifier went on (labels of a cold classifier, for up to 300 s and longer for
    the VRAM baselines). A row across the gap that ended before the plan and lies past `ROW_SPANS_MAX` (more than
    65,536 rows of its table ending earlier in the window) is not read, so the gap reads as a stop: the replay cuts
    its rows there, and the rewrite deletes the live row that its cut row overlaps in the block, so the live row's
    seconds after the gap are in no row (read in the code, not run). A plan whose
    writer does not commit within 30 s (a long daily job) is a transient error, and a block that meets 3 in a row is
    skipped until the service restarts, as at a registration that times out.
  - The wall clock behind the stored records when the service starts: the rows the online classifier holds open from
    before the stored data do not count (Determinism, above), so the gaps of the stored runs read as from the stored
    rows alone. The writer stores those rows when they end, over seconds whose ticks it refused (open, BC-3861).
  - An unlabelled run longer than 76 s inside a run of ticks (the online queue dropped it, the collector went on) is
    stepped as a tail (Look-ahead, below) but is no crash's tail: the replay reads no stop after it and keeps its
    classifier warm across the gap, as the online one did (item 626's review, BC-3730; test
    `a_long_drop_inside_a_run_of_ticks_is_not_a_stop`: before the fix it read as a stop and the replay started a cold
    classifier there, so with the game spilling into non-local VRAM after a 100 s drop, all 800 labels after it
    differed from the live ones). Its two look-ahead seconds settle the two seconds before the drop with more samples
    than the online classifier had, and the episodes open there end 2 s later than the online ones (they count those
    seconds, which have no stored label; the test asserts this end).
  - A gap followed, after a short run of another workload, by a session of the workload that the switch ended, with no
    episode across the gap (none open, or each ended before it): it reads as a stop; the replay ends its session
    there, as the switch did, and starts a cold engine (labels of a cold classifier, as above).
  - A row that ended before an earlier gap within its merge gap of a stop (a key idle in the seconds before the
    stop, with seconds dropped just before it) shows its split at that earlier gap: the replay ends its rows there,
    and again at the stop that the other rows show (a row cut: the replay's row of the seconds between the two gaps
    is stored apart).

  Tested: relabelling
  an aged copy of a store gives the live store's labels, episodes, sessions and rollups exactly (§14). Further
  limits (N3R-F13):
  - The replay uses the `[analytics]` app map in effect when the block is relabelled, not the one of the recording
    time; a reload during a pass gives the blocks before and after it different maps (§14 open item 3).
  - The layout binds the series stored in `[W, block end)`; a series that first appears in the tail is not bound,
    so only the ends of the block's episodes and session can differ from the online classifier's.
  - Each block has its own warm-up: an episode or session across a block boundary is rebuilt from the W of each
    side. With the states deeper than 300 s named above, the two replays can differ and leave overlapping or split
    rows at the boundary.
  - The oldest block within raw retention has no warm-up (the inputs before it are gone), and the older-version
    rows of the day deleted before it that run into it stay next to the new rows.
  - An episode or session that began at a relabelled second and still lasts when the tail reaches its 24 h limit
    (`relabel::MAX_TAIL`) is ended there by the rewrite, which deletes the stored row that starts at the same second:
    the store then holds the shorter row, with a summary of the part up to the limit, and nothing writes the rest
    again (the later blocks hold no relabelled second). Before item 607 this applied to the rows of an older version
    only. Since item 607 it also applies to the rows of the current version of a block whose seconds are relabelled
    because their `label.version` chunk was moved to quarantine: a finished live row longer than the limit is
    replaced by the shorter one (where both were stored before), and a row the live classifier still runs is stored
    again by it when it ends, next to the shorter one (read in the code, not run; no fixture holds a row that
    long).
  - A dropped second (queue full) at the boundary with a newer block already relabelled reads as a restart (a
    version change across a gap) and ends the replay's episodes and session there; the online classifier continued
    them.
  - Look-ahead (DEC-224; `label_feed`): a stored second without a stored label was dropped by the online queue (a
    gap for the classifier) or was waiting for its look-ahead when the collector crashed. The store records
    neither, so the replay, the relabel and Explain's recompute alike, tells them apart by the run of the
    seconds: unlabelled seconds right after a labelled one that end their run of consecutive seconds are a
    crash's tail, and the first two are stepped as look-ahead only (their labels are not written, as online);
    unlabelled seconds that a labelled one follows in the run are a gap, and an unlabelled run longer than 76 s
    (`label_feed::RUN_END_SECONDS`, the relabel's silence; Explain reads that far past its look-ahead) is
    stepped as a tail whatever follows; inside a run of ticks it is no crash's tail for the relabel's restart rule
    (`label_feed::Fed::crash`; Determinism, above). A drop in the last seconds of a run, at any gap after it, reads
    as a crash's tail, so the replay settles the seconds before it with more samples than the online classifier did,
    and the relabel reads a stop at that gap unless a row, stored or held open by the online classifier, is across it
    (Determinism, above). A second
    the idle gate cannot judge has no label online either and is stepped, so a short stall (LV-SR-03) carries the
    state across in the replays as online. A labelled second of a stored `label.version` block that does not decode
    (item 528, BC-977) is stepped, its version unknown, as Explain steps every second of a store without the series:
    the online classifier stepped each second it labelled, and reading such a second as one without a label made a
    warm-up in that block a gap (test `an_undecodable_version_chunk_in_the_warm_up_is_stepped_as_labelled`: F10d's
    04:00 block relabelled alone, with the 00:00 block's version chunk undecodable, differed from the live labels in
    18 of its 1397 s before; Explain's `explain_steps_the_seconds_whose_label_version_does_not_decode`). The labelled
    seconds are those the label group's ticks row of the block lists, which still decodes when only the chunk does
    not; a second without a tick there (dropped by the online queue, or after the block's last tick) is a gap or
    look-ahead by the rule above (528-correctness-2, BC-3403: stepping every second of the block's span turned a
    stored UNCONSTRAINED second into LIMITED, test
    `explain_treats_a_dropped_second_in_an_undecodable_version_block_as_a_gap`). When the ticks row does not decode
    either, every second of the block's span is stepped. A restart within such a block is not seen. The planned
    block's own label rows always decode, or its plan fails (Failure isolation, below).
  - An Explain of one of the newest 2 s is provisional: its stored label is not written yet, and the recompute
    settles it with the seconds that exist.
  - A new layout (LE-02) or a new `[analytics]` configuration settles the online classifier's waiting seconds with
    fewer samples and restarts it, as at a stop; the replays do not see these restarts and settle those seconds
    with their full look-ahead.
  - A panic in the analytics worker after a label was settled and before it was written keeps it for the restart
    (BC-3029), but a panic while a second is being settled (`Classifier::settle`) or while the worker writes the
    labels of one call loses those labels: the worker then settles its waiting seconds and restarts the
    classifier, the store holds the lost seconds as dropped ones, and the relabel reads them as a gap, so its
    labels of the four or five seconds around them can differ from the online ones; Explain steps the explained
    second itself.
  - A process block of the analysed group that does not decode, stored or moved to quarantine (item 513): its
    seconds get no input (`recompute::NotRead`), so a replay whose warm-up or tail reaches into it steps over them
    as over a gap, and the seconds after it are labelled with less history. The episodes and session that began at
    a relabelled second before it end at the last second read (after the 76 s silence), and no row covers its kept
    seconds: the online rows that ran on into them start at a relabelled second and are replaced (N3R-F03), so
    Sessions & events and Advice's session figures lose the kept part (test
    `an_undecodable_process_block_keeps_its_labels_and_the_rest_is_relabelled`: F10d's GAME episode and session end
    at 04:00, where the live ones ran to 04:23). The daily job's process step moves a block that does not decode to
    quarantine when it reads the block's completed day, and its compaction makes the kept label block pending
    again: the next pass leaves the same seconds out and records the day block as kept (test
    `a_quarantined_process_block_keeps_its_labels_after_the_daily_job`). The quarantine keeps no group: a
    quarantined block at a start where the analysed group has a stored block is another group's, one at another
    start counts as the analysed group's (process rows come from the 1 s group alone).
  - Known limit (security review recompute-2, BC-3700): a stored row that begins at a second such a block leaves out
    stays (N3R-F03), also when it runs on past the block into seconds that are relabelled. The replay starts there with
    nothing open, so its own session or episode begins at a relabelled second and is stored beside the older row: those
    seconds lie in two rows for good, and the readers that add rows up count them twice. Leaving the replay's rows out
    where a stored one covers them needs to know which stored rows stay, and a row that begins before the replay's
    first second is not read by it: taken as staying by mistake, it is deleted by the plan of its own block, and the
    relabelled seconds are in no row. A second counted twice, beside a damaged block and after a classifier raise, was
    chosen over one that is lost. Test `a_relabel_after_a_kept_block_leaves_no_relabelled_second_without_a_row`: F10d
    with the 00:00 process block undecodable keeps the older GAME session to 04:23 and stores its own from 04:00.
  - A stored block of the analysed group in which the samples of a series whose values can change the labels do not
    decode (item 528, BC-977) is such a block too for the relabel: its seconds get no input (`recompute::NotRead`, the
    replay steps over them and the relabel keeps their labels), with the same consequences for the replay and the
    rows (test `an_undecodable_sample_chunk_keeps_the_labels_of_its_block`: F10d's 04:00 block with its
    `frame.time.p50` chunk undecodable keeps the labels of its 1397 s; before, the series read as missing and the
    relabel rewrote them: the state of all 1397 s changed, measured on 2026-12-20; undecodable `cpu.busy` chunks
    changed their confidence). Every series the classifier reads can change the labels but `cpu.dpc` and
    `cpu.interrupt`, which only Explain's error lines read, and `session.interactive`, which nothing reads
    (`Layout::feeds_labels`): a block in which only those do not decode is read without them and relabelled (BC-3404,
    528-correctness-1: leaving its seconds out would keep their older labels for the version, as measured on F10d's
    04:00 block with one undecodable `cpu.dpc` chunk, 1397 s kept; test
    `an_undecodable_chunk_of_a_series_no_label_depends_on_leaves_its_block_relabelled`). A block of the analysed
    group whose ticks row does not decode places none of its samples: the store cannot tell which of its seconds it
    holds, so the replay has none of them and steps over the block as over a gap (BC-3453). The unit is the stored
    block: 4 h, or the whole UTC day once the daily job has compacted the day, so one chunk that does not decode in a
    compacted day leaves each second of that day out of the relabel, which keeps its labels for the version (test
    `an_undecodable_sample_chunk_of_a_compacted_day_keeps_the_labels_of_the_day`: F10d's day after its daily job keeps
    its 2897 s). Explain reads such seconds from the series that decode (item 571, BC-3454, 2026-12-22;
    `recompute::InputStream::read_from_what_decodes`, §12): the series whose chunk does not decode has no sample over
    the block's seconds and no value held from before them (`Mapper::drop_held`), never a made-up one, and its source is
    not named missing there (`Mapper::note_unread`). Item 528 answered "measurements not read" for each second of the
    block instead, 86 400 s for one chunk of a compacted day (528-robustness-1; measured on the F10d template after its
    daily job: Explain of 03:50 and of 04:10 both answered so, where the 4 h layout explained 03:50). Explain is a
    reading aid that the window shows beside the stored label, so a trace that can differ from that label, and says
    so, serves better than none; the relabel writes the labels that every page reads, so it keeps those the online
    classifier gave with the series. The daily job moves a chunk that does not decode to
    quarantine when it reads its day (below), so a compacted day holds one only when it was damaged after its
    compaction, until the raw retention deletes it. A second off the IDLE grid without stored process
    rows whose stored `label.state`, or `label.confidence` while its state is IDLE, does not decode is left out too:
    whether the store thinned its rows (RND-SR-01) is unknown, and the replay would read it as a second without
    processes; a second
    whose state reads another state, or whose process rows are stored, is read (BC-3404, tests
    `a_confidence_block_that_does_not_decode_leaves_out_only_the_idle_seconds_without_rows`,
    `explain_reads_the_seconds_with_stored_processes_of_an_undecodable_state_block`). A stored block of a slower
    group's series that does not decode, stored or moved to quarantine, takes the same rule over the seconds that would
    use its samples (item 571, BC-3454, BC-977): the recompute feeds its samples to the mapper as samples not read
    (`Mapper::slow_unread`), so at a second whose sample due is one of them (`[tick + period, tick + 3·period)`, unless
    a newer sample is due) the series has no value and none held from an older sample, and its source is not named
    missing. For a series that can change the labels, the relabel leaves such a second out and keeps its label, and
    Explain reads it from the series that decode with the same lines as above; every group above 1.4 s seals daily
    blocks, so one such block can keep up to a day of labels (the stored seconds that use its samples), as one chunk of
    a compacted day of the analysed group does (test `the_seconds_that_use_an_undecodable_slow_block_keep_their_labels`:
    a 10 s `cpu.ppt.limit` series over a 240 s run, whose 230 s after its first sample keep their labels). A series no
    label depends on is read without and relabelled, and Explain names it with the "measurements not read" line
    (BC-3404, tests `an_undecodable_slow_block_of_a_series_no_label_depends_on_is_relabelled`,
    `explain_names_an_undecodable_slow_block_of_a_series_no_label_depends_on`). The block's ticks come from the group's
    ticks row; when that row does not decode or was moved, every time of the group's tick grid in the block counts as
    one (`recompute::grid_ticks`, test `the_tick_grid_of_a_block_lies_within_its_range`; the relabel of a moved chunk,
    of a ticks row in place and of a moved one:
    `the_seconds_that_use_a_moved_or_unplaced_slow_block_keep_their_labels`).
    The stream keeps such a block until three periods after its end, as its last sample is used that long, and its
    first slice reads the rows moved to quarantine over the three periods before it: the seconds left out are the same
    whether the range is read whole or in slices (tests
    `the_seconds_that_use_an_undecodable_slow_block_are_the_same_read_whole_or_in_slices`, across midnight in 25 s
    slices, and `a_streams_first_slice_reads_a_moved_slow_block_that_ends_before_it`). A block is known by its start and
    its end (security review recompute-4: two moved rows of one start, the first with a damaged end, left the seconds
    after that end read without the series), and a sample the mapper reports as unread leaves its seconds out also when
    no block holds it. Before, such a block read as the
    series missing for those seconds: the relabel rewrote their labels without it, and Explain named its source missing
    where the store holds samples it could not read.
  - A raw row moved to quarantine is such a block (item 528's second part, BC-977): the recompute (the relabel's
    replay and Explain) takes a quarantined chunk of a series it reads, and a quarantined ticks row of a group it
    reads, exactly as the same row that does not decode in place: a chunk of a series that can change the labels
    leaves its block's seconds out of the relabel and is read without by Explain, one of a series no label depends on
    is read without, an analysed-group ticks row is a block that cannot be placed, and a label chunk takes the paths
    of a label block that does not decode. Since schema v3 (item 529) the quarantine row keeps the row's group, series
    and block end. The recompute reads the analysed and label groups' rows (`recompute::quarantined_rows`) twice per
    slice of the replay, in the stream's read and in the relabel's read of the stored versions, and twice per Explain,
    in the stream's read and in its read of the stored versions; each read takes at most 8 192 rows
    (`MAX_QUARANTINED_READ`, every row it meets counted, one whose group or series is out of range included), and a
    range with more fails its read rather than read the rest as seconds without the series. Of these rows it holds each
    block once and at most 64 blocks of a series, or of a group's ticks rows (`recompute_moved::MovedRows`; an ordinary
    store gives a read two or three): with more, the whole range is one block that was not read. The blocks of the
    slower groups that the next slices can still use are held under a bound of the same kind, a ticks row's once for
    its group (`recompute_moved::SlowBlocks`), and so are the blocks of the analysed group a slice looks its seconds up
    in and those of the reference clocks (256; security review recompute-1, item 615: 8 192 rows over one second made
    an entry per row and slow series, each compared with all the others). It takes each span from the
    stored block end, the block the row had at the move, never the block a later compaction made around it (BC-3490),
    cut at the end of the block's UTC day, past which no block reaches (`quarantine::raw_rows_of_groups`: a damaged end
    far in the future made every later second unknown, so the relabel kept every later label). The slower groups' rows
    moved to quarantine are read in a third read of their own under the same bound, over the slice and, for its first
    slice, the three periods before it (item 571; test
    `explain_refuses_a_range_with_more_quarantined_slow_rows_than_its_bound`). When the quarantine's table does not
    read, these reads take the blocks around the moves' events that are no longer stored
    ([storage.md](storage.md) §4, `quarantine_events.rs`): a second of theirs stays unknown, and a range without a
    move is read as with a sound table. A tick of a moved chunk at which the
    store holds a sample again is read (528-correctness-1): a moved `label.version` chunk makes its block pending, and
    the relabel writes each label series of the block again, so the moved row no longer stands for those seconds; the
    seconds the relabel kept hold no sample and stay unread. The raw readers of stored labels outside the recompute
    (the per-second timeline, the pipe's per-second `TimelineNotRead`, Explain's stored record, Compare and Advice's
    raw reads) take the same tick rule since item 581 (BC-3571, `advice_reads::unread_spans`), so a tick the relabel
    wrote without a value (an IDLE second's workload, an unlabelled second) stays unread there as well; the readers of
    the label rollups (the per-minute timeline, the cross scan's left-out hours) keep the moved chunk's whole block,
    which the rollups leave out ([advisor.md](advisor.md) §12.5a). The daily job's
    rollup and compaction steps move such a chunk to quarantine, and its compaction makes the kept label block
    pending again; until item 528's second part the next pass rewrote the seconds the first one kept (measured on
    2026-12-21 on F10d's 04:00 block with its `frame.time.p50` chunk undecodable: the first pass kept the 1397 s;
    after the daily job, the second pass rewrote them, the state of all 1397 s differing from the live labels); it
    now keeps them too (test `a_quarantined_sample_chunk_keeps_the_labels_of_its_block_after_the_daily_job`). A row
    moved before schema v3 keeps no group or series, so its block still reads as samples without a value (TM-91).
  - An inventory snapshot that the replay's read refuses (a blob over its size cap, one that does not decode, a value
    that is no blob) is not applied, and neither are those past the 1 000 rows of the range that one read returns: the
    facts in effect before them stay, so the labels of the seconds after them can differ from the online ones (item
    517, BC-3329; `recompute::FactsLeftOut`). At a range's start those are the facts of the newest snapshot before it
    that decodes among the 16 newest rows before it (`inventory::HistoryRead::before`); when none of them decodes, the
    replay starts without machine facts (every GPU discrete with no dedicated memory, a disk's class unknown unless it
    has an NVMe health series, no V-Cache CCD, no TjMax). A block counts the rows left out that its replay stepped
    past (taken before the last second it stepped, `FactsLeftOut::stepped_until`): its read of the facts reaches 24 h
    past the block, its replay only as far as what began in the block stays open. A refused row therefore counts for
    the blocks whose replays stepped past it, and for every later block while it is the newest row before their
    ranges, until a snapshot that decodes is stored after it. The worker logs the first three blocks of a pass
    relabelled so ("block <start> relabelled: 1 stored inventory snapshot(s) could not be read (the newest:
    <reason>): their machine facts were not applied", followed by "no row read before the range decodes (at most the
    16 newest are read), so the recompute started without machine facts" in that case) and counts them all in the
    pass's totals ("N block(s) replayed without all of their inventory snapshots"), where the replay left such rows
    out without a word.
- **What is rewritten**, in one transaction on the writer thread (`Writer::relabel_block`), in the label group only
  (pinned to id 10, `relabel::LABEL_GROUP_ID`; a rewrite of another group, of a series whose metric does not start
  with `label.`, or whose labels were read from another series than `label.version` is refused; label metrics in
  another group are never read as labels, N3R-F07): the block's `label.*`
  chunks (the relabelled ticks take the new values, the other ticks keep theirs; the ticks row is not rewritten and
  must still be the one read, so a block compacted or deleted since is skipped and planned again, and so must the
  `label.version` chunk, read in the view in which the plan found the block's older seconds, so a rewrite applied a
  second time, or after another rewrite of the block applied during its plan (a commit the worker stopped waiting
  for), is skipped instead of inserting its rows again, N3R-F04, item 604; a rewrite planned before a damaged key of
  the store was repaired is skipped too, item 635); the spans of
  these series (they only grow); the episodes and workload sessions that start at a relabelled second of the block:
  those of an older version, and those of the current version (or a later one) that a replay row of the same key
  overlaps in time (sessions: the workload; episodes: the resource and the entity), the same episode or session
  derived again, unless the row ends after the block's last tick + 1 s and every replay row of its key ends before
  it (kept, next point) (deleted in the block: the rows that start in runs of relabelled seconds, which never reach
  past the block's last tick and never cross a gap of more than the label group's period between two stored labels,
  so the rows that start at kept seconds, at seconds of the current version or in a gap stay, N3R-F03, N3R-F17; past the
  block's last tick only a row of the current version or a later one that a replay row of its key contains in time,
  item 626: the replay's rows end at most 24 h past the block, `relabel::MAX_TAIL`, and the older-version rows past
  the block, the rows of other keys and the rows that run on past the replay's stay, those of a later block gone
  from the day among them, test `a_missing_label_block_does_not_widen_the_row_delete`; each table searched once per
  rewrite over the end index from the first run's start, the runs and the replay's rows tested in memory and the
  rows deleted by id, so a rewrite reads once each row that ends after its first run's start, whatever its number
  of runs, where a delete per run searched those rows again for each run, item 614; in batches of 4,096 rows,
  each batch's rows deleted before the next is read, so at most 4,096 ids are held at once, item 628; a row that
  does not come after the last one read in the order of end and id, from a damaged end index, fails the rewrite
  with SQLITE_CORRUPT, so no batch reads rows again and the pass ends; planner statistics that another program wrote
  into the file can make each batch scan or sort its table, (rows / 4,096) scans per rewrite, item 632, storage.md §2),
  and the replay's ones that
  start at a relabelled second (inserted with the current version; item 607, next point); the day's label rollups
  (L1 and L2) when the day is before the `label_rollup` mark, and the numeric rollups of the rewritten `label.*`
  series when it is before the `rollup` mark, each only when every sealed row it reads decodes and no sealed row of
  the day is in quarantine (a row moved there after the daily job rolled the day up, N3R-F18): otherwise the stored
  rollups stay (partial rollups, kept forever, would lose those seconds; N3R-F03 option A, accepted by the
  orchestrator from the reviewer's recommendation, 2026-10-16; only the relabelling in the background was decided),
  and the day's labels and rollups then differ for the relabelled seconds; the worker logs such a day once per pass
  and counts it in the pass totals. Inputs, process rows, events, inventory snapshots and annotations are untouched.
  A crash before the commit leaves the old block, after it the new one (failpoint `relabel.before_commit`).
- **Rows of the current version** (item 607, BC-3700, BC-3720, BC-3721). A second whose `label.version` is unknown (its
  chunk moved to quarantine, or missing while `label.state` is present) is relabelled although the live classifier may
  have written its rows at the current version. The delete took only the rows of a version below the current one,
  so the episode and the session of F10d's 00:00 block, its version chunk moved, were stored twice after the relabel,
  for every reader of the stored rows (test
  `a_relabel_of_a_block_with_its_version_chunk_moved_replaces_its_episodes_and_sessions`). The first fix deleted
  every row that starts at a relabelled second, whatever its version, and so lost a live row of the current version
  that the rewrite does not write again (item 607's review): after a restart at a block boundary (the stop ended the
  live episode and session in the previous block, the restarted classifier began new ones at its first second), the
  replay of the next block continues the previous block's episode and session across the gap (no stored version
  changes there, and a gap below the merge gaps continues them), so its row starts at a second it does not own and
  is not inserted. On F10d's store stopped at 03:59:55 and started again at 04:00:05, its 04:00 `label.version` chunk
  moved, the live episode and session of the restart (about 23 min each) were deleted and nothing replaced them
  (test `a_relabel_after_a_restart_at_the_block_boundary_keeps_the_live_rows`, also with an upgrade at the restart).
  A current row that no replay row of its key overlaps is now kept: its seconds are of the current version, and the
  replay's rows were derived at that version. A current row that a replay row of its key overlaps is kept too when it
  has a second past the block's last tick (ends after the last tick + 1 s: a stored row ends 1 s, the label group's
  period, after its last second) and runs on past every replay row of its key (correction of 2026-12-28, BC-3720):
  the replay's later row of the key starts past the block and is not inserted, and the next block is current, never
  relabelled, so deleting it left its seconds past the replay's row in no row (a VRAM episode of 23:30 to 00:40
  against a replay's row of 23:30 to 23:58: 42 minutes, 40 of them in the next block, whose labels still showed the
  limit; perfy-store test `a_current_row_that_runs_on_past_the_block_and_the_rewritten_row_stays`). It stays beside
  the replay's row, its seconds up to that row's end stored twice, the cost item 626 accepts past the block. Until
  2026-12-29 the bound was the last tick + 1 µs: a row whose last second is the block's last tick (a row open at the
  stop that ends the block's data) has no second past the block but ended after that bound, and was kept beside a
  shorter replay row of its key, their overlap stored twice (same test, the case that ends at the last tick + 1 s,
  replaced since). Ending
  the replay's episodes and session at every gap before a relabelled second was not taken: a gap is also a run of
  seconds the online queue dropped (the online classifier
  continued through it), and a restart of the analytics thread after a caught panic (`Online::restart`) ends the live
  episodes without a gap, so the plan cannot tell from the gap alone what the live classifier did. The stored rows,
  read only at a gap of the stepped seconds, show a stop or an engine restart there (items 607, 626 and 627); an
  engine restart without a gap is not seen (section 11.3). The second review of item 607 found that the replay's
  continuation across that stop did harm in three more cases of the same store: aged to version 4 with nothing moved
  (a later upgrade), the 04:00 rewrite deleted the
  restart's older live rows and wrote none, and the 00:00 replay then ended its rows at the stop (a version change),
  so the restart's 23 minutes were lost; with the 00:00 block's version chunk moved, alone or with the 04:00 one, the
  00:00 rewrite carried its episode and session through the stop to 04:23:26 beside the restart's live rows, which
  start outside its runs, so those minutes were stored twice. The replay now ends its rows at a stop that the stored
  rows show (Determinism, above), so each rewrite derives the rows the live classifier wrote; the same test covers
  the six cases. Since item 626 the rewrite also replaces a current row that starts past the block when a replay row
  of its key contains it in time: where the replay continues an episode or session across a restart that the rows do
  not show (Determinism, above), the row that the restarted classifier began past the block was stored beside the
  replay's (tests `a_relabel_after_an_engine_restart_without_a_gap_past_the_block_stores_no_row_twice`,
  `a_relabel_past_the_row_bound_stores_no_row_twice`; perfy-store
  `a_current_row_past_the_block_that_a_rewritten_row_contains_is_replaced`). A live row past the block that runs on
  past the replay row is kept, and so is a live row that starts in the block and runs on past the block and past
  every replay row of its key (BC-3720), so that no second is lost; each such row's seconds up to the end of the
  replay row are stored twice.
- **Cursor, no schema change.** The stored data is the cursor: a block is pending while the minimum of its
  `label.version` chunk (`raw_chunk.min_value`) is below the version, or its version chunk counts fewer valid
  samples than its state chunk; plus the `relabel/kept/*` rows. A restart lists the pending blocks again and goes on;
  at most the block in progress is computed again.
- **Size.** The rewritten chunks replace their rows (same keys); freed pages go to the free list and the nightly
  incremental vacuum. A relabelled block's chunks take the bytes the live writer gives the same values.
- **Pacing.** Thread `perfy-relabel` at below-normal priority: it runs behind the live classifier, the writer, the
  samplers and the pipe threads (above normal). Its waits (the sleep after a step, a pause, the ten minutes between
  two looks at the store when nothing is to relabel) are parked and a stop unparks the thread, so an idle worker
  does not wake (item 255; it woke every 100 ms to read its stop flag). It works in steps of about 50 ms of wall
  time, each followed by a sleep, so that its busy time stays at most `relabel_worker::BUDGET` = 50 ms per second of
  wall time [P] (5 % of one logical processor, on top of DEC-81's 15 ms/s), measured on the wall clock, an upper bound
  of its CPU time; one step counts at most `STEP_COUNTED_MAX` = 10 s [P], since a longer one spans a sleep of the PC
  (BC-2680). Before each block and after each step it waits while the live classifier labelled, in the last 70 s, a GAME
  or VR second or a second LIMITED by a resource the relabel competes for: memory (MEM), commit (COMMIT) or the disk
  that holds the store (the inventory disk whose `disk.N.volumes` holds the data directory's drive letter; any disk when
  that is unknown); and while the PC runs on battery (`GetSystemPowerStatus`). A second LIMITED by the CPU, a GPU or the
  network does not pause it: the below-normal priority and the budget keep it behind (N3R-F16 option C, accepted by
  the orchestrator from the reviewer's recommendation, 2026-10-16; only the relabelling in the
  background was decided; with any LIMITED second, a machine that builds most of the day relabels only in idle periods).
  The latest such second is noted on the monotonic clock (`LiveLoad`: the second, then 60 s of calm), so
  a step of the system clock does not change the pause. It takes turns with the Advice evaluation (ADVICE-BG) and,
  since item 572, the `Explain` requests (`read_turns`): the relabel reads the store (the listing, the block before its
  plan, each step of the plan) only while it holds its turn, which it gives back whenever it sleeps, pauses, waits for a
  commit or for the full-disk check before a block, or idles; it takes none
  while an evaluation runs or waits (but the next turn, below), and when an evaluation asks, the running step ends at
  its next pacing point, where no read view is open. The evaluation waits for that step, at most 10 s (a step reads at
  most one slice), then reads anyway. So a pass and an evaluation never read at the same time and their memory peaks do
  not add up (§14). An Explain counts as an evaluation here; it reads only when no relabel step, Advice evaluation or
  other Explain reads, and gives up at its request's deadline, the 5 s query timeout (it does not read once that
  deadline has passed, even with the turns free); the Advice evaluation waits for a running Explain at most 10 s, then
  reads anyway (item 572, §12). The Advice evaluations (the worker's and the query pool's) and the Explains that wait
  take the turn in the order they asked for it (item 612): each takes a ticket as it asks, and takes the turn only once
  those asked before it have taken theirs or stopped waiting (after the relabel's step when the relabel has the next
  turn, below), whichever thread the scheduler wakes first. So an evaluation asked while an Explain reads reads
  before the Explains asked after it (item 603: before, Explains asked back to back, by two callers or by one caller
  while the processors are saturated, a build for example, where the query threads above normal priority win the
  turn over the worker's below-normal thread, took the turn in succession ahead of the woken evaluation, and when
  they did so for its whole 10 s it read beside one), and an Explain waits only for the evaluations asked before it.
  From item 603 to item 612 every waiting evaluation went first, and evaluations can follow each other without a
  pause: the worker evaluates back to back the times a reader asks when that reader keeps its four timed slots busy
  (distinct past times, each asked again once answered), and callers can ask the query pool's Advice again at once;
  each new evaluation then took the turn ahead of the other readers' Explains, which waited until their 5 s deadline
  and were answered `Timeout`. Now such an evaluation waits for the Explains asked meanwhile, so an Explain waits
  for at most the evaluations asked before it (and still gives up at its deadline during a long one, ipc.md §6.5).
  The evaluation pays with waiting for the Explains asked before it, each of which takes its turn before its own
  deadline or not at all, so it reads beside one only when an Explain reads for longer than 5 s (its 10 s wait less
  the query timeout; one Explain took 0.64 to 0.79 s on the store at the caps, §12). Explains and evaluations that
  follow each other without a pause keep one running or waiting at every moment, so an evaluation or an Explain that
  ends while the relabel waits gives the relabel the next turn, before those that wait; they wait for one step, which
  ends at its next pacing point (an Advice evaluation still at most 10 s; one on the query pool gives up at its
  request's deadline, the 5 s query timeout, without reading, as an Explain does, item 602). The relabel thus waits for
  the turn held when it asks, never for a stream of them. What a plan keeps between its reads does not wait beside an
  evaluation either (item 563): when the relabel gives its turn back during the replay, it leaves its kept blocks
  (Replay, below) with the turns, and an evaluation that takes its turn frees them before it reads; when the evaluation
  asked during a step, the relabel frees them itself as it ends that step, before the evaluation reads. The evaluation's
  timing line shows the part "relabel blocks freed" when its wait for the turn was shorter than 10 ms, and "relabel step
  (blocks freed)" for a longer wait (the usual case: the step that ends had read a slice). The plan decodes them again
  at its next slice, with the same result. At the replay's end the plan drops its kept blocks and the machine facts of
  the snapshots it read but never applied (those taken at or after its last second, up to 24 h past the block), before
  it patches the block's chunks with a pacing point per label series. A commit that fails for a full disk, or that the
  writer does not answer, ends the pass, and no block is planned while the writer reports a full disk
  (`WriterStatus::disk_full_since`, N3R-F05); the next pass starts at once when the pass that ended had settled a block,
  else 10 min later, as does the next look for pending blocks once none is left (the open block's older seconds become
  pending at their seal). A host stop ends it between two steps; the host waits at most 5 s (a commit the writer is
  applying is answered first). One commit holds the writer thread for the block's rewrite and its day's rollups
  (measured: §14). The console host's status line shows a running or paused pass.
- **Progress.** Advice's Inputs paragraph gets a line while seconds of an older version remain in its window:
  "labels: 62 % of the labelled seconds of the last 30 days follow the current rules (version 6); Perfy relabels
  the others from the stored measurements, newest first" and, for seconds whose labels the relabel could not redo,
  "N s keep the labels of an older version (Perfy could not redo them)"
  (`relabel::inputs_line`). The cause is not named, since the seconds are kept for several: measurements that are gone
  or do not decode (their process block, item 513; a block of their samples, item 528), a label block too large to
  replay or to rewrite (item 613), a plan that panicked; the measurements of the last two may be intact (item 613,
  BC-3864: the line said "their measurements are gone or unreadable"). Nor does the line point to the service log:
  the relabel writes the cause there once, as `block <UTC> keeps its labels: <cause>` when it records the block as
  kept (under the logger's limit of 20 records per key and minute), the log keeps at most 14 files, a new one each day
  and after 4 MiB, and the line counts the kept seconds of the last 30 days, so for most of that window the log no
  longer holds the cause (item 613's review, 613-correctness-1, BC-3866: the line said "the service log names why"). It
  is computed from the stored `label.version` (`StoreView::version_counts`: data, not the worker's state, the open block
  included), so the console `query advice` and `doctor` (Store section) show it too. In the service's own evaluations it
  also says "N block(s) of them are skipped until the service restarts" while the worker skips blocks whose relabel kept
  failing (N3R-F05, N3R-F19; the only part from the worker's state). The service log records the start and end of
  each pass (blocks, seconds relabelled and kept, failed and stale blocks, blocks replayed without all of their
  inventory snapshots, seconds replayed, busy time, commit time). At the end of a pass the Advice worker is told that
  its inputs changed (ADVICE-BG trigger; item 254: the evaluation runs while a client asks for the advice, else at
  the next request). Its cost is the
  self-cost series `self.relabel.busy` (sensors.md §14, part of `self.cpu.time`): while it runs, About's
  card "Perfy's own cost" and doctor's self-cost line say how much of the collector's CPU time it takes (N3R-F09). A row
  on the Perfy health card would need a new pipe message; not built.
- **Whole-store progress (RELABEL-PROGRESS, DEC-170).** The Inputs share above covers the last 30 days and reaches
  100 % before the older blocks are done, so the worker also publishes its progress over the whole store as
  self-cost series (sensors.md §14; no wire change), from what its listing and its plans already know, without a
  scan per tick: `self.relabel.done` and `self.relabel.pending` (s, one per stored label second): at each listing
  (each pass, then every 10 min while idle) the pending blocks' tick counts and one aggregate over the label group's
  ticks rows (`StoreView::label_seconds`, `TOTAL`, capped); a block rewritten, recorded as kept, merged or deleted
  meanwhile leaves the pending seconds; within a block, the plan reports the ticks its replay has passed at each
  pacing check (`Host::progress`), so the pending seconds also fall during a block. A block skipped until the service
  restarts counts as neither done nor pending; the total is never below the pending and skipped seconds, and every
  sum saturates (N3R-F11). `self.relabel.pause` says why it does not progress: 1 a game or 2 a VR app ran in the last
  minute, 3 memory, commit or the store's disk was saturated (a LIMITED second; `LiveLoad` keeps the latest second of
  each kind, a game named before a VR app before a LIMITED second), 4 on battery, 5 the store's disk is full, 6
  blocks are left but none can be planned now (they wait for a seal or for a retry), 0 otherwise.
  `self.relabel.time_left` is the pending seconds over the pace of the last 15 min of running time (the self-cost
  provider's ring of the pending seconds' decrease over its last 900 running ticks, a running tick being one with
  pause 0 and something pending; an increase is no progress, a decrease while paused is not counted; the worker
  also publishes the replayed ticks of the current block not settled yet, so a block that stays pending after its
  replay, not ready, failed or refused, takes that replay back from the latest progress, N125-SR-01): no value before
  5 min of running time, without progress in them, or beyond 10^10 s; 0 when nothing is left. Nothing is written
  before the worker's first listing, so a process without a relabel worker writes none of them, and the relabel
  thread withdraws them when it ends, however it ends (a guard dropped on unwind too, N125-SR-02). The relabel line of
  About's card "Perfy's own cost" uses them (ui.md); the console host's status line names the pause.
- **Readers meanwhile.** Every commit leaves a block's labels, its day's rollups, its episodes and sessions
  consistent with each other. Advice evaluated during the relabel reads relabelled recent days and older days not
  yet done; its Inputs line gives the share. Compare: `LABEL_CHANGES` is unchanged; a window that mixes versions is
  "not comparable" for the workloads a raise changed until its seconds are relabelled. A unit's versions come from
  its per-second labels only (Compare skips the check when a side has none, as for units older than raw
  retention), so what lasts is a unit holding seconds the relabel keeps because their measurements are gone: they
  keep the older version until raw retention removes them. A raise whose changes reach only some machines counts
  only on those: 14 (item 308) only where an inventory snapshot in effect over a compared unit or the 300 s before
  it (the state depth; a snapshot applies from the second after it was taken) lists a disk model with a whitespace
  run, or where Compare cannot tell: no snapshot in effect 300 s before a unit, a row of the range that does not
  decode, more rows than one read returns, or an inventory that cannot be read (logged once per run of failed
  reads, the comparison goes on; `compare_cmd::reached`, one verdict for both sides). On other machines a unit of
  version 13 and one of 14 stay comparable. Timeline and Explain show the
  new labels; Explain's "labelled by an older version" note remains for kept seconds.
- **Failure isolation (AGENTS.md §15).** A block that cannot be relabelled (its own label rows do not decode, are
  longer than their size caps and refused unread (item 518), or do not fit its ticks, or the classifier panics, caught
  per block) is logged once and recorded as kept for the version, with the ticks row and the `label.version` chunk
  read before its plan (a chunk refused by its cap known by its row and length), so a block changed since is not
  recorded (N3R-F01); the relabel goes on with the next block. A block whose ticks row is refused by its cap cannot be
  recorded: it is skipped until the process restarts. Any other error of a plan (a view that does not open, a read
  error, a registration that times out while the daily job holds the writer) is transient: the block stays pending
  for the next pass; after 3 such
  errors in a row (`relabel_worker::TRANSIENTS`; a damaged page of an input or a refused registration lasts) the
  block is skipped until the process restarts, so the pass can end (N3R-F19). A plan checks
  in its last view that the block's ticks row is still the one it read; a block compacted or deleted during its plan
  is listed again. A commit the writer refuses for a reason that may last (`RelabelRefusal::Failed`: a refused
  rewrite, a constraint, a damaged page) is tried 3 times in all (`relabel_worker::REFUSALS`), then the block is
  recorded as kept like a block that cannot be planned and the pass goes on (N3R-F05); a full disk or a writer that
  does not answer leaves the block pending for the next pass. It never stops the online classifier, the writer, the
  samplers or the pipes.

## 12. Explain

- Request `Explain` (one at a time per reader SID) for one second. The collector re-runs the classifier with tracing
  over the raw data around that time, which is kept as long as the history size in Settings says (30 days by default).
  Without raw data the answer is "no stored data at <second> (...)", and the window explains the second from its label,
  episode and session.
- Content:
  - per-resource raw S and S̃ and ON/OFF (the recompute reads the two seconds after the explained one, as the
    online label did);
  - every contributing signal with its value, threshold, provenance tag ([PAL]/[MS]/[G]/[P]) and source status;
  - the rule path: idle gate, workload rule, causality marks, suppressions, tie-break, CAPPED tests (F, T, n, G, C, H);
  - the confidence breakdown: coverage, margin, independent signals, caps;
  - missing sources with their `Unavailable` reason, worded for the second explained (for example "Perfy's hardware
    sensors service was not installed, or Perfy was not connected to it; Components says its current state"), or "no
    reading of it is stored for the last 300 s" when the stored series cannot tell why (it read "for this range",
    which samples stored in the 80 s after the second belied once item 567 counted the 300 s up to it; 567-tests-1,
    BC-3471); and, from the stored samples' flags (item 116, BC-3419), each source of a series the classifier reads
    whose samples used over the 300 s up to the second had no usable value and at least one flagged SOURCE_ERROR,
    STALE or IMPLAUSIBLE, with those flags ("missing source: Board sensors (PawnIO), CPU temperature (Tctl) (no
    usable reading in the last 300 s: it was not available or reported errors; About, Sources says its current
    state)"; `mapper::SOURCE_WINDOW_US`, `SecondInput::unavailable`), except the agent whose session series carried
    SOURCE_ERROR alone, which takes the no-agent words (below, item 569). Before, a source was counted present once it
    had series, so PawnIO switched off, which wrote SOURCE_ERROR every second, left "missing sources: none".
    - Each source is named as the window's About, Sources table names its row, where the line sends the reader: the
      display name of its catalogue source, from the one table of source names that the window reads too
      (`perfy_model::source_names`), followed by its part where one row holds two of Explain's sources ("GPU and disk
      counters, GPU counters"; `Source::name`, item 546, BC-3459). Explain had names of its own ("PDH GPU counters",
      "IP Helper", "WLAN API"), and 18 of its 19 named no row. A part is named by what it reads, in the window's
      words, not by the registers it reads them from: PawnIO's AMD part is "CPU temperature (Tctl)", its Intel part
      "Intel CPU temperatures, throttle reasons and power limits", as Components calls the IntelMSR readings.
    - SOURCE_ERROR is worded for both of its causes: the runtime writes it for a failed read and for a source that
      is absent, turned off or not installed (BC-2750); STALE reads "it sent no new reading", IMPLAUSIBLE "it gave
      implausible readings". A cause that is the source's state names About, Sources, which shows that state now.
    - The reason of a source that was not available is worded for the second explained, a stored one (item 546,
      BC-3460): in the past tense, with the page that shows the state now where the cause is a state that can change,
      and saying only what the stored data shows. The lines took the logs' text (`ReasonCode::describe`: "the Perfy
      agent is not running in this session" for a second hours before, the agent running now).
      - No agent: "no Perfy agent was running in the session shown on the computer's own screen; About, Sources
        says its current state". The collector counts the agent of the active console session alone, so an agent
        running in a Remote Desktop session counts as not running. The agent's own line takes these words when its
        session series carried SOURCE_ERROR alone over the 300 s (`mapper::no_reading`, item 569, BC-3482), the
        only flag the agent's provider writes for an agent not in the session; with STALE or IMPLAUSIBLE too (an
        agent that ran) it keeps the flags' words. It read "no usable reading ... it was not available or reported
        errors" beside the AMD GPU library's no-agent words, for one cause.
      - No series of any of the broker's sources (none with a sample over the 300 s, as below): "Perfy's hardware
        sensors service was not installed, or Perfy was not connected to it; Components says its current state". The
        collector writes their series whenever the service is installed, running or not, so the cause is a service
        not installed (or, rarely, a connection thread that did not start or a service query that failed, or a
        console host started without `--broker-pipe` or with another source than native), never a stopped one. The
        broker's sources have four absent cases in the service's status ([ipc.md](ipc.md) §8, item 619): the service
        leaves them out when the service manager says that the service is not installed, and Components then says
        that it is not and what installing it adds; a failed query lists them as `BrokerNotRunning` "could not be
        queried"; a console host without `--broker-pipe` lists them as `DisabledByConfig` with
        `BROKER_NOT_CONNECTED`; a console host of another source than native leaves them out. A status sent before
        the service's first publication lists no source and is not known yet (item 647).
    - A 1 s sample counts at its second; a slower group's sample counts at each second the classifier uses it
      (`[tick + period, tick + 3·period)`, §3.1), so SATA SMART, read every 600 s, is named exactly while the
      readings in use over the 300 s gave none. The seconds the recompute does not read (a process block, a block of
      samples or the label that tells whether processes were thinned does not decode; item 528) count with their
      stored samples that decode (`Mapper::note_flagged`). Stored samples that do not decode (a chunk of a series, or
      a block whose ticks row does not decode; for a slower group, at each second that would use them,
      `Mapper::slow_unread`, item 571) leave their sources unknown: such a source is not named for the 300 s
      after them (`Mapper::note_unread`; item 528, 528-robustness-4, BC-3421), where "no usable reading in the last
      300 s" rested on the samples read only (test `explain_names_no_source_whose_readings_it_could_not_read`). A
      source whose series have no sample at all in the window (left out of the frames: PresentMon without a target, a
      reading carried) is not named from flags; the sources listed without series (below) are then without series.
    - A source listed without series (the agent, the CPU's limit sources, AMD's GPU library) has series at the second
      explained only when one of its own series had a sample, with a value or a flag, over the 300 s up to it
      (`[t - 300 s, t]`, `Seen::present`; item 567, BC-3470); stored samples there that do not decode count as one
      (item 528). The recompute binds every series whose stored span meets its range, `[t - 300 s, t + 80 s)`
      (`recompute::InputStream::open`), and that binding counted the source present at every second of the range,
      samples or not: ADLX refused for hours and then allowed again (the agent declares none of its series meanwhile)
      left the seconds of the gap without the library's line once it was back, while the same second explained during
      the gap named it, so the answer depended on when Explain was asked. A slower group's period without a sample of
      the series (stored as an invalid sample without a flag) is no sample. PresentMon keeps its store-wide rule
      (below). A sample chunk that the daily job moved to quarantine counts as one that does not decode (item 528,
      §11.3): a source whose every series over the 300 s lost its chunks to quarantine is not named as without
      series, where it was named so, with a reason the stored data does not show (567-correctness-1, test
      `explain_names_no_source_whose_chunks_were_moved_to_quarantine`); a chunk moved before schema v3 still reads
      as no sample.
    - A source name that two providers write is one source per provider (PDH's GPU counters and its disk counters),
      so the values of one never hide the other's failure.
    - The CPU's limit source is the vendor's (N3C-F10): an Intel CPU misses the IntelMSR reads, never the Ryzen
      Master SDK, whose series exist wherever the broker service is installed, running or not; an AMD CPU misses the
      SDK, never the IntelMSR reads for having no series. Without series the IntelMSR reads are "this build of Perfy
      does not include it" (their module has no pin, `intel_msr::MODULE_PINNED`), whatever the broker's state; once
      pinned, the broker service's words above without any series of the broker, and "no reading of it is stored"
      with them, as a stopped broker and one that runs without the reads store the same samples.
    - AMD's GPU library, on a PC with an AMD GPU (item 467), is listed when none of its own series has a sample over
      the 300 s, ADLX's or its ADL's, whatever metrics they hold (item 547, BC-3465; the agent reads ADL only for the
      GPUs that ADLX declared). Its presence was read from the hotspot temperature, board power, VRAM use and memory
      controller load of any provider: an NVIDIA GPU's NVML series of the last three hid the library's absence, and an
      AMD GPU whose ADLX declared none of the four had it listed while it read. It is "no reading of it is stored for
      the last 300 s" when the agent's session series gave a usable value over the window, as the agent declares no
      series for ADLX refused, turned off or failing to open alike (item 546; it read "not present", also for the 300 s
      after the agent stopped); otherwise the no-agent words above. The collector describes the agent's session series
      from its start, an agent in the session or not, so their existence does not tell that the agent runs. Each source
      listed without series counts its own series only, never a series of the same metric from another source.
    - PresentMon is listed only when the store holds none of its series, samples over the 300 s or not (item 567: its
      provider writes nothing for hours while its capture runs without a target): its capture never started (the
      FrameTiming feature not installed, the launcher's refusal, a start that failed, a console host without a frame
      target), which the stored data does not tell apart, so "no reading of it is stored for the last 300 s" (item 546;
      it read "not present"). Its provider writes its series only while it has a frame target, and the recompute binds
      only the series with a sample in its range, so from 300 s after the last game they were left out, and PresentMon
      was named on every such second while the capture ran without a target; the recompute notes the series stored
      outside its range (`Layout::note_stored_outside`, 546-correctness-1);
  - for a second of the AI workload (AI.2, [ai-inference.md](ai-inference.md) §4): lines "AI inference: model in
    ollama.exe on GPU 0: in VRAM 15.6 GiB, in system memory 5.5 GiB ...", the phase with compute and memory activity,
    and the limiter with the rule of §4.3 that decided; the AI tag lines name their values and thresholds, and
    `vram_taken` names the programs holding VRAM by image name.
- Wording: the trace is read by users, so resources, states, label reasons and workloads carry the UI glossary's
  display names (`perfy_analyze::explain::{resource_text, state_text, reason_text, workload_text}`, the same text as
  `perfy/src/ui/glossary.rs`): "state Limited, dominant GPU 0, reason highest score", "CPU (single thread)",
  "Disk 1", "on"/"off", "caused by Memory". Per-device resources keep the classifier's index ("GPU 0"), which the
  header line maps to the device. Signal symbols (`u`, `g`, `S~`, ramps) and provenance tags stay as written in
  this document.
- The UI draws confidence as opacity, with Low hatched ([ui.md](ui.md) §3.3).
- Implementation (M6b, `perfy-collector` `timeline.rs`): `query explain <utc>` of the console host, and the pipe's
  `Explain` request (since protocol 3, [ipc.md](ipc.md) §6.4) with the same lines, recompute the
  classifier over the 300 s of stored data before the second (`recompute::read`, the label engine) and print
  the trace above, the classifier's resource indexes with identifier-free entity labels (a GPU by the name the
  latest inventory gives its vendor and device id, else the ids; disk model; the first group of an interface GUID) and
  the stored record of that second; they say so when the two differ in state, dominant resource, workload or tags, and
  print the stored tags when those differ, with the cause: another classifier version; for a record of this version that
  lacks a GPU tag from the agent's readings (`power`, `thermal`, `vram_bw`), those readings, which the online classifier
  did not have (LE-02); otherwise the online classifier's longer history, and with it the stored seconds of the range
  that the recompute could not read, when there are any ("..., and it read the stored data that the recompute could not
  read, named above"; item 528, BC-3421: the note gave the earlier start alone; it counts the samples read without, item
  571). A CPU_ALL run already under way at the start of the 300 s takes the
  reference clock stored with the labels (`label.clock.reference`), and its `clock_deficit` and plateau lines say
  so (N3C-F01). A stored second of a process block of the analysed group that does not decode, stored or moved to
  quarantine, is not read (item 513, L3, BC-977): its Explain answers "process rows not read at <second>: the process
  block of <start> does not decode (<reason>)" ("... does not decode and was moved to quarantine (<reason>)") instead
  of an explanation from a second without processes, or of "no stored data", which the window shows as raw data
  expired; the pipe refuses it as `BadRequest`, and the window says it in its own sentence (ui.md). So is a stored
  second whose other input does not decode (item 528, §11.3), each with its own words, which the window says in a
  sentence of its own (528-correctness-3, BC-132):
  - a time of a block of the analysed group whose ticks row does not decode answers "measurements not read at
    <second>: the ticks of the block of <start> do not decode (<reason>), so the store cannot tell which of its
    seconds it holds", where it answered "no stored data", which the window shows as raw data expired (BC-3453, test
    `explain_names_the_seconds_of_a_block_whose_ticks_do_not_decode_as_not_read`);
  - one off the IDLE grid without stored process rows whose stored `label.state` (or `label.confidence` while its
    state is IDLE) does not decode answers "labels not read at <second>: the stored labels of the block of <start>,
    which tell whether the store thinned the process rows of its seconds, do not decode (<series>: <reason>)", where
    it was explained as a second without processes.

  A second the store does not hold stays "no stored data", also between two seconds that were not read
  (`Stored::not_read_at`). When the recomputed range holds such seconds, a line under the header names them ("not
  read: N s from ... to ..., which the recompute skips as a gap: ...", and for a block whose ticks do not decode "not
  read: <start> to <end>, which the recompute skips as a gap: the ticks of the block of <start> do not decode ...")
  and the classifier steps over them as over a gap. A stored second of a block of the analysed group in which the
  samples of a series whose values can change the labels do not decode is explained from the series that decode
  (item 571, BC-3454): the recomputed range's seconds read so get the line "read without: N s from ... to ..., which
  the recompute reads from the series that decode: the samples of <series> in the block of <start> do not decode
  (<reason>)" ("the samples of <series> and of N more series ..."), and the explained second itself the line
  "explained without <series>[ and N more series]: <the same cause>; this second is recomputed from the series that
  decode, so the explanation can differ from the label stored for it, which Perfy computed with them"
  (`timeline::EXPLAINED_WITHOUT`), which the window says in a note (ui.md). The line names no writer of the stored
  label: the relabel also writes labels, and a block it relabelled can be damaged later (571-tests-1). Item 528
  answered "measurements not read at <second>: ..." there, for every second of the stored block: a whole UTC day once
  compacted (tests `explain_reads_a_second_of_an_undecodable_sample_chunk_from_the_series_that_decode`,
  `a_second_of_a_compacted_day_with_an_undecodable_chunk_is_explained_from_the_series_that_decode`). A second after
  the block whose warm-up holds such seconds gets their "read without" line and not the second's own. A second that
  would use a sample of a slower group's block that does not decode, stored or moved to quarantine, of such a series
  gets the same lines, naming that block, a UTC day (item 571, BC-3454, §11.3; test
  `explain_reads_a_second_of_an_undecodable_slow_block_from_the_series_that_decode`): it read as that series missing,
  and its source was named missing although the store holds samples of it there. A block of
  `cpu.dpc`, `cpu.interrupt` or `session.interactive`
  that does not decode holding the second (of a slower group: whose sample the second would use, item 571) gets the line
  "measurements not read: <series>: the block of <start> does not decode (<reason>); the recompute reads its seconds
  without it, as no label depends on it", and the second is explained without the error line that series gives (`% DPC
  Time`, `% Interrupt Time`), where it was explained without the line and without a word (528-correctness-1, BC-3404:
  leaving those seconds out instead refused each second of the block; test
  `explain_reads_the_seconds_of_an_undecodable_chunk_no_label_depends_on`). A stored `label.version`
  block that does not decode gets the line "labels not read: label.version: the block of <start> does not decode
  (<reason>); the recompute steps its seconds as seconds the online classifier labelled", and its labelled seconds
  are stepped (§11.3, look-ahead), where they read as seconds the online queue dropped. A stored
  `label.clock.reference` block that does not decode gets "labels not read: label.clock.reference: the block of
  <start> does not decode (<reason>); the recompute takes the reference clock of an all-core run under way at its
  start from the seconds it reads": its labels say nothing about the reference, as an older build's, where they read
  as labels written without one (N3K-F01), which took the run's `clock_deficit` away (test
  `explain_rebuilds_a_reference_whose_stored_block_does_not_decode`). The recompute reads the inventory snapshots of
  its range one at a time, each mapped to its machine facts as it is decoded (item 517, `recompute::facts_of`), and
  applies the facts of those it read: a row that its read refuses (a blob over its size cap, one that does not
  decode, a value that is no blob; within the range, or before it and newer than the snapshot in effect at its
  start) and the rows past the 1 000 that one read returns are named by a note under the header (BC-3329), where
  they were left out without a word: "note: 2 stored inventory snapshot(s) could not be read (the newest:
  <reason>): their machine facts were not applied". The note names only the rows taken before the second whose push
  settled the explained second's trace (item 564, BC-3457; `FactsLeftOut::stepped_until`, as the relabel's count):
  the range read ends 80 s after the explained second, its trace is settled 2 s after it when the seconds after it
  are consecutive, and a snapshot applies from the first second stepped after it. The last stored second is settled
  by the flush after its own push, so the note names the rows taken before it; a second followed by a gap is settled
  at the first second stepped after the gap, so the note also names the rows taken in the gap, although their facts
  would apply only after the old classifier settled the second (tests
  `explain_of_the_last_stored_second_names_only_the_inventory_snapshots_taken_before_it`,
  `explain_of_a_second_before_a_gap_names_only_the_inventory_snapshots_taken_before_its_trace_settled`). When none
  of the 16 newest rows
  before the range decodes, the note goes on with "; no row read before the range decodes (at most the 16 newest are
  read), so the recompute started without machine facts" (§11.3). Explain moves the facts it read into its label engine
  instead of cloning them (item 562, `recompute::Stored::explain`, which explains once), so that one Explain holds one
  copy: building the facts of 1 001 snapshots at the caps and explaining a second of a 20 s range added 53.7 to 54.1 MB
  of private bytes, against 107.7 to 107.9 MB with the clone
  (`recompute::facts_tests::slow_explain_over_the_facts_of_1001_snapshots_at_the_caps_holds_one_copy`, test profile,
  three interleaved runs of each build on 2026-12-22). These figures are the increment, without the collector's own
  memory. Up to item 572 Explain took no read turn and each caller could run one, so two callers' Explains, or one
  beside an Advice evaluation, each held their own peak at once. Since item 572 an `Explain` request reads in its read
  turn (§11.3, Pacing; `read_turns`): it waits while the Advice evaluation, another caller's Explain or a relabel step
  reads, so the process holds the facts of one Explain's range at a time, and beside an evaluation's reads only
  when an Explain still reads at the end of the evaluation's 10 s wait (the evaluation then reads anyway, as after a
  relabel step that does not end; its timing line shows the part "Explain (not ended, read anyway)"). Up to item
  603 a stream of short Explains could do this, each taking the turn before the waiting evaluation: since that
  item the evaluation reads before the Explains asked after it, and since item 612 after those asked before it, each
  of which takes its turn before its 5 s deadline or not at all, so this needs one Explain that reads for longer
  than 5 s (the 10 s wait less the query timeout; §11.3, Pacing; up to item 612, longer than 10 s). An Explain took
  0.64 to 0.79 s on the store at the caps, so this needs a PC slowed more than six times, which a heavy load can do:
  the 7-day evaluation took 0.6 s on a calm PC and once more than 35 s while other builds ran. A request still
  waiting at its deadline (the 5 s query timeout) does not read and is answered `Timeout` (ipc.md §6.5). Measured on a
  release console host (§14, item 572): the store at the caps took the process to 70.6 to 72.2 MB with one Explain, two
  callers' Explains at once and an Explain beside a 7-day evaluation, against 136.9 to 138.4 MB for two Explains and up
  to 110.7 MB for an Explain beside the evaluation before the item. The stored record is read from the label series of
  the fields the line prints (the state, the roles, the workload, the confidence, the tags and the version; item 514,
  BC-3321). A stored record whose block of one of them does not decode (a sealed chunk of the series, or the group's
  ticks) is unknown (item 514, BC-977): Explain prints "stored record: not read (<series>: the block of <start> does not
  decode (<reason>))", where it printed a record without that series (a `label.tags` block read as a record without
  tags) or "none" (a `label.state` block); a block of another label series (the reason, the scores, the headroom, the
  reference clock) changes nothing. `query timeline [--minutes N] [--per second|minute]
  [--end <utc>]` prints runs of seconds with the same state, limiter, workload, reason and tags (from the label
  series) or one row per minute (from the label rollups: main label, the other labels, mean confidence, tag
  seconds), then the episodes and sessions of the range. Per second, it reads the label series of the fields it
  shows (the state, the workload, the reason, the confidence, the tags, the roles and the version of its count
  line): the seconds of a stored block of one of them that does not decode are left out, with a note naming the
  first such span and its block and counting the other blocks ("note: labels from ... to ... not read, left out
  (<series>: the block of <start> does not decode (<reason>)); 1 more stored label block not read"), and a range
  left with no label says "no label read in the range" instead of the line for a classifier that did not run. The
  pipe's per-second `Timeline` does the same for the fields of its runs (no version) and carries the note. Per
  minute, `query timeline` and the pipe name with the same note the minutes the label rollups left out for such a
  block (item 531, BC-3492: moved to quarantine, or not decoding in place on a day computed from raw data; only the
  minutes that hold a tick of the block, read over its whole extent, and no second in the rollups; BC-3577). Since
  protocol 10 (item 531) the pipe's `TimelineNotRead` carries those seconds and minutes as not-read spans
  ([ipc.md](ipc.md) §6.3), which the window words "Not read: the stored labels of this block do not decode" instead of a
  gap ([ui.md](ui.md) §3.3); with a service of protocol 9 it draws them as a gap, as before. Since protocol 11 (item
  585) the chart replies carry the same for every series (the stored rows that do not decode, and raw rows moved to
  quarantine where the query read raw data; [ipc.md](ipc.md) §6.3 v11), and Measurements' charts draw and word that time
  "not read", not as time without data ([ui.md](ui.md) §3.2, UIR-28). Compare ([advisor.md](advisor.md) §12.4) leaves
  such seconds out of a unit's coverage, limiters, mix and versions. Since item 529 a chunk the daily job moved to
  quarantine reads as one that does not decode (advisor.md §12.5a, "Blocks that do not decode"), and since item 581
  per second only at its ticks that hold no sample, so that the seconds a relabel wrote again with a value are read
  (BC-3571); per minute its whole block, which the label rollups leave out. Goldens:
  `tests/golden/timeline-seconds.txt`, `timeline-minutes.txt`, `explain-compile.txt`.

## 13. Fixtures F1-F21

1 Hz traces; episode bounds may differ by ±2 samples. Every fixture is a synthetic input today, some with the values
of a live capture (F3b, F10d). Recorded traces (`perfy-collector --console --record`, scrubbed) are to replace them
wherever a scenario exists; the others stay synthetic because the state is unsafe or impractical to produce, each with
a one-line reason (where each fixture comes from: [../dev/testing.md](../dev/testing.md) §5). F2 and F7 use the 200 W
stock PPT (the research draft used 230 W; values rescaled per PA-13); since CS-F01 no prior applies without the SDK.

| ID | Input | Expected output |
|---|---|---|
| F1 | idle 300 s (busy .02, g .03, a .56, c .68), plus busy 1.0 for 2 s at t = 100 | IDLE except 2 UNCONSTRAINED seconds; 0 episodes |
| F2 | compile 30-330 s: 32 CPUs .97-1.0, queue 96, PPT 160/200 W, Tctl 82 °C, `cl.exe` 85 % | CPU_ALL [30, 330], High; `cl.exe` ≈ 85 %; workload BUILD |
| F2b | as F2 under Game Mode: CPUs 16-31 parked, CPUs 0-15 at .99, queue 60 | CPU_ALL + `parked_ccd` |
| F3 | GPU-bound game, vsync off: g .98, F 8.3 ms, GPU busy 8.0 ms, board power 300 of 304 W, busy .25, v .72 | GPU + `power`, High; game ≥ 95 %; workload GAME |
| F3b | GPU-bound game with a spinning render thread (live capture of 2026-10-09): g .98, thread .97 (k = 1), busy .14, F 9.15 ms, GPU busy 8.62 ms, CPU busy 3.4 ms | GPU dominant; CPU_1T ON but excluded by frame timing |
| F4 | main-thread-bound game: busy .15, thread .99, F 16.0 ms uncapped, CPU busy 15.6 ms, GPU busy 7 ms, g .45 | CPU_1T, High |
| F4b | as F4 without PresentMon (busiest single CPU .6) | CPU_1T, Medium |
| F4c | game main thread on an unparked CCD1 (no V-Cache), busy 5 × CCD0 | CPU_1T + `x3d_misplaced` |
| F4d | the V-Cache driver parks CCD1 during the game, Game Mode off | CPU_1T, no `x3d_misplaced` |
| F4e | F4c on a part without a V-Cache CCD (symmetric L3s) | no `x3d_misplaced` (placement unknown) |
| F5 | VM RAM pressure: a .035, c .93, h 6000/s, compression +80 MB/s, C: latency 12 ms, queue 6, `vmmem` 41 GiB | MEM + `paging`, `compression_growth`, `commit_high`, High; C: ON with `caused_by=MEM` |
| F5b | c .99, a .45, pages input < 50/s | COMMIT only; advice D4 (pagefile); no purchase advice |
| F6 | SMR copy: 0-60 s writes 180 MB/s, b .98, queue 1.5; 60-600 s writes 25 MB/s, b 1.0, queue 8, write latency 350 ms | DISK D: [0, 600]; `smr_cliff` from about 80 s |
| F7 | busy 1.0, PPT 199.5/200 W, TDC 140/160 A, EDC 180/225 A, Tctl 88 °C; variant without SDK: RAPL steady at 196 W with the clock 5.2 → 4.6 GHz after 20 s (the plateau rule; CS-F01) | CPU_ALL + `ppt_limit`; without SDK CPU_ALL + `probable_power_limit` |
| F8 | Tctl 95 °C for 120 s, PPT 170/200 W, clock 5.2 → 4.6 GHz | CPU_ALL + `thermal_limit` + `clock_deficit` (ScenarioBuilder: unsafe to produce) |
| Cooling (COOLING-REF) | all-core 170 W, Tctl 80 → 95 °C after 15 s: clock kept at 5.4 GHz; 5.4 → 4.8 GHz; 4.9 → 4.7 GHz (starts hot); no, NaN or partly missing clock readings | `thermal_limit` without `clock_deficit`; with it; without it (limitation); without it, no panic |
| F9 | VRAM spill: v .987, non-local 0.4 → 2.6 GiB, p99/p50 3.2, g .80 | VRAM + `spill`, `stutter`; GPU not ON |
| F9b | v .98, s 0, no evictions, g .97 | GPU + `vram_full`; VRAM not ON |
| F10 | vsync at 60 Hz: F 16.67 ms, GPU busy 8 ms | CAPPED (`CAPPED_VSYNC`); 0 episodes |
| F10b | G 20 ms, F 33.3 ms at 60 Hz | GPU ON (S = 1) + `vsync_quantised` |
| F10c | in-game 60 fps cap without vsync, CPU wait / F 0.5 | CAPPED (`CAPPED_APP`); see §14, item 6 |
| F10d | spin-waiting 60 fps limiter on 60 Hz (calibration evidence of 2026-10-14, 2 597 s): F p10/p50/p90 16.6/16.7/17.6 ms, CPU busy F − 0.2 ms, CPU wait 0.1 ms, GPU busy 14.4 ms, sync interval 0, present mode 3, no dropped frames | CAPPED (`CAPPED_SPIN`) for every pinned second after the first 10 s run (84.7 % of GAME seconds; the 17.6 ms excursions are kept out of CPU_1T, which falls from 15.2 % to 0.3 % of GAME seconds), median H 0.14; the same on a 144 Hz display; a CPU-bound game varying around 16.7 ms stays CPU_1T (`tests/game_spin_cap.rs`) |
| F11 | LLM partial offload: Ollama-like process holds .95 of VRAM, 12 threads at 1.0, dGPU Compute .35 | MEM_BW (inferred, ≤ Medium); workload AI |
| F12 | foreground video at 60 fps | workload MEDIA; no PresentMon target, no CAPPED; excluded from GAME statistics |
| F13 | VR: mirror presents at 16.67 ms, 3D .97, VideoCodec .5 | GPU (VR), not CAPPED; confidence ≤ Medium |
| F13b | VR: VideoCodec .98, 3D .6; PDH's overall reading .98 (the encoder, its busiest engine), ADLX .6 | `encoder_bound`; GPU never ON (REL-F05: it was ON from PDH's .98 before version 17); no GPU-purchase advice |
| F13c | VR: F13 with VideoCodec .1 and the game's render thread spinning at .97 (k = 1), CPU busy .2 | CPU_1T and GPU both ON at S̃ 1; GPU dominant, `TIE_BREAK`, by the VR tie order (REL-F21: CPU_1T before version 17); the same tie outside VR stays CPU_1T |
| F14 | 16 threads at 1.0, one per core (LPs 0, 2, …, 30), u = .5, AI process | never CPU_1T; CPU_ALL + `thread_pool`, with MEM_BW (inferred) ON and dominant through rule (ii) |
| F15 | one background service thread at 1.0 for 1 h on an idle desktop | IDLE + `bg_spinner`; 0 episodes |
| F16 | i9-13900K layout (P-cores, four E-core clusters): a game presenting in the foreground with P-cores .15 and E-cores .65 busy, 120 s | GAME + `ecore_misplaced` from 30 s; none without the group facts ([cpu-support.md](cpu-support.md) §8.3, `tests/cpu_support.rs`) |
| F17 | F16 with Perfy's window in front from 20 s (GAME-FOCUS) | GAME, no `ecore_misplaced` |
| F18 | i9-13900K all-core at 125 W, broker bits power limit + PL1 | CPU_ALL + `pl1_limit`, no `probable_power_limit` |
| F19 | i9-13900K all-core at 240 W without the broker, clock 5.5 → 4.84 GHz after 20 s; variant 5.5 → 5.335 GHz (Thermal Velocity Boost, 3 %) | `probable_power_limit` (inferred); the variant none |
| CS-F01 | i9-13900K all-core at 240 W, steady clock, no limit data | CPU_ALL, no power tag (the 200 W prior set `probable_power_limit`) |
| F20 | Ryzen 9 7950X (two CCDs, no V-Cache): a game with CCD busy .40 and .35 | `ccd_split_game`, never `x3d_misplaced`; none on a processor with V-Cache on one of two CCDs |
| F21 | i9-13900K at a light load, PROCHOT without the thermal bit | `prochot`, no `thermal_limit` |
| F22 | two discrete GPUs (PG-06): GPU 0 idles at 3D .03, the game is drawn on GPU 1 (3D .98, GPU busy = F, 6 GiB of its memory there) | GPU 1 dominant, workload GAME; GPU 0 not ON |
| F22b | two discrete GPUs: a local model holds 10 GiB on GPU 1 with its Compute engines at .9, a browser uses more CPU | workload AI |

Where they are: the inputs are built from plain values in `crates/perfy-analyze/tests/common/` (F22 and F22b in
`tests/fixtures.rs`), and the expected outputs are asserted in `tests/fixtures.rs`, with the reason each one is
synthetic, `tests/game_spin_cap.rs` (F10d) and `tests/cpu_support.rs` (F16-F21, CS-F01). Notes: F2 checks the `cl.exe`
share per image name (a build runs many `cl.exe` processes); F10c is tested with both variants of §14 item 6; the advice
parts of F5b (D4) and F13b (no GPU-purchase advice) and F12's exclusion from GAME statistics are checked by the tests of
the advisor and session code; these fixtures check the labels they rest on.

Property tests (`tests/properties.rs`): S never decreases when a saturation input rises; all-idle input gives 0
episodes; S alternating .55/.65 gives at most 1 episode; a missing signal never raises the confidence; hostile and
missing inputs never panic; the render GPU is a discrete adapter of the PC, or none.

## 14. Verification, calibration and open items

Verification:

- M6a: the fixtures of §13 and the property tests pass. M6b: offline recompute equals the online result on the same
  trace.
- M6b result (`perfy-collector` `recompute::tests`): each fixture trace (`tests/common/traces.rs`, the 27 traces of
  F1-F15 with their variants) is encoded as the reference machine's series and process rows (`perfy_analyze::synth`),
  fed to the frame sink's online classifier and stored through the writer thread; the offline recompute from the
  store (`recompute::read`) gives the stored record of every second and the stored episodes exactly, for all
  27 traces, and for the traces of F10d, the cooling runs, F16-F21, CS-F01, the AI and the RENDER fixtures (a test
  each). The same holds through the replay path: F1, F2, F6 and F14 written as traces and replayed by the
  console host (`--source replay:`, maximum speed) get one record per second, equal to the recompute. Against the
  offline classifier on the original fixture inputs, which carry signals that the store did not keep (measured at M6b,
  the first row extended at M8.13; the test asserts that row only):

  | Same as on the original inputs | Fixtures | Missing signal |
  |---|---|---|
  | state, dominant and workload every second | F1, F2, F4c, F4d, F5, F5b, F6, F7 (both), F8, F12, F13, F13b, F14, F15 | - (checked by the test; F4c, F12, F13 and F13b since M8.13 stores per-process GPU use and the foreground; the stored F4c seconds carry `x3d_misplaced` and the F4d ones do not, X3D-PLACEMENT) |
  | state and dominant every second, not the workload | F2b (25 %), F3 (92.5 %), F4 (85 %), F4b (0 %), F9b (90 %) | Game Mode being active for GAME (the store keeps the setting only, which the mapper never reads as active): without it the stored seconds reach GAME only through the presenting fallback, after 10 s of presents (F3, F4, F9b), or not at all without frame data (F2b, F4b) |
  | neither | F9 (VRAM spill), F10, F10b, F10c (CAPPED), F11 (MEM_BW rule i) | per-process non-local GPU memory, PresentMon CPU/GPU busy per frame, per-process VRAM |

  Tags that need a missing signal (`power` without board power, `caused_by=MEM` on the pagefile disk without the
  pagefile fact) are not compared. The store keeps the frame timing since M8.6 and the per-process GPU memory since
  AI.1, so the other two rows describe M6b, not today: F10, F10b and F10c now give the same labels through the stored
  form (`crates/perfy-analyze/tests/frame_inputs.rs`).
- RELABEL (§11.3) tests. `perfy-collector` `relabel::tests`: a store written through the online path is aged (its
  labels rewritten as version 4 stored them, F10d's CAPPED_SPIN seconds as LIMITED by CPU_1T, its episodes and
  sessions of version 4); the relabel gives back the live store's labels (2 597 F10d seconds, 2 000+ CAPPED_SPIN),
  episodes and sessions exactly across the 04:00 block boundary, the label rollups and the L2 tier of a compacted,
  rolled-up day, and the live store's chunk bytes (used pages grow by at most 2); an interruption (a stopped plan,
  then a process end between blocks) resumes to the same end; 5.5 h of labels without inputs keep their version 4
  and their blocks are not planned again; a version change across a 20 s gap ends the older build's session there,
  the same gap without one continues it as live. `relabel_worker::tests`: the pacer at 20 ms/s keeps the test
  process under 3 % of one CPU; pauses and stops; the live-load window; the worker through the writer thread, with a
  planner panic (fault battery) recorded as kept and the next block relabelled. `perfy-store` `relabel::tests`:
  pending order, mixed blocks, stale rewrites, rows, refusals, rollups, kept marks, counts with the open
  block, spans, corrupt rows and arbitrary chunk bytes, byte equality with a live store, a crash at
  `relabel.before_commit`.
- RELABEL measured (2026-10-15, release console host on this machine, the store of
  `relabel::tests::slow_relabel_measure_store`: one day, 86 352 s, of an idle desktop with F10d games and F2
  compiles in turn on the reference machine's 165 input series, compacted, rolled up and aged to version 4; the
  host replays an idle trace at its recorded speed, so its live labels do not pause the relabel): the day block took
  9.7 s of busy time and 9.7 s of extra process CPU (10.3 s against 0.64 s for the same 300 s run on the live store),
  112 µs per second of data; a first run while other builds loaded the machine took 14.0 s of busy time
  (below-normal priority: busy time is wall time). At 50 ms/s the pass took 195 s of wall time (49.7 ms/s). The
  commit (the day block's chunks, rows, label and numeric rollups) held the writer thread 187 ms. Peak working set
  59.8 MiB against 13.6 MiB without relabel work: a 30 min slice decodes the 4 h process block of its hours (up to
  35 rows per second in this fixture), as other range reads of process rows do. Where the time goes (experiments,
  not kept): reading takes about 80 %, because every slice decodes the day chunk of each series and the 4 h process
  block again: 4 h slices took 3.7 s (peak 126 MiB), 30 min slices without process rows 10.1 s against 14.0 s.
  Projection: 30 days take about 5 min of busy time and 1.6 h of wall time at 50 ms/s when nothing pauses it, the
  newest week about 23 min, more in proportion to the series and process rows of a larger store.
- RELABEL private bytes with a concurrent Advice evaluation (N3R-F08, 2026-10-16, the same release console host
  with `--pipe`, so that the Advice worker evaluates 15 s after start and every 10 min while the pass runs; the
  stores of `slow_relabel_measure_store` with `PERFY_RELABEL_MEASURE_DAYS` 1 and 7, the 7-day one 604 464 s in 7 day
  blocks; `PrivateMemorySize64` sampled every 250 ms from outside; each run beside the same store before aging,
  where the relabel has nothing to do; one run each, while other builds loaded the machine):

  | Store | Run | Peak private bytes | Steady during the pass | At the Advice evaluations |
  |---|---|---|---|---|
  | 1 day | relabel, 300 s (the whole pass, 203 s) | 37.3 MiB | up to 37.3 MiB | 0.55 s at 15 s and 0.41 s after the pass |
  | 1 day | no relabel work | 7.3 MiB | 7.3 MiB | 0.64 s at 15 s |
  | 7 days | relabel, 660 s (the pass not ended) | 64.3 MiB (15 s) | up to 45.0 MiB | 64.3 MiB at 15 s, 57.5 MiB at 605 s |
  | 7 days | no relabel work | 67.4 MiB (15 s) | about 10 MiB | 67.4 MiB at 15 s, 18.6 MiB at 616 s |

  Every run stays below DEC-81's 100 MB (95.4 MiB) in these samples, which miss an evaluation's peak (the kernel's
  peak, read in the runs of 2026-12-22 below). The pass adds about 35 MiB while it runs (45.0 against
  10.1 MiB); the highest peak is the Advice evaluation's own, at start, with or without a pass (TM-90), and the two
  did not add up in either coincident evaluation. If they did, the 7-day figures would reach about 102 MiB (67.4
  plus 35); the Advice peak of a 30-day window is not measured here. The pass's CPU was 32.7 s over 660 s
  (49.5 ms/s). Since these runs the two take turns (§11.3, Pacing: `read_turns`): the relabel does not read while an
  evaluation runs, so a pass and an evaluation no longer read together, and the peaks of their reads cannot add up.
  What a block's plan holds between its reads stays allocated while an evaluation runs (N3R-F20, TM-93), except what
  item 563 frees: the per-slice state (one slice of inputs), a few MiB (estimated); the label columns of the
  block's relabelled seconds (item 613, BC-3739): one per label series the replay writes, at most 146 whatever
  the catalogue holds (`relabel::LABEL_COLUMNS`; one per label series of the catalogue before the item, so a
  crafted store of 100 000 label series made the plan of a 4 h block hold at least 1.44 GB), each one packed
  sample of 1 to 12 bytes per relabelled second, held until the rewrite is built: 65 426 bytes for the 1 397
  relabelled seconds of the F10d test store's 04:00 block (30 columns, measured), at most 28 945 376 bytes for a
  4 h block of 14 400 relabelled seconds and 155 182 816 bytes for a day block of 86 400, the most a plan replays
  since item 613 (BC-3856: a block with more ticks than a day of the 1 s grid, `relabel::LABEL_BLOCK_TICKS`, comes
  only from a damaged or tampered store and is refused as one that cannot be relabelled, its labels kept; before, a
  block of up to 2^20 ticks was replayed and its columns could reach 1 848 567 904 bytes)
  (`relabel::label_columns_bytes_max`, computed from the caps and asserted in `relabel.rs` beside the label
  block's figure below: the samples, each column's open interval at up to twice its 12 288 bytes, its frozen
  intervals' reference counts and its vectors' slots, and the columns' map; 26 999 488 bytes measured for 146
  columns of 14 400 samples at their largest size, and each column checked against its bound at every length up
  to the tick cap; item 613 stated 25 228 800 and 1 837 105 152 bytes, the samples alone, BC-3736); the machine facts
  of the replay's range (item 517), at most those of 1 001 inventory snapshots: 54.0 to 54.2 MB (51.5 to 51.7 MiB)
  measured at the caps of `MachineFacts::from_items`
  (`recompute::facts_tests::slow_the_facts_of_1001_snapshots_at_the_caps_take_less_than_60_mb`, test profile, six runs
  on 2026-12-21), held until the replay's end, where the facts of the snapshots it never applied are dropped (item
  563); the label block the plan decoded in its first view, with the `label.version` chunk
  read there (item 604): the ticks row, the decoded ticks and the per-tick versions, states, older and relabelled
  flags (19 bytes a tick), about 0.28 MB for a 4 h block of 14 400 ticks, at most 39 108 660 bytes at the caps of a
  damaged or tampered store (2^20 ticks, the ticks row and the chunk at their size caps; computed from the caps and
  asserted in `relabel.rs`, not measured), held until the rewrite is built; since item 613 a block of more than
  86 400 ticks is refused right after that view, so the replay holds at most 1 641 600 bytes of per-tick state
  beside the ticks row and the chunk. The decoded blocks it keeps from one
  slice to the next (§11.3 Replay, item 260, at most 32 MiB, `relabel::KEPT_BLOCKS`; 4.5 MiB over 4 h blocks and
  25.3 MiB over a compacted day of 200 series, measured) are freed before an evaluation that takes the read turn
  during the replay reads, and dropped at the replay's end (item 563). After the replay, the plan holds the rewrite's
  new label chunks beside the columns (item 613, BC-3739): at most 32 MiB with their slots
  (`relabel::REWRITE_CHUNKS_HELD`; a plan past it is refused, its labels kept), 2 871 bytes for the first block
  planned in the aged F10d test store (measured), below about 14 MB for an honest day block of the 146 label series
  at their widest (estimated from the chunk codec at this build's resolutions); before, nothing counted them, and a
  crafted store of 10 000 label series whose samples change at the relabelled seconds made a plan hold about 110 MB
  (the security review of 2026-12-28). Its entry, id and batch slot for each label series of the catalogue, about 250
  to 300 bytes each (estimated by that review), are not capped, as the catalogue itself is not.
  Against DEC-81's 100 MB (95.4 MiB): the label columns of a day block stay below it at the sample sizes this build
  writes (12 614 400 bytes of samples at one byte a sample, about 20 MB at the 1.6 bytes measured, about 26 MB with
  every sample at its widest at this build's resolutions: 2 bytes for a score, a role or the confidence, 3 for the
  reference clock, 7 for the tag bitset) and exceed it only with most samples at 8 bytes or more, such as values
  clamped at alternate ends of the quantum range, which needs label series whose stored scale is tampered with. The
  worst cases of a damaged or tampered store of what the plan itself holds (the holdings it sizes by a cap of its
  own; two others are stated after the sums) are held in two phases.
  During the replay: the columns' 155 182 816 bytes, the facts' 54.2 MB, the kept blocks' 32 MiB, the block state's
  20 827 316 bytes (1 641 600 of per-tick state for 86 400 ticks, the ticks row and the `label.version` chunk at
  their size caps) and the restart rule's rows, 4 227 072 bytes: about 268 MB, 2.7 times DEC-81, if they all reach
  their caps at once. After the replay, the facts and the kept blocks freed: the columns, the block state, the rows,
  the old chunks' 25 608 248 bytes, the rewrite's 32 MiB and the rewrite's copy of the ticks row (8 478 744 bytes at
  its cap): about 248 MB, 2.5 times DEC-81 (the `label.version` chunk counted in both the block state and the old
  chunks). Two holdings are in neither sum, and a damaged or tampered store can make each larger than the whole sum
  (the security review of 2026-12-28, phases-1; item 613, BC-3865): they are stated here, not bounded. (1) The
  process rows of a slice: the read decodes every overlapping process block of the analysed group in full (at most
  `MAX_BLOCK_ROWS`, 2^22 rows, about 470 MiB per block, TM-91 T4-F06, accepted), and `recompute::analysed_seconds`
  then builds for each row a `ProcRowIn` of about 152 bytes (the sum of its fields) that owns a copy of its
  instance's image name, up to the writer's cap of 1 024 bytes: 2^22 rows of 1 176 bytes, 4 932 501 504 bytes
  (about 4.9 GB) beside the decode, for each overlapping block, computed from the caps and not measured; the
  slices of an honest store hold a few MiB (above). (2) The replay's episodes and sessions: every one it emits over
  its range (the warm-up of 1 h, the block of at most 24 h and the tail of at most 24 h: 176 400 s) is kept in
  `Replay::episodes` and `Replay::ended` until the plan returns, and `owns` filters them only after the replay. An
  episode lasts 10 s at least and merges across 15 s, so a resource has at most one per 26 s, 6 784 over the range;
  each keeps the images that take at least 5 % of its resource, at most 20 names of at most 1 024 bytes, about
  21 KB: 143 MB for each resource with process shares, and about 7.5 GB for the 52 of them that the security review
  counted (CPU_ALL, MEM_BW, MEM, COMMIT and 16 GPUs, 16 VRAM and 16 disks), if the classifier marks each of them on
  in each busy period. The episodes that start at a relabelled second are copied into the rewrite's rows, held until
  the writer applies it: at most 3 323 per resource over the block's 86 400 s, about 3.6 GB for the 52. The sessions
  add a holding of the same kind, not counted. These figures are computed from the constants, not measured. Not
  bounded in item 613: sharing each instance's image in `ProcRowIn` (a type of `perfy-analyze`, used by its mapper
  and tests) and keeping at their emission only the replay's rows that start at a relabelled second, with a cap on
  their top lists (it needs the proof that a row's first second is settled before the row ends), are open as a
  follow-up. The measured private bytes of honest stores are in the next item.
- RELABEL private bytes with Advice evaluations, before and after item 563 (2026-12-22): release console hosts of the
  commit before the item and of the item, side by side, each on its own copy of the 7-day store of
  `slow_relabel_measure_store` (604 464 s, 7 day blocks; the reference machine's series) with `--pipe` and the idle
  trace replayed at its recorded speed; since item 254 the worker evaluates only on request, so a debug build of
  `perfy report --pipe <name> --at 2026-10-11T00:00:00Z` asked for the Advice of the 7 days before that time (an
  evaluation of the worker in its read turn) at the times below; `PrivateMemorySize64` sampled every 250 ms from
  outside, and the kernel's peak private bytes (`PeakPagedMemorySize64`, the process's `PeakPagefileUsage`) read
  before the host was stopped; other builds loaded the machine. The 250 ms samples miss an evaluation's peak (the
  evaluations alone, on the store before aging: 54.3 MiB kernel peak, 19.7 MiB highest sample), so the kernel's peak
  is the figure compared with DEC-81's 95.4 MiB:

  | Run (one each unless said) | Evaluations | Peak before 563 | Peak with 563 |
  |---|---|---|---|
  | relabel, 660 s | none | 66.5 MiB | 65.6 MiB |
  | relabel, 330 s (two runs per build) | one at 300 s, during a plan (blocks freed: yes) | 98.1, 98.5 MiB | 74.1, 67.5 MiB |
  | relabel, 420 s | 13, every 30 s from 45 s | 105.2 MiB | 97.2 MiB |
  | relabel, 660 s | 22, every 30 s from 20 s | 109.5 MiB | 108.8 MiB |
  | no relabel work (the store before aging), 200 s | 6, every 30 s from 20 s | | 54.3 MiB |

  The only before-and-after result is the 330 s row, two runs per build: one evaluation during a plan took the peak
  from 98.1 and 98.5 MiB to 74.1 and 67.5 MiB. Against the 660 s runs without evaluations (66.5 and 65.6 MiB), that
  evaluation added about 32 MiB before item 563 and 2 to 9 MiB with it; these differences subtract a peak from runs
  of another length, not paired with the 330 s runs, and a plan's own peak grows while its kept blocks fill (up to
  25.3 MiB over a compacted day), so they are indications, not measurements. The 420 s and 660 s rows are one run per
  build on a loaded machine: their differences (8.0 and 0.7 MiB) are no larger than the 6.6 MiB between the two runs
  with item 563 of the 330 s row, so they do not show whether item 563 changes the case of an evaluation every 30 s.
  In the last run, the timing lines of 21 of the 22 evaluations showed the part "relabel blocks freed"; that build
  did not count the blocks the relabel freed as it ended a step for a waiting evaluation, so 21 is a lower bound.
  With evaluations every 30 s the peak stays above DEC-81's 95.4 MiB in both builds: what reaches it besides the
  kept blocks is not identified (the per-slice state, the label columns, the facts
  of an ordinary store and the rewrite waiting for its commit stay allocated; heap memory freed and allocated again
  at each evaluation may stay committed), open (TM-93, N3R-F20). With the facts of a store written to their caps
  (write access to `data\`, TM-91), their 51.7 MiB add to an evaluation during the replay (estimated, not measured).
- RELABEL old label chunks (item 574, BC-3496, 2026-12-23): the patching of a block read every old label chunk in one
  view (N3R-F02), so at the chunk cap (`chunk::MAX_BLOB`, 10 706 972 bytes, a damaged or tampered store) a plan
  held up to that much per label series at once, about 278 MB with 26 series (computed). It now reads them in
  batches of about `relabel::OLD_CHUNKS_READ` (4 MiB, the batch's slots counted), each in its own view, and holds
  at most `relabel::OLD_CHUNKS_HELD` (25 608 248 bytes: a batch, its last chunk and the `label.version` chunk the
  rewrite keeps). Counted bytes, test profile
  (`relabel::tests::the_read_of_a_blocks_old_chunks_at_their_cap_holds_at_most_its_bound`, four of a block's 29 chunks
  at the cap, the `label.version` chunk and three read after it, so that a capped chunk is read while the version chunk
  is kept, the bound's worst case): 21 414 904 bytes held at most, more than `OLD_CHUNKS_READ` and one cap and under the
  bound, against 42 830 607 for the same block read in one view (since item 604, which keeps the version chunk from the
  plan's first view and compares it in each view: 21 415 962 and 53 537 579). The label chunks of the F10d test store's
  4 h blocks take 1.5 to 1.8 KB, so an ordinary block is still read in one view; the plan is the same with one view per
  chunk, one view in all, or the default
  (`a_plan_that_reads_its_old_chunks_in_several_views_equals_the_plan_that_reads_them_in_one`, 4 h blocks and a
  compacted day), and a chunk over its cap read in a later view is refused as before
  (`a_label_chunk_over_its_cap_read_in_a_later_view_is_refused_as_before`). The decoded samples of the chunk being
  patched and the rewrite's new chunks, built from the block's ticks, are not counted in that bound.
- Explain beside an Advice evaluation and two callers' Explains (item 572, 2026-12-22): release console hosts of the
  commit before the item and of the item, on copies of the 7-day live store of `slow_relabel_measure_store` (no
  relabel work) with 1 001 inventory snapshots at the caps of `MachineFacts::from_items` added in the 300 s before
  2026-10-10T12:00:00Z, with `--pipe` and the idle trace replayed at its recorded speed. A temporary client (an
  uncommitted change, removed) asked over the pipe for the Explain of that second and for the Advice of the 7 days
  before 2026-10-11T00:00:00Z (an evaluation of the worker in its read turn), 20 s after the start; for "two callers"
  the same temporary change gave each request its own caller. The kernel's peak private bytes
  (`PeakPagefileUsage`) were read before the first request and at the end; other builds loaded the PC (processor at
  100 %), so the evaluation took 0.59 to 16.6 s (0.62 s alone on a calmer PC) and the order of the two requests
  varied:

  | Requests | Peak before item 572 | Peak with item 572 |
  |---|---|---|
  | none (before the first request) | 10.8 to 11.8 MB | 10.8 to 11.7 MB |
  | one Explain | 70.9 to 71.3 MB (4 runs) | 70.6 to 71.0 MB (3 runs) |
  | one Advice evaluation | 50.5 to 51.2 MB (5 runs) | 51.0 to 51.3 MB (3 runs) |
  | two callers' Explains at once | 136.9, 137.3, 138.4 MB | 71.5, 71.9, 72.1 MB |
  | Advice and Explain asked 0.1 to 3 s apart, either first (9 runs each) | 70.9 to 110.7 MB | 50.3 to 72.2 MB |

  An Explain over the store at the caps adds about 60 MB to the process (the facts, 54 MB, and the recompute), an
  Advice evaluation about 40 MB. Before the item the two callers' Explains added up every time, and an Explain beside
  an evaluation reached 77.1 to 110.7 MB in the 5 of 9 runs where the two overlapped (105.6 MiB, above DEC-81's
  95.4 MiB). With the item no run exceeded 72.2 MB (68.9 MiB): the second Explain waited for the first (answered in
  1.19 to 1.36 s against 0.64 to 0.79 s), an evaluation asked during an Explain waited for it (the part "Explain",
  0.51 s), and in one run an Explain asked 3 s after the Advice, while the evaluation read (it had not ended 35 s
  later on the loaded PC), was answered `Timeout` after 5.0 s without reading (peak 50.3 MB); that is the cost of the
  turn when the evaluation runs longer than the query timeout. The Explain's reply was the same 17 lines in every run.
  Not bounded by the turns: one Explain that reads for longer than 5 s (on a PC slowed more than six times) can have the
  evaluation read beside it (§12), as a relabel step that does not end does: since item 612 the evaluation waits for the
  Explains asked before it, the last of which may take its turn up to 5 s after the evaluation asked, and its wait is 10
  s (up to item 612 it took an Explain reading for longer than 10 s); a stream of Explains that took the turn in
  succession for those 10 s did the same up to item 603, which gives a waiting evaluation the turn before the Explains
  asked after it.
- Acceptance (V4, M10): scenarios S1-S7 are recorded by scripts that write the UTC window and expected labels; the
  exported trace is scored offline. Run A calibrates the [P] thresholds; run B must match within ±10 points and then
  becomes a regression trace. Run A is done (2026-10-16, no threshold moved:
  [../dev/runs/M10-calibration-runA-2026-10-16.md](../dev/runs/M10-calibration-runA-2026-10-16.md)), run B is not
  started. Expected: S1 idle → IDLE ≥ 90 %; S2 `cargo build --release -j32` → CPU_ALL ≥ 60 % of
  active seconds; S3a GPU benchmark at 4K, vsync off → GPU ≥ 70 %; S3b vsync on → CAPPED ≥ 70 %; S4 LLM > 16 GB, full
  offload → VRAM, partial offload → CPU_ALL / MEM_BW; S5 memory stress → MEM (+ COMMIT); S6 sequential write to
  `D:\perfy-scenario\` → DISK D: (`smr_cliff` only if the cliff appears); S7 all-core AVX-512 for 120 s → CPU_ALL +
  power-limit tag.
- Calibration tool (M10.5): `cargo xtask calibrate` reads the scenario results (`scripts/dev/scenarios.ps1`, one JSON
  and one `perfy export` CSV per run) and writes a proposal file for run A, never a change: for 13 [P] thresholds
  (`xtask/src/calibrate.rs` `PARAMS`: the idle gate's `u` and `g`, CPU_ALL's `u_core` ramp, GPU's `rb` ramp, COMMIT,
  VRAM spill and fill, the power-limit ratio for PPT and RAPL, paging, CAPPED quantisation, the SMR drop ratio and
  the thermal margin), the per-second signal in each scenario that must reach the threshold (with the share the
  plan requires) or stay below it (with the share it may reach) gives a bound; the decision is keep (the current
  value is in the allowed interval), a suggested value in the middle of the interval (ramps shifted with their
  width), a conflict between scenarios, or no evidence. A ramp's threshold is its onset, where S reaches 0.6. The
  current values are checked against the source text by a test. `--accept` checks run B: its own expectations,
  and every state, dominant-resource and tag share present in 5 % of either run within 10 points of run A.
  Process rows are not exported, so CPU_1T, MEM_BW and the per-process VRAM signals get no evidence there.
- One real session per workload class (PA-1): Quest Link game → VR; 60 Hz vsync game → GAME / CAPPED; Ollama model
  > 16 GB → AI; `perfy run -- cargo build -r` → BUILD natively and VM inside WSL2; 4K60 video → MEDIA.
- M10 records which engine (3D or Compute 0) carries Ollama ROCm and LM Studio Vulkan inference, and checks that ADLX
  GPU usage agrees. Known so far: LM Studio's Vulkan inference is on no PDH engine, ADLX reads it (#83, 2026-10-16);
  ADLX leaves the video codec engine out (2026-11-22, §5.3). Not reproduced on 2026-11-22: the Vulkan loader of this
  desktop failed (an ICD manifest path that no longer exists), so which engine a Vulkan compute load reaches with the
  current driver is open; `g` counts the vendor library's reading and the Other class either way.

Open items and resolved inconsistencies:

1. PPT prior: removed (CS-F01, cpu-support.md §2): a constant of this machine (200 W) made the power tags of every
   other CPU wrong. Without the SDK `probable_power_limit` uses the SDK's PPT limit when it is known, else the
   plateau rule. The thermal limit's 95 °C default is replaced by the model's TjMax (CS-F02).
2. Processor queue comes from the class 5 snapshot, not the `\System` counter (critic: 3.5 ms per collect).
3. App→workload map and WAN speed: PA-1 and PA-12 place them in Settings, but no pipe request may change configuration
   (ADV-03). They are admin settings in `config.toml` `[analytics]`, shown read-only in the UI; a change applies after
   `PARAMCHANGE` and to history through the offline recompute. M8.15: the app map is implemented (§4); the running
   classifier applies a reloaded map from the next second (its open episodes end there, as at a gap); Explain
   (`query explain`) uses the map of the `config.toml` next to the database, else the one above its folder (the
   service's layout). The WAN speed has no key yet.
4. Per-process evicted bytes (PA-13) are not available without per-process D3DKMT queries, which LP-6 excludes; spill
   uses adapter evictions, non-local growth and stutter.
5. COMMIT and MEM_BW (added by PA-5/PA-6) have no tie-order position and no coverage weights in the sources; both were
   set in M6a. Provisional tie order (M6a.4): VRAM > MEM > DISK > COMMIT > MEM_BW > CPU_1T > CPU_ALL >
   GPU > NET; COMMIT after DISK because commit-only pressure has free fixes while a saturated disk slows the work
   now, MEM_BW before the CPU resources it explains. Provisional coverage weights (M6a.3): COMMIT = commit / limit .6,
   commit limit .2, GPU `Total Committed` .1, VM commit .1; MEM_BW = thread times .4, per-process VRAM .3, dGPU
   utilisation .2, `u_core` .1.
6. F10c: with a 60 fps cap on a 60 Hz display, F ≈ T, so the ±3 % quantisation test alone cannot tell an app limiter
   from vsync. The second signal is PresentMon's `SyncInterval` (M8.6), stored as `frame.sync_interval` (the most
   frequent value of the second): 0 (presents without vsync) makes F count as not quantised, otherwise the ±3 % test
   decides. F10c is tested both ways: a 60 fps cap with sync interval 0, and a 50 fps cap without the signal. The
   present mode is stored too (`frame.present_mode`) but not used by the rule (the GAME fallback uses it since
   GAME-LOWFPS, §4). Captured on the development PC: -1 (unknown) for a D3D9 window, which is no signal; sync interval 0
   and present mode 3 for a game with vsync off and a 60 fps limiter (2026-10-14,
   [../dev/runs/calibration-2026-10-14-game.md](../dev/runs/calibration-2026-10-14-game.md)). F10, F10b and F10c give
   the same labels through the stored form (`tests/frame_inputs.rs`).
7. The MEDIA "Video Codec busy" threshold and the `LOW_COVERAGE` cut-off are [P] values without a source, set in M6a;
   the scenarios S1-S7 give no evidence for them (`NO_EVIDENCE` in `xtask/src/calibrate.rs`). Provisional defaults:
   MEDIA Video Codec ≥ 0.05 (`MEDIA_VIDEO_CODEC_BUSY`, equal to the VR codec share, so that a hardware 4K60 decode at a
   few percent of the engine counts; M6a.2); `LOW_COVERAGE` when the coverage behind the label is < 0.5
   (`LOW_COVERAGE_CUTOFF`, M6a.4).
8. The iGPU passes the D3DKMT type filter; it is tracked as a sensor only, not scored as a GPU resource (provisional
   default, M6a.3, `SCORE_INTEGRATED_GPU = false`), also on a PC without a discrete GPU. On the development PC it
   carries no game or inference load here, and its "dedicated" memory is a carve-out of system RAM, so the VRAM spill
   rules do not apply to it.
9. COMMIT causality needs a growth window that the sources do not give. Provisional default (M6a.5,
   `COMMIT_GROWTH_WINDOW_SECONDS`): commit, GPU `Total Committed` and VM commit growth over the last 60 s.
