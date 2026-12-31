# SG2 part D: dependencies, graph, hardening, payload hashes

Reviewer part D of the SG2 gate audit (before the first MSI install and the first run of the collector as the
service `Perfy`), main at 2bbe1f1, as of 2026-10-04. Result: the dependency, graph and binary-hardening items pass;
G-04 needs the user's re-approval, G-09 needs the online amalgamation check, SG2-32's `msiexec /a` part is deferred.
No Critical or Major finding; 1 Minor, 4 Info.

Status: complete (2026-10-04)

## 1. Scope and method

- Inputs, read-only: `AGENTS.md` §2 and §7; `docs/security/gate-checklists.md` §2 and SG2-32; `docs/security/dependencies.md`;
  `supply-chain/{config.toml,audits.toml,imports.lock}`; `deny.toml`; `.cargo/config.toml`; `docs/dev/PROGRESS.md`
  rows M5.0.1-M5.0.3 and M3b.11-M3b.15; `docs/security/audits/SG0-2026-10-03.md`; `docs/security/threat-model.md` §12;
  `docs/design/architecture.md` §7.10 and §9; `xtask/src/{hardening.rs,msi.rs,envpins.rs,tools.rs,stage.rs}`;
  `crates/perfy-broker/src/msi_lint/main.rs`; `crates/perfy-probe/tests/planted_dll.rs`.
- Build logs written by the orchestrator (not rerun here): `check.log` (`cargo xtask check`, start 2026-10-04T11:32:03Z,
  `EXIT=0` 2026-10-04T11:34:33Z) and `msi.log` (`cargo xtask msi`, start 11:32:35Z, `EXIT=0` 11:33:57Z).
- Commands run by this reviewer (none builds Perfy code; `CARGO_TARGET_DIR` set to the scratch `sg2-target-d`):
  - `cargo tree --locked --offline -p <pkg> -e normal,build --target x86_64-pc-windows-msvc --prefix none` for
    `perfy-collector`, `perfy-broker`, `perfy-agent`; `cargo tree ... -p perfy-collector -i bitflags -e features`;
  - `cargo metadata --locked --offline --format-version 1 --filter-platform x86_64-pc-windows-msvc` (target kinds);
  - `dumpbin /headers /loadconfig /dependents` and `dumpbin /exports` (VS BuildTools 14.51.36231) on the five MSI
    release images in `target\msi\cargo\x86_64-pc-windows-msvc\release\`; `sha256sum` of the same files;
  - extraction of `bitflags-2.11.1.crate` and `bitflags-2.13.2.crate` from `%USERPROFILE%\.cargo\registry\cache\` into
    the scratch folder, `git diff --no-index --numstat`, `diff -r`, `grep`;
  - SHA3-256 (Python `hashlib`) of `sqlite3.c`, `sqlite3.h` in `%USERPROFILE%\.cargo\registry\src\...\libsqlite3-sys-0.38.2`;
  - `Get-ItemProperty` of the KnownDLLs key, filtered to the DLL names of interest.
- Not run: `cargo xtask hardening` (its help says it "build[s] release binaries"; the brief forbids builds), so the
  hardening verdict comes from `msi.log` step 3, which applies the same `hardening::exe_problems` checks
  (`xtask/src/msi.rs:262-287`), plus an independent `dumpbin` reading. No network: `cargo deny fetch`, online vet and
  the sqlite.org download are out of scope. No `msiexec /a`.
- Instruction-like text aimed at agents: none seen in the files read (bitflags diff, CHANGELOG, audits notes).

## 2. Checklist

| Item | Result | Evidence |
|---|---|---|
| G-01 | pass | `check.log`: `check: all 13 steps passed`, `EXIT=0`, `2026-10-04T11:34:33Z`. Steps: env pins ok, fmt ok, clippy ok, tests ok (`Summary [ 41.704s] 1527 tests run: 1527 passed, 44 skipped`; 43 of the 44 by `profile.default.default-filter`, i.e. the `hw_`/`slow_` tiers), doctests ok (12 doctest binaries, 0 tests each), graph ok, manifests ok (6 binaries, "manifest and imports"), powershell ok, cargo deny ok, cargo vet ok, dependency count ok, leakcheck ok, licence ok |
| G-02 | pass (offline) | `check.log`: `advisories ok, bans ok, licenses ok, sources ok`; only `warning[duplicate]` for `hashbrown`, `syn`, `windows-targets`, `windows_x86_64_msvc`, `windows-sys` (UI tree; `multiple-versions = "warn"`, `deny.toml:43`). `deny.toml`: `yanked = "deny"` (:10), `allow-build-scripts` list with `libsqlite3-sys@=0.38.2` as the only third-party entry outside the UI tree (:239-266), `executables = "deny"`, `include-archives = true` (:268-269), bypass only for the two `windows_x86_64_msvc` import libraries with checksums (:274-284), the three crate-scoped licence exceptions (:33-35), `unknown-registry`/`unknown-git = "deny"`, `allow-git = []` (:287-290). Advisory database: local clone HEAD ef6173cb of 2026-10-03T10:14:03+02:00 (`maximum-db-staleness = "P30D"`). `cargo deny fetch` not run (network): the orchestrator runs it |
| G-03 | pass | `check.log`: `Vetting Succeeded (98 fully audited, 1 partially audited, 48 exempted)` = 147; `dependencies.md` §10.1 `vetted-crates: 147`; `check: dependency count ok`. Platform filter recorded in §6 (`--filter-platform=x86_64-pc-windows-msvc`) |
| G-04 | partial (user action) | 34 own `[[trusted]]` entries, all `safe-to-deploy`, all with `notes` (192-600 characters) and `end = "2027-09-30"` (≤ 12 months from 2026-10-04): kennykerr 64539 × 16 (`windows-sys`, `windows-link`, 14 UI-only windows-rs crates), `github:rust-lang/cc-rs` × 2 (`cc`, `find-msvc-tools`), dtolnay 3618 × 7, rerunio 197939 × 11 (`supply-chain/audits.toml:124-353`). The four privileged-tree entries were re-approved at SG1 on 2026-10-04 (`SG1-2026-10-04.md:237`); the 30 UI/dev entries written at M5.0.2 are still listed as awaiting user approval (`PROGRESS.md:120`, next-step column). All 34 need the user's re-approval at SG2 |
| G-05 | pass (from records) | Collector graph dates in `dependencies.md` §10.2/§10.4 and `supply-chain/imports.lock` `[[publisher]]`: youngest are `cc` 1.4.7 and `find-msvc-tools` 0.1.13 (2026-09-18, 16 days) and `bitflags` 2.13.2 (2026-09-10, 24 days). Not recorded per crate: `windows-link` 0.2.1, `smallvec` 1.15.2, `pkg-config` 0.3.32; covered only by the M5.0.2 statement "checked 2026-10-04 against the crates.io API for all 348 third-party `Cargo.lock` entries ... cut-off 2026-09-20" (`dependencies.md:324-325`) (D-F04). Whole lock: youngest recorded publisher date `syn` 3.0.6, 2026-09-16 (UI build time). Not re-queried (no network) |
| G-06 (clippy part only) | pass (partial view) | Workspace lints `unsafe_op_in_unsafe_fn = "deny"`, `undocumented_unsafe_blocks = "deny"`, `multiple_unsafe_ops_per_block = "deny"` (`Cargo.toml:16-22`); every crate and `xtask` has `[lints] workspace = true`; clippy step ok. `forbid(unsafe_code)` absent only from `perfy-win`, `perfy-gpu-amd`, `perfy-broker/src/main.rs`; `perfy_setup` uses `deny(unsafe_code)` with one `allow` for `#[unsafe(no_mangle)]` (`crates/perfy-broker/src/setup/lib.rs:23,76-77`). The unsafe listing since SG1 belongs to another part |
| G-08 | pass | `check.log` line 2: `check: env pins ok (0.0 s)`. Pins with `force = true` (`.cargo/config.toml:15-22`) equal `xtask/src/envpins.rs:13-21`. The DOTNET variables of G-08 are handled by the WiX runner, not by `envpins.rs`: `tools.rs:44-60` refuses `DOTNET_STARTUP_HOOKS`, `DOTNET_ADDITIONAL_DEPS`, `DOTNET_SHARED_STORE`, `DOTNET_ROOT`, `DOTNET_ROOT_X64` and others, and `Wix::command` starts dotnet with `env_clear()` (`tools.rs:199-215`); `msi.log`: `msi: WiX 7.0.0+b8977d6 verified` |
| G-09 | partial | `check.log:1249`: `PASS ... perfy-store::sqlite_build sqlite_build_is_pinned`. Offline: `sqlite3.c` in the local `libsqlite3-sys-0.38.2` source has SHA3-256 `44fd61b9f93b4155105cb2d80c957ae6c64a8b5bd6ed51a4992f0dbd438e4e11`, equal to the M1a.12 record (`dependencies.md` §7); `sqlite3.h`: `SQLITE_VERSION "3.53.2"`, source id `2026-06-03 19:12:13 d6e03d8c...`; the `.crate` SHA-256 `f1d20bef...6401e8` equals `Cargo.lock`. Gap recorded 2026-10-03: 3.53.3 and 3.53.4 exist, no `libsqlite3-sys` release bundles them. Open: the sqlite.org re-download and a refreshed gap for the gate (network; orchestrator) |
| SG2-32 (binary part) | pass | `msi.log` step 3: `ok` with SHA-256 for `perfy-collector.exe`, `perfy-agent.exe`, `perfy.exe`, `perfy-broker.exe`, `perfy_setup.dll`; independent `dumpbin` results in section 4 (flags, DependentLoadFlags 0x0800, imports, no delay imports, 11 exports, no CRT DLL in the DLL). Administrative image (`msiexec /a`): deferred (not allowed for this reviewer); `msi.log` step 6 instead expanded the cabinet and compared it with the release build (`payload ... sha256` lines, `perfy-msi-lint: ok`) |
| bitflags 2.11.1 → 2.13.2 | pass | Section 3 |
| Graph / allow-list | pass | `cargo tree` (normal + build edges, Windows target): collector = 13 third-party crates (`bitflags` 2.13.2, `cc` 1.4.7, `fallible-iterator` 0.3.0, `fallible-streaming-iterator` 0.1.9, `find-msvc-tools` 0.1.13, `libsqlite3-sys` 0.38.2, `pkg-config` 0.3.32, `rusqlite` 0.40.2, `shlex` 2.0.1, `smallvec` 1.15.2, `vcpkg` 0.2.15, `windows-link` 0.2.1, `windows-sys` 0.61.2) + 9 first-party = 22, as `check.log` `graph: perfy-collector links 22 allowed crates`; broker (bins and the `perfy_setup` cdylib share the package) = `windows-sys`, `windows-link` + 4 first-party = 6 (`links 6`; 9 with the `rmsdk` build edges `cc`, `find-msvc-tools`, `shlex`); agent = `windows-sys`, `windows-link` + 6 first-party = 8 (`amd-adlx` from the allow-list not yet linked: agent is a stub). `cargo metadata` target kinds: no `proc-macro` in these trees; `custom-build` only in `libsqlite3-sys` and the first-party `perfy-collector`, `perfy-broker`, `perfy-agent` |
| Hardening per binary | pass | Section 4 |
| SG0-F17 | closed | Section 4.3 |

## 3. bitflags 2.11.1 → 2.13.2 delta review

Recorded audit: `supply-chain/audits.toml:10-14`, `who = "Perfy maintainers"`, `criteria = "safe-to-deploy"`,
`delta = "2.11.1 -> 2.13.2"`, notes "own delta audit (M5.0.1, 2026-10-04) of every changed file ... source commit
80ce9b54 ... No unsafe code added or changed, no build script, no proc-macro, no new dependency, no I/O ...".
Imported chain up to 2.11.1: Google 1.3.2 full, Mozilla and Bytecode Alliance deltas to `2.10.0 -> 2.11.1`
(`imports.lock:279-316, 501, 1260-1304`). Orchestrator's diff review record: `dependencies.md` §3.5 row `bitflags`
("641 lines added, 92 removed, 12 files ... A change to the collector's tree: `security-review` of the diff before the
collector next runs elevated or as a service, listed in the next gate report") and `PROGRESS.md:120`. No separate
file under `docs/security/audits/` exists for it; this section is that review for SG2.

Own review (2026-10-04), from the cached `.crate` archives, not from the extracted sources:

- Identity: `bitflags-2.13.2.crate` SHA-256 `3ded4057c258ba199e2d26386d3af3780957ecaee6c4ef4041c6b4b8b97c0b06` equals
  the `Cargo.lock` checksum; `.cargo_vcs_info.json` sha1 `80ce9b545acb0bd42150695fc351889cac1d8eb4` (matches the
  audit's "80ce9b54"). The extracted `registry\src\...\bitflags-2.13.2` differs from the archive only by `.cargo-ok`.
- Files changed (`git diff --no-index --numstat`): 14 files, +706/−146; excluding the crate's own `Cargo.lock`
  (+64/−53, dev metadata, not used by Perfy's build) and `.cargo_vcs_info.json` (+1/−1): 12 files, +641/−92, equal to
  the recorded figures. Code: `src/lib.rs` +279/−30, `src/public.rs` +100/−54, `src/traits.rs` +25/−5, `src/iter.rs`
  +32/−0; tests: `src/tests.rs` +24, new `src/tests/{all_named,flag_name,iter_equal_names}.rs` (134 lines); docs:
  `CHANGELOG.md` +44, `README.md` and `Cargo.toml(.orig)` version line only.
- Content: declarative token-tree munchers for `#[bitflags(flag_name = "...")]` (`__bitflags_flag` and attribute
  macros), `#[allow(...)]` lint lists moved out of the `const _: () = {}` block (2.13.2, upstream PR 496, ICE
  workaround), new provided trait method `Flags::all_named()` (safe fold over `FLAGS`) and `iter_equal_names()` with
  the safe `IterEqualNames` iterator (`iter.rs:183-214`). CHANGELOG: 2.12.0 yanked (macro recursion depth), 2.12.1,
  2.13.0, 2.13.1 ("Lower the LLVM IR output"), 2.13.2.
- unsafe: none added or changed. `grep unsafe src` gives the same 4 lines in both versions: the
  `bytemuck::Pod`/`Zeroable` impls in `src/external.rs:236,243` (file unchanged, compiled only with the `bytemuck`
  feature), a comment in `internal.rs:17`, and `#![cfg_attr(not(test), forbid(unsafe_code))]` (`lib.rs:273`). A grep of
  the added lines for `unsafe`, `include!`, `env!`, `option_env`, `std::fs|env|process|net`, `extern`, `transmute`,
  `ptr::`, `asm!`, `link`, `no_mangle`, `static mut` returns nothing.
- Build script, proc-macro: none (`build = false` in `Cargo.toml:18`; `cargo metadata` target kinds `lib`, `bench`,
  `example`).
- Dependencies: unchanged; optional `arbitrary`, `bytemuck`, `serde_core` only; manifest diff is the version line.
- Features in the collector graph: `cargo tree -p perfy-collector -i bitflags -e features` shows only
  `bitflags feature "default"` (empty feature list) through `rusqlite` (`bundled`, `modern_sqlite`) ← `perfy-store`
  ← `perfy-collector`. None of `serde`, `bytemuck`, `arbitrary`, `std` is enabled, so the only unsafe code in the crate
  is not compiled.

Conclusion: the recorded delta audit is accurate; the bitflags change adds no unsafe code, build-time code,
dependency or capability to `perfy-collector.exe`. It satisfies the "security review before the collector runs as a
service" condition of `PROGRESS.md:120`, provided the SG2 report records it (MC-03).

## 4. Hardening and imports per binary

### 4.1 Image flags (MSI release build, files timestamped 2026-10-04 13:33 local)

| File | SHA-256 (= `msi.log` step 3) | Dynamic base | High entropy VA | NX | CFG (Guard Flags) | CETCOMPAT | DependentLoadFlags | Delay imports |
|---|---|---|---|---|---|---|---|---|
| `perfy-collector.exe` | 3B60E56A...2AAC | yes | yes | yes | yes (0x00017500, 558 functions) | yes | 0x0800 | none |
| `perfy-broker.exe` | 68C26EC5...8EFB | yes | yes | yes | yes (0x00017500) | yes | 0x0800 | none |
| `perfy-agent.exe` | 54E16E35...0634 | yes | yes | yes | yes (0x00017500) | yes | 0x0800 | none |
| `perfy.exe` | DC886950...7BF3 | yes | yes | yes | yes (0x00017500) | yes | 0x0800 | none |
| `perfy_setup.dll` | 834CDD19...79D7 | yes | yes | yes | yes (0x10017500, export suppression) | yes | 0x0800 | none |

Source: `dumpbin /headers /loadconfig /dependents` (outputs kept in the scratch folder as `dumpbin-<file>.txt`).

### 4.2 Imports (`dumpbin /dependents`)

| File | Imported DLLs | Allow-list (`xtask/src/hardening.rs`) | Network DLLs |
|---|---|---|---|
| `perfy-collector.exe` | kernel32, ntdll, bcryptprimitives, api-ms-win-core-synch-l1-2-0, advapi32, pdh, gdi32, cfgmgr32, iphlpapi, wlanapi, powrprof, VCRUNTIME140, api-ms-win-crt-{heap,locale,math,runtime,stdio,string,time} | within `ALLOWED_DLLS` + `BINARY_DLLS["perfy-collector"]` (:18-32, :111-119) | none |
| `perfy-broker.exe` | kernel32, ntdll, api-ms-win-core-synch-l1-2-0, VCRUNTIME140, api-ms-win-crt-{heap,locale,math,runtime,stdio,string} | within `ALLOWED_DLLS` (no per-binary extra) | none |
| `perfy-agent.exe` | same set as the broker | within `ALLOWED_DLLS` | none |
| `perfy.exe` | kernel32, ntdll, bcryptprimitives, api-ms-win-core-synch, advapi32, user32, imm32, gdi32, opengl32, dwmapi, uxtheme, uiautomationcore, combase, ole32, oleaut32, shell32, VCRUNTIME140, api-ms-win-crt-* | within `BINARY_DLLS["perfy"]` | none |
| `perfy_setup.dll` | kernel32, ntdll, bcryptprimitives, advapi32, msi, netapi32, api-ms-win-core-synch-l1-2-0 | within `SETUP_DLL_IMPORTS` (`msi.rs:51-57`; ole32/oleaut32 allowed but not imported); no VCRUNTIME, MSVCP, ucrtbase or api-ms-win-crt (static CRT); no user32, gdi32, shell32, comctl32 | none |

`dumpbin /exports perfy_setup.dll`: 11 functions, 11 names: PerfyBrokerOn, PerfyCommit, PerfyConfigure,
PerfyConfigureRollback, PerfyFrameTimingOff, PerfyFrameTimingOffRollback, PerfyFrameTimingOn,
PerfyFrameTimingOnRollback, PerfyPurge, PerfyUnconfigure, PerfyUnconfigureRollback, equal to `SETUP_EXPORTS`
(`msi.rs:35-47`).

Manifests: `check.log` `manifests: perfy-collector ok (manifest and imports)` and the same for `perfy-broker`,
`perfy-probe`, `rm_probe`, `perfy-agent`, `perfy`; for the release payload, `msi.log` step 3 runs
`hardening::exe_problems`, which includes `manifests::image_manifest_problems` (`hardening.rs:214-219`).

### 4.3 VCRUNTIME140 in the service and SG0-F17

Facts:

- `perfy-collector.exe`, `perfy-broker.exe`, `perfy-agent.exe` and `perfy.exe` import `VCRUNTIME140.dll` and
  `api-ms-win-crt-*` (dynamic CRT); only `perfy_setup.dll` uses the static CRT. `hardening.rs:111-116` allows
  `vcruntime140.dll` for every executable. `architecture.md` §9 item 6 (static CRT for collector and broker) is listed
  "as built ... item 6 static CRT for the custom-action DLL only", for confirmation at SG2 (`architecture.md:927`).
- All five images carry DependentLoadFlags 0x0800 (`LOAD_LIBRARY_SEARCH_SYSTEM32`) from
  `-C link-arg=/DEPENDENTLOADFLAG:0x800` (`.cargo/config.toml:10`); `hardening::image_problems` fails without it
  (`hardening.rs:164-171`), so `msi.log` step 3 enforces it on the payload.
- `VCRUNTIME140.dll` is not a KnownDLL (KnownDLLs key filtered: only `kernel32`, `advapi32` matched of
  vcruntime/ucrtbase/advapi32/pdh/kernel32); `C:\Windows\System32\vcruntime140.dll` exists, version 14.51.36247.0.
- `planted_dll.rs` (`dlls_planted_next_to_the_probe_are_not_loaded`) plants a non-PE `VCRUNTIME140.dll`, `pdh.dll`
  and others next to a copy of `perfy-probe.exe` and expects a clean start; it passed (`check.log:979`). It covers the
  application-directory case for `perfy-probe`, non-elevated, started by `CreateProcess`.
- PATH fix: done in M0b.5 batch 1 on 2026-10-04 (`PROGRESS.md:60`: "C:\Tools protected ... no non-admin writer
  left").
- `threat-model.md:644`: "SG0-F17 (Minor): fixed with SG1-F10 (a74cfd6): every binary is linked with
  `/DEPENDENTLOADFLAG:0x800` ...".

Assessment (inferences marked):

- The DependentLoadFlags value is read by the loader from the image's load configuration when it resolves the
  image's static imports; the process creator (SCM or a shell) does not take part *(inference, not tested for a
  service start)*. With 0x0800 the search is System32 only, which excludes the application directory and every PATH
  entry, so the former user-writable PATH entry is not consulted for `VCRUNTIME140.dll` *(inference from the
  documented `LOAD_LIBRARY_SEARCH_SYSTEM32` semantics; the probe test covers the application directory only)*.
- Independently of the flag, the default search finds `VCRUNTIME140.dll` in System32 before any PATH entry while the
  file is present there, so PATH is reachable only when the VC runtime is missing from System32 (fact: present on
  this machine). The service image directory `C:\Program Files\Perfy\` is admin-only (design; checked by other parts).
- `perfy_setup.dll` runs in the msiexec custom-action server whose image is in System32, and imports only System32
  DLLs; its static CRT removes the VC runtime question for the DLL.
- SG0-F17 is closed: three controls (flag enforced on every payload, PATH fix done, admin-only image folder). The
  remaining static-CRT question for the collector and broker is a design confirmation (architecture §9 item 6), not an
  open weakness; the residual is availability on a machine without the VC++ runtime (D-F05).

## 5. Payload hash chain

- `msi.log` step 3 hashes (hardened files): collector 3B60E56A...2AAC, agent 54E16E35...0634, perfy DC886950...7BF3,
  broker 68C26EC5...8EFB, setup DLL 834CDD19...79D7; `sha256sum` of the files in `target\msi\cargo\...\release\`
  gives the same values (read after the build, 2026-10-04).
- Step 6 (`perfy-msi-lint`): expanded cabinet equals the release files byte for byte; printed hashes equal step 3 for
  all four executables; the Binary-table DLL is compared with the SHA-256 of `release\perfy_setup.dll`
  (`msi_lint/main.rs:143-145`). Package code `{5CEFD648-329C-45B0-97A7-48EA8112A7F2}`, 24 tables.
- Step 7: `target\msi\perfy-0.1.83-x64.msi` SHA-256
  `6F54A50E870498AEDE2AECF373A6D79FD18F6E46F6B381E5A32879B80C0D8B43`.
- Reproducibility: not reproducible. Each image's PE header carries the link time (collector `6AC23995`, "Sun Oct 4
  13:33:41 2026") and a per-link RSDS GUID (collector `{64547CA6-E6E8-4400-B1B6-899E5C4E7491}`, DLL
  `{C55D20B1-2FCA-4A0A-B3F9-FC30B0A3FDF9}`); no `/Brepro` in `.cargo/config.toml:10`; documented as a deviation
  (`architecture.md:770-771`). The MSI also gets a new package code per build. Consequence: the SG2 audit binds to
  this one package file; any rebuild produces other hashes and needs the step-3/step-6 evidence again (D-F01).

## 6. Findings

### Minor

### D-F01 The audited MSI is identified only by a hash in a scratch log, and `stage` does not yet bind to it (Minor)

- Status: fixed in aa33154b
- Location: `xtask/src/stage.rs:205-224` (payload check), `xtask/src/msi.rs:414-417` (step 7), `.cargo/config.toml:10`
- Finding: Release builds are not reproducible (PE timestamp, random RSDS GUID, new package code), so the only link
  between the hardened files and the package to install is the `msi.log` output of one run. `cargo xtask stage`
  accepts a non-PE payload (the `.msi`) by caller-supplied SHA-256 only; requiring "an MSI linted by `cargo xtask
  msi`" is listed as an M3b.7 need (`architecture.md:783-784`, `PROGRESS.md:112`).
- Evidence: section 5; `dumpbin /headers` time-date stamp and RSDS lines; `architecture.md:770-771`.
- Impact: no direct path to harm. If the MSI is rebuilt after the gate, or a different file is passed to
  `--payload`, the staged package is not the audited one and nothing in the tooling detects it; the package sits in
  the user-writable `target\msi\`.
- Recommended fix: record the five step-3 hashes and the package SHA-256 `6F54A50E...8B43` in the SG2 report; stage
  exactly that file with `--payload <path>=6F54A50E...8B43`; do not rerun `cargo xtask msi` between the gate and the
  install (or redo the step-3/step-6 review on the new hashes). Before M3b.7, make `msi` write a hash record (package
  plus payload) that `stage` requires for an `.msi` payload; optionally add `/Brepro` so a rebuild can be compared.
- Bug class: none existing; candidate "audit evidence not bound to the staged artefact".

### Info

### D-F02 `windows-link` is documented as covered by the kennykerr trusted entry, but is certified by imported audits (Info)

- Status: open
- Location: `docs/security/dependencies.md` §10.2 (line 474, publisher "kennykerr *(unverified)*"), §10.4 (line 507,
  "trusted kennykerr"); `supply-chain/audits.toml` `[[trusted.windows-link]]`
- Finding: `supply-chain/imports.lock` has no `[[publisher.windows-link]]` record, so the trusted entry cannot match
  version 0.2.1; it is certified by Mozilla (0.1.1 full, 0.1.1 → 0.2.0) and Zcash (0.2.0 → 0.2.1, "No code changes at
  all") audits (`imports.lock:1620-1694`).
- Evidence: `tomllib` listing of `imports.lock` `publisher` entries (39, none for `windows-link`).
- Impact: none on the certification (safe-to-deploy chain); the inventory states the wrong basis.
- Recommended fix: state the imported-audit chain in §10.4 and §3.7, and record the publisher and date of 0.2.1.

### D-F03 The SQLite provenance and advisory database are offline results (Info)

- Status: open (orchestrator action)
- Location: G-02, G-09
- Finding: the byte comparison with sqlite.org and the newest-release gap are from 2026-10-03 (M1a.12); this part
  re-hashed only the local copy. The advisory database is from 2026-10-03.
- Evidence: section 2 rows G-02 and G-09.
- Impact: none known; a newer advisory or SQLite release would not be seen.
- Recommended fix: run `cargo deny fetch` + `cargo deny check` and the §7 sqlite.org check (generic User-Agent) for
  the gate, and record the gap.

### D-F04 Publish dates of three collector-tree crates are not recorded individually (Info)

- Status: open
- Location: `docs/security/dependencies.md` §10.2 and §10.4
- Finding: `windows-link` 0.2.1 ("not recorded"), `smallvec` 1.15.2 and `pkg-config` 0.3.32 (no date) rely on the
  M5.0.2 blanket check (cut-off 2026-09-20).
- Evidence: `dependencies.md:474, 511, 517, 324-325`.
- Impact: none expected (versions chosen as the newest with an imported audit, in `Cargo.lock` since 2026-10-03), but
  G-05 for the service binary cannot be checked from the per-crate records alone.
- Recommended fix: add the three dates when the gate's crates.io query runs.

### D-F05 Service and agent binaries depend on the System32 VC runtime; static CRT decision pending (Info)

- Status: fixed in 2fcfa458 (DEC-186: every executable carries the C runtime).
- Location: `xtask/src/hardening.rs:111-116`; `docs/design/architecture.md:915-917, 927`
- Finding: collector, broker, agent and UI import `VCRUNTIME140.dll`; with DependentLoadFlags 0x0800 the only
  location is System32, and the MSI neither ships nor checks the VC++ runtime.
- Evidence: section 4.2 and 4.3.
- Impact: no security impact found (SG0-F17 closed); on a machine without the VC++ runtime the service would fail to
  start with a missing-DLL error *(inference)*. Present on this machine (14.51.36247.0).
- Recommended fix: confirm item 6 at SG2: either keep the dynamic CRT and record the runtime as a prerequisite (an MSI
  launch condition), or link collector and broker with `+crt-static` as the DLL already does.
