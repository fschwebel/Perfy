//! AI inference (docs/design/ai-inference.md §4, AI.2): for each ACTIVE second of the AI workload, where the
//! model is (placement, §4.1), which phase runs (§4.2), what limits generation (§4.3) and the AI tags with
//! their Explain lines (§4.5).
//!
//! - The inference process P is the member of the AI workload holding the most GPU memory (local + non-local,
//!   from the stored `gpu.proc.*` series, AI.1), else the member using the most CPU (CPU inference).
//! - `adapter_p` is the adapter on which P holds the most GPU memory; the stored engine use is not per adapter
//!   (analytics.md §3.1), so without GPU memory a process with GPU engine use is placed on the dGPU.
//! - `vram_p` is P's local memory on `adapter_p`, `shared_p` its non-local memory above its baseline since P was
//!   first seen ([`crate::score::NonLocalBaseline`], item 368), `vram_others` the adapter's local memory in use minus
//!   `vram_p`.
//! - The tags and the limiter are a function of the stored data: the limiter of a stored second is
//!   [`limiter_of`] its tags and MEM_BW role, so the offline recompute gives what the collector stored.
//!
//! Every threshold is provisional [P] until scenario S4 calibrates it (ai-inference.md §8, AI.6).

use crate::inventory::{GpuKind, Inventory};
use crate::label::{Tag, Tags};
use crate::score::NonLocalBaseline;
use crate::signals::{ProcessKey, ProcessSample, SecondInput, ratio};
use crate::workload::{Workload, WorkloadDecision};
use perfy_model::time::Timestamp;

/// `offload`: `shared_p` ≥ 0.5 GB above its baseline [P].
pub const OFFLOAD_SHARED_BYTES: u64 = 500_000_000;
/// `offload`: P has ≥ 4 saturated threads while it holds ≥ 85 % of the VRAM left to it [P].
pub const OFFLOAD_CPU_THREADS: u32 = 4;
pub const OFFLOAD_VRAM_SHARE: f64 = 0.85;
/// `prefill`: compute ≥ .7 with memory activity < .6 [P].
pub const PREFILL_COMPUTE: f64 = 0.7;
pub const PREFILL_MAX_MEM_ACTIVITY: f64 = 0.6;
/// `generate`: memory activity ≥ .7, or MEM_BW on [P]. The design's second condition, compute < .7, is left out:
/// PDH engine utilisation counts a kernel that waits on memory as busy, so a model generating from VRAM keeps
/// the compute engine near 1 (ai-inference.md §4.2; S4 checks it).
pub const GENERATE_MEM_ACTIVITY: f64 = 0.7;
/// `wrong_gpu`: P holds at least this much memory on an integrated GPU, more than on the dGPU [P].
pub const WRONG_GPU_MIN_BYTES: u64 = 500_000_000;
/// `vram_taken`: other programs hold ≥ 1 GB of the VRAM of P's adapter [P].
pub const VRAM_TAKEN_BYTES: u64 = 1_000_000_000;
/// `kv_growth`: `vram_p` ≥ 1 GB above its level at the first generation second of the session [P]; a drop of as
/// much is a model unload, which starts a new reference.
pub const KV_GROWTH_BYTES: u64 = 1_000_000_000;
/// P is kept while it has no stored row for at most this long after its last row (Ollama's default `keep_alive`
/// keeps a model loaded 5 min between replies) [P].
pub const ABSENT_KEEP_SECONDS: i64 = 300;
/// `cpu_split`: P's saturated threads ≥ half the logical processors (every physical core of an SMT CPU) [P].
pub const CPU_SPLIT_LP_SHARE: f64 = 0.5;

/// Item 458 (m): the notes give sizes in GiB, as the window does; the thresholds above stay in decimal GB [P], so
/// the notes give them with two decimals (0.5 GB is 0.47 GiB).
const GIB: f64 = 1_073_741_824.0;

/// The phase of an inference second (§4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Prompt processing: compute-bound, short, at the start of a reply.
    Prefill,
    /// Token generation: bandwidth-bound by nature.
    Generate,
    /// Between replies; the AI session continues.
    Idle,
}

impl Phase {
    pub const fn text(self) -> &'static str {
        match self {
            Phase::Prefill => "prompt processing",
            Phase::Generate => "token generation",
            Phase::Idle => "between replies",
        }
    }
}

/// What limits generation now (§4.3), in the order the rules are tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limiter {
    /// 1. Part of the model is in system memory: the RAM part sets the speed (Memory bandwidth, inferred).
    Offload,
    /// 2. The model runs on the integrated GPU while a discrete GPU exists.
    IntegratedGpu,
    /// 3. The GPU's power or temperature limit during generation.
    GpuPower,
    GpuThermal,
    /// 4. VRAM bandwidth: the model is in VRAM and runs near the card's ceiling (normal for generation).
    VramBandwidth,
    /// 5. System memory bandwidth (CPU inference).
    CpuInference,
    /// 6. None of the above while the runtime works.
    Unconstrained,
    /// 6. The runtime waits (between replies).
    Waiting,
}

impl Limiter {
    /// The limiter in words (Explain, the Now card).
    pub const fn text(self) -> &'static str {
        match self {
            Limiter::Offload => "part of the model is in system memory",
            Limiter::IntegratedGpu => "runs on the integrated GPU",
            Limiter::GpuPower => "GPU power limit",
            Limiter::GpuThermal => "GPU temperature limit",
            Limiter::VramBandwidth => "VRAM bandwidth (normal for token generation)",
            Limiter::CpuInference => "system memory bandwidth (CPU inference)",
            Limiter::Unconstrained => "no limit found",
            Limiter::Waiting => "the runtime waits",
        }
    }

    /// The rule of §4.3 that decided (1-6).
    pub const fn rule(self) -> u8 {
        match self {
            Limiter::Offload => 1,
            Limiter::IntegratedGpu => 2,
            Limiter::GpuPower | Limiter::GpuThermal => 3,
            Limiter::VramBandwidth => 4,
            Limiter::CpuInference => 5,
            Limiter::Unconstrained | Limiter::Waiting => 6,
        }
    }

    /// A warning with an action (§5: VRAM bandwidth during generation is neutral).
    pub const fn is_warning(self) -> bool {
        matches!(self, Limiter::Offload | Limiter::IntegratedGpu)
    }
}

/// The limiter of a labelled second from its tags and whether MEM_BW was on (§4.3). Pure, so that the stored
/// label gives the limiter the collector saw.
pub fn limiter_of(tags: Tags, mem_bw_on: bool) -> Limiter {
    let generate = tags.contains(Tag::Generate);
    if tags.contains(Tag::Offload) {
        Limiter::Offload
    } else if tags.contains(Tag::WrongGpu) {
        Limiter::IntegratedGpu
    } else if generate && tags.contains(Tag::Power) {
        Limiter::GpuPower
    } else if generate && tags.contains(Tag::Thermal) {
        Limiter::GpuThermal
    } else if tags.contains(Tag::VramBw) {
        Limiter::VramBandwidth
    } else if mem_bw_on {
        Limiter::CpuInference
    } else if generate || tags.contains(Tag::Prefill) {
        Limiter::Unconstrained
    } else {
        Limiter::Waiting
    }
}

/// Where the model is (§4.1). Sizes include the KV cache and runtime buffers, not only weights.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub process: ProcessKey,
    pub image: String,
    /// `adapter_p`: `None` when P holds no GPU memory and uses no GPU engine (CPU inference).
    pub adapter: Option<usize>,
    /// `vram_p`: local memory of P on its adapter, bytes.
    pub vram_bytes: u64,
    /// `shared_p`: non-local memory of P above its baseline, bytes.
    pub shared_bytes: u64,
    /// Non-local memory of P as read, bytes.
    pub shared_raw_bytes: u64,
    /// `vram_others`: local memory of other programs on P's adapter, bytes (`None` without the adapter's value).
    pub vram_others_bytes: Option<u64>,
    /// `cpu_threads_p`: P's threads at ≥ 0.9 of a CPU.
    pub cpu_threads: u32,
}

/// One AI second: placement, phase, limiter, the AI tags and their Explain lines.
#[derive(Debug, Clone, PartialEq)]
pub struct AiSecond {
    pub placement: Placement,
    pub phase: Phase,
    pub limiter: Limiter,
    pub tags: Tags,
    /// Other processes holding VRAM on P's adapter, most first: image name and local bytes.
    pub vram_holders: Vec<(String, u64)>,
    /// Explain lines: tag lines start with the tag code, as the other tag lines do.
    pub tag_notes: Vec<String>,
    /// Explain lines of the placement, phase and limiter.
    pub notes: Vec<String>,
}

impl AiSecond {
    /// The limiter (§4.3) from the second's other tags (GPU `power`, `thermal`, `vram_bw`), known once the second's
    /// S̃ is (`vram_bw` needs the GPU ON), with its Explain lines; `cpu_inference` whether rule (ii) holds.
    pub fn settle(&mut self, tags: Tags, mem_bw_on: bool, cpu_inference: bool) {
        self.limiter = limiter_of(tags.union(self.tags), mem_bw_on);
        self.notes.push(format!(
            "limiter: {} (rule {} of ai-inference.md §4.3)",
            self.limiter.text(),
            self.limiter.rule()
        ));
        if cpu_inference && self.limiter != Limiter::CpuInference {
            self.notes
                .push("the CPU inference rule also holds".to_owned());
        }
    }
}

/// State across seconds: P, its non-local baseline and the KV reference.
#[derive(Debug, Clone, Default)]
pub struct AiState {
    process: Option<ProcessKey>,
    /// P's non-local memory baseline since it was first seen after the last gap in the input (a gap resets the
    /// state).
    shared_baseline: NonLocalBaseline,
    /// `vram_p` at the session's first generation second, and whether `offload` held then.
    kv_reference: Option<(u64, bool)>,
    /// P held GPU memory in its last second with a row, and that second.
    held_memory: bool,
    last_seen: Option<Timestamp>,
    /// P's adapter in its last AI second (PG-06), for the rules that run before a second's AI evaluation.
    adapter: Option<usize>,
}

/// GPU memory of a process on an adapter (local + non-local).
fn held(p: &ProcessSample, adapter: usize) -> u64 {
    let g = p.gpu_on(adapter);
    g.local_bytes.saturating_add(g.nonlocal_bytes)
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / GIB
}

impl AiState {
    pub fn new() -> AiState {
        AiState::default()
    }

    /// A gap in the input: P and its references restart.
    pub fn reset(&mut self) {
        *self = AiState::default();
    }

    /// The discrete adapter the model is on, from its last AI second, else the first discrete adapter (PG-06): the
    /// MEM_BW offload rule and the COMMIT and MEM_BW causes read it, not the first card in entity order.
    pub fn model_gpu(&self, inv: &Inventory) -> Option<usize> {
        self.adapter
            .filter(|a| {
                inv.gpus
                    .get(*a)
                    .is_some_and(|g| g.kind == crate::inventory::GpuKind::Discrete)
            })
            .or_else(|| inv.dgpu())
    }

    /// The AI second of an ACTIVE second of the AI workload; `None` for another workload or when no member of
    /// the workload is in the second's process list. `mem_bw_on` whether MEM_BW is on. The limiter is the one of the
    /// AI tags alone until [`AiSecond::settle`] gives it the second's other tags.
    pub fn evaluate(
        &mut self,
        input: &SecondInput,
        inv: &Inventory,
        decision: &WorkloadDecision,
        mem_bw_on: bool,
    ) -> Option<AiSecond> {
        if decision.workload != Workload::Ai {
            return None;
        }
        let procs = input.processes.as_deref()?;
        let members: Vec<&ProcessSample> = procs
            .iter()
            .filter(|p| decision.members.contains(&p.key))
            .collect();
        let adapters = 0..inv.gpus.len();
        let memory = |p: &ProcessSample| adapters.clone().map(|a| held(p, a)).max().unwrap_or(0);
        let holder = members
            .iter()
            .copied()
            .filter(|p| memory(p) > 0)
            .max_by(|a, b| memory(a).cmp(&memory(b)).then(b.key.cmp(&a.key)));
        // R24-F02 (BC-471): an idle runtime between replies uses no CPU, I/O or GPU engine and may have no stored
        // row; while P held GPU memory and has had no row for at most `ABSENT_KEEP_SECONDS`, the second is skipped
        // and P keeps its baselines, instead of another member taking its place.
        if holder.is_none()
            && self.held_memory
            && self.last_seen.is_some_and(|l| {
                input.t.micros_since(l) <= ABSENT_KEEP_SECONDS.saturating_mul(1_000_000)
            })
            && self
                .process
                .is_some_and(|k| !procs.iter().any(|q| q.key == k))
        {
            return None;
        }
        let p = holder.or_else(|| {
            members
                .iter()
                .copied()
                .max_by(|a, b| a.cpu.total_cmp(&b.cpu).then(b.key.cmp(&a.key)))
        })?;
        let dgpu = inv.dgpu();
        let adapter = adapters
            .clone()
            .filter(|a| held(p, *a) > 0)
            .max_by(|a, b| held(p, *a).cmp(&held(p, *b)).then(b.cmp(a)))
            .or_else(|| {
                let g = p.gpu_on(dgpu?);
                (g.util_compute > 0.0 || g.util_3d > 0.0).then_some(dgpu?)
            });

        // P and its non-local baseline.
        if self.process != Some(p.key) {
            *self = AiState {
                process: Some(p.key),
                shared_baseline: NonLocalBaseline::default(),
                kv_reference: None,
                held_memory: false,
                last_seen: None,
                adapter: None,
            };
        }
        self.held_memory = memory(p) > 0;
        self.last_seen = Some(input.t);
        self.adapter = adapter;
        let on = adapter.map(|a| p.gpu_on(a));
        let vram = on.map_or(0, |g| g.local_bytes);
        let shared_raw = on.map_or(0, |g| g.nonlocal_bytes);
        // Item 368 (BC-3067): every reading of P's first 30 s sets the baseline (as before), then a level held for
        // 30 s while P holds memory on its adapter lowers it: a runtime that already held part of a model in system
        // memory when the collector started is judged once that part shrinks for good while the runtime keeps GPU
        // memory (a smaller model, fewer layers in system memory). A second without P's row reads 0 and is no level:
        // the store keeps the two processes with the most GPU memory per card, so a missing row cannot tell "holds
        // nothing" from "holds less than those two". A runtime that frees all its GPU memory and keeps running is
        // therefore not seen at 0 (a documented limit); one whose process ends at an unload (Ollama's runner,
        // llama-server) starts a new baseline with its next process.
        let holds = adapter.is_some_and(|a| held(p, a) > 0);
        let baseline = self.shared_baseline.push(shared_raw, holds);
        let shared = shared_raw.saturating_sub(baseline);
        let others = adapter
            .and_then(|a| input.gpu(a))
            .and_then(|g| g.local_bytes)
            .map(|total| total.saturating_sub(vram));
        let placement = Placement {
            process: p.key,
            image: p.image.clone(),
            adapter,
            vram_bytes: vram,
            shared_bytes: shared,
            shared_raw_bytes: shared_raw,
            vram_others_bytes: others,
            cpu_threads: p.saturated_threads,
        };

        // Where is the model (§4.1)?
        let discrete = adapter
            .and_then(|a| inv.gpus.get(a))
            .filter(|g| g.kind == GpuKind::Discrete);
        let left = discrete.map(|g| g.dedicated_bytes.saturating_sub(others.unwrap_or(0)));
        let share_left = left.filter(|l| *l > 0).map(|l| vram as f64 / l as f64);
        let by_shared = discrete.is_some() && shared >= OFFLOAD_SHARED_BYTES;
        let by_threads = p.saturated_threads >= OFFLOAD_CPU_THREADS
            && share_left.is_some_and(|s| s >= OFFLOAD_VRAM_SHARE);
        let offload = by_shared || by_threads;

        // Which phase (§4.2)?
        let compute = adapter.or(dgpu).map(|a| {
            let g = p.gpu_on(a);
            g.util_compute.max(g.util_3d).clamp(0.0, 1.0)
        });
        let mem_act = adapter
            .or(dgpu)
            .and_then(|a| input.gpu(a))
            .and_then(|g| ratio(g.mem_activity));
        let c = compute.unwrap_or(0.0);
        let phase = if c >= PREFILL_COMPUTE && mem_act.is_some_and(|m| m < PREFILL_MAX_MEM_ACTIVITY)
        {
            Phase::Prefill
        } else if mem_bw_on || mem_act.is_some_and(|m| m >= GENERATE_MEM_ACTIVITY) {
            Phase::Generate
        } else {
            Phase::Idle
        };

        // Hidden slow-downs (§4.5).
        let wrong_gpu = dgpu.is_some()
            && adapter.is_some_and(|a| {
                inv.gpus
                    .get(a)
                    .is_some_and(|g| g.kind == GpuKind::Integrated)
                    && held(p, a) >= WRONG_GPU_MIN_BYTES
            });
        let taken = offload && others.is_some_and(|o| o >= VRAM_TAKEN_BYTES);
        match self.kv_reference {
            Some((reference, _)) if vram.saturating_add(KV_GROWTH_BYTES) <= reference => {
                self.kv_reference = None;
            }
            _ => {}
        }
        if phase == Phase::Generate && self.kv_reference.is_none() {
            self.kv_reference = Some((vram, offload));
        }
        let kv_growth = offload
            && self.kv_reference.is_some_and(|(r, offload_then)| {
                !offload_then && vram >= r.saturating_add(KV_GROWTH_BYTES)
            });
        let full_count = (f64::from(inv.logical_processors) * CPU_SPLIT_LP_SHARE)
            .ceil()
            .max(1.0) as u32;
        let cpu_split = offload && p.saturated_threads >= full_count;

        let mut out = Tags::EMPTY;
        let mut tag_notes = Vec::new();
        let mut put = |tag: Tag, holds: bool, detail: String| {
            if holds {
                out.insert(tag);
                tag_notes.push(format!("{}: {detail}", tag.name()));
            }
        };
        put(
            Tag::Offload,
            offload,
            if by_shared {
                format!(
                    "{:.1} GiB of the model's GPU memory is in system memory, >= {:.2} GiB above its lowest level since the runtime was first seen [P]",
                    gib(shared),
                    gib(OFFLOAD_SHARED_BYTES)
                )
            } else {
                format!(
                    "{} threads of {} at full load (>= {OFFLOAD_CPU_THREADS}) while it holds {:.2} of the VRAM left to it (>= {OFFLOAD_VRAM_SHARE}) [P]",
                    p.saturated_threads,
                    p.image,
                    share_left.unwrap_or(0.0)
                )
            },
        );
        put(
            Tag::Prefill,
            phase == Phase::Prefill,
            format!(
                "compute {c:.2} >= {PREFILL_COMPUTE}, memory activity {:.2} < {PREFILL_MAX_MEM_ACTIVITY} [P]",
                mem_act.unwrap_or(0.0)
            ),
        );
        put(
            Tag::Generate,
            phase == Phase::Generate,
            if mem_bw_on {
                "Memory bandwidth is on (partial offload or CPU inference) [P]".to_owned()
            } else {
                format!(
                    "memory activity {:.2} >= {GENERATE_MEM_ACTIVITY} (compute {c:.2}) [P]",
                    mem_act.unwrap_or(0.0)
                )
            },
        );
        put(
            Tag::WrongGpu,
            wrong_gpu,
            format!(
                "{} holds {:.1} GiB on the integrated GPU {} while a discrete GPU exists [P]",
                p.image,
                gib(adapter.map_or(0, |a| held(p, a))),
                adapter.unwrap_or(0)
            ),
        );
        let mut vram_holders: Vec<(String, u64)> = match adapter {
            Some(a) => procs
                .iter()
                .filter(|q| q.key != p.key && !decision.members.contains(&q.key))
                .map(|q| (q.image.clone(), q.gpu_on(a).local_bytes))
                .filter(|(_, b)| *b > 0)
                .collect(),
            None => Vec::new(),
        };
        vram_holders.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        put(
            Tag::VramTaken,
            taken,
            format!(
                "other programs hold {:.1} GiB of VRAM (>= {:.2} GiB){} [P]",
                gib(others.unwrap_or(0)),
                gib(VRAM_TAKEN_BYTES),
                if vram_holders.is_empty() {
                    String::new()
                } else {
                    format!(
                        ": {}",
                        vram_holders
                            .iter()
                            .map(|(i, b)| format!("{i} {:.1} GiB", gib(*b)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            ),
        );
        put(
            Tag::KvGrowth,
            kv_growth,
            format!(
                "the model's VRAM grew {:.1} GiB (>= {:.2} GiB) since generation started, then part of it moved to system memory [P]",
                gib(vram.saturating_sub(self.kv_reference.map_or(vram, |(r, _)| r))),
                gib(KV_GROWTH_BYTES)
            ),
        );
        put(
            Tag::CpuSplit,
            cpu_split,
            format!(
                "{} threads at full load >= {full_count} (half the logical processors) while part of the model is in system memory [P]",
                p.saturated_threads
            ),
        );

        let limiter = limiter_of(out, mem_bw_on);
        let where_text = match adapter {
            Some(a) => format!(
                "GPU {a}: in VRAM {:.1} GiB, in system memory {:.1} GiB ({:.1} GiB as read)",
                gib(vram),
                gib(shared),
                gib(shared_raw)
            ),
            None => "the CPU (no GPU memory)".to_owned(),
        };
        let notes = vec![
            format!(
                "model in {} on {where_text}; {} threads at full load; VRAM of other programs {}",
                p.image,
                p.saturated_threads,
                others.map_or_else(|| "unknown".to_owned(), |o| format!("{:.1} GiB", gib(o)))
            ),
            format!(
                "phase: {} (compute {}, memory activity {})",
                phase.text(),
                compute.map_or_else(|| "-".to_owned(), |c| format!("{c:.2}")),
                mem_act.map_or_else(|| "-".to_owned(), |m| format!("{m:.2}"))
            ),
        ];
        Some(AiSecond {
            placement,
            phase,
            limiter,
            tags: out,
            vram_holders,
            tag_notes,
            notes,
        })
    }
}
