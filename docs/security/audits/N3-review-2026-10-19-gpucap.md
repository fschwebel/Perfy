# N3 review: GPU power and hotspot limits (#79, GPU-POWER-CAP)

Diff review of `1569458e..HEAD` (0d3c1c60, dc310e7d, d48d9d93 and the fault-test commit) before the agent build that
contains it runs as the installed agent (AGENTS.md §6: vendor-library calls and a wire change). Verdict: no write to
the GPU, no new privilege, process, dependency, network access, DACL or elevated path; the new ADLX calls are getters
through the existing verified loader, and the two new metric codes stay inside the closed `AgentMetric` set that the
collector validates. One Low finding (GC-F01, documentation) fixed in the same commit; two Info items.

Status: self-review of 2026-10-19 by the session that wrote d48d9d93 and finished dc310e7d, not an independent
reviewer. It was accepted for release 0.1.448 on 2026-10-19, with an independent `security-review` of
the same range to follow (next step 89, done). Severity
scale: [../../dev/report-style.md](../../dev/report-style.md#6-findings-and-severity). Corrected on 2026-11-01 after
the independent review of the range (N4-GPUCAP-04, -06 and -10): three statements of §2, each marked there. The
agent's handling of a failed tuning read changed after this review (N4-GPUCAP-02, [ipc.md](../../design/ipc.md)).

## 1. Scope and method

- Range: `git diff 1569458e..HEAD` (25 files). Read in full: `perfy-gpu-amd` `adlx.rs` (`Session::tuning`,
  `Tuning`), `monitor.rs` (`power_limits`, `power_cap_w`, `hotspot_limit_c`); `perfy-agent` `gpu.rs` (`caps_of`,
  `add_caps`, `recaps`, `cap_values`, the open and re-read paths); `perfy-wire` `agent.rs`; `perfy-collector`
  `agent_hub.rs` (`samples_in`, unchanged); `perfy-analyze` `mapper.rs`, `score.rs`, `tags.rs`, `inventory.rs`.
- Checks run: `cargo xtask check` (exit 0 at each commit); a search of `crates` for `SetPowerLimit`, `SetTDCLimit` and
  any `.Set*` slot call (only the doc comment of `Tuning::power_limit` names them).


## 2. Requested checks

| Check | Result |
|---|---|
| Hardware writes (DEC-107) | None. `Session::tuning` calls `GetGPUTuningServices`; `Tuning::power_limit` calls `IsSupportedManualPowerTuning`, `GetManualPowerTuning`, `QueryInterface(IADLXManualPowerTuning)`, `GetPowerLimitRange`, `GetPowerLimit`. No `Set*` slot is referenced in `crates`. The agent runs as the user, never elevated |
| Vendor code loading | Unchanged: the same `Session`, opened through the verified loader with the SG3a pins and signer; the tuning interfaces come from the initialised ADLX system. The 10-minute module audit still covers what ADLX loads for tuning |
| Unsafe code | Seven new `unsafe` blocks in `perfy-gpu-amd` (allowed crate: two in `Session::tuning`, five in `Tuning::power_limit`; corrected 2026-11-01, first counted as five), each with a `// SAFETY:` comment; out pointers are locals; returned interfaces go through `Iface::from_raw` or `query` (null refused) and are released by `Iface`'s drop, which borrows the session, so none outlives `ADLXTerminate` |
| Vtable layouts | From the pinned `amd-adlx` commit (TM-12). Corrected 2026-11-01 (this said "audited types"): the M4a.0 audit checked argument by argument the six interfaces called then, and `IADLXGPUTuningServices` and `IADLXManualPowerTuning` only in its method-order check; both were compared with the SDK headers argument by argument on 2026-10-31 and 2026-11-01 (`supply-chain/audits.toml`, N4-GPUCAP-10). The probe of 0d3c1c60 read plausible values here (-30..+10 %, 0 %) |
| Untrusted values from ADLX | `power_cap_w` refuses an inverted range, a current value outside it, a range maximum at or below -100 %, a sensor maximum or a result outside 1-2000 W; `hotspot_limit_c` refuses values outside 50-150 °C; no integer arithmetic. A GPU's limit is used only when its PnP id matches the one at open; a failed re-read clears every cap |
| Wire | Codes 27 `PowerLimit` and 28 `HotspotLimit` appended to the closed `AgentMetric` enum; no layout change. An unknown code is refused (`UnknownTag`); agent and collector of different builds are refused at the `Hello` (build id), as for the CP.1 codes 13-26, which also kept the protocol number. The collector accepts only declared, supported metrics of known GPUs, finite, within the per-series rate (`samples_in`); the assembler flags a value outside the catalogue's plausible range IMPLAUSIBLE (`perfy_model::metrics::PLAUSIBLE`: 0-3000 W and -40-200 °C for the two limits). Corrected 2026-11-01: this said "the assembler applies `AgentMetric::range`", which no collector code calls (N4-GPUCAP-04) |
| Classifier | Measured limits range-checked where read (`score::gpu_power_cap_w`, `gpu_hotspot_limit_c`); garbage falls back to the prior, never to a forced tag; limits alone are no adapter reading. No panic path on stored values |
| Fault isolation (AGENTS.md §15) | A failing or unsupported tuning read declares both metrics `NotSupported`, and every other metric keeps sampling; a panic or hang in the read is contained by `contain.rs` like any GPU source call. Tests: `the_power_cap_conversion_takes_only_plausible_inputs`, `the_power_and_hotspot_limits_are_declared_and_sent`, `a_failed_or_garbage_power_limit_re_read_never_sends_a_stale_or_wrong_cap`, `the_live_path_tags_a_gpu_at_its_power_or_hotspot_limit` |

## 3. Findings

### GC-F01 ipc.md does not list the new metric codes (Low)

- Status: fixed in this commit.
- Location: `docs/design/ipc.md` §7 (the CP.1 codes 13-26 are listed; 27 and 28 were not).
- Finding: ipc.md §7 is the reference for what the collector accepts from the agent and missed the two codes of
  dc310e7d. AGENTS.md §6 and ipc.md §2 say a wire change bumps the protocol; the agent pipe follows the CP.1
  precedent (appended metric codes, same protocol, one-build pairing at the `Hello`).
- Fix: a paragraph after the CP.1 one, stating the codes and that the protocol stays 3 for the same reason.

### GC-I01 The percentage-to-watt conversion is verified on one card (Info)

- The conversion assumes the board-power sensor range maximum is the watt value of the slider's maximum (GP-06),
  probed only on the development PC's graphics card. Where it does not hold, the cap is off by the ratio of the two, and a plausible but
  wrong value passes the checks; the measured value takes precedence over the prior. Accepted by the choice of
  2026-10-16.

### GC-I02 Self-review (Info)

- Written by the session that wrote the code. It covers the items AGENTS.md §6 names but is not independent.

## 4. Commits reviewed

| Commit | Item | Result |
|---|---|---|
| 0d3c1c60 | GP-R1 probe: `Session::tuning`, `Tuning::power_limit`, `Monitor::power_limits`, example | Getters only |
| dc310e7d | Agent: conversion, declaration, re-read, wire codes 27 and 28, catalogue | GC-F01 |
| d48d9d93 | Classifier: mapper, priors, tag rules | No finding |
| this commit | `recaps` and its fault test; ipc.md (GC-F01); this review | - |
