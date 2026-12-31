# Report style

Rules for every written report in Perfy: `perfy report` output and advice text, security gate audits, capability,
acceptance, overhead and cross-check results, run records and review reports. Reports are factual and concise, give
evidence and an as-of date for each claim, use SI units, rate findings on one severity scale and redact identifiers by
default.

Status: v1, revised 2026-11-07, checked against the code 2026-12-31 (0.3.485)

## 1. Scope

| Report | Location | Notes |
|---|---|---|
| Workload report | `perfy report` (Markdown: the Advice page's groups, then the evidence of each workload) | layout in [../design/advisor.md](../design/advisor.md#7-outputs); written by the client in the user's context; redacted by default; golden tests |
| Advice and day-0 items D# | Advice page, `perfy report` | rules in section 5 |
| Coverage and machine checks | `perfy-collector doctor` (offline), the About page (sources), the Components page (hardware support) | status per source; golden tests with redacted values |
| Security gate audits | `docs/security/audits/SG#-<date>.md` | method and checklist in [../security/gate-checklists.md](../security/gate-checklists.md) |
| Threat model refresh | [../security/threat-model.md](../security/threat-model.md) | at every gate |
| Capabilities | `docs/hardware/capabilities.md` | no serial numbers |
| Cross-check (V7) | `docs/hardware/cross-check.md` (not written yet) | protocol in [testing.md](testing.md) |
| Acceptance (V4), overhead (V5) | `docs/dev/acceptance.md` (not written yet), [overhead.md](overhead.md) | protocol in [testing.md](testing.md) |
| Run records | `docs/dev/runs/<id>.md` | command, start UTC, ETA, end criteria, stop procedure |
| Review reports on request | Markdown file in the repository or a local folder | UI/UX, code quality, security assessment |

## 2. Wording

- English. Short sentences, active voice, one statement per sentence.
- Factual and neutral: no idioms, metaphors, figures of speech, jokes, rhetorical questions, marketing language,
  intensifiers, exclamation marks or emojis.
- Precise: name the component, metric, unit, time window and source. Use the plan's IDs (`Mx.y`, `SG#`, `D#`, `S#`,
  `F#`, `V#`, `R#`, `BC-nn`) instead of descriptions.
- Quantified: give the number and its baseline instead of "significant", "a lot" or "much faster".
- Typed statements: say whether a statement is measured (with method), documented (with source), inferred (with the
  reasoning), estimated (with the basis) or unknown. Mark a claim that has not been checked *(unverified)*. Write "not
  measured" or "unknown" rather than guessing.

| Avoid | Write instead |
|---|---|
| "The other headline is an old friend wearing a new coat." | "SG2-F04 is the same pipe-squatting class as SG1-F02 (BC-12), now in the agent client." |
| "Memory is a real bottleneck." | "MEM was the dominant limiter in 12 % of GAME seconds over 9 sessions (2026-10-20 to 2026-11-02 UTC)." |
| "The collector is super light." | "Collector CPU: mean 4.1 ms/s, p95 7.9 ms/s over 10 min idle (V5 limit: 15 ms/s mean)." |
| "You should definitely enable EXPO!" | "EXPO is off (memory at 4800 MT/s, kit rated 6000 MT/s, inventory 2026-10-03). Enabling it raises theoretical bandwidth from 76.8 to 96 GB/s." |

The numbers in the right column show the form only; they are not results.

## 3. Structure

1. Title: a name, not a sentence.
2. Summary: 2-4 lines, conclusion first (verdict, pass or fail, most severe finding).
3. Status or as-of line: `Status: ...` for design documents; `As of: YYYY-MM-DD (data window <from>-<to> UTC)` for
   reports on data.
4. Scope and method: what was examined (commit range, data window, machine profile, workloads) and how (commands,
   tools, skill and checklist used, sample counts).
5. Findings or results, ordered by severity and then by ID.
6. Actions: numbered next steps, each with a unique number the user can refer to.
7. Open questions, each with the options and one recommendation.
8. Evidence appendix for long command output or tables.

## 4. Evidence, dates and numbers

- **Every claim has evidence and an as-of date** (ISO 8601 date; UTC time when it matters). Evidence is one of: a
  command with the relevant output excerpt; a file path and line at a stated commit; a measurement with method,
  conditions, window, sample count and statistic; a source document or URL with its publication or retrieval date; a
  read-only probe with its date ("probed read-only on 2026-10-03").
- **Time-sensitive facts are always dated**: firmware, driver, OS and tool versions; advisories and CVEs; vendor
  product classes and price levels; OS servicing behaviour.
- **Measurements** state the statistic (mean, p50, p95, median of 60 s windows), the tolerance or pass criterion, and
  whether they passed. No more digits than the method supports (for example 0.1 °C, 0.1 W).
- **Thresholds** carry their provenance tag: `[MS]` documented by Microsoft, `[PAL]` from PAL, `[G]` from Gregg's
  USE method, `[P]` Perfy default ([../design/analytics.md](../design/analytics.md)).
- **Units**: SI only ([conventions.md](conventions.md#71-units)): GiB and MiB for memory and VRAM; GB for storage
  capacity and MB/s for storage throughput; bit/s with SI prefixes for network rates; °C, W, J, V, A, MHz, ms, µs; a
  space between number and unit (`16 GiB`, `42 °C`, `99.6 %`).
- **Number format in repository documents**: `.` as decimal separator; digits grouped in threes with a space above
  four digits (`16 974 905 344 B`); ranges with `-` or "to"; tolerances with `±`. `perfy report` writes numbers in
  the invariant format (`.` decimal point) whatever the user's UI number style, so a report reads the same wherever
  it is opened (DEC-99); the UI keeps the user's `FormatProfile`. CSV is always invariant.
- **Dates and times**: `YYYY-MM-DD`; times in UTC marked `UTC` or `Z`; local times only with the time zone named.

## 5. Advice text

- Free fixes come first; a purchase is suggested only after the free fixes and only when the evidence minimum of the
  workload is met (GAME, BUILD, AI, VR and RENDER minima:
  [../design/advisor.md](../design/advisor.md#61-evidence-minima-and-early-signals)). Before that, items appear as
  "Early signals (Low, n sessions)".
- Each item gives: the evidence (time share as dominant limiter, sessions, durations, peak values), the confidence
  (High, Medium or Low; inferred resources such as MEM_BW at most Medium), and the expected effect as a ceiling, not a
  promise (for example "up to 1/(1−H) × the frame rate"), with sources and as-of dates.
- Purchase advice stays at category and specification level (for example "a ≥ 120 Hz 4K display with VRR", "24 GB
  VRAM class"); no product names; software-stack support is listed as a criterion.
- Risky steps state preconditions and rollback: before a BIOS update, keep the BitLocker recovery key and suspend
  BitLocker for one reboot (D1); after enabling EXPO, a stress test and the 14-day stability watch (D2).
- Perfy never recommends disabling HVCI, VBS or Defender; it may show their measured cost. BIOS, EXPO, ReBAR and
  pagefile changes remain the user's decisions; reports show the measured before and after.

Example (day-0 item D3; illustration of form):

> **D3 Smart Access Memory is off.** The GPU's BAR is 256 MiB (inventory, 2026-10-03). Enable Re-Size BAR in the BIOS
> after the BIOS update (D1). Perfy checks the BAR size after the reboot. Confidence: High.

## 6. Findings and severity

Scale (the same as the planning reviews):

| Severity | Definition |
|---|---|
| Critical | Exploitable now, or certain data loss or corruption, privilege escalation, or a step that lets medium-integrity code reach admin or SYSTEM; or a security control the design relies on is missing or broken. |
| Major | A real weakness or wrong result that needs a specific condition (another local account, a server that is down, a particular workload), a control required by the plan that is absent, or advice that would be wrong or unsafe. |
| Minor | A defence-in-depth gap, a robustness or clarity issue, with no direct path to harm, data loss or wrong advice. |
| Info | An observation that needs no action; kept for context. |

- A gate closes only when every finding is fixed or accepted in writing. Accepting a Critical or Major finding is the
  user's decision, asked with options and one recommendation. A Minor finding may be scheduled with a target milestone.
- Machine checks (the advice items of the Advice page and `perfy report`) use Critical, Warning and Info; data
  sources use the `SourceStatus` values (Ok, Degraded, Unavailable, Disabled) with their reason codes.

Finding format (IDs are `<report ID>-F<nn>`, for example `SG2-F03`, so that they never collide with the checklist
item IDs `SG#-NN` of [../security/gate-checklists.md](../security/gate-checklists.md)):

```markdown
### SG2-F03 Broker pipe client does not check the server PID (Major)

- Status: open | fixed in <commit> | accepted on <date> by the user (reason)
- Location: <crate/file:line at commit>, or <component>
- Finding: what is wrong, in one or two sentences.
- Evidence: test, command and output, or reasoning with references.
- Impact: who can do what, under which condition.
- Fix or acceptance: the change made, or the reason for accepting it.
- Regression test: <test name> (tier). Bug class: BC-nn.
```

## 7. Redaction

- Reports and exports redact by default ([../design/advisor.md](../design/advisor.md#8-redaction-and-sanitising)) the
  Windows user name, the computer name, MAC addresses, SIDs, UUIDs and GUIDs, e-mail addresses (the git author's
  included) and network interface aliases; user-profile paths become `%USERPROFILE%\...`. `--no-redact` turns this
  off, and the report header then says so. With or without it, a disk is named by its model, never its serial number.
- Kept: hardware model names, firmware and driver versions, process image names (decision), workload labels.
- Never present because never collected: window titles, raw input-idle times, the SMBIOS UUID, SMBIOS serial numbers
  and asset tags.
- A redacted value is replaced by a placeholder that names its class (for example `<user-name>`, `<computer-name>`,
  `<mac>`, `<uuid>`, `<sid>`, `<email>`, `<interface-alias>`).
- Repository documents never contain personal identifiers: no user names, real names, e-mail addresses, serial
  numbers, UUIDs, MAC addresses or user-profile paths. Write "the user" and `%USERPROFILE%`. Leakcheck enforces this
  on tracked, staged, changed and new files ([conventions.md](conventions.md#4-fixtures-captures-and-redaction)).
- Strings that come from data are escaped by the `sanitize` module; links and images are never generated from data.

## 8. Checklist before a report is committed or handed over

1. The summary gives the conclusion in 2-4 lines.
2. Every claim has evidence and an as-of date; unverified claims are marked.
3. Units are SI with the agreed prefixes; times are UTC or name their zone.
4. Every finding has an ID, a severity, a status, evidence and an impact.
5. No idioms, marketing language or emojis.
6. No personal identifiers; redaction is on unless the header says otherwise.
7. Next steps and open questions are numbered.
