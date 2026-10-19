# Warning-colour review, 2026-10-10

Review of the warning (yellow) colour uses at 185fd5c, source of items Y-04, Y-05 and Y-10 (next step 11, proposal P3). Copied from a session scratchpad on 2026-10-12 so it survives scratchpad cleanup; text unchanged except user paths.

Status: source notes, kept as written.

```text
Perfy UI: warning-colour (yellow) review
=======================================
Scope: crates/perfy/src/ui at HEAD 185fd5c (2026-10-10), read-only. Static reading of the code; nothing was built or
run, so frequencies are estimated from the conditions, not measured on live data.
Rule applied (BC-302, BC-331, BC-374, PA-02/06/07, LUI-04/06): yellow = the user should look at it or can act on it;
an expected or normal state (idle device, source absent for a known reason, no game so no capture, not applicable,
value carried as estimated) is neutral or weak, one plain line; red = a real failure.

Colour tokens: widgets::warn_colour (dark #E8B84C, light #9A6200), widgets::error_colour, widgets::ok_colour,
visuals.weak_text_color, visuals.text_color. Helpers that end in yellow: widgets::level_colour (Level::Warn),
widgets::bar (share >= 0.80), widgets::sparkline (Thresholds.warn), sensors::status_colour (Degraded),
advice::state_colour (Advised, EarlySignal), cards::state_cell (any non-fine row whose source is not Unavailable),
cards::warn_value, cards::differ_mark, plus direct warn_colour calls.


1. Inventory
------------

Site (file:line)                     | Page            | What the user sees / condition                                                     | Colour today              | Verdict
-------------------------------------|-----------------|------------------------------------------------------------------------------------|---------------------------|---------------------------
app.rs:714-717                       | top bar (all)   | "Connecting" dot; Connection::Connecting (first attempt only, model.rs:573-576)   | yellow dot                | BREAKS: normal transient state; Settings:216 and History:543 show it neutral (Y-14)
app.rs:797-800                       | top bar (all)   | "label stale (n s)"; label.state older than LABEL_STALE_US (3 s)                  | yellow dot                | OK while connected (classifier stopped = look at it); differs from summary.rs on disconnect (Y-06)
now/summary.rs:35-38                 | Now             | "label stale (n s)"; age > 3 s OR collector not connected                          | yellow dot                | BREAKS on disconnect: yellow at once with "(0 s)", top bar waits 3 s; red banner already says it (Y-06)
widgets.rs:129-135 level_colour      | helper          | Level::Warn -> warn_colour                                                          | yellow                    | helper; see callers below
widgets.rs:143-148 bar               | helper          | share of a limit >= 0.80 yellow, >= 0.95 red                                       | yellow / red              | see callers
  now/cards.rs:1049 headroom         | Now cards       | mem.commit/limit, mem.used/total, VRAM used/dedicated (GPU table)                  | yellow >= 80 %, red >= 95 % | OK for memory/commit; VRAM >= 80 % in a game is normal (Y-10)
  now/cpu_card.rs:698 headroom_cells | Now CPU card    | PPT/TDC/EDC against their limits, Tctl against HTC limit                           | yellow >= 80 %, red >= 95 % | BREAKS (design question): PPT/EDC at 100 % and Tctl near 95 C are the normal all-core boost point on Zen 4/5 (Y-10)
  widgets/tile.rs:152                | Now strip       | Memory tile bar, used / installed                                                  | yellow >= 80 %            | OK
widgets.rs:196-200 sparkline         | Now strip       | Memory tile sparkline segments >= 80 % of installed (strip.rs:495; other tiles pass no limit) | yellow / red      | OK
widgets.rs:259 warn_colour           | token           | the token itself; hue within ~7 deg (CIE Lab) and dE 19-20 of chart colour 2       | -                         | see Y-04
palette.rs:43 / :54 (colour 2)       | History, Timeline, Now CCD table | CCD 1 line and swatch (cpu_view.rs:278), disk write / net send (palette::role), Build workload (palette::workload code 3) | amber, reads as the warning colour | BREAKS (perceived): routine series look like warnings (Y-04)
widgets/heat_strip.rs:47-66 cividis  | Now CPU strip, History | 80-100 % load cells (#E1CC5C..#FFE945)                                       | yellow                    | deliberate sequential map; reads close to the token (note under Y-04)
compare.rs:766-769                   | Compare         | note "These results are for the previous choices" (choices changed)                | yellow dot + yellow text  | OK (act: Compare again)
compare.rs:766-769                   | Compare         | note "From before the disconnection" (result from another connection)              | yellow dot + yellow text  | BREAKS: History shows the same note neutral (history/mod.rs:301) (Y-13)
compare.rs:785-795                   | Compare         | framed "Not comparable" when r.warnings non-empty                                  | yellow frame, dot, text   | OK (look at / pick other windows)
sensors.rs:30-37 status_colour       | Sensors table   | Ok green; Degraded yellow (Transient); Unavailable red (ANY reason); Disabled weak | yellow / red              | Degraded OK; Unavailable red for expected reasons BREAKS (Y-07)
sensors.rs:236-245                   | Sensors Agent   | "No agent in this session ..." (status.no_agent_in_session)                        | yellow dot                | inconsistent with 4 other treatments (Y-05)
sensors.rs:311-315                   | Sensors runtimes| RuntimeState::Unaudited ("accepted ... the agent loads it")                        | yellow text (long line)   | BREAKS: accepted, working state, nothing to do (Y-09)
sensors.rs:325-328                   | Sensors PawnIO  | Exposure::Unknown ("check failed (Win32 error n)")                                 | yellow text               | OK ("Check again" button)
sensors.rs:432-434                   | Sensors         | config.toml rejected (status.config_error)                                         | neutral                   | BREAKS the other way: actionable, shown neutral (Y-09)
advice.rs:251-258 state_colour       | Advice          | Advised yellow; EarlySignal yellow; Alert or severity Critical red; Ok green; Watching text; others weak | yellow  | Advised OK; EarlySignal BREAKS (not "to act on", advice.rs:184-186) (Y-12)
advice.rs:724-734                    | Advice          | "As of ... (n ago)" when the answer is older than 1 h (OLD_AFTER_US)               | yellow dot + text         | OK ("Refresh advice" button, advice.rs:685)
now/mod.rs:254-260                   | Now             | no-agent banner: frame stroke + dot (status.no_agent_in_session), Start button     | yellow frame + dot        | inconsistent (Y-05)
now/cards.rs:731-748 absences        | Now cards       | "<what>: <reason>" for each expected source that delivers nothing recently; dot ALWAYS yellow, whatever the reason | yellow dot | BREAKS for every expected reason (Y-01, Y-02); for failures the rows are red (Y-08)
   - presentmon Ok, no capture yet   | Now Frames      | "Frame rate and frame times: no capture running: a capture starts when a game is in the foreground" | yellow | BREAKS (Y-01); Frames tile says it neutral (strip.rs:538-555), ended capture says it weak (cards.rs:438)
   - NoAgentInSession / agent absent | Now GPU, Cooler | "...: Needs the Perfy agent"                                                        | yellow                    | BREAKS (Y-02, Y-05); session line says the same text neutral (summary.rs:95, :128)
   - pawnio NotPresent               | Now CPU, Memory, Board | "...: Board sensors (PawnIO): PawnIO not configured" (3 lines)              | yellow                    | BREAKS (Y-02)
   - kraken NotPresent               | Now Cooler      | "Coolant, pump and fan: ...: no NZXT Kraken found"                                 | yellow                    | BREAKS (Y-02)
   - VendorRuntimeMissing, NotSupported, DisabledByConfig, BuiltWithoutFeature, NeedsUserSession, NoUserLoggedOn | Now | reason_phrase text | yellow | BREAKS (Y-02)
   - source not listed by collector  | Now             | "<name>: not reported by this collector"                                           | yellow                    | BREAKS: build without that source = expected (Y-02)
   - status not received yet         | Now             | "waiting for the collector's status"                                               | yellow                    | BREAKS (transient normal; Y-02)
   - Ok source, no recent value      | Now             | "no reading yet / for n s from <name>"; with BUS_BUSY prefix when the bus is held  | yellow                    | OK (look at it), except while disconnected (Y-06)
   - BrokerNotRunning, DriverNotRunning, Contended, Hung, Panicked, CrashLoop, Transient | Now | reason_phrase | yellow | line yellow while the rows of the same source are red (Y-08)
now/cards.rs:1130-1136 warn_value    | Now Storage     | fault lifetime count (reallocated, pending, uncorrectable, CRC, media errors) grew over 15 min | yellow value | OK; disk.critical_warning and disk.spare have no colour at all (Y-16)
now/cards.rs:1203-1212 differ_mark   | Now CPU (cpu_card.rs:750), GPU | "sources differ": two fresh sources beyond tolerance on the LATEST sample only (sources.rs:164-172) | yellow text | OK in intent; single-sample test may flicker (Y-11)
now/cards.rs:1725-1753 state_cell    | Now cards (not the CPU card) | row not is_fine (cards.rs:1758-1771): status Unavailable -> red, everything else yellow, i.e.: | yellow / red | see below
   - Freshness::Estimated (bus busy, value carried)   | Memory DIMM temps, Board, GPU rows | "estimated: last reading carried through a busy bus . pawnio" | yellow | BREAKS (Y-03); CPU card shows the same state weak only (cpu_card.rs:440-446)
   - bus_busy (SOURCE_ERROR, bus source Ok)           | Memory, Board rows | "bus busy (another monitoring tool) . pawnio"             | yellow | OK; but rmsdk under the same condition reports Unavailable{Contended} -> red (Y-07)
   - Freshness::Old while disconnected                | every row          | "stale: no sample for n s . <source>"                     | yellow | BREAKS (Y-06): consequence of the red disconnection banner
   - Freshness::Old / NoValue(STALE|NONE), Ok source  | rows               | "stale: ..." / "no value"                                 | yellow | OK (look at it)
   - status Degraded (Transient)                      | rows               | "... . <source> Degraded"                                 | yellow | OK
   - status Unavailable (any reason with a recent value, or a failure reason) | rows | "source error . <source> Unavailable"            | red    | OK for failures; expected reasons are hidden by PA-02
now/cpu_card.rs:427-447 current      | Now CPU card    | stale -> weak + age; estimated -> weak; no state cell at all, even for a failed source | weak  | inconsistent with state_cell on the other cards (Y-03, Y-08)
advice.rs:253 (Critical)             | Advice          | severity Critical paints any state red, also Ok / Not applicable                   | red                       | latent: no rule emits Critical today (perfy-analyze has no assignment); note under Y-12
history/gaps.rs:195                  | History         | Crash / DiskFull gap marker in egui error_fg_color                                  | red                       | OK (no yellow; another red token than widgets::error_colour, cosmetic)


2. Findings (ordered by how often a user would see them)
--------------------------------------------------------

Y-01  Frames card: "no capture running" is yellow whenever no game has run since the connection.
      Site: now/cards.rs:743-747 (absences), reason from cards.rs:219-221.
      Condition: presentmon status Ok, no frame value in the ring, capture_ended() = None.
      Seen: on every Now visit outside a game (the Frames card is always drawn, now/mod.rs:137).
      Same condition elsewhere: Frames tile "Reason" line neutral (strip.rs:538-555); after a game the "Last capture"
      line is weak (cards.rs:438, BC-302). Three treatments of "no game in the foreground".
      Fix: give absences() a tone per absence instead of a fixed yellow dot. Add one helper in cards.rs, e.g.
      `absence_tone(model, source) -> Tone { Weak, Attention, Failure }`; return Weak for presentmon with status Ok
      and draw the line as weak_value without a dot (one plain line, as last_capture does).

Y-02  Expected absences are yellow on the Now cards (the BC-374 fix stopped at the rows).
      Site: now/cards.rs:744 (dot always warn_colour).
      Conditions drawn yellow although cards::expected_absence (cards.rs:263-282) already calls them expected:
      NoAgentInSession, NotPresent ("PawnIO not configured" on the CPU, Memory and Board cards; "no NZXT Kraken
      found" on the Cooler), NotSupported, NeedsUserSession, NoUserLoggedOn, VendorRuntimeMissing, DisabledByConfig,
      BuiltWithoutFeature. Also yellow: "not reported by this collector" (source absent from the build) and
      "waiting for the collector's status" (first second after connecting).
      Seen: permanently on a machine without PawnIO (3 lines) or without a Kraken (1 line), every Now visit.
      Same condition elsewhere: the session line writes "Needs the Perfy agent" neutral (summary.rs:95, :128);
      Sensors draws Disabled weak but Unavailable{NotPresent} red (Y-07).
      Fix: in the helper of Y-01, map expected_absence(model, source) == true, a source the collector does not list,
      and status None to Weak (weak text, no dot). Keep Attention (yellow) only for an Ok source without a recent
      reading and for Degraded. Regression test in ui_now: an expected absence line carries no warning-coloured dot
      (AccessKit cannot see colour, so test the tone helper directly).

Y-03  Estimated values get a yellow state on the Memory, Board and GPU cards but are only weak on the CPU card.
      Site: now/cards.rs:1737 + 1745-1748 (state_cell); is_fine (cards.rs:1766) requires Freshness::Fresh, and
      Freshness::Estimated is not fresh (model.rs:410-417, BC-371).
      Condition: PawnIO or the Ryzen Master SDK carried the last reading through a busy bus (ESTIMATED flag); with
      HWiNFO or MSI Center running this happens on a large share of ticks (LUI-04 measured 202 of 1 197 s).
      Same condition elsewhere: CPU card cpu_card.rs:440-446 draws it weak with the reason in the hover text; the
      row value itself is already weak (cards.rs:1652). The rule lists "a value carried as estimated" as neutral/weak.
      Fix: in state_cell, treat Freshness::Estimated from an Ok source as not needing a state (extend is_fine, or
      return the zero-size node when freshness == Estimated); the hover text (source_text) keeps ESTIMATED_TEXT.

Y-04  Chart colour 2 is the warning colour's hue.
      Site: palette.rs:43 (#EDA408) and :54 (#C88600) against widgets.rs:259-265 (#E8B84C / #9A6200). Measured in
      CIE Lab (sRGB D65, computed for this review): hue 77 deg vs 84 deg (dark), 76 deg vs 73 deg (light); dE 19.7 and
      19.2, below the palette's own MIN_DELTA_E (20). The palette checks keep colours apart from the ok and error
      tokens only (palette.rs:15-17, MIN_HUE_GAP), not from the warning token.
      Seen: CCD 1 swatch on the Now CCD table and its History line (cpu_view.rs:278), every disk write and network
      send line in History (palette::role), the Build workload on the Timeline (palette::workload 3). A routine
      series reads like a warning next to the yellow dots.
      Also close: the cividis heat strip's top steps (heat_strip.rs:62-65, #E1CC5C to #FFE945) for 80-100 % load.
      Fix (decision needed, options): (a) recommended: add warn_colour to the palette's status-hue test (hue gap and
      dE >= MIN_DELTA_E in normal and simulated vision) and re-derive colour 2 in both themes until it passes;
      (b) keep the palette and move the warning token instead (risk: closer to the cividis top end); (c) leave both
      and document the overlap. Heat strip: leave the cividis map (accessible sequential scale), mention it in the
      legend text if the user finds it confusing.

Y-05  "No agent in this session" is drawn five ways.
      Sites: now/mod.rs:254-260 (banner: yellow frame and dot, Start button); sensors.rs:238 (Agent card: yellow dot);
      now/cards.rs:744 (GPU and Cooler lines: yellow dot); now/summary.rs:95/:128 (session line: neutral);
      sensors.rs:34 (Sensors rows of adlx, adl, kraken, agent: Unavailable{NoAgentInSession} -> red dot).
      Seen: whenever the agent is not running in the console session (after a crash, before logon autostart, dev).
      Rule: the condition is named as expected (neutral/weak), but the banner and the Agent card carry the action.
      Fix (decision needed, options): (a) recommended: one neutral banner (default frame stroke, no dot) with the
      Start button on Now, the Agent card the same, card lines and Sensors rows weak (Y-02, Y-07): the button is the
      call to action, colour adds nothing; (b) keep yellow on the Now banner only (the one place with the action)
      and make every other site weak; (c) keep as is. Either way, the Sensors rows must not be red.

Y-06  A disconnection turns the whole Now page yellow under the red banner.
      Sites: now/cards.rs:1745-1748 (state_cell: every row Old after 2.5 periods -> "stale: no sample for n s"
      yellow), now/cards.rs:744 (every expected source stops delivering -> yellow absence lines), summary.rs:35-36
      (limiter "label stale (0 s)" yellow immediately) vs app.rs:797 (top bar waits for 3 s, no connection test).
      Seen: on every collector restart, upgrade or crash while the window is open.
      Same condition elsewhere: values are already demoted to weak while disconnected (cards.rs:1653, cpu_card.rs:446,
      strip.rs:41); app.rs:877 red banner names the cause.
      Fix: one rule "not connected -> weak, the banner says why": in state_cell and in the absence-line helper return
      Weak when !model.is_connected(); in summary.rs:35 draw the stale label weak without the dot when not connected
      (and write "collector not connected" instead of "(0 s)"); make app.rs:797 apply the same test so both limiter
      lines agree.

Y-07  Sensors & coverage paints every Unavailable source red, whatever the reason.
      Site: sensors.rs:30-37 (status_colour by status only). The collector reports every absence as Unavailable
      (perfy-collect assembler.rs:375-381 Outcome::Absent), so NotPresent (no Kraken, no PawnIO), NoAgentInSession,
      VendorRuntimeMissing and NotSupported read as failures. rmsdk's bus contention is Unavailable{Contended}
      (perfy-broker rmsdk_helper.rs:345-351) -> red, while PawnIO's contention keeps status Ok with SOURCE_ERROR samples
      (cards::bus_busy) -> green on Sensors, yellow "bus busy" on Now.
      Seen: every Sensors visit on a machine without a Kraken or PawnIO.
      Fix: map by reason, from the same list as cards::expected_absence (move that list to one shared function, e.g.
      `source_names::is_expected(reason)`): expected reasons -> weak dot; Contended and Transient -> warn (another
      tool / temporary, self-healing); remaining Unavailable (BrokerNotRunning, DriverNotRunning, Hung, Panicked,
      CrashLoop, SignatureInvalid, HashNotAllowListed, VersionNotAllowListed, UnsafeDirectoryAcl, OsBuildNotAllowed,
      UnexpectedSideEffect, ExposedToNonAdmins) -> red. Use the same function in state_cell so a row's colour
      matches its Sensors dot.

Y-08  A failing source: yellow absence line above red rows; the CPU card shows no state at all.
      Sites: now/cards.rs:744 (line always yellow) vs cards.rs:1746 (rows of an Unavailable source red);
      cpu_card.rs:427-447 (CPU card values only weak, no state cell, even for BrokerNotRunning or Contended).
      Seen: broker not running or PawnIO driver stopped (Board card: yellow line + red rows; CPU card: yellow line +
      grey values).
      Fix: the absence-line helper of Y-01/Y-02 returns Failure (error_colour dot) for the failure reasons of Y-07, so
      line and rows agree; on the CPU card, keep values weak (no room for state cells) and let the absence line carry
      the colour.

Y-09  Sensors runtimes: a working, accepted AMD runtime is yellow; a rejected config.toml is neutral.
      Sites: sensors.rs:313 (RuntimeState::Unaudited -> warn_colour on a two-line sentence) and sensors.rs:432-434
      (config_error -> plain named_value).
      Unaudited means "accepted by its signer and version window ... the agent loads it" (sensors.rs:81-83): the
      normal state after each AMD driver update, nothing to do. A rejected config.toml means the collector runs on
      the previous configuration or the defaults: the user should fix the file.
      Fix: Unaudited -> text colour (as Audited and Missing, sensors.rs:312); config_error -> warn dot + text (it is
      actionable).

Y-10  Headroom colours at 80 % / 95 % treat normal full-load operating points as warnings and failures.
      Sites: widgets.rs:120-126 (share_level) used by cpu_card.rs:698 (PPT, TDC, EDC, Tctl/HTC) and cards.rs:1049
      (VRAM used / dedicated, memory, commit).
      Condition: PPT or EDC at 95-100 % of the limit and Tctl near the 95 C HTC limit are the designed all-core boost
      behaviour of Zen 4/5 (the limiter line then says "CPU limited"); games commonly allocate 80-95 % of VRAM.
      These show red under every heavy load. Memory and commit near their totals stay meaningful.
      Fix (decision needed, UIR-22 is a design rule): (a) recommended: keep the bars but cap the colour of the CPU
      limits (PPT, TDC, EDC, HTC) and VRAM at warn, keeping red for commit >= 95 % and memory >= 95 % (pass a
      per-metric `max_level` to widgets::bar); (b) neutral bars for limits the CPU is designed to reach, colour only
      for memory and commit; (c) keep UIR-22 as is.

Y-11  "sources differ" compares single samples.
      Site: sources.rs:164-172 (last_value of each fresh source), drawn by cards.rs:1211 and cpu_card.rs:750.
      Condition: ADLX and PDH GPU load (5 points), Tctl rmsdk vs SMN (2 C) sampled at different instants; under
      changing load the mark can appear and vanish tick by tick (same class as BC-331). Not measured in this review.
      Fix: verify on live data first (Now, GPU card, during a game); if it flickers, require the difference on
      2-3 consecutive samples or compare the 5-second means from the ring.

Y-12  Advice: "Early signal" is yellow but not "to act on".
      Site: advice.rs:254. to_act_on() (advice.rs:184-186) counts only Alert and Advised; Early signal means low
      evidence (Low confidence, few sessions).
      Fix: EarlySignal -> text colour, as Watching (advice.rs:256); its hollow diamond still tells it apart.
      Latent, same function: `(_, Some(ItemSeverity::Critical))` (advice.rs:253) would paint an Ok, Watching or Not
      applicable item red; no rule emits Critical today. Restrict the Critical arm to Advised/EarlySignal states.

Y-13  "From before the disconnection" is yellow on Compare and neutral on History.
      Sites: compare.rs:766-769 (BEFORE_DISCONNECTION, compare.rs:215) vs history/mod.rs:301.
      Fix: draw BEFORE_DISCONNECTION neutral (as History), keep PREVIOUS_CHOICES yellow (the user can act: Compare
      again); split the loop at compare.rs:766 by note.

Y-14  "Connecting" is yellow in the top bar, neutral in Settings and History.
      Sites: app.rs:714-717 vs settings.rs:216, history/mod.rs:543. A normal state for a fraction of a second at start.
      Fix: weak_text_color dot for Connecting.

Y-15  (note, no change proposed) Remaining yellow sites that follow the rule: Compare "Not comparable" frame and
      "previous choices" note, Advice "Advised" chips and the 1 h old answer, Sensors Degraded and PawnIO check failed,
      growing fault counts on Storage, the stale-label line while connected, memory/commit bars, Ok sources without a
      recent reading.

Y-16  The opposite gap: drive health values that need attention have no colour.
      Site: model.rs:221-222 (disk.spare, disk.critical_warning) are drawn as plain values by cards::row, while a
      growing CRC count is yellow (cards.rs:1130-1136).
      Fix: a non-zero disk.critical_warning -> warn_value (red when bit 2 "reliability degraded" or bit 3
      "read-only" is set); disk.spare below the drive's threshold -> warn_value.


3. Suggested order of work
--------------------------
One helper first (Y-02/Y-07): a single reason -> tone function shared by cards::absences, cards::state_cell and
sensors::status_colour; then Y-01, Y-03, Y-06, Y-08 fall out of it. Y-04, Y-05 and Y-10 need the user's pick.
Bug class to record: "a state drawn in the warning colour without a reason the user can act on" (extends BC-374
from rows to lines, dots and Sensors).
```
