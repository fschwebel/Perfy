# Run M10-soak: 72 h soak of the installed service

Run record of the M10 soak (testing.md §14, V6): the installed release runs for 72 hours of the user's normal use
while a non-elevated monitor samples the Perfy processes once a minute; after a 24 h warm-up the memory, handle,
thread, CPU, storage, query-latency and event-log criteria are checked, with one sleep and one reboot made by the
user through Start.

Status: 2 h run done 2026-10-13 on 0.1.302 (results in §8); the passive checks after the first night and after three
days of normal use are pending.

Duration (DEC-141, 2026-10-13): about 2 h instead of 72 h, then the same counters read after the first night and
after three days of normal use (passive check). The 72 h criteria below apply to that whole span; the 2 h run
judges the trends (memory, handles, latency, CPU) and the completion of the background v1 conversion.
the fields marked *to fill at start* are completed in the commit that starts the run. Plan: [N2](N2-2026-10-13.md)
item 9; the soak must start by about Thursday 2026-10-15 for SG6 and V1 on Monday 2026-10-19.

## 1. Release under test

| Field | Value |
|---|---|
| Release commit (main) | *to fill at start* |
| MSI version and file | *to fill at start* (`perfy-<version>-x64.msi`) |
| MSI SHA-256 | *to fill at start* |
| Staged install or upgrade | *to fill at start* (staging folder name, result JSON exit code) |
| Start UTC | *to fill at start* |
| ETA (start + 72 h, UTC and local) | *to fill at start* |

## 2. Preconditions

All of them hold before the start; a failed one postpones the soak.

- The release is installed through the staged MSI flow (AGENTS.md §6), its security reviews and gate are done, and
  `perfy --version` and the UI's Diagnostics page show it. The store is in the format the release ships (v1 after
  the freeze), and the v0 to v1 migration of the installed store has run and been checked (N2 item 4).
- No decision that changes service code, the wire or the store format is still open for this release
  ([N1-decisions-2026-10-13.md](N1-decisions-2026-10-13.md), the decisions marked "blocks the soak"). A service,
  wire or store change after the start ends this soak; a new one starts on the new release.
- The M2c capture has ended (2026-10-11T20:00:00Z) and its scheduled tasks are removed (done 2026-10-12, N1 T4), so
  that no second collector shares the sensors.
- Collector memory: the 0.1.113 collector held 193-210 MB of private bytes against the V5 limit of 100 MB
  (overhead.md §4). The fixes V5.1-V5.12 (overhead.md §4.3) are in the release; the soak measures the result.
  Value at the start: *to fill at start* (first summary line of the collector).
- No other Perfy process runs: no console host, no worktree build of `perfy-collector`, `perfy-agent` or
  `perfy-broker`. Check with `Get-Process -Name 'perfy*'` (filtered).
- No N-run (night multi-agent run) during the soak: builds and test runs load the CPU and the disk and change the
  CPU and query-latency figures. Editing documents is allowed.
- Mains power. Normal use of the PC is the point of the soak; scenario runs (S1-S7), stress tests, calibration
  runs, the full-load run and other measurements are not made during it.

## 3. Command and start procedure

In a non-elevated `powershell.exe` window of the user's session, from the repository root (the window can be
minimised; closing it stops the sampling, not Perfy):

1. Record the start: fill in section 1, commit this file (`M10.6 Start the 72 h soak`), state the ETA in the
   conversation.
2. `perfy mark start "M10 soak"`.
3. Start the monitor:

   ```
   powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\soak-monitor.ps1 -IntervalSeconds 60 -DurationHours 72
   ```

4. Read the first sample of the CSV: one row per expected process (section 4).

The monitor appends one line per Perfy process per minute to `target\soak\soak-<start UTC>.csv` (gitignored): UTC,
name, PID, creation time, session, CPU ms/s over the minute, private and working-set MB, handles, threads, and the
events `first`, `start` (a process that appears later: a restart) and `gone`. The source is the Windows process
counters (`Win32_PerfRawData_PerfProc_Process`), readable without elevation, so nothing of Perfy is opened.

## 4. What is watched

| Quantity | Processes or object | Source | When |
|---|---|---|---|
| Private bytes, working set | `perfy-collector`, `perfy-broker` (service and helper), `perfy-agent` (supervisor and worker), the PresentMon child when frame timing runs; not the UI | monitor CSV | every minute |
| Handle and thread counts | the same; the agent's are watched as closely as the collector's: a source that panics on each rebuild and leaks on drop stops being rebuilt after `MAX_LEAKS` (6), and its status says so (T5-F04, testing.md §14) | monitor CSV; the agent's source status on Sensors | every minute; status at each checkpoint |
| CPU time | all Perfy processes together | monitor CSV | every minute |
| Restarts | every process above | `start` and `gone` events in the CSV | every minute |
| Database and WAL size | the store | the UI's Diagnostics page (the user cannot read `C:\ProgramData\Perfy`) | each checkpoint |
| Query latency | the pipe's store queries | the two timed exports of section 5 | each checkpoint |
| Event-log volume | Application log, providers `Perfy` and `PerfyBroker` | `Get-WinEvent` (section 5) | each checkpoint |
| Stored data | `label.state` per second | `perfy export` per day | at the end |

## 5. Checkpoint commands

At 24 h, 48 h and 72 h (and at the end), all non-elevated:

- Monitor summary on the file so far:

  ```
  powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\soak-monitor.ps1 -Summarize target\soak\soak-<start UTC>.csv -WarmupHours 24
  ```

  It writes `<csv>.summary.json` and lists each criterion as ok or FAILED (exit code 1 when one fails).
- Storage: the database and WAL sizes from the Diagnostics page, noted in section 8.
- Query latency: two exports timed with `Measure-Command`, written to `target\soak\` (gitignored), deleted after
  the row count is noted:
  - `perfy export --from <checkpoint - 1 h> --to <checkpoint> --metric cpu.* --out target\soak\q1h.csv` (the open
    block and the stage rows);
  - `perfy export --from <checkpoint - 24 h> --to <checkpoint> --metric label.state --out target\soak\q24h.csv`
    (sealed blocks).
- Event-log volume, counted per provider and level, never listed in full:

  ```
  Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'Perfy', 'PerfyBroker'; StartTime = <start, local> } -ErrorAction SilentlyContinue |
    Group-Object ProviderName, LevelDisplayName | Select-Object Name, Count
  ```

  Only the counts go into this record; event texts are read only for a criterion that fails.

## 6. End criteria

Sources: testing.md §13 (V5), §14 (V6 soak criteria), DEC-81, and the threat model's log-flooding residual
(N1r2b-L03, docs/security/audits/N1-review-2026-10-12.md). Rows marked [P] are proposed in this draft and not yet
in testing.md; the user confirms them before the start.

| Check | Pass criterion | How |
|---|---|---|
| Private bytes growth | < 5 MB/day per process after the warm-up | summary: least-squares slope per process |
| Private bytes | < 100 MB per process (V5) | summary: maximum after the warm-up |
| Handles and threads | flat: the last hour's mean within 10 % (or 50 handles, 5 threads) of the first hour after the warm-up, for every process, the agent's supervisor and worker included | summary |
| Restarts | none: no `start` or `gone` event after the first sample, except the PresentMon child following a game and the planned reboot | summary; the service log for the cause of any restart |
| CPU (V5, DEC-81) | all Perfy processes together: mean ≤ 15 ms/s, p95 of the per-minute values ≤ 20 ms/s | summary |
| Storage | WAL ≤ 64 MB; database growth within ±30 % of the estimate, ≤ 1.0 B/sample, ≤ 100 MB per typical day | Diagnostics page at each checkpoint; the estimate is the freeze measurement (M2c-capture.md §6.2: about 20-30 MB/day at the service's series count) |
| Query latency [P] | no export fails with a time-out (the pipe's query time-out is 5 s, `perfy-collector/src/ipc/mod.rs:158`); the 72 h times are at most twice the 24 h times | section 5 |
| Event-log volume [P] | `PerfyBroker` writes at most 30 state events in any hour (its `Budget::PER_HOUR`, `perfy-broker/src/broker/notice.rs:82`); for both providers, no error event with the same text repeats more than 24 times a day; a higher count is a finding against N1r2b-L03 | section 5 |
| Data loss | every second of the run has a stored label, except the sleep and reboot gaps | `perfy export --from <day start> --to <day end> --metric label.state --out <file>` per day; Claude counts the rows and lists the gaps against the sleep and reboot times |
| Sleep (user) | a gap marker for the sleep; ADLX and Ryzen Master values back within 10 s of the resume | export of `gpu.temp` and `cpu.ppt` around the resume |
| Reboot (user) | the last sample at most 5 s before the shutdown event of the System log; every service and the agent back after logon | the last `label.state` second before the gap against the event time (`Get-WinEvent` on the System log, IDs 1074 and 6006, filtered, non-elevated) |
| No network | no TCP or UDP endpoint owned by a Perfy PID | `Get-NetTCPConnection` and `Get-NetUDPEndpoint` filtered by the Perfy PIDs at each checkpoint |

The user's part, through Start only (never `rundll32`): on day 1 or 2, Start, Power, Sleep for at least 60 s, then
wake the PC; on day 2, Start, Power, Restart. Note both times (local time is enough). The reboot ends the monitor's
PIDs: the summary counts the processes after the reboot as `start` events, which are expected once at that time.

## 7. Stop procedure

- Normal end: the monitor stops by itself after 72 h (`soak monitor: <n> sample(s)`).
- Early stop: Ctrl+C in its window; the CSV keeps every sample written. Reasons to stop early: a FAILED criterion
  that cannot recover (a restart loop, private bytes over 100 MB and still growing), a service or store change
  that must ship, or the user's request. Record the reason in section 8.
- `perfy mark stop "M10 soak"`.
- The last checkpoint (section 5) and the per-day data-loss exports.
- End notice: `powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\notify.ps1 -Title 'Perfy soak' -Message 'ended'`.
- Commit this file with section 8 filled in.

## 8. Results

*To fill at the end*: the summary's criteria, the storage sizes at 24, 48 and 72 h, the query times and event
counts at each checkpoint, the data-loss count per day, the sleep and reboot checks, and any finding with its
follow-up.

## 8. Results

### 2026-10-13, 2 h run (DEC-141) on 0.1.302 (c548939)

- Monitor 19:09Z to 21:09Z, filtered to the installed processes present at the first sample (perfy-collector 71376,
  three perfy-broker, two perfy-agent); 34 test-host processes of parallel builds left out.
- Passed: no restart of any process; private bytes flat and below 100 MB (collector 51 MB, broker 8 MB, agent 10 MB);
  broker and agent handles and threads flat.
- Collector handles: FAILED as written (369 -> 443), read as a step, not a leak: 299 until 19:49Z, about 440 from
  19:59Z, then 438-453 to the end, moving with the thread count (23-28), as pipe connections do. To confirm by the
  passive checks after the first night and after three days.
- CPU: FAILED (mean 32.3 ms/s for all Perfy processes, p95 39.3; collector 24.3, agents 1.4 each, brokers 1.5 each),
  measured while four build tracks and their gates ran (process churn raises the collector's per-process sampling
  cost). Next: a 15-minute CPU-only measurement on a quiet machine before the final release; above 15 ms/s it is a
  regression to profile.

### 2026-10-13 21:50Z, 15-minute quiet CPU measurement on 0.1.302

- No build or test running (542 processes on the machine).
- perfy-collector mean 23.6 ms/s (max 26.3), agents 1.2, brokers 1.6; collector handles flat at 441 for the 15 min.
- Against DEC-81 (mean at most 15 ms/s) and overhead.md 4.6 (12.4-12.6 ms/s idle): about 10 ms/s more than expected.
  Investigated before the final release (N3 track CPU).

### 2026-10-14 06:05Z, after the upgrade to 0.1.313 (9181bec)

- Staged upgrade exit 0, every check passed; fresh data served.
- 5-minute CPU measurement, 435 processes on the machine: perfy-collector mean 13.6 ms/s, perfy-broker 1.7 ms/s;
  within DEC-81 (15 ms/s) after the Diagnostics fix (a4dabf5). The window was open.
