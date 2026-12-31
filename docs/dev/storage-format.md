# Storage format v1

The complete on-disk format of Perfy's store (`perfy.db`; `perfy.v0.db` until the M2c freeze) and of the
lossless replay trace: SQLite settings, every table, the blob envelope, every blob kind and version, the value
codecs, the rollups, the label series and the event payloads, with the compatibility rules and what the freeze
fixes. [../design/storage.md](../design/storage.md) gives the design reasons; this document states the bytes.

Status: v1, schema version 3. The format is frozen (M2c, merged 2026-10-13 as 86202081; freeze decisions FZ-1 to
FZ-6 of [runs/M2c-capture.md](runs/M2c-capture.md) §7.1, approved in DEC-133). From v1 on, a change is a new blob
version or a new schema step (§10); checked against the code 2026-12-31 (0.3.485)

## 1. Conventions

- Integers in blobs are LEB128 varints (`bytes.rs`): canonical only (no overlong form, no overflow above
  u64). Signed values use zigzag (`0, -1, 1, -2, ...` → `0, 1, 2, 3, ...`). Fixed-width integers and f64 are
  little-endian.
- Text in blobs is a varint byte length followed by UTF-8 bytes, with a per-field cap.
- Timestamps are i64 microseconds since 1970-01-01 UTC, in columns and blobs alike. A "day" is a UTC day; its
  start is midnight UTC.
- A quantized value is an i64 count of LSBs; the SI value of one LSB is the series' `scale` (§3).
- Every decoder is bounded: each count is checked against its cap before any allocation, every read is
  bounds-checked, trailing bytes are an error, and arbitrary input never causes a panic.
- Sample flags (one byte): RESET 1, CLAMPED 2, STALE 4, LATE 8, ESTIMATED 16, SOURCE_ERROR 32, IMPLAUSIBLE 64
  (DEC-125); bit 7 unused and refused. SOURCE_ERROR means the read failed (no value); IMPLAUSIBLE means the read
  gave a value outside the metric's physical range (kept as read) or a non-finite one (no value). The same byte is
  used in stage rows, chunk flag exceptions, the replay trace and the pipe protocol.
- IMPLAUSIBLE is additive (§10 rules 2 and 3): no layout, version byte or `user_version` changed, and data written
  before it never has bit 6. A build from before DEC-125 refuses a stage row, chunk, trace frame or pipe frame
  holding bit 6 ("unknown flag bits") instead of misreading it; no downgrade of a store is supported.

## 2. Database file

- One SQLite file (bundled SQLite 3.54.1, [../design/storage.md](../design/storage.md) §2-§3) plus `-wal` and
  `-shm`. `page_size` 4096 (the SQLite default), `auto_vacuum=INCREMENTAL` (set before the first table),
  `journal_mode=WAL`, `synchronous=FULL`. Every connection also sets `cell_size_check` on, `temp_store=MEMORY`,
  `mmap_size=0` and `trusted_schema` off (`db.rs`); the page cache is 2,000 KiB for the writer and 512 KiB for a
  read-only connection.
- `PRAGMA application_id` = `0x50524659` ("PRFY"). `PRAGMA user_version` = 0 for the development schema v0, 1
  since the freeze, 2 since the System-log events (G-01, item 409), 3 since the quarantine keeps a raw row's group,
  series and block end (item 529; `perfy_store::db::SCHEMA_VERSION`). Schema v1 has the objects of v0 as they stood
  at the freeze; schema v2 has v1's objects and the `system_event` table (`db::V2_OBJECTS`); schema v3 has v2's
  objects with three columns added to `quarantine` (`db::V3_COLUMNS`). `perfy-collector migrate`, and every host at
  its start, move an older file to v3 (§11). A v3 file may hold one table more, `quarantine_damaged`: a quarantine of
  v2 that the step to v3 found damaged and could not empty, with v2's columns (`quarantine_step::SET_ASIDE`; §11).
- A file is opened only if its application id is Perfy's, its `user_version` is this build's and its schema
  objects (type, name, SQL text, SQLite's own objects left out but for an index with an SQL text under one of its
  names, item 632) equal this build's exactly; anything else is refused unchanged (`ForeignDatabase`,
  `UnsupportedVersion`, `SchemaMismatch`). The migration opens an older file
  (`db::open_older`) only with the objects of its own version (v0 and v1: v1's). The golden
  `crates/perfy-store/tests/golden/schema-v3.sql` holds the objects; `schema-v2.sql` and `schema-v1.sql` stay as the
  references of v2 and v1 (checked against the objects a file of that version must have) and `schema-v0.sql` as that
  of v0 (checked to be the same text as
  v1's).
- All tables are STRICT; blobs live only in rowid tables; there are no triggers or views.

## 3. Tables

| Table | Columns (constraints) | Written by | Kept |
|---|---|---|---|
| `unit` | id (unit code), symbol UNIQUE | creation: codes 1 `1` (ratio), 2 `°C`, 3 `W`, 4 `J`, 5 `V`, 6 `A`, 7 `Hz`, 8 `B`, 9 `B/s`, 10 `s`, 11 `count`, 12 `1/s`, 13 `rpm`, 14 `dBm` (append-only) | forever |
| `metric` | id, name UNIQUE, unit → `unit`, kind (1 gauge, 2 delta, 3 state), hot_threshold REAL NULL, histogram_edges BLOB NULL (f64 LE each, 1-64, finite, increasing) | catalogue | forever |
| `entity` | id, stable_key UNIQUE (sensors.md §15 grammar), first_seen, last_seen | catalogue | forever |
| `sample_group` | id 0-65535, name UNIQUE, period_us > 0 | catalogue; ids 1 `1s`, 2 `30s`, 3 `10s`, 4 `1min`, 5 `5min`, 6 `10min`, 7 `1h`, 8 `2s`, 9 `5s` (the collector's cadences, `perfy_collect::groups`), 10 `labels` | forever |
| `series` | id 0-2^32-1, metric, entity, source TEXT, sample_group, scale REAL > 0 (SI value of one LSB), counter_bits 1-64 NULL, first_ts NULL, last_ts NULL; UNIQUE (metric, entity, source) | catalogue; spans by the writer | forever |
| `stage` | id (replay order), t0, t1 ≥ t0, data = stage blob (§5.2) | writer, every 5 s | until sealed |
| `raw_ticks` | id, sample_group, block_start, tick_count ≥ 0, data = ticks blob (§5.4); UNIQUE (sample_group, block_start) | seal, day compaction | `raw_days` (30) |
| `raw_chunk` | id, series, block_start, valid_count ≥ 0 (samples with a value, IMPLAUSIBLE ones not counted), min_value, max_value (quantized, over the same samples, NULL without one; DEC-125), data = chunk blob (§5.3, which keeps the IMPLAUSIBLE samples); UNIQUE (series, block_start) | seal, day compaction | `raw_days` (30) |
| `rollup` | id, level (60, 3600), series, day, data = rollup blob (§6.1); UNIQUE (level, series, day) | daily job | L1 `l1_days` (365), L2 history tier |
| `proc_image` | id, name UNIQUE (image name only, ≤ 1024 B) | writer | forever; with a bounded history tier, until nothing names it |
| `proc_instance` | id > 0, pid ≥ 0, create_time (FILETIME 100 ns), image, parent_pid ≥ 0, parent → `proc_instance` ON DELETE SET NULL, first_ts, last_ts ≥ first_ts; UNIQUE (pid, create_time); indexes on image, parent, parent_pid | writer | until the day of its last row is deleted |
| `proc_block` | id, sample_group, block_start, tick_count, row_count, data = process blob (§5.5); UNIQUE (sample_group, block_start) | seal | `raw_days` (30) |
| `proc_day` | day, image, instances > 0, rows > 0, cpu_time, cpu_time_max (100 ns), private_max, working_set_max, io_bytes (bytes); PRIMARY KEY (day, image), WITHOUT ROWID | daily job | history tier |
| `session` | id, boot, start_ts, end_ts NULL, clean_shutdown 0/1 | (reserved; not written yet) | history tier |
| `event` | id, ts, kind, entity NULL → `entity`, data BLOB NULL (§7); index on ts | writer | history tier; kind 6 forever |
| `inventory_snapshot` | id, ts, data = snapshot blob (§5.7) | writer, when facts change | forever |
| `job_state` | name PRIMARY KEY, done_until; WITHOUT ROWID | jobs (§8) | forever |
| `quarantine` | id, ts, origin (`stage`, `raw_ticks`, `raw_chunk`, `rollup`, `proc_block`), origin_id, reason, data; since schema v3 (item 529) sample_group, series and block_end (µs, exclusive): a `raw_ticks` row's group, a `raw_chunk` row's group and series, and the end of the row's block at the move (`relabel::block_end`); NULL for the other origins and for the rows moved before v3 | writer, jobs | history tier |
| `episode` | id, resource 0-255, entity TEXT, start_ts, end_ts > start_ts, sustained 0/1, tags ≥ 0, confidence 0-1, workload 0-255 NULL, version ≥ 0, top = episode blob (§6.3); index on end_ts | writer (classifier) | history tier |
| `workload_session` | id, workload 1-255, start_ts, end_ts > start_ts, seconds > 0, version ≥ 0, summary = session blob (§6.3); index on end_ts | writer (classifier) | history tier |
| `label_rollup` | id, level (60, 3600), day, data = label rollup blob (§6.2); UNIQUE (level, day) | daily job | L1 forever (with a bounded history tier, `l1_days`), L2 history tier |
| `system_event` | id, ts (the event's time created), kind 1-255 (`perfy_model::syslog::SystemEvent` code, append-only: 1 WHEA-Logger 18, 2 WHEA-Logger 19, 3 WHEA-Logger 47, 4 Kernel-Power 41, 5 BugCheck 1001, 6 Display 4101, 7 Resource-Exhaustion-Detector 2004), record ≥ 0 (its record ID in the System log); UNIQUE (ts, kind, record); since schema v2 (G-01) | writer, from the `eventlog` source (`system_event::record`): each event once, at most 100 of one kind per UTC day | history tier |

"Kept" follows `JobPolicy` ([storage.md](../design/storage.md) §10): `raw_days`, `l1_days` and the history tier
`history_days`, forever by default (the "Keep summaries" history choice, #87; "Keep everything" keeps `raw_days` and `l1_days`
forever too, DEC-193); the default values are in parentheses.

Three passes write rows of the tables above again: the relabel (`raw_chunk`, `rollup`, `label_rollup`, `episode` and
`workload_session` of the blocks and days it relabels), the one-time repair of the Ryzen Master records (`raw_chunk` and
`rollup`) and the rewrite of older blobs at the current version (§8, §11: `stage`, `raw_chunk`, `raw_ticks`, `rollup`,
`proc_block` and `workload_session`).

- A sealed block of a group starts at a multiple of its block span: 4 h for periods up to 1.4 s, one day for
  slower groups (`seal::block_span_us`); after day compaction a completed day is one block starting at midnight.
  Sample `i` of every chunk of a block belongs to tick `i` of the group's ticks row of the same `block_start`. A
  series without a chunk in a block reads as invalid samples there.
- `series.first_ts` and `last_ts` are the first and last committed tick with a valid or flagged sample.

## 4. Blob envelope

Every blob of kinds 1-5 is wrapped (`envelope.rs`):

```text
"PF" (2 bytes) | kind (u8) | format version (u8) | codec (u8) | payload | CRC-32C of all previous bytes (u32 LE)
```

| Kind | Blob | Current version | Versions decoded | Codec byte |
|---|---|---|---|---|
| 1 | stage | 3 (4 for a blob with a row in a RENDER run) | 0, 1, 2, 3, 4 | 0 |
| 2 | chunk | 0 | 0 | value codec (§5.1) |
| 3 | ticks | 0 | 0 | value codec |
| 4 | rollup | 0 | 0 | 0 (columns carry their own) |
| 5 | processes | 3 (4 for a block with a row in a RENDER run) | 0, 1, 2, 3, 4 | 0 |

Version 4 of the stage and process blobs (DEC-172) exists only for the rows of a `perfy run --workload render` run.
A build before it does not decode them (RND-SR-03): its writer quarantines such stage rows at start, and its daily job
and readers quarantine such process blocks; a later upgrade does not restore quarantined rows (they are kept for
inspection only). The MSI refuses a downgrade (MSI-T5), so this happens only after an uninstall followed by the
install of an older build over the kept data folder, or in a rollback after `StartServices`: the process rows of a
render run are then lost, every other row stays readable.

The payload length is the blob length minus 9. CRC-32C (Castagnoli, reflected, initial and final XOR
0xFFFFFFFF; check value 0xE3069283) is in-house and tested against RFC 3720 B.4. Golden:
`tests/golden/envelope-v0.hex`. The inventory, label rollup, episode and session blobs have no envelope: they
start with their own version byte.

## 5. Raw data blobs

### 5.1 Value codecs

A value column of `n` quantized i64 values is a codec byte and a body (`for64.rs`); the encoder takes the
smallest:

| Code | Codec | Body |
|---|---|---|
| 0 | EMPTY | nothing (`n` = 0) |
| 1 | CONST | the value (zigzag) |
| 2 | RLE | run count, then per run the value (zigzag) and its length (varint ≥ 1); lengths sum to `n` |
| 3 | FOR64 | order (u8: 1 delta, 2 delta of delta), first value (zigzag), first difference if order 2 (zigzag), GCD (varint, 1 to 2^62), then per frame of up to 128 residuals: base (varint), bit width (u8 ≤ 64), the zigzagged residuals divided by the GCD minus the base, bit-packed LSB-first, zero-padded to a byte |

Arithmetic wraps, so every i64 sequence round-trips. Order 2 needs at least 3 values. The decoder refuses widths
above 64, non-zero padding, over-long runs and trailing bytes; it accepts non-minimal but valid encodings (the
goldens pin the encoder's output).

Process blobs of versions 3 and 4 (§5.5) use two more codes in their columns (`pcol.rs`); chunks, ticks and rollups
keep codes 0-3. Both need at least one value; the residuals are the values (order 0) or the first value and then
the wrapping differences (order 1), as many as values.

| Code | Codec | Body |
|---|---|---|
| 4 | PFOR | order (u8: 0 or 1), then per frame of up to 128 zigzagged residuals: base (varint, the frame minimum), bit width (u8 ≤ 63), exception count (varint ≤ frame length), the low `width` bits of each residual minus the base, bit-packed LSB-first and zero-padded to a byte, then per exception its position (varint: the first from 0, each next one from the previous position + 1, inside the frame) and its high part (varint ≠ 0, `(residual - base) >> width`, fitting in 64 bits with the low part) |
| 5 | SPARSE | order (u8: 0 or 1), the validity (§5.3) of the residuals that are not 0, then those residuals as a column of codes 0-4 (none is 0) |

The encoder tries every code and keeps the smallest, the lowest code on a tie; a frame's width is the one with
the fewest bytes, the smallest on a tie.

### 5.2 Stage blob (kind 1)

Self-contained per stage commit (`stage.rs`):

```text
group count
per group (increasing id): id, tick count n, ticks (first absolute zigzag, then zigzag delta of delta),
    series count, per series (increasing id): id, validity of n samples (§5.3), valid values (first absolute
    zigzag, then zigzag deltas), flag exceptions (§5.3)
version >= 1, per group in the same order: process tick count, per tick:
    tick (first absolute zigzag, then zigzag delta), other bucket (processes, CPU time 100 ns, private MiB,
    I/O KiB: 4 zigzag), version >= 2: foreground (zigzag: 0 or an instance id of the tick's rows),
    row count (≤ 32), per row: instance id (zigzag delta from the previous row, strictly increasing),
    presence byte (1 CPU, 2 read, 4 write, version >= 2: 8 GPU, version >= 3: 16 in a `perfy run` tree with no
    value, version >= 4: 32 that run is a RENDER run, only with 16, DEC-172), CPU time if bit 1, working set MiB,
    private MiB, read KiB if bit 2, write KiB if bit 4, 3D, Compute, Video Codec in 0.1 % if bit 8 (zigzag each)
```

Caps: 1 024 groups, 65 536 ticks per group, 8 192 series per group, 2^20 samples and 2^18 process rows per blob.
Unknown presence bits are refused. These caps bound no blob below SQLite's limit of 10^9 bytes (1 024 groups of
65 536 ticks with their process ticks exceed it), so the readers have no size cap for a stage blob (item 518).
Goldens: `stage-v0.hex`, `stage-v1.hex`, `stage-v2.hex` (decoded), `stage-v3.hex` (encoder output).

### 5.3 Chunk blob (kind 2)

```text
n (varint ≤ 2^20) | validity | valid values (codec of the envelope) | flag exceptions
validity: 0 ALL | 1 NONE | 2 RUNS: run count, run lengths alternating valid/invalid, starting with a valid run
          that may be empty | 3 BITMAP: ceil(n/8) bytes, bit i%8 of byte i/8 set when valid
flag exceptions: count, then per sample with flags: index gap (varint, from the previous index + 1), flag byte
```

The encoder takes the smaller of RUNS and BITMAP. A blob has at most 10 706 972 bytes (`chunk::MAX_BLOB`, item 518):
an upper bound, each part at its most for 2^20 samples (a validity bitmap, 64-bit FOR64 residuals, every sample
flagged); the largest chunk, 2^20 valid samples of 64-bit residuals, each flagged, takes more than 98 % of it. The
readers refuse a longer one by its length, which SQLite reads from the row's header, without reading it into memory.
Goldens: `chunk-v0-{empty,const,rle,for64}.hex`.

### 5.4 Ticks blob (kind 3)

`n` (varint ≤ 2^20), then the `n` tick microseconds as a value column whose codec is the envelope's codec byte.
Ticks are strictly increasing. Regular 1 Hz ticks are FOR64 order 2 with zero residuals: 249 B for a 4 h block. A
blob has at most 8 478 744 bytes (`ticks::MAX_BLOB`, item 518: an upper bound, 2^20 ticks of 64-bit FOR64 residuals;
strictly increasing ticks, whose gaps sum to less than 2^64, keep the residuals of their 8 192 frames to about 53
bits, about 7 MB), and the readers refuse a longer one unread, as chunks. Golden: `ticks-v0.hex`.

### 5.5 Process blob (kind 5)

One per sample group and block (`procs.rs`). Every "column" is a value column (§5.1): codes 0-3 up to version 2,
codes 0-5 in versions 3 and 4. Versions 0-2:

```text
tick count T | tick column (µs, strictly increasing) | other bucket: 4 columns of T values (processes,
CPU time 100 ns, private MiB, I/O KiB) | version >= 1: foreground column (T values: 0 or an instance id of
the tick's rows) | instance count I | instance id column (strictly increasing, > 0) |
per instance: row count, tick index column (strictly increasing, < T), CPU time (validity, column of present
values), working set MiB column, private MiB column, read KiB (validity, column), write KiB (validity, column),
version >= 1: GPU (one validity, then 3D, Compute and Video Codec columns of the present values, 0-1000),
version >= 2: the `perfy run` column (one value per row, 0 or 1; DEC-99 item 4)
```

Version 3 (PROC-CODEC): the same header up to the instance id column, then segments until every instance is
placed:

```text
segment = instance count K (≥ 1, at most the instances left) | row count column (K values, each 1 to T) |
    then one column per field over the R rows of the segment (R = the sum of the counts), the rows of each
    instance in tick order, instance after instance: tick gaps (tick index + 1 for an instance's first row,
    then the difference to its previous row; ≥ 1, indexes < T) | CPU time (validity of R, column of the present
    values) | working set MiB | private MiB | read KiB (validity, column) | write KiB (validity, column) |
    GPU (one validity of R, then 3D, Compute and Video Codec columns of the present values) | `perfy run` column
```

The encoder writes one segment per walk over the ticks (instances in id order, at most `ENCODE_BATCH_ROWS`
= 32 768 rows unless one instance has more), so a segment holds at most 2^20 rows, the validity cap
(`MAX_SEGMENT_ROWS`; a compile-time assertion ties `ENCODE_BATCH_ROWS` and the tick cap to it). The decoder
refuses a segment whose counts sum above it before it decodes any row column (T4-F06).

Version 4 (DEC-172) has the layout of version 3; its `perfy run` column holds 0 (not in a run), 1 (in a BUILD run) or
2 (in a RENDER run), where version 3 holds 0 or 1. The encoder writes version 4 only for a block with a row in a RENDER
run.

Caps: 2^20 ticks and instances, 2^22 rows, 32 rows per tick. They allow a blob of about 0.41 GB at version 3, and
more in the per-instance layout of version 2, so the readers have no size cap for a process blob (item 518).
Version 0 (before M8.13) decodes without foreground and GPU values, version 1 (before DEC-99 item 4) without
processes in a run, version 2 (before PROC-CODEC) with the per-instance layout. Goldens: `proc-block-v0.hex`,
`proc-block-v1.hex`, `proc-block-v2.hex`, `proc-block-v2-batches.hex` (decoded), `proc-block-v3.hex`,
`proc-block-v3-segments.hex` (encoder output).

### 5.6 Quantization

| Data | LSB | Rule |
|---|---|---|
| series values | the series' `scale` ([../design/storage.md](../design/storage.md) §9 table, per metric in [../design/metrics.md](../design/metrics.md)) | nearest; NaN and ±inf invalid with IMPLAUSIBLE; out of i64 range clamped with CLAMPED |
| process CPU time | 100 ns | exact; a negative delta is absent |
| process memory | 1 MiB | round half up, saturating |
| process I/O | 1 KiB | round half up, saturating |
| process GPU engine use | 0.1 % | clamped to 0-100 % |

### 5.7 Inventory snapshot

No envelope: version byte 1, item count (≤ 4096), then per item the key (≤ 96 B, lower-case dotted words) and
the value (≤ 1024 B, no control character) as texts, keys strictly increasing. A blob has at most 4 599 811 bytes,
the size of the largest snapshot (`inventory::MAX_BLOB`, item 330): the readers refuse a longer one by its length,
which SQLite reads from the row's header, without reading the blob into memory.

## 6. Derived blobs

### 6.1 Rollup blob (kind 4)

```text
level (varint 60 | 3600) | flags (u8: bit 0 n_hot, bit 1 histogram, L2 only) | hot threshold (f64 LE) if bit 0 |
edge count (1-64) and edges (f64 LE, finite, increasing) if bit 1 | count column (86 400 / level values; 0 = gap) |
for the non-empty rows only: min, max, sum low 64 bits, sum high 64 bits, p95 columns, n_hot column if bit 0,
one column per histogram bucket (edges + 1) if bit 1
```

Values are quantized LSBs; the sum is the exact i128 sum. Rows count the valid samples that are not IMPLAUSIBLE
(DEC-125); rollups stored before DEC-125 counted every valid sample, which then had no IMPLAUSIBLE flag. The
decoder checks per row min ≤ p95 ≤ max, count·min ≤ sum ≤ count·max, n_hot ≤ count and histogram total = count.
A blob has at most 81 674 bytes (`rollup::MAX_BLOB`, item 518: an upper bound, an L1 rollup of seven columns of
1 440 64-bit values; L2 takes at most 16 085), and the edges of `metric.histogram_edges` at most 512 (64 edges); the
readers refuse a longer value unread. Goldens: `rollup-l1-v0.hex`, `rollup-l2-v0.hex`.

### 6.2 Label rollup blob

No envelope (`label_rollup.rs`): version byte 2 (1 before D-17, item 391), level (varint), resource count (≤ 1024)
and per resource its `label.role.<kind>` suffix and entity key (texts ≤ 512 B), bucket count, then per non-empty
bucket: index (varint delta from the previous index + 1), seconds, confidence count, confidence sum (0.001 units),
version count (≤ 16) and versions, combination count (≤ 4096) and per combination state (u8), dominant (varint: 0
none, else resource index + 1), workload (u8, 0 none) and seconds, ON count and per entry resource index and
seconds, tag count and per entry tag bit (u8) and seconds; version 2: overlap count (≤ 2) and per overlap its code
(u8, strictly increasing) and seconds, the overlaps with seconds only.

Overlap codes (append-only, rule 2; `label_rollup::OVERLAPS`): 0 the seconds with tag 30 (`air_link`) and a resource
of kind `net` ON (role 1, 2 or 3), VR.airlink's; 1 the seconds with tag 38 (`ecore_misplaced`) and a resource of kind
`cpu_1t` or `cpu_all` dominant (role 3), GAME.ecores'. A version 1 rollup decodes with no overlaps and
`overlaps_counted` false: its overlaps were not measured, and the advice reads them as such, never as zero. Unknown,
repeated or unordered codes are refused. Label rollups are not part of the blob rewrite (§8): a version 1 row stays
until the relabel or the daily job writes its day again. A build before version 2 refuses a version 2 row: its
readers count the day as corrupt and compute it from raw data while that exists (`label_rollup::load`). A blob has
at most 65 185 958 bytes at L1 and 2 121 542 at L2 (`label_rollup::max_blob`, item 518): every count at the
decoder's cap and every varint at its widest, which is the longest blob the decoder accepts at L2 and 1 440 bytes
more than it at L1 (each bucket's index gap counted at two bytes, where the 1 440 buckets of a full day take one);
the read refuses a longer one unread, as a day that does not decode. Goldens: `label-rollup-v1.hex` (decoded) and
`label-rollup-v2.hex` (encoder output).

### 6.3 Episode and session blobs

No envelope (`labels.rs`); shares and scores in 0.01 % units (varint), frame rates in 0.001 fps. A top-images blob
has at most 66 306 bytes and a summary 266 860 (`labels::MAX_TOP_BLOB`, `labels::MAX_SUMMARY_BLOB`, item 518: the
longest the decoder accepts, every list at 64 items of 1 024-byte texts and every value at its widest varint); the
readers refuse a longer one unread and leave its row out as one that does not decode.

- `episode.top` (version 1): image count (≤ 64), then per image its name (≤ 1024 B) and share.
- `workload_session.summary` (version 4 since D-15, item 391; version 3 since GAME-TARGET, item 274; version 2 since
  DEC-99 item 5; versions 1 to 3 decode, version 1 without means, versions 1 and 2 without a game, versions 1 to 3
  without the capped frame rate): states (count, then state code u8 and seconds), limiters
  (count, then resource kind u8, entity key text and seconds), peaks (count, then kind u8, entity key and the
  highest S̃), version 2: means (count ≤ 64, then kind u8, entity key, the mean S̃ over the resource's ON seconds and
  the number of those seconds, at least 1), top images (as an episode's), a byte with bit 0 "fps p50 follows" and
  bit 1 "fps p1 follows", then those rates; version 3: bit 2 of that byte "game follows", then after the rates the
  game, the image name of the process the GAME label named in most of the session's seconds (text, 1 to 1024 B; the
  collector writes it display-safe and at most 260 B); version 4: bit 3 "capped frame rate follows", then after the
  game the number of the session's CAPPED seconds with a frame rate (varint) and, when it is not 0, their median
  frame rate (nearest rank). The collector sets bit 3 on every GAME session it summarises, with a count of 0 when no
  second was capped, so that "none capped" is told apart from a summary of an older version (not measured). Bit 2 is
  refused in versions 1 and 2, bit 3 in versions 1 to 3, bits 4-7 in every version, an empty game too, and a row
  whose median is not there exactly when its count is not 0 is refused by `SessionRow::valid`. Goldens:
  `session-summary-v1.hex`, `session-summary-v2.hex` and `session-summary-v3.hex` (decoded),
  `session-summary-v4.hex` (encoder output). Versions 3 and 4 are new version bytes (§10 rule 1), not flag bits
  alone, so that a build before them stops its migration at such a summary (`MigrateError::NewerBlob`) instead of
  counting it as undecodable; a build's writer rewrites the older summaries at its version (§8), with the capped
  frame rate left out (not measured). A build before version N (an uninstall followed by the install of an older
  build over the kept data folder; the MSI refuses a downgrade, MSI-T5) leaves every version N summary out of its
  reads as a row that does not decode (`labels::Read::corrupt`), and its writer's blob rewrite ends at the first one
  with an error that the next writer start meets again; nothing panics, and every other row reads.

### 6.4 Label series

The classifier's per-second record is stored as series of sample group 10 `labels` (period 1 s), source
`analytics` (`perfy_analyze::record`, the `label.*` rows of [../design/metrics.md](../design/metrics.md)):
`label.state`, `label.workload`, `label.reason`, `label.confidence`, `label.headroom`, `label.tags`,
`label.version`, `label.clock.reference` (the reference clock of the CPU_ALL run, 0.5 MHz LSB), and per resource
`label.score.<kind>` (S̃, 0.1 % LSB) and `label.role.<kind>` (0 OFF, 1 ON, 2 ON but excluded, 3 dominant). They are
ordinary series: staged, sealed, compacted, rolled up and retained like the others.

## 7. Events

`event.kind` codes are append-only; `data` is a varint payload decoded with the blob rules. A payload has at most
2 150 bytes, the size of the largest inventory change (`event::MAX_PAYLOAD`, item 330; every other kind is shorter):
the readers refuse a longer one by its length, which SQLite reads from the row's header, without reading it into
memory, and read a NULL `data` as an empty payload.

| Kind | Name | `ts` | Payload |
|---|---|---|---|
| 1 | TimeStep | last stored tick (or the seal mark), or the step time without a group | group id + 1 (0: none), step µs (zigzag) |
| 2 | DiskFull | latest tick at the first failure | end tick (zigzag), dropped frames |
| 3 | Quarantine | when moved | quarantine row id (zigzag) |
| 4 | Suspend | when handled | none |
| 5 | Resume | when handled | bits (0 assumed after the timeout, 1 a Suspend time follows), Suspend time (zigzag) |
| 6 | InventoryChange | newer snapshot | bits (0 old value follows, 1 new value follows; not 0), key, values (texts) |
| 7 | Annotation | its start | end (zigzag, ≥ start), kind code, text (≤ 480 B), caller SID (≤ 184 B) |
| 8 | Mark | arrival | bits (0 stop, 1 run result follows, 2 CPU time follows, 3 root follows; 2 needs 1, 1 needs 0), label (≤ 64 B), SID (≤ 184 B), wall µs, exit code, CPU µs, root PID (varint) and CreateTime (zigzag) of the `perfy run` process tree (DEC-99 item 4) |
| 9 | RecordingChange | when applied | state (varint: 1 started, 0 stopped), caller SID (≤ 184 B) (#88) |
| 10 | RetentionChange | when applied | old and new history choice (varints 1-255; the Settings choices are 1-7, of which 5, no longer offered, reads as 6), caller SID (≤ 184 B) (#87) |

## 8. Job marks

`job_state` rows (names within the frozen table, not a schema change): `seal/<group id>` (sealed-until per group),
`daily` (last daily job), `rollup` and `rollup/next_series` (numeric rollups), `compact` (day compaction), `proc_day`,
`label_rollup`, `retention/raw`, `retention/l1`, `retention/label_l1`, `retention/l2`, `retention/history` (the
last three with a bounded history tier, #87), `vacuum`, and those listed here. Each holds a timestamp (µs), except where
said otherwise:

- `rollup/next_series`: the id of the next series to roll up in the day the rollup works on, not a time.
- `writer/epoch`: a counter incremented by every writer start and every quarantined stage row (R8-F02, V5.14), which
  tells the readers' shared open block that the stage rows may have changed outside the seal.
- `migrate/blob_versions` (R2-F02): the blob versions of the build whose rewrite reached the end of every table, one
  byte per kind (stage, chunk, ticks, rollup, processes, session summary, the last in the low byte); a writer start
  compares it with its own to decide whether its maintenance passes rewrite older blobs.
- `migrate/rewrite_target` and `migrate/rewrite_at/<table>.<column>` (freeze review I2): the position of an
  unfinished blob rewrite (the versions it leads to, and the last row id scanned per table, `i64::MAX` once done and
  `i64::MIN` before the table's first row, which a scan then reads whatever its id, BC-3320); they are deleted when
  the rewrite ends.
- `relabel/kept/<block start µs>/<tick count>` (RELABEL, DEC-153, N3R-F12): the classifier version for which the
  sealed label block with that start and tick count keeps older labels (its seconds' measurements are gone or do not
  decode: their process block, stored or moved to quarantine, a stored block of the samples of a series whose values
  can change the labels, or one whose ticks do not decode, item 528; or it could not be relabelled), so that the relabel
  skips it until a newer version; a block whose tick count changed (compaction) is pending again (storage.md §10,
  analytics.md §11.3).
- `system_log/from` and `system_log/until` (G-01, item 409): the earliest and the latest time the System-log reader
  covered (µs; written with each of its batches, `from` kept and `until` raised); the Advice reads the events of its
  window within them and after `retention/history`. `system_log/record` (a record ID, not a time) and
  `system_log/record_time` (that record's time created, µs): where the next read starts, and how it tells a log
  cleared since ([../design/sensors.md](../design/sensors.md) §20).
- `keys/repairs` (item 635): the number of key repairs made, which a relabel compares with the one it planned on.
  `keys/rest/<table>` (`raw_ticks`, `raw_chunk`, `proc_block`): the UTC day until which the daily check does not compare
  the whole table again.
- `quarantine/set_aside` (BC-3976): the end of the last day whose rollups may have been written when the step to v3 set
  a damaged quarantine table aside (§11).
- `repair/rmsdk/v<n>` (item 301; `<n>` the version of the judgement, 4 now): the repair of the Ryzen Master records is
  done, up to this time. Below it: `/cover` (the end of what the repair covers), `/planned` (it decided to apply) with
  `/planned/reported/<group>/<entity>` (the bits of the fields the machine reports), the counts `/refused` and
  `/flagged`, `/first` and `/last` (the first and last refused record), and `/held` (the plan its guard held, in place
  of the done mark) with the counts `/held/judged`, `/held/refused`, `/held/days_over_half` and `/held/samples`.

## 9. Replay trace (lossless capture)

`perfy-replay::trace`, version 6, written by `perfy-collector --record` and `--lossless`. Not part of the database,
but the capture format of the M2c capture and of the test traces.

```text
file = "PERFYTRC" record*      record = length (u32 LE) payload (perfy-wire framing)
payload: 0x01 header | 0x02 frame | 0x03 end | 0x04 processes
header = version (u16, 1-6), origin (1 recorded, 2 synthetic), note (1-256 printable ASCII), groups (≤ 64:
         id, period µs ≤ 1 day), series (≤ 16 384: id, group id, series description as in the UI catalogue)
frame = group frame (group id, tick, samples as f64 with flags)
processes = group id, tick, activity (0 unknown, 1 active, 2 idle), rows (≤ 32: pid, create time, parent
            pid, image name ≤ 1024 B, cpu time, working set, private bytes, io read, io write, threads, max
            thread busy, busiest thread id, saturated threads, version >= 3: GPU use, version >= 5: session,
            version >= 6: in a `perfy run` tree (bool)),
            other bucket, version >= 4: foreground
end = number of frame records
```

The header record is capped at 16 MiB and every later record at 64 KiB. The reader accepts versions 1-6 (older
files gain the absent markers when written again) and refuses everything else. Goldens:
`crates/perfy-replay/tests/golden/trace-v{2,3,4,5,6}-{empty,processes}.hex`, `trace-empty.hex`, `trace-small.hex`.
Traces hold image names: captured traces are never committed; committed fixtures are scrubbed.

## 10. Compatibility rules

1. The layout of a version never changes. A new layout is a new format version (envelope blobs) or version byte (other
   blobs); decoders keep every version that can still be on disk, and the rewrite of older blobs (§8, §11) writes the
   values they decode to at the current version.
2. Codes are append-only: unit codes, metric kinds, blob kinds, value codecs, validity forms, flag bits, event
   kinds, presence bits, workload, state and resource codes keep their meaning forever.
3. Optional fields are added behind presence bits or flag bits that older payloads leave at 0, and decoders
   refuse unknown bits, so an old build never misreads a new payload.
4. The schema changes only with a new `user_version` and a migration (`perfy-collector migrate`); a build refuses
   a file of another schema or version unchanged.
5. Stage rows are transient: an older stage version is decoded until no such row can remain (the next seal after
   an upgrade).
6. Every format version gets a golden fixture of the encoder's output (stage version 4 and process blob version 4 have
   none yet, §11), and the decoder of the current build is tested on the goldens of every older version.

A new catalogue metric needs no format change: its series is a new `series` row (§3) with the scale of its metric
([../design/metrics.md](../design/metrics.md)), in the sample group of its cadence, written from its provider's first
sample on; no blob version and no `user_version` step. A series without a chunk in a block reads as invalid samples
there, and its slots of the open block before its first sample are unset, so the seconds stored before it existed
read as points without a value or a flag, not measured, never 0; `series.first_ts` is its first sample. Example:
`session.display.refresh` (item 406, 0.01 Hz), which `perfy-collector`
`host::fault_tests::os_seconds_stored_before_the_refresh_series_read_as_not_measured` adds to a store written without
it and reads over both runs. Likewise `disk.free` (item 419, the free bytes of each disk's fixed volumes, 1 MiB, group
4 with `disk.fill`): `perfy-collector`
`advice_cmd::checks_tests::minutes_stored_before_the_free_space_series_read_as_not_measured` registers it on a store
whose disk has fill levels only, reads the minutes before it as having no value (never 0), and checks that the free
space advice (advisor.md D17) states the fill level until the first free space reading and decides from that reading
after.

## 11. The freeze

Before the freeze (M2c, 2026-10-12), schema v0 (`user_version` 0) changed without migration: a database of an older
v0 schema was refused and recreated. The freeze fixed:

- the format described here as v1: `user_version` 1 and the file name `perfy.db`;
- `perfy-collector migrate` converts a v0 database into v1 (decode every blob version present, re-encode at the
  current version, the same quantized values), so the data collected before is kept. The
  schema step from v0 to v1 is in `SCHEMA_STEPS` (`perfy_store::migrate`): the schema objects are checked against
  v1's (`db::open_older`) and `user_version` becomes 1 in one transaction (crash-tested at `migrate.before_commit`);
  the blob rewrite is also continued by a writer's maintenance passes (§8). The host and `migrate` move an existing
  `perfy.v0.db` to `perfy.db` (decision FZ-6), with its log folded in first (storage.md §13);
- the v1 reference goldens, the encoder output of each blob kind: stage version 3 (`stage-v3.hex`), chunk version 0
  (`chunk-v0-{empty,const,rle,for64}.hex`), ticks version 0 (`ticks-v0.hex`), rollup version 0 (`rollup-l1-v0.hex`,
  `rollup-l2-v0.hex`), process blob version 3 (`proc-block-v3.hex`, `proc-block-v3-segments.hex`; FZ-5), session
  summary version 2 (`session-summary-v2.hex`), the schema (`schema-v1.sql`) and the replay trace version 6
  (`crates/perfy-replay/tests/golden/trace-v6-*.hex`). Older goldens stay as decoder tests (§10 rule 6). Stage
  version 4 and process blob version 4 (DEC-172) came after the freeze as new blob versions (rule 1); they have no
  golden file.

From then on, a format change is only a new blob version (rule 1) or a new `user_version` with its migration step
(rule 4): v1 data stays readable by every later build. The freeze checklist is in
[runs/M2c-capture.md](runs/M2c-capture.md) §7.

The first such step (G-01, item 409) moves schema v1 to v2: one transaction creates the empty `system_event` table
from the same text as a new database (`db::V2_OBJECTS`) and sets `user_version` to 2; every v1 row stays as it is and
no blob changes (crash-tested at `migrate.before_commit`: a crash leaves version 1 without the table, and the next
start adds it). A host runs it at start before the writer opens the store (`host::migrate_older_store`), as it runs the
step from v0. A build before v2 refuses a v2 file (`UnsupportedVersion`); the MSI refuses a downgrade (MSI-T5). Such
a build can still meet a v2 store without a downgrade (R412-F02): after an upgrade rolled back once the new service
has migrated the store (a failure or a cancel after `StartServices`, whose rollback of `RemoveExistingProducts`
reinstalls the previous version and starts its service), or after a System Restore to a restore point from before the
upgrade (Windows Installer creates one), which brings the previous build back (whether it also leaves the store at
v2 was not measured). That build's service then stops at each start and records nothing; the file is refused
unchanged, so no data is lost, and its event log entry and `doctor` name the schema version ("unsupported schema
version 2"). Installing the current package again restores the service. Tests:
`migrate_tests.rs` `a_v1_store_moves_to_v2_and_keeps_its_data`, `host_fault_tests.rs`
`os_a_host_started_on_an_older_store_migrates_it_and_serves` (from v0, v1 and v2).

The second step (item 529, 2026-12-22) moves schema v2 to v3: one transaction adds the `quarantine` columns
`sample_group`, `series` and `block_end` with the same statements as a new database (`db::V3_COLUMNS`: SQLite writes an
added column into the stored table text its own way, so both run ALTER TABLE ADD COLUMN) and sets `user_version` to 3;
the rows moved before keep NULL there, every other row stays as it is and no blob changes (crash-tested at
`migrate.before_commit`: a crash leaves version 2 unchanged). The move to quarantine fills the columns for a raw row
([../design/storage.md](../design/storage.md) §4). A build before v3 meets a v3 store as one before v2 meets a v2 store
above ("unsupported schema version 3"). SQLite validates the table before it adds a column and refuses it for one row
that breaks a constraint or one page that does not read, which only a damaged file holds: the step then copies the rows
that read to a new table, their damaged values replaced, and drops the old one, or keeps it as `quarantine_damaged`
when it may hold anything that the copy does not, in
one transaction with `user_version` (BC-3976, `quarantine_step`; the rules and the limits are in
[../design/storage.md](../design/storage.md) §13). Tests: `quarantine_step_tests.rs`, `migrate_tests.rs`
`a_v2_store_moves_to_v3_and_keeps_its_quarantine_rows`, `host_fault_tests.rs`
`os_a_host_started_on_an_older_store_migrates_it_and_serves`.
