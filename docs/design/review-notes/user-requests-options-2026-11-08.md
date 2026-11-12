# Design options for next steps 82, 87 and 88

Options and one recommendation for three of the user's requests that need a design decision before any code:
the NVMe Storage tile (#82), a history size setting (#87) and freezing the measurements (#88). Each section states
what Perfy does today, the decisions to take, and the work each choice implies.

Status: #82, #87 and #88 decided, 2026-11-08
(DEC-182 to DEC-184); nothing implemented.

## 1. #82 NVMe active time on the Storage tile

Today: the Storage tile on Now shows the followed drive's active time (`disk.busy`, 1 minus PDH `% Idle Time`), and
the disk card rows show the same. Windows counts a drive as active whenever one request is outstanding, so an NVMe
drive that serves several queues in parallel reads 100 % at a small share of its throughput (the user's report: 100 %
at 0.5 % of its throughput, 1.7 ms latency). For a hard disk, 100 % active does mean saturation. The inventory knows
each drive's class (`disk.<i>.class`: `nvme`, `ssd`, `hdd`).

| Option | What the tile shows for an NVMe or SATA SSD drive | Work |
|---|---|---|
| A | Read and write rate of that drive as the value; latency on the detail line; active time only on the disk card, labelled "requests outstanding" | window only (`strip.rs`, the disk card rows); the followed drive chosen by throughput for SSDs |
| B | Active time kept, with the latency beside it and a note that 100 % is normal for NVMe | window only; the misleading 100 % stays the headline |
| C | Throughput as a share of the highest rate this drive reached (learned per drive, e.g. over 30 days) | collector or window state for the learned maximum; meaningless until the drive has been pushed once |

Recommendation: **A**. It shows numbers that mean the same on every SSD, needs no learned state, and keeps active
time for hard disks, where it is the right saturation signal.

Decided: **A** (the user, 2026-11-08, DEC-182).

## 2. #87 History size setting

Today: the service keeps raw samples 30 days and minute rollups 365 days (`JobPolicy`, `perfy-store/src/jobs.rs`);
hourly rollups, events, sessions and inventory changes are kept forever. Retention is a service setting
(`config.toml`, admin-only). The UI pipe accepts only the user's own account, and no request may change
configuration ([ipc.md](../ipc.md) §6.2); `Annotate` and `Mark` are its only write requests.

Decision 1, how the window changes it:

| Option | How | Trade-off |
|---|---|---|
| A | A new UI pipe request `SetRetention`, accepted from the configured reader only (the pipe's DACL already limits it to that account), stored in the service's data folder | one click; changes the rule "no request changes configuration" (ipc.md §6.2): a wire version, a security review and a gate |
| B | A staged elevated step, as for upgrades | no new pipe surface; the user pastes a bootstrap for each change |
| C | The window starts an elevated helper (UAC prompt) that edits `config.toml` | one prompt per change; a new elevated entry point to review |

Decision 2, what each choice keeps (raw / minute / hour tiers; events, sessions):

| Choice | Raw | Minute | Hour, events, sessions |
|---|---|---|---|
| 1 day | 1 day | 1 day | 1 day |
| 1 week | 7 days | 7 days | 7 days |
| 1 month | 30 days | 30 days | 30 days |
| 1 year | 30 days | 365 days | 365 days |
| 2 years | 30 days | 365 days | 730 days |
| All (today) | 30 days | 365 days | forever |

Inventory changes are kept whatever the choice: they are small, and the day-0 and post-BIOS checks need them.

Size of the whole store for each choice, with "forever" counted as 730 days. Measured on a running service
(0.1.900) on 2026-11-08: 481 MB of database and 25 MB of write-ahead log hold 15.0 full days of recording,
with 394 million raw samples
in 368 MB of raw blobs (0.93 B per sample, 24.4 MB per recorded day). Process rows (2.6 MB per day), the file's
overhead (1.13 times the blob bytes) and the share of the rollups (about 1.95 MB per day, 1.8 of them minute
rollups) come from the M2c capture ([M2c-capture.md](../../dev/runs/M2c-capture.md) §6.2), the rollups scaled by
the service's 1.49 times as many raw bytes; the minute/hour split is an estimate, not measured. The model gives
507 MB for today's contents, against 506 MB measured. The nightly incremental vacuum returns the freed pages, so the
file shrinks after a shortening.

| Choice | Raw | Minute | Hour, events, sessions | PC on all day | This PC (on 49 % of the time) |
|---|---|---|---|---|---|
| 1 day | 1 day | 1 day | 1 day | 33 MB | 16 MB |
| 1 week | 7 days | 7 days | 7 days | 0.23 GB | 0.11 GB |
| 1 month | 30 days | 30 days | 30 days | 0.98 GB | 0.48 GB |
| 1 year | 30 days | 365 days | 365 days | 1.72 GB | 0.84 GB |
| 2 years | 30 days | 365 days | 730 days | 1.78 GB | 0.87 GB |
| All (today) | 30 days | 365 days | forever | 1.78 GB at 730 days, then +0.06 GB a year | 0.87 GB, then +0.03 GB a year |
| Extended (possible addition) | 90 days | 730 days | 730 days | 4.36 GB | 2.12 GB |
| Maximum (possible addition) | 365 days | 730 days | 730 days | 12.8 GB | 6.2 GB |

Raw data is 93 % of the size; the rollups that make up the long history cost little. Extended and Maximum would keep
second-by-second detail longer (export, History zoom on older days) and exceed storage.md §9's target of 5 GB after one
year (Maximum only). Recommendation for decision 2: the six choices of the request, without the two additions: 1 year,
2 years and All differ by 0.06 GB, and raw beyond 30 days has no consumer in Advice or Compare.

Decision 3, what the user is told: Advice needs 7 days (memory, VRAM) to 30 days (SoC voltage, headroom trends)
of data, and Compare needs both periods kept. A choice under 1 month shows which Advice items will lack evidence, and
any shortening asks for confirmation, stating what is deleted at the next nightly maintenance.

Decided (the user, 2026-11-08, DEC-183): decision 1 **A**; decision 3 as above, the window warns about a short
history (which Advice items will lack evidence, and what Compare can no longer reach) and asks for confirmation
before a shortening. Each choice in the list states the size the whole history reaches and when, so it does
not read as space taken at once: for example "about 1.8 GB after 2 years". The figure comes from this PC's own
measured bytes per recorded day and share of time recording (the store's efficiency statistics, storage.md §9),
rounded, with the time at which the longest tier fills up. Decision 2: the six choices of the request with the
tiers of the table above (1 day, 1 week, 1 month, 1 year, 2 years, All); Extended and Maximum are not offered.

Recommendation: **A** with the table above and the confirmation. The reader-only DACL already limits the request to the
user's own account, and shortening only deletes the user's own data. B makes a routine setting depend on an admin
step.

## 3. #88 Freeze the measurements

Today: Now's Pause freezes only the window's display; the service keeps sampling and storing.

| Decision | Options | Recommendation |
|---|---|---|
| What stops | A: storage only (Now stays live, nothing written, no session or advice input); B: sampling and storage (Now shows the frozen banner, no live values); C: B plus the agent (foreground app, frame timing) | **A**: Now stays useful, the stored history and Advice exclude the period |
| Who | the configured reader over the UI pipe (same rule change as #87 A), or a staged step | the pipe, with #87's review |
| How long | until resumed; or until resumed with an automatic end (1 h, until restart) | until resumed, and it ends at a service restart, so a forgotten freeze cannot stop recording for days |
| How it shows | a banner on every page while frozen; History, Timeline and Bottlenecks show the gap with the cause "recording paused by the user" | as listed |

Decided (the user, 2026-11-08, DEC-184), replacing the options above: Now's Pause stays as it is (it pauses the
window's display only). Settings gains a choice that stops recording: the agent (foreground app, frame timing), sampling
and storage stop, and the choice persists across restarts and reboots until the user turns recording on again. To
carry it out:

- The Windows service keeps running while stopped, idle: stopping it needs an administrator, and the window must
  reach it to turn recording on again. The broker stops its sources with it.
- The agent's starts at sign-in and from the window (DEC-180) do not start it while recording is stopped.
- Every page shows that recording is stopped, and since when; History, Timeline and Bottlenecks show the gap with
  the cause "recording stopped by the user"; Advice leaves the period out.
- The stop is a request over the UI pipe, like #87's `SetRetention`, stored in the service's data folder.

#87 and #88 share the change to ipc.md §6.2 (a configuration request on the UI pipe), so one wire version and one
security review can cover both.
