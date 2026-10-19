# M8 VR spike

Recommendation: drop headset-side VR frame timing and fix the existing VR path (option C: 5-8 commits, 1-2 agent
sessions, no new gate). The only source usable here, Meta's LibOVR `ovr_GetPerfStats`, is unsupported by Meta since
2022-08-31, needs three exceptions to Perfy's DLL-loading and mitigation controls and would cost 30-45 commits and a
gate. The existing VR label has two defects (VRS-F01 Major, VRS-F02 Minor) and has never seen a real VR session.

As of: 2026-10-16 (code at `fd5b76cc`; stored data window 2026-09-16 to 2026-10-16 UTC)

## 1. Scope and method

- Question: should Perfy read headset-side VR frame timing (the M8 row of [../PROGRESS.md](../PROGRESS.md): "VR spike
  (report, then build or drop)"; plan backlog item "VR deep metrics"; [../../design/analytics.md](../../design/analytics.md)
  §7.3; [../../design/sensors.md](../../design/sensors.md) §8, "VR frame data is the M8 spike (B6)").
- Code and documents examined at commit `fd5b76cc` (worktree `wt/n28-ms`): `crates/perfy-analyze` (workload tagging,
  pipeline, tags, advice), `crates/perfy-agent`, `crates/perfy-win/src/process.rs`, `crates/perfy` (glossary,
  palette), `xtask/src/licence.rs`, and the design, security and test documents under `docs/`. Searches: `grep -i`
  for VR, OpenXR, SteamVR, Oculus, OVR, ASW, OpenVR, LibOVR, vrserver, vrcompositor, Virtual Desktop, WMR, headset,
  Quest; `git log -S` for the origin commits.
- Read-only probes of a test installation of Meta's runtime, 2026-10-16, non-elevated, each filtered to one path or key: `Test-Path` on the
  runtime files, `Get-AuthenticodeSignature`, `Get-Acl` on the runtime folders, the OpenXR `ActiveRuntime` key, and
  `perfy report` (redacted, written to a
  scratch folder, searched for "VR").
- Public SDK facts: generic web queries without personal identifiers; each fact gives its source and retrieval
  date, or is marked *(unverified)*. Fetched pages were treated as data.
- No code was written, built or run elevated.

## 2. What exists today

### 2.1 Detection (workload VR)

- Rule 1 of the workload tagger: the second is VR when a process named `OVRServer_x64.exe` (or a process the user
  maps to `vr`, or a member of its tree) uses at least 5 % of the dGPU Video Codec engine (`VR_CODEC_SHARE` [P]).
  Members are the runtime's tree and every process with dGPU 3D ≥ 5 % (`VR_MEMBER_3D` [P]). Code:
  `crates/perfy-analyze/src/workload.rs` `is_ovr_server` (line 185), `WorkloadTagger::tag` (lines 481-506),
  `WorkloadRule::VrLinkStreaming`; added in d7a5d1ec (M6a.2, 2026-10-03); the user map in 4e08b4fb (M8.15).
  Documented: analytics.md §4, order 1.
- The rule detects Meta Quest Link and Air Link only, because only these encode video in `OVRServer_x64.exe`
  (inferred from the rule). Not detected unless the user maps the process to `vr` in `config.toml` `[analytics]`:
  SteamVR on a DisplayPort headset (no encoding), Steam Link and Virtual Desktop (encoding in other processes). A
  VR game that is the foreground process and presents ≥ 30 fps to its desktop mirror can then be labelled GAME
  (inferred from the GAME fallback, analytics.md §4).

### 2.2 Classifier and frame timing during VR

- `Pipeline` drops PresentMon frame data when the workload is VR (`crates/perfy-analyze/src/pipeline.rs` lines
  432-437: `frames = None`); `FrameView` is "only for the presenting GAME process, never during VR"
  (`score.rs` line 265). Reason: PresentMon sees the DXGI presents of the desktop mirror (60 Hz), not the eye
  buffers submitted to the VR compositor, and ASW halving hides GPU limits (analytics.md §7.3; sensors.md §8).
- With no resource on, the state is UNCONSTRAINED with reason `VR_NO_FRAMES` (`pipeline.rs` lines 566-567;
  `LabelReason::VrNoFrames = 7` in `label.rs`); the `LOW_COVERAGE` reason does not replace it (line 641).
  Desktop CAPPED cannot occur during VR.
- GPU (VR) comes from the general GPU score (dGPU utilisation ramp); every VR label's confidence is capped at Medium
  (`pipeline.rs` line 549, `label.rs` line 752).
- Tags: `encoder_bound` (Video Codec ≥ 0.90 for ≥ 5 s) and `air_link` (Wi-Fi transmit ≥ 50 Mbit/s during VR)
  (`tags.rs` lines 75, 103, 1019-1049; analytics.md §6). Added in 74b789d6 (M6a.4).
- Fixtures F13 (GPU-bound VR is not CAPPED, confidence ≤ Medium) and F13b (`encoder_bound`) are synthetic:
  `crates/perfy-analyze/tests/fixtures.rs` line 385, "recorded in a Quest Link session; synthetic until then"
  (596cfb15, M6a.7).
- Not implemented: `VR_AT_REFRESH` and the rule "GPU (VR) when ASW is active or `AdaptiveGpuPerformanceScale < 1`"
  exist only as the conditional text of analytics.md §7.3 (no match in `crates/`).

### 2.3 Advice and window

- Advice rules `VR.encoder`, `VR.gpu`, `VR.airlink` (`crates/perfy-analyze/src/advice/workload_rules.rs` fn `vr`,
  line 2003; c8a88690, M7b.1), evidence minimum 2 sessions and 1 h (line 482; report-style.md §5). `VR.gpu`
  suggests a higher GPU tier only when `encoder_bound` stays below its share (advisor.md §6.2).
- Window: the plain name "VR" (`crates/perfy/src/ui/glossary.rs` line 663, DEC-129), the workload colour violet
  (`crates/perfy/src/ui/palette.rs` line 93, LC-17), "VR without frame data" for `VR_NO_FRAMES` (glossary.rs line
  653), and the VR choice in the Timeline, Sessions and Compare workload filters.
- Relabel and other consumers treat VR like GAME (for example `crates/perfy-collector/src/relabel_worker.rs` line
  103 pauses on a live VR second).

### 2.4 Data on the development PC

- analytics.md §14 and testing.md §12 plan one real "Quest Link game → VR" session (PA-1). Layout of the Meta PC
  runtime, checked 2026-10-16 on a test install: `C:\Program Files\Oculus\Support\oculus-runtime\OVRServer_x64.exe`;
  OpenXR `ActiveRuntime` is `oculus_openxr_64.json`. The other runtimes were not probed. Whether a headset is
  available for tests: unknown.
- `perfy report` (2026-10-16, data window 2026-09-16 to 2026-10-16 UTC) lists workloads with data GAME, BUILD,
  MEDIA and OTHER, and no VR: no second was labelled VR in that window, so the VR rules and fixtures have no real
  session behind them yet.

### 2.5 Findings on the existing VR path

#### VRS-F01 VR through another runtime than Meta Link is not detected (Major)

- Status: open (no fix in this spike)
- Location: `crates/perfy-analyze/src/workload.rs` `is_ovr_server` (line 185), rule 1 (lines 484-506)
- Finding: only `OVRServer_x64.exe` encoding counts as VR. SteamVR on a DisplayPort headset, Steam Link and
  Virtual Desktop are not detected unless the user maps a process to `vr`.
- Evidence: the rule text (analytics.md §4, order 1) and code; no other VR runtime name in `crates/` (grep,
  2026-10-16).
- Impact (inferred, no session recorded): a VR game that is the foreground process, uses ≥ 30 % of the dGPU 3D
  engine and presents to its desktop mirror window at the display rate can be labelled GAME; its mirror frame times
  then reach CAPPED and the GAME.display advice, which analytics.md §7.3 excludes for VR. Needs a VR runtime other
  than Link, so it was not observed on the development PC (§2.4).
- Fix: action 4 (detection only); headset-side timing is not needed for it.

#### VRS-F02 PresentMon captures a VR game whose frames are then discarded (Minor)

- Status: open
- Location: `crates/perfy-analyze/src/workload.rs` `presentmon_target_or_why` (lines 772-809) has no VR condition;
  `pipeline.rs` lines 432-437 drop the frames in VR seconds.
- Finding: during a detected VR second, an unmapped foreground VR process with dGPU 3D ≥ 30 % is still a PresentMon
  target (inferred from the code).
- Evidence: code above; capture cost measured 2026-10-06 on a 76 fps game: about 8 ms/s more collector CPU and
  2.1 ms/s for PresentMon ([../overhead.md](../overhead.md) §5).
- Impact: CPU cost during VR with no use; no wrong label.
- Fix: action 5.

#### VRS-F03 The VR rules have no real session behind them (Minor)

- Status: open
- Finding: fixtures F13 and F13b are synthetic, the 5 % codec share (`VR_CODEC_SHARE` [P]) is uncalibrated, and the
  attribution of Link encoding to `OVRServer_x64.exe` in the per-process GPU engine counters is *(unverified)*.
- Evidence: `tests/fixtures.rs` line 385; `perfy report` 2026-10-16 (no VR workload in 30 days).
- Fix: action 3 (one recorded Quest Link session).

#### VRS-F04 analytics.md §7.3 still describes the spike's possible rules (Info)

- `VR_AT_REFRESH` and the ASW rule are text only. The decision on this report removes or schedules them (action 2).

## 3. What VR support would need, per runtime

"Headset-side frame timing" means, per compositor frame or per second: frames the app missed, frames the compositor
missed, whether reprojection (ASW on Meta, motion smoothing on SteamVR) is active, the app's GPU and CPU time per
frame as the runtime measures it, and the runtime's GPU headroom estimate (`AdaptiveGpuPerformanceScale`).

| Runtime | Data available | API | Host process in Perfy | Licence and redistribution | Elevation | Risk |
|---|---|---|---|---|---|---|
| Meta PC runtime (Quest Link, Air Link, Rift) | per compositor frame: `AppDroppedFrameCount`, `CompositorDroppedFrameCount`, `AppCpuElapsedTime`, `AppGpuElapsedTime`, `AswIsActive`, `AswActivatedToggleCount`, `AswPresentedFrameCount`, `AswFailedFrameCount`; per call: `AdaptiveGpuPerformanceScale`, `AnyFrameStatsDropped`, `VisibleProcessId` (documented [M1]) | LibOVR C API: `ovr_Detect`, `ovr_Initialize` with `ovrInit_Invisible`, `ovr_Create`, `ovr_GetPerfStats` (the flag's meaning *(unverified)*: no Meta page found) | a new agent child process: the worker's Microsoft-signed-only policy refuses `LibOVRRT64_1.dll` (inferred, §3.1) | Oculus SDK License Agreement (effective 2020-06-01 [M2]): use only with Oculus Approved Products, redistribution only in its entirety, no reverse engineering; headers cannot be committed (DEC-04); own declarations: legal status unknown | none (user session) *(inferred)* | High |
| SteamVR (OpenVR) | per frame `Compositor_FrameTiming`: `m_nNumDroppedFrames`, `m_nNumMisPresented`, `m_nReprojectionFlags` (with `VRCompositor_ReprojectionMotion`, motion smoothing), `m_flTotalRenderGpuMs`, `m_flCompositorRenderGpuMs`, `m_flClientFrameIntervalMs`; `Compositor_CumulativeStats` "for the last connected application" with `m_nPid` (documented [V1]) | `openvr_api.dll`, `VR_Init(VRApplication_Background)` ("should not start SteamVR if it's not already running" [V1]), `IVRCompositor::GetFrameTiming`; whether a background client gets the scene app's frames *(unverified)* | a new agent child process; `openvr_api.dll` loads SteamVR's `vrclient_x64.dll` from the SteamVR folder, found through a per-user path file *(unverified)* | BSD-3-Clause [V2]: own declarations allowed with the notice; a Rust binding crate would be a new dependency outside the agent allow-list | none | High (loading path), not testable here |
| OpenXR (any runtime) | per session only: `XR_META_performance_metrics` reads counters inside the app's own `XrSession` [K1]; no API reads another app's frame timing *(unverified: none found)* | an implicit API layer registered under `HKLM\SOFTWARE\Khronos\OpenXR\1\ApiLayers\Implicit` [K2] | the game's own process: Perfy code would run inside every OpenXR game | loader and headers under Apache-2.0 *(unverified)* | admin to register the layer (MSI) | Not acceptable (§4.1) |
| Windows Mixed Reality | none | none | - | - | - | removed in Windows 11 24H2 (deprecated 2023-12-21 [W1]); Windows 11 25H2 (build 26200) has none |
| Virtual Desktop, Steam Link, other streaming | in their own headset overlays only | no public API found (search 2026-10-16) | - | - | - | no source |
| Runtime ETW events | Meta's capture scripts enable Meta provider GUIDs for GPUView [M3]; OpenVR events have no manifest [M3] | a new ETW consumer in the collector (Perfy has none; ETW runs only in the PresentMon child) | collector (service) | event schemas undocumented | Performance Log Users or the service | High (undocumented schema in the service) |

Sources (retrieved 2026-10-16): [M1] Meta PC SDK "Performance stats" page,
developers.meta.com/horizon/documentation/native/pc/dg-performance-stats; [M2] Oculus SDK License Agreement,
developers.meta.com/horizon/licenses (3.5 text and the note that the 2020-06-01 agreement supersedes it); [M3] Meta
PC SDK "Performance tools" and a SteamVR community thread on ovrlog; [M4] Meta blog "Oculus All In on OpenXR:
Deprecates Proprietary APIs" and the Khronos news item; [V1] `headers/openvr.h` of ValveSoftware/openvr (master);
[V2] OpenVR licence as recorded by Wikipedia and the Debian copyright file; [K1] Khronos registry
`XrPerformanceMetricsStateMETA`; [K2] Khronos and community forum posts on the implicit-layer key; [W1] Microsoft's
deprecation notice as reported by Road to VR, PCWorld and a Microsoft Q&A answer (August 2025).

### 3.1 Meta PC runtime (the only candidate that could be probed)

- Probed 2026-10-16: `LibOVRRT64_1.dll` is in `C:\Program Files\Oculus\Support\oculus-runtime\`, not in System32;
  Authenticode-signed by "Oculus VR, LLC" (issuer DigiCert SHA2 Assured ID Code Signing CA), status Valid; string
  FileVersion empty, numeric FileVersion present. `OVRServer_x64.exe` (signer "Meta
  Platforms") is updated by the runtime itself.
- Agent worker: `AGENT_MITIGATIONS` includes `MicrosoftSignedOnly` (`crates/perfy-win/src/process.rs` lines 66-71);
  ADLX passes because it is catalog-signed by Microsoft Windows Hardware Compatibility Publisher
  (security-architecture.md §5). A DLL signed only by "Oculus VR, LLC" is refused by that policy (inferred from the
  policy; not measured). LibOVR therefore needs its own process: for example `perfy-agent.exe --vr`, started by the
  agent supervisor like the worker, with a mitigation set without `MicrosoftSignedOnly`, which is a change to the
  mitigation matrix (gate-checklists.md §11, MC-04).
- Verified loader (threat-model.md §9.4): step 3 fails as specified, because the runtime folder grants write to
  `NT SERVICE\OVRLibraryService` besides Administrators (probed with `Get-Acl`, 2026-10-16), and only SYSTEM,
  Administrators and TrustedInstaller may write. A Meta exception (a named service SID allowed as writer, like the
  driver-store link rule DEC-93) would be a new design decision. Step 4: a signer and numeric version window as for
  NVML (C-D4, `vendor::verify_range`) is possible; a hash pin would break at each runtime update. The folder must
  come from an admin-only setting (TM-22), not from the Oculus registry key read by the LibOVR shim.
- Declarations: the LibOVR shim and `OVR_CAPI.h` are SDK files under the Oculus licence; committing them breaks
  DEC-04, and `cargo xtask licence` would need their names added to `FORBIDDEN_HEADERS` (`xtask/src/licence.rs`
  line 13). Hand-written declarations from the documentation (the CP.1 approach, C-D1) need exact layouts of
  `ovrPerfStats` and `ovrPerfStatsPerCompositorFrame`, which the documentation page lists without types or offsets
  [M1].
- API status: Meta moved LibOVR to a compatibility tier on 2021-08-31 and ended support on 2022-08-31 (2022-08-21
  per Khronos); new features are OpenXR only, and LibOVR "remains available only for PC VR applications targeting
  Rift hardware" [M4]. Whether `ovr_GetPerfStats` from an invisible client still reports a Link app's frames on the
  current runtime: unknown until probed ([M1] tells a performance tool that "runs separately from your
  application" to read `VisibleProcessId`, from which it is inferred that such a tool receives the stats).
- Data path if built: agent protocol 4 with a closed `VrMetric` enum and messages `Vr{qpc, values}` and `VrStatus`
  (ipc.md §7.2-§7.3 pattern: range checks, rate limits, PID tied to the agent's session); about 8 append-only series
  `vr.*` in metrics.md (app and compositor dropped frames, ASW active and presented, app GPU and CPU time, adaptive
  GPU scale, visible PID); classifier rules `VR_AT_REFRESH` and GPU (VR) on ASW or scale < 1 (analytics.md §7.3)
  with a `CLASSIFIER_VERSION` increase and the DEC-153 relabel; advice texts; a Sensors & coverage row (DEC-151).
- Failure isolation (AGENTS.md §15): the VR process may crash, hang in an IPC call to `OVRServer_x64.exe` or return
  garbage while the GPU, cooler and session sources keep running; the supervisor restarts it with backoff; the
  absent runtime, a stopped service and no headset are normal states (`ovr_Detect` first, documented by third-party
  bindings only *(unverified)*).

### 3.2 SteamVR (OpenVR)

- SteamVR was not probed. Steam's default library folder grants write to
  Users (`S-1-5-32-545`), so SteamVR in the default library fails §9.4 step 3; a SteamVR install there runs from a
  user-writable folder. Loading `vrclient_x64.dll` into a Perfy process would then load user-writable code into the
  reader's agent; the threat model accepts vendor code in the agent only from admin-only folders (TM-17, TM-22).
- No test path exists for SteamVR: no SteamVR headset known *(unknown)*.

### 3.3 OpenXR, Windows Mixed Reality, streaming apps

- OpenXR gives no cross-process performance API (none found); the only way is an implicit API layer loaded into each
  OpenXR game process, which puts Perfy code into third-party processes, needs admin registration and can conflict
  with anti-cheat software *(unverified)*. Rejected under §4.1.
- Windows Mixed Reality is removed from this Windows version; nothing to read.
- Virtual Desktop and Steam Link expose no public API (search 2026-10-16); their overlays show timing to the user.

## 4. Risks

### 4.1 Security

- LibOVR in Perfy needs three exceptions to current controls at once: a process without the Microsoft-signed-only
  policy (security-architecture.md §5), a writer SID other than SYSTEM, Administrators and TrustedInstaller on the
  vendor folder (threat-model.md §9.4 step 3), and trust by signer and version window for a non-driver vendor DLL
  (TM-18 allows it today only for ADLX, ADL and NVML). Each exception widens what a compromised Meta service or
  runtime update can run in the reader's session; the blast radius stays the reader account (TM-21), since no
  elevated or service process would load it.
- The VR process exchanges data with `OVRServer_x64.exe` through the runtime's own IPC, which Perfy cannot audit;
  the module audit (§9.4 step 7) would see what the runtime loads into the process, nothing about the IPC.
- OpenXR API layers run inside third-party game processes: Perfy would execute code in processes it does not own,
  which no current Perfy component does; rejected.
- OpenVR from the default Steam folder loads user-writable code; rejected while TM-17 and TM-22 hold.
- Every option that builds changes the wire format, a mitigation set and the vendor allow-lists: a diff review
  (gate-checklists.md §11, MC-04, MC-05, MC-08, MC-09) and a gate before the first run with the library, like SG3a
  (§6) for ADLX.

### 4.2 Licence

- The Oculus SDK licence restricts use to Oculus Approved Products and redistribution to the SDK in its entirety
  [M2]. Perfy would commit no SDK file, but own declarations of LibOVR structures are derived from SDK documentation;
  whether that is allowed for a project published under an open licence later (DEC-04) is unknown and would need
  the user's legal judgement.
- OpenVR (BSD-3-Clause) has no such restriction.

### 4.3 Failure isolation

- A hang inside a LibOVR call (IPC to the Meta service) must not stop the agent's other sources: a separate process
  covers it, and the existing `contain.rs` runner (one thread per source, `catch_unwind`, hang report) covers the
  source inside that process. The supervisor's restart policy (1 s doubling to 60 s) would apply to the new
  process. No new failure class beyond those of ADLX and NVML (inferred).
- A runtime update while Perfy runs replaces `OVRServer_x64.exe` and possibly the DLL; the
  process must detect a version outside its window and report "not supported" (AGENTS.md §15, "Hardware
  incompatibility is a normal state").

### 4.4 Test coverage without hardware

- The default tier can cover the wire messages, the range checks, the classifier rules and the fault battery with
  a fake VR source (absent, unsupported, error, panic, hang, garbage values), as `testing.md` §18 requires.
- The real API path can be tested only with a connected headset; whether one is available for test
  sessions is unknown. SteamVR, Virtual Desktop and DisplayPort headsets: no test hardware known.
- [../../design/compatibility.md](../../design/compatibility.md) (test machines, testers, DEC-122) names no VR
  headset and no VR runtime (grep, 2026-10-16).

### 4.5 Maintenance

- LibOVR has been unsupported by Meta since 2022-08-31 [M4]: a runtime update can remove `ovr_GetPerfStats` or
  change its behaviour without notice, and the only signal would be a failing probe on a headset.
- The runtime updated itself on 2026-10-15 (§3.1): each update needs a check that the version window still holds,
  which only the headset owner can run.

### 4.6 Value

- No second was labelled VR in 30 days of data (§2.4). Headset-side timing would change the label of VR seconds
  only: GPU (VR) when ASW is active or the scale is below 1, `VR_AT_REFRESH` instead of UNCONSTRAINED with
  `VR_NO_FRAMES`. The current rules already give GPU (VR) at high 3D use, `encoder_bound` and `air_link`.
- The Meta runtime's own tools (Oculus Debug Tool performance overlay *(unverified for the current Meta Horizon Link
  app)*) and SteamVR's frame timing graph show headset-side timing to the user today.

## 5. Effort estimate per option

Basis: CP.1 (NVML in the agent, a comparable new vendor library without third-party crates) took 11 implementation
commits on 2026-10-10 and 11 review-fix commits (R26, R26b, R26c) up to 2026-10-13 (`git log --grep`, counted
2026-10-16). VR adds a new process, a wire version and classifier rules that CP.1 did not need. Estimates; one agent
session is about one context window of work.

| Option | Work | Commits | Agent sessions | Gates and reviews | User time |
|---|---|---|---|---|---|
| A build (Meta only) | A0 dev-only probe (not shipped, non-elevated) that opens an invisible LibOVR session while a Link game runs, and records whether the stats arrive and the structure layout; stop here if not. A1 options round on the three control exceptions (§4.1) and the LibOVR declarations (§4.2). A2 crate for the LibOVR declarations (a fifth `unsafe` crate or an extension of an existing one: AGENTS.md §7 and a DEC, like DEC-123), loader rule, `perfy-agent --vr` process and supervisor change, agent protocol 4 with golden frames and decoder campaigns, `vr.*` series, classifier rules with fixtures and `CLASSIFIER_VERSION`, advice, window rows, fault battery, documents. A3 review fixes | 30-45 | 6-9 | diff review (gate-checklists.md §11: MC-01 to MC-09), a gate before the first agent run with LibOVR (as SG3a §6), threat-model refresh, one staged MSI install; no cargo-vet change if no third-party crate | 2 headset sessions (probe, acceptance), about 30-60 min each; the A1 decisions |
| B drop | PROGRESS M8 row, analytics.md §7.3 and sensors.md §8 say the spike was dropped and why | 1-2 | 1 (this report's follow-up) | none (documents only) | the decision |
| C drop headset timing, fix the existing path | B, plus VRS-F02 (no PresentMon target during VR) with tests, the `VR_NO_FRAMES` wording, the VR map documented, and one recorded Quest Link session replacing synthetic F13 | 5-8 | 1-2 | covered by the next release's diff review (perfy-analyze is in the privileged list, gate-checklists.md §11); no new gate | 1 headset session of about 30 min (optional) |

## 6. Options and recommendation

- **A Build.** Minimum viable scope: Meta PC runtime only (Link and Air Link), read-only `ovr_GetPerfStats` from an
  invisible session in a separate agent process, 1 Hz series for app and compositor dropped frames, ASW active and
  presented frames, app GPU time and the adaptive GPU scale; classifier rules `VR_AT_REFRESH` and GPU (VR) on ASW
  or scale < 1. No SteamVR, OpenXR or streaming apps. Needs the three control exceptions of §4.1 and a licence
  judgement (§4.2), depends on an API Meta stopped supporting on 2022-08-31, and is testable only with a
  headset.
- **B Drop.** Headset timing is not read. What stays: the VR workload label for Link streaming (rule 1), the
  `encoder_bound` and `air_link` tags, GPU (VR) from high 3D use, the `VR.encoder`, `VR.gpu` and `VR.airlink`
  advice at confidence ≤ Medium, and `VR_NO_FRAMES` for VR seconds without a limiter. Limits that stay: no
  dropped-frame, reprojection or per-frame GPU time data for VR; other runtimes undetected (VRS-F01); a VR game can
  still be a PresentMon target (VRS-F02).
- **C Drop headset timing and fix the existing path.** B, plus actions 3 to 6: no PresentMon capture during VR, the
  limit stated where the user reads VR labels, the user map documented for other runtimes, and the VR rules checked
  on one real Link session.

Recommendation: **C**. Reasons: A cannot be built inside the current security model without three exceptions
(§4.1) for an API its vendor no longer supports (§4.5), under licence terms whose fit with publication is unknown
(§4.2); its gain is limited to VR seconds, of which there were none in 30 days (§2.4), and the runtime's own tools
already show headset timing to the user (§4.6). B leaves two known defects (VRS-F01, VRS-F02) that C fixes or
documents for 5-8 commits and no new gate.

## 7. Actions

Actions 2 to 6 assume option C; action 7 replaces them if option A is chosen.

1. The user decides question 1 (build, drop, or drop and fix).
2. Record the decision (VRS-F04): the M8 row of [../PROGRESS.md](../PROGRESS.md) ("VR spike: dropped, see
   N3-vr-spike.md"), analytics.md §7.3 (replace the conditional paragraph with the decision and this report's
   link), sensors.md §8 (the B6 line). The plan's backlog item "VR deep metrics" stays in the backlog.
3. VRS-F03: record one Quest Link session of about 30 min with one VR game: the user plays while Claude runs a
   non-elevated console host with its own data folder and `--record` (the only trace recorder built; `perfy export`
   has no `--trace` option in 0.1.361, checked 2026-10-16), scrubs the trace (testing.md §5), checks
   that rule 1 fires and that the 5 % codec share holds, and replaces the synthetic F13 with the recorded trace (F13b
   stays synthetic unless the session is encoder-bound). Depends on question 4.
4. VRS-F01: per question 2 (recommended: document the `[analytics] vr = [...]` map for SteamVR, Steam Link and
   Virtual Desktop users in the README's configuration section and in the VR workload's glossary text; no new
   seed name).
5. VRS-F02: `presentmon_target_or_why` names no target while rule 1 holds (a new `NoTarget` reason, counted like
   the others); a classifier test for a VR second with a foreground 3D process; search the other frame-target
   consumers for the same omission (bug-classes.md), add a bug class if none fits.
6. Window: per question 3 (recommended: the `VR_NO_FRAMES` text in `glossary.rs` and Explain says that Perfy does
   not read the headset's frame timing and that the VR runtime's own performance overlay shows it); an
   `egui_kittest` query test for the text.
7. Option A only: run step A0 of §5 first (dev-only probe with the headset, non-elevated), and stop with a short
   addendum to this report if the invisible session gets no stats; otherwise the options round A1 before any
   shipped code.

## 8. Open questions

1. Build, drop, or drop and fix? Options: A build the Meta-only scope of §6 (30-45 commits, a gate, three control
   exceptions); B drop (1-2 commits); C drop headset timing and fix the existing VR path (5-8 commits).
   Recommendation: C (§6).
2. Detection of VR runtimes other than Meta Link (VRS-F01)? Options: A add seed names (for example SteamVR's
   `vrcompositor.exe` with a 3D share, the Virtual Desktop streamer) to rule 1, with names and thresholds
   *(unverified)* and no hardware to check them, a `CLASSIFIER_VERSION` increase and a relabel; B keep rule 1 and
   document the user map `vr = [...]` where a mislabelled VR second would be noticed; C no change. Recommendation:
   B, because no such runtime was probed and the map already gives the user the fix; reconsider A when a
   tester with SteamVR or Virtual Desktop reports (DEC-151 invitation).
3. Where the window states that headset timing is not read? Options: A the `VR_NO_FRAMES` text (glossary and
   Explain) only; B also a VR row in the Sensors & coverage Hardware support card (DEC-151), shown only when the
   store has VR seconds; C nowhere. Recommendation: A, because the text appears exactly where a VR label is read,
   and the Hardware support card lists hardware components, which a headset is not in Perfy's inventory.
4. Is the headset available for one recorded Link session (action 3)? Options: A yes, at the next VR session of the
   user's choice (about 30 min); B later, F13 stays synthetic meanwhile; C no, F13 stays synthetic. Recommendation:
   A, because the VR rules have never seen real data (VRS-F03) and the session costs no code.
