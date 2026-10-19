# SG2 audit, part C1: MSI tables, table lint, WiX build path, G-07, G-11

Reviewer C1 of the SG2 gate (before the first install of `perfy-<version>-x64.msi`). Covers the golden tables line by
line, the built package against the golden, the lint (`perfy-msi-lint`) and its use by `cargo xtask msi`, the WiX
verification and invocation, and the machine parts of G-07 and G-11.

Status: complete, 2026-10-04, repository at `2bbe1f1`; built package `perfy-0.1.83-x64.msi`, SHA-256
`6F54A50E870498AEDE2AECF373A6D79FD18F6E46F6B381E5A32879B80C0D8B43` (OUT\msi.log, `EXIT=0`).

## 1. Scope and method

- Read: AGENTS.md §6-9; gate-checklists.md §2 (G-07, G-08, G-11) and §5 (SG2-14 to SG2-42); architecture.md §7 and §9;
  tools.md; DEC-82, DEC-83; threat-model.md §8.7, §9.8; `installer/perfy.wxs`; `installer/expected/tables.txt`;
  `crates/perfy-broker/src/msi_lint/{main,model,rules,golden}.rs`; `xtask/src/{msi,tools,stage}.rs`;
  `crates/perfy-broker/src/setup/{lib,data}.rs` (CustomActionData use only).
- Built package: copied to `OUT\c1\`, opened through `WindowsInstaller.Installer.OpenDatabase(path, 0)` (read-only),
  every table rendered with the golden's masking rules (`OUT\c1-msidump.ps1`, output `OUT\c1\built-tables.txt`),
  `_Streams`, `_Storages` and summary information listed, the Binary table exported to files (`Database.Export`, no
  write to the database). SHA-256 of the copy before and after: unchanged (`6f54a50e...0c0d8b43`). No `OpenPackage`, no
  `msiexec`, nothing elevated, no network.
- G-07: `OUT\c1-g07.ps1` (Get-FileHash of the WiX tree, nupkg, cargo-nextest, cargo-deny, cargo-vet, PSScriptAnalyzer).
  G-11: `OUT\c1-g11.ps1` and `reg query` of both policy keys.
- A blind spot of the golden diff was demonstrated with a PowerShell re-implementation of `golden::diff`
  (`OUT\c1-golden-diff-demo.ps1`); the Rust lint itself was not run (no cargo builds in this review).
- No instruction-like text aimed at agents was found in the files read.

## 2. Checklist table

| Item | Result | Evidence |
|---|---|---|
| SG2-14 (table side) | pass | No ProgramData in Directory (4 rows: TARGETDIR, ProgramFiles64Folder, INSTALLFOLDER, ProgramMenuFolder; tables.txt:62-67), no CreateFolder table, File rows only in INSTALLFOLDER (tables.txt:83-88), MsiLockPermissionsEx only on ServiceInstall rows (tables.txt:167-170). `[CommonAppDataFolder]Perfy` appears only in CustomActionData setters (tables.txt:59-60). Lint: Directory/File exact sets, CreateFolder forbidden (rules.rs:40-63, 715-756). Custom-action side: other reviewer. |
| SG2-17 | pass, one gap | Built summary: Template `x64;1033`, Word Count 2 (0x8 clear, 0x2 compressed), Security 2, Page Count 500, package code `{5CEFD648-329C-45B0-97A7-48EA8112A7F2}` (OUT\c1-msidump output). Cabinet embedded (`#cab1.cab`, tables.txt:158). RemoveExistingProducts 1501 = InstallInitialize + 1 (tables.txt:101,123). Downgrade refused by `NOT WIX_DOWNGRADE_DETECTED` (tables.txt:152). Gap: "PackageCode differs from every previous build" is not checked; the lint checks the GUID shape only (rules.rs:256-261). C1-F07. |
| SG2-18 | pass | Property table is exactly 10 rows (tables.txt:183-194); `ALLUSERS=1`; `SecureCustomProperties=WIX_DOWNGRADE_DETECTED;WIX_UPGRADE_DETECTED`; no MSIINSTALLPERUSER, EnableUserControl, MsiLogging, REINSTALLMODE, READER_SID, RMSDK_DIR, PAWNIO_DIR or PERFY_*. Lint: exact property set and exact SecureCustomProperties string (rules.rs:294-326). Restart Manager left at the engine default until MSI-T14 (architecture.md:741-742). |
| SG2-19 | partial | Core attributes 24 = DisallowAdvertise (8) + UIDisallowAbsent (16), Level 1; FrameTiming 8, Level 1; Broker 8, Level 1000 (tables.txt:69-73). No Condition table. LaunchCondition has Privileged and NOT RollbackDisabled (tables.txt:149-154). "Core cannot be set absent" holds for the UI only: `REMOVE=Core` on the command line is not blocked. C1-F03. |
| SG2-20 | pass | One Binary row `PerfySetup` (tables.txt:32-34); the exported stream `PerfySetup.ibd` (414,208 bytes) has SHA-256 `834CDD19...68E79D7`, equal to `target\msi\cargo\...\release\perfy_setup.dll` and to OUT\msi.log step 3. Lint checks the same (rules.rs:414-435). The reference is the build output, not a release manifest (no manifest exists yet). |
| SG2-21 | pass | 15 rows (tables.txt:44-60); types decoded in §3.2: 51, 3073, 3329, 3585 only; no EXE, script, immediate DLL or extension action; ExtendedType empty. Lint: exact rows and allowed types (rules.rs:384-437). |
| SG2-22 | pass | No Perfy action in InstallUISequence, AdminExecuteSequence, AdminUISequence or AdvtExecuteSequence (tables.txt:3-30, 138-147). Lint rules.rs:448-459. |
| SG2-23 | textual pass; engine table not run | Textual truth table in §3.3: no Perfy action runs on REINSTALL=ALL, on maintenance with only restricted properties, or on the old-product removal of a major upgrade. The engine-evaluated table (`OpenPackage(path, 1)` + `EvaluateCondition`) is pending (architecture.md:760-761). Engine-dependent point: C1-F04. |
| SG2-24 (table side) | pass | Rollback twins one sequence number before their action: 5853/5854, 5855/5856, 5857/5858, 1903/1904 (tables.txt:107-117). PerfyPurge is type 3585 (commit) with `... AND PERFY_PURGE="1"` (tables.txt:54,115). PerfyBrokerOn has no twin (documented, architecture.md:711). Lint rules.rs:474-482, 151. Journal behaviour: other reviewer. |
| SG2-25 | pass (checklist text outdated) | `Perfy`: type 16, start 2, error control 32769 = 0x8000 Vital + 1 normal, `NT SERVICE\Perfy`, no password, Arguments `--service`, component Collector whose KeyPath is `PerfyCollectorExe` (tables.txt:40,212). `PerfyBroker`: LocalSystem, start 3, Broker component and feature only (tables.txt:39,77,211). SG2-25 says "no arguments"; DEC-82 set `--service` (decisions.md:230). C1-F08. |
| SG2-26 (table side) | pass, one wording gap | MsiServiceConfig rows (tables.txt:172-181): Event 5 = install (1) + reinstall (4); ConfigType 4 = failure-actions flag `1`, 5 = SID type `1` (unrestricted), 6 = required privileges `SeChangeNotifyPrivilege`, 7 = preshutdown `10000`. Failure actions are set by PerfyConfigure / PerfyBrokerOn with read-back (architecture.md:739-740); they are not re-applied on reinstall because no custom action runs on repair. The Argument format of ConfigType 6 (single name, no `[~]` terminator) is accepted by the engine *(unverified until SG2-48)*; a wrong result fails the install through the read-back. C1-F08. |
| SG2-27 | pass | ServiceControl: `Perfy` 163 = 0x80 delete on uninstall + 0x20 stop on uninstall + 0x02 stop on install + 0x01 start on install, Wait 1; `PerfyBroker` 162 (no start) (tables.txt:204-207). MsiLockPermissionsEx SDDL decoded in §3.2: literal SIDs, no `[`, `%`, `<`, no owner, Condition empty. No LockPermissions table. Lint rules.rs:588-663 (also refuses the aliases `SY`, `BA`, `IU`, `SU`). |
| SG2-28 | pass | Registry (tables.txt:196-202): Root 2 (HKLM) four rows, Root -1 (HKMU = HKLM with ALLUSERS=1) one row; fixed values only; one Run value `"C:\Program Files\Perfy\perfy-agent.exe" --supervise` (single backslashes in the built package, §4); no RunOnce, HKCU, HKU or property reference. Lint rules.rs:668-711. |
| SG2-29 | pass | Built package has exactly the 24 expected tables; lint refuses any other table and names Class ... MsiEmbeddedChainer, LockPermissions, `ODBC*` and `Wix*` (rules.rs:12-63, 272-291). `_Streams`: `cab1.cab`, `Binary.PerfySetup`, `SummaryInformation` only; `_Storages`: 0 rows (no embedded transform). The lint does not enumerate streams or storages: C1-F07. |
| SG2-30 | pass | One Shortcut (tables.txt:214-216): ProgramMenuFolder, Target `[#PerfyExe]` (not advertised), no Arguments, Hotkey, Icon or WkDir. Lint rules.rs:757-774. |
| SG2-31 | pass, list narrower than TM-48 | Lint scans every string cell except `_Validation` for 13 substrings (rules.rs:169-183, 823-842); no hit in the built package (OUT\msi.log "perfy-msi-lint: ok"). `<domain\account>` is checked only in SDDL (`<`, rules.rs:638); `[CURRENTDIRECTORY]` and per-user folders such as `[FavoritesFolder]`, `[RecentFolder]`, `[SendToFolder]`, `[TemplateFolder]` are not listed. C1-F07. |
| SG2-32 | partial | Cabinet expanded with System32 `expand.exe` and compared byte by byte (main.rs:74-138): 4 members, each equal to the release file (SHA-256 recomputed in this review, e.g. collector `3b60e56a...6052aac`). Hardening of the four exes and the DLL (imports, no CRT, 11 exports) at step 3 (msi.rs:259-292; msi.log "perfy_setup.dll ok"). Pending: the administrative image (`msiexec /a`) and a release manifest (architecture.md:762). |
| SG2-37 | pass | nupkg 4,584,451 bytes, SHA-512 (base64) `4GbdoDWj...xlW8Tg==` recomputed and equal to the checklist; SHA-256 equal to tools.md:32 and tools.rs:26-27; signatures and fingerprints recorded (tools.md:34-41); per-file list `installer/wix-7.0.0.sha256` (47 lines); source commit in tools.md:19; EULA decision DEC-83; User-Agent `perfy-dev` (tools.rs:305-306). Exception accepted in tools.md:45-48: `wix.dll` is not Authenticode-signed (confirmed: `NotSigned`). Assessment in §3.5 (accepted, Info). |
| SG2-38 | partial | No `-ext` (msi.rs:334-343); only the core namespace (perfy.wxs:12); `dotnet.exe` absolute, `wix.dll` absolute, `env_clear()`, telemetry and logo opt-outs, `-acceptEula wix7` per call (tools.rs:201-217); hook variables refused (tools.rs:44-72); ICE: zero errors, warnings allow-listed with reasons (msi.rs:59-85, 369-381). Gaps: "never elevated" is not enforced by xtask (C1-F10); runtime 8.0.31 is in support until 2026-11-10, its patch currency *(unverified)*; the golden diff that SG2-38 relies on has a line-set blind spot (C1-F02). |
| SG2-42 | fail | No MSI-T1 to MSI-T15 scripts exist (`scripts/admin/steps/` holds no msi step) and no test-only injected-failure package variant or lint rule rejecting it exists (architecture.md:765 lists it as pending). C1-F01. |
| G-07 | pass | All 47 WiX files under `%LOCALAPPDATA%\Perfy-tools\wix-7.0.0\pkg\` match `installer/wix-7.0.0.sha256`, 47 files on disk, 0 reparse points; nupkg SHA-256 `7F992E57...140536D`; `cargo-nextest.exe` `124cf196...4f4c`, `cargo-deny.exe` `f7292fab...1fbf`, `cargo-vet.exe` `60be1897...d302`, PSScriptAnalyzer DLL `145ba145...a5f`: all equal to tools.md:13-16. Note C1-F10 (the PS7 DLL is not recorded). |
| G-11 (machine part) | pass | `HKLM` and `HKCU` `Software\Policies\Microsoft\Windows\Installer`: both keys absent (`reg query`: "unable to find the specified registry key"), so none of the SG2-39 values is present. msi.dll 5.0.26100, UBR 9457. The MSI-T6 part of G-11 needs the install (M3b.7). |

## 3. Golden table review

`installer/expected/tables.txt` (360 lines, 24 tables) was read row by row. Tables not listed below hold only
standard rows and were found as expected: AdminExecuteSequence and AdminUISequence (standard admin-image actions, no
custom action), AdvtExecuteSequence (standard advertising actions; every feature has DisallowAdvertise),
InstallUISequence (8 standard actions, no custom action), MsiFileHash (one row per unversioned file, values masked),
`_Validation` (WiX-generated schema rows).

### 3.1 Package-level tables

| Table | Review |
|---|---|
| Property | 10 rows; ALLUSERS=1; ARPNOMODIFY=1 and ARPNOREPAIR=1 (UX only, architecture.md:432); SecureCustomProperties = the two upgrade ActionProperty names; no MSIINSTALLPERUSER, EnableUserControl, MsiLogging, REINSTALLMODE, ROOTDRIVE, MSIDISABLERMRESTART, MSIRMSHUTDOWN, ARPSYSTEMCOMPONENT. |
| LaunchCondition | `Privileged`; `NOT RollbackDisabled`; `NOT WIX_DOWNGRADE_DETECTED`; `VersionNT64 AND VersionNT >= 603` (message says Windows 11 while the condition admits builds reporting 603; documented as open, architecture.md:743-744). LaunchConditions is sequenced in InstallExecuteSequence (100), so the checks run in `/qn` installs. |
| Upgrade | Row 1: VersionMin empty, VersionMax `<version>`, Language 1033, Attributes 513 = MigrateFeatures (0x1) + VersionMaxInclusive (0x200), ActionProperty WIX_UPGRADE_DETECTED. Row 2: VersionMin `<version>`, Attributes 2 = OnlyDetect, min exclusive, ActionProperty WIX_DOWNGRADE_DETECTED. IgnoreRemoveFailure (0x4) not set, so a failed removal of the old product fails the upgrade. |
| Media | One row, LastSequence 4, Cabinet `#cab1.cab` (embedded), no Source property. |
| Directory | TARGETDIR (`SourceDir`), ProgramFiles64Folder, INSTALLFOLDER `Perfy`, ProgramMenuFolder. No ProgramData, profile or temp folder; no feature has a configurable Directory_. |
| Feature | Core 24 (DisallowAdvertise + UIDisallowAbsent), Level 1, Display 2; FrameTiming 8, Level 1, Display 4; Broker 8, Level 1000, Display 6. No parent, no Directory_. FrameTiming has no component (C1-F04). |
| FeatureComponents | Core: Agent, Collector, StartMenu, Ui; Broker: Broker. |
| Component | Agent, Broker, Collector, Ui: Attributes 256 = 64-bit, KeyPath = their exe; StartMenu: 260 = 64-bit + RegistryKeyPath, Directory ProgramMenuFolder, KeyPath = the HKMU registry row. No SharedDllRefCount, Permanent, NeverOverwrite, Transitive or Condition. GUIDs fixed in the golden. |
| File | 4 rows, Attributes 512 = Vital, Sequence 1-4; Version and Language empty (the exes carry no version resource, hence the MsiFileHash rows). |
| Binary | `PerfySetup` only. |
| Shortcut | One non-advertised shortcut, `[#PerfyExe]`, no arguments, icon, hotkey or working folder. |
| Summary information | Codepage 1252, Title "Installation Database", Subject and Comments fixed text, Author "Perfy", Keywords "Installer", Template `x64;1033`, package code a version-4 GUID, Page Count 500, Word Count 2, Security 2, creating application "WiX Toolset (7.0.0.0)"; no LastSavedBy, no personal identifier. |

### 3.2 Privileged tables, decoded

CustomAction type bits (msidbCustomActionType*):

| Type | Hex | Bits | Rows |
|---|---|---|---|
| 51 | 0x0033 | source Property (0x30) + TextData (0x03): set a property; immediate, synchronous, return checked | SetPerfyConfigure, SetPerfyPurge, SetPerfyCommitRemove, SetPerfyCommitKeep |
| 3073 | 0x0C01 | Dll (0x01) from Binary (0x00) + InScript (0x400) + NoImpersonate (0x800): deferred as SYSTEM | PerfyConfigure, PerfyFrameTimingOn, PerfyFrameTimingOff, PerfyBrokerOn, PerfyUnconfigure |
| 3329 | 0x0D01 | as 3073 + Rollback (0x100) | PerfyConfigureRollback, PerfyFrameTimingOnRollback, PerfyFrameTimingOffRollback, PerfyUnconfigureRollback |
| 3585 | 0x0E01 | as 3073 + Commit (0x200) | PerfyPurge, PerfyCommit |

None has Continue (0x40), Async (0x80), HideTarget (0x2000) or an ExtendedType. Setter targets:
`v=1;root=[CommonAppDataFolder]Perfy;install=[INSTALLFOLDER];reader=[READER_SID]` (PerfyConfigure),
`v=1;root=[CommonAppDataFolder]Perfy` (PerfyPurge), `v=1;remove=1` / `v=1;remove=0` (PerfyCommit). The other actions
have no setter and their exports require empty CustomActionData (`data::expect_empty`, jobs.rs:244-387); the parser
refuses unknown or repeated keys (data.rs:36-68), so a `;` in READER_SID cannot add a key.

InstallExecuteSequence order (tables.txt:90-136):

| Seq | Action | Note |
|---|---|---|
| 25 / 100 / 1200 | FindRelatedProducts / LaunchConditions / MigrateFeatureStates | |
| 1400 / 1500 / 1501 | InstallValidate / InstallInitialize / RemoveExistingProducts | old product removed inside the transaction |
| 1900 | StopServices | |
| 1901-1902 | SetPerfyPurge, SetPerfyCommitRemove | immediate setters |
| 1903 / 1904 | PerfyUnconfigureRollback / PerfyUnconfigure | after StopServices, before DeleteServices (2000) and RemoveFiles (3500) |
| 2600-4000 | RemoveRegistryValues, RemoveShortcuts, RemoveFiles, RemoveFolders, CreateFolders, InstallFiles | |
| 4500 / 5000 | CreateShortcuts / WriteRegistryValues | HKLM\SOFTWARE\Perfy created here before PerfyConfigure |
| 5800 / 5850 | InstallServices / MsiConfigureServices | |
| 5851-5852 | SetPerfyConfigure, SetPerfyCommitKeep | |
| 5853 / 5854 | PerfyConfigureRollback / PerfyConfigure | |
| 5855 / 5856 | PerfyFrameTimingOnRollback / PerfyFrameTimingOn | |
| 5857 / 5858 | PerfyFrameTimingOffRollback / PerfyFrameTimingOff | |
| 5859 | PerfyBrokerOn | before StartServices (5900) |
| 6000-6400 | RegisterUser, RegisterProduct, PublishFeatures, PublishProduct | |
| 6598 / 6599 / 6600 | PerfyPurge / PerfyCommit / InstallFinalize | commit actions run at the end of a successful script |

ServiceInstall: see SG2-25. ErrorControl 32769 = 0x8000 (msidbServiceInstallErrorControlVital) + 1 (normal).

MsiServiceConfig: see SG2-26 (8 rows, 4 per service, Event 5).

MsiLockPermissionsEx (both services, same text, Condition empty):
`D:(A;;CCLCSWRPWPDTLOCRRC;;;S-1-5-18)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;S-1-5-32-544)(A;;CCLCLORC;;;S-1-5-4)(A;;CCLCLORC;;;S-1-5-6)`

| Trustee | Rights |
|---|---|
| S-1-5-18 SYSTEM | query config, query status, enumerate dependents, start, stop, pause/continue, interrogate, user-defined control, read control |
| S-1-5-32-544 Administrators | the above + change config, delete, write DAC, write owner (no user-defined control) |
| S-1-5-4 INTERACTIVE, S-1-5-6 SERVICE | query config, query status, interrogate, read control (no start, stop, control code or write) |

No owner part; the DACL equals `plan::SERVICE_SDDL` (plan.rs:40) and the SG2-27 text with aliases replaced by SIDs.

Registry: event-source key `HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\Perfy` with Name `-` (key
removed on uninstall), `EventMessageFile` = `C:\Program Files\Perfy\perfy-collector.exe`, `TypesSupported` = `#7`
(DWORD); HKLM Run `Perfy`; HKMU `Software\Perfy\StartMenuShortcut` = `#1`.

### 3.3 Condition truth table (textual)

Columns: Installed, REMOVE, REINSTALL, UPGRADINGPRODUCTCODE (UPC), PERFY_RECONFIGURE (PR), PERFY_PURGE (PP), feature
action (`&`) and installed (`!`) states. "Run" lists the Perfy actions whose condition is true.

| Case | Inputs | Run | Not run |
|---|---|---|---|
| T1 first install | Installed empty; &FrameTiming=3; &Broker=3 only with ADDLOCAL=Broker | SetPerfyConfigure, SetPerfyCommitKeep, Configure (+rollback), FrameTimingOn (+rollback), BrokerOn if &Broker=3, Commit (remove=0) | FrameTimingOff, Unconfigure, Purge, SetPerfyPurge, SetPerfyCommitRemove |
| T2 major-upgrade install (new product) | as T1 (new ProductCode, so Installed empty); feature states migrated | as T1 | as T1 |
| T3 old product removed during major upgrade | Installed=1, REMOVE=ALL, UPC set | none: Configure/On need NOT Installed or NOT REMOVE~="ALL"; Off needs NOT REMOVE~="ALL"; Unconfigure/Purge/Commit-remove need NOT UPC; Commit's three terms are false | all |
| T4 repair REINSTALL=ALL (admin or standard user) | Installed=1, REINSTALL=ALL, REMOVE unset | none | all |
| T5 standard-user maintenance with restricted properties only (ADDLOCAL, REMOVE=FrameTiming, ...) | Installed=1; PR and PP dropped as non-secure *(unverified until MSI-T7)* | none (every maintenance action needs PR="1" or REMOVE~="ALL") | all; table actions (for example InstallServices of PerfyBroker on ADDLOCAL=Broker) depend on MSI-T9 |
| T5b standard-user REMOVE=ALL, if the engine allowed it (MSI-T8) | Installed=1, REMOVE=ALL | SetPerfyCommitRemove, Unconfigure (+rollback), Commit (remove=1) | Purge (PP dropped) |
| T6 real uninstall | Installed=1, REMOVE=ALL, no UPC | SetPerfyCommitRemove, Unconfigure (+rollback), Commit (remove=1) | Configure, On/Off, BrokerOn, Purge |
| T7 admin feature change, PR=1 | Installed=1, ADDLOCAL/REMOVE of FrameTiming or Broker, no REINSTALL | SetPerfyCommitKeep, Commit (remove=0); FrameTimingOn if &FT=3 and !FT<>3; FrameTimingOff if &FT=2 and !FT=3; BrokerOn if &Broker=3 and !Broker<>3 | Configure, Unconfigure, Purge |
| T8 uninstall with PP=1 | as T6 + PP=1 | as T6 + SetPerfyPurge, Purge | |
| E1 admin REMOVE=Core, or REMOVE=Core,FrameTiming,Broker | Installed=1, REMOVE not "ALL" | with PR=1: FrameTimingOff, Commit (remove=0); otherwise none | Unconfigure (memberships and ReaderSid stay), C1-F03 |
| E2 admin first install with REMOVE=ALL | Installed empty, REMOVE=ALL | both setters of PerfyCommit (Keep at 5852 wins), Unconfigure (1904) and Configure (5854) | |

No case found in which a deferred Perfy action runs on a repair. E1 and E2 are admin-only. The truth table above is
textual; the engine evaluation, in particular of `!FrameTiming` for a feature without components, is pending
(C1-F04).

### 3.4 xtask lint against architecture.md §7.10 and SG2-17 to SG2-32

| Claim (architecture.md:747-756) | Implemented | Weaker than the checklist |
|---|---|---|
| exact table set, forbidden tables | rules.rs:272-291 | streams and storages not enumerated (C1-F07) |
| summary information | rules.rs:238-269 | package-code uniqueness not checked (C1-F07) |
| Property table | rules.rs:294-326, exact | no |
| features and components | rules.rs:329-381 | "cannot be set absent" is UI-only (C1-F03) |
| one Binary row, SHA-256 = built DLL | rules.rs:414-435 | compares with the build output, not a manifest |
| CustomAction table and types | rules.rs:384-413 | no |
| no action outside InstallExecuteSequence | rules.rs:448-459 | no |
| exact conditions, twins, placement | rules.rs:461-530 | standard actions such as LaunchConditions and FindRelatedProducts are not required in InstallExecuteSequence (C1-F02) |
| services, ServiceControl, MsiServiceConfig, MsiLockPermissionsEx | rules.rs:534-664 | no |
| Registry | rules.rs:668-711 | no |
| directories, files, shortcut, launch conditions, upgrade rows | rules.rs:715-819 | extra launch conditions allowed (golden covers) |
| formatted-column scan | rules.rs:823-842 | narrower list (C1-F07) |
| cabinet expanded with System32 expand.exe, file-by-file | main.rs:74-138 | members not in the File table would not be reported (none present: 4 files expanded) |
| golden diff of every table | main.rs:153-165, golden.rs:89-100 | line-set comparison (C1-F02) |

`cargo xtask msi` runs the lint at step 6 and fails on a non-zero exit (msi.rs:383-412); the package SHA-256 is
printed at step 7 by reading the file again after the lint (msi.rs:414-416).

### 3.5 WiX verification and invocation

- Per-use check (tools.rs:243-265): exact tree against the committed list, reparse points refused, `dotnet.exe` must
  exist at the absolute path, 15 hook variables refused; `wix --version` must equal `7.0.0+b8977d6` (tools.rs:221-239).
  Verified on disk in this review (G-07).
- Invocation (tools.rs:201-217): environment cleared, then SystemRoot, windir, SystemDrive, PATH=System32, private
  TEMP/TMP, DOTNET_CLI_TELEMETRY_OPTOUT=1, DOTNET_NOLOGO=1, DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1; `-acceptEula wix7` on
  every call; no `wix eula accept`.
- Unsigned `wix.dll` (assessment): the .NET host does not check Authenticode in any case; the file is covered by the
  FireGiant author signature and the nuget.org repository signature of the package, checked once at fetch
  (tools.rs:327-338), and by the committed per-file SHA-256 re-checked before every use. A same-user attacker who can
  change `%LOCALAPPDATA%` and the repository can also change the source, so the residual risk is equal to the
  existing developer-session trust (TB10). Acceptance is reasonable; recorded as Info in C1-F10. The author certificate
  expires 2026-10-05 (tools.md:37); a later `wix-fetch` depends on the RFC 3161 timestamp *(unverified)*.
- ICE handling (msi.rs:356-381): ICE57 suppressed with `-sice`; ICE61 and ICE69 warnings and WIX1149 accepted.
  Reasons: ICE61 (VersionMaxInclusive with AllowSameVersionUpgrades) and ICE69 (shortcut target in another component
  of the same feature) are accurate. WIX1149 is WiX's warning about MsiServiceConfig in general; the stated mitigation
  (read-back in the custom action, which fails the install on a difference) matches plan.rs:129-159. ICE57: the claim
  that ICE57 does not consult ALLUSERS is *(unverified)* (the raw ICE57 message is not in OUT\msi.log); the security
  conclusion does not depend on it, because ALLUSERS=1 is fixed and HKMU resolves to HKLM. The allow-list matches by
  code only (C1-F06).
- Version stamping: `0.<minor>.<hours since 2026-10-01T00:00Z>`, range-checked (msi.rs:92-119); same-hour builds
  share a version, hence AllowSameVersionUpgrades.
- `cargo xtask stage` and the .msi: a payload that does not start with `MZ` is checked by its SHA-256 only
  (stage.rs:214-228). Architecture.md:783-784 already lists "accept the .msi only after `cargo xtask msi` linted that
  exact file" as an M3b.7 need (C1-F05).

## 4. Built-vs-golden comparison

- The lint's own rendering `target\msi\lint\tables.txt` is byte-identical to `installer/expected/tables.txt` (`diff`
  after CR removal: no output).
- Independent rendering through COM (`OUT\c1\built-tables.txt`, 360 lines): 352 lines identical; the 8 other lines
  (Registry rows 198-202, ServiceInstall 212, `_Validation` 298 and 310) differ only because the golden writes a
  backslash as `\\` (golden.rs:13) and the review script wrote it unescaped. The built values hold single backslashes,
  for example `"C:\Program Files\Perfy\perfy-agent.exe" --supervise` and `NT SERVICE\Perfy`.
- Masked values in the built package: ProductVersion `0.1.83`, ProductCode `{58103DAC-CB46-482E-B3B1-ED17E84DBD7B}`
  (version-4 GUID), Binary stream SHA-256 `834CDD19...68E79D7` (= built DLL), file sizes and MsiFileHash values not
  compared (masked).
- Streams `cab1.cab`, `Binary.PerfySetup`, `SummaryInformation`; storages: none. Cabinet members: 4, each equal to
  the release build (SHA-256: agent `54e16e35...0b0634`, broker `68c26ec5...048efb`, collector `3b60e56a...6052aac`, UI
  `dc886950...907bf3`, matching OUT\msi.log).
- Did the xtask lint already do this? Yes for the table rows (golden diff), the Binary hash and the cabinet; no for
  streams/storages and for the summary-information values beyond the four checked fields.

## 5. Findings

### C1-F01 SG2-42 not met: no MSI-T test plan scripts and no rejected test-only package variant (Major)

- Location: `scripts/admin/steps/` (no msi step), `crates/perfy-broker/src/msi_lint/rules.rs` (no test-variant rule);
  architecture.md:765.
- Finding: SG2-42 requires the MSI-T1 to MSI-T15 plan to be implemented and the injected-failure package used by
  MSI-T3 to be rejected by the release lint. Neither exists at `2bbe1f1`.
- Evidence: `ls scripts/admin/steps` lists no MSI script; `git ls-files | grep -i msi` shows only the lint and
  `xtask/src/msi.rs`; architecture.md:765 lists the variant and its rejection as pending.
- Impact: the first install (M3b.7) would run without the tests that check repair by a standard user (MSI-T6),
  property injection (MSI-T7), feature changes by a standard user (MSI-T9, TM-46) and rollback (MSI-T3); a test
  package variant could also be staged by mistake if the lint does not refuse it.
- Recommended fix: implement the MSI-T scripts and the test variant before M3b.7; add a lint rule that refuses any
  package carrying the test variant's marker (for example a property or a CustomAction row present only in that
  variant), with a negative test; run the lint on the variant as part of SG2-42.
- Bug class: BC-21 (a gate item that would pass without its check).

### C1-F02 The golden diff compares sets of lines, so a removed or added row whose text also occurs in another table is not reported (Minor)

- Location: `crates/perfy-broker/src/msi_lint/golden.rs:89-100`, `main.rs:153-165`; `rules.rs:445-531`.
- Finding: `diff` reports a line only if it is absent from the whole other file, and `run` fails only when that list
  is non-empty; it never compares the full texts. Rows of the five sequence tables share text, so removing
  `LaunchConditions`, `FindRelatedProducts` or `InstallValidate` from InstallExecuteSequence is not reported, and no
  rule in `rules::sequences` requires those standard actions.
- Evidence: re-implementation of `golden::diff` on the golden with one InstallExecuteSequence row removed
  (`OUT\c1-golden-diff-demo.ps1`): LaunchConditions, FindRelatedProducts, InstallValidate: 0 lines reported; control
  case StopServices (unique text): 1 line reported.
- Impact: no defect in the current package. A later source change (or a WiX behaviour change) that drops
  LaunchConditions from InstallExecuteSequence would let a `/qn` install skip `Privileged`, `NOT RollbackDisabled` and
  the downgrade check (InstallUISequence does not run in `/qn`); dropping FindRelatedProducts would disable the
  major-upgrade removal and the downgrade refusal. Both would pass the lint and the golden step that SG2-38 relies on.
- Recommended fix: fail when `rendered != expected` and print a positional or per-table diff (prefix each row with
  its table name); add rules requiring LaunchConditions, FindRelatedProducts and MigrateFeatureStates in
  InstallExecuteSequence before InstallValidate; add negative tests for both.
- Bug class: BC-21, BC-31 (comparison narrower than the property it guards).

### C1-F03 "Core cannot be set absent" is enforced for the UI only; REMOVE=Core skips the unconfigure action (Minor)

- Location: `installer/perfy.wxs:127` (AllowAbsent="no" gives UIDisallowAbsent, attribute 16); InstallExecuteSequence
  conditions `REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE` (tables.txt:116-117, 129).
- Finding: msidbFeatureAttributesUIDisallowAbsent affects the selection UI only. `REMOVE=Core` (or every feature
  named instead of `ALL`) removes the collector, agent and service while `REMOVE~="ALL"` is false, so
  PerfyUnconfigure does not remove the 558/559 memberships of `NT SERVICE\Perfy` and the `ReaderSid` value, and
  PerfyCommit does not delete `HKLM\SOFTWARE\Perfy` (truth table E1). Conversely, Configure and Unconfigure are keyed
  on `Installed`/`REMOVE` and not on component states (E2).
- Evidence: §3.3 rows E1 and E2; SG2-19 wording "Core cannot be advertised or set absent".
- Impact: for an administrator, a leftover membership of a deleted service SID and a stale reader (no escalation: a
  new service named `Perfy` needs an administrator). If MSI-T8/MSI-T9 show that a standard user can remove features
  of the managed per-machine product *(unverified)*, a standard user could delete the collector service (availability,
  AR7).
- Recommended fix: add a type 19 action in InstallExecuteSequence after CostFinalize with the condition
  `Installed AND NOT REMOVE~="ALL" AND (&Core=2)` (type 19 is allowed by SG2-21), or key the unconfigure condition on
  `($Collector=2) AND NOT UPGRADINGPRODUCTCODE`; add `REMOVE=Core` and `REMOVE=Core,FrameTiming,Broker` (admin and
  standard user) to MSI-T8/MSI-T9 and to the engine truth table.
- Bug class: none listed; proposed new class "maintenance state inferred from one property value (REMOVE~="ALL")
  instead of the feature or component action states".

### C1-F04 FrameTiming has no component; the FrameTimingOff condition depends on the installed state of an empty feature (Minor)

- Location: `installer/perfy.wxs:132`; tables.txt:111-114 (`(&FrameTiming=2) AND (!FrameTiming=3) AND ...`).
- Finding: Windows Installer derives a feature's installed state from its components. For a feature without
  components the value of `!FrameTiming` after install is not documented *(unverified)*. If it is not 3, the admin
  opt-out (`REMOVE=FrameTiming PERFY_RECONFIGURE=1`) never runs PerfyFrameTimingOff and the 559 membership stays,
  silently.
- Evidence: FeatureComponents has no FrameTiming row (tables.txt:75-81); architecture.md:687 ("no payload until M8");
  the engine truth table is pending (architecture.md:760).
- Impact: the PresentMon opt-out (DD2 at M8) could leave `NT SERVICE\Perfy` in Performance Log Users (ETW session
  control) after the administrator removed the feature. No standard-user path.
- Recommended fix: include `!FrameTiming` / `&FrameTiming` after install, after `REMOVE=FrameTiming` and after
  `ADDLOCAL=FrameTiming` in the engine truth table (SG2-23) and in MSI-T1; if the state is not reliable, give the
  feature a component (for example a fixed HKLM registry value under `Software\Perfy`) until PresentMon arrives.
- Bug class: BC-21 (opt-out that reports success without acting) *(if confirmed)*.

### C1-F05 The staged flow accepts the .msi by hash only; nothing binds the staged hash to a linted file (Minor)

- Location: `xtask/src/stage.rs:214-228`; `xtask/src/msi.rs:383-416`.
- Finding: a payload that does not start with `MZ` is accepted when its SHA-256 equals the value typed on the
  command line; `cargo xtask msi` prints the package SHA-256 to the console after re-reading the file following the
  lint, and writes no record that `stage` could check.
- Evidence: stage.rs:222 (`if data.starts_with(b"MZ")`); msi.rs:415-416; architecture.md:783-784 lists the binding
  as an M3b.7 need.
- Impact: an operator error (a hash copied from another build, or a package rebuilt after the lint) would stage an
  unlinted MSI for an elevated `msiexec`. No standard-user path (target\ is the developer's folder).
- Recommended fix: have `cargo xtask msi` lint a private copy, hash that copy, and write `target\msi\<name>.lint.txt`
  (package SHA-256, golden SHA-256, commit); make `stage` refuse a `.msi` payload whose hash has no such record from
  the current commit.
- Bug class: BC-21 (SG1-F03 instance: stage-time check narrower than the release check).

### C1-F06 ICE warnings and the ICE57 suppression are allow-listed by code, not by message (Info)

- Location: `xtask/src/msi.rs:59-85`, `357-381`.
- Finding: any ICE61, ICE69 or WIX1149 message, on any row, is accepted, and `-sice ICE57` hides every ICE57 result,
  including one about a future component.
- Evidence: `ice_codes` returns the ICE code only (msi.rs:161-172); the allow-list compares the code (msi.rs:377).
- Impact: none today; a new instance would also change the tables and show in the golden diff (subject to C1-F02).
- Recommended fix: match the accepted messages by code and object (component or table row), and count them.
- Bug class: BC-21.

### C1-F07 Lint coverage that rests on the golden diff only (Info)

- Location: `rules.rs:169-183, 238-291`; `main.rs:120-137`.
- Finding: (a) the forbidden-text list lacks `<` outside SDDL, `[CURRENTDIRECTORY]` and several per-user folder
  properties (`[FavoritesFolder]`, `[RecentFolder]`, `[SendToFolder]`, `[TemplateFolder]`, `[MyPicturesFolder]`,
  `[NetHoodFolder]`, `[PrintHoodFolder]`); (b) `_Streams` and `_Storages` are not enumerated, so an extra stream or an
  embedded transform substorage would not be reported; (c) the package code and product code are not checked to
  differ from earlier builds (SG2-17 "differs from every previous build"); (d) cabinet members without a File row
  are not reported.
- Evidence: the cited lines; the built package has 3 streams and 0 storages and 4 cabinet members (§4); both codes
  are version-4 GUIDs, consistent with per-build generation.
- Impact: none for the current package; these are defence-in-depth gaps behind the exact-row rules and the golden.
- Recommended fix: extend the list (or refuse any `[` reference outside an allow-list of property names), add exact
  stream/storage sets and a cabinet-member set, and keep the last package and product codes in `target\msi` to
  compare.
- Bug class: BC-15 (a), BC-21 (b-d).

### C1-F08 Checklist and threat-model text no longer matches the package as built (Info)

- Location: gate-checklists.md:319 (SG2-19), :343-345 (SG2-25), :347-350 (SG2-26); threat-model.md:219 (TM-44) and
  :461-462 (§9.8).
- Finding: SG2-25 says "no arguments" (DEC-82 set `--service`); SG2-26 says the service settings are "re-applied on
  reinstall", which holds for the four MsiServiceConfig settings but not for the failure actions (set only by
  PerfyConfigure, which never runs on repair); SG2-19 says Core "cannot be set absent" (UI only, C1-F03); TM-44 and
  §9.8 say custom actions "run only from the install folder", while the package streams the DLL from the Binary table
  (architecture.md:698-701, §9 item 1).
- Impact: reviewers of later gates check against outdated text.
- Recommended fix: amend the four texts at the SG2 report commit.
- Bug class: none (document drift).

### C1-F09 tools.md contains a tab where `\t` of a path was meant (Info)

- Location: `docs/security/tools.md:51`.
- Finding: the text reads `%LOCALAPPDATA%\Perfy<TAB>ools\` instead of `%LOCALAPPDATA%\Perfy\tools\`; `textcheck`
  allows tab characters, so the per-commit scan does not catch it.
- Evidence: `od -c` of line 51 shows `P e r f y \t o o l s`; `git grep` for a backslash followed by a tab finds this
  line only.
- Impact: wrong path in a security document.
- Recommended fix: correct the line; refuse a backslash followed by a tab in Markdown files in `textcheck`.
- Bug class: BC-38 (new instance).

### C1-F10 Tooling notes (Info)

- `cargo xtask msi` and `tools` do not refuse an elevated token (no elevation check in `xtask/src`); under
  Administrator protection an elevated session has another profile, so `wix_home()` would not find the tool and the
  run fails closed. SG2-38 "never elevated" is therefore met by the environment, not by code.
- `wix-fetch` runs `dotnet nuget verify` with the inherited environment before the hook-variable check
  (tools.rs:327-333, 351); a startup hook in the developer's environment could alter the verify output. Same trust
  boundary as the developer session.
- `wix.dll`, `wix.exe` and the three `burn.exe` are not Authenticode-signed (confirmed for `wix.dll`: NotSigned);
  only `wix.dll` is executed; acceptance as in tools.md:45-48 is reasonable (§3.5).
- G-07: tools.md:16 records the Windows PowerShell DLL of PSScriptAnalyzer 1.25.0
  (`145ba145...a5f`, matches); PowerShell 7 loads `PSv7\Microsoft.Windows.PowerShell.ScriptAnalyzer.dll`
  (`c377532a1d8d8975e598891602b5c3ed39ab719f589d054eb889d11eb6ccaea3`, Authenticode Valid, Microsoft Corporation),
  which is not recorded.
- .NET: runtimes 8.0.31 and 10.0.8 installed; WiX runs on 8.0.31 (RollForward=Major uses the requested major when
  present). Whether 8.0.31 is the current 8.0 patch is *(unverified)*; .NET 8 support ends 2026-11-10.
- Recommended fix: record the PSv7 DLL hash in tools.md; optionally refuse `TokenElevation` in `cargo xtask msi`.
- Bug class: none.

Counts: Major 1, Minor 4, Info 5.
