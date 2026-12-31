# AI inference: what limits local model speed

How Perfy explains the speed of local AI inference (LLMs in Ollama, LM Studio, llama.cpp and similar). It shows where
the model sits (VRAM or system RAM), which phase is running, what limits it now, and the speed ceiling of that
limit. It does not measure tokens per second: the runtime reports them. Perfy explains why the number is what it is.

Status: design, 2026-10-11; decisions AI-D1 to AI-D5 taken (section 9, DEC-120); AI.1 to AI.5 built (section 10),
AI.6 (calibration) open; builds on analytics.md §4-§5 and advisor.md (AI rules); checked against the code 2026-12-31
(0.3.485)

## 1. Goal and limits

- Answer, for a running inference session: Is the whole model in VRAM? If not, how much is in system RAM? Is the
  GPU computing (prompt processing) or reading weights (token generation)? Which resource sets the speed now, and how
  far is it from that resource's ceiling? What would raise the ceiling, free fixes first?
- Not in scope:
  - measuring tokens per second (the runtime reports them, decided 2026-10-11);
  - talking to the runtime (Perfy has no network access, so no local HTTP API);
  - reading runtime logs, prompts, model files or command lines (privacy: DEC-80, process image names only).
  Perfy therefore never names the model; it says "the model in ollama.exe".
- Windows exposes no DRAM bandwidth counter and, on AMD, no PCIe throughput counter. Labels that depend on them stay
  "inferred" with at most Medium confidence (analytics.md §5.4).

## 2. What exists today

| Piece | Where | State |
|---|---|---|
| AI workload: an inference runtime (stems starting with `ollama`, `llama-`, `lm studio` or `koboldcpp`; `lms`, `msty-local`, `sd-cli`, `whisper-cli`, `whisper-server`), or `python*` with dGPU compute, is the top VRAM or CPU consumer; its process tree counts | analytics.md §4, rule 4; `workload.rs` | built |
| VRAM spill: per-process non-local GPU memory growth, adapter evictions; `spill` and `vram_full` tags | analytics.md §5.3, §6 | built |
| VRAM bandwidth signal: memory-controller activity (`gpu.util.memory`: ADL PMLog on AMD, NVML on NVIDIA), `vram_bw` tag at ≥ 0.8 while the GPU is ON | analytics.md §6, sensors.md (agent) | built; ADL read on the development PC's graphics card |
| MEM_BW (inferred): partial offload for 10 s (one process ≥ 85 % of VRAM, ≥ 4 saturated threads, dGPU load without the video and copy engines < 0.6) or CPU inference (an AI process with ≥ 8 saturated threads and cores ≥ 0.9 busy) | analytics.md §5.4 | built |
| AI advice: VRAM sizing class, bandwidth ceilings, EXPO gain for the CPU-resident part | advisor.md (AI rules `AI.membw`, `AI.vram`, `AI.bandwidth`) | built |
| Fixture F11 (partial offload) | analytics.md §13 | built |

None of this has been confirmed on a real LLM session yet: calibration scenario S4 (an LLM larger than VRAM) is
pending.

## 3. Signals

All per second, for the inference process P (the AI workload's process) and the discrete GPU it uses.

| Signal | Source | Meaning |
|---|---|---|
| `vram_p` | PDH `GPU Process Memory` `Local Usage` of P (`gpu.proc.*.local`, AI.1) | model weights and KV cache in VRAM |
| `shared_p` | PDH `GPU Process Memory` `Non Local Usage` of P (`gpu.proc.*.non_local`, AI.1), above its baseline: the lowest reading of P's first 30 s, then every later level held for 30 s while P holds GPU memory (item 368; a runtime that frees all its GPU memory and keeps running is not seen at 0, since the store keeps only the two processes with the most GPU memory per card) | GPU allocations of P that live in system RAM |
| `cpu_threads_p` | process snapshot: threads of P at ≥ 0.9 busy | layers run on the CPU |
| `compute` | PDH GPU engine use of P on the dGPU (Compute or 3D, whichever the runtime uses; M10 records which one, analytics.md §14) | GPU arithmetic |
| `mem_act` | ADL PMLog memory-controller activity of the dGPU | VRAM bandwidth in use |
| `adapter_p` | the adapter on which P holds the most GPU memory (`gpu.proc.*`); the stored engine use is not per adapter | which GPU runs the model |
| `vram_others` | `gpu.vram.dedicated` of P's adapter minus `vram_p` | VRAM taken by other programs |
| `bw_vram` | the platform facts table, by the GPU's PCI id (640 GB/s for the development PC's graphics card) | VRAM ceiling |
| `bw_dram` | 8 B × channels × memory MT/s from the inventory, the channels from the modules' locators, two assumed when not read (76.8 GB/s at 4800 on two channels, 96 GB/s at 6000) | system RAM ceiling (theoretical) |

AI.1 finding: per-process GPU memory was not collected at all (analytics.md §3.1 listed it as missing), so the spill
`s` input, MEM_BW rule (i) and the AI rule's top VRAM consumer had no data on stored or live seconds. AI.1 stores,
per hardware GPU, the two processes with the most GPU memory as PID, local and non-local bytes
(`gpu.proc.{first,second}.*`, sensors.md §5.2); the classifier joins the PIDs with the process rows of the second,
so P's memory and the other holder's are known whenever they are among the two. `vram_others` needs no series of
its own: the adapter's dedicated usage is stored. `Local Usage` replaces `Dedicated Usage`, which counts more than is
resident (2.35 GB dedicated against 1.16 GB local for the desktop window manager, with 1.34 GB in use on the
adapter).

## 4. Questions and rules

All thresholds are provisional [P] until S4 (section 8) calibrates them.

### 4.1 Where is the model?

- Resident in VRAM: `vram_p`. In system RAM for the GPU: `shared_p`. A process without GPU memory and without GPU
  engine use is placed on the CPU. The part of a model on the processor is not measured.
- Shown as a split bar with the text "15.1 GiB in VRAM, 6.3 GiB in system memory". The sizes include the KV cache and
  runtime buffers, not only weights.
- Tag `offload`, for a model on a discrete GPU, when `shared_p ≥ 0.5 GB` or `cpu_threads_p ≥ 4` while P holds ≥ 85 %
  of the VRAM left to it.

### 4.2 Which phase?

- Prompt processing (`prefill`): `compute ≥ 0.7` and `mem_act < 0.6`: compute-bound, short, at the start of a reply.
- Token generation (`generate`): `mem_act ≥ 0.7`, or the MEM_BW rule: bandwidth-bound by nature. AI.2 leaves out
  the proposal's second condition `compute < 0.7`: PDH engine utilisation counts a kernel that waits on memory as
  busy, so a model generating from VRAM keeps the compute engine near 1 and would never be `generate`. S4 checks
  it.
- Idle between replies: below both; the AI session continues (the existing session grace of LUI-35 applies).
- Generation that is bandwidth-bound is normal: the label says "VRAM bandwidth (normal for token generation)", not a
  warning. A warning needs a cause Perfy can name (4.4).

### 4.3 What limits generation now?

In order:
1. `offload` → "part of the model is in system RAM": the RAM part sets the speed (MEM_BW, inferred). VRAM is the
   dominant, and MEM_BW is marked `caused_by=VRAM` while the offload rule holds (D24, DEC-135), so the limiter line
   and the AI card name the same cause.
2. `adapter_p` is the iGPU while a dGPU exists → "runs on the integrated GPU".
3. The GPU `power` or `thermal` tag during `generate` (analytics.md §6) → that limit.
4. `vram_bw` (`mem_act ≥ 0.8`) → "VRAM bandwidth": the model is fully in VRAM and runs near the card's ceiling.
5. CPU inference (MEM_BW rule ii) → "system RAM bandwidth (CPU inference)".
6. Otherwise UNCONSTRAINED or the runtime waits (idle).

### 4.4 Ceilings

One token of a dense model reads every resident weight once (a mixture-of-experts model reads only its active
experts). With `b_v` bytes in VRAM and `b_r` bytes read from system RAM:

    time per token ≥ b_v / bw_vram + b_r / bw_dram        ceiling = 1 / that

- The advice (T4-04, BC-3113) shows it as "Estimated token-rate limits, with 14.1 GiB of the model in graphics memory
  and 5.9 GiB in system memory at about 76.8 GB/s (4800 MT/s, two channels): about 9 tokens per second as the model
  is placed now; about 30 with the whole model in graphics memory; about 11 with the memory profile. Perfy counts
  the AI process's whole memory as the model, so the real limits are somewhat higher; their ratios still show what
  each change gains. A mixture-of-experts model reads only part of its weights per token and can run faster." (plain
  language, no formula), so that the user compares it with the runtime's own figure: the figures are not "at most"
  bounds, since the sizes overstate the weights. Without offload the RAM term is 0. The Now page's AI card words it
  alike since item 387: "About 9 tokens per second as the model is placed now (14.1 GiB in graphics memory, 5.9 GiB
  in system memory at 76.8 GB/s, two channels). With the whole model in graphics memory, about 30. Perfy counts the AI
  process's whole memory as the model, so the real rates are somewhat higher." (the channels the modules use, "two
  channels assumed" only when the inventory does not tell).
- `b_v` and `b_r` are approximated by `vram_p` and `shared_p` (they overstate weights by the KV cache: the ceiling is
  a lower bound of the true ceiling, stated as such).
- The card and the advice take `bw_vram` from the platform facts table; a GPU without a row there has no ceiling.
- The same formula gives the gain of each fix: everything in VRAM (`b_r = 0`), the memory profile (`bw_dram` × the
  profile's speed over the configured one, from D2's speeds: 1.25 from DDR5-4800 to 6000, T4-03), a card with more
  bandwidth (advisor.md keeps product names out).
- Implementation (AI.3, `perfy_analyze::advice::value`): `token_ceiling(b_v, b_r, bw_vram, bw_dram)` and
  `ceiling_gains` (now, all in VRAM, EXPO); `vram_bandwidth(GB/s)` from the GPU fact,
  `dram_bandwidth_on(MT/s, channels)` = 8 B × channels × MT/s with the channels of `memory_channels` (the modules'
  bank or device locators; T4-15, BC-3110), two assumed and said when they are not read (`dram_bandwidth(MT/s)`).
  A ceiling needs bytes and a positive bandwidth for each part that has bytes; otherwise none is shown.

### 4.5 Hidden slow-downs (tags, each with its action)

| Tag | Condition | Action shown |
|---|---|---|
| `wrong_gpu` | `adapter_p` is the iGPU while a dGPU exists | select the discrete GPU in the runtime |
| `vram_taken` | `offload` and `vram_others ≥ 1 GB` | the processes holding VRAM (browser, game, a second model), by image name |
| `kv_growth` | `vram_p` grows ≥ 1 GB within one session without a new model load, then `offload` starts | a shorter context or a smaller KV cache type |
| `cpu_split` | `offload` with `cpu_threads_p` at half the logical processors or more | fewer CPU threads may help when the RAM part dominates (runtime setting) |

## 5. User interface

- Now: an "AI inference" card while the AI workload is active: placement bar (4.1), phase (4.2), limiter (4.3),
  ceiling (4.4), tags (4.5) with their actions. Hidden otherwise.
- Timeline: phases as a lane of the AI workload; Explain names the rule of 4.3 that decided.
- Advice: the AI rules gain the placement and the actions of 4.5, free fixes first (unload, smaller quantisation,
  shorter context, close VRAM holders, select the dGPU), then EXPO (D2), then a hardware class with its ceiling gain.
  The class is given only while no layer runs on the processor (D-12, 2026-11-22, advisor.md §6.2 AI): Perfy sizes
  the model from the AI process's GPU memory and does not measure the part on the processor (the CPU-side copy of
  4.1), so a class above the GPU part can still be too small; AI.vram then says so in a note. Measuring that part is
  a later item.
- Colours follow the warning rule: generation bound by VRAM bandwidth is neutral; `offload`, `wrong_gpu` and
  `vram_taken` are warnings with an action.

## 6. Storage

- The tags `offload`, `prefill`, `generate`, `wrong_gpu`, `vram_taken`, `kv_growth` and `cpu_split`, and the
  per-process GPU memory series of §3. AI-D4 asked whether they fit the storage format frozen on 2026-10-12 without a
  format change.
- AI-D4, tags: additive. The tags are codes 31-37 of the `label.tags` bitset (a u64 stored as a series of
  resolution 1, exact below 2^53); the label rollup blob (version 1) accepts tag bits below 64, `episode.tags` is
  an integer, and a build that does not know a code drops its bit (`Tags::from_bits`). No blob version, schema or
  codec changes.
- AI-D4, series: additive. The six `gpu.proc.*` series per GPU are new catalogue rows (the `metric`, `entity` and
  `series` tables are data, append-only; the open check compares the schema objects only), stored in existing
  chunks with existing codecs; a build that does not know a metric does not read it (the mapper binds known
  metrics only). Storing GPU memory in the process rows instead would have needed a new process blob version (a
  format change), so the per-process values are series of the GPU entity, keyed by PID.

## 7. Privacy and security

- Process image names only (DEC-80); no command lines, paths, model names, prompts or logs. No new privileged code:
  every signal comes from the collector (PDH, process snapshot) or the agent (ADL, ADLX, NVML). No network access.

## 8. Validation

- Fixtures: F11 (partial offload) plus new ones built from S4 traces: model in VRAM (generation bandwidth-bound),
  model 1.3 × VRAM (offload), CPU only, iGPU selected, a game holding VRAM while a model loads. Synthetic AI fixtures
  are in `crates/perfy-analyze/tests/common/ai.rs`.
- S4 (Ollama and LM Studio): run A calibrates the [P] thresholds; run B must give the same labels. The
  user reads the runtime's tokens per second; the ceiling must be above it, and the ratio is recorded per placement.
- NVIDIA: the NVML source gives memory-controller use (`gpu.util.memory`) and PCIe throughput (`gpu.pcie.tx`,
  `gpu.pcie.rx`); no AI session has run on NVIDIA hardware.

## 9. Decisions

| ID | Question | Options | Decision (DEC-120) |
|---|---|---|---|
| AI-D1 | Show the ceiling (4.4) as a number? | (a) number with "approximate" and the formula; (b) only a ratio to the ceiling class; (c) none | (a) |
| AI-D2 | Phase lane on the Timeline? | (a) yes, part of the AI lane; (b) only on Now | (a) |
| AI-D3 | The `cpu_split` tag | (a) keep, as a hint; (b) drop (runtime defaults are usually right) | (a) keep (the recommendation was (b)) |
| AI-D4 | Timing against the storage freeze (2026-10-12) | (a) add the tag codes and the two series before the freeze; (b) after it, as an additive format change | (a) if the codes are additive in the label frame; otherwise (b) |
| AI-D5 | Order of work | (a) after S4 (thresholds from real data); (b) before S4 with provisional values, S4 calibrates | (b): S4 then checks the whole feature |

## 10. Work items

| ID | Item |
|---|---|
| AI.1 | Store `shared_p` and `vram_others` for the AI process; `adapter_p` as a label input (collector). Done 2026-10-10: tag codes 31-37; `gpu.proc.{first,second}.{pid,local,non_local}` (§3) |
| AI.2 | Placement, phase, limiter order and tags (perfy-analyze), with fixtures. Done 2026-10-10: `perfy_analyze::ai` (P = the AI member holding the most GPU memory, else the most CPU; while P held GPU memory and has no stored row, as an idle runtime between replies may not, the second is skipped and P keeps its baselines, R24-F02; `adapter_p` = where P holds the most GPU memory; the limiter is `ai::limiter_of(tags, MEM_BW on)`, so a stored second gives it); fixtures `tests/common/ai.rs`, identical through the stored form; Explain lines "AI inference: ..." |
| AI.3 | Ceiling formula with its inputs (perfy-analyze advice value). Done 2026-10-10: `advice::value::{token_ceiling, ceiling_gains, vram_bandwidth, dram_bandwidth}`; on the development PC's 16 GiB graphics card at 4800 MT/s, 15.1 GB in VRAM and 6.3 GB in system memory give about 9.5 tokens/s, 29.9 all in VRAM, 11.2 with EXPO |
| AI.4 | Now "AI inference" card, Timeline phase lane, Explain lines (UI). Done 2026-10-13: `pages/now/ai.rs` (shown while the live workload is AI and the label is fresh: placement bar and sizes from `gpu.proc.first.*`, phase and tags from `label.tags`, limiter `ai::limiter_of(tags, MEM_BW role)`, the other holder from `gpu.proc.second.*`, the ceiling from the inventory and the GPU facts, the notes of 4.5 with their actions; `offload`, `wrong_gpu` and `vram_taken` carry a warning dot); the Timeline lane "AI phase" (`timeline::ai_phase_lane`, neutral, also without details); the seven AI tags have words in the Timeline. The Explain lines are the classifier trace lines of AI.2, unchanged |
| AI.5 | Advice: placement and the actions of 4.5 in the AI rules. Done 2026-10-10: `AI.membw` lists the free fix before EXPO and gives the §4.4 ceiling of the stored placement; `AI.vram` sizes on the AI process's peak; `AI.wronggpu`, `AI.vramtaken`, `AI.kvgrowth`, `AI.cpusplit` (≥ 5 % of AI seconds [P]; information with a comparison to try, no purchase); the collector's telemetry adds `ai_placement` |
| AI.6 | S4 runs A and B: calibrate, record the ceiling ratio |
