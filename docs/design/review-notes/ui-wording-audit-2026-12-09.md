# UI wording audit

Summary: the window states several conditions without the action, the actor or the place they need, and uses
internal names (mark, helper, broker, collector, catalogue, series, allow-list, sealed, relabel) that it never
explains. The worst case is the safety stop of PawnIO and the Ryzen Master SDK (W-01 to W-04): its explanation hides
the remedy behind "an administrator removes the mark", and two other texts say the vendor component changed the
system, which the check cannot know. 17 findings: 2 Major (wrong statements), 15 Minor (clarity). No text was changed
by this audit.

As of: 2026-12-09 (main at 9ad7e76e; installed build 0.3.122)

Status: rewrites applied on 2026-12-09 (items 496, 497 and 498: b19a29d3, 02102f78, a78fbbbf, c9acf4d4 and
86b35950). Differences from the proposals below: W-01 ends in the future tense ("Perfy will read PawnIO's
sensors again within a minute") and points to the line "What changed"; W-07 found a third wrong statement
(`VendorRuntimeMissing` is a Visual C++ runtime file missing from System32, not the vendor's software, BC-3291);
W-09 names the one switch the service reports (`[vendors] adlx`; `pawnio` and `rmsdk` are read by nothing, item
499); W-14 found that the agent is part of Perfy's core feature, so a missing `perfy-agent.exe` is repaired, not
added; W-16 keeps the series names in the advice Details' inputs (a technical list).

## 1. Scope and method

- Every string literal of `crates/perfy/src` outside tests with at least four words and 25 characters (1,110), read
  one by one; the strings of `perfy-model`, `perfy-collect` and `perfy-analyze` that the window shows (2,119),
  screened for the same patterns. Extraction: a tokenizer of Rust literals that drops comments, `#[cfg(test)]`
  modules and `*tests*.rs` files.
- The class searched for, from the safety stop's text: (a) an instruction without its actor, place or method ("an
  administrator removes the mark"); (b) an internal name the window never defines ("the mark", "helper"); (c) a
  convoluted or double negation ("a change it could not rule out as caused by"); (d) a pointer that does not say
  where to look ("see About", "see the service log"); (e) a statement that is not true in every case it is shown for.
- Out of scope: the command-line output (`perfy report`, `perfy export`), the debug-build assertion texts (the two
  `BC-2976` messages are `cfg(debug_assertions)` only), metric descriptions (`MetricDef::meaning`, not shown by the
  window), and the advice texts' substance (reviewed in their own items).

## 2. Findings

### W-01 (Minor) The safety stop's explanation

- Where: `ui/off.rs` `stop_explanation`, shown under the source's row on About (Sources) and on Components; the
  command and "Copy the command" follow it.
- Now: "Perfy switched PawnIO off: while its helper started, Windows reported a change it could not rule out as
  caused by PawnIO. Nothing is wrong with the hardware. To use it again, an administrator removes the mark; Perfy
  resumes within a minute."
- Problems: "its helper" is an internal process; "a change it could not rule out as caused by" is a double negation
  that names no change; "the mark" is never defined (it is the registry value the command deletes); "an
  administrator removes" names neither the reader's own role nor the method, although the command below is the
  method; "Perfy resumes" does not say what resumes.
- Proposed: "Perfy turned PawnIO off as a precaution: Windows' list of drivers and services changed while PawnIO was
  starting, and Perfy cannot tell whether PawnIO made the change. The line "What changed" below names it; it is
  often another program, such as a vendor utility that installs its own driver when it starts. Your hardware is fine.
  To turn PawnIO back on, open Terminal as administrator, paste the command below and press Enter. Perfy reads
  PawnIO's sensors again within a minute."
- Case: on 2026-11-28 a storage vendor utility's transient driver service caused this stop (item 446).

### W-02 (Minor) The stop's detail is an internal enum name, cut mid-word

- Where: the broker's detail, shown verbatim in weak text under W-01 (`pages/sensors.rs` `off_lines`) and in the
  hardware report.
- Now: "UnexpectedSideEffect: 2 side effect(s): new service <vendor>Sata" (the service is `<vendor>SataModeReader`;
  the vendor's name is left out here).
- Problems: `UnexpectedSideEffect` is a reason code; the broker-to-collector status detail holds 64 characters
  (`perfy_wire::broker::DETAIL_LEN`) and the 40-character prefix leaves 24 for the change, so the name is cut, with
  no mark of the cut.
- Proposed: the broker sends the changes only ("new service <vendor>SataModeReader; new service key ..."), the
  window shows them as "What changed: ..." and ends a cut text with "…". The full list stays in the registry value
  and the event log. A broker change: security review.

### W-03 (Major) "The vendor component changed the system configuration"

- Where: `ui/source_names.rs` reason text of `UnexpectedSideEffect` and of `StopNotRecorded`;
  `perfy_model::status::ReasonCode::describe` (Now's cards, the hardware report).
- Now: "The vendor component changed the system configuration, so Perfy stopped using it."
- Problem: the side-effect check cannot tell who made a change in the window; the stop of 2026-11-28 came from another
  program. The text blames PawnIO or the SDK as a fact.
- Proposed: "Windows' drivers and services changed while it was starting, and Perfy cannot tell whether it made the
  change, so Perfy turned it off as a precaution."

### W-04 (Minor) "Record the stop"

- Where: `ui/off.rs` `not_recorded_explanation`, `not_recorded_end`, `notice_text` ("and could not record the stop
  yet"); `ui/source_names.rs` (`StopNotRecorded`); `ReasonCode::describe`.
- Now: "The stop could not be recorded yet, so there is no command to run: Perfy tries to record it again about every
  minute, and the command that turns it back on appears here once it is recorded." and "If Perfy still cannot record
  the stop when Perfy's hardware sensors service stops (for example when Windows restarts), the stop ends and Perfy
  tries PawnIO again when the service starts."
- Problem: "record the stop" is the broker writing a registry value; the user cannot tell what is recorded, where,
  or why it matters.
- Proposed: "Perfy has not yet saved this decision in the registry, so there is nothing to undo yet. It tries again
  every minute, and the command to turn PawnIO back on appears here once the decision is saved. If it is still not
  saved when Windows restarts, Perfy tries PawnIO again after the restart."

### W-05 (Major) The part-restart interval differs between two texts

- Where: `ReasonCode::describe` (`PartRestarting`, Now's cards) and `ui/source_names.rs` (About).
- Now: "a part of the collector keeps failing; it is retried about every 20 minutes" against "A part of the collector
  keeps failing; it is retried a few times about once an hour."
- Problem: the collector retries a part when the oldest of its exits leaves the last hour
  (`perfy-collector/src/host.rs` `part_status`, D30, DEC-136); the 20-minute text is wrong. Both name "a part of the
  collector" without saying which.
- Proposed: "<the part, for example storage>: it keeps failing; Perfy tries it again when its first failure is an
  hour old." One text, from one function.

### W-06 (Minor) Now's cards fall back to the reason codes' developer texts

- Where: `pages/now/cards.rs` `reason_phrase`, last arm `r.describe()`.
- Now, for example: "requires administrator rights (runs in the broker)", "the vendor component version is not on the
  allow-list", "the vendor component hash is not on the allow-list", "a folder on the path is writable by
  non-administrators", "the required driver is not running", "this Windows build is not on the allow-list", "the
  helper process keeps failing".
- Problems: "broker", "allow-list", "hash", "helper" are internal; no text names the component or the remedy, while
  `ui/source_names.rs` already words most of these states for users.
- Proposed: the cards use one user text per reason (the `source_names` sentence, shortened), with the component's
  name; `describe` stays for logs.

### W-07 (Minor) Vendor component reasons name neither the component nor the remedy

- Where: `ui/source_names.rs` reason texts.
- Now: "The vendor runtime is not installed (for AMD sources: the AMD display driver).", "The vendor component's
  version is not one Perfy accepts.", "The vendor component's signature is invalid or not the expected signer's.",
  "The vendor component is not a build Perfy accepts.", "A folder on its path can be changed by non-administrators,
  so Perfy does not load it.", "The driver it needs is not running."
- Proposed: name the component and the action, per source; the versions below show the form only, for example
  "PawnIO 2.1 is installed; Perfy reads
  PawnIO 2.2 and later: install the current PawnIO release.", "The PawnIO driver is not running: restart Windows; if
  it stays stopped, reinstall PawnIO.", "The folder C:\... can be changed by any user, so Perfy does not load the
  Ryzen Master SDK from it: reinstall the SDK in its default folder."

### W-08 (Minor) "An administrator can delete it"

- Where: `pages/health.rs`, the data set aside by setup.
- Now: "... setup moved the data folder aside because its permissions had been changed. An administrator can delete
  it when that history is no longer needed."
- Proposed: "... To free the space once you no longer need that history, delete the folder in File Explorer; Windows
  asks for administrator approval."

### W-09 (Minor) "config.toml" and "the configuration" without a place

- Where: `ui/source_names.rs` ("It is turned off in config.toml."), `ui/support.rs` ("It is turned off in the
  service's configuration."), `pages/now/cards.rs` ("disabled in config.toml"), `ui/off.rs` `history_text` ("while it
  is turned off in the configuration"), `pages/sensors.rs` ("config.toml was rejected: ..."), `pages/health.rs`.
- Problem: no text says where the file is (`C:\ProgramData\Perfy\config.toml`, closed to users) or which setting.
- Proposed: "It is turned off in Perfy's service settings (C:\ProgramData\Perfy\config.toml, setting <key>); editing
  the file needs administrator rights."

### W-10 (Minor) Access refused: "not a Perfy reader", "holds the pipe name"

- Where: `ui/source/mod.rs` (`Access denied: this account is not a Perfy reader, or another account holds the pipe
  name`, twice), `ui/app.rs` ("not Perfy's reader account").
- Problem: "reader" and "pipe name" are internal; there is no remedy.
- Proposed: "Perfy's data is readable only by the account that installed Perfy, and this window runs as another
  account. Sign in with that account to see the data." The remedy for a change of account (reinstall from the new
  account) is to be checked against docs/install.md before it is written.

### W-11 (Minor) "The program serving the Perfy pipe is not the Perfy service"

- Where: `ui/source/mod.rs` (three texts: the status, the title "Perfy refused the program serving its pipe", the
  short "Connection refused: the pipe server is not the Perfy service").
- Proposed: "Another program uses the name Perfy uses to reach its service, so Perfy did not connect, to protect your
  data. Restart the computer; if this message comes back, a program on this PC imitates Perfy's service."

### W-12 (Minor) Internal names in status texts

- `ui/source_names.rs`: "Its helper keeps failing; Perfy restarts it every 10 minutes." -> "It keeps failing;
  Perfy tries it again every 10 minutes."; "Every sampled sensor: the collector runs without its sampling" and
  "Measurements: the collector stores nothing while it runs without its store" -> say what the user loses and that
  Perfy's service restarts the part.
- `pages/sensors.rs`: "Listed as Ok, but it delivers nothing: the catalogue has no series of this source." ->
  "Listed as working, but Perfy has stored no reading from it."; "sample() did not return within" (a function name)
  -> "A read did not finish within"; "one per tick" -> "one per reading interval".
- `pages/sensors.rs`: "accepted by its signer and version window but not an audited build: the agent loads it and
  logs the difference" -> "a version Perfy accepts but has not checked file by file: Perfy uses it and notes it in
  its log"; "the agent refuses it too" -> "the Perfy agent does not use it either"; "which the device always admits"
  -> "and PawnIO always lets administrators in, so this check needs a window opened without administrator rights".
- `pages/sensors.rs`, relabel: "Of which up to ... for the relabel after a classifier upgrade", "the rest waits for
  newer data to be sealed (within 4 h)" -> "updating the stored seconds to the new workload rules" and "the rest is
  updated within 4 h, once its block of data is closed".

### W-13 (Minor) Pointers that do not say where

- `ui/app.rs`: "...; see About" (four texts about the agent) -> "About, Sources, row Perfy agent".
- `ui/support.rs`: "(see Sources)" -> "(About, Sources)".
- `pages/health.rs`: "Writes failed: the writer reported an error (see the service log)": the log is in
  `C:\ProgramData\Perfy\logs\`, closed to users -> say the error itself, and that an administrator can read the log
  there.

### W-14 (Minor) Statements without a reason or a consequence

- `ui/power.rs`: "approximate until the Perfy service restarts" (why, and whether to restart).
- `ui/power.rs`: "it needs the Perfy agent and the vendor's library" -> name the library (AMD display driver, NVIDIA
  driver) and the agent's state.
- `ui/local.rs`: "perfy-agent.exe is not installed in ... (the installer's Agent feature)" -> "add it with Settings >
  Apps > Perfy > Modify".
- `pages/compare.rs`: "..., or recompute offline." (no such action exists in the window).
- `pages/recording.rs`: "Until the settings are saved again it records, and keeps at least the history its last saved
  choice keeps." -> "Until you save the settings again, Perfy keeps recording and keeps the history of the last saved
  choice."
- `pages/now/cards.rs`: "off or not reported by the agent"; "vendor runtime not installed" (which one).
- `ui/off.rs`: "Opens Components at what Perfy reads through this source"; "their series have no data since Perfy
  switched PawnIO off" -> "no readings since ...".

### W-15 (Minor) Raw diagnostic details look like messages

- Where: the collector's and broker's details shown verbatim in weak text (About, Sources), for example "not read
  yet: the D3DKMT calls settle after a slow or failed call", "no GPU has answered ADAPTERPERFDATA yet".
- Proposed: a label "Technical detail:" before them, so they read as data for a bug report.

### W-16 (Minor) Internal terms in advice inputs

- Where: `perfy-analyze` input lines, for example "(an older collector)", "the label rollups do not pair the two per
  second", "telemetry {series} of the integrated GPU".
- Proposed: "(not read by this version of Perfy's service)", "Perfy's hourly summaries do not tell whether both
  happened in the same second".

### W-17 (Minor) The safety-stop notice on Now does not say what to do

- Where: `ui/off.rs` `notice_text`: "Board sensors are off: Perfy switched PawnIO off after a safety check. CCD, DIMM
  and board temperatures, voltages and fans are not read.", with the button "How to turn it back on".
- Proposed: "Board sensors are off: Perfy turned PawnIO off as a precaution after a change to Windows' drivers. CCD,
  DIMM and board temperatures, voltages and fans are not read until you turn it back on." The button stays.

## 3. Actions

- 496: apply the rewrites W-01, W-03 to W-14 and W-16 to W-17 in the window (one text per state, from one function;
  tests on the new texts; screenshots where a page changes).
- 497: W-02, the broker's side-effect detail without the reason-code prefix and the window's "What changed" line
  (broker change: security review).
- 498: W-15, the label of raw details.

## 4. Open question

- Apply the rewrites as proposed above, or review them first: recommendation, apply them as proposed (496), since
  each keeps the text's facts and adds only the actor, the place or the action.
