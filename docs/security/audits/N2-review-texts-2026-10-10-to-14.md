# Security review texts of 2026-10-10 to 2026-10-14 (SG6D-F01)

The full texts of eight reviews whose results the N2 run log (`git show 2df85fff:docs/dev/runs/N2-2026-10-13.md`) recorded only as summaries, of the
re-review of the perfy.db rename fix, and of R24 (AI backend, 2026-10-10), recovered from the review agents' final
reports in the orchestrator sessions' transcripts. Every finding rated Low or above is fixed (commit in the table)
or tracked (draft section 4 item or PROGRESS next step); none blocks SG6.

Status: record, 2026-10-16 (SG6 preparation, docs/dev/runs/N3-sg6-prep.md); the texts are as written on their dates,
with headings moved down and user-profile paths written as `%USERPROFILE%`; the dispositions were checked against
`git log` on 2026-10-16

## Reviews and dispositions

| # | Review (date) | Commits reviewed | Result | Disposition of Low and above |
|---|---|---|---|---|
| 1 | perfy.db rename (2026-10-13) | d548748a | 2 Low, 3 Info | L1, L2, I1 fixed in f4d9cbd4 (re-review 1b) |
| 1b | Re-review of the rename fix (2026-10-13) | f4d9cbd4 | 1 Low, 3 Info | Low (check by path, then SQLite reopens by name) fixed in 96ffa28d (held handles; review 4 section 2); Info 3 is draft item 8 (TM-41, fails closed) |
| 2 | Admin-script fix (2026-10-13) | af4e0947 | 2 Low, 1 Info | L1, L2 fixed in 07745a22 |
| 3 | Sessions wire, protocol 4 (2026-10-13) | 0c38d6b0 | 3 Info | I1 (event read without a row cap) fixed in e387ba42; I2 fixed in e387ba42 and 62e865b5 (ranking over every row of the range); I3 no change |
| 4 | Soak-track commits, combined (2026-10-13) | 8359b61a, 96ffa28d, e387ba42, 67a7b390, eecc4fbc | 2 Low, 4 Info | Low window count fixed in 62e865b5; Low lane list fixed in f3cd2ef8; Info items are draft items 11 to 14 |
| 5 | X3D and D4 service commits (2026-10-13) | 3b8b5bbf, 91d760d8, cce3b949, e7da8525 | 3 Medium, 4 Low, Info | M1 f3bd7c4e, M2 91e9a959, M3 cb72065b, L1 5d03ae26, L2 fa0f6e8c, L3 136e9734, L4 d9bd83f7 |
| 6 | Pre-release commits (2026-10-14) | n2-prerelease tracks | 1 Medium, 2 Low, Info | fixed by the BOUND series 6f46139e..9181bec9 (review 7) |
| 7 | BOUND commits (2026-10-14) | 6f46139e..9181bec9 | 4 Low, 4 Info (the text says five and three) | 1 fixed in 0441e9c3, 2 fixed in 831600ac; 3 and 4 open (draft items 15, 16; PROGRESS next step 45) |
| 8 | ADVICE-BG commits (2026-10-14) | a173c222, dafce9ab, 024ff367, e9c4c485 | 2 Low, 3 Info | 1 and 2 fixed in 919058c6 (draft items 18, 19) |
| 9 | R24, AI backend (2026-10-10) | 42419d2..wt/aibackend | 1 Medium, 2 Low, 7 Info | F01 to F04 fixed before the merge 7a9fe4f3 (threat-model TM-87); F05 parser campaign: SG6D-F03 |

## 1. perfy.db rename (d548748a), 2026-10-13

Source: final report of review agent a93d65c97cc2a0d2e.

I reviewed commit d548748a by reading the code only: datadir.rs `adopt_legacy_store`, host.rs, migrate_cmd.rs, db.rs `checkpoint_truncate`/`open_older`, main.rs callers, and threat-model.md §9.3 and the TB/TM-41 rows. There is no Critical, High or Medium finding. There are two Low findings and three Info notes.

**L1 (Low): an admin running `migrate` follows hard links planted in `data\`, and the new TRUNCATE checkpoint makes that destructive.**
- Where: crates/perfy-collector/src/datadir.rs:168 (`checkpoint_truncate(&legacy)`) and 177-185 (renames of `-wal`/`-shm`); crates/perfy-store/src/db.rs:331-340.
- Scenario: the Perfy SID has modify rights in `C:\ProgramData\Perfy\data` (threat-model.md:135, "can plant junctions or hard links there"). A compromised collector plants `perfy.v0.db` (a real Perfy store) and `perfy.v0.db-wal` as a hard link to another file. An administrator then runs `perfy-collector migrate --data-dir C:\ProgramData\Perfy\data`, which is a documented use (R2-F02, N1 review).
  - The admin's SQLite opens the existing `-wal` read/write.
  - `PRAGMA wal_checkpoint(TRUNCATE)` truncates that file to 0 bytes even when the log is empty or invalid.
  - The result is truncation of a file the collector cannot write, done with admin rights.
- Limits: it needs an already compromised collector, an admin action, and a target Windows lets that account hard-link (newer builds may require write-attributes access on the target, not verified). The class existed before: the admin `migrate` already opened `perfy.v0.db` and its log read/write. This commit adds the TRUNCATE and the renames, which goes against the intent of TM-41 ("code with admin rights never follows links inside `data\`").
- Fix: before the checkpoint and the renames, open `perfy.v0.db`, `perfy.v0.db-wal` and `perfy.v0.db-shm` (if present) with `FILE_FLAG_OPEN_REPARSE_POINT`, and refuse unless each is a plain file with link count 1 and no reparse point (the handle checks programdata.rs already uses). Alternatively, refuse the rename step in `migrate` when the command runs elevated, and leave it to the service host, which runs with the same rights as anyone who can plant files there.

**L2 (Low): the rename overwrites an existing target, so "perfy.db wins" is not atomic.**
- Where: crates/perfy-collector/src/datadir.rs:157 and :170, also :181.
- Scenario: `db.exists()` is checked, then `std::fs::rename` runs. On Windows that call replaces an existing destination. If `perfy.db` appears between the check and the rename, it is overwritten silently, which is the opposite of the documented rule. The same applies to the `-wal`/`-shm` moves, which overwrite `perfy.db-wal`/`-shm` if they appear after the check at :162. `exists()` also follows links: a dangling link at `perfy.db` reads as absent and is then replaced.
- Limits: the lock is held, and only SYSTEM, Administrators and the Perfy SID can write the service folder, so this needs a racing actor at collector level. In console mode the folder ACL is whatever the user's default is.
- Fix: rename without replacing (`MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`, or `FileRenameInfo` with `ReplaceIfExists = FALSE` on a handle opened with `FILE_FLAG_OPEN_REPARSE_POINT`). Treat "already exists" as the `LeftInPlace` case. Use `symlink_metadata` rather than `exists()` for the absence checks.

**I1 (Info): a planted `perfy.db-journal` is not checked.**
- Where: crates/perfy-collector/src/datadir.rs:160-167.
- The stray-file check covers `perfy.db-wal` and `perfy.db-shm` but not `perfy.db-journal`. SQLite looks for a hot rollback journal before it opens the WAL, so a crafted hot journal would be played back into the moved file at the next open. The same actors as in L2 are needed.
- Fix: add `-journal` to the stray check, for both names.

**I2 (Info): the other checks hold.**
- **Perfy file check before any write:** holds. `checkpoint_truncate` goes through `open_older`, which runs `harden`, `check_objects` and the version range check before the PRAGMA, never creates a file and requires `journal_mode=wal`. A foreign file is refused before any write (test `a_foreign_old_file_is_refused_and_stays`).
- **Failure atomicity:** holds. The main-file rename is a same-volume rename and atomic. Every error before it leaves `perfy.v0.db` in place. SQLite's Windows handles do not share delete rights, so the rename fails while any reader holds the file, and that is tested. A leftover `-wal`/`-shm` after the move is empty after a clean TRUNCATE and only produces a warning.
- **Event log:** no new leak. Messages carry only the two fixed file names, the stable code and the `io::Error`/`DbError` text, which holds no paths. They go through the existing logger.
- **No unwrap or unchecked arithmetic:** holds. None of either in shipped code; `let _ = writeln!` on a `String` cannot fail.

**I3 (Info): the CLI `migrate` path cannot rename into another directory.**
- Where: crates/perfy-collector/src/main.rs:219-221.
- `db` is always `datadir::prepare(&data_dir).join(DB_FILE)` and `legacy` is `data_dir.join(LEGACY_DB_FILE)`. `prepare` refuses a data directory that is a reparse point, not local, or not a directory. The service passes its fixed data folder after the ProgramData DACL check.
- `std::fs::rename` renames a link itself, never its target, and the Perfy SID cannot create NTFS symbolic links (threat-model.md:717). A link at the old name can only make the new name refer to the same object, never move a file out of or into another directory.

## 1b. Re-review of the rename fix (f4d9cbd4), 2026-10-13

Source: final report of review agent ab3dece6a442f3d5b.

Review of f4d9cbd4 (read only). There are no Critical, High or Medium findings. L1, L2 and I1 are fixed. Two Low findings remain on the same theme, plus two Info notes.

**What I checked and found correct**
- **L1 (planted hard links):** `datadir::plain_store_files` (datadir.rs ~126-149) runs before the checkpoint in `adopt_legacy_store`. It also runs before SQLite opens the store in `migrate_cmd.rs:82` (after the adoption, and on the old name in a dry run), `query.rs:79`, `doctor.rs:280` and `diagnostics_cmd.rs:46`. It goes through `fsobj::inspect`, which opens with `FILE_FLAG_OPEN_REPARSE_POINT | BACKUP_SEMANTICS` and shares everything, so a host holding the files open does not block it. It refuses a reparse point, a folder, a link count other than 1, and a final path that differs from the requested one.
- **L2 (replacing perfy.db):** `rename_handle` (fsobj.rs:324-370) is correct.
  - `Flags: 0` in `FILE_RENAME_INFO_0`, used with `FileRenameInfo` (not the Ex variant), means `ReplaceIfExists` is FALSE.
  - The layout is right: `FileName` sits at offset 20 on x64, `size_of` is 24, and the buffer size is max(24, offset + name bytes + 2).
  - `FileNameLength` is the name length in bytes without the NUL.
  - The buffer is 8-byte aligned (`AlignedBuf`), which also suits the u16 name at offset 20.
  - Codes 80 and 183 map to `TargetExists`; the commit's test covers this.
  - The SAFETY comments match the code, and both callers open the handle with `DELETE`.
- **No check-then-use gap on the rename:** `move_plain_file` (fsobj.rs:305-321) runs `check_plain` on the very handle that `rename_handle` renames. That handle is opened with `FILE_FLAG_OPEN_REPARSE_POINT` and shares read only. A link someone adds to the object after the check does not change which object is renamed (the collector's own one-link file in `data\`).
- **I1 (planted -journal):** a `-journal` of either name refuses the move. A stray `perfy.db-wal`, `-shm` or `-journal` refuses it too.
- **No unwrap or unchecked arithmetic on OS data:** the size arithmetic saturates and the casts use `try_from`. The `len` fallback `unwrap_or(u32::MAX)` (fsobj.rs ~358) cannot be reached, because `ancestors` caps paths below MAX_PATH_UNITS.

**Findings**

1. **Low.** datadir.rs `plain_store_files` and its callers in query.rs:79, doctor.rs:280 and diagnostics_cmd.rs:46 (also migrate).
   - **Residual race:** the check is by path, then SQLite reopens the files by name. `query`, `doctor` and `diagnostics` run while the service runs.
   - **Scenario:** a compromised collector keeps swapping `perfy.db-shm` between a plain file and a hard link to a file that administrators can write (repeated rename-with-replace). An administrator runs `doctor` or `query`. When SQLite is the first connection and wins the exclusive DMS lock, it truncates and rewrites `-shm` as the administrator, so the link target is damaged. `migrate` is exposed only if a process running as the collector outlives the stopped service.
   - **Status:** TM-41 already records this as accepted. The race can be closed cheaply.
   - **Fix:** do the check on held handles and keep them open until the SQLite connection closes.
     - Open each existing `db`, `-wal` and `-shm` with `FILE_FLAG_OPEN_REPARSE_POINT`, attribute access only, and share read and write but not delete. The collector can then no longer rename or delete those names; the service's own SQLite handles do not conflict.
     - Run `check_plain` on those handles.
     - For a missing `-shm` or `-wal` (SQLite would create it), either refuse, or create it first with `CREATE_NEW | FILE_FLAG_OPEN_REPARSE_POINT` and hold that handle too.

2. **Info, denial of service by a held handle (fsobj.rs:309-310, host.rs:145-185).**
   - **Behaviour:** `move_plain_file` opens the old store with `DELETE`. It fails if any other handle on `perfy.v0.db` lacks share-delete, or, because it shares read only, if any other handle has write access. `adopt_legacy_store` then returns an error. The host logs RENAME_FAILED, records an exit of cause Migrate, and refuses to start; there is no fallback to the old store. Each later start, including the service's automatic restarts after a failure, tries again, and the store stays unchanged under its old name.
   - **Who can do it:** the `data\` DACL lets only SYSTEM, Administrators and the collector's service SID open the file. So only an administrator's tool, or a process running as the collector that outlived the service, can block the start, which is self-denial. There is no privilege impact.
   - **Change from before:** the read-only sharing also fails when another program has the file open with write access. This is stricter than `MoveFileEx`, and arguably correct for a store.
   - **Fix (optional):** name "held open by another process" (sharing violation, 32) in the RENAME_FAILED text.

3. **Info, fail-closed path comparison.** `plain_store_files` compares the normalized final path with `std::path::absolute(--data-dir)` using an ASCII-only case-insensitive comparison. A `--data-dir` given with 8.3 short names, through a `subst` drive, with a non-ASCII case difference, or in `\\?\` or UNC form is refused with "resolves to ..." or "unreadable (not an absolute X:\ path)". This is a usability matter only; the message names the resolved path.

4. **Info, leftover planted log.** `stray(DB_FILE, ...)` only tests whether a file is present. If the collector plants a plain `perfy.db-wal` after that check, the move of `perfy.v0.db-wal` reports `TargetExists`, which is correct, but the planted log then applies to `perfy.db`. The only effect is on the integrity of the collector's own data. A planted hard link there is still refused at `migrate_cmd.rs:82`.

## 2 and 3. Sessions wire (0c38d6b0) and admin-script fix (af4e0947), one report, 2026-10-13

Source: final report of review agent a1b5e84ea9a17283a.

I found nothing Critical, High or Medium in either commit. There are two Low findings, both in the PowerShell commit af4e0947, and four Info items. This was a read-only review: I built nothing, ran no tests and edited nothing.

#### 1. 0c38d6b0 (protocol 4 Sessions request): no Critical, High or Medium findings

What I checked:
- **Decoder bounds.** Every list goes through `decode_list` (codec.rs:395). The count is checked before the loop, and the vector's capacity is capped at `PREALLOC_MAX`. The caps are sessions 1024, events 512, notes 8, states 4, limiters 8, peaks 8 and top images 3. Floats are refused when not finite at decode (codec.rs:294), so a NaN cannot get past `fraction_ok` or the "negative frame rate" check. `summary_valid` uses `get_mut` for the state code (no indexing), and the request and reply checks run after decode. I found no panic path.
- **Reply size.** perfy-wire/tests/v3.rs `max_sessions()` fills every cap (maximum names and lines, 1024×8 limiters and peaks, 512 events, 8 notes) and asserts that the reply fits a frame. A collector-side encode error turns into a refusal, not a panic.
- **Costly reads and per-SID budget (R2-F01).** session.rs:455 runs `check()` (BadRequest before any read), then `on_pool_capped(ctx, sid, …)`, the same `begin_job(sid)` slot as Timeline and Advice.
- **Interrupts (R2-F03).** `StoreView::open_shared` registers the connection in the job's interrupt scope (view.rs:128). The session read has `LIMIT MAX_ROWS` (10,000, labels.rs:378), and the event read is a SQLite step loop that the interrupt stops.
- **Identifiers.** `Event::Annotation` carries a `sid` (event.rs:94). It is **not sent**: `line_of` (advice_wire.rs:290) and `session_line` only send the kind, the text and the label. Notes give counts only, and the quarantine line is fixed text with no path. Resources are named through `resource()`, the same as Timeline. Nothing beyond what Advice already sends.
- **Fallback downgrade.** The collector accepts only its own `PROTO_VERSION` (session.rs:235). The fallback is client-side only (pipe.rs `fallback_hello`): it needs a refusal that states protocol 2 or 3 and this build's id. Decoding does not depend on the version, so a lower protocol only disables requests in the client (`request_since`). It skips no validation.

Info items:
- **I1. Event read has no row cap** (store/event.rs:404, called at sessions_wire.rs:96). `view.events` has no `LIMIT`, and its `OR (kind = DiskFull AND ts < from)` clause also loads every older disk-full row. For 31 days, memory grows with the number of event rows before the 512 cap applies. This is the same exposure as Advice (advice_wire.rs:206), and it is bounded by the per-SID job slot and the interrupt. If you want a fix: a `LIMIT` (for example 100,000) plus a note, in `load_range`.
- **I2. Ranking only sees the first 10,000 sessions** (sessions_wire.rs:83-95). The longest-first ranking runs on the first 10,000 rows by start, so a long session after row 10,000 can be dropped. The client is told through a note. This is a correctness issue, not security.
- **I3. Same-build fallback is trusted.** A process squatting the pipe could push the window down to protocol 2. The only effect is that pages become unavailable, and a squatter can already send anything. Nothing new here.

#### 2. af4e0947 (BC-861, `Get-PerfyUpgradeProblem`)

Rules: the module has no non-ASCII bytes (0 lines found) and the edited lines are CRLF. The change uses only `-ccontains` and `-clike` on names already collected from `$script:PerfyDataRoot\data` (line 3961), with no execution, path building or other use of user-writable paths. It works the same in Windows PowerShell 5.1 and pwsh 7, and there is no injection surface.

- **L1 (Low): a real loss of perfy.v0.db can be hidden** (PerfyAdmin.psm1:4819).
  - Scenario: the "before" snapshot already has both `perfy.v0.db` and `perfy.db`. In that state, datadir.rs:100 says the service uses `perfy.db` and leaves `perfy.v0.db` in place, so no rename happens. If `perfy.v0.db` then disappears during the upgrade (deleted by the MSI or a cleanup step, or replaced), the check still passes because `perfy.db` exists afterwards.
  - The same happens if a foreign `perfy.db` was there before. Only SYSTEM or an administrator can plant one (data-folder ACL), hence Low.
  - Fix: accept the rename only when `perfy.db` was absent before and present after:
    `if ($name -clike 'perfy.v0.db*' -and @($Before.dataFiles) -cnotcontains 'perfy.db' -and @($After.dataFiles) -ccontains 'perfy.db') { continue }`
    Add a Pester case with both files in the "before" snapshot.
- **L2 (Low): the wildcard covers more than the store and its log files** (PerfyAdmin.psm1:4819). `'perfy.v0.db*'` also matches names such as `perfy.v0.db.bak` or `perfy.v0.db-journal.old`, so losing a backup or an unrelated file with that prefix is never reported. Fix: match exactly `perfy.v0.db`, `perfy.v0.db-wal`, `perfy.v0.db-shm` and `perfy.v0.db-journal` (`-ceq` against a fixed list), the files the rename moves (datadir.rs:171).
- **I4.** The check compares names only, not sizes or row counts. A truncated or emptied `perfy.db` after the rename still passes. That was already true before this commit.

## 4. Soak-track commits, combined review, 2026-10-13

Source: final report of review agent a6dc32004329d6d43.

Read-only review of 8359b61a (GAME-FOCUS), 96ffa28d (STORE-HELD-CHECK), e387ba42 (SESSIONS-INFO), 67a7b390 (LINT-1 deny list) and eecc4fbc (BC-682). Nothing was built or run. I found no Critical, High or Medium issues: 2 Low and 4 Info findings.

**(1) GAME-FOCUS: name-only perfy.exe match. No exploitable finding (Info).**
- **Where:** `crates/perfy-analyze/src/workload.rs:317-320` (`is_own_window`) and `game_foreground` ~390-420; `crates/perfy-collector/src/analytics.rs:790-797` (`behind_own_window`).
- **Scope:** the match only extends something already running.
  - The tagger only carries a process that was GAME the second before (`self.game`, not set for `GameMode`), and only while that same (PID, CreateTime) still exists and presents frames at fps > 0.
  - The collector only keeps holding a target that is already running. The session check, the app-map check and the start rule (foreground only) are unchanged.
  - The swapped foreground is used only by the GAME rule and the streak, not by VR, BUILD, AI, VM or MEDIA, and not by the stored foreground image.
- **Worst case:** a same-user process renamed perfy.exe can keep an existing capture of the user's own presenting game alive, and keep GAME as the label. It cannot start a capture, reach another session or relabel or hide another app beyond what GAME precedence already does with the game in front. Such a process could get the same effect by bringing the game itself to the front, so no privilege boundary is crossed.
- **Recommendation:** keep the name-only match. A path check under `C:\Program Files\Perfy\` would break the dev and console builds and adds no boundary. The process samples carry image names only (privacy rule), so it would also need a new path field.
  - If a binding is wanted later, the stronger option is: the foreground PID equals the PID of a window client connected to the collector's pipe (`GetNamedPipeClientProcessId`).

**(2) Held store handles: correct. One Info item.**
- **Flags:** `crates/perfy-win/src/fsobj.rs:173-200` (`hold_plain_file`) opens with `FILE_READ_DATA|FILE_READ_ATTRIBUTES|READ_CONTROL|SYNCHRONIZE`, shares read and write but not delete, and uses `FILE_FLAG_OPEN_REPARSE_POINT|FILE_FLAG_BACKUP_SEMANTICS`.
- **Created -wal/-shm cannot be planted as links:**
  - `create` gives OPEN_ALWAYS without GENERIC_WRITE.
  - An existing symlink or junction is opened itself and refused as a reparse point; a hard link is refused by its link count. The tests cover all three.
  - Creation happens only once `db` was held first (`db_exists`).
  - Created files inherit `data\`'s `(A;OICI;0x001301BF;;;svc)`, so the service can still write them.
- **No handle leak:** `HeldStoreFiles` is a Vec of RAII `Object`s, and every `Err` return drops it. In doctor, query and diagnostics, `_held` is declared before `view`, so the connection closes first. The adoption path drops the hold before the renames, which re-check through their own handle.
- **No deadlock against the running service:** SQLite opens with share read and write and never asks for DELETE access, so the service can still open and write. The hold's read access is compatible with the service's existing read/write handles.
- **Finding (Info):** if the service closes its last connection while an admin `query` or `doctor` holds the files (for example a service stop), SQLite's delete of -wal/-shm is refused and retried, about 2.8 s as measured in the commit. That is a delay, not a hang.
- **Residual already recorded (TM-41):** a `-journal` planted after the check. Accepted.

**(3) SQL**
- **Info:** `crates/perfy-store/src/labels.rs` `longest_sessions` (~418-427) puts the workload codes into the SQL with `format!` (`IN ({codes})`). They are `u8::to_string`, digits only, so injection is impossible, but it is not "parameters only". Fix if strictness is wanted: generate `?` placeholders, or use a `json_each(?)` / carray parameter.
- **Low (window function not bounded by the cap):**
  - **Where:** `labels.rs` `longest_sessions` and `crates/perfy-store/src/event.rs:434-436` (`load_range_capped`).
  - **Problem:** `count(*) OVER ()` makes SQLite materialise every matching row before `ORDER BY ... LIMIT`, including the `summary` blob of sessions and the `data` blob of events. `temp_store=MEMORY` (`db.rs:424`) puts that in RAM.
  - **Bound:** it is bounded by the 31-day range and the store's volume, not by `MAX_SESSIONS` or `MAX_EVENT_ROWS`. For events, the OR clause also prevents an early stop.
  - **Scenario:** any pipe client repeatedly asking Sessions or Timeline over 31 days of many short sessions makes the collector use RAM in proportion to those rows. For events this is no worse than before (the old read loaded everything into a Vec). For sessions it is new: the old read was limited to 10 000 rows.
  - **Fix:** replace the window with a scalar subquery in the same statement, `(SELECT count(*) FROM <table> WHERE <same predicate>)`. It is still one statement and one snapshot (BC-99), counts from the index without blobs, and lets the top-N sort and the `id DESC LIMIT` stop early.
- **The cap note is honest, with one small inaccuracy (Info, `event.rs:458-470`):**
  - `left_out` counts rows not read and excludes rows read but dropped (decode errors, stale DiskFull).
  - `total` includes DiskFull rows from before `from` whose `until < from`, which would have been filtered anyway. Past 50 000 rows, the "N older one(s) were not read" figure can therefore be slightly too high.
  - The Sessions `sessions_left_out = total - (rows + corrupt)` is exact.

**(4) Deny list: no finding, one Info remark.**
- `#[allow(clippy::panic)]` sits on `broker::pins::digit` only (`crates/perfy-broker/src/broker/pins.rs:46-48`). Its only caller is the private `const fn sha256` (line 58), which is called only from the `const RMSDK` and `const PAWNIO` items (lines 71-176). Any panic is therefore a compile-time evaluation error.
- **Info:** nothing enforces this. A future run-time call to `sha256` would compile and could panic on a non-hex byte. A guard would be to evaluate the tables through `const` items only (as now), or to make `sha256` return `Option` and unwrap it inside a `const _: () = ...;` assertion.

**(5) BC-682 slow retry**
- **Bounded:**
  - A provider that panics forever is called once per `panic_forget_us` (10 min) on its existing lane thread. The provider object is reused, the detail string is replaced, not accumulated, and log or status output runs at the tick or 10-minute rate. Memory, threads and events stay bounded.
  - `Restarts::last_wait_us` correctly stops the 10-minute wait from resetting `panics`.
  - Hangs that never return are still bounded: each one adds to `abandoned_threads`, `too_many_abandoned()` (`runtime.rs:1422`) compares `stuck_threads() > max_abandoned`, and the fast-lane restart still requires `stuck_threads() <= max_abandoned_threads` (`runtime.rs:1200`).
  - The counters cannot practically overflow: at one per 10 min, `fast_lane_restarts += 1` would need about 80 000 years.
- **Low (lane list grows with each hang that returns):**
  - **Where:** `crates/perfy-collect/src/runtime.rs:928-942` (`returned`).
  - **Problem:** each revival pushes a new `LaneRun` onto `self.lanes`. The old entry, with its handle taken and no members left, is never removed. Before BC-682 this stopped after `max_provider_restarts` (5) per provider; now it does not.
  - **Scenario:** a provider that hangs past the watchdog limit and then returns, again and again, is revived every 10 min. Each cycle abandons a thread that later exits (so the stuck count stays under the limit) and adds one dead `LaneRun` (with an `Arc<LaneCtl>`). That is about 144 entries a day, more than 50 000 a year of uptime, and the loops over all lanes (for example `runtime.rs:1105`, 1128, 1162) slow down with it.
  - **Fix:** before the push, drop finished entries, e.g. `self.lanes.retain(|l| l.handle.is_some() || !l.members.is_empty())`, checking that no stored lane index refers to them (the fast-lane restart uses `self.lanes[r.lane]`). Alternatively, reuse the dead slot in place.
- **Sink:** a given-up sink is offered one frame per 10 min, `sink_panic_run` uses `saturating_add` (`runtime.rs:1293`), and the host still exits on `Cause::Sink`. No finding.

## 5. X3D and D4 service commits, 2026-10-13

Source: final report of review agent ab20073741e68fa79.

Review of 3b8b5bbf, 91d760d8 and cce3b949 (wt/n2-x3d) and e7da8525 (main). I only read the code: nothing was built, run or edited. The costs in item 4 are estimates from the code, not measurements.

**No Critical or High findings.** There are 3 Medium, 4 Low and a few Info findings.

#### Medium

**M1. Store titles make a listed game read as "not listed" (question 3, confirmed).**
- Where: `crates/perfy-win/src/gamestore.rs`, the `children_of` loop around `Ok(v) => { out.read += 1; ... }`, and `crates/perfy-agent/src/sources.rs`, `game_listing`.
- What happens: an entry without `MatchedExeFullPath` reads as `Ok(None)`. It is counted in `read` but adds nothing to `exes`, and is never counted in `skipped`. A list that reads completely with no matching name therefore gives `No`. Most entries have no path (measured), so a listed Store or Game Pass game reports `No`.
- Consequence: `GameListedSeconds::verdict` returns `No`, and GAME.cpu1t gives the action `GAME_BAR_STEP`, "Windows does not list it". That statement is false for these games.
- Fix:
  - Add `pathless: u32` to `Children`.
  - In `game_listing`, return `Unknown` (not `No`) when the image is not named and `pathless > 0`.
  - To keep a definite `No` for ordinary Win32 games, return `Unknown` only when the foreground process is packaged (package identity of its process, or an image under `\WindowsApps\`), and keep `No` otherwise. This rests on the assumption that the pathless entries are packaged titles, which is unverified.
  - In the rule, emit `GAME_BAR_STEP` only for a `No` that came from a list with no pathless entries; otherwise emit `GAME_BAR_CHECK`.
  - Add a gamestore test with a pathless subkey that expects `Unknown`.

**M2. The `game_listed` verdict is a majority over all GAME seconds of every game, and it describes the foreground window, not the game.**
- Where: `crates/perfy-collector/src/advice_cmd.rs` (wt/n2-x3d), `game_listed` (about line 312), and `workload_history.rs` line 86, `verdict`.
- Scenario 1: game A is misplaced and listed; game B is not listed and was played longer. The verdict is `No`, and the user is told to mark A in Game Bar.
- Scenario 2: during a GAME session the user works in a browser on a second monitor. Those seconds count as "not listed", because the browser is the foreground.
- Fix: count only the GAME seconds whose foreground is the session's main GAME process. The process rows carry `foreground` per tick (`ProcSecond.foreground`). Give the verdict per game, for the misplaced games only.

**M3. The X3D read of an Advice request is bounded in sessions, not in seconds (question 4).**
- Where: `advice_cmd.rs` (wt/n2-x3d), `x3d_placement`.
- What it reads: the `cpu.parked` series of every logical processor of the CCD without V-Cache (16 on the development PC's processor), for up to 200 GAME sessions in the 30-day window. Raw data is kept 30 days. For each session it also builds a `BTreeMap` of every tick.
- Estimated work per request (not measured):
  - 2 h of games a day: about 216k seconds × 16 ≈ 3.5 M points decoded and 3.5 M map operations, roughly 0.5 to 1.5 s.
  - 6 h a day: about 10 M points.
  - A game left running for days: up to 2.6 M seconds × 16 ≈ 41 M points. One session's map then holds about 2.6 M entries (about 100 MB), on top of a `values()` vector per series of about 40 to 80 MB.
- Effect of the existing limits:
  - The per-SID slot (`jobs_per_caller = 2`) limits concurrency, not the size of a job.
  - `query_timeout` (5 s) and `interrupt::check()` end the store reads. The `?` in `x3d_placement` stops it, and `.ok()` then yields `None`.
  - The in-memory map work for one session is not interruptible.
  - Practical result: for a heavy gamer, the Advice request can time out on every attempt, so the Advice page stops loading.
- Memory D4 (e7da8525) is smaller:
  - Over 7 days it reads 5 series × 604,800 points ≈ 3 M points, plus a `seconds_in` vector of about 15 MB.
  - Process rows are loaded one hour at a time, only for hours with a high-commit second or a day-peak candidate, so at most 168 hours.
  - The worst case is a machine whose commit stays at 90 % of the limit or more all week, which is exactly the machine D4 targets. At 16 rows per tick that is about 168 × 3600 × 16 ≈ 9.7 M rows, each with a cloned `image` `String`, which takes several seconds.
  - The cache keeps only the stress seconds, so its memory stays small.
  - `game_listed` reads one series over the same seconds, which is cheap.
- Fix:
  - For X3D, cap the total GAME seconds read, not only the session count (for example the most recent 20 h).
  - Read in 1-hour slices, using a fixed 3600-slot `u8` count array instead of the `BTreeMap`, and call `perfy_store::interrupt::check()` between slices.
  - For D4, cap the number of process-row hours loaded (for example 48, then report "not checked"), or read only the stress-tool instances.
  - Add a `slow_` overhead test on a synthetic 30-day store, asserting that Advice finishes well under `query_timeout`.

#### Low

**L1. The agent re-reads the whole list on every foreground change.**
- Where: `sources.rs`, `listed_now`, called when `changed`; foreground is polled every 1 s.
- Cost: frequent Alt+Tab means up to one full read per second, that is up to 4096 subkeys, about 8k registry calls, and an 8 KiB `vec!` per subkey. That is about 32 MiB of allocations per second at the bound.
- It runs in the same `Source` as idle and foreground, so a slow read delays them. AGENTS.md section 15 gives this as the reason BitLocker is a source of its own.
- Fix: cache the parsed `Children`. Re-read it on the 30 s tick, or when the `Children` key's last-write time (`RegQueryInfoKeyW`) changes. Reuse one value buffer.

**L2. Registry symbolic links are followed (question 1, "no follow outside HKCU").**
- Where: `gamestore.rs`, `open`, which calls `RegOpenKeyExW` with `ulOptions = 0`.
- Scenario: `Children`, or one of its subkeys, is a user-created `REG_LINK`. The read then follows it into another hive.
- There is no privilege gain, because the read runs as the same user with query-only access and only a 1-byte answer leaves the agent. The stated property still does not hold.
- Fix: pass `REG_OPTION_OPEN_LINK` (0x8) on both opens, so that a link opens as itself (no subkeys and no values) instead of being followed.

**L3. A read error in D4's process rows is cached as an empty hour.**
- Where: `advice_cmd.rs` (main), `StressSeconds::at`, `proc_seconds(...).unwrap_or_default()`.
- Scenario: a transient error, for example a busy or corrupt block, makes that hour's stress-tool seconds count as ordinary seconds. A stress run can then size the pagefile advice, which DEC-142 is meant to prevent.
- Fix: keep the error per hour (for example `Option<HashMap>`), and treat a high-commit second in an unreadable hour as unknown. Either exclude it from the peak candidates or say so in the inputs.

**L4. Index-based subkey enumeration while Game Bar edits the list.**
- Where: `gamestore.rs`, the `RegEnumKeyExW` loop.
- Scenario: a subkey is deleted during the walk, the indices shift, and one entry is missed. The list still looks complete, so the answer can be a false `No`.
- Fix: read the subkey count with `RegQueryInfoKeyW` before and after the walk, and return `Unknown` when it changed.

#### Info / no issue found

- **Unsafe FFI (question 1):**
  - The `RegOpenKeyExW`, `RegEnumKeyExW` and `RegQueryValueExW` calls pass correct pointers and lengths:
    - The name buffer has 257 units with an input length of 256, which fits 255 characters plus the NUL.
    - The value buffer is `max` bytes; on success it is truncated to `len.min(max)`.
  - Every block has a `SAFETY:` comment.
  - The `Key` `Drop` closes the handle on every path, including `?` and `continue`.
  - `exe_of` handles a missing NUL, odd byte counts, lone surrogates and non-`REG_SZ` types.
  - `ERROR_MORE_DATA` on a value gives "skipped", so the answer is `Unknown`.
  - The module has `deny(indexing_slicing, arithmetic_side_effects, unwrap_used)`.
- **Wire and hub (question 2):**
  - `GameListed` has a fixed size (u32, i64, an enum checked by `wire_enum`), and `from_bytes` refuses trailing bytes.
  - The hub keeps a listing only when it matches the current foreground's (PID, CreateTime). A new foreground clears it, and other listings are counted with `saturating_add`.
  - A flood is limited by the session's 64 KiB/s cap: about 4k messages per second, each O(1) under the hub mutex. The provider samples at 1 Hz.
  - A lying agent can change only its own session's `session.game_listed`, and that only affects the advice text. The agent has the same trust as the user, so this is not a boundary.
  - Protocol 2 is refused cleanly by `hello.check(PROTO_VERSION, ...)` in `ipc/agent_session.rs` line 100, with a logged reason. The agent resets its sent state on `connected()`, so the listing is sent again after a reconnection.
- **Unchecked arithmetic on external data (question 5):** none found in the new code.
  - The D4 counters `high += 1` and `stress_high += 1` are bounded by the length of a vector.
  - The float-to-`u64` casts saturate.
  - `seconds_in[i]` uses indices that come from `enumerate`.
  - The hour arithmetic saturates, and `private_bytes` uses `try_from` and `saturating_mul`.
  - X3D uses `saturating_add` and `min` before dividing.
  - The agent's `now + GAME_LIST_EVERY` is an `Instant` addition, not external data.
- **Minor:**
  - `game_listing` uses `to_lowercase`, while Windows compares names with an uppercase table. They can differ on rare non-ASCII names.
  - `x3d_placement` counts a second only when every logical-processor series ever seen has a flag. After SMT is turned off, no second counts, and the result is "not known" rather than wrong.
  - `x3d_placement(...).ok()` turns a real read error into "no data" without logging it.

Files: `%USERPROFILE%\git\Perfy\crates\perfy-win\src\gamestore.rs`, `%USERPROFILE%\git\Perfy\crates\perfy-agent\src\sources.rs`, `%USERPROFILE%\git\Perfy\crates\perfy-collector\src\agent_hub.rs`, `%USERPROFILE%\git\Perfy\crates\perfy-collector\src\advice_cmd.rs`, `%USERPROFILE%\git\Perfy\crates\perfy-analyze\src\advice\workload_history.rs`, `%USERPROFILE%\git\Perfy\crates\perfy-analyze\src\advice\workload_rules.rs`, `%USERPROFILE%\git\Perfy\crates\perfy-collector\src\ipc\mod.rs`

## 6. Pre-release commits, 2026-10-14

Source: final report of review agent a249edfe74bf16304.

I found no Critical or High issues. The FFI, handle, access-right and network-import checks all pass. One Medium availability issue remains: the new Advice reads are not bounded in time. Read-only review: nothing was built, run or edited, so the time and memory costs below are estimates from the code, not measurements.

Scope: X3D-REVIEW f3bd7c4e, fa0f6e8c, d9bd83f7, 5d03ae26, cb72065b, 91e9a959, 037ccf8c, 8e59a197; N3-CPU-DIAG a4dabf5e; H1-01 83bbf750; H1-02 20d77b03; H1-03 dd79029c; H1-04 971e8e2f and 9509ab19; H3-03 d984d5d8.

**Checks that pass (`crates/perfy-win/src/gamestore.rs`)**
- **FFI arguments match the windows-sys 0.61.2 signatures:**
  - `RegQueryInfoKeyW` gets 12 arguments, with the reserved pointer as `*const`.
  - `RegEnumKeyExW` gets 256 for a 257-unit buffer.
  - `RegQueryValueExW` length is clamped to the buffer.
  - Every unsafe block has a `// SAFETY:` comment, and `#![deny(indexing_slicing, arithmetic_side_effects, unwrap_used)]` holds.
- **Handles:** the `Key` drop calls `RegCloseKey` only after a successful open. The `OpenProcess` handle goes straight into an `OwnedHandle`, so it is closed on every return path and not kept.
- **Access rights:** `OpenProcess` asks for `PROCESS_QUERY_LIMITED_INFORMATION` only. Registry keys use `KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE` with `REG_OPTION_OPEN_LINK`.
- **Imports:** `Win32_Storage_Packaging_Appx` binds `GetPackageFullName` to kernel32.dll, so no network DLL is imported.
- **Data:** only a bool leaves `packaged()`, and only file names leave the gamestore read.

**Medium: the new Advice reads are not bounded in time**
- **Mechanism:** `proc_query::for_each_sealed` (`crates/perfy-store/src/proc_query.rs:71-102`) selects every process block starting in `[from - 24 h, to)` and decodes each whole block before filtering. So one 1-hour or 1-second `proc_seconds`/`read_procs` call decodes about 25 h of process blocks. The new code calls it many times inside one Advice request, under the same 5 s query time-out:
  - `workload_cmd.rs` `game_vram` / `proc_gpu_peak` (H1-02): 200 GAME sessions, up to 64 one-second reads each, so up to 12,800 reads that each decode a day of blocks. The same function loads three whole-session `values()` BTreeMaps per holder rank and a `candidates` Vec of every holder second. Neither is capped by session length (a 24 h session is about 86,400 × ranks entries). This is the BC-975 pattern that cb72065b fixed for X3D with a 20 h cap.
  - `workload_cmd.rs` `StressMinutes::contains` (H1-01): one hourly read per new hour while walking a day's minutes down past stress-tool minutes. It has no hour cap (D4 has `STRESS_HOURS_MAX = 48`), so the worst case is 24 h × 30 days = 720 reads.
  - `workload_cmd.rs` `cross_scan` (H1-04): up to `MAX_SCAN_HOURS = 168` hourly reads of process rows plus `timeline::stored`. That is a full week of rows, which the cb72065b message itself says "does not fit the query time-out".
  - `advice_cmd.rs` `foreground_is` (M2): about 20 hourly `read_procs`, each with the same 25 h decode.
- **Scenario:** a heavy gamer or a machine under constant memory pressure gets a time-out on every Advice request. Since H3-03, the window treats that time-out as "busy" and retries on its backoff, so each retry occupies a pool thread for about 5 s.
- **Interrupt handling (no worker hang):** the store's `check()` in the reader and `proc_query` fails fast after a time-out, even though `cross_scan`, `StressMinutes` and `game_vram` swallow errors (`unwrap_or_default`, `let Ok … else continue`). So jobs end; they just never finish in time.
- **Fix:**
  - Cap `game_vram` like X3D: the most recent N GAME seconds, read in hourly slices with `checkpoint()`.
  - Cap `StressMinutes` hours like D4 and report the unchecked count.
  - Lower `MAX_SCAN_HOURS`, or share one hour cache between `cross_scan`, `StressMinutes` and D4.
  - In `for_each_sealed`, skip blocks that end before `from`, or narrow the lower bound by block kind.
  - Call `checkpoint()` per hour in `cross_scan`.
  - Add a timed test on a store with process rows, like `the_x3d_read_of_a_heavy_gamer_is_capped_and_bounded_in_time`.

**Low: every service time-out is now treated as a busy service**
- **Where:** `crates/perfy/src/ui/source/mod.rs:322`, `ErrorReply::is_busy` in `crates/perfy-wire/src/ui.rs`.
- **Scenario:** the `From<ClientError>` mapping applies to all requests, not only the status refresh. A request that times out every time (the Advice case above) is retried forever and never shown as an error.
- **Text trigger:** `is_busy` cannot be set by attacker-controlled text. Only the collector writes `Unavailable`/`QuotaExceeded` details. The variable ones are `handlers::unavailable` (ViewError text) and `queued` (writer-link strings), and neither ends with "retry later". The contract is still a text-suffix match.
- **Fix:** surface "busy" after N consecutive service time-outs on the same request. Optionally replace the suffix with a structured flag the next time the protocol version changes.

**Low: Diagnostics holds the cache lock during the full scan**
- **Where:** `StoredTotals::get` in `crates/perfy-collector/src/ipc/handlers.rs`.
- **Scenario:** while the cache is expired, concurrent Diagnostics jobs from several connections each block a pool thread on the lock, which the interrupt cannot stop, until the scan ends (at most about 5 s, when it is interrupted). A failed scan caches nothing, so the next caller rescans.
- **Not a leak:** the cached values are two store-wide totals, the same for every caller, with no SID-dependent or security state. Staleness up to 10 minutes is harmless.
- **Fix (optional):** use `try_lock` and answer with the last value, or a "pending" value, while a scan runs.

**Info**
- **PID reuse:** `gamestore::packaged(pid)` looks the PID up twice (`process_image_name`, then `OpenProcess`), and `listed_now` does not compare `create_time`. A reused PID could give another process's packaged answer. It only changes the advice wording.
- **Change tiers (037ccf8c):** a setting-tier key that appears with no old value now ranks Minor. A security-relevant setting that first appears in a snapshot is then not flagged as a setting change. This is intended for the upgrade case.
- **Arithmetic and unwraps on stored data:** none unchecked. The new code uses `saturating_*`, `div_euclid` and checked conversions; `+= 1` counters are bounded by the slice and hour caps, and `Iterator::sum` stays small. The L3 display parses with fallbacks.

## 7. BOUND commits, 2026-10-14

Source: final report of review agent ac638920676c305ff.

I reviewed the nine BOUND commits (6f46139e..9181bec9) read-only: git show, plus reading the store code they depend on. I built and ran nothing. Result: no Critical, High or Medium findings. Five Low and three Info items follow.

**Block skipping (the main concern): correct**

Neither predicate can skip a block that holds rows inside the read range. This rests on store invariants I checked in the code:
- Every seal limit is aligned on a block boundary: `block_start(now)`, `block_start(last)` and `current` (writer.rs:446, 768, 783).
- Ticks below a group's sealed-until mark are refused (writer.rs:393), so blocks of a group never overlap and never share a start (`UNIQUE (sample_group, block_start)`).
- A group's period cannot change: `register_group` refuses a different `period_us` (catalogue.rs:106). So the span derived from `seal::block_span_us` is stable.
- Process blocks are never compacted. Only retention deletes them, by whole days.
- Sample compaction (compact.rs:255-262) replaces a completed day's 4 h blocks inside one transaction, with one block starting at the day's start. A 4 h block sealed after compaction holds ticks after everything in the day block.
- The open block is not stored in `raw_ticks` or `proc_block` (staged rows go to the `stage` table), so neither query touches it.

The two predicates:
- `for_each_sealed` (proc_query.rs:78-84): `block_start > from - span` and `< to`, with the span taken from the group's period, or one day when the `sample_group` row is missing. The block that ends exactly at `from` is correctly excluded by the strict `>`.
- `read_samples` (reader.rs:203): `NOT EXISTS (n.block_start > t.block_start AND n.block_start <= from)` is sound because all of `t`'s ticks fall before `n.block_start`, which is at or before `from`. This holds for 4 h blocks, compacted day blocks, a group with a single block, a read inside a gap, and the late 4 h block that follows a compacted day.

**Other checks: all clean**
- **Interrupt and errors:** `checkpoint()` and `optional()` return `Err` and propagate it with `?`. An interrupted read is never cached in `StressHours`. I found no panic paths; the casts are `as u64` on values that were checked finite (saturating), and `i64::try_from` is used.
- **`try_lock` (handlers.rs:96-125):** no deadlock. The `last` guard is a temporary, dropped before `try_lock`, and is never held while the store is scanned. The cached value is written whole, so a caller cannot see another caller's partial state. Poisoning is handled.
- **Busy counting in the window (session.rs):** non-time-out errors are delivered as before. The give-up path delivers the error with `attempts` set. `lose()` clears the counts and pushes the `Disconnected` error. No real error is lost.
- **Stored data:** no `unwrap` and no unchecked arithmetic on it. `stress_hours` maps a negative hour index through `try_from`, so it is skipped. `fill_slice` and `keep_top` use `get_mut`. Process image names stay sanitised (`holder()` calls `sanitize::text`).

**Findings**

1. **Low – test gaps on the skip predicates** (reader.rs:399, proc_query.rs:436).
   - The reader test's doc comment says "a read in a gap after the last block still reads that block", but nothing asserts it.
   - No test covers a compacted day block followed by a 4 h block of the same day, which is the case that depends on non-overlap.
   - The process test does not cover a read starting exactly on a block end, or a group without a `sample_group` row (the one-day fallback).
   - Scenario: a later change to compaction or sealing breaks non-overlap, and data silently disappears from reads with no test failing.
   - Fix: add those three asserts, and an oracle comparison (`reads_equal_the_oracle`) over a store that holds a compacted day block.

2. **Low – wall-clock asserts in the default tier** (workload_cmd_tests.rs:923 and 1072).
   - Both assert `took < 2 s` in a debug build. The commit measured 1.48 s alone, so the margin is small under the gate's full parallel load.
   - Scenario: the per-commit gate fails intermittently.
   - Fix: move them to the `slow_` tier, or widen the bound (for example to under 5 s, the real time-out) and keep 2 s as a printed measurement.

3. **Low – Diagnostics reports 0 during the first scan** (handlers.rs:111-113).
   - While the first scan runs, other requests get `(0, 0)`, which cannot be told apart from an empty store. The same happens on every request while a scan that keeps failing runs.
   - Fix: return `Option` or an "unknown" flag, and show "not read yet".

4. **Low – up to 144 block decodes per Advice evaluation** (advice_cmd.rs:295, `StressHours::get`).
   - Each cache miss reads a whole aligned 4 h block, and each reader has its own 48-hour bound (D4, H1-01, H1-04). On disjoint hours that is up to 3 × 48 decodes, each also building 4 h of `ProcSecond` rows in memory.
   - The interrupt check keeps it bounded, but a heavy machine can still hit the time-out, and the Advice reply then fails rather than coming back partial.
   - Fix: one shared bound of distinct 4 h blocks per evaluation, or an Inputs note when it is reached.

5. **Info – H1-02 holder check uses stored spans** (workload_cmd.rs:841).
   - `instances_at` matches an instance whose `[first_ts, last_ts]` covers the second, not a stored row in that second.
   - Spans are written at each stage, so only the seconds not yet staged are missed. The image check stays correct when a PID is reused, because the instance key is (pid, create_time).
   - Acceptable as is; the doc comment could state it.

6. **Info – lower bound at the start of the `i64` range** (proc_query.rs:79-81).
   - With `from` within one span of `i64::MIN`, the `saturating_sub` lower bound combined with the strict `>` excludes a block whose `block_start == i64::MIN`. Not reachable with real timestamps.

7. **Info – Busy notice text can flicker** (model.rs, `Event::Busy`).
   - A busy event with `attempts == 0` from another request kind replaces `repeated` with `None`, so the error text under the notice can come and go between kinds. Cosmetic.

8. **Info – limits of the new text check** (xtask/src/textcheck.rs, `lost_continuation`).
   - It only flags lines over 120 characters with 8 or more spaces, so a joined line that ends up shorter or less indented is missed.
   - The golden re-bless in 6f46139e also brought in H1-04 wording that had been missing from the goldens; the commit message states this.

## 8. ADVICE-BG commits, 2026-10-14

Source: final report of review agent a9657c883b5d0cdf4.

ADVICE-BG security review (a173c222, dafce9ab, 024ff367, e9c4c485). Read only: nothing was built or run. No Critical, High or Medium findings.

**Checked, no issue found**
- **Decode bounds:** `AdviceStatus` (tag 0x14) has no body. In the reply (0x91), `parts` is capped at `MAX_PARTS` = 32 when it is decoded, and each `Line` is at most `MAX_LINE` = 1024 bytes. The largest reply is therefore about 34 KiB (33 lines plus fixed fields). Unknown tags are still refused.
- **Who may send it, and what it shows:** it is accepted only after a `Hello` of exactly `PROTO_VERSION` from a UI or CLI client (session.rs:43, 235), the same callers as `Advice`, `Diagnostics` and `Health`. The content is fixed part names, durations, an outcome code, timestamps and an error text. That text is the same `Refusal` string `Advice` already returned (advice_wire.rs:373, a store error) or fixed texts such as "not finished within N s". Panic payloads are not included. Nothing new reaches a reader.
- **Protocol bump:** `PREVIOUS_PROTO_VERSION` is now 4 and `OLDEST_PROTO_VERSION` stays 2. The window sends `AdviceStatus` only through `request_since(5, …)` (pipe.rs:340), so an older service gets the "Unsupported" default and is never sent the tag. The window's previous-protocol fallback is unchanged (pipe.rs:154).
- **Memory and threads:** one control thread and at most one evaluation thread at a time. The kept state is one `Arc<AdviceReply>` and one `EvaluationLine`. The worker holds the server context weakly (no reference cycle). A panic is caught inside the thread, and a thread that dies anyway shows up as `Disconnected` and is handled. If the thread cannot be spawned, a failure is recorded.
- **Shared result:** it is replaced as a whole `Arc` under the worker lock and cloned outside the lock. Its `at` is the time of the job it was computed from, so it cannot be torn or mixed with another snapshot.
- **`SetThreadPriority` (perfy-win/src/sched.rs:58-63):** it is applied to the `GetCurrentThread` pseudo-handle with a documented constant. The return value is checked and the failure goes through `Error::last`. The SAFETY comments are accurate, and the priority only affects the worker's own thread.
- **unwrap and arithmetic:** none on external data. `us()` uses `try_from(...).unwrap_or(MAX)` and the counter uses `saturating_add`. `Instant + Duration` is computed only from the fixed `Schedule` constants.

**Low**
1. **A trigger during a run skips the minimum gap.** advice_bg.rs:237-246 (`bring_forward`) with 418-427 (`control_loop`).
   - Scenario: while an evaluation runs, `due` is `None` and `last_end` is the end of the *previous* evaluation. An inventory or settings change (`Trigger::changed` has no "running" check) then sets `due` to `max(now + settle, old_last_end + 60 s)`, which is usually already past when the run ends. `control_loop` keeps that earlier `due` over the 10-minute one, so a second evaluation of up to 60 s starts immediately, with no 60 s gap.
   - Bound: a pipe client cannot cause this. `no_result` checks `running` first, and inventory or config changes need system or admin access. Triggers merge into a single `due`, so it costs at most one extra evaluation per run. It still breaks the documented "at most once a minute".
   - Fix: at the end of a run, apply the gap again (`due = max(due, now + min_gap)` for brought-forward reasons), or measure the gap from the start of the running evaluation.
2. **Requests with a time corrupt the AdviceStatus state.** advice_bg.rs:125-147 (`evaluate_timed`) shares `ctx.advice` with the worker.
   - Scenario: a client sends `Advice{at: Some(..)}` on the query pool while the worker is running. `finished()` sets `running = false` and replaces `last` with that client's evaluation. AdviceStatus and the health card then say nothing runs and show the client's times and error rather than the worker's.
   - Impact: no data leak (same callers), but any connected client can spoof the diagnostic state.
   - Fix: keep a separate record (or a flag) for evaluations with a time, and count `running` instead of using a bool.

**Info**
3. **The deadline only interrupts store reads.** advice_bg.rs:478-490.
   - Past 60 s, the interrupt is repeated, but the control thread waits for the evaluation thread with no limit (`recv_timeout` loop, then `join`). A part that runs long without reading the store is not cut off. Until it ends, the worker evaluates nothing more, and `stop_within` returns 1 (the thread is left to end on its own, as documented).
   - Bound: reads are bounded (BOUND), and the measured total on the 14-day store is 8.7 s.
   - Fix: none needed. Optionally, once the deadline has passed by a grace period, stop waiting, leave the thread detached, and log it, so the worker keeps scheduling.
4. **Status and result can briefly disagree.** advice_bg.rs:526-538: `computed_at` (`Evaluations` lock) is updated before `result` (worker lock). For a moment, AdviceStatus can show a newer `computed_at` than the result `Advice` serves. Cosmetic.
5. **Advice now costs a clone instead of a pool job.** session.rs:375-385: each `Advice` without a time is answered by cloning the last `AdviceReply` (bounded) on the connection thread. Spamming is limited by the existing per-connection quotas, and it is cheaper than before.

No critical or high finding blocks running this as a service. The two Low findings can be fixed separately.

## 9. R24, AI backend (track aibackend), 2026-10-10

Source: final report of the R24 review agent's report file.

### R24 Security diff review: track aibackend (AI.1-AI.5)

Verdict: the collector may run as the service NT SERVICE\Perfy with this diff as it is. No finding is a security
defect. The PDH instance-name parser is bounded and has no reachable panic. One advice-correctness finding
(R24-F03, Medium) and two Low findings should be fixed before AI advice is relied on or V5 is closed. None of
them blocks running the code as a service.

As of: 2026-10-10

#### Scope and method

- Range: `git diff 42419d2..wt/aibackend` (6 commits: 4f25f12, 0d0525d, 4d73dd1, 76bee1b, 742b0de, b9e8206).
- Service code read: `crates/perfy-collect/src/providers/gpu.rs`, `crates/perfy-model/src/metrics.rs`,
  `crates/perfy-analyze/src/{ai,pipeline,mapper,signals,synth,explain,label,lib,record}.rs`,
  `crates/perfy-analyze/src/advice/{value,workload_rules}.rs`, `crates/perfy-collector/src/workload_cmd.rs`.
  Surrounding code read only where a finding needed it: `perfy-win/src/pdh.rs` (`read_array`, `fetch_array`,
  `MAX_ARRAY_BYTES`, `MAX_NAME_UNITS`), `perfy-store/src/label_rollup.rs`, `perfy-collector/src/ipc/timeline_wire.rs`,
  `perfy-collector/src/timeline.rs`, `perfy-model/src/units.rs` (`quantize`), `perfy-collect/src/providers/process.rs`
  (`select_top`), root `Cargo.toml` (release profile).
- Read-only probes on this machine, 2026-10-10: PDH instance counts with `Get-Counter` (count and longest name only);
  the Perflib V2 provider registration of the GPU counter sets (filtered to that provider).
- No edits, builds or test runs.

#### Findings

##### R24-F03 AI placement in the advice takes the largest GPU memory holder without checking that it is the AI process (Medium)

- Status: open
- Location: `crates/perfy-collector/src/workload_cmd.rs:344-392` (`ai_placement`) at wt/aibackend; consumed in
  `crates/perfy-analyze/src/advice/workload_rules.rs:1549` (AI.vram purchase class) and `:1663` (AI.bandwidth
  ceiling), and in `placement_ceiling` (AI.membw ceiling).
- Finding: `ai_placement` reads `gpu.proc.first.local` and `.non_local` of every discrete GPU (every GPU when the
  inventory names none) over the AI sessions and takes the highest local + non-local sum as `peak_bytes`. It never
  compares `gpu.proc.first.pid` with the AI workload's members. The offload medians are restricted to seconds tagged
  `offload`, but the peak is not.
- Evidence: code reading. The loop at lines 357-385 reads only `local`, `non_local` and `label.tags`; `gpu.proc.*.pid`
  is not read anywhere in `workload_cmd.rs`.
- Impact: when another program holds more GPU memory than the model during an AI session (a game or browser on the
  same GPU, or any program on a second discrete GPU), its memory becomes the "peak of the AI process". AI.vram then
  recommends a VRAM class sized from that program, and AI.bandwidth prints a token ceiling for it. The adapter-level
  fallback `ai_vram_peak` is suppressed whenever `ai_placement` is `Some`, so the wrong value replaces the old one.
  Wrong advice, no security impact.
- Fix: count a tick only when `gpu.proc.first.pid` (or `.second.pid`) is a PID of the AI workload's members in that
  second (the process rows of the tick, joined as the mapper does), and keep the adapter-level `ai_vram_peak` as the
  fallback when no tick qualifies. Restrict to the adapter on which the AI process holds memory.
- Regression test: a `workload_cmd_tests` fixture with an AI session in which a non-member PID is first on the GPU
  for part of the session; the peak must be the member's.

##### R24-F01 Per-tick cost of the two new PDH arrays is not measured against DEC-81 (Low)

- Status: open
- Location: `crates/perfy-collect/src/providers/gpu.rs:605-608` (two wildcard counters added to the GPU query),
  `:706` (`write_processes`), hw test `hw_amd_gpu_reports_vram_temperature_and_fits_the_budget`.
- Finding: `\GPU Process Memory(*)\Local Usage` and `\Non Local Usage` are collected every second with the rest of
  the GPU query. The commit message (0d0525d) reports the hw test passing, but that test asserts a mean wall time
  below 20 ms per sample over 5 samples, which is above the whole collector's DEC-81 mean budget (15 ms/s; 10.84 ms/s
  idle and 12.38 ms/s under load were measured before this change). No before/after figure for the GPU provider is
  recorded.
- Evidence: measured 2026-10-10 with `Get-Counter` (instance count only): 40 `GPU Process Memory` instances, longest
  name 43 characters; 389 `GPU Engine` instances. Inferred: the new arrays add about 80 parsed items per second against
  389 engine items, so the parsing cost is small; the kernel collection cost of the counter set was not measured.
  `Get-Counter` timing is dominated by its 1 s sample interval and was not used as a measurement.
- Impact: none on security. The V5 budget could be exceeded unnoticed on a machine with many GPU-using processes.
- Fix: measure `GpuPdh::sample` CPU time with and without the two counters (release build, same method as the other
  hw budget tests, or the V5 collector ms/s over 600 s), and record the delta in `docs/dev/overhead.md`.

##### R24-F02 The PID join needs the GPU memory holder among the stored top-8 process rows (Low)

- Status: open
- Location: `crates/perfy-analyze/src/mapper.rs:1409-1424` (`Mapped::with` join),
  `crates/perfy-collect/src/providers/process.rs:159` (`select_top`, `TOP_N` = 8 per CPU time, private bytes, I/O
  bytes and GPU engine use), `crates/perfy-analyze/src/ai.rs:232-261` (choice of P and state reset).
- Finding: a `gpu.proc.*` PID gives memory to a process only if that PID has a row in the second. The row selection
  has no GPU-memory criterion. An inference runtime between replies uses no CPU, no I/O and no GPU engine, and
  `select_top` then keeps it only by private bytes. When it has no row, `AiState::evaluate` falls back to the member
  with the most CPU, which changes P and resets the state (`first_seen`, `shared_baseline`, `kv_reference`). When the
  runtime returns, the non-local baseline is learned again from the current value, so a model that is already partly
  in system memory gets `shared` near 0 and the `offload` rule by non-local growth does not fire.
- Evidence: code reading (inferred). Whether a loaded model's runtime keeps a top-8 private-bytes row on this machine
  is *(unverified)*.
- Impact: missed `offload`, `kv_growth` and `cpu_split` tags (missed advice, not wrong advice). No security impact.
- Fix: either keep the state when the previous P is only absent from the rows (do not replace P by a CPU fallback
  while the previous P had GPU memory in the last seconds), or add the PIDs of the `gpu.proc.*` series to the kept
  rows in the collector (the process provider and the GPU provider would then need to share the PIDs of the tick).
  The first option stays inside `perfy-analyze`.
- Regression test: an `ai_inference` fixture where the AI process drops out of the rows for 2 s between replies
  after an offload; the `offload` tag must hold again when it returns.

##### R24-F04 A half-added counter pair stays in the query (Info)

- Status: open
- Location: `crates/perfy-collect/src/providers/gpu.rs:605-608`.
- Finding: both `add_english` calls are evaluated before `zip`. If one succeeds and the other fails, the successful
  counter stays in the query, is collected every second and is never read.
- Impact: a small wasted collection cost in an unlikely configuration. No security impact.
- Fix: add the non-local counter only when the local one was added, or accept.

##### R24-F05 Instance-name parser: bounds verified, no reachable panic (Info)

- Status: no action
- Location: `crates/perfy-collect/src/providers/gpu.rs:322-392`.
- Evidence (code reading):
  - The PDH array is bounded before parsing: `fetch_array` refuses more than `MAX_ARRAY_BYTES` (16 MiB) and names
    are read with at most `MAX_NAME_UNITS` (1024) UTF-16 units (`perfy-win/src/pdh.rs:60-62, 103, 322`).
  - The 128-byte cap is checked before `parse_process_memory_instance`. Parsing is three `split_once` calls and is
    linear in the name. `parse_dec_u32` accepts digits only and `str::parse::<u32>` rejects overflow;
    `parse_hex_u32` accepts at most 8 hex digits; the LUID shift is on `u64`.
  - PID 0, physical index other than 0, non-valid status, NaN, infinite and negative values are skipped before
    insertion.
  - The map holds at most 8192 (LUID, PID) pairs; the per-adapter sort is O(n log n) with `total_cmp` on finite
    values; `truncate(2)`. No indexing, `unwrap` or unchecked arithmetic. The release profile has
    `overflow-checks = true` (`Cargo.toml:28-30`), and the new code adds no unchecked integer arithmetic on data
    (`saturating_*` in `write_processes`, `describe`, `ai.rs`, `synth.rs`; float-to-integer casts saturate).
  - The names are formatted by the kernel provider from the PID; an unprivileged process can choose which PIDs
    appear (by allocating GPU memory) and the byte values, not the text. Reaching the 8192 cap needs that many
    processes holding GPU memory; the pairs beyond it are ignored (the top two can then be missed, no failure).

##### R24-F06 The GPU counter sets come from a kernel-mode provider; no DLL is loaded into the service (Info)

- Status: no action
- Evidence: probed read-only on 2026-10-10: `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Perflib\_V2Providers\
  {<session-id>}`, ProviderName `GPU Performance Counters`, ProviderType 1 (kernel mode),
  ApplicationIdentity `%SystemRoot%\system32\drivers\dxgmms2.sys`, five counter sets. `GPU Process Memory` is served
  by the same provider as the `GPU Engine` and `GPU Adapter Memory` sets the service already reads, so the change
  adds no provider DLL to the collector's address space.

##### R24-F07 PID join and PID reuse (Info)

- Status: no action
- Location: `crates/perfy-analyze/src/mapper.rs:1409-1424`.
- Finding: the join is by PID, resolved to the row with the newest CreateTime among the same second's rows, which
  is the `frame.pid` rule. Misattribution needs the holder to exit and its PID to be reused within one tick:
  Windows does not reuse a PID while the process object exists, and the process's GPU allocations are released at
  its teardown, so the kernel no longer reports them under that PID. A PID without a row gives nothing (fails
  closed). `gpu_memory` in the mapper accepts only PIDs in [1, u32::MAX] and non-negative byte values.

##### R24-F08 Tag codes 31-37 (Info)

- Status: no action
- Evidence: `Tags` is a `u64` with `1 << (tag as u8)` on `u64` operands and `from_bits` keeps only known codes
  (`label.rs:240-290`); the rollup counts bits 0-63 and its decoder rejects a bit >= 64
  (`label_rollup.rs:251, 397-403`); `label.tags` is stored with resolution 1 and `MAX_QUANTUM` 2^62, exact in `f64`
  up to 2^53; timeline and workload code look tags up by code in `Tag::all()`. Tests
  `every_tag_survives_the_stored_label_tags_series`, `tag_codes_above_thirty_round_trip` and
  `unknown_stored_tag_bits_are_dropped` cover the path.

##### R24-F09 Ceiling arithmetic (Info)

- Status: no action
- Evidence: `token_ceiling` (`advice/value.rs`) requires a finite bandwidth > 0 for each part with bytes and a
  positive total time, so no division by zero and no NaN reaches the text. The inputs are `u32` (MT/s from the
  inventory, GB/s from a GPU fact), so the bandwidths are finite and non-negative; `expo` is the constant 1.25 or 1.0.
  `share_left` divides only when `left > 0`; `full_count` is a saturating float-to-integer cast with a floor of 1.
  Implausible inventory or fact values give an implausible ceiling text, not a panic; there is no plausibility bound.

##### R24-F10 Privacy and logging (Info)

- Status: no action
- Evidence: only PIDs and byte counts are stored (`gpu.proc.*`, as `frame.pid`); the provider reads no image name,
  path or command line. Image names in the AI Explain lines and `vram_holders` come from the existing process rows
  (image names are kept by decision, report-style.md §7). The diff adds no log line in service code; the only
  `eprintln!` calls are in the hw test.

#### Actions

1. Fix R24-F03 (filter `ai_placement` by the AI members' PIDs and the AI adapter) with its regression test.
2. Measure the GPU provider's per-tick CPU cost with and without the two counters and record it (R24-F01).
3. Keep P across a second where it has no row, or keep the GPU memory holders in the rows (R24-F02).
4. Optional: add the non-local counter only after the local one (R24-F04).
