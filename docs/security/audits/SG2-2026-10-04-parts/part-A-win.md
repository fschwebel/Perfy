# SG2 part A: perfy-win wrappers and unsafe review

The `perfy-win` wrappers used by the service, the custom-action DLL and the IPC hold their Win32 contracts: every
new unsafe construct was checked against its SAFETY argument, and none is unsound. These are 130 blamed lines in
`perfy-win` (blocks, 2 `unsafe impl`, the `unsafe fn` declarations and one fn-pointer type), including 14 blocks in the
`msi.rs` test fixture, plus the 11 `#[unsafe(no_mangle)]` exports of `perfy_setup`. One Minor finding: a standard user can make the data-folder quarantine fail,
and with it the install (A-F01). Three Info findings. G-06 and SG2-10 pass; SG2-03, SG2-35 and SG2-36 pass or partly
pass on the `perfy-win` side, and their MSI-T parts are left to M3b.7.

As of: 2026-10-04, repository `main` at `2bbe1f1`. Reviewer: read-only agent A. Status: complete.

## 1. Scope and method

- **Files reviewed in full** at `2bbe1f1`: `crates/perfy-win/src/` `fsobj.rs`, `outfile.rs`, `eventlog.rs`,
  `msi.rs`, `account.rs`, `groups.rs`, `svcsetup.rs`, `regsetup.rs`, `service.rs`, `selfproc.rs`, `reg.rs`,
  `display.rs`, `secdesc.rs` (parser and policy). Read in part: the changed parts of `scm.rs`, `sched.rs`, `pci.rs`,
  `power.rs`, `nt.rs`, `d3dkmt.rs` and `vendor.rs`; the security paths of `pipe.rs`, `token.rs` and `sddl.rs`
  (`client_token`, `revert_or_abort`, `LocalSid`, `attributes`). Callers were read where they set the meaning of a
  wrapper: `crates/perfy-broker/src/setup/{lib.rs,tree.rs,jobs.rs}`.
- **`memory.rs`** has not changed since `9ac5b6d` (`git diff --stat 9ac5b6d..HEAD -- crates/perfy-win/src` does not
  list it). The M3a.11 `K32GetProcessMemoryInfo` call is in `sched.rs:54-79` (`process_memory`, commit `c4e9b1d`).
  `pipe.rs`, `token.rs`, `sddl.rs` and `privilege.rs` have not changed since the SG1 sign-off (same command).
- **Earlier unsafe reviews and their ranges** (commit index = `git rev-list --count <commit>`):
  - SG1 audit: `d219a67..93268d4` (43-127).
  - SG1 addendum: `4d02f13..8f5e0ca` (128-188). It covers M3a.2 `pipe`, `token`, `sddl` and `sched` (`f66fa3a`),
    `clock`, `suspend`, `devnotify`, `outfile::create_new`, `privilege`, `helper`, `comsec` and `scm` (`31c9817`).
  - SG1 sign-off: `b33e6e8..9ac5b6d` (199-221), plus the fixes `f432aac`..`bd1740c` (223-227). The orchestrator
    reviewed the `svcreg.rs` blocks of the fix `65da2e4`.
  - M0b.5b review: `7a6cdab..3780940` (304-310): `oscheck.rs`, `dll.rs`, `rmsdk.rs`, `rm_probe.rs`.
- **New for SG2**: every unsafe change in the commits after `9ac5b6d` that fall outside those ranges:
  - `c4e9b1d` (M3a.11);
  - `8b81f96`, `579afe8`, `4b8f51f` (M2b.9-M2b.12);
  - `99d379f`, `c921436`, `e1870f9`, `f31271f`, `79485e8`, `81babea` (M3b.1-M3b.9);
  - `6b14bdb`, `245db81`, `1da6e48` (M2b.21-M2b.24);
  - `1c53db9`, `6da3ed3` (M3b.12-M3b.13).
- **Commands** (read-only):
  - `git log --reverse --format='%h %s' 4d02f13..HEAD -G unsafe -- crates xtask`, and the same for
    `-- crates/perfy-win`;
  - `git diff 9ac5b6d..HEAD -- crates/perfy-win/src/<file>` for the changed files;
  - `git diff --stat 9ac5b6d..HEAD -- crates/perfy-win/src`;
  - for every line of `crates/**/*.rs` that contains `unsafe`: `git blame -L n,n --porcelain HEAD`, then
    `git rev-list --count <commit>`. The 429 lines are listed in `a-unsafe-blame.txt` in this folder;
  - Grep for `CreateMutex|CreateEvent|CreateSemaphore|CreateFileMapping|CreateWaitableTimer|OpenMutex|OpenEvent|
    CreateJobObject|CreateMailslot|CreateNamedPipe|CreatePrivateNamespace|NtCreate|StartTrace|...` in
    `crates/**/*.{rs,cpp,h}`, and for `Global\\|Local\\|Session\\|BaseNamedObjects`;
  - Grep for `forbid(unsafe_code)` in every crate root, `[lints]` in every `Cargo.toml`, and the workspace lints
    (`Cargo.toml:16-23`).
- **Test results**: from the gate log `check.log` in this folder (written by the orchestrator, 2026-10-04T11:34Z).
  It reports "all 13 steps passed", clippy ok, and "1527 tests run: 1527 passed, 44 skipped". Every test of
  `fsobj`, `outfile`, `eventlog`, `msi`, `account`, `groups`, `regsetup`, `svcsetup` and `service` shows PASS.
- **One scratch experiment** (only in this folder, removed afterwards): a folder rename is refused while a file
  inside it is open, even with full sharing (section 4, A-F01).
- **Not done**: no cargo build or test run by this reviewer; nothing elevated; nothing installed.

## 2. Checklist items

| Item | Result | Evidence |
|---|---|---|
| G-06 unsafe only in `perfy-win`, `perfy-gpu-amd`, `perfy-broker` (+ custom-action crate); every block has `// SAFETY:`; changes since the previous gate listed | pass (one Info: A-F04) | Blame list: outside `perfy-win`, code `unsafe` appears only in `perfy-broker` (`rmsdk.rs`, `rm_probe.rs:1089`, and `setup/lib.rs:76-77` `#[allow(unsafe_code)] #[unsafe(no_mangle)]` under `#![deny(unsafe_code)]` at `setup/lib.rs:23`). Every other match is a comment, a `forbid` line or a metric name (`disk.unsafe_shutdowns`). Workspace lints: `undocumented_unsafe_blocks = "deny"`, `multiple_unsafe_ops_per_block = "deny"`, `unsafe_op_in_unsafe_fn = "deny"` (`Cargo.toml:16-22`). All 16 packages have `[lints] workspace = true`. The gate's clippy step passed (`check.log:4`). Every lib/main root outside the three allowed packages has `#![forbid(unsafe_code)]`, and so does `msi_lint/main.rs:16`. Unsafe inventory: section 3 |
| SG2-10 no named kernel object other than the pipes (and the agent mutex) | pass (code side) | The only kernel objects created are the unnamed event `pipe.rs:138` (`CreateEventW(null, 1, 0, null)`), the unnamed job `helper.rs:124` (`CreateJobObjectW(null, null)`) and the pipes (`pipe.rs:261`). There is no mutex, semaphore, file mapping or waitable timer, and no `Global\`/`Local\` string in `crates/` (Grep, 0 matches). The agent's mutex does not exist yet (the agent is a stub). The MSI side (URI scheme, file association, COM) belongs to the table lint, part C |
| SG2-03 (perfy-win side) identification level, checked `ImpersonateNamedPipeClient` + `OpenThreadToken` + `RevertToSelf`, session id, server PID | pass | Clients open with `SECURITY_SQOS_PRESENT \| SECURITY_IDENTIFICATION` (`pipe.rs:347`). `client_token` (`pipe.rs:509-531`) impersonates, opens the thread token with `TOKEN_QUERY` and OpenAsSelf, then calls `revert_or_abort()` on both paths after a successful impersonation. `revert_or_abort` aborts the process if `RevertToSelf` fails (`token.rs:282-288`). `GetNamedPipeClientSessionId` (`pipe.rs:487`) and `GetNamedPipeServerProcessId` (`pipe.rs:465`) are available. `PIPE_REJECT_REMOTE_CLIENTS` and `FILE_FLAG_FIRST_PIPE_INSTANCE` are set (`pipe.rs:250-253`). `scm::service_process_id` (`scm.rs:290-320`, SERVICE_QUERY_STATUS only) gives the service PID that clients compare. Listener behaviour (always one listening instance) is in `perfy-ipc`, part B |
| SG2-35 (perfy-win side) handles with `FILE_FLAG_OPEN_REPARSE_POINT` and a final-path check; quarantine never follows links | partial | `open_dir`, `open_file` and `inspect` open with `FILE_FLAG_OPEN_REPARSE_POINT \| FILE_FLAG_BACKUP_SEMANTICS` (`fsobj.rs:126,228`; `vendor.rs:339`). `open_dir` and `open_file` check the final path themselves (`fsobj.rs:111,150`). `inspect` returns the final path for the caller to compare (`tree.rs:155,222`). `rename_no_follow` renames the object itself through a `DELETE` handle (`fsobj.rs:264-312`; test `rename_moves_a_junction_and_not_its_target`). `create_file` uses `CREATE_NEW \| FILE_FLAG_OPEN_REPARSE_POINT` (`fsobj.rs:176-186`). Gaps against the item's wording: `create_dir` is by path (`CreateDirectoryW`, `fsobj.rs:163`), with no handle and no final-path check of its own; `rename_no_follow` does not check the final path of `from`; the rollback and purge deletions use `std::fs::remove_file` and `remove_dir_all` by path (`tree.rs:351,353,390`). Std's `remove_dir_all` does not follow reparse points. Each operation is followed or preceded by `classify`, which compares final paths, owner and exact DACL (`tree.rs:148-244`). The quarantine can be blocked by a standard user (A-F01). MSI-T10 to T13: deferred to M3b.7 |
| SG2-36 group membership by SID; restart after a change on a running service | pass (code side); MSI-T1/T12 deferred to M3b.7 | Members are passed as a SID in `LOCALGROUP_MEMBERS_INFO_0` (`groups.rs:62-75`). The group name comes from `LookupAccountSidW` of the well-known SID, and only an alias other than `S-1-5-32-544` is accepted (`groups.rs:42-54`). `LocalSid::parse` refuses SDDL aliases (`token.rs:63-70`). Membership is read back by SID (`groups.rs:101-177`; `jobs.rs:369-373`). `frametiming_on` and `frametiming_off` call `restart_if_running` after a change (`jobs.rs:283-331`), which stops and starts a RUNNING service with bounded waits (`svcsetup.rs:387-413`). Only the RUNNING state triggers a restart (A-F03, Info) |

## 3. Unsafe inventory (perfy-win and others, since `4d02f13`)

### 3.1 Already reviewed (not re-audited here)

Lines that mention `unsafe`, grouped by the commit that last changed them (blame at `2bbe1f1`):

| Commits (index) | Files | Reviewed by |
|---|---|---|
| `f3e581f` (145), `874b6c6` (150), `9fded17` (152), `3b5c573` (161) | `clock.rs` (3), `suspend.rs` (4), `devnotify.rs` (4), `pdh.rs` (2) | SG1 addendum (§1, agent review of `clock`, `suspend`, `devnotify`, `pdh`) |
| `f66fa3a` (165) | `pipe.rs` (24), `token.rs` (12), `sddl.rs` (4), `sched.rs` (4) | SG1 addendum (SG1A-F10, -F11 fixed in `be32f45`) |
| `e7c11d9` (176), `e250441` (178), `7c899bc` (180), `31c9817` (182) | `outfile.rs` `create_new`/`final_path`/`delete_on_close` (3), `vendor.rs` (9), `privilege.rs` (6), `comsec.rs` (6), `helper.rs` (14), `scm.rs` (12) | SG1 addendum |
| `382d1dd` (201), `d1cbee2` (202), `67dc8b2` (204), `be32f45` (214) | `d3dkmt.rs` (1), `net.rs` (9), `wlan.rs` (9), `dll.rs` (1), `pipe.rs` (3) | SG1 sign-off §4 |
| `65da2e4` (225) | `svcreg.rs` (4) | SG1 sign-off §11 (orchestrator) |
| `fc67c8a` (306), `311dfba` (307) | `perfy-broker/src/rmsdk.rs` (10), `rm_probe.rs` (1), `dll.rs` (2), `oscheck.rs` (16) | M0b.5b review |

`service.rs` still contains 4 lines from `7c899bc` (the dispatcher and handler registration). The file was
restructured in `99d379f`, so it is re-reviewed in full in 3.2.

### 3.2 New for SG2

Verdict "holds" means that the SAFETY argument matches the Win32 contract for these points: buffer length unit
(bytes or WCHARs), NUL termination, pointer lifetime, handle ownership and close, free function, alignment, retry
loop, size truncation.

| File:line | API | Verdict |
|---|---|---|
| `fsobj.rs:163` | `CreateDirectoryW` with the SA of `sd` | holds. `wide` is NUL-terminated, and `sa` points into `sd`, which is borrowed for the call. The path is not checked here (see SG2-35) |
| `fsobj.rs:176-191` | `CreateFileW(GENERIC_WRITE, share 0, CREATE_NEW, FILE_FLAG_OPEN_REPARSE_POINT)`, `OwnedHandle::from_raw_handle` | holds. Both failure values (`INVALID_HANDLE_VALUE`, null) are checked, and the handle is owned once by `File` |
| `fsobj.rs:292-312` | `FILE_RENAME_INFO` built in an `AlignedBuf`, `copy_nonoverlapping`, `SetFileInformationByHandle(FileRenameInfo)` | holds. The buffer is 8-byte aligned and its size is max(24, `offset_of!(FileName)` + name bytes + 2). `FileNameLength` is in bytes (`u32::try_from` checked). `Flags` = 0, so the rename does not replace an existing target. The handle has `DELETE` |
| `outfile.rs:209` | `GetFileInformationByHandle` (`open_append`) | holds. The link count and reparse attribute are checked on the open handle, and the final path is checked after them (`outfile.rs:213-219`). See A-F02 |
| `outfile.rs:227` | `GetFileAttributesW` (`is_reparse_point`) | holds. NUL-terminated. The result only informs the caller and is not a security decision |
| `eventlog.rs:95,97` | `unsafe impl Send/Sync for EventSource` | holds. `ReportEventW` and `DeregisterEventSource` may be called from any thread, and `Drop` has exclusive access |
| `eventlog.rs:110` | `RegisterEventSourceW(null, name)` | holds. It is called only after `check_registration` accepted the HKLM `EventMessageFile` (`eventlog.rs:105-107`), and null is checked |
| `eventlog.rs:124` | `ReportEventW` with 1 string | holds. The string is NUL-terminated and capped at 8192 units. No SID and no raw data |
| `eventlog.rs:147` | `DeregisterEventSource` | holds. It is called once, in `Drop` |
| `msi.rs:51` | `MsiCloseHandle` | holds. A non-zero handle is closed once. The engine's session handle is never wrapped (`Session` has no `Drop`) |
| `msi.rs:142` | `MsiGetPropertyW` through `read_string` | holds. The buffer has `units + 1` WCHARs and the in-length counts the NUL. On `ERROR_MORE_DATA` the returned count excludes the NUL, and the buffer grows to count + 1, capped at `max_units` (1024 for CustomActionData, `setup/lib.rs:49`) |
| `msi.rs:154` | `MsiGetMode` | holds. The handle is an integer, and an invalid one returns FALSE (test `os_a_foreign_handle_reads_nothing`) |
| `msi.rs:162-174` | `MsiCreateRecord(1)`, `MsiRecordSetStringW` ×2, `MsiProcessMessage(INFO)` | holds. The record is owned by `Handle`. The template is `[1]`, and the text is passed through `log_safe`, which replaces `[]{}` and control characters (test `log_text_cannot_reach_the_record_formatter`) |
| `msi.rs:237-264` | `MsiRecordGetFieldCount`, `MsiRecordGetStringW`, `MsiRecordIsNull`, `MsiRecordGetInteger`, `MsiRecordReadStream` | holds. The string protocol is as above. The stream is read in 64 KiB chunks with the in/out byte count, and the total is capped at 32 MiB |
| `msi.rs:287-328` | `MsiViewFetch`, `MsiViewGetColumnInfo`, `MsiOpenDatabaseW(MSIDBOPEN_READONLY)`, `MsiDatabaseOpenViewW`, `MsiViewExecute` | holds. Every out-handle is owned. The persist argument is the read-only constant, and the test checks that the file bytes are unchanged. SQL takes only names that pass `is_identifier` |
| `msi.rs:390-402` | `MsiGetSummaryInformationW(update count 0)`, `MsiSummaryInfoGetPropertyW` | holds. The update count 0 makes the summary read-only, and the string protocol is as above |
| `msi.rs:477-556` (test fixture, 14 blocks) | create database, views, records, stream, summary, commit | holds. They run in the test only, in a temp folder that the test removes |
| `account.rs:56` | `LookupAccountSidW` | holds. The buffers are WCHARs with lengths in WCHARs, and the loop retries at most 3 times on `ERROR_INSUFFICIENT_BUFFER` with the returned sizes (up to 4096). The SID is owned by `LocalSid` (`LocalFree` in `Drop`, `token.rs:87-92`) |
| `groups.rs:59,68` | `NetLocalGroupAddMembers` / `NetLocalGroupDelMembers` through a fn pointer | holds. The server is null (local machine), level 0, with one `LOCALGROUP_MEMBERS_INFO_0`. The SID lives in `member` during the call |
| `groups.rs:123,140` | `NetLocalGroupGetMembers(MAX_PREFERRED_LENGTH)`, `NetApiBufferFree` | holds. The guard frees the buffer on every path, including errors, and a partial list (`ERROR_MORE_DATA` or `read != total`) is an error |
| `groups.rs:161-171` | slice of `read` entries, `IsValidSid`, `GetLengthSid`, slice of the SID bytes | holds. The entries are aligned by the API, and the SID length is valid after `IsValidSid` |
| `regsetup.rs:56` | `RegCloseKey` | holds. Once, in `Drop` |
| `regsetup.rs:78-101` | `RegCreateKeyExW(KEY_ALL_ACCESS \| KEY_WOW64_64KEY, SA)`, `RegSetKeySecurity(DACL \| PROTECTED_DACL)` | holds. The descriptor is set again on an existing key. The SD is self-relative and outlives both calls |
| `regsetup.rs:110` | `RegOpenKeyExW` | holds |
| `regsetup.rs:134` | `RegSetValueExW` | holds. The byte count is units × 2 and includes the terminating NUL (`wide_z`), or both NULs for `REG_MULTI_SZ` (`regsetup.rs:151-156`) |
| `regsetup.rs:164,184,193` | `RegDeleteValueW`, `RegDeleteTreeW`, `RegDeleteKeyExW(KEY_WOW64_64KEY)` | holds. A top-level key is refused (`regsetup.rs:173-178`) |
| `regsetup.rs:208,230` | `RegOpenKeyExW(KEY_QUERY_VALUE)`, `RegQueryValueExW` | holds. The length is in bytes, retried on `ERROR_MORE_DATA` only while it grows and stays at most 64 KiB. Data without a terminating NUL is handled by `wide_until_nul` and `split_multi_sz` |
| `svcsetup.rs:85,92,99` | `CloseServiceHandle`, `OpenSCManagerW(SC_MANAGER_CONNECT)`, `OpenServiceW` | holds. Each handle is closed once. A missing service is `Ok(None)` |
| `svcsetup.rs:137,151` | `ChangeServiceConfig2W(FAILURE_ACTIONS)` and `(FAILURE_ACTIONS_FLAG)` | holds. The handle has `SERVICE_CHANGE_CONFIG \| SERVICE_START` (`SERVICE_START` is required for `SC_ACTION_RESTART`). The empty strings delete the reboot message and the command, as documented. The arrays live during the call |
| `svcsetup.rs:176` | `QueryServiceConfig2W` (`query2`) | holds. The buffer is 8-byte aligned, starts at 512 bytes, and grows only on `ERROR_INSUFFICIENT_BUFFER` to a larger size of at most 64 KiB |
| `svcsetup.rs:212-227` | `QueryServiceConfigW`, cast to `QUERY_SERVICE_CONFIGW`, `wide_ptr` ×2 | holds. The 1024-byte buffer is aligned, and the strings are copied before the buffer is dropped |
| `svcsetup.rs:244-305` | casts to `SERVICE_DELAYED_AUTO_START_INFO`, `SERVICE_REQUIRED_PRIVILEGES_INFOW` (multi-sz walk, at most 64 entries), `SERVICE_SID_INFO`, `SERVICE_PRESHUTDOWN_INFO`, `SERVICE_FAILURE_ACTIONSW` (`cActions` capped at 16) and `SERVICE_FAILURE_ACTIONS_FLAG` | holds. The SCM writes each structure at the start of the aligned buffer, and its pointers point into that buffer. `wide_ptr` stops at a NUL or at 32 767 units, not at the end of the buffer. This trusts the SCM output, the same pattern the SG1 sign-off accepted for `scm.rs` |
| `svcsetup.rs:333` | `QueryServiceObjectSecurity(DACL)` | holds. The result is parsed with the bounded parser of `secdesc.rs`. No owner is requested, so `owner` is `None` |
| `svcsetup.rs:364,396,405` | `QueryServiceStatus`, `ControlService(STOP)`, `StartServiceW(0, null)` | holds. Each call has the matching right. See A-F03 |
| `scm.rs:101` | `wide_ptr` made `pub(crate)` | holds. Its contract (`# Safety`) is unchanged. All 6 callers pass pointers that the SCM wrote into a live buffer (`scm.rs:164,243`; `svcsetup.rs:225,227,258,296,298`) |
| `scm.rs:294,307` | `OpenServiceW(SERVICE_QUERY_STATUS)`, `QueryServiceStatusEx(SC_STATUS_PROCESS_INFO)` | holds. The exact structure size is passed, and PID 0 means no PID |
| `service.rs:351` | `SetServiceStatus` | holds. The handle comes from `RegisterServiceCtrlHandlerExW`, and reports are serialised under the progress lock (`service.rs:246-251`) |
| `service.rs:379-394` | `session_of`: `read_unaligned` of `cbSize`, then of the whole `WTSSESSION_NOTIFICATION` only if `cbSize` ≥ 8 | holds (the M3b.9 fix `81babea` reads the size field first). Null data gives `None` |
| `service.rs:397-461,509` | the handler and `service_main` as `extern "system"`, `RegisterServiceCtrlHandlerExW`, `StartServiceCtrlDispatcherW` | holds. Both callbacks are wrapped in `catch_unwind`. The name and the table outlive the dispatcher (static `OnceLock`). Controls are decoded by `Control::decode`, and unknown or user-defined codes (≥ 128) and unaccepted controls return `ERROR_CALL_NOT_IMPLEMENTED` without reaching the handler (`service.rs:311-324`; test `only_accepted_controls_reach_the_handler`) |
| `service.rs:650-654` (tests) | `session_of` on a full, a short and a null buffer | holds |
| `sched.rs:61-76` | `GetCurrentProcess`, `K32GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX` and its `cb` | holds. The pointer comes from `&raw mut` |
| `selfproc.rs:35,42` | `GetCurrentProcess`, `BorrowedHandle::borrow_raw(pseudo-handle)` | holds |
| `selfproc.rs:50,63,85,105` | `QueryProcessCycleTime`, `GetProcessTimes`, `K32GetProcessMemoryInfo`, `GetProcessHandleCount` | holds. The out pointers come from mutable borrows, and `cb` is the size of the EX structure (size asserted at `selfproc.rs:29`) |
| `selfproc.rs:120,130,138` | `PssFreeSnapshot`, `PssCaptureSnapshot(PSS_CAPTURE_THREADS)`, `PssQuerySnapshot` | holds. The snapshot is freed once with the same process handle, and the exact structure size is passed |
| `selfproc.rs:155` | `_rdtsc` | holds |
| `reg.rs:32,44` | `Key::from_raw` (`unsafe fn`, `# Safety`), `RegCloseKey` | holds |
| `reg.rs:58,139,185,225` | `RegQueryValueExW`, `RegGetValueW` (strings, binary, DWORD) | holds. The lengths are in bytes, and the retry grows only while the size increases, up to 64 KiB. A DWORD must be 4 bytes long. `REG_EXPAND_SZ` is expanded by `RegGetValueW` (process environment; used only for `EventMessageFile` and the inventory) |
| `display.rs:38,52` | `CM_Open_DevNode_Key(KEY_QUERY_VALUE, RegDisposition_OpenExisting)`, `Key::from_raw` | holds |
| `pci.rs:95,187-255` | `CM_Locate_DevNodeW`, `CM_Get_First_Log_Conf(ALLOC_LOG_CONF)`, `CM_Get_Next_Res_Des`, `CM_Get_Res_Des_Data_Size`, `CM_Get_Res_Des_Data`, `CM_Free_*_Handle` | holds. The descriptor data is capped at 64 KiB. The previous descriptor handle is freed only after the next one is obtained (`current = Some(des)`) |
| `power.rs:22-35` | `PowerGetActiveScheme`, dereference of the returned GUID, `LocalFree` | holds. Null is checked, and the GUID is freed once |
| `nt.rs:51` | `NtQuerySystemInformation(SystemCodeIntegrityInformation)` | holds. The 8-byte structure has `Length` = 8 (size asserted at compile time) |
| `perfy-broker/src/setup/lib.rs:76-80` (11 exports) | `#[unsafe(no_mangle)] pub extern "system" fn(u32) -> u32` | holds. The signature is `UINT __stdcall f(MSIHANDLE)`, the body is wrapped in `catch_unwind` (`setup/lib.rs:44-68`), and the release profile keeps `panic = unwind` (no `panic` key in `Cargo.toml:25-28`) |

The counts match the review list in architecture.md §7.10:

- `msi.rs`: 19 blocks, plus 14 in the test fixture;
- `svcsetup.rs`: 24;
- `regsetup.rs`: 10;
- `groups.rs`: 7, plus the fn-pointer type at line 59;
- `fsobj.rs`: 3 for the rename, plus 3 from M3b.4;
- `account.rs`: 1.

Lines blamed to `d3dkmt.rs` changes after `9ac5b6d` (`segment_group_sizes`, M2b.25) add no new unsafe block: they
reuse the reviewed generic `query`, with a compile-time size assertion (`d3dkmt.rs:31`).

## 4. Findings

### A-F01 A standard user can block the data-folder quarantine and so the install (Minor)

- Location: `crates/perfy-win/src/fsobj.rs:257-317` (`rename_no_follow`); caller
  `crates/perfy-broker/src/setup/tree.rs:318-331`.
- Finding: the quarantine renames an untrusted `C:\ProgramData\Perfy` through a handle opened with `DELETE`.
  NTFS refuses to rename a folder while a file inside it is open (even with full sharing). An open handle on the
  folder itself without `FILE_SHARE_DELETE` also makes the open fail. `ensure` then returns an error, `PerfyConfigure`
  returns 1603, and the install rolls back.
- Evidence:
  - Scratch test in this folder (2026-10-04, PowerShell, non-elevated): a folder `a` with `f.txt` opened
    `FileShare ReadWrite, Delete`; `[IO.Directory]::Move('a','b')` failed with "Access to the path ... is denied".
    After the file was closed, the same move succeeded. `Directory.Move` uses the same rename operation, a `DELETE`
    open and then a rename by handle *(the identity of the code path is inferred, not traced)*.
  - `tree.rs:328-329` maps the error to `Err(...)`, with no retry or fallback.
  - The threat model expects the opposite for the planting fixture "pre-created root with a held WRITE_DAC handle":
    "old root quarantined untouched" (`docs/security/threat-model.md:210`, TM-40).
- Impact: adversary (a). Any local user can create `C:\ProgramData\Perfy` (allowed by the `C:\ProgramData` ACL,
  TM-40) and keep a file in it open, so the first install and every reinstall fail. The failure is closed: nothing
  is followed or changed, and the log names the reason (`tree.rs:329`). The impact is on availability only.
- Recommended fix: accept it as a local denial of service under AR7, with the remedy written in the install wrapper's
  output: the user who holds the handle signs out or the machine restarts, then install again. Change the expected
  result of MSI-T10/T11 for a held handle to "install fails with the quarantine error, root untouched". Optionally
  report the Win32 code (5 or 32) as its own message.
- Bug class: none applies; quarantine availability is not an existing class.

### A-F02 `open_append` leaves an empty file at a redirected location (Info)

- Location: `crates/perfy-win/src/outfile.rs:197-221`.
- Finding: when a reparse point on the way redirects the open, `open_append` creates the missing file at the target
  (`OPEN_ALWAYS`) and then returns `Redirected` without deleting it. `create_new` deletes the file in the same case
  (`outfile.rs:179-184`).
- Evidence: code reading. The test `appending_refuses_links_and_keeps_existing_lines` checks the error but not
  whether `elsewhere\d.log` exists afterwards (`outfile.rs:351-357`).
- Impact: no attacker gain found. Planting a junction under `logs\` needs admin rights or the service's own account,
  and the logs folder is verified at start (`perfy-collector/src/logging.rs:95`). The effect is at most an empty file
  created with the service's rights.
- Recommended fix: optional. Open with `DELETE` and mark the file for deletion on a mismatch when this call created
  it (`GetLastError() != ERROR_ALREADY_EXISTS` after `OPEN_ALWAYS`).

### A-F03 The restart after a membership change acts only on a RUNNING service (Info)

- Location: `crates/perfy-win/src/svcsetup.rs:387-393`.
- Finding: `restart_if_running` returns `Ok(false)` for any state other than `SERVICE_RUNNING`. A collector in
  `START_PENDING` already has its token, so it keeps the old group set until its next restart.
- Evidence: `service_main` reports START_PENDING and then RUNNING immediately, before the body runs
  (`service.rs:447-448`), so the window lasts from process creation to that report. A crashed collector waiting for
  its failure-action restart gets a new token when it restarts.
- Impact: only during a FrameTiming feature change (admin only). The worst case is that 559 is missing until the next
  restart (ETW session fails), or that 559 stays in the token after its removal until the next restart.
- Recommended fix: optional. Wait for a pending state to settle (bounded), then restart if it is RUNNING.

### A-F04 `#![forbid(unsafe_code)]` does not cover integration tests and build scripts (Info)

- Location: `Cargo.toml:16-22` (no `unsafe_code` workspace lint); for example `crates/perfy-collector/build.rs` and
  `crates/perfy-collector/tests/*.rs`.
- Finding: 49 crate roots have no `forbid(unsafe_code)`: integration tests, test modules and the build scripts of
  `perfy`, `perfy-agent`, `perfy-broker`, `perfy-collector` and `perfy-probe`. No xtask step scans for `unsafe`
  outside the allowed packages (Grep `unsafe` in `xtask/src`: only `main.rs:5` and a test name). Today none of these
  roots contains unsafe code (the scan in section 1 finds 0 code matches).
- Impact: none today. Unsafe code added in a build script, which runs at build time in the developer session, would
  be caught only by the G-06 `rg` review at the next gate.
- Recommended fix: add `#![forbid(unsafe_code)]` to these roots, or add an xtask check that fails on `unsafe` tokens
  outside `perfy-win`, `perfy-gpu-amd` and `perfy-broker`.
