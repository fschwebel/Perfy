# Metrics: the catalogue of stored metric names

Every metric name Perfy stores, with the entity forms it is stored on, its unit, kind, resolution, source and
provider. The table is generated from `perfy_model::metrics::METRICS`; providers, replay scenarios and fixtures build or
check their series descriptions against it, so names, units and resolutions cannot drift between them.

Status: append-only since the M2c format freeze (DEC-133, 2026-10-13); rows with a provider and planned rows, named
ahead of theirs, are told apart by the Status column; checked against the code 2026-12-31 (0.3.485)

Related documents: [sensors.md](sensors.md) (sources, entity identity §15), [storage.md](storage.md) (series and
`metric` tables §4, resolution table §9), [analytics.md](analytics.md) (classifier inputs),
[../dev/conventions.md](../dev/conventions.md) §7.1 (units).

## 1. Rules

- **Identity**: a series is `UNIQUE(metric, entity, source)` (sensors.md §15). The catalogue has one row per
  (metric, source). All rows of one metric share its unit and kind (the store's `metric` table holds one of each);
  their resolutions may differ, since a source with a coarser native LSB keeps it (storage.md §9).
- **Names**: `<domain>.<quantity>[.<qualifier>...]`, lower-case words separated by dots, `_` inside a word
  (`gpu.util.video_codec`, `mem.page_faults`); at most 96 bytes (`MetricName`). The domain is the entity kind or the
  data family (`cpu`, `mem`, `gpu`, `disk`, `net`, `frame`, `self`, `board` for the mainboard's sensors and the ACPI
  thermal zones, `cooler` for the AIO cooler, `proc` for the system's process counts, `label` for the classifier's
  per-second labels, `session` for the console session's values from the agent, `power` for the power source and
  Windows' power state, and `battery` for the system batteries); qualifiers narrow the quantity (`cpu.power.package`,
  `net.rx.errors`); a limit is the quantity followed by `.limit` (`mem.commit.limit`, `cpu.ppt.limit`). The unit is
  metadata, never part of the name: no `_ms`, `_per_s` or `_mib` suffixes (`bytes` and `ops` in `disk.read.bytes` and
  `disk.read.ops` name what is counted).
- **Units**: metric only ([../dev/conventions.md](../dev/conventions.md) §7.1). Utilisation is a ratio 0-1,
  temperatures °C, clocks Hz, power W, voltages V, currents A, energy J, sizes B, rates B/s or 1/s, durations s, fan
  and pump speeds rpm, the Wi-Fi signal dBm. Network rates are stored in B/s and shown in bit/s.
- **Resolution**: max(sensor LSB, storage.md §9 step). A row is never finer than the table (checked by
  `resolutions_are_never_finer_than_the_storage_table`), except `label.clock.reference` (0.5 MHz, storage.md §9);
  quantities without a table row (operation rates, latencies, durations, counts) carry their own resolution here.
- **Sources**: short lower-case names of the API or component that produced the value (`SourceName`): `pdh-cpu`,
  `pdh-mem`, `pdh`, `pdh-tz` (the ACPI thermal zones), `emi`, `d3dkmt`, `iphlp`, `wlan`, `nvme`, `ata`, `volume` (the
  space of the fixed volumes), `nt-proc`, `collector`, `analytics` (the online classifier,
  [analytics.md](analytics.md) §11.1), `rmsdk` (Ryzen Master SDK) and `pawnio` (board, CPU and DIMM sensors), both
  through the broker, `agent`, `adlx`, `adl`, `nvml` and `kraken` (the console session's agent: its session values, the
  AMD and NVIDIA GPU libraries and the AIO cooler), `presentmon` (frame timing), `power` (Windows' power state:
  effective power mode and Energy saver) and `battery` (the power manager's battery state and the battery class
  driver's static information; written only while a system battery is present). Their display names are in
  `crates/perfy-model/src/source_names.rs`.
- **Entities** (column "Entities"): `sys`, `mem`, `pkg` = `cpu/pkgP`, `ccd` = `cpu/pkgP/ccdC`, `core` =
  `cpu/pkgP/ccdC/coreK`, `lp` = `cpu/pkgP/ccdC/coreK/lpN`, `gpu` = `gpu/<PnP instance id>`, `disk` =
  `disk/<model>/<serial>`, `net` = `net/<interface GUID>`, `chip` = `chip/<name>`. Processes are not series (process
  tables, storage.md §4).
- **Plausible range** (column "Plausible", DEC-125): the physical range of the metric, shared by all its sources
  (`perfy_model::metrics::PLAUSIBLE`). The collector's runtime checks every reading of every provider against it
  (`metrics::plausibility`): a finite value outside the range is kept as read and flagged IMPLAUSIBLE, a NaN or an
  infinity is stored without a value and flagged IMPLAUSIBLE. Analytics, rollups, charts, comparisons and advice
  ignore IMPLAUSIBLE samples; the UI shows them tagged "implausible". A failed read stays SOURCE_ERROR (no value), so
  "read failed" and "read gave nonsense" remain distinct. The ranges are deliberately generous: they catch only
  readings no consumer PC can produce, now or in the next years (temperatures -40 to 200 °C, shares of time -5 to
  105 % since counters drift, clocks up to 15 GHz, power up to 3 000 W per device, fans up to 30 000 rpm, sizes up
  to 1 EiB, which also catches wrapped negative 64-bit counters), never unusual ones; when in doubt a range is
  widened. "any finite" means no physical range (codes, labels). A provider still clamps the small drift it knows
  (flagged CLAMPED) and leaves sentinels such as "0 = not reported" absent, not implausible.
- **Kinds**: `gauge` (a level or a rate over the tick), `delta` (amount per tick from a cumulative counter; wraps use
  the counter bits), `state` (an enumerated value).
- **Changes**: a new series adds its row in the same commit as the provider, scenario or fixture that uses it. Since
  the M2c freeze a row is never renamed or removed and its unit and kind never change. The store refuses a series
  whose resolution differs from the stored one (`CatalogueError::Conflict`), so another resolution needs a new metric
  or source name. A planned row moves to implemented when its provider lands, with the provider's real source and
  resolution.

## 2. Catalogue

Status column: the milestone or item in which a provider started writing the row, or `planned` and one for a row named
ahead of its provider. The provider column names the `perfy_collect::providers` module (`cpu`, `memory`, `power`,
`gpu`, `disk`, `disk_health`, `disk_fill`, `net`, `process`, `self_cost`, `power_mode`, `battery`; `gpu temperature`,
`net (wi-fi)` and `thermal zone` are `gpu::temperature_factory`, `net::wlan_factory` and `thermal_zone`),
`frametiming` for `perfy_collect::frametiming`, `analytics` for the label series of the collector's online classifier
(sample group `labels`), `broker client` for the `rmsdk` and `pawnio` series the collector reads from the broker
(`perfy-collector/src/broker_client.rs`), `agent ...` for the series it writes from the agent's messages
(`agent_source.rs`, `agent_gpu.rs` and `agent_cooler.rs` of the same crate), or the planned component.

<!-- metrics:begin (generated from perfy_model::metrics::METRICS; PERFY_BLESS=1 cargo test -p perfy-model --test metrics_doc rewrites it) -->
| Metric | Entities | Unit | Resolution | Plausible | Kind | Source | Provider | Status | Meaning |
|---|---|---|---|---|---|---|---|---|---|
| `cpu.busy` | lp, ccd, pkg | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh-cpu` | cpu | M2a | `% Processor Time`; CCD and package: mean of their logical processors |
| `cpu.parked` | lp | count | 1 | 0 to 1 | state | `pdh-cpu` | cpu | M2a | parked flag from CPU sets (0 or 1) |
| `cpu.utility` | ccd, pkg | 1 | 0.1 % | 0 % to 2000 % | gauge | `pdh-cpu` | cpu | M2a | `% Processor Utility`, mean |
| `cpu.privileged` | ccd, pkg | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh-cpu` | cpu | M2a | `% Privileged Time`, mean |
| `cpu.dpc` | ccd, pkg | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh-cpu` | cpu | M2a | `% DPC Time`, mean |
| `cpu.interrupt` | ccd, pkg | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh-cpu` | cpu | M2a | `% Interrupt Time`, mean |
| `cpu.performance` | ccd, pkg | 1 | 0.1 % | 0 % to 2000 % | gauge | `pdh-cpu` | cpu | M2a | `% Processor Performance`, mean |
| `cpu.freq.actual` | core, ccd, pkg | Hz | 1 MHz | 0 GHz to 15 GHz | gauge | `pdh-cpu` | cpu | M2a | `Processor Frequency` × `% Processor Performance`; core: maximum of the SMT siblings; CCD and package: mean |
| `cpu.freq.effective` | core | Hz | 1 MHz | 0 GHz to 15 GHz | gauge | `pdh-cpu` | cpu | M2a | maximum over the SMT siblings of actual frequency × busy |
| `cpu.power.package` | pkg | W | 0.1 W | 0 W to 3000 W | gauge | `emi` | power | M2a | RAPL package power (not PPT) |
| `cpu.power.core` | core | W | 0.1 W | 0 W to 3000 W | gauge | `emi` | power | M2a | RAPL core power |
| `cpu.power.cores` | ccd, pkg | W | 0.1 W | 0 W to 3000 W | gauge | `emi` | power | M2a | sum of the RAPL core channels; without core channels (Intel) the package's PP0 channel |
| `cpu.power.noncore` | pkg | W | 0.1 W | -5 W to 3000 W | gauge | `emi` | power | M2a | package minus the sum of the cores (or PP0) |
| `cpu.energy.package` | pkg | J | 1 mJ | 0 J to 30000 J | delta | `emi` | power | M2a | RAPL package energy per tick (64-bit counter) |
| `cpu.energy.core` | core | J | 1 mJ | 0 J to 30000 J | delta | `emi` | power | M2a | RAPL core energy per tick (64-bit counter) |
| `cpu.tctl` | pkg | °C | 0.125 °C | -40 °C to 200 °C | gauge | `rmsdk` | broker client | M4b | Tctl (`dTemperature`; native LSB 0.125 °C) |
| `cpu.ppt` | pkg | W | 0.1 W | 0 W to 3000 W | gauge | `rmsdk` | broker client | M4b | package power tracking (PPT) value |
| `cpu.ppt.limit` | pkg | W | 0.1 W | 1 W to 10000 W | gauge | `rmsdk` | broker client | M4b | PPT limit |
| `cpu.tdc` | pkg | A | 0.1 A | 0 A to 3000 A | gauge | `rmsdk` | broker client | M4b | VDD thermal design current (TDC) value |
| `cpu.tdc.limit` | pkg | A | 0.1 A | 0 A to 10000 A | gauge | `rmsdk` | broker client | M4b | VDD TDC limit |
| `cpu.edc` | pkg | A | 0.1 A | 0 A to 3000 A | gauge | `rmsdk` | broker client | M4b | VDD electrical design current (EDC) value |
| `cpu.edc.limit` | pkg | A | 0.1 A | 0 A to 10000 A | gauge | `rmsdk` | broker client | M4b | VDD EDC limit |
| `cpu.htc.limit` | pkg | °C | 0.1 °C | -40 °C to 200 °C | gauge | `rmsdk` | broker client | M4b | hardware thermal control (cHTC) limit |
| `cpu.voltage.core` | pkg | V | 0.001 V | 0 V to 3 V | gauge | `rmsdk` | broker client | M4b | peak core voltage (`dPeakCoreVoltage`) |
| `cpu.voltage.soc` | pkg | V | 0.001 V | 0.5 V to 2 V | gauge | `rmsdk` | broker client | M4b | SoC voltage (`dSocVoltage`) |
| `cpu.tctl` | pkg | °C | 0.125 °C | -40 °C to 200 °C | gauge | `pawnio` | broker client | M9 | Tctl from SMN `THM_TCON_CUR_TMP` (AMDFamily17; native LSB 0.125 °C) |
| `cpu.temp.ccd` | ccd | °C | 0.125 °C | -40 °C to 200 °C | gauge | `pawnio` | broker client | M9 | CCD temperature from SMN (AMDFamily17; Zen 5 desktop layout; native LSB 0.125 °C) |
| `board.temp` | chip | °C | 0.5 °C | -40 °C to 200 °C | gauge | `pawnio` | broker client | M9 | Super I/O temperature input `chip/nct6687d-r.tempN` (native LSB 0.5 °C; names in sensors.md §10.1) |
| `board.voltage` | chip | V | 0.001 V | 0 V to 20 V | gauge | `pawnio` | broker client | M9 | Super I/O voltage input `chip/nct6687d-r.vinN`, after the board's divider (sensors.md §10.1) |
| `board.fan.speed` | chip | rpm | 1 rpm | 0 rpm to 30000 rpm | gauge | `pawnio` | broker client | M9 | fan or pump speed `chip/nct6687d-r.fanN` (0 when stopped or absent) |
| `board.fan.duty` | chip | 1 | 0.4 % | -5 % to 105 % | gauge | `pawnio` | broker client | M9 | fan or pump duty `chip/nct6687d-r.fanN` as read, where page 1 holds it (Perfy never sets it; native LSB 1/255) |
| `board.temp.zone` | chip | °C | 0.1 °C | -40 °C to 200 °C | gauge | `pdh-tz` | thermal zone | 241 | ACPI thermal zone temperature `chip/acpitz:<zone>` (`High Precision Temperature` of `Thermal Zone Information`, tenths of a kelvin); which sensor a zone reads is not named |
| `mem.dimm.temp` | chip | °C | 0.25 °C | -40 °C to 200 °C | gauge | `pawnio` | broker client | M9 | DDR5 SPD5118 hub temperature `chip/spd5118-5X` (X: the SMBus address; native LSB 0.25 °C) |
| `cpu.temp.package` | pkg | °C | 1 °C | -40 °C to 200 °C | gauge | `pawnio` | broker client | planned CS | Intel package temperature: TjMax minus the `IA32_PACKAGE_THERM_STATUS` readout (native LSB 1 °C) |
| `cpu.temp.core` | core | °C | 1 °C | -40 °C to 200 °C | gauge | `pawnio` | broker client | planned CS | Intel core temperature: TjMax minus the `IA32_THERM_STATUS` readout, when valid (native LSB 1 °C) |
| `cpu.temp.limit` | pkg | °C | 1 °C | -40 °C to 200 °C | gauge | `pawnio` | broker client | planned CS | Intel temperature limit: TjMax minus the TCC offset (`MSR_TEMPERATURE_TARGET`) |
| `cpu.throttle` | pkg | count | 1 | any finite | state | `pawnio` | broker client | planned CS | Intel throttle reasons as a Perfy bitmask (cpu-support.md §4.3), OR of the package and every core in the tick |
| `cpu.pl1.limit` | pkg | W | 0.125 W | 0 W to 10000 W | gauge | `pawnio` | broker client | planned CS | Intel PL1 from `MSR_PKG_POWER_LIMIT`, when enabled |
| `cpu.pl2.limit` | pkg | W | 0.125 W | 0 W to 10000 W | gauge | `pawnio` | broker client | planned CS | Intel PL2 from `MSR_PKG_POWER_LIMIT`, when enabled |
| `cpu.pl1.time` | pkg | s | 0.001 s | 0 s to 1e9 s | gauge | `pawnio` | broker client | planned CS | Intel PL1 time window (Tau) from `MSR_PKG_POWER_LIMIT` |
| `cpu.voltage.core` | core | V | 0.001 V | 0 V to 3 V | gauge | `pawnio` | broker client | planned CS | Intel core VID from `IA32_PERF_STATUS` (decoding unverified) |
| `cpu.power.graphics` | pkg | W | 0.1 W | 0 W to 3000 W | gauge | `emi` | power | CS | Intel RAPL PP1 (integrated graphics) power (channel seen on a Core i5-8250U, check T1) |
| `cpu.energy.graphics` | pkg | J | 1 mJ | 0 J to 30000 J | delta | `emi` | power | CS | Intel RAPL PP1 energy per tick |
| `cpu.power.dram` | pkg | W | 0.1 W | 0 W to 3000 W | gauge | `emi` | power | CS | Intel RAPL DRAM (memory) power (channel seen on a Core i5-8250U, check T1; laptop parts may model it) |
| `cpu.energy.dram` | pkg | J | 1 mJ | 0 J to 30000 J | delta | `emi` | power | CS | Intel RAPL DRAM energy per tick |
| `cpu.performance.limit` | pkg | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh-cpu` | cpu | CS | `% Performance Limit`, minimum over the logical processors |
| `cpu.performance.limit.flags` | pkg | count | 1 | any finite | state | `pdh-cpu` | cpu | CS | `Performance Limit Flags`, OR over the logical processors (bits undocumented) |
| `cooler.temp.coolant` | chip | °C | 0.1 °C | -40 °C to 200 °C | gauge | `kraken` | agent cooler | M9 | coolant temperature `chip/kraken` (native LSB 0.1 °C) |
| `cooler.pump.speed` | chip | rpm | 1 rpm | 0 rpm to 30000 rpm | gauge | `kraken` | agent cooler | M9 | pump speed `chip/kraken` |
| `cooler.pump.duty` | chip | 1 | 1 % | -5 % to 105 % | gauge | `kraken` | agent cooler | M9 | pump duty `chip/kraken` as read (Perfy never sets it; native LSB 1 %) |
| `cooler.fan.speed` | chip | rpm | 1 rpm | 0 rpm to 30000 rpm | gauge | `kraken` | agent cooler | M9 | radiator fan speed `chip/kraken` |
| `cooler.fan.duty` | chip | 1 | 1 % | -5 % to 105 % | gauge | `kraken` | agent cooler | M9 | radiator fan duty `chip/kraken` as read (native LSB 1 %) |
| `mem.total` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh-mem` | memory | M2a | physical memory visible to Windows (`GlobalMemoryStatusEx`) |
| `mem.available` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh-mem` | memory | M2a | `Available Bytes` |
| `mem.used` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh-mem` | memory | M2a | total minus available |
| `mem.commit` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh-mem` | memory | M2a | `Committed Bytes` |
| `mem.commit.limit` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh-mem` | memory | M2a | `Commit Limit` |
| `mem.standby` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh-mem` | memory | M2a | sum of the three Standby Cache counters |
| `mem.modified` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh-mem` | memory | M2a | `Modified Page List Bytes` |
| `mem.free` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh-mem` | memory | M2a | `Free & Zero Page List Bytes` |
| `mem.standby.lifetime` | mem | s | 1 s | 0 s to 1e9 s | gauge | `pdh-mem` | memory | M2a | `Long-Term Average Standby Cache Lifetime (s)` |
| `mem.pagefile.usage` | mem | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh-mem` | memory | M2a | `Paging File(_Total)\% Usage` |
| `mem.page_faults` | mem | 1/s | 1/s | 0/s to 1e12/s | gauge | `pdh-mem` | memory | M2a | `Page Faults/sec` |
| `mem.pages_input` | mem | 1/s | 1/s | 0/s to 1e12/s | gauge | `pdh-mem` | memory | M2a | `Pages Input/sec` (hard page-ins) |
| `mem.pages_output` | mem | 1/s | 1/s | 0/s to 1e12/s | gauge | `pdh-mem` | memory | M2a | `Pages Output/sec` |
| `mem.repurposed` | mem | 1/s | 1/s | 0/s to 1e12/s | gauge | `pdh-mem` | memory | M2a | `Transition Pages RePurposed/sec` |
| `proc.count` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `nt-proc` | process | M2a | processes, without the idle process |
| `proc.threads` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `nt-proc` | process | M2a | threads, without the idle process |
| `proc.handles` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `nt-proc` | process | M2a | open handles |
| `cpu.queue.ready` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `nt-proc` | process | M2a | threads in the Ready or DeferredReady state |
| `cpu.context_switches` | sys | 1/s | 1/s | 0/s to 1e12/s | gauge | `nt-proc` | process | M2a | context switches per second (32-bit counter) |
| `cpu.system_calls` | sys | 1/s | 1/s | 0/s to 1e12/s | gauge | `nt-proc` | process | M2a | system calls per second (32-bit counter) |
| `cpu.thread.max_busy` | sys | 1 | 0.1 % | -5 % to 105 % | gauge | `nt-proc` | process | M2a | CPU share of the busiest thread (analytics `t`) |
| `cpu.thread.saturated` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `nt-proc` | process | M2a | threads at 0.9 or more in the process owning the busiest thread (analytics `k`) |
| `mem.compressed` | mem | B | 1 MiB | 0 B to 1 EiB | gauge | `nt-proc` | process | M2a | working set of the Memory Compression process |
| `gpu.util` | gpu | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh` | gpu | M2b | busiest engine of the adapter |
| `gpu.util.3d` | gpu | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh` | gpu | M2b | busiest 3D engine |
| `gpu.util.compute` | gpu | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh` | gpu | M2b | busiest compute engine |
| `gpu.util.copy` | gpu | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh` | gpu | M2b | busiest copy engine |
| `gpu.util.video_codec` | gpu | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh` | gpu | M2b | busiest video decode, encode or codec engine |
| `gpu.util.other` | gpu | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh` | gpu | M2b | busiest other engine (JPEG, security, timer, ...) |
| `gpu.vram.dedicated` | gpu | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh` | gpu | M2b | `GPU Adapter Memory\Dedicated Usage` |
| `gpu.vram.shared` | gpu | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh` | gpu | M2b | `GPU Adapter Memory\Shared Usage` (system memory used by the GPU) |
| `gpu.proc.first.pid` | gpu | count | 1 | 0 to 9.007199254740992e15 | state | `pdh` | gpu | AI.1 | process ID of the process with the most GPU memory resident (local + non-local) on the adapter |
| `gpu.proc.first.local` | gpu | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh` | gpu | AI.1 | its `GPU Process Memory\Local Usage` (resident in VRAM on a discrete GPU) |
| `gpu.proc.first.non_local` | gpu | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh` | gpu | AI.1 | its `GPU Process Memory\Non Local Usage` (system memory used through the GPU) |
| `gpu.proc.second.pid` | gpu | count | 1 | 0 to 9.007199254740992e15 | state | `pdh` | gpu | AI.1 | process ID of the process with the second most GPU memory on the adapter |
| `gpu.proc.second.local` | gpu | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh` | gpu | AI.1 | its `GPU Process Memory\Local Usage` |
| `gpu.proc.second.non_local` | gpu | B | 1 MiB | 0 B to 1 EiB | gauge | `pdh` | gpu | AI.1 | its `GPU Process Memory\Non Local Usage` |
| `gpu.vram.evicted` | gpu | B | 1 MiB | 0 B to 1 EiB | delta | `d3dkmt` | gpu statistics | planned M2b | D3DKMT `TotalBytesEvicted` per tick |
| `gpu.temp` | gpu | °C | 0.1 °C | -40 °C to 200 °C | gauge | `d3dkmt` | gpu temperature | M2b | D3DKMT `ADAPTERPERFDATA` temperature |
| `gpu.util` | gpu | 1 | 0.1 % | -5 % to 105 % | gauge | `adlx` | agent ADLX | M4a | ADLX `GPUUsage` |
| `gpu.clock` | gpu | Hz | 1 MHz | 0 GHz to 15 GHz | gauge | `adlx` | agent ADLX | M4a | graphics clock (ADLX `GPUClockSpeed`) |
| `gpu.clock.memory` | gpu | Hz | 1 MHz | 0 GHz to 15 GHz | gauge | `adlx` | agent ADLX | M4a | memory clock (ADLX `GPUVRAMClockSpeed`) |
| `gpu.temp` | gpu | °C | 0.1 °C | -40 °C to 200 °C | gauge | `adlx` | agent ADLX | M4a | edge temperature (ADLX `GPUTemperature`) |
| `gpu.temp.hotspot` | gpu | °C | 0.1 °C | -40 °C to 200 °C | gauge | `adlx` | agent ADLX | M4a | hotspot (junction) temperature (ADLX `GPUHotspotTemperature`) |
| `gpu.temp.memory` | gpu | °C | 0.1 °C | -40 °C to 200 °C | gauge | `adlx` | agent ADLX | M4a | memory temperature (ADLX `GPUMemoryTemperature`) |
| `gpu.power.board` | gpu | W | 0.1 W | 0 W to 3000 W | gauge | `adlx` | agent ADLX | M4a | total board power (ADLX `GPUTotalBoardPower`) |
| `gpu.power.limit` | gpu | W | 0.1 W | 0 W to 3000 W | gauge | `adlx` | agent ADLX | GPU-POWER-CAP | board power limit in effect (ADLX manual power tuning percentage converted with the board-power sensor range; #79) |
| `gpu.temp.hotspot.limit` | gpu | °C | 0.1 °C | -40 °C to 200 °C | gauge | `adlx` | agent ADLX | GPU-POWER-CAP | hotspot temperature limit (maximum of the ADLX `GPUHotspotTemperature` range; #79) |
| `gpu.fan.speed` | gpu | rpm | 1 rpm | 0 rpm to 30000 rpm | gauge | `adlx` | agent ADLX | M4a | fan speed (ADLX `GPUFanSpeed`; 0 in zero-rpm mode) |
| `gpu.fan.duty` | gpu | 1 | 1 % | -5 % to 200 % | gauge | `adlx` | agent ADLX | M4a | fan duty (ADLX `GPUFanDuty`, native LSB 1 %) |
| `gpu.vram.used` | gpu | B | 1 MiB | 0 B to 1 EiB | gauge | `adlx` | agent ADLX | M4a | VRAM in use (ADLX `GPUVRAM`; ADLX MB are MiB) |
| `gpu.voltage` | gpu | V | 0.001 V | 0 V to 3 V | gauge | `adlx` | agent ADLX | M4a | graphics voltage (ADLX `GPUVoltage`) |
| `gpu.util.memory` | gpu | 1 | 1 % | -5 % to 105 % | gauge | `adl` | agent ADL | M4a | memory controller activity (ADL PMLog `INFO_ACTIVITY_MEM`, native LSB 1 %) |
| `gpu.util` | gpu | 1 | 1 % | -5 % to 105 % | gauge | `nvml` | agent NVML | CP.1 | share of the sample period with a kernel running (NVML utilisation `gpu`, native LSB 1 %) |
| `gpu.util.memory` | gpu | 1 | 1 % | -5 % to 105 % | gauge | `nvml` | agent NVML | CP.1 | share of the sample period with device memory read or written (NVML utilisation `memory`, native LSB 1 %) |
| `gpu.clock` | gpu | Hz | 1 MHz | 0 GHz to 15 GHz | gauge | `nvml` | agent NVML | CP.1 | graphics clock (NVML `NVML_CLOCK_GRAPHICS`) |
| `gpu.clock.memory` | gpu | Hz | 1 MHz | 0 GHz to 15 GHz | gauge | `nvml` | agent NVML | CP.1 | memory clock (NVML `NVML_CLOCK_MEM`) |
| `gpu.temp` | gpu | °C | 0.1 °C | -40 °C to 200 °C | gauge | `nvml` | agent NVML | CP.1 | GPU die temperature (NVML `NVML_TEMPERATURE_GPU`, native LSB 1 °C) |
| `gpu.power.board` | gpu | W | 0.1 W | 0 W to 3000 W | gauge | `nvml` | agent NVML | CP.1 | power of the GPU and its circuitry (NVML power usage; 1 s average from Ampere on) |
| `gpu.fan.duty` | gpu | 1 | 1 % | -5 % to 200 % | gauge | `nvml` | agent NVML | CP.1 | intended fan speed of the fastest fan, ratio of the maximum (NVML; may exceed 1; native LSB 1 %) |
| `gpu.vram.used` | gpu | B | 1 MiB | 0 B to 1 EiB | gauge | `nvml` | agent NVML | CP.1 | memory in use (NVML `nvmlMemory_t.used`) |
| `gpu.pstate` | gpu | count | 1 | 0 to 15 | state | `nvml` | agent NVML | CP.1 | performance state, 0 (P0, highest) to 15 |
| `gpu.clock.reasons` | gpu | count | 1 | any finite | state | `nvml` | agent NVML | CP.1 | active clock-event (throttle) reason bits: 0x4 software power cap, 0x8 hardware slowdown, 0x20 software thermal, 0x40 hardware thermal, 0x80 power brake (low 32 bits) |
| `gpu.pcie.tx` | gpu | B/s | 1 KiB/s | 0 B/s to 1 PiB/s | gauge | `nvml` | agent NVML | CP.1 | PCIe transmit throughput over 20 ms (NVML, KB/s read as KiB/s) |
| `gpu.pcie.rx` | gpu | B/s | 1 KiB/s | 0 B/s to 1 PiB/s | gauge | `nvml` | agent NVML | CP.1 | PCIe receive throughput over 20 ms (NVML, KB/s read as KiB/s) |
| `gpu.pcie.gen` | gpu | count | 1 | 0 to 16 | state | `nvml` | agent NVML | CP.1 | current PCIe link generation (lower at idle when the link saves power) |
| `gpu.pcie.width` | gpu | count | 1 | 0 to 64 | state | `nvml` | agent NVML | CP.1 | current PCIe link width, lanes |
| `gpu.pcie.gen.max` | gpu | count | 1 | 0 to 16 | state | `nvml` | agent NVML | 411 | highest PCIe link generation this card and the system allow (NVML `nvmlDeviceGetMaxPcieLinkGeneration`) |
| `gpu.pcie.width.max` | gpu | count | 1 | 0 to 64 | state | `nvml` | agent NVML | 411 | widest PCIe link this card and the system allow, lanes (NVML `nvmlDeviceGetMaxPcieLinkWidth`) |
| `disk.busy` | disk | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh` | disk | M2b | with a seek penalty, or an unknown one: 1 - `% Idle Time`; without (SSD, NVMe): average transfers in flight, at most 1 |
| `disk.read.bytes` | disk | B/s | 1 KiB/s | 0 B/s to 1 PiB/s | gauge | `pdh` | disk | M2b | `Disk Read Bytes/sec` |
| `disk.write.bytes` | disk | B/s | 1 KiB/s | 0 B/s to 1 PiB/s | gauge | `pdh` | disk | M2b | `Disk Write Bytes/sec` |
| `disk.read.ops` | disk | 1/s | 0.1/s | 0/s to 1e12/s | gauge | `pdh` | disk | M2b | `Disk Reads/sec` |
| `disk.write.ops` | disk | 1/s | 0.1/s | 0/s to 1e12/s | gauge | `pdh` | disk | M2b | `Disk Writes/sec` |
| `disk.read.latency` | disk | s | 1 µs | 0 s to 86400 s | gauge | `pdh` | disk | M2b | `Avg. Disk sec/Read` |
| `disk.write.latency` | disk | s | 1 µs | 0 s to 86400 s | gauge | `pdh` | disk | M2b | `Avg. Disk sec/Write` |
| `disk.queue` | disk | count | 1 | 0 to 9.007199254740992e15 | gauge | `pdh` | disk | M2b | `Current Disk Queue Length` |
| `disk.temp` | disk | °C | 1 °C | -40 °C to 200 °C | gauge | `nvme` | disk_health | M2b | NVMe composite temperature (native LSB 1 K) |
| `disk.wear` | disk | 1 | 1 % | 0 % to 255 % | gauge | `nvme` | disk_health | M2b | NVMe percentage used of the rated endurance (above 1 once used up) |
| `disk.spare` | disk | 1 | 1 % | -5 % to 105 % | gauge | `nvme` | disk_health | M2b | NVMe available spare |
| `disk.critical_warning` | disk | count | 1 | 0 to 255 | state | `nvme` | disk_health | M2b | NVMe critical warning bits (0: none) |
| `disk.media_errors` | disk | count | 1 | 0 to 9.007199254740992e15 | gauge | `nvme` | disk_health | M2b | NVMe media and data integrity errors (lifetime count) |
| `disk.unsafe_shutdowns` | disk | count | 1 | 0 to 9.007199254740992e15 | gauge | `nvme` | disk_health | M2b | NVMe unsafe shutdowns (lifetime count) |
| `disk.written` | disk | B | 1 MiB | 0 B to 1 EiB | delta | `nvme` | disk_health | M2b | bytes written per tick (NVMe data units of 512,000 B) |
| `disk.throttle.time` | disk | s | 1 s | 0 s to 86400 s | delta | `nvme` | disk_health | M2b | time in thermal management (TMT1 + TMT2) per tick |
| `disk.temp` | disk | °C | 1 °C | -40 °C to 200 °C | gauge | `ata` | disk_health | M2b | drive temperature (Device Statistics page 5, else SMART 194) |
| `disk.reallocated` | disk | count | 1 | 0 to 9.007199254740992e15 | gauge | `ata` | disk_health | M2b | reallocated sectors (SMART 5 raw) |
| `disk.pending` | disk | count | 1 | 0 to 9.007199254740992e15 | gauge | `ata` | disk_health | M2b | sectors pending reallocation (SMART 197 raw) |
| `disk.uncorrectable` | disk | count | 1 | 0 to 9.007199254740992e15 | gauge | `ata` | disk_health | M2b | offline uncorrectable sectors (SMART 198 raw) |
| `disk.crc_errors` | disk | count | 1 | 0 to 9.007199254740992e15 | gauge | `ata` | disk_health | M2b | UDMA CRC errors on the link (SMART 199 raw, lifetime count) |
| `disk.wear` | disk | 1 | 1 % | 0 % to 255 % | gauge | `ata` | disk_health | PG-03 | ATA Percentage Used Endurance Indicator of the rated endurance (Device Statistics page 7; above 1 once used up) |
| `net.rx` | net | B/s | 1 KiB/s | 0 B/s to 1 PiB/s | gauge | `iphlp` | net | M2b | received bytes per second (octet counter deltas) |
| `net.tx` | net | B/s | 1 KiB/s | 0 B/s to 1 PiB/s | gauge | `iphlp` | net | M2b | sent bytes per second (octet counter deltas) |
| `net.rx.errors` | net | count | 1 | 0 to 9.007199254740992e15 | delta | `iphlp` | net | M2b | receive errors per tick (64-bit counter) |
| `net.tx.errors` | net | count | 1 | 0 to 9.007199254740992e15 | delta | `iphlp` | net | M2b | send errors per tick (64-bit counter) |
| `net.rx.discards` | net | count | 1 | 0 to 9.007199254740992e15 | delta | `iphlp` | net | M2b | received packets discarded per tick (64-bit counter) |
| `net.tx.discards` | net | count | 1 | 0 to 9.007199254740992e15 | delta | `iphlp` | net | M2b | outbound packets discarded per tick (64-bit counter) |
| `net.link.rx` | net | B/s | 125 B/s | 0 B/s to 1 PiB/s | gauge | `iphlp` | net | M2b | receive link speed |
| `net.link.tx` | net | B/s | 125 B/s | 0 B/s to 1 PiB/s | gauge | `iphlp` | net | M2b | transmit link speed |
| `net.wifi.rssi` | net | dBm | 1 dBm | -150 dBm to 30 dBm | gauge | `wlan` | net (wi-fi) | M2b | received signal strength of a connected WLAN interface |
| `net.tcp.retransmits` | sys | 1/s | 1/s | 0/s to 1e12/s | gauge | `iphlp` | tcp statistics | planned M2b | TCP segments retransmitted per second (IPv4 and IPv6) |
| `self.cpu.time` | sys | s | 1 µs | 0 s to 1000000 s | delta | `collector` | self_cost | M2b | CPU time of the collector process per tick (cycles over the TSC frequency calibrated against QPC) |
| `self.mem.working_set` | sys | B | 1 MiB | 0 B to 1 EiB | gauge | `collector` | self_cost | M2b | working set of the collector process |
| `self.mem.private` | sys | B | 1 MiB | 0 B to 1 EiB | gauge | `collector` | self_cost | M2b | private bytes (commit charge) of the collector process |
| `self.handles` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `collector` | self_cost | M2b | open handles of the collector process |
| `self.threads` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `collector` | self_cost | M2b | threads of the collector process |
| `self.relabel.busy` | sys | s | 1 µs | 0 s to 1000000 s | delta | `collector` | self_cost | RELABEL | busy time of the background relabel after a classifier upgrade per tick (the wall time of its steps, an upper bound of its CPU time, part of self.cpu.time; 0 when it does not run) |
| `self.relabel.done` | sys | s | 1 s | 0 s to 1e10 s | gauge | `collector` | self_cost | RELABEL-PROGRESS | stored seconds of the sealed label blocks the relabel after a classifier upgrade need not do (they follow the current classifier version or keep their labels for it; DEC-170); written once the relabel has listed the store |
| `self.relabel.pending` | sys | s | 1 s | 0 s to 1e10 s | gauge | `collector` | self_cost | RELABEL-PROGRESS | stored seconds of the sealed label blocks the relabel has still to do, the part of the current block already replayed taken off (blocks skipped until the service restarts left out); 0 when nothing is left (DEC-170) |
| `self.relabel.pause` | sys | count | 1 | any finite | state | `collector` | self_cost | RELABEL-PROGRESS | why the relabel does not progress: 0 it runs or nothing is left, 1 a game ran in the last minute, 2 a VR app, 3 memory, commit or the store's disk saturated (a LIMITED second), 4 on battery, 5 the store's disk is full, 6 blocks wait for newer data to be sealed or for a retry (DEC-170) |
| `self.relabel.time_left` | sys | s | 1 s | 0 s to 1e10 s | gauge | `collector` | self_cost | RELABEL-PROGRESS | running time the relabel still needs at the pace of its last 15 min of running time; 0 when nothing is left; no value before 5 min of running time, without progress, or beyond 10^10 s (DEC-170) |
| `session.interactive` | sys | count | 1 | 0 to 1 | state | `agent` | agent session | M4a | 1 when the console session had keyboard or mouse input in the last 60 s, else 0 (from the agent's input idle time, never stored) |
| `session.game_mode` | sys | count | 1 | 0 to 1 | state | `agent` | agent session | M4a | Game Mode setting of the console session's user: 1 on, 0 off |
| `session.game_listed` | sys | count | 1 | 0 to 1 | state | `agent` | agent session | X3D-PLACEMENT | whether Windows lists the foreground image as a game (GameConfigStore, read by the agent): 1 listed, 0 not listed; no value when unknown |
| `session.display.refresh` | sys | Hz | 0.01 Hz | 1 Hz to 10000 Hz | gauge | `agent` | agent session | REFRESH-ACTIVE | refresh rate Windows runs the display that shows the foreground window at (the active mode, read by the agent; not the monitor's EDID timing); no value without a foreground window on a display, when the read failed or gave a rate outside the plausible range, or when the agent's last report is older than 15 s |
| `session.display.index` | sys | count | 1 | 0 to 15 | state | `agent` | agent session | TWO-DISPLAYS | the display that shows the foreground window, as its index in the inventory's display list (0 is display.0, the primary display; virtual monitors are not in the list); no value without a foreground window on a display, when the read failed, when the window is on a virtual display or on a source cloned to several displays, or when the agent's last report is older than 15 s |
| `label.state` | sys | count | 1 | any finite | state | `analytics` | analytics | M6b | state of the second: 1 IDLE, 2 LIMITED, 3 UNCONSTRAINED, 4 CAPPED |
| `label.workload` | sys | count | 1 | any finite | state | `analytics` | analytics | M6b | workload of an ACTIVE second (analytics.md §4 code) |
| `label.reason` | sys | count | 1 | any finite | state | `analytics` | analytics | M6b | label reason code (analytics.md §11.1), when there is one |
| `label.confidence` | sys | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | confidence of the label (analytics.md §9) |
| `label.headroom` | sys | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | frame headroom H, when frame data exists |
| `label.tags` | sys | count | 1 | any finite | state | `analytics` | analytics | M6b | tag bitset (bit = tag code, analytics.md §6) |
| `label.version` | sys | count | 1 | any finite | state | `analytics` | analytics | M6b | classifier version |
| `label.score.cpu_all` | pkg | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | smoothed saturation score S~ of CPU_ALL |
| `label.score.cpu_1t` | pkg | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | S~ of CPU_1T |
| `label.score.mem` | mem | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | S~ of MEM |
| `label.score.commit` | mem | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | S~ of COMMIT |
| `label.score.mem_bw` | mem | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | S~ of MEM_BW (inferred: 1 while a rule holds) |
| `label.score.gpu` | gpu | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | S~ of the GPU |
| `label.score.vram` | gpu | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | S~ of the GPU's VRAM |
| `label.score.disk` | disk | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | S~ of the disk |
| `label.score.net` | net | 1 | 0.1 % | any finite | gauge | `analytics` | analytics | M6b | S~ of the interface |
| `label.role.cpu_all` | pkg | count | 1 | any finite | state | `analytics` | analytics | M6b | CPU_ALL: 0 OFF, 1 ON, 2 ON but suppressed or caused by another ON resource, 3 dominant |
| `label.role.cpu_1t` | pkg | count | 1 | any finite | state | `analytics` | analytics | M6b | CPU_1T role (as label.role.cpu_all) |
| `label.role.mem` | mem | count | 1 | any finite | state | `analytics` | analytics | M6b | MEM role |
| `label.role.commit` | mem | count | 1 | any finite | state | `analytics` | analytics | M6b | COMMIT role |
| `label.role.mem_bw` | mem | count | 1 | any finite | state | `analytics` | analytics | M6b | MEM_BW role |
| `label.role.gpu` | gpu | count | 1 | any finite | state | `analytics` | analytics | M6b | GPU role |
| `label.role.vram` | gpu | count | 1 | any finite | state | `analytics` | analytics | M6b | VRAM role |
| `label.role.disk` | disk | count | 1 | any finite | state | `analytics` | analytics | M6b | DISK role |
| `label.role.net` | net | count | 1 | any finite | state | `analytics` | analytics | M6b | NET role |
| `label.clock.reference` | pkg | Hz | 500000 Hz | 0 GHz to 15 GHz | gauge | `analytics` | analytics | M6b | reference clock of the current CPU_ALL run (S~ >= .6): the median package actual frequency over its first 10 s, from its 11th second while it lasts (`clock_deficit`, the plateau rule of `probable_power_limit`); 0.5 MHz holds the median of 1 MHz readings exactly |
| `frame.time.p50` | sys | s | 10 µs | 0 s to 86400 s | gauge | `presentmon` | frametiming | M8 | median frame time (present interval) of the target process in the second |
| `frame.time.p99` | sys | s | 10 µs | 0 s to 86400 s | gauge | `presentmon` | frametiming | M8 | 99th-percentile (nearest rank) frame time of the target process in the second |
| `frame.fps` | sys | 1/s | 0.01/s | 0/s to 10000/s | gauge | `presentmon` | frametiming | M8 | presents per second of the target (frames / summed intervals; 0 while it presents nothing) |
| `frame.cpu.busy` | sys | s | 10 µs | 0 s to 86400 s | gauge | `presentmon` | frametiming | M8 | median CPU busy per frame (frame start to Present()) |
| `frame.cpu.wait` | sys | s | 10 µs | 0 s to 86400 s | gauge | `presentmon` | frametiming | M8 | median CPU wait per frame (until the next frame starts) |
| `frame.gpu.busy` | sys | s | 10 µs | 0 s to 86400 s | gauge | `presentmon` | frametiming | M8 | median GPU busy per frame, as reported (the classifier subtracts the HAGS bias) |
| `frame.latency.display` | sys | s | 10 µs | 0 s to 86400 s | gauge | `presentmon` | frametiming | M8 | median estimated display latency of the displayed frames (CPU busy + Present() to display) |
| `frame.latency.input` | sys | s | 10 µs | 0 s to 86400 s | gauge | `presentmon` | frametiming | M8 | median input-to-photon latency of the frames with an input |
| `frame.dropped` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `presentmon` | frametiming | M8 | frames of the second never displayed |
| `frame.present_mode` | sys | count | 1 | any finite | state | `presentmon` | frametiming | M8 | most frequent presentation mode code: 0 other, 1 hardware legacy flip, 2 hardware legacy copy, 3 hardware independent flip, 4 composed flip, 5 hardware composed independent flip, 6 composed copy GPU GDI, 7 composed copy CPU GDI |
| `frame.sync_interval` | sys | count | 1 | any finite | state | `presentmon` | frametiming | M8 | most frequent sync interval of the application (-1 unknown, 0 no vsync) |
| `frame.pid` | sys | count | 1 | any finite | state | `presentmon` | frametiming | M8 | process ID of the target (joined with the process rows of the second) |
| `frame.capture.cpu` | sys | 1 | 0.1 % | 0 % to 204800 % | gauge | `presentmon` | frametiming | M8 | CPU use of the PresentMon child, in logical processors (budget 0.015) |
| `frame.capture.rejected` | sys | count | 1 | 0 to 9.007199254740992e15 | gauge | `presentmon` | frametiming | M8 | PresentMon rows rejected in the second (malformed, another process, over the rate limit, not confirmed, or of a capture that stopped before they were handed over, item 461), written also in a second without a running capture |
| `disk.fill` | disk | 1 | 0.1 % | 0 % to 100 % | gauge | `volume` | disk_fill | SSD-FILL | used share of the disk's fixed volumes (size minus free bytes over size, `GetDiskFreeSpaceExW`) |
| `power.effective_mode` | sys | count | 1 | any finite | state | `power` | power_mode | LAP-03 | Windows' effective power mode (`EFFECTIVE_POWER_MODE`): 0 battery saver, 1 better battery, 2 balanced, 3 high performance, 4 max performance, 5 game mode, 6 mixed reality |
| `power.saver` | sys | count | 1 | 0 to 1 | state | `power` | power_mode | LAP-03 | 1 while Energy saver (battery saver) is on, else 0 (`GetSystemPowerStatus` SystemStatusFlag) |
| `power.ac` | sys | count | 1 | 0 to 1 | state | `battery` | battery | LAP-04 | 1 on AC power, 0 on battery (`GetSystemPowerStatus` ACLineStatus); written only while a system battery is present |
| `battery.charge` | sys | 1 | 1 % | 0 % to 100 % | gauge | `battery` | battery | LAP-04 | charge of the system batteries (`GetSystemPowerStatus` BatteryLifePercent, native LSB 1 %) |
| `battery.energy` | sys | J | 3.6 J | 0 J to 3.6e7 J | gauge | `battery` | battery | LAP-04 | remaining energy of the system batteries (`SystemBatteryState` RemainingCapacity, no documented unit, mWh assumed; 1 mWh = 3.6 J) |
| `battery.rate` | sys | W | 0.1 W | -10000 W to 10000 W | gauge | `battery` | battery | LAP-04 | charge (+) or discharge (-) power of the system batteries (`SystemBatteryState` Rate in mW, signed by the charging flags) |
| `battery.capacity.full` | sys | J | 3.6 J | 0 J to 3.6e7 J | gauge | `battery` | battery | LAP-04 | full-charge capacity, sum over the system batteries (`BATTERY_INFORMATION` FullChargedCapacity in mWh) |
| `battery.capacity.design` | sys | J | 3.6 J | 0 J to 3.6e7 J | gauge | `battery` | battery | LAP-04 | design capacity, sum over the system batteries (`BATTERY_INFORMATION` DesignedCapacity in mWh) |
| `battery.cycles` | sys | count | 1 | 0 to 1000000 | gauge | `battery` | battery | LAP-04 | charge cycles of the system battery when there is exactly one (`BATTERY_INFORMATION` CycleCount) |
| `disk.free` | disk | B | 1 MiB | 0 B to 1 EiB | gauge | `volume` | disk_fill | CHECKS-INPUTS | free bytes of the disk's fixed volumes together (`GetDiskFreeSpaceExW` total free bytes, whatever the quotas) |
<!-- metrics:end -->

## 3. Checks

| Test | Crate | Checks |
|---|---|---|
| `metrics::tests::*` | `perfy-model` | valid names, one row per (metric, source), one unit and kind per metric, resolutions not finer than storage.md §9, `check` and `desc`, one plausible range per metric and generous ranges (DEC-125) |
| `the_catalogue_table_matches_the_code` | `perfy-model` (`tests/metrics_doc.rs`) | the table above equals `metrics::markdown_table()` |
| `every_scenario_series_is_in_the_catalogue`, `example_trace_series_are_in_the_catalogue` | `perfy-replay` | every series of the named scenarios (built with `metrics::desc`) and of the example trace |
| `example_catalog_entries_are_in_the_catalogue` | `perfy-wire` | the series of the golden `Catalog` replies |
| `os_native_series_match_the_catalogue` | `perfy-collector` (`runtime.rs`) | every series the native providers describe on this machine; known provider deviations would be listed in `PENDING` (empty) and must still differ |
| `fill` in `tests/query.rs` | `perfy-collector` | the series of the query fixture database |

## 4. Open points

- Settled by the M2c freeze: the source names of the PDH providers stay as they are, `pdh-cpu` and `pdh-mem` for the
  CPU and memory providers and `pdh` for the GPU and disk providers.
- Settled 2026-10-04: `net.link.rx` and `net.link.tx` are capacities, not traffic; storage.md §9 has a link-speed row
  (1 kbit/s = 125 B/s, exact for every standard speed), which the provider and the catalogue use.
- Planned rows: sources and resolutions are confirmed when their provider lands. `gpu.vram.evicted` and
  `net.tcp.retransmits` have no provider. The Intel rows of `pawnio` have their code in the broker's helper and the
  broker client; none is written, because the IntelMSR module has no pin and the helper never loads it
  (`crates/perfy-broker/src/broker/intel_msr.rs`, [cpu-support.md](cpu-support.md) §4).
- Settled 2026-10-04 (M2b.9): the disk health sources are `nvme` (health log) and `ata` (Device Statistics and SMART);
  lifetime counts the drive keeps are gauges, cumulative volumes and times are deltas.
