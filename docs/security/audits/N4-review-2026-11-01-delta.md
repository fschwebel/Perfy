# N4 delta security reviews, 2026-11-01

The delta reviews that AGENTS.md section 6 requires before a release, of the commits written after each N4 track's
independent review (the fixes of its findings) in privileged, service and elevated code, and of the orchestrator's own
integration edits on main. Result: no High finding; one Medium (N4-DSR-F-01), fixed before release 0.1.760; the Low
and Info findings are fixed or routed to next steps #99 to #103.

Status: done, 2026-11-01 (areas A to H reviewed; area I had no commit to review). Record written 2026-11-03 from the
reviewers' reports, which are kept outside the repository. Nothing ran elevated and no service was touched.

## 1. Method

- One reviewer per area read the diffs (`git show`) and the code around them, read-only. Probes ran on scratch
  copies only (`git archive` of the reviewed commit, own target folders), never in the repository or a worktree.
- Each High or Medium finding went to two independent refuters: one reproduced it, one checked its reachability and
  impact.
- Severity: High is privilege escalation, a write or delete under a user-controlled path from an elevated or SYSTEM
  context, a hardware write outside DEC-107, a crash, hang or unbounded growth of a service on external or stored
  input, a fail-open security check, or memory unsafety. Medium is one of these under unusual conditions, or a fix
  that does not do what its finding needed. Low and Info are the rest.
- A finding is inferred from the code unless it says measured.

## 2. Results

| Area | Scope | Result | Findings and dispositions |
|---|---|---|---|
| A | The elevated admin module's fixes of N4-PS-01, -03, -05, -08, -09 and -12 (44bba282, 9cc67769, bb3b2f34, 4a6df407, 96442eb6, 15dabfe7) | Sound; High 0, Medium 0, Low 0, Info 1 | A-01 Info: an oversize results folder is deleted after the files past the 64 MiB cap are named; the accepted per-folder choice, no change |
| B | The SYSTEM broker's fixes of N4-BRK-01 to -03 (3d371475, 8174b0ed, a63ab7c2) | The two broker fixes (8174b0ed, a63ab7c2) sound, no hardware write, module or call added; High 0, Medium 0, Low 2, Info 1 | B-01 Low: a `v9_` test still reaches the staged broker through a PerfyAdmin function or a run-time name, and the elevated-test step accepts the broker in its payload; B-02 Low: two spellings bring tests from other files past the name check of 3d371475. Both to #99 (w2platform), before the next batch that stages the broker. B-03 Info: after a Resume the limit for Running can be the 3 s heartbeat; no change |
| C | Process creation from the window and the agent, and the agent's vendor calls (c15e2aec, f082543a, 00d06222, aab2575f, dbe28e35, dd36d700) | Sound; High 0, Medium 0, Low 1 (pre-existing), Info 2 | C-01 Info: Explorer inherits the window's working folder, to #99 (w2platform); C-02 Low, pre-existing: the agent path and Run value are the literal `C:\Program Files\Perfy` path, decision U30; C-03 Info: three call forms the allow-list scans do not see, none used; no change |
| D | perfy-analyze's fixes of N4-ANL-01, -02, -04, -05 and -06 (9ea21133, 4c8d2ec7, 9130b75c, 9fb7359c, eddd976b) | High 0, Medium 0, Low 2, Info 2 | D-01 Low (a false EXPO-reset alert from two kits without part numbers) and D-04 Info ("over 0 days"): fixed before the release (44ddfc42, 2c1806d4), with the anlfix review's fixes (area H); D-02 Low and D-03 Info, the cost of D3 and the stability watch: #100 |
| E | The win track's fixes of N4-WIN-01, -03, -04 and -05 (94849fbe, 8543d941, e3b17993, 9c1cd496) | Sound; High 0, Medium 0, Low 1, Info 2 | E-01 Low: the window's daylight-saving decision has no test that fails when it breaks; fixed after the release by the commit named N4-DSR-E-01. E-02 and E-03 Info, documentation: #101 |
| F | The collect track's fixes of N4-COL-01 to -12 (81831acd, 9e31cba6, d930c630, 9491d23f, e5c47cff, 03832ba1, 690f3db4, 6325ca62, 4d5881d3) | High 0, Medium 1, Low 2, Info 1 | F-01 Medium, confirmed by both refuters: after N4-COL-01 the shared bound can refuse the cross scan's hours, which then keep their stress-tool seconds, so X.cooling can advise a cooler at high confidence from OCCT seconds (measured on a probe store; reachable with an ordinary month of data). F-02 Low: D4's typical peak from one checked day. F-03 Low: the Diagnostics request that scans can still time out. All three fixed before the release (0121015a, aa995de9, 4e30dabf, 9e42b260, b789bf77), the user's decision of 2026-11-01. F-04 Info: the console host reports Transient for a capture start that is never retried, decision U35 |
| G | The orchestrator's integration edits (2489143f, c10e1d81, abd5ea51, a269a0ff, 9c1cd496) | High 0, Medium 0, Low 1, Info 5 | G-01 Low: the GAME VRAM text lost its wording check; G-03 Info: "per main process" for the AI peaks; G-04 Info: two audit headers do not record CP2-10 and CP2-07; G-05 Info: the messages of abd5ea51 and c10e1d81 do not name their hand resolutions (recorded in the N4 run record), and a checklist line of 147 characters. G-01, G-03, G-04 and G-05 fixed after the release by the commits named after them; G-02 Info, the window's label of the AI line, fixed by the commit named N4-DSR-G-02. G-06 Info: the N4-WIN-04 scan reads text only; no change |
| H | The anlfix track's fixes of N4-AFX-01, -02, -04, -05, -06 and -08 (5317c351, 69c72047, 4bbd5e45, 385f3a7b) | High 0, Medium 0, Low 4, Info 3; a 200 000-history fuzz found no panic and no metamorphic difference (measured) | H-01 Low: the maker veto still splits one kit when a flash rewrites the maker text between two names (the EXPO-reset alert is then missed; whether firmware does this is *(unverified)*); H-02 Low: the same for a module without a slot label (69c72047); H-03 Low: pass-1 pairs made by one slot text that several modules share skip the veto; H-04 Low, pre-existing: D1 blames the flash for a later speed drop, also when the user turned EXPO off. Shipped as known; decisions U37 and U38; #103. H-05 to H-07 Info |
| I | The F-01 track's fixes of N4-DSR-F-01 to -03 (0121015a, aa995de9, 4e30dabf, 9e42b260, b789bf77) | No fix-stage commit, so no delta review | The track's own review read all five commits after the last of them: High 0, Medium 0, Low 4 (N4-F01-01 to -04), Info 2 (N4-F01-05, -06). No fix followed it (time cutoff); the six findings are open. N4-F01-02 and N4-F01-04 each need a choice between the review's options |

## 3. Open items

| Next step | Findings |
|---|---|
| #99 (wave 2) | N4-DSR-B-01, B-02 (before the next staged batch with the broker), C-01 |
| #100 | N4-DSR-D-02, D-03 |
| #101 | N4-DSR-E-02, E-03 |
| #103 | N4-DSR-H-01 to H-04 (decisions U37, U38); the delta reviews of the wave-2 fix commits |
| Not yet scheduled | N4-F01-01 to -06 |
| Decisions | U30 (N4-DSR-C-02), U35 (N4-DSR-F-04) |
