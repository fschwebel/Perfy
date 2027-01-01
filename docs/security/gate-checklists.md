# Perfy security gate checklists

Verifiable checks for the security gates SG0-SG6, the CP.2 gate of the IntelMSR lane and the diff review of major
changes, merged and de-duplicated from the security review (threat model, least privilege, dependencies) and the MSI
research (security, tooling). Each
item names its verification and source. Threats: [threat-model.md](threat-model.md); design of the controls:
[../design/security-architecture.md](../design/security-architecture.md).

Status: v1, 2026-10-03; SG2 items amended to the M3b package as built, 2026-10-04
(SG2-F16, SG2-F36 of [audits/SG2-2026-10-04.md](audits/SG2-2026-10-04.md)); the CP.2 checklist (§13) added
2026-11-01 (next step 66); checked against the code 2026-12-31 (0.3.485)

## 1. How a gate runs

1. Define the scope: the commits, crates, scripts and installer files added or changed since the previous gate
   (`git log --oneline <previous gate commit>..HEAD`).
2. Run the `security-audit` skill (full audit) or the `security-review` skill (diff) on that scope, then work through
   the common items (§2) and the gate's own items below.
3. Write `audits/SG#-<date>.md`: one line per checklist item with its evidence (command output, test name and result,
   document and commit), then the findings, each with a severity. Every finding is fixed (re-checked in the same
   report) or accepted in writing by the user.
4. Update [threat-model.md](threat-model.md) when a component, boundary, threat or accepted risk changed.
5. Only then does the gated step run (first elevated run, first install, first vendor-code run, and so on).

Item IDs are `SG#-NN` (gate items), `G-NN` (common items), `MC-NN` (major-change review) and `CP2G-NN` (the CP.2
gate of the IntelMSR lane, §13). A "Source" names the
planning evidence: `ADV-##` (threat-model review), `LP-#` (least-privilege review), `DEP-#` (dependency review),
`MSI-C#` / `MSI-T#` / `MSI-S1` (MSI security research), "MSI tooling" (MSI build-tool research), `V#` (plan
verification). Items marked **(M3b)** depended on MSI choices that were open in [threat-model.md](threat-model.md)
§12; the package as built at M3b.14 settles them ([../design/architecture.md](../design/architecture.md) §7.10), and
the SG2 items below state the as-built choice. Items marked **(DD3)** depend on the MSI build tool (WiX, DEC-83;
7.0.1 since item 356).

| Gate | When | Scope |
|---|---|---|
| SG0 | M0.8, end of bootstrap | threat model, dependency inventory, cargo-vet and cargo-deny baseline, trust entries, build hardening, tools |
| SG1 | M0b, before the first elevated run (M0b.5) | staged admin flow, probe exes, temporary probe service, Ryzen Master shim and vendor loader, PATH fix script |
| SG2 | M3b, before the first install (M3b.7) | collector, wire and IPC, pipe authentication, DACLs, ProgramData creation, service configuration, MSI package and custom actions, staged `msiexec` wrapper, agent stub and its autostart |
| SG3a | M4a, before the first agent run with vendor DLLs | agent features, ADLX and ADL loading |
| SG3b | M4b, before the first broker install | broker service, broker pipe, helpers, Ryzen Master helper, broker packaging |
| SG4 | M8, before the first PresentMon run in the service | PresentMon child, ETW session, FrameTiming membership |
| SG5 | M9, before the first PawnIO run | PawnIO helper, bus mutexes, SPD5118 access, AIO cooler HID |
| SG6 | M10, before production use of v1 and before any publication | full audit and every campaign, uninstall cleanliness, re-verification of machine facts, signing once packages are signed (not now: DEC-264) |
| CP.2 | before the IntelMSR module is pinned and before any staged run of the IntelMSR lane | the module's and the driver's MSR semantics, the pin, the Intel start, the staged Intel batch (§13) |

## 2. Common items (every gate)

- [ ] **G-01** `cargo xtask check --full` passes, its 16 steps: env-pin check, fmt, leakcheck, licence scan,
  changelog check, documents check, clippy `-D warnings`, nextest (with the full-tier tests), doctests, graph test, manifest check,
  elevated-test names, PowerShell checks, cargo-deny, cargo-vet, dependency count. Without `--full` the gate runs only
  the steps and tests that the changes need. *Verify:* command output in the report. *Source:* V1.
- [ ] **G-02** `cargo deny fetch`, then `cargo deny check` passes with the allow-list, `allow-build-scripts`,
  `executables = deny` (checksum bypass only for the UI's `windows_x86_64_msvc` import libraries) and the crate-scoped
  licence exceptions (BSL-1.0 for `clipboard-win` and `error-code`; OFL-1.1 and Ubuntu-font-1.0 for
  `epaint_default_fonts`); no open advisory and no yanked crate. *Verify:* command output. *Source:* DEP-4, DEP-9.
- [ ] **G-03** `cargo vet --locked --frozen --cargo-arg=--filter-platform=x86_64-pc-windows-msvc` passes (cargo-vet
  does not apply `[build] target`), and the vetted-crate count equals the count in
  [dependencies.md](dependencies.md). *Verify:* command output and document. *Source:* DEP-2.
- [ ] **G-04** Every own `[[trusted]]` entry has a rationale and an end date at most 12 months away, and is
  re-approved at this gate: kennykerr (64539) for the windows-rs family, trusted publisher `github:rust-lang/cc-rs`
  for `cc` and `find-msvc-tools`, dtolnay (3618) for `proc-macro2`, `quote`, `syn`, `unicode-ident` and `thiserror`
  (UI and dev only), rerunio for the egui crates (UI and dev only). *Verify:* `supply-chain/audits.toml`.
  *Source:* DEP-2.
- [ ] **G-05** No `Cargo.lock` version is younger than 14 days at the gate unless it fixes a RustSec advisory.
  *Verify:* publish dates recorded in [dependencies.md](dependencies.md) (crates.io API, generic User-Agent);
  `[registry] global-min-publish-age = "14 days"` in `.cargo/config.toml` (DEC-244; test
  `resolution_keeps_the_14_day_cooldown`). *Source:* DEP-9.
- [ ] **G-06** `unsafe` appears only in `perfy-win`, `perfy-gpu-amd`, `perfy-gpu-nvidia` and `perfy-broker` (the
  custom-action DLL is the
  `perfy_setup` target of `perfy-broker`, as built at M3b); every block has `// SAFETY:`; the unsafe changes since the
  previous gate are listed in the report. *Verify:* `rg -n "unsafe" crates xtask -g "*.rs"`,
  `git diff <previous gate>..HEAD -G unsafe`, clippy `undocumented_unsafe_blocks`. *Source:* approved plan §4.8.
- [ ] **G-07** Tool versions and exe SHA-256 (cargo-vet, cargo-deny, cargo-nextest, cargo-mutants, cargo-llvm-cov,
  PSScriptAnalyzer; WiX) match [tools.md](tools.md). *Verify:* `Get-FileHash -Algorithm SHA256 <exe>`.
  *Source:* DEP checklist, MSI tooling.
- [ ] **G-08** No `LIBSQLITE3_*`, `SQLITE_MAX_*`, `CFLAGS*`, `CXXFLAGS*`, `CC`, `CXX` (or their target forms),
  `CRATE_CC_NO_DEFAULTS`, `CC_FORCE_DISABLE`, `RUSTC_WRAPPER` or another name of `xtask/src/envpins.rs` is set outside
  `.cargo/config.toml` `[env]`; for WiX, none of the .NET variables of `DOTNET_HOOK_VARIABLES` (`xtask/src/tools.rs`:
  `DOTNET_STARTUP_HOOKS`, `DOTNET_ADDITIONAL_DEPS`, `DOTNET_SHARED_STORE`, `DOTNET_ROOT` and others) is set.
  *Verify:* env-pin check in `cargo xtask check`; the tool check before every WiX use. *Source:* DEP-3, MSI tooling.
- [ ] **G-09** SQLite provenance: `sqlite3.c` and `sqlite3.h` in `libsqlite3-sys` are byte-identical to sqlite.org's
  amalgamation of the same version (SHA3-256 from sqlite.org); `sqlite_build_is_pinned` passes; the gap to the newest
  SQLite release is recorded with its relevance. *Verify:* provenance check output; [dependencies.md](dependencies.md).
  *Source:* DEP-3.
- [ ] **G-10** The threat model is refreshed for the gate scope, and every finding of earlier gates is closed or
  accepted in writing. *Verify:* diff of [threat-model.md](threat-model.md); earlier `audits/SG#-*.md`. *Source:*
  approved plan §4.8.
- [ ] **G-11** From SG2 on: the Windows Installer policy keys (`HKLM` and `HKCU`
  `Software\Policies\Microsoft\Windows\Installer`) contain none of the values listed in SG2-39, and the MSI-T6
  standard-user silent repair still exits 0 without UAC and without any Perfy custom action (OS servicing has changed
  repair behaviour before). *Verify:* `reg query` of both keys; MSI-T6 verbose log. *Source:* MSI-C1, MSI-T6.

## 3. SG0 Baseline (M0.8)

- [ ] **SG0-01** The threat model lists the assets, adversaries (a)-(f) including SeImpersonate service accounts,
  AppContainer/low-integrity code and medium-integrity code in the developer session under Administrator protection;
  states that there is no website surface; gives the blast radius of each component including the collector; states
  the developer-account assumption. *Verify:* [threat-model.md](threat-model.md) §3-§7. *Source:* ADV-12.
- [ ] **SG0-02** The accepted residual risks are recorded, with their acceptance: build-time compromise before hashing
  (AR1), uninstrumented `std` (AR2), the hash manifest as a corruption check only, because admin scripts and binaries
  come from the user-writable repository (AR3), the partially unaudited egui tree (AR4).
  *Verify:* [threat-model.md](threat-model.md) §10; [../decisions.md](../decisions.md). *Source:* ADV-07, LP checklist,
  DEP-4.
- [ ] **SG0-03** [dependencies.md](dependencies.md) has one row per direct crate (version, date, licence, publisher,
  code lines, unsafe, build script, dependencies, advisories, vet status) and the per-binary allow-lists: collector
  `windows-sys`, `windows-link`, `rusqlite` (`default-features = false`, `features = ["bundled"]`); broker
  `windows-sys`, `windows-link`; agent `windows-sys`, `amd-adlx`; UI the eframe tree. *Verify:* document review.
  *Source:* DEP-1, DEP-10.
- [ ] **SG0-04** cargo-vet baseline: `cargo vet init` done; imports from mozilla, google, bytecode-alliance, isrg,
  embark-studios and zcash committed with `imports.lock`; certification follows the order in
  [dependencies.md](dependencies.md) (newest version covered by imported audits, own trust entries, own audits:
  delta `bitflags` 2.11.1 to 2.13.2, full safe-to-deploy `rusqlite` 0.40.2 and `libsqlite3-sys` 0.38.2 with a delta
  audit per update, `amd-adlx` at its commit). *Verify:* `supply-chain/` files; the command of G-03. *Source:* DEP-2.
- [ ] **SG0-05** No exemption covers a crate that has a build script, is a proc-macro or is a build-dependency; every
  such crate in the workspace (UI tree and dev-dependencies included) has a safe-to-deploy audit; dev-dependencies are
  at least safe-to-run; exemptions exist only for crates reachable solely from `perfy.exe` or from dev-dependencies.
  *Verify:* `supply-chain/config.toml` exemptions compared with `cargo metadata --format-version 1` (targets of kind
  `custom-build` and `proc-macro`). *Source:* ADV-07, DEP-5.
- [ ] **SG0-06** `deny.toml`: `[graph] targets = ["x86_64-pc-windows-msvc"]`, all features; `[licenses]` MIT,
  Apache-2.0, BSD-2/3, ISC, Zlib, Unicode-3.0, MPL-2.0 plus the crate-scoped exceptions of G-02; `[bans] allow` = the
  exact list in [dependencies.md](dependencies.md) plus explicit denies with reasons (networking crates, DuckDB,
  bincode), `multiple-versions = "warn"`, `wildcards = "deny"`; `[bans.build]` `allow-build-scripts` =
  the first-party build scripts, `libsqlite3-sys` and the recorded UI-tree list, `executables = "deny"`,
  `include-archives` with checksum bypass
  only for the UI's `windows_x86_64_msvc` import libraries; `[advisories]` `yanked = "deny"`, `unmaintained = "all"`;
  `[sources]` `unknown-registry = "deny"`, `unknown-git = "deny"`, `allow-git` = the ADLX repository only.
  *Verify:* file review; `cargo deny check`. *Source:* DEP-4, DEP-6, DEP-9.
- [ ] **SG0-07** Graph test: `cargo tree --locked -e normal,build` per binary holds only crates of that binary's
  allow-list (`xtask/src/graph.rs`); the collector, broker and agent trees contain no proc-macro, no exempted or
  UI-only crate, and no build script other than `libsqlite3-sys` and first-party ones. *Verify:* graph test in
  `cargo xtask check`; the negative test `violations_lists_crates_outside_the_allow_list`. *Source:* ADV-07, DEP
  checklist.
- [ ] **SG0-08** Build hardening configuration: `.cargo/config.toml` has `[build] target = "x86_64-pc-windows-msvc"`,
  `rustflags` with `control-flow-guard`, `link-arg=/CETCOMPAT`, `link-arg=/DEPENDENTLOADFLAG:0x800`,
  `target-cpu=x86-64-v2` (DEC-195; v3 until 2026-11-11) and `target-feature=+crt-static` (DEC-186), and `[env]`
  `CFLAGS_x86_64_pc_windows_msvc` and `CXXFLAGS_x86_64_pc_windows_msvc` = `/guard:cf`; the release profile has
  `overflow-checks = true`; the toolchain is pinned (`rust-toolchain.toml`). *Verify:* file review. *Source:* LP-8,
  DEP-3.
- [ ] **SG0-09** `cargo xtask hardening` reads DYNAMIC_BASE, HIGH_ENTROPY_VA, NX and GUARD_CF from DllCharacteristics
  and CETCOMPAT from the debug-directory entry of type 20; requires `LOAD_LIBRARY_SEARCH_SYSTEM32` in
  DependentLoadFlags; parses both the import and the delay-import tables; allows only API sets and the allow-listed
  System32 DLLs of each executable, no VC runtime DLL (DEC-186); fails if any executable imports `ws2_32`, `wsock32`,
  `winhttp`, `wininet`, `urlmon`, `dnsapi` or `webio`; any import that `std` forces is recorded (M0.4). *Verify:* run
  on the current release exes; the import tests of `xtask/src/hardening.rs`. *Source:* ADV-06, DEP-7, LP-8.
- [ ] **SG0-10** Every shipped binary calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` in `main()`
  right after `errormode::turn_off_dialogs()` (item 414), before anything else. *Verify:* code review.
  *Source:* ADV-06.
- [ ] **SG0-11** `forbid(unsafe_code)` in every crate except `perfy-win`, `perfy-gpu-amd`, `perfy-gpu-nvidia` and
  `perfy-broker`;
  `clippy::undocumented_unsafe_blocks = "deny"` in the workspace lints. *Verify:* crate roots and `Cargo.toml`.
  *Source:* approved plan §4.8.
- [ ] **SG0-12** Tools installed as planned and recorded in [tools.md](tools.md) with versions and exe SHA-256:
  cargo-nextest (prebuilt), cargo-deny 0.20.2 (prebuilt, checked against its published `.sha256`), cargo-vet 0.10.3
  (`cargo install --locked cargo-vet@0.10.3`), PSScriptAnalyzer (CurrentUser). *Verify:* `Get-FileHash`; document.
  *Source:* DEP-2.
- [ ] **SG0-13** The env-pin check fails when a pinned variable is set. *Verify:* run `cargo xtask check` with
  `CC=cl.exe` set in the shell: it must fail. *Source:* DEP-3.
- [ ] **SG0-14** `xtask leakcheck` reads this machine's identifiers at runtime (never stores them) and finds none in
  tracked or staged files; `xtask licence` finds no AMD SDK header, stray binary, AMD copyright outside vendored
  MIT code, or PawnIO module without its LGPL text; `.gitignore` covers `*.db*` and captures. *Verify:* command
  output. *Source:* V8, plan §4.8.
- [ ] **SG0-15** `AGENTS.md` states: only the user pushes the public branch; no personal identifier in outbound
  requests and a generic User-Agent; the dependency policy and cooldown; the staged admin flow; PowerShell rules; the
  untrusted sources of the project (vendor documents, fetched pages and others). *Verify:* document review.
  *Source:* approved plan §7.

## 4. SG1 Before the first elevated run (M0b, before M0b.5)

Staged admin flow:

- [ ] **SG1-01** No elevated script executes, imports, writes, deletes or re-ACLs anything under a user-writable path
  (repository, `target\`, `%TEMP%`, profiles), and none runs git, cargo, nextest or any binary outside System32 or the
  staging folder. *Verify:* review of `scripts/admin/**` and `PerfyAdmin.psm1`; -WhatIf runs list every path touched.
  *Source:* ADV-01.
- [ ] **SG1-02** The bootstrap has at most 12 lines; it turns module autoloading off and imports the Microsoft modules
  from `$PSHOME`; validates the hash and SID; creates `C:\ProgramData\PerfyAdmin-<UTC>-<8 hex>` atomically with
  `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;RC;;;<reader SID>)`, aborts if the folder exists or if the owner and DACL
  read back differ; copies the bundle (an in-memory ustar archive from committed scripts and audited payload hashes)
  and verifies its SHA-256, deleting the folder on mismatch; extracts it with System32 `tar.exe` into `bundle\`; runs
  the entry script with `-Staging` and `-ReaderSid` only, which checks `Assert-PerfyStaging` and `Assert-PerfyBundle`
  before writing anything. *Verify:* bootstrap generator, ustar, SHA-256 and module behaviour tests; the selftest
  result JSON records the folder's owner and SDDL. *Source:* ADV-01; SG0 review R-01, R-07, R-08, R-09.
- [ ] **SG1-03** Elevated scripts run under `pwsh -NoProfile`, set `$PSModuleAutoLoadingPreference = 'None'` and
  import Microsoft modules from `$PSHOME` only; every `.ps1`/`.psm1` is ASCII-only, parses in `powershell.exe` and
  `pwsh`, and is clean under PSScriptAnalyzer. *Verify:* V1 PowerShell checks; review. *Source:* ADV-01, V1.
- [ ] **SG1-04** `results\` is created inside the staging folder only after verification and is readable by the
  reader SID; one-shot SYSTEM or LOCAL SERVICE tasks run the staged exe with the staging folder as working folder and
  are deleted afterwards; the next staged run removes staging folders older than 7 days. *Verify:* selftest result
  JSON; `schtasks /query` shows no leftover task. *Source:* ADV-01.
- [ ] **SG1-05** Attack tests pass: `VCRUNTIME140.dll` and `userenv.dll` planted next to a staged executable are not
  loaded, a payload swapped after its hash was taken is refused, and a junction at the results path is refused with its
  target untouched; any hash mismatch aborts. *Verify:* `v9_planted_dll_next_to_a_staged_exe_is_not_loaded`,
  `v9_swapped_payload_is_refused` and `v9_results_junction_is_refused` in the staged results. *Source:* ADV-01.
- [ ] **SG1-06** Elevated tests live in `perfy-elevated-tests`, which has no dev-dependencies; Claude builds and
  hashes the test binaries; the staged runner executes them directly with libtest `--exact`, never cargo or nextest.
  *Verify:* `cargo metadata` for the crate; runner script review. *Source:* ADV-07, V2.

Probes and the temporary probe service:

- [ ] **SG1-07** The temporary demand-start probe service runs as the real virtual account `NT SERVICE\Perfy` (SID
  type unrestricted, required privileges SeChangeNotifyPrivilege only), from `C:\Program Files\Perfy\probe\`, and
  writes JSON to `C:\ProgramData\Perfy\probe\` with a restricted ACL; three runs (no extra group, +S-1-5-32-558,
  +S-1-5-32-559) each dump the token groups and privileges; afterwards the script removes the service, the
  memberships and the folder, and asserts that no member with the service SID remains. *Verify:* script review;
  result JSON; `sc.exe query Perfy` reports no service after the run. *Source:* LP-1.
- [ ] **SG1-08** The probe and `rm_probe` started from a SYSTEM task remove every privilege except
  SeChangeNotifyPrivilege before loading SDK DLLs, so they run with the production privilege set. *Verify:* token dump
  in the result JSON. *Source:* LP-2.
- [ ] **SG1-09** The probe folder `C:\ProgramData\Perfy\probe` is created with protected descriptors at creation and the
  quarantine rule of [threat-model.md](threat-model.md) §9.3 applies if a root already exists. *Verify:* script review;
  pre-created-folder fixture in the -WhatIf tests. *Source:* ADV-04, LP-4.

Vendor loader and Ryzen Master shim:

- [ ] **SG1-10** The vendor loader implements the seven steps of [threat-model.md](threat-model.md) §9.4: held
  share-read handle with `FILE_FLAG_OPEN_REPARSE_POINT`; final-path equality, no reparse point, link count 1; owner and
  DACL of the file and every ancestor through handles (unknown ACE types fail closed); SHA-256 AND version; offline
  `WinVerifyTrust` on the handle and the signer subject; load while the handle is held; post-load
  `GetModuleFileNameW` and `K32EnumProcessModules` audit; dependencies first; no `AddDllDirectory`; the VC runtime
  that a vendor DLL imports from System32. *Verify:* M0b.3 unit tests for reparse point, hard link, ancestor ACL and
  share mode, plus hash, version and signer mismatch. *Source:* ADV-06, LP-7.
- [ ] **SG1-11** Verification never touches the network: `WinVerifyTrust` uses `WTD_REVOKE_NONE` and
  `WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE`. *Verify:* code review; during the M0b.5 run, no DNS
  query or connection from a Perfy process. *Source:* ADV-06, LP checklist.
- [ ] **SG1-12** Ryzen Master helper sequence: SDK folder only from `RmsdkDir` in the admin-only
  `HKLM\SOFTWARE\Perfy` key (written from `RMSDK_DIR` at install), never `AMDRMSDKPATH`, `PERFY_RMSDK_DIR` or another
  environment variable at runtime; driver pre-flight (service recorded for the allow-listed build exists, is RUNNING,
  has an admin-only ImagePath with an allow-listed SHA-256, else `DriverNotRunning`); `CoInitializeEx` then
  `CoInitializeSecurity(O:SYG:SYD:(A;;0x1;;;SY), …, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE,
  EOAC_DISABLE_AAA | EOAC_NO_CUSTOM_MARSHAL)`
  before any vendor DLL; SCM snapshot (drivers and Win32 services) and driver service key before and after `Init`, with
  kill, `Disabled{UnexpectedSideEffect}` and an event-log error on any difference; at most 1 call per second. *Verify:*
  code review; tests with a fake SCM layer; `rg -n AMDRMSDKPATH crates` finds no runtime use. *Source:* ADV-05, LP-3.
- [ ] **SG1-13** Shim build: `RMRONLYSDK` defined before the SDK headers; `static_assert(sizeof(EffectiveFreqData) ==
  40)`, `sizeof(CPUParameters) == 192` and every CPUParameters offset (public SDK 3.1.1.5478 headers, read at M0b.3;
  the planning value 24 did not match them); no SDK import library linked; exports wrapped in try/catch and SEH;
  `cl.exe /std:c++17 /EHsc /guard:cf /permissive- /utf-8`, static CRT (DEC-186), `/CETCOMPAT` at link; `build.rs` reads
  only `PERFY_RMSDK_DIR`; no SDK header or DLL committed. *Verify:* `build.rs` and `rm_shim.cpp` review;
  `xtask licence`; `cargo xtask hardening` on the probe exes. *Source:* DEP-3, detailed plan §3.9.

PATH fix:

- [ ] **SG1-14** `fix-path-acl.ps1` backs up the current SDDL, removes non-admin write on `C:\Tools\...` (the PATH
  entry `C:\Tools\bin` and the folders above it up to `C:\Tools`), is reversible from the backup,
  follows the staged-flow rules and touches nothing else. *Verify:* script review; -WhatIf output; after the run,
  `(Get-Acl -LiteralPath 'C:\Tools\bin').Sddl` and the same for each parent folder grant no write,
  delete or permission change to AU or BU, and the doctor PATH hygiene check reports no user-writable PATH entry.
  *Source:* ADV-06.

Results recorded for later gates:

- [ ] **SG1-15** After M0b.5, the following are recorded in `../hardware/capabilities.md` and accepted in writing in an
  SG1 addendum: `Device.dll` side effects (service and registry difference, COM security preset result), driver
  pre-check outcome (DD1), mitigation compatibility of the helpers (PROHIBIT_DYNAMIC_CODE, Win32k disable),
  MicrosoftSignedOnly for collector and broker, the write-restricted token result, and the residual AR5.
  *Verify:* documents. *Source:* ADV-05, LP-3.

## 5. SG2 Before the first install (M3b, before M3b.7)

The package as built at M3b.14, the choices that settle or differ from the design text, the lint coverage and the
review list of the MSI track (custom actions, privileged tables, new unsafe code, build tool) are in
[../design/architecture.md](../design/architecture.md) §7.10.

IPC and pipes:

- [ ] **SG2-01** Every pipe client (UI, CLI, agent, collector to broker, tests) opens with
  `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` and `GENERIC_READ | FILE_WRITE_DATA`, and before its first write
  checks the server owner SID (`NT SERVICE\Perfy` for UI and agent pipes, `S-1-5-18` for the broker pipe, the current
  user for console hosts) and, in production, the server PID against `QueryServiceStatusEx`. *Verify:* `perfy-ipc`
  client review; SG2-02 tests. *Source:* ADV-02, LP-6.
- [ ] **SG2-02** Squatting tests pass: a standard user and a service account holding SeImpersonatePrivilege own the
  pipe name before the server starts, and every client refuses with nothing above Identification level obtained; a
  1000-connect churn with another user looping `CreateNamedPipe` never lets the squatter win; a server that cannot
  create an instance of its own name logs the owner SID and, when the name was taken before its start, the squatter's
  PID (mid-run the PID is unknown), and exits. *Verify:* V3 M3 test results. *Source:* ADV-02.
- [ ] **SG2-03** Pipe servers set an explicit owner, always keep one listening instance, create the first one with
  `FILE_FLAG_FIRST_PIPE_INSTANCE`, reject remote clients, and take client identity only from a checked
  `ImpersonateNamedPipeClient` + `OpenThreadToken` + `RevertToSelf` at identification level and
  `GetNamedPipeClientSessionId`. *Verify:* code review; tests. *Source:* ADV-02, LP-2.
- [ ] **SG2-04** UI and agent pipes use exactly
  `O:<Perfy SID>D:P(A;;FA;;;<Perfy SID>)(A;;0x0012008B;;;SY)(A;;0x0012008B;;;BA)(A;;0x0012008B;;;<reader SID>)S:(ML;;NRNW;;;ME)`
  with no INTERACTIVE ACE; restricted-token tests show: a non-reader is denied; the reader with the explicit mask is
  allowed; `GENERIC_WRITE` is denied; `CreateNamedPipe` on the same name is denied; low integrity is denied, also to an
  open that only reads (the label, SG2-F11).
  *Verify:* V3 M3 DACL tests. *Source:* ADV-03, V3.
- [ ] **SG2-05** Requests are read-only except `Annotate` and `Mark` (at most 120 characters, at most 10 per minute
  and 1000 per UTC day per SID, caller SID stored) and `SetRetention` and `SetRecording` (a configured reader only,
  `NotAllowed` for any other caller, SYSTEM and Administrators included; at most 10 per minute and 100 per UTC day per
  SID; TM-95); no other request changes a setting; quotas hold (at most 4 connections per SID, 8 per Windows session
  and 16 per pipe, `Hello` within 2 s, idle disconnect after 10 min, at most 1 `Explain` and 2 costly store reads at a
  time per SID); `Hello` must match exactly. *Verify:* quota and protocol-mismatch tests. *Source:* ADV-03.
- [ ] **SG2-06** Exports and reports are written by the client; no request carries a path that the collector opens.
  *Verify:* message catalogue review; client-side export test. *Source:* ADV-03.
- [ ] **SG2-07** Wire decoders: the clippy denies on decoder code, caps before allocation (requests at most 64 KiB,
  responses at most 16 MiB), no recursion, rejection of trailing bytes, overlong varints, unknown tags and non-0/1
  bools; campaigns of at least 10^6 cases per parser; golden byte snapshots per message. *Verify:* `slow` tier results.
  *Source:* DEP-8.
- [ ] **SG2-08** Agent protocol (stub): identity = session id + token user SID, image path diagnostic only; closed
  metric enum, at most 256 series, 2 samples/s per series and 64 KiB/s; Foreground, InputIdle and GameMode apply only
  to the sender's session; Configure carries enumerated settings only, never paths or strings. *Verify:* agent identity
  and cap tests. *Source:* ADV-09, LP-6.
  M4a status (deferred here by DEC-88; code done, M4a.1-M4a.3): identity from the pipe client
  (`ipc::agent_tests::os_an_agent_is_identified_by_its_pipe_client_and_counted_in_status`), one agent per session,
  closed `AgentMetric` enum and at most 256 series in the decoder (`perfy-wire` `tests/agent.rs`), 2 values per
  series and second and 64 KiB/s (`agent_hub_tests`, `os_an_agent_above_its_byte_budget_is_disconnected`), session
  values read only from the console session's agent (`only_the_console_session_agent_counts`), `Configure` = a
  boolean and an interval (wire type), the agent pipe's descriptor equal to the UI pipe's
  (`the_service_agent_pipe_has_the_ui_pipe_descriptor`). Needs the staged install: the same against the service's
  `Perfy.Agent.v1`.
- [ ] **SG2-09** Console host: pipe names `perfy-dev-<pid>-<random>` or `perfy-test-<uuid>`, names starting with
  `Perfy.` refused, DACL = creating user + SYSTEM, never registers services, tasks or event sources. *Verify:*
  console-host tests. *Source:* ADV-02.
- [ ] **SG2-10** No named kernel object is created other than the pipes, the per-session single-instance mutexes of
  the agent and the window (`Local\`), and the broker's `Global\Access_*` bus mutexes (SG5-02); no URI scheme, file
  association or COM registration is created by the package. *Verify:*
  `rg -n "CreateMutexW|CreateMutexExW|CreateEventW|CreateSemaphoreW|CreateFileMappingW" crates` shows only unnamed
  objects or the listed ones; MSI table lint (SG2-29). *Source:* ADV threat-model checklist.

Service, accounts and data folder:

- [ ] **SG2-11** Service mode refuses to start outside `C:\Program Files\Perfy\` or when the file and ancestor checks
  fail; there is no override and no `--dev-path`. *Verify:* test starting a copied exe in service mode elsewhere.
  *Source:* ADV-08.
- [ ] **SG2-12** The collector's control handler ignores codes of 128 and above; failure actions and the event source
  are set as in [threat-model.md](threat-model.md) §9.1 and TM-39 (`EventMessageFile` = .NET's `EventLogMessages.dll`
  in the Windows folder). *Verify:* code review; post-install checks SG2-48 to SG2-50. *Source:* ADV-08, LP-2.
- [ ] **SG2-13** `../hardware/capabilities.md` places every source according to M0b results obtained as the real
  virtual account in its three group states, not as LOCAL SERVICE. *Verify:* document review. *Source:* LP-1.
- [ ] **SG2-14** `C:\ProgramData\Perfy` is created only by Perfy's setup code, atomically, with the protected
  descriptors of [threat-model.md](threat-model.md) §9.3, and is never authored in the MSI `Directory`, `CreateFolder`,
  `File` or `MsiLockPermissionsEx` tables. *Verify:* custom-action code review; MSI table lint (SG2-28). *Source:*
  ADV-04, LP-4, MSI-C13.
- [ ] **SG2-15** The collector only verifies at start (owner, DACL, no reparse point, `config.toml` ownership): folder
  mismatch refuses to start with `UnsafeDirectoryAcl`; config mismatch uses defaults and ConfigError; it never changes
  ACLs. *Verify:* tests with tampered fixtures. *Source:* ADV-04, LP-4.
- [ ] **SG2-16** Collector process mitigations are set first in `main()` (MicrosoftSignedOnly if M0b confirmed it,
  dynamic code prohibited, extension points disabled, image-load NoRemote + NoLowLabel + PreferSystem32, strict handle
  checks, font disable, RedirectionTrust enforce). *Verify:* `Get-ProcessMitigation -Id <collector PID>` on the console
  host and after install. *Source:* LP-3, LP-4.

MSI package (table lint, run on every build of the package):

- [ ] **SG2-17** Summary information: Template `x64;1033`; Word Count bit 0x8 clear; Security = 2; Page Count at least
  500; the PackageCode is a GUID and differs from every previous build. Package: per-machine, cabinet embedded,
  `MajorUpgrade` scheduled `afterInstallExecute` (732; the previous version is removed inside the transaction, so a
  failed upgrade rolls back to it) with a downgrade error. *Verify:* MSI table lint; for the PackageCode, which the
  lint does not compare with earlier builds, the summary information of both packages. *Source:* MSI-C2, MSI
  tooling.
- [ ] **SG2-18** Property table: `ALLUSERS=1`; no `MSIINSTALLPERUSER`, `EnableUserControl`, `MsiLogging` or
  `REINSTALLMODE`; `SecureCustomProperties` equals the golden list (the upgrade ActionProperty names
  `WIX_UPGRADE_DETECTED` and `WIX_DOWNGRADE_DETECTED`, and the setup dialogs' `PERFY_PURGE`, `PERFY_RECONFIGURE`,
  `PERFY_START_EMPTY` and `PERFY_UI_READER`, DEC-194); `READER_SID`, `RMSDK_DIR` and `PAWNIO_DIR` are never listed;
  `MSIRMSHUTDOWN=1` for Restart Manager. *Verify:* MSI table lint. *Source:* MSI-C3 **(M3b)**.
- [ ] **SG2-19** Features: Core cannot be advertised (DisallowAdvertise) and is marked UIDisallowAbsent; that
  attribute binds the selection UI only, so a command-line `REMOVE=Core` or an explicit list of every feature is not
  blocked by it: the type-19 action `PerfyRefuseCoreRemoval` refuses it (SG2-F16);
  FrameTiming and Broker exist as in the approved plan (Broker as a feature, as built); no advertising tables; no
  `Condition` rows; `LaunchCondition` includes `Privileged` and
  `NOT RollbackDisabled OR (Installed AND REMOVE~="ALL")`.
  *Verify:* MSI table lint; engine truth table and MSI-T8/T9 with `REMOVE=Core` and `REMOVE=Core,FrameTiming,Broker`.
  *Source:* MSI-C4 **(M3b)**.
- [ ] **SG2-20** Perfy's custom-action DLL comes from one source only: as built, the Binary-table entry `PerfySetup`,
  which the engine extracts and runs in its custom-action server (the installed-DLL option of the approved plan was
  dropped because the commit-time purge runs after RemoveFiles; architecture.md §7.10 and §9 item 1); the Binary
  table holds nothing else; the DLL's SHA-256 equals that of the DLL built in the same `cargo xtask msi` run.
  *Verify:* MSI table lint. *Source:* MSI-C5 (adapted), approved plan §4.2 **(DD3)**.
- [ ] **SG2-21** The CustomAction table equals the golden; types are limited to 51, 19 and the no-impersonate
  deferred, rollback and commit types of a Binary-table DLL (3073, 3329, 3585; as built: 51, 3073, 3329 and 3585
  only); there is no EXE custom action (2, 18, 34, 50), script custom action (5, 6, 21, 22, 37, 38, 53, 54), immediate
  DLL custom action (1, 17), custom action on an installed DLL (17 and its deferred forms 3089, 3345, 3601) or
  extension custom action. *Verify:* MSI table lint. *Source:* MSI-C6 (adapted) **(DD3)**.
- [ ] **SG2-22** The DLL and type-19 custom actions appear only in `InstallExecuteSequence`. `InstallUISequence` holds
  only the seven type-51 setters of the setup dialogs (`UI_ACTIONS` of `msi_lint/rules.rs`, DEC-194);
  `AdminExecuteSequence`, `AdminUISequence` and `AdvtExecuteSequence` hold no custom action. *Verify:* MSI table lint.
  *Source:* MSI-C7 (adapted).
- [ ] **SG2-23** The condition truth table, evaluated by the real engine (a safe `OpenPackage(path, 1)` session and
  `Session.EvaluateCondition`, one session per process), shows each deferred custom action running on first install,
  major-upgrade install, admin-initiated reconfiguration or feature change, and real uninstall, and never on
  `REINSTALL=ALL`, on maintenance with only restricted properties, or on an uninstall with `UPGRADINGPRODUCTCODE` set.
  *Verify:* truth-table test output. *Source:* MSI-C8.
- [ ] **SG2-24** Every rollback custom action is sequenced before its deferred action; purge runs only as a commit
  action gated by the purge property; the rollback journal lives only in `HKLM\SOFTWARE\Perfy\Setup`, rollback undoes
  only what its own transaction did, and the commit action clears the journal. *Verify:* MSI table lint; code review.
  *Source:* MSI-C9, MSI-C21.
- [ ] **SG2-25** `ServiceInstall`: `Perfy` as `NT SERVICE\Perfy`, no password, type 0x10, automatic start, vital
  error control, Arguments exactly `--service` (DEC-82), in the component whose KeyPath is `perfy-collector.exe`; the
  only LocalSystem service is `PerfyBroker`, in the Broker feature (or its own package). *Verify:* MSI table lint.
  *Source:* MSI-C10, MSI tooling **(M3b)**.
- [ ] **SG2-26** Service configuration, as built: `MsiServiceConfig` rows with the install and reinstall events set
  required privileges SeChangeNotifyPrivilege only, SID type unrestricted, preshutdown 10000 ms and the failure-actions
  flag, and are re-applied on reinstall; the failure actions (restart three times at 5/30/60 s, reset 86400 s, no
  command and no reboot message) are set by the custom action (`PerfyConfigure` for `Perfy`, `PerfyBrokerOn` for
  `PerfyBroker`) through `ChangeServiceConfig2W`, which then reads back every setting and fails the install on a
  difference; the failure actions are not re-applied on repair, because no custom action runs on repair. No
  `MsiServiceConfigFailureActions` row. *Verify:* MSI table lint; custom-action read-back test; post-install SG2-48 to
  SG2-50. *Source:* MSI-C11, MSI tooling **(M3b)**.
- [ ] **SG2-27** `ServiceControl` and `MsiLockPermissionsEx` equal the golden; the service SDDL is
  `D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCLORC;;;IU)(A;;CCLCLORC;;;SU)` with literal
  SIDs only and contains no `[`, `%` or `<`; there is no `LockPermissions` table. *Verify:* MSI table lint.
  *Source:* MSI-C12, LP-2.
- [ ] **SG2-28** `Directory` and `CreateFolder` contain no ProgramData, user-profile or temp folder; Registry rows are
  HKLM only with fixed values; the only autostart entry is the approved HKLM Run value starting the installed
  `perfy-agent.exe` by its quoted full path with `--supervise` (no RunOnce, no HKCU or HKU row); no Registry row
  references `READER_SID`, `RMSDK_DIR`, `PAWNIO_DIR` or `PERFY_*`. *Verify:* MSI table lint. *Source:* MSI-C13
  (adapted to the approved Run value).
- [ ] **SG2-29** These tables are absent or empty: `Class`, `ProgId`, `Extension`, `Verb`, `MIME`, `TypeLib`, `AppId`,
  `SelfReg`, `PublishComponent`, `Environment`, `IniFile`, `RemoveIniFile`, `MoveFile`, `DuplicateFile`, `ODBC*`,
  `MsiPatchCertificate`, `LockPermissions`, `MsiEmbeddedUI`, `MsiEmbeddedChainer`, `MsiServiceConfigFailureActions`,
  `CreateFolder`, `Condition`, `RemoveFile`, every `Wix*` or other extension table, and any table outside the lint's
  expected list. *Verify:* MSI table lint. *Source:* MSI-C14, ADV threat-model checklist.
- [ ] **SG2-30** At most one shortcut: not advertised (Target `[#file]`), in the all-users `ProgramMenuFolder`, with no
  arguments. *Verify:* MSI table lint. *Source:* MSI-C15.
- [ ] **SG2-31** No formatted column contains `[%`, `AppDataFolder`, `LocalAppDataFolder`, `TempFolder`,
  `StartupFolder`, `PersonalFolder`, `DesktopFolder`, `ProfilesFolder`, `[SourceDir]`, `[OriginalDatabase]`, a
  `<domain\account>` lookup, a `C:\Users` path or another text of `FORBIDDEN_TEXT` (`msi_lint/rules.rs`); `[UserSID]`
  and `[LogonUser]` appear only where the setup dialogs name the reader (DEC-194). *Verify:* MSI table lint.
  *Source:* MSI-C16.
- [ ] **SG2-32** The embedded cabinet, expanded by `perfy-msi-lint` with System32 `expand.exe`, matches the release
  build byte for byte, and the bundled third-party files match their pinned SHA-256; the hardening checks pass on every
  PE file of Perfy and on the custom-action DLL: no `VCRUNTIME` or `MSVCP` import, the DLL's imports within its
  allow-list (`advapi32`, `msi`, `netapi32` and the base list; no `user32`, `gdi32`, `shell32`, `comctl32` or network
  DLL), exports exactly the custom-action entry points, CFG, CETCOMPAT, ASLR and NX present. *Verify:*
  `cargo xtask msi` output; the lint record `target\msi\<package>.lint.json`. *Source:* MSI-C17 (adapted).

Custom-action code audit:

- [ ] **SG2-33** It reads only CustomActionData (and `MsiGetMode`); the parser has length caps and was fuzzed with at
  least 10^6 cases; the reader SID is validated (`S-1-5-21-…` or `S-1-12-1-…` with four canonical 32-bit parts,
  `SidTypeUser`, ProfileList entry) and never defaulted from `UserSID` or `LogonUser` in the DLL; the only default is
  the setup page's: the signed-in user of a double-clicked first install, passed as `PERFY_UI_READER` and accepted only
  when it equals the server's `UserSID` (`SetPerfyReaderFromUi`, DEC-194); the resolved account name is logged.
  *Verify:* code review; fuzz results. *Source:* MSI-C18 (adapted).
- [ ] **SG2-34** It contains no `std::process`, `CreateProcess`, `ShellExecute` or `WinExec`; no window or message-box
  API; no environment reads; no current directory or relative paths; no temp folders; no bare-name `LoadLibrary`.
  This covers the code linked into the DLL (the Rust standard library included), not only the setup sources.
  *Verify:* the source-scan test `sources_use_no_forbidden_api` (it replaces clippy `disallowed-methods`,
  architecture.md §7.10 choice 5) and the import check of the built DLL in `cargo xtask msi` (DLL names; imported
  function names: SG2-F19). *Source:* MSI-C19.
- [ ] **SG2-35** Canonical paths are the fixed layout compiled into the DLL and shared with the collector
  (`C:\ProgramData\Perfy`, `C:\Program Files\Perfy\`; architecture.md §7.10 choice 4), and a mismatch with
  CustomActionData fails the install; every file operation goes through handles with `FILE_FLAG_OPEN_REPARSE_POINT`
  and a final-path check; quarantine and purge never follow reparse points or hard links; purge re-verifies the root's
  owner and DACL before deleting; `catch_unwind` at every export, never abort or exit. *Verify:* code review; unit
  tests on the fake OS layer. *Source:* MSI-C20, MSI-C21, ADV-04.
- [ ] **SG2-36** Group membership is managed by SID (`NetLocalGroupAddMembers` / `NetLocalGroupDelMembers` with the
  service SID and S-1-5-32-558/559) and the service restarts after a change on a running service. *Verify:* code
  review; MSI-T1, MSI-T12. *Source:* LP-1, MSI tooling.

Build tool and wrapper:

- [ ] **SG2-37** **(DD3)** WiX: version 7.0.1, fetched with a generic User-Agent; nupkg SHA-512 (base64)
  `nHKhfUNeDGQvK6bXhCSklSb810PMLQS9HgU9Hsri3RLWP6piAceVd0kON3Vmd/Wo199/VJjmS/mWAY6+F7N9cA==`;
  `dotnet nuget verify --all -v normal` shows the author signature (subject recorded) and the nuget.org repository
  signature `1F4B311D9ACC115C8DC8018B5A49E00FCE6DA8E2855F9F014CA6F34570BC482D`; the Authenticode state of every
  extracted `.dll`/`.exe` is recorded (28 of 33 signed; `wix.dll`, `wix.exe` and the three `burn.exe` are not, and
  rest on the package signatures and their SHA-256); per-file SHA-256 and source commit
  `642f1a0f7c857ffa4fc9fa3f9d1433aab895dd29` are in [tools.md](tools.md); the EULA decision (`-acceptEula wix7`, no
  persistent `wix eula accept` file) is in [../decisions.md](../decisions.md). *Verify:* `xtask tools wix-verify`
  output; documents. *Source:* MSI tooling.
- [ ] **SG2-38** **(DD3)** WiX: `wix build` runs without `-ext`; no WixUI, Burn, DTF or managed custom action; WiX is
  launched as `C:\Program Files\dotnet\dotnet.exe exec --runtimeconfig <file> <tool>\tools\net8.0\any\wix.dll` (absolute paths, no PATH lookup, no
  `dotnet tool run`) with `DOTNET_CLI_TELEMETRY_OPTOUT=1` and `DOTNET_NOLOGO=1`, never elevated; the .NET runtime that
  runs it is in support and patched (.NET 10, DEC-88 item 8): met since 2027-01-01 (item 712), `exec --runtimeconfig
  installer\wix.runtimeconfig.json` makes the host choose the newest installed 10.x (10.0.16 in its trace), and
  `tools wix-verify` and `cargo xtask msi` print it and refuse to run WiX without .NET 10; the comparison with the .NET 8
  build is in [tools.md](tools.md), "WiX Toolset 7.0.1"; `wix msi validate` reports zero errors and only allow-listed,
  reasoned warnings (`ALLOWED_ICE_WARNINGS` and `SUPPRESSED_ICES` of `xtask/src/msi.rs`). The golden table diff is
  reviewed line by line. *Verify:* `cargo xtask msi` output; golden diff in the report. *Source:* MSI tooling,
  MSI-C14.
- [ ] **SG2-39** The staged MSI wrapper re-reads `Software\Policies\Microsoft\Windows\Installer` of `HKLM`, `HKCU` and
  the reader's hive (`HKU\<reader SID>`) before every run and aborts if any of `AlwaysInstallElevated`,
  `EnableUserControl`, `DisableLUAInRepair`, `SecureRepairPolicy`, `SecureRepairAllowlist`/`SecureRepairWhitelist`,
  `AllowLockdownBrowse`/`Media`/`Patch`, `DisableRollback` or `Logging` is present; it records the `msi.dll` version and
  the OS UBR in the result JSON. *Verify:* wrapper tests with an injected policy reader; -WhatIf output. *Source:*
  MSI-C1.
- [ ] **SG2-40** The staged wrapper accepts a `-ReaderSid` of the form `S-1-5-21-…` or `S-1-12-1-…` with four canonical
  32-bit parts only (`Test-PerfyReaderSidShape`); runs `%SystemRoot%\System32\msiexec.exe` on the package in the
  staging folder (never the repository, `target\` or Downloads) with
  `/qn /norestart /l*vx <staging>\results\msi-<op>.log`, `READER_SID=<sid>`, `ADDLOCAL=` and, with the Broker feature,
  `RMSDK_DIR=` or `PAWNIO_DIR=`; accepts exit codes 0 and 3010 only. *Verify:* wrapper review; -WhatIf tests. *Source:*
  MSI research.

Agent stub and autostart:

- [ ] **SG2-41** The agent exits at start unless its token user is the configured reader and `TokenElevation` is 0;
  the supervisor restarts a crashed worker with backoff and needs no new privilege; agent and UI exit cleanly on
  `WM_QUERYENDSESSION` / `WM_ENDSESSION` (`ENDSESSION_CLOSEAPP`) and on the collector's maintenance-stop notice.
  *Verify:* agent tests (non-reader session, elevated start, kill test). *Source:* MSI research, LP-5 (adapted).
  M4a status (code done, M4a.1): reader and elevation checks (`checks` unit tests;
  `hw_the_installed_settings_accept_this_user_as_a_reader` against the installed key), a denied pipe is retried while
  the start check still passes (`os_a_denied_open_by_a_reader_is_retried_until_the_pipe_is_served`) and ends the agent
  with exit `REFUSED` (5) without restart when it fails
  (`os_a_denied_open_ends_the_agent_when_the_start_check_fails_again`), restart of a killed worker
  (`os_the_supervisor_restarts_a_killed_worker`, under 5 s), end of session, `CLOSEAPP` and `WM_CLOSE` (`perfy-agent`
  `tests/agent.rs`), `Shutdown{Maintenance}` ends the worker (`os_a_maintenance_notice_ends_the_worker`). Not done: the
  collector never sends `Maintenance` (it cannot tell an MSI upgrade from a stop; Restart Manager's `WM_CLOSE` covers
  the upgrade, MSI-T14), the elevated start (needs an elevated token: staged), and a check that the worker's token has
  no privilege beyond the supervisor's (same token by construction: `CreateProcess` without a token).
- [ ] **SG2-42** The MSI-T plan ([../dev/msi-tests.md](../dev/msi-tests.md), MSI-T1 to MSI-T29; SG2-43 onwards for T1
  to T15) is implemented, and the test-only package variant used by MSI-T3 is rejected by the release lint. *Verify:*
  test list; lint run on the test variant. *Source:* MSI-T3.

Post-install verification (M3b.7, results appended to the SG2 report):

- [ ] **SG2-43** MSI-T1: the staged install exits 0; the log shows the custom-action DLL loaded from the expected
  location (`C:\Windows\Installer\`, for the Binary-table DLL as built) *(unverified until this run)*; the
  event-source key exists; ProgramData owner and SDDL are as specified. *Verify:* verbose log;
  `(Get-Acl -LiteralPath 'C:\ProgramData\Perfy').Sddl`; `reg query`. *Source:* MSI-T1.
- [ ] **SG2-44** MSI-T2: a quiet install without `READER_SID`, a declined UAC prompt, and a standard user with
  `ALLUSERS=""` or `MSIINSTALLPERUSER=1` each fail closed and leave no service, membership, Run value or root. A
  double-clicked first install takes the signed-in user as the reader and succeeds after UAC consent (DEC-194,
  MSI-T18). *Verify:* test logs. *Source:* MSI-T2 (adapted).
- [ ] **SG2-45** MSI-T3 (injected final failure exits 1603 and restores the pre-state, on a clean machine and over an
  existing install), MSI-T4 (major upgrade keeps data, reader and memberships; the old product's unconfigure action
  does not run) and MSI-T5 (downgrade refused). *Verify:* test logs and state diffs. *Source:* MSI-T3 to MSI-T5.
- [ ] **SG2-46** MSI-T6: a standard user's `msiexec /fa {ProductCode} /qn` exits 0 with no UAC, no Perfy custom
  action in the verbose log, MsiInstaller event 11728 logged, configuration, ACLs and service configuration unchanged;
  variants: `REINSTALLMODE=vamus` with the source present (files identical), source deleted (1612), modified package at
  the recreated source path (refused, nothing changed). *Verify:* test logs. *Source:* MSI-T6.
- [ ] **SG2-47** MSI-T7 to MSI-T9: standard-user maintenance and repair with `READER_SID`, `INSTALLFOLDER` or
  `TARGETDIR` log "Ignoring disallowed property" for each and change nothing; with `PERFY_RECONFIGURE` or
  `PERFY_PURGE`, which are secure properties (SG2-18), `PerfyRefuseStandardUserChange` (User Account Control off) or
  the engine's error 1730 (on) ends the run and nothing changes; standard-user `msiexec /x` is refused (MSI-T8); standard-user `FILEADDLOCAL`, `ADDLOCAL=ALL`, `TRANSFORMS`
  and `PATCH` attempts add no service, membership, file or configuration (MSI-T9). *Verify:* test logs. *Source:* MSI-T7
  to MSI-T9.
- [ ] **SG2-48** `sc.exe qprivs Perfy` lists only SeChangeNotifyPrivilege, and the doctor's live token dump of the
  collector shows no SeImpersonatePrivilege (its presence fails the gate). *Verify:* command output. *Source:* LP-2,
  V6.
- [ ] **SG2-49** `sc.exe qsidtype Perfy` = UNRESTRICTED; `sc.exe showsid Perfy` =
  `S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743`; `sc.exe sdshow Perfy` = the service SDDL of SG2-27
  (no CR, SW or write rights for IU and SU). *Verify:* command output. *Source:* LP checklist, ADV-08.
- [ ] **SG2-50** `sc.exe qfailure Perfy` shows RESTART only (5 s, 30 s, 60 s; reset 86400 s) with no command and no
  reboot; `sc.exe qfailureflag Perfy` shows non-crash failures enabled; `sc.exe qc Perfy` shows the quoted
  `C:\Program Files\Perfy\` path, automatic start and `NT SERVICE\Perfy`. *Verify:* command output. *Source:* ADV-08,
  MSI tooling.
- [ ] **SG2-51** `NT SERVICE\Perfy` is a member of S-1-5-32-558, of S-1-5-32-559 only with FrameTiming, and never of
  Administrators. *Verify:* membership by SID, for example `Get-LocalGroupMember -SID S-1-5-32-558` in Windows
  PowerShell. *Source:* LP-1.
- [ ] **SG2-52** MSI-T10/T11: ProgramData planting by a standard user before install, as separate cases (pre-created
  folder with a held WRITE_DAC handle, junction, hard link to a protected file, planted `config.toml`, re-creation race
  loop): the old root is quarantined untouched, the new root is correct, nothing outside is touched, and the held handle
  cannot affect the new root. This expectation holds for a held handle that shares delete. A handle on the root
  without `FILE_SHARE_DELETE`, a file held open inside the root, or more than three re-creations make the quarantine
  fail: the install fails with 1603, the planted root is untouched and nothing is created (SG2-F06, accepted under
  AR7, DEC-88). *Verify:* test results. *Source:* MSI-T10/T11,
  ADV-04.
- [ ] **SG2-53** MSI-T12/T13: uninstall keeping data, then with purge: no service, membership of the service SID, Run
  value, event source, ARP entry, cached package or setup journal remains; a junction planted in `data\` leaves its
  target intact; a tampered root makes purge refuse. *Verify:* test results. *Source:* MSI-T12/T13.
- [ ] **SG2-54** MSI-T14: an upgrade while the agent and UI run closes both, exits 0 (or a documented 3010), and
  nothing is restarted elevated or as another account; MSI-T15: an ETW process trace (Microsoft-Windows-Kernel-Process)
  during MSI-T1, T4, T6 and T12 shows no child of `msiexec` other than its custom-action servers, and no window owned by
  SYSTEM or the system-managed admin account in the user session. *Verify:* test results and traces. *Source:*
  MSI-T14, MSI-T15.
  Agent part, M4a status: the supervisor and the worker close on `WM_CLOSE` and `ENDSESSION_CLOSEAPP` with exit 0, the
  supervisor also closes its worker (`os_closing_the_supervisor_closes_its_worker`); the upgrade itself (MSI-T14 with
  the agent running) needs the staged install.
- [ ] **SG2-55** Agent kill test: the agent is back within 2 min; `perfy` reports `NoAgentInSession` when it is absent
  and offers to start it. *Verify:* V6 test result. *Source:* LP-5 (adapted), V6.
  M4a status: console-host form passes (a killed worker is back and connected in under 5 s; `Status.no_agent_in_session`
  follows the console session's agent, `os_an_agent_is_identified_by_its_pipe_client_and_counted_in_status`). Needs
  the staged install for the service form, and the UI (M5) for "offers to start it"; killing the supervisor itself
  leaves no agent until the next logon or the UI's start action.
- [ ] **SG2-56** During the first 24 h after the install, no Perfy process opens a network endpoint or performs a DNS
  lookup. *Verify:* V6 run record (endpoint and DNS observation filtered to Perfy PIDs). *Source:* ADV threat-model
  checklist, V6.

## 6. SG3a Before the first agent run with vendor DLLs (M4a)

- [ ] **SG3a-01** ADLX: System32 `amdadlx64.dll` is verified per [threat-model.md](threat-model.md) §9.4 and loaded
  by full path with `LoadLibraryExW(LOAD_LIBRARY_SEARCH_SYSTEM32)`;
  `ADLXInitialize`/`ADLXTerminate` are resolved by Perfy; ADLX and ADL DLLs are accepted only with a catalog signature
  by Microsoft Windows Hardware Compatibility Publisher and a version inside the accepted window (SG3a decision D1,
  [threat-model.md](threat-model.md) §12.4). *Verify:* tests: catalog-signed DLL accepted; unsigned copy, wrong
  FileVersion and user-writable folder refused. *Source:* DEP-6, V3 M4.
- [ ] **SG3a-02** The `amd-adlx` commit is unchanged since its audit or re-audited; `AdlxHelper` is not referenced.
  *Verify:* `Cargo.lock` SHA; `cargo xtask check`. *Source:* DEP-6, DEP checklist.
- [ ] **SG3a-03** Hardware series are used only from the active console session's agent, and each GPU's edge
  temperature is cross-checked against its D3DKMT temperature (the check of the usage against the PDH engines is
  deferred, DEC-100 item 6); while they disagree, every value of that GPU is written invalid, so advice does not use
  it; data from other sessions is ignored. *Verify:* tests with a fake agent in another session and with diverging
  values. *Source:* ADV-09.
- [ ] **SG3a-04** Privacy: foreground app = image name only (no window title); the input-idle state is reduced to the
  Interactive flag (raw times not stored); BitLocker state comes from the shell property
  `System.Volume.BitLockerProtection` (no WMI, no admin). *Verify:* code review; stored-record test. *Source:* ADV-03,
  LP-6.
- [ ] **SG3a-05** The agent's mitigation subset is set and verified; the agent imports only System32 DLLs, no VC
  runtime DLL (DEC-186) and no network DLL. *Verify:* `Get-ProcessMitigation -Id <agent PID>`; `cargo xtask hardening`.
  *Source:* LP-3, DEP-7.
- [ ] **SG3a-06** ADL PMLog bindings are written from AMD's MIT headers only; no other AMD header is committed.
  *Verify:* `xtask licence`. *Source:* detailed plan §2.

## 7. SG3b Before the first broker install (M4b)

- [ ] **SG3b-01** Broker pipe: owner SYSTEM, DACL SYSTEM + `NT SERVICE\Perfy` only; the broker parses only a
  fixed-size Hello and checks the client SID through a checked impersonation and `RevertToSelf`; records have a fixed
  layout and are validated by the collector. *Verify:* code review; broker pipe tests. *Source:* ADV threat-model
  checklist.
- [ ] **SG3b-02** The collector, as broker client, uses identification-level SQOS, requires owner `S-1-5-18` and a
  server PID equal to `QueryServiceStatusEx(PerfyBroker).dwProcessId`; a squatted broker pipe is refused; the broker
  pipe accepts only the service SID. *Verify:* V3 M4 tests. *Source:* LP-6, ADV-02.
- [ ] **SG3b-03** `sc.exe qprivs PerfyBroker` lists only SeChangeNotifyPrivilege; `sc.exe sdshow PerfyBroker` equals
  the service SDDL of SG2-27; `sc.exe qfailure PerfyBroker` is RESTART only; the doctor's token dump shows no
  SeImpersonatePrivilege in the broker, and only SeChangeNotifyPrivilege in the helpers. *Verify:* command output.
  *Source:* LP-2, LP checklist.
- [ ] **SG3b-04** Helpers get explicit-descriptor anonymous pipes, a handle list with only the pipe ends, a job
  (KILL_ON_JOB_CLOSE, ACTIVE_PROCESS = 1, 256 MiB, DIE_ON_UNHANDLED_EXCEPTION, CPU-rate cap) and the mitigation matrix
  of [threat-model.md](threat-model.md) §9.6; no strict CFG, CET strict, block-non-CET or block-non-Microsoft on
  the helpers. *Verify:* `Get-ProcessMitigation -Id <helper PID>` matches the matrix; job query in a test. *Source:*
  LP-3, ADV threat-model checklist.
- [ ] **SG3b-05** The broker sets its own mitigations first (MicrosoftSignedOnly, dynamic code prohibited, extension
  points disabled, image-load policy, strict handle checks, font disable, RedirectionTrust enforce); it imports no
  `user32`, `gdi32` or `win32u` and does not disable Win32k (its helpers would inherit it: SG3B-F02). *Verify:* `Get-ProcessMitigation -Id <broker PID>`;
  `cargo xtask hardening` imports. *Source:* LP-3.
- [ ] **SG3b-06** The per-file SHA-256 allow-list for the allow-listed Ryzen Master Monitoring SDK build is pinned at
  this gate (signer Advanced Micro Devices), and the loader of SG1-10 is used on every SDK file, dependencies first.
  *Verify:* allow-list file review; loader tests on the installed SDK. *Source:* ADV-06, LP-7.
- [ ] **SG3b-07** The rmsdk helper refuses to start when the allow-listed driver service is not RUNNING; the SCM
  service list is unchanged after SDK initialisation; a simulated side effect disables rmsdk; a helper crash restarts
  the helper. *Verify:* V3 M4 tests; elevated test results. *Source:* LP checklist, V3.
- [ ] **SG3b-08** No Perfy process opens a network endpoint or performs a DNS lookup during helper start. *Verify:*
  network and DNS observation during the first staged broker run. *Source:* LP checklist, V6.
- [ ] **SG3b-09** Broker packaging passes the SG2 lint items for its components (`ServiceInstall` LocalSystem only for
  `PerfyBroker`, service SDDL, no custom action on repair) and the MSI-T suite for adding and removing the broker,
  including MSI-T9 (a standard user cannot add it). *Verify:* lint and test results. *Source:* MSI research,
  MSI tooling **(M3b)**.
- [ ] **SG3b-10** `RMSDK_DIR` (stored as `RmsdkDir`) is written only by the staged install into admin-only settings and
  read from there; no environment variable is consulted. *Verify:* code review; settings ACL. *Source:* ADV-05.

## 8. SG4 Before the first PresentMon run in the service (M8)

- [ ] **SG4-01** The bundled PresentMon 2.6.0 console exe (2.5.1 until item 357; MIT; bundling approved) is
  hash-pinned and verified on a held handle (signer Intel) and started through `lpApplicationName` with fixed arguments
  `--process_id <foreground PID>`, `--output_stdout`, `--session_name Perfy_PM`, `--stop_existing_session`,
  `--qpc_time`; never `--restart_as_admin` or `--process_name`; `PATH=%SystemRoot%\System32;%SystemRoot%`, the install
  folder as working folder, a handle list, a job and mitigations. *Verify:* code review; staged PresentMon run.
  *Source:* ADV threat-model checklist, LP-6.
- [ ] **SG4-02** The parser drops and counts rows with a wrong column count or non-numeric fields, joins rows to the
  collector's (PID, CreateTime) snapshot (the key is confirmed on a fresh snapshot before each start, and before rows
  are handed over on a snapshot taken after they were read, SG4-F02) and ignores PresentMon's process names; it is fuzzed. *Verify:* parser tests
  on captured output; fuzz results. *Source:* ADV-10, LP-6.
- [ ] **SG4-03** Performance Log Users blast radius reviewed: `NT SERVICE\Perfy` is in S-1-5-32-559 only while
  FrameTiming is installed; turning FrameTiming on or off (an admin feature change) adds or removes the membership by
  SID and restarts the service; a standard user cannot change it (MSI-T9). *Verify:* membership by SID before and after
  the feature change; MSI-T9. *Source:* LP-1, ADV threat-model checklist, MSI tooling.
- [ ] **SG4-04** Only the session `Perfy_PM` is created or stopped; `--stop_existing_session` affects only that name
  (AMD's `RSXTraceSession` untouched). *Verify:* `logman query -ets` before and after a run. *Source:* detailed plan
  §3.1.
- [ ] **SG4-05** DD2 is answered and recorded (keep or remove the user's Performance Log Users membership).
  *Verify:* [../decisions.md](../decisions.md). *Source:* LP open question, DD2.

## 9. SG5 Before the first PawnIO run (M9)

- [ ] **SG5-01** The non-admin collector cannot open the PawnIO device; if it can, the warning
  `PawnIoExposedToNonAdmins` appears and this gate stays blocked until PawnIO is reinstalled without that option.
  *Verify:* exposure check in doctor (M9.16) and at collector start. *Source:* ADV-11.
- [ ] **SG5-02** Buses are touched only under the real `Global\Access_*` mutexes; missing ones
  (`Global\Access_{ISABUS.HTP.Method,SMBUS.HTP.Method,PCI}`) are created by the broker with
  `D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)` and their handles kept; a timeout gives Contended and skips the cycle;
  `WAIT_ABANDONED` re-initialises the device. *Verify:* code review; PawnIO tests with real mutexes on hardware.
  *Source:* ADV-11.
- [ ] **SG5-03** No hardware write beyond the register selections that reading needs (the table of
  `pawnio_calls.rs`, security-architecture.md §7); no SPD5118 page register write and no SPD/EXPO read (DEC-105 Q3);
  no SMU command; no fan control; no driver installation. *Verify:* code review of every IOCTL and module call.
  *Source:* ADV-11, detailed plan §3.10, DEC-105.
- [ ] **SG5-04** Injected mutex names are used only with a fake bus, never on real hardware. *Verify:* test review.
  *Source:* ADV-11.
- [ ] **SG5-05** PawnIOLib and the modules are verified per [threat-model.md](threat-model.md) §9.4 (signer namazso);
  the official signed modules are unmodified and shipped with their LGPL text; the PawnIO helper uses the same
  privilege removal, job and mitigations as the rmsdk helper. *Verify:* loader tests; `xtask licence`;
  `Get-ProcessMitigation`. *Source:* ADV-06, LP-3.
- [ ] **SG5-06** Nothing is sent to the AIO cooler in v1 (DEC-105 Q6): the agent's cooler source reads passively; the
  HID handle is read-only and there is no cooler command encoder (DEC-107 D4). *Verify:* source scan of the agent
  and `perfy_win::hid` (`the_agent_and_the_hid_layer_never_write_to_a_device`);
  `the_cooler_module_has_no_output_encoder`. *Source:* V3, DEC-105, DEC-107.

Diff-review scope of SG5 (track PawnIO, M9.1-M9.10 from main 2ec213e, and the DEC-105 follow-up M9.12-M9.20;
security-architecture.md §12 major-change trigger: a new privileged helper, new vendor code, a wire change, an
installer change):

| Area | Files | What to check |
|---|---|---|
| Pins and supply chain | `crates/perfy-broker/src/broker/pins.rs`, `xtask/src/pawnio.rs`, `xtask/src/licence.rs`, docs/security/dependencies.md §11.2, tools.md | hashes against the release asset and the installation; the module names refused in the repository; the cooldown |
| Vendor FFI (unsafe) | `crates/perfy-broker/src/pawnio.rs` | the four export signatures against `PawnIOLib.h`; buffer lengths; one `execute` call site; handle closing |
| Call allow-list | `crates/perfy-broker/src/broker/pawnio_calls.rs` | every call against the module sources (tag 0.2.11): no write beyond the listed index and page selections; the SMN and SPD address sets |
| Helper sequence | `crates/perfy-broker/src/broker/pawnio_helper.rs` and its tests | order (privileges, loader, module files, mutexes, executors, detection); sessions; waits; fuse; side-effect checks; exit paths; nothing reaches the device before the module files and mutexes are verified |
| Supervision and host | `crates/perfy-broker/src/broker/supervisor.rs` (source parameter; a helper's `Starting` detail published, M9.17), `host.rs` (second supervisor, bus mutex creation and descriptor, console options and board print), `settings.rs` (`PawnioDir`, `PawnioDisabled`) | that the rmsdk behaviour is unchanged; mutexes created only when PawnIO is configured; the descriptor |
| OS FFI (unsafe) | `crates/perfy-win/src/busmutex.rs`, `exposure.rs`, `hid.rs`, `cpu.rs` (`identity`) | handle ownership, waits, overlapped reads cancelled and completed before return, no write call in `hid.rs` |
| Wire | `crates/perfy-wire/src/broker.rs` (protocol 2, board records), `crates/perfy-wire/src/agent.rs` (agent protocol 2, cooler messages) | canonical decoding, ranges, campaigns |
| Collector | `crates/perfy-collector/src/broker_client.rs`, `agent_hub.rs`, `agent_cooler.rs`, `service.rs`, `doctor.rs` and `main.rs` (the injected exposure check, M9.16) | untrusted values, freshness, the exposure check placement; doctor opens the device once as the user, closed at once, no I/O control |
| Agent | `crates/perfy-agent/src/cooler.rs`, `main.rs`, `xtask/src/hardening.rs` (agent imports `hid.dll`, `cfgmgr32.dll`) | no write to the cooler; backoff |
| Decoders | `crates/perfy-model/src/board.rs` | register layouts against LibreHardwareMonitor and Linux k10temp/spd5118 (read as references); ranges |
| Installer (M9.13) | `installer/perfy.wxs` (`PAWNIOFOLDER`, `PawnioModules`, the `SetPerfyBrokerOn` value), `crates/perfy-broker/src/setup/jobs.rs` (`pawnio_dir`, `broker_on`, `broker_off` and their rollbacks), `setup/plan.rs` (`PAWNIO_DIR`), `crates/perfy-broker/src/msi_lint/rules.rs`, `installer/expected/tables.txt`, `xtask/src/msi.rs` (`bundle_pawnio`, `--pinned`) | `PAWNIO_DIR` validated before any write and only the pinned folder accepted; `PawnioDir` journaled, rolled back and removed at broker off; the module bytes equal the pins at build and in the packed payload |
| Staged steps (M9.12, M9.14, M9.19) | `scripts/admin/PerfyAdmin.psm1` (`Get-PerfyMsiexecArgument -PawnioDir`, `Get-PerfyExpectedFile`, `Get-PerfyFileProblem`, the installed-state checks, `Invoke-PerfyMsiUpgradeStep -WithPawnio` and `-BrokerService`, `Invoke-PerfyStagedTask -OutputFile` and `-While`, the region "M9 staged PawnIO batch"), `scripts/admin/steps/msi-upgrade.ps1`, `msi-upgrade-pawnio.ps1`, `m9-pawnio-batch.ps1`, `scripts/dev/pawnio-batch-precheck.ps1` | the staged-flow rules (security-architecture.md §8): preconditions before any write; nothing run outside System32 or the staging folder; System32 `cmd.exe` only to redirect output, with every cmd.exe metacharacter refused; bus mutexes opened for READ_CONTROL only; test seams refused when elevated; listings reduced to differences |

The step script of the staged batch (security-architecture.md §6.2) is written (M9.19,
`scripts/admin/steps/m9-pawnio-batch.ps1` over `Invoke-PerfyPawnioBatchStep`) and is audited with this review
before the first PawnIO run (DEC-105 Q4); the installed broker gets `PawnioDir` only afterwards, through
`msi-upgrade-pawnio`.

## 10. SG6 Before production use of v1 (M10) and before any publication

- [ ] **SG6-01** Full `security-audit` of the repository; the threat model is refreshed; every earlier finding is
  closed or accepted in writing. *Verify:* SG6 report. *Source:* approved plan §4.8.
- [ ] **SG6-02** The sanitize module is fuzzed (at least 10^6 cases); CSV, Markdown, CLI and log injection tests
  pass; Application-log signals are advisory only (System log for WHEA-Logger 18/19/47, Kernel-Power 41, BugCheck
  1001). *Verify:* `slow` tier results; advice rule tests. *Source:* ADV-10, ADV threat-model checklist.
- [ ] **SG6-03** All decoder campaigns are rerun (wire, config subset, CustomActionData, SID parser, PresentMon
  rows). *Verify:* `slow` tier results. *Source:* V9, MSI-C18.
- [ ] **SG6-04** Dropped for V1 (DEC-148 item 1, 2026-10-14): Perfy writes no BitLocker helper and doctor has no
  BitLocker check; D1's action tells the user to keep the recovery key at hand and suspend BitLocker for one reboot,
  and no shipped text names a script that does not exist (BC-2400). *Verify:* `perfy-analyze`
  `advice::rules::tests::d1_advises_an_update_when_the_bios_is_older_than_the_facts` and
  `every_script_a_shipped_text_names_exists`. *Source:* ADV threat-model checklist (the script and the doctor check
  it asked for); DEC-148.
- [ ] **SG6-05** `cargo xtask hardening` passes on every release exe and on the custom-action DLL; `Get-ProcessMitigation -Id`
  matches the matrix for every Perfy process. *Verify:* command output; the result JSON of the staged install or upgrade
  (steps `collector-mitigations`, `broker-mitigations` and the helper and PresentMon records); the output of
  `scripts/dev/process-mitigations.ps1` for the agent and the window (SG6D-F05). *Source:* LP checklist, V9.
- [ ] **SG6-06** Uninstall cleanliness: no service, Run value, event source, Exploit-protection entry, reader setting,
  membership of the service SID, staging folder, pipe, ETW session, ARP entry, cached package or setup journal remains;
  ProgramData is kept unless purged. *Verify:* MSI-T12/T13 rerun on the release package: the step `machine-state` of
  the uninstall's result JSON (`Get-PerfyRemovedStateProblem`: services, memberships, `HKLM\SOFTWARE\Perfy`, Run
  value, both event sources, install folder, products, Exploit-protection entries, `Perfy.` pipes, `Perfy_PM`, ARP
  entries, registered and left cached packages, staging folders older than 7 days, data root; SG6D-F06; the staging
  folders by the cleanup's rule, owned by Administrators or SYSTEM and aged by creation time, a staging name another
  account created recorded and not judged, and a listing that failed a problem: R474-F2, R474-F8). *Source:* ADV
  threat-model checklist, MSI-T12/T13.
- [ ] **SG6-07** The full MSI-T suite ([../dev/msi-tests.md](../dev/msi-tests.md), MSI-T1 to MSI-T29) passes on the
  release package. *Verify:* test results. *Source:* MSI research.
- [ ] **SG6-08** Machine facts re-verified: service SID constants (`sc.exe showsid`), PATH ACLs, KnownDLLs and VC
  runtime, Administrator protection state, Windows Installer policies, `msi.dll` version. *Verify:* the commands and
  a pass or a failure in the report, never the values of the PC (AGENTS.md section 8); [threat-model.md](threat-model.md) §11 updated. *Source:* ADV threat-model checklist.
- [ ] **SG6-09** V6: no network endpoint and no DNS lookup by any Perfy process for 24 h; the soak of DEC-141 (about
  2 h, M10-soak.md) passes, with its passive checks after the first night and after three days (amended by DEC-148
  item 3; the 72 h soak was replaced). *Verify:* the run records; the summary of `scripts/dev/network-watch.ps1`: 24 h
  covered by one run without a gap or a restart, every endpoint and DNS read successful and no DNS event lost, no TCP
  or UDP endpoint of a Perfy process, the DNS Client operational log enabled for the whole watch (staged steps
  `dns-log-enable` and `dns-log-disable`, which restores the state recorded before the watch), its events naming their
  querying processes, and no query by any Perfy process seen during the watch (SG6D-F08). *Source:* V6, DEC-141,
  DEC-148.
- [ ] **SG6-10** Leakcheck covers the repository, the MSI's exported tables, its summary information and its payload
  (local paths in build artifacts and panic messages). *Verify:* `cargo xtask leakcheck --artefacts
  target\msi\perfy-<version>-x64.msi` (the package read stream by stream, its cabinet expanded; SG6D-F09), which
  `cargo xtask msi` also runs in its step 7 and fails on (SG6D-F11: the release builds remap the profile and
  repository paths). *Source:* MSI tooling, V8.
- [ ] **SG6-11** Only once packages are signed (MSI-S1; they are not, DEC-264): every PE file, the custom-action DLL and the MSI are signed with SHA-256
  and an RFC 3161 timestamp; `signtool verify /pa /all /tw /v` is clean; manifest hashes are recomputed after signing;
  the signing key is not on a disk readable from the developer session; no self-signed root is added to the machine.
  *Verify:* signtool output; procedure record. *Source:* MSI-S1.
- [ ] **SG6-12** Publication only: the licence scan passes, which also compares `THIRD-PARTY-NOTICES.txt` (the font
  licences included) with what the package ships; every file that `installer/perfy.wxs` installs is Perfy's own or is
  named there; the commit author addresses in the history are reviewed (GitHub noreply address if the user provides one).
  *Verify:* `cargo xtask licence`; xtask test `every_file_the_package_installs_is_perfys_own_or_is_named`;
  `git log --format='%ae' | sort -u` reviewed by the user. *Source:* DEP-4, approved
  plan §8.

## 11. Major-change trigger (diff review)

Any change in one of these areas gets a `security-review` of its diff before it runs elevated or as a service, with
the result written to `audits/`:

- privileged code: `perfy-collector`, `perfy-broker` and its helpers and shim, and every crate they link (`perfy-ipc`,
  `perfy-wire`, `perfy-win`, `perfy-store`, `perfy-collect`, `perfy-model`, `perfy-replay`, `perfy-analyze`), the
  custom-action DLL (target `perfy_setup` of `perfy-broker`), the PresentMon handling;
- the wire format, pipe names or pipe SDDL;
- permissions: any SDDL string, DACL, privilege list, group membership, mitigation policy or job limit;
- the installer: MSI authoring, custom-action code, golden table files, the MSI build tool or its version, the staged
  wrappers and every admin script (`scripts/admin/**`, `PerfyAdmin.psm1`);
- dependencies: `Cargo.lock`, `.cargo/config.toml`, `deny.toml`, `supply-chain/**`, tool versions, and the vendor
  allow-lists (hashes, versions, signers).

Diff review items:

- [ ] **MC-01** The diff (`git diff --stat <base>..HEAD`) is mapped to the threat-model sections it touches.
  *Source:* approved plan §4.8.
- [ ] **MC-02** New or changed `unsafe` blocks are listed, each with its `// SAFETY:` justification. *Source:* G-06.
- [ ] **MC-03** New or updated crates satisfy the allow-list, cargo-vet, cargo-deny and the 14-day cooldown, and
  [dependencies.md](dependencies.md) is updated; the privileged graph is unchanged or the change is justified.
  *Source:* DEP-2, DEP-9.
- [ ] **MC-04** Changed SDDL, privileges, memberships or mitigations come with updated DACL tests and `sc.exe`
  goldens. *Source:* LP-2, ADV-02.
- [ ] **MC-05** Wire-format changes bump the protocol version, update the golden byte snapshots and rerun the
  campaigns for the changed messages. *Source:* DEP-8.
- [ ] **MC-06** Installer changes: the golden table diff is reviewed line by line, the condition truth table is
  rerun, and MSI-T1, T4, T6, T7 and T12 are rerun before the next staged install. *Source:* MSI research.
- [ ] **MC-07** Admin-script changes follow the staged-flow rules and pass their -WhatIf tests and the PowerShell
  checks. *Source:* ADV-01.
- [ ] **MC-08** Vendor allow-list changes record the new hash, version and signer evidence. *Source:* ADV-06.
- [ ] **MC-09** [threat-model.md](threat-model.md) is updated when an asset, boundary, threat or accepted risk
  changes. *Source:* approved plan §4.8.

## 12. Source items superseded or adapted

The four source checklists are fully covered above, except for these items, which the approved plan changed:

| Source item | Change | Covered by |
|---|---|---|
| LP checklist: logon task XML (GroupId S-1-5-32-545, LeastPrivilege, PT0S, Priority 4, Parallel, RestartOnFailure PT1M/999); ADV checklist: task with RunLevel LUA and the reader principal | the approved plan starts the agent from an HKLM Run value with a supervisor | SG2-28, SG2-41, SG2-55 |
| ADV checklist: "no `--dev-path`"; plan V6 `--install` registration | services are registered by the MSI only | SG2-11, SG2-25 |
| ADV checklist: purge with Rust `remove_dir_all` | purge becomes a custom action with handle-based deletion that never follows links (same intent) | SG2-24, SG2-35, SG2-53 |
| MSI-C4 "exactly one Feature"; MSI-C10 "no LocalSystem service in perfy.msi" | the approved plan has Core, FrameTiming and Broker features; as built, the broker is a feature, and MSI-T9 decides whether it moves to a separate package (architecture.md §9 item 3) | SG2-19, SG2-25, SG3b-09 |
| MSI-C13 "no Run/RunOnce" | exactly one approved HKLM Run value is allowed | SG2-28 |
| MSI tooling: `READER_SID` with `Secure='yes'`, persisted by a registry search; immediate `ValidateReader` custom action | not adopted: the MSI security rules (never secure, written only by the deferred action, no immediate DLL custom action) prevail; as built at M3b.14 | SG2-18, SG2-21, SG2-28, SG2-33 |
| MSI tooling: logon task created by the custom action | superseded by the HKLM Run value | SG2-28 |
| MSI tooling: `MsiServiceConfig*` replaced by a custom action | as built: `MsiServiceConfig` for privileges, SID type, preshutdown and the failure-actions flag; failure actions by the custom action with read-back; the verified end state is the same | SG2-26, SG2-48 to SG2-50 |
| MSI-C5 "Binary table holds only the CA DLL"; MSI-C6 types 3073/3329/3585; MSI-T1 "CA DLL under `C:\Windows\Installer\`" | the approved plan ran the custom actions from the install folder (types 3089/3345/3601, derived); as built, the DLL is in the Binary table (types 3073/3329/3585), because the commit-time purge runs after RemoveFiles (architecture.md §9 item 1) | SG2-20, SG2-21, SG2-43 |
| MSI-C3/C8 `PERFY_RECONFIGURE` and `PERFY_FRAMETIMING` | the approved plan toggles FrameTiming as a feature; as built, the conditions use the feature states plus `PERFY_RECONFIGURE="1"` for maintenance and still exclude `REINSTALL` | SG2-23, SG4-03 |

## 13. CP.2 Before IntelMSR is pinned and run

The gate of compatibility phase CP.2 ([../design/compatibility.md](../design/compatibility.md) §7) for the IntelMSR
lane of the PawnIO helper ([../design/cpu-support.md](../design/cpu-support.md) §4.2 and §9.2). It runs before the
IntelMSR module gets its pin and before any staged batch runs the lane on an Intel machine. Its items come from the
N3 reviews of 2026-10-15 ([audits/N3-review-2026-10-15-intel-msr.md](audits/N3-review-2026-10-15-intel-msr.md),
[audits/N3-review-2026-10-15-bfollow.md](audits/N3-review-2026-10-15-bfollow.md)) and next step 66; CP2G-12 and the
N3F-F05 part of CP2G-07 from the review of that work (N4-BRK-04). The module and
driver items (CP2G-01 to CP2G-06) are read in the sources of the release to be pinned, and each answer is recorded
with its source (file, line, tag) in the gate's report; the machine checks need an Intel machine (C-D6: a tester,
or a paid session that the user approves).

- [ ] **CP2G-01** The IntelMSR module source of the release to be pinned has `ioctl_read_msr` with one input (the
  MSR address) and one output (the value), as `Call::ReadMsr` encodes it (`pawnio_calls.rs`). *Verify:* module
  source at the release tag; `intel_msr_calls_are_reads_of_the_seven_addresses_only`. *Source:* N3B-F10 item 1, T5.
- [ ] **CP2G-02** `RDMSR` runs on the calling thread's processor: neither the module nor the driver sends an
  inter-processor interrupt or changes the thread's affinity. *Verify:* module and driver sources; on the Intel
  machine, two cores under different loads report different 0x19C readouts. *Source:* N3B-F10 item 2.
- [ ] **CP2G-03** An address filter of the module's own, if it has one, admits the seven addresses (0x198, 0x19C,
  0x1A2, 0x1B1, 0x606, 0x610, 0x64F). *Verify:* module source. *Source:* N3B-F10 item 3.
- [ ] **CP2G-04** The module's initialisation and its close write no port, no PCI register and no MSR, so loading
  and closing it without a bus mutex is safe (`Module::bus` is `None`, `close_under_mutex`). The answer also decides
  whether a failed IntelMSR load keeps ending the helper or leaves the lane absent while the board sensors continue.
  *Verify:* module source. *Source:* N3B-F10 item 4, N3B-F03 open question 2.
- [ ] **CP2G-05** A `RDMSR` that faults (#GP, an MSR the model lacks) returns an error to the caller and does not
  stop the machine, read at the driver's source. The error code is recorded and classified in `intel_msr.rs`: a
  #GP holds the MSR back as unsupported until `Resume`, any other error follows the growing hold-back
  (`intel_msr::hold_back`, N3F-F02). *Verify:* driver and module sources; the code in the report and its test.
  *Source:* N3B-F04, N3B-F10 item 5, N3F-F02.
- [ ] **CP2G-06** The scope of 0x64F (package or core) on Alder Lake, Raptor Lake and Arrow Lake, since the lane
  reads it on whichever processor the thread runs on; the model numbers of the list (`intel_msr::model_listed`,
  `perfy_model::board::intel_msr::LISTED_MODELS`) are checked by a facts refresh. *Verify:* the SDM or tester report
  T6; the facts refresh record (cpu-support.md §11 step 5). *Source:* N3B-F10 item 6, N3B-F04.
- [ ] **CP2G-07** The pin: the official `IntelMSR.bin` of the release by size and SHA-256 in `pins.rs` and
  `xtask/src/pawnio.rs`; the module list of the package and of the staged steps (`$script:PerfyPawnioModules` in
  `PerfyAdmin.psm1`, the installer's PawnIO modules); [dependencies.md](dependencies.md) §11.2, TM-76 and
  security-architecture.md §6 updated in the same commit; the window's pin flag for the Hardware support card
  (`perfy_model::board::intel_msr::MODULE_PINNED`) set to true, which the broker test
  `the_window_knows_whether_intel_msr_is_pinned` ties to the pin. The pin makes the `cpu.throttle` series exist, so
  N3F-F05 (the D14 Inputs line counts every second with a mask as a second "with throttle reasons") is fixed before it,
  or scheduled in the gate's report (fixed on 2026-11-01 by CP2-10). *Verify:* the pin's tests replacing
  `intel_msr_is_not_pinned_and_serves_intel_only`; `cargo xtask licence`; the MSI golden tables; N3F-F05's status.
  *Source:* N3B-F11, N3F-F05, cpu-support.md §4.4.
- [ ] **CP2G-08** The Intel start fits the supervisor's status burst, at a `Resume` too, and its devices line carries
  the problem mask (`msr=<cores>!<mask>`, sensors.md §10). *Verify:* `the_start_fits_the_supervisors_status_burst`,
  `a_resume_after_two_late_loop_statuses_fits_the_status_burst`, `the_intel_helper_start_fits_the_status_burst`,
  `the_longest_intel_devices_line_fits_a_status_detail`. *Source:* N3F-F01, N4-BRK-03, BC-2650.
- [ ] **CP2G-09** The staged Intel batch: the checks of the M9 batch assume an NCT6687D, CCDs and DIMMs
  (`Get-PerfyPawnioDeviceCheck`, `Get-PerfyPawnioPlausibilityProblem`, and `$script:PawnioGroups` without the Intel
  groups), so the batch needs an Intel variant of these checks, a selection function of its own for the `pawnio_*`
  tests, its step's name in `PAWNIO_TEST_STEPS` of `perfy-elevated-tests`, and a machine to run on (C-D6). The
  request states what runs and for how long (AGENTS.md §6). *Verify:* the step script and its `-WhatIf` behaviour
  tests; `ElevatedRunner.Tests.ps1`. *Source:* N3F-F03, N3B-F01, BC-1190.
- [ ] **CP2G-10** The test machine's hybrid layout matches its fixture (T2), and the helper's core ranks map to the
  collector's cores on that machine. *Verify:* the tester report;
  `os_the_shipped_pawnio_provider_maps_intel_core_ranks_to_this_machines_cores` run there. *Source:* cpu-support.md
  §5.1, §8.4.
- [ ] **CP2G-11** A `security-review` of the whole IntelMSR diff since the last review (MC-01 to MC-09), and a
  refreshed [threat-model.md](threat-model.md) (TM-76, TM-92). *Verify:* the report in `audits/`. *Source:*
  cpu-support.md §9.2 and §11 step 3.
- [ ] **CP2G-12** The processor check and the restore with more than 64 logical processors. (a) Settled on
  2026-11-01 by CP2-07: `current_processor` (`perfy_win::affinity`) reads the group and the number from one
  `GetCurrentProcessorNumberEx` call, as [../design/cpu-support.md](../design/cpu-support.md) §4.2 specifies
  (N3B-F07; the feature `Win32_System_Kernel`, [dependencies.md](dependencies.md) §2.3); the gate checks that it
  still does. (b) With more than 64 logical
  processors, a pin confines the thread to one processor group and the restore returns it to that group's earlier
  mask, not to a multi-group default (security-architecture.md §6.1, *inferred, unverified*): verified on such a
  machine, or accepted in writing in the gate's report. *Verify:* `perfy_win::affinity` and its tests; the
  report. *Source:* N3B-F07, N4-BRK-04, CP2-07.
