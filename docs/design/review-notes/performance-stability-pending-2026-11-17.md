# Performance and stability: pending work and leads, 2026-11-17

What is left of the [audit of 2026-11-15](performance-stability-audit-0.2.4-2026-11-15.md) after the
[fixes of 2026-11-17](performance-stability-fixes-2026-11-17.md) (items 254 to 267 of
[PROGRESS.md](../../dev/PROGRESS.md)), and the leads found while fixing that are recorded nowhere else. Each entry
names where to start and what it needs.

Status: list as of main 755260cd. Decisions DEC-240 to DEC-243 confirm four choices of the fixes. The fixes are
released and installed since 0.2.850 (R1 of section 1 is done).

## 1. Before the next release

| # | Step | Detail |
|---|---|---|
| R1 | Release package with the fixes | Changelog entries for the visible changes (fixes report, section 6 and the last paragraphs of sections 7 and 8); the package must install and start in Windows Sandbox before any other use |
| R2 | Security gate on the agent pipe | Two controls changed (DEC-240, DEC-241; `agent_gpu.rs`, `agent_hub.rs`); the last four review fixes (72f01142, 8f89f222, ec4cc3df, 2006e4b0) were not reviewed again |
| R3 | Measure the installed service | Collector with a window, the agent's two processes, the broker and its helpers, per thread as measurement M1 to M4 of the audit; the audit's limit is 15 ms/s for the collector (DEC-81). The console host without a client gave 10.10 ms/s against 13.03 |
| R4 | Measure what was only calculated | The Advice evaluations per day on a real day of use (DEC-215: none without a client, at most 6 an hour with one); the private-bytes peak of one whole evaluation on stored data (release build); the window process on Now with one pass per second (calculated 5.6 ms/s); the agent after recommendation 5 (calculated -1.2 to -1.3 ms/s of 3.0) |
| R5 | README screenshot of Measurements | `docs/screenshots/history-dark.png` predates items 293 to 296; it belongs to the series that changed the page |

## 2. Pending work by item

"Needs" says what stops an agent from doing the work alone.

| Item | Pending | Where to start | Needs |
|---|---|---|---|
| 254 | Recommendation 3: keep the stress-tool hours of sealed process blocks across evaluations; read label series by column; one read per series and day | `perfy-collector` `advice_cmd.rs`, `perfy-analyze` `advice::inputs`; a cache of sealed process blocks that the daily job and retention invalidate | Nothing; its gain shrank with DEC-215 (evaluations are rare), so measure R4 first |
| 255 | Recommendation 6: the broker's accept loop (50 ms) and its helpers (100 ms) wait on a stop event | `perfy-broker` `broker/server.rs`, `broker/host.rs`, `broker/pawnio_helper.rs`, `broker/rmsdk_helper.rs`; `perfy_win::pipe::StopEvent` and `connect_until` exist | Privileged code: a diff review and a staged run |
| 255 | The console host's stop flag (250 ms); the 50 ms pace while a subscription catches up | `perfy-collector` `host.rs`, `ipc/session.rs` | Nothing; small |
| 256 | No pass while the window is fully covered | winit reports no occlusion on Windows: a probe through `perfy-win` (for example `DwmGetWindowAttribute` with `DWMWA_CLOAKED`, or a region test of the window against the windows above it) | A choice of the probe; UI tests cannot cover it: a live check |
| 256 | Recommendation 10, the rest: Now's tiles and the power estimate kept until the next data second | `crates/perfy/src/ui/pages/now/`, `ui/power.rs`, with `ui::kept` (BC-2976: the key must name the clock inputs as well) | Nothing |
| 257 | Super I/O reads, option A: read only the 44 registers of named inputs | `perfy-broker` `broker/pawnio_calls.rs` and the NCT6687D reader; "Board temp4" to "temp15" and seven voltages leave the catalogue | A hardware-safety review and a staged hardware run; option B (one page selection per cycle) is question Q2 |
| 258 | Recommendation 13: one stage row for the groups sealed every 4 h and one for the daily groups; recommendation 14: the last-sample time written at the seal, at stop and suspend and when a series stops | `perfy-store` `writer.rs`, `open_block.rs`, the stage tables | A design shown first: both change what each commit writes and what a crash leaves |
| 259 | Recommendation 20: keep the AIO cooler read pending; keep the process reader and remember a failed foreground lookup; hold the ADLX interfaces | `perfy-agent` `cooler.rs` (its 100 ms drain is the last poll of the agent), `sources.rs` (the foreground source), `perfy-gpu-amd` | The ADLX part touches vendor FFI: a diff review |
| 260 | Recommendation 23: per-answer caches on Timeline, Measurements, Sessions, Advice and Compare | Timeline is started: worktree `Perfy-wt-ui` (uncommitted `ui/kept.rs`, `ui/pages/timeline.rs`, written against 3173d626); port onto main after items 292 to 302 | Decided 2026-11-17: finish Timeline after that series lands; the other pages follow its pattern |
| 260 | Recommendation 24: thin LTO for release packages (-7 % of the window's pass, +29 s per build); recommendation 25: the window's memory limit (Q3) | `Cargo.toml` profile of the package build; DEC-39 | Decisions |
| 260 | The relabel still decodes process blocks once per slice | `perfy-collector` `relabel.rs`, `perfy-store` `kept_blocks` (decoded process rows are much larger than a series column: the 32 MiB budget needs a second look) | Nothing |
| 261 | The agent's side of the settle time: after a slow or failed ADLX, ADL or NVML read no vendor call and no re-initialisation for a settle time; vendor sessions closed at suspend and reopened 10 to 30 s after resume; a crash budget for the agent worker | `perfy-agent` `gpu.rs`, `contain.rs`, `supervisor.rs`; `perfy_collect::providers::gpu_settle` is the model, but the agent cannot depend on `perfy-collect`: move the gate to a crate both use or copy its 150 lines | Vendor FFI: a diff review; the pause while locked or with the display off stays out (DEC-216) |
| 261 | A retry of the inventory's GPU part alone | `perfy_collect::inventory::spawn_with` needs a GPU reader injected by `perfy-collector` behind its recording switch (`runtime.rs`, `gated_read`) | Nothing |
| 262 | Broker: a board and chassis check before the first port write; helpers stopped at suspend and deadlines rebased at resume; a stop request before a kill; no restart loop without a device | `perfy-broker` `broker/host.rs`, `broker/supervisor.rs`, the helpers | Privileged code: hardware-safety review, gate, staged run. The installer default stays (DEC-216) |
| 263 | Display-state and standby notifications; hold on Modern Standby systems | `perfy-win` power notifications, `perfy-collector` `host.rs` | A laptop with S0 low-power idle to measure; DEC-216 allows no pause of a healthy source, so the hold needs its own decision |
| 264 | Action 30: count failed starts and, after three, stay up without recording and report the reason; move a damaged database aside | `perfy-collector` `service.rs`, `host.rs` | A choice: what the window shows and when recording resumes |
| 264 | Action 31, the free-space floor: stop staging and delete the oldest raw days early | `perfy-store` has no early retention call: `Maintain` runs the job once a day; what exists is `disk_full_since`, a lower `raw_days` through `SetPolicy`, and the bounded commit episode | A choice: it deletes data earlier than the retention setting says |
| 264 | Action 32: delayed automatic start; the first Advice evaluation and maintenance minutes after the start; background I/O priority | Installer service definition; `advice_bg.rs`; `writer_thread.rs` | Delayed start changes what a user sees after logon: a choice; the installer needs MSI tests |
| 264 | Action 34: one deadline for the whole stop, final commit first; a watchdog grace after resume | `perfy_collect::RuntimeHandle::stop`, `perfy-collector` `Online::stop`, `perfy_store::WriterHandle::shutdown` each need a deadline parameter | Nothing; three crates |
| 264 | A failed daily job is retried every 60 s without back-off (BC-91, open) | `perfy-store` `writer_thread.rs` | Nothing; small |
| 264 | An event kind and a `WriterStatus` field for a commit-failure episode that is not disk full | `perfy-store` events, `perfy-collector` Status | Changes recorded data and the wire: a decision |
| 265 | Longer disk-health periods | | Not to do (DEC-216). The 10-minute ATA read still keeps a hard disk from its idle time-out (S-F08) |
| 265 | The enumeration and the seek-penalty query of an arriving ATA disk are not timed; `DiskHealth::rebuild` takes its slots across that query (BC-2984, open) | `perfy-collect` `providers/disk_health.rs`: reads in a first pass, moves in a second | Nothing |
| 266 | Action 35: frame-capture opt-out per game and a default deny-list; action 36: HID interfaces filtered by vendor and product before opening, a setting that turns the cooler source off; action 37: refuse an install while a restart is pending (action 38, the window's start-failure box, done with its three text decisions: Remote Desktop and virtual machines, the advice after a stop by where a panic happened, a box for the `GLUTIN_WGL_OPENGL_DLL` refusal without standard error; [ui.md](../ui.md) §1.3) | `perfy-collector` `frametiming.rs`, `perfy-agent` `cooler.rs`, the MSI | 35 and 37 are visible choices; 36 needs none |
| 266 | Action 38's second half: a driver reset that makes no buffer swap or make-current fail is not detected. eframe 0.37 creates its OpenGL context without robustness, so Windows' OpenGL reports no reset ([ui.md](../ui.md) §1.3) | eframe `native/glow_integration.rs` (`context_attributes_to_try`); glutin's `ContextAttributesBuilder::with_robustness` and `GetGraphicsResetStatus` | A robust context that eframe's `NativeOptions` cannot ask for: a change to eframe or a glow integration of Perfy's own, a dependency decision |
| 267 | The questions of section 5.4 of the audit for the reporter; measurements on a Modern Standby laptop and on a four-core PC with a hard disk | | The reporter's answers; such PCs |

## 3. Leads found during the fixes

Not in the audit; each was seen in code or in a test run and left as it was.

| # | Lead | Where | Kind |
|---|---|---|---|
| L1 | The other inventory parts (displays, disks, network, battery, sleep, SMBIOS, microcode, power and others) store a failed read as `<prefix>.error` without their facts, which the store records as every fact removed; the GPU part no longer does (DEC-242) | `perfy-collect` `inventory.rs` | Changes what is recorded: a decision, then the keep-last rule of `GpuKeep` for each part |
| L2 | `CoreEntities::of_this_machine` keeps an empty core map for the life of the process after one failed CPU topology read (BC-784 candidate) | `perfy-collector` `broker_client.rs` | Bug candidate; needs a test that injects the failed read |
| L3 | The collector could seed the kept GPU part from the stored inventory, so that the first snapshot after a start is not held back while the D3DKMT calls settle | `perfy-collector` `runtime.rs` (`inventory_seed`), `perfy_collect::inventory::GpuKeep` | Improvement |
| L4 | `rejected` counts the values an agent sends for a GPU whose declaration waits for its judgement | `perfy-collector` `agent_hub.rs` | Counter meaning; small |
| L5 | An agent's declarations can ask for a gated enumeration once a second; only an enumeration slower than 2 s starts a settle time, so on hardware that slow an agent could keep the cross-check's reference away longer than the 120-tick hold | `agent_hub.rs` `known_now`, `gpu_settle` | Residual risk noted by the third review; for gate R2 |
| L6 | The agent's supervisor and worker exit with a failure when their stop event cannot be created; the collector's threads fall back to polling in the same case | `perfy-agent` `supervisor.rs`, `worker.rs`, `stop.rs` | Robustness (AGENTS.md section 15); small |
| L7 | A hung agent source is reported 30 to 35 s after it hangs instead of at 30 s; after a resume a source with a period over 5 s is read within 5 s instead of 0.1 s | `perfy-agent` `contain.rs`, `link.rs` | Accepted side effects of the waits; listed so that a later report of "late" values has a cause |
| L8 | A `Catalog` reply that must be read again costs 1.58 to 1.65 ms against 1.17 ms before (it converts every entry so that it can be kept); a kept one costs 0.1 us | `perfy-collector` `ipc/handlers.rs` | Cost of a rare path; convert lazily if catalogues change often |
| L9 | The benchmarks of `perfy-collector` cannot be built in release: the `fault-battery` feature refuses a release build, so `slow_bench_catalog_reply`, `slow_bench_inventory_reply` and `slow_native_providers_cpu_per_sample` give test-profile numbers | `crates/perfy-collector/Cargo.toml`, the `compile_error!` of the feature | Test infrastructure: a bench profile or a split of the feature |
| L10 | `writer_thread::tests::maintenance_at_start_seals_idle_groups_and_runs_the_daily_job` failed once in four runs of the package under load and passed in every gate; its assertion was not captured | `perfy-store` `writer_thread_tests.rs` | Fixed 2026-11-18: the start-maintenance test of the writer thread runs its daily job without a time budget; it failed under load since the budget of 42e531eb (BC-3000) |
| L11 | The memory peak of the blob rewrite after an upgrade (one blob at a time since 3ddcd303) and of a relabel plan (32 MiB budget) were not measured on a real store | `perfy-store` `migrate.rs`, `perfy-collector` `relabel.rs`; `slow_relabel_measure_store` builds a store for it | Measurement |
| L12 | No automatic test covers the end-of-episode report of a commit failure: the writer thread owns the connection, so a test cannot end the error | `perfy-store` `writer_thread.rs` | Test seam |
| L13 | The kept Inventory reply is identified by the count and the newest time of the snapshot rows; this holds only while snapshots are never deleted | `perfy-collector` `ipc/handlers.rs` | Key it on the newest row ID when a retention of snapshots is added |
| L14 | The memory and thermal-zone providers keep the owned PDH read (one to three instances); the CPU provider's gain from the kept arrays could not be measured (its spread on a loaded PC is larger than the 0.04 ms per tick) | `perfy-collect` providers | Nothing to do unless the fast lane is measured on a quiet PC |
| L15 | The fast lane is 8.5 of the collector's 10.1 ms/s, and the process provider's snapshot (`NtQuerySystemInformation`, about 5.5 ms per sample) is most of it; its 1 s period is DEC-81 | `perfy-collect` `providers/process.rs` | The largest remaining cost; only a decision on its period or scope changes it |
| L16 | The audit report's findings still say "Status: open" one by one; the fixes report and PROGRESS hold the truth | `performance-stability-audit-0.2.4-2026-11-15.md` section 3 and 5.3 | Documentation; update at the next audit refresh |
| L17 | A pattern seen four times in this work and not recorded as a class: work repeated on a fixed period whether or not its inputs changed (the Advice evaluation, the totals scans, the Catalog and Inventory replies) | `docs/dev/bug-classes.md` | Record it when a fifth instance is found, with the search it implies |

## 4. Open questions of the audit

| Question | State |
|---|---|
| Q1 Advice schedule | Decided, DEC-215 |
| Q2 Super I/O read cost | Open: option A waits for a staged hardware run (item 257); option B needs its review first |
| Q3 The window's memory limit | Open (recommendation 25) |
| Q4 Installer default of "Hardware sensors" | Decided, DEC-216: stays selected |
| Q5 GPU sensor reads | Decided, DEC-216: 1 Hz always, settle after a failure only |
| Q6 Disk health cadence | Decided, DEC-216: as before |
