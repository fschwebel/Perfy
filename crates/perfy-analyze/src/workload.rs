//! Workloads and workload tagging (docs/design/analytics.md §4).
//!
//! Each ACTIVE second gets one workload; the first matching rule wins (VR, GAME, BUILD, AI, VM, MEDIA,
//! OTHER). Labels from `perfy run --label` and the admin app→workload map apply to a process and its
//! descendants (process trees come from parent keys, (PID, CreateTime)). The map overrides the automatic
//! rules both ways (M8.15): a mapped process counts for its own workload's rule only, the seed lists and the
//! automatic GAME rule apply to unmapped processes only, and a `never` process counts for no rule and is never
//! a PresentMon target.

use crate::inventory::{ClassifierConfig, Inventory, Mapping};
use crate::signals::{FrameSignals, ProcessKey, ProcessSample, SecondInput, image_stem};
use std::fmt;

/// The workload of an ACTIVE second, stored as a u8 per second and per episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Workload {
    Vr = 1,
    Game = 2,
    Build = 3,
    Ai = 4,
    Vm = 5,
    Media = 6,
    Other = 7,
}

const ALL_WORKLOADS: [Workload; 7] = [
    Workload::Vr,
    Workload::Game,
    Workload::Build,
    Workload::Ai,
    Workload::Vm,
    Workload::Media,
    Workload::Other,
];

impl Workload {
    /// Stable code (stored; append-only).
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<Workload> {
        ALL_WORKLOADS.iter().copied().find(|w| w.code() == code)
    }

    pub fn all() -> &'static [Workload] {
        &ALL_WORKLOADS
    }

    pub const fn name(self) -> &'static str {
        match self {
            Workload::Vr => "VR",
            Workload::Game => "GAME",
            Workload::Build => "BUILD",
            Workload::Ai => "AI",
            Workload::Vm => "VM",
            Workload::Media => "MEDIA",
            Workload::Other => "OTHER",
        }
    }
}

/// VR: `OVRServer_x64.exe` share of the dGPU Video Codec engine (Link streaming) [P].
pub const VR_CODEC_SHARE: f64 = 0.05;
/// GAME fallback: presents per second, for at least [`GAME_FPS_SECONDS`] seconds [P].
pub const GAME_MIN_FPS: f64 = 30.0;
pub const GAME_FPS_SECONDS: u32 = 10;
/// GAME fallback at a low frame rate (GAME-LOWFPS, DEC-140): presents per second when the process presents in
/// flip or full-screen mode, or the dGPU is near full load [`GAME_GPU_BOUND_3D`] [P].
pub const GAME_LOW_MIN_FPS: f64 = 10.0;
/// The dGPU's own 3D use that counts as strong evidence of a GPU-bound game at a low frame rate [P].
pub const GAME_GPU_BOUND_3D: f64 = 0.95;
/// GAME fallback: once confirmed, the streak survives this many consecutive seconds that fail the test while the
/// same process stays in the foreground (a hitch, a loading screen or a capture second without presents) [P]
/// (LUI-35, BC-316: one second at 0 fps made 10 s of a 100 fps game OTHER).
pub const GAME_GRACE_SECONDS: u32 = 10;
/// GAME after its process left the foreground for another app than Perfy's own window, while it keeps presenting
/// (GAME-FOCUS): the seconds it is kept, as long as the PresentMon capture's tail (5 s, `frametiming::targeting`).
pub const GAME_AWAY_GRACE_SECONDS: u32 = 5;
/// GAME fallback and PresentMon targeting: dGPU 3D of the foreground process [P].
pub const GAME_MIN_3D: f64 = 0.30;
/// BUILD and VM: share of all CPU time [P].
pub const CPU_SHARE_RULE: f64 = 0.50;
/// AI: dGPU Compute of a `python*` process [P].
pub const AI_PYTHON_COMPUTE: f64 = 0.20;
/// MEDIA: Video Codec busy of a browser or media player. Provisional default (§14 item 7): not sourced,
/// chosen equal to the VR codec share so that a 4K60 hardware decode (a few percent of the engine) counts;
/// calibrated in M10 [P].
pub const MEDIA_VIDEO_CODEC_BUSY: f64 = 0.05;
/// MEDIA: adapter 3D must stay below this [P].
pub const MEDIA_MAX_3D: f64 = 0.20;
/// VR members: processes with at least this dGPU 3D render for the headset [P].
pub const VR_MEMBER_3D: f64 = 0.05;

/// Compiler and linker family (BUILD): exact stems, and stems starting with `clang`.
const BUILD_EXACT: [&str; 8] = [
    "cl", "link", "lld-link", "rustc", "cargo", "msbuild", "ninja", "cmake",
];
/// Inference runtimes (AI): stem prefixes, and the exact stem `lms`.
const AI_PREFIXES: [&str; 4] = ["ollama", "llama-", "lm studio", "koboldcpp"];
/// Stress and burn-in tools (D4 leaves their seconds out of the commit peak, DEC-142): stem prefixes, and the
/// exact stems of the short names (`linx`, `tm5`) that a prefix would over-match.
const STRESS_PREFIXES: [&str; 12] = [
    "occt",
    "prime95",
    "aida64",
    "y-cruncher",
    "furmark",
    "cinebench",
    "linpack",
    "hcimemtest",
    "memtest",
    "testmem5",
    "karhu",
    "ramtest",
];
const STRESS_EXACT: [&str; 2] = ["linx", "tm5"];
/// Browsers and media players (MEDIA; never GAME candidates by the fallback rule).
const BROWSER_MEDIA: [&str; 19] = [
    "msedge",
    "msedgewebview2",
    "chrome",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "iexplore",
    "vlc",
    "mpc-hc",
    "mpc-hc64",
    "mpc-be",
    "mpc-be64",
    "mpv",
    "potplayermini",
    "potplayermini64",
    "wmplayer",
    "microsoft.media.player",
    "video.ui",
];

/// Words of installer, updater and uninstaller images.
const INSTALLER_WORDS: [&str; 4] = ["setup", "install", "update", "uninst"];

/// The stem of an image that a prefix rule may match: not a temporary file (`.tmp`, as installers unpack
/// themselves) and not an installer, updater or uninstaller. `OllamaSetup.tmp`, the Ollama installer, matched the
/// `ollama` prefix and was classified AI (LUI-36, BC-314).
fn prefix_candidate(image: &str) -> Option<String> {
    let stem = image_stem(image);
    let installer = stem.ends_with(".tmp") || INSTALLER_WORDS.iter().any(|w| stem.contains(w));
    (!installer).then_some(stem)
}

pub fn is_build_tool(image: &str) -> bool {
    let stem = image_stem(image);
    BUILD_EXACT.contains(&stem.as_str())
        || prefix_candidate(image).is_some_and(|s| s.starts_with("clang"))
}

pub fn is_inference_runtime(image: &str) -> bool {
    let stem = image_stem(image);
    stem == "lms"
        || prefix_candidate(image).is_some_and(|s| AI_PREFIXES.iter().any(|p| s.starts_with(p)))
}

/// A known stress or burn-in tool (OCCT, Prime95, AIDA64, y-cruncher, FurMark, Cinebench, Linpack and LinX,
/// HCI MemTest, TestMem5, Karhu). Prefix rules refuse installers and updaters (BC-314).
pub fn is_stress_tool(image: &str) -> bool {
    STRESS_EXACT.contains(&image_stem(image).as_str())
        || prefix_candidate(image).is_some_and(|s| STRESS_PREFIXES.iter().any(|p| s.starts_with(p)))
}

pub fn is_browser_or_media(image: &str) -> bool {
    BROWSER_MEDIA.contains(&image_stem(image).as_str())
}

pub fn is_vm_process(image: &str) -> bool {
    matches!(image_stem(image).as_str(), "vmmem" | "vmmemwsl")
}

fn is_python(image: &str) -> bool {
    prefix_candidate(image).is_some_and(|s| s.starts_with("python"))
}

fn is_ovr_server(image: &str) -> bool {
    image_stem(image) == "ovrserver_x64"
}

/// Which rule chose the workload, with the values it tested (shown by Explain).
#[derive(Debug, Clone, PartialEq)]
pub enum WorkloadRule {
    VrLinkStreaming { codec_share: f64 },
    GameMode,
    GameUserMapped,
    GamePresenting { fps_seconds: u32 },
    BuildCpuShare { share: f64 },
    AiRuntime { image: String, top_vram: bool },
    VmCpuShare { share: f64 },
    MediaCodec { image: String, codec: f64 },
    Other,
}

impl fmt::Display for WorkloadRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkloadRule::VrLinkStreaming { codec_share } => write!(
                f,
                "VR: OVRServer_x64 Video Codec {codec_share:.2} >= {VR_CODEC_SHARE} [P]"
            ),
            WorkloadRule::GameMode => f.write_str("GAME: Game Mode is active"),
            WorkloadRule::GameUserMapped => {
                f.write_str("GAME: the foreground app is mapped or labelled GAME")
            }
            WorkloadRule::GamePresenting { fps_seconds } => write!(
                f,
                "GAME: foreground presents >= {GAME_MIN_FPS} fps (>= {GAME_LOW_MIN_FPS} fps in flip or full-screen mode or with the dGPU at >= {GAME_GPU_BOUND_3D}) for {fps_seconds} s with dGPU 3D >= {GAME_MIN_3D} [P]"
            ),
            WorkloadRule::BuildCpuShare { share } => write!(
                f,
                "BUILD: compiler/linker trees hold {share:.2} of CPU time >= {CPU_SHARE_RULE} [P]"
            ),
            WorkloadRule::AiRuntime { image, top_vram } => write!(
                f,
                "AI: top {} consumer {image} is an inference runtime",
                if *top_vram { "VRAM" } else { "CPU" }
            ),
            WorkloadRule::VmCpuShare { share } => write!(
                f,
                "VM: vmmem holds {share:.2} of CPU time >= {CPU_SHARE_RULE} [P]"
            ),
            WorkloadRule::MediaCodec { image, codec } => write!(
                f,
                "MEDIA: {image} keeps Video Codec at {codec:.2} >= {MEDIA_VIDEO_CODEC_BUSY} [P] with 3D < {MEDIA_MAX_3D}"
            ),
            WorkloadRule::Other => f.write_str("OTHER: no workload rule matched"),
        }
    }
}

/// The workload of one second and the processes that belong to it (weight `w = 1` in CPU_1T).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkloadDecision {
    pub workload: Workload,
    pub rule: WorkloadRule,
    pub members: Vec<ProcessKey>,
}

/// Process-tree helper over one snapshot.
pub struct Tree<'a> {
    processes: &'a [ProcessSample],
}

/// Depth limit when walking parent links (guards against cycles from inconsistent snapshots).
const MAX_TREE_DEPTH: usize = 64;

impl<'a> Tree<'a> {
    pub fn new(processes: &'a [ProcessSample]) -> Tree<'a> {
        Tree { processes }
    }

    fn get(&self, key: ProcessKey) -> Option<&'a ProcessSample> {
        self.processes.iter().find(|p| p.key == key)
    }

    /// True if the process or one of its ancestors satisfies `pred`.
    pub fn in_tree(&self, p: &ProcessSample, pred: impl Fn(&ProcessSample) -> bool) -> bool {
        let mut cur = Some(p);
        for _ in 0..MAX_TREE_DEPTH {
            let Some(q) = cur else { return false };
            if pred(q) {
                return true;
            }
            cur = q.parent.and_then(|k| self.get(k));
        }
        false
    }

    /// True if `p` is `root` or a descendant of it.
    pub fn descends_from(&self, p: &ProcessSample, root: ProcessKey) -> bool {
        self.in_tree(p, |q| q.key == root)
    }

    /// The label or user mapping that applies to the process (its own, else the nearest ancestor's); `never`
    /// counts as a mapping.
    pub fn effective_mapping(&self, p: &ProcessSample, cfg: &ClassifierConfig) -> Option<Mapping> {
        let mut cur = Some(p);
        for _ in 0..MAX_TREE_DEPTH {
            let q = cur?;
            if let Some(m) = q
                .label
                .map(Mapping::Workload)
                .or_else(|| cfg.mapping(&q.image))
            {
                return Some(m);
            }
            cur = q.parent.and_then(|k| self.get(k));
        }
        None
    }

    /// The workload label or user mapping that applies to the process (see [`Tree::effective_mapping`]).
    pub fn effective_label(&self, p: &ProcessSample, cfg: &ClassifierConfig) -> Option<Workload> {
        match self.effective_mapping(p, cfg) {
            Some(Mapping::Workload(w)) => Some(w),
            _ => None,
        }
    }

    /// Whether `p` counts for the rule of `workload`: mapped to it, or unmapped and recognised by `seed`.
    pub fn counts_for(
        &self,
        p: &ProcessSample,
        cfg: &ClassifierConfig,
        workload: Workload,
        seed: impl Fn(&ProcessSample) -> bool,
    ) -> bool {
        match self.effective_mapping(p, cfg) {
            Some(Mapping::Workload(w)) => w == workload,
            Some(Mapping::Never) => false,
            None => seed(p),
        }
    }
}

fn counted(p: &ProcessSample) -> bool {
    p.key.pid != 0 && p.cpu.is_finite() && p.cpu > 0.0
}

/// Share of the CPU time of the listed processes (PID 0, the idle process, excluded) used by the processes
/// matching `member`. The "other" bucket ([`SecondInput::other`]) is left out on purpose: the snapshot lists the
/// top consumers, and a build of many compiler processes folds most of them into "other", so a share of all
/// CPU time would miss it; among the top consumers the build still holds its share.
pub fn cpu_share(processes: &[ProcessSample], member: impl Fn(&ProcessSample) -> bool) -> f64 {
    let total: f64 = processes.iter().filter(|p| counted(p)).map(|p| p.cpu).sum();
    if total <= 0.0 {
        return 0.0;
    }
    let part: f64 = processes
        .iter()
        .filter(|p| counted(p) && member(p))
        .map(|p| p.cpu)
        .sum();
    part / total
}

/// Whether a PresentMon present-mode code (`frame.present_mode`, metrics.md) is a flip or full-screen mode: 1
/// hardware legacy flip, 2 hardware legacy copy (full screen), 3 hardware independent flip, 4 composed flip, 5
/// hardware composed independent flip. 0 other and 6-7 composed copy (a windowed GDI or blt present) are not.
pub fn flip_or_full_screen(mode: Option<u8>) -> bool {
    matches!(mode, Some(1..=5))
}

/// Whether the image is Perfy's own window (`perfy.exe`). Behind it a game keeps GAME and its capture while it
/// presents (GAME-FOCUS: the game on one screen, Perfy on another).
pub fn is_own_window(image: &str) -> bool {
    image_stem(image) == "perfy"
}

/// Whether the second has frames of `key` at a positive, finite rate (PresentMon writes no frame data for a
/// second without frames).
pub fn presents(frames: Option<FrameSignals>, key: ProcessKey) -> bool {
    frames.is_some_and(|f| {
        f.process == key && crate::signals::finite(f.fps).is_some_and(|fps| fps > 0.0)
    })
}

/// Workload tagging with the state of the GAME fallback (presents ≥ 30 fps, or ≥ 10 fps in flip or full-screen
/// mode or with the dGPU near full load, for ≥ 10 s).
#[derive(Debug, Clone, Default)]
pub struct WorkloadTagger {
    /// The presenting process, its seconds that passed the test, and the failing seconds in a row since.
    streak: Option<(ProcessKey, u32, u32)>,
    /// The GAME process of the last second, and its seconds out of the foreground with another app than Perfy's
    /// window in front (GAME-FOCUS).
    game: Option<(ProcessKey, u32)>,
}

/// Rule 4's AI process test: an inference runtime, or `python*` using the dGPU's compute engine, as the
/// user mappings count it.
fn ai_process(
    tree: &Tree<'_>,
    p: &ProcessSample,
    dgpu: Option<usize>,
    cfg: &ClassifierConfig,
) -> bool {
    tree.counts_for(p, cfg, Workload::Ai, |q| {
        is_inference_runtime(&q.image)
            || (is_python(&q.image)
                && dgpu.is_some_and(|d| q.gpu_on(d).util_compute >= AI_PYTHON_COMPUTE))
    })
}

/// The members of the AI workload among `procs` (rule 4): the AI processes and their process trees. The tagger
/// uses it for an AI second; the store side of the advice uses it to find the AI process's GPU memory among the
/// `gpu.proc.*` holders (R24-F03).
pub fn ai_members(
    procs: &[ProcessSample],
    dgpu: Option<usize>,
    cfg: &ClassifierConfig,
) -> Vec<ProcessKey> {
    let tree = Tree::new(procs);
    procs
        .iter()
        .filter(|q| tree.in_tree(q, |a| ai_process(&tree, a, dgpu, cfg)))
        .map(|q| q.key)
        .collect()
}

/// Whether a holder of GPU memory counts for the AI workload by its image and its ancestors' images alone (`chain`:
/// the holder first, then its parent, nearest first), for the reads that have no process rows (BOUND, next step 45):
/// as [`ai_members`] (the nearest user mapping decides, else an inference runtime or `python*` in the tree), without
/// the per-second GPU compute test of `python*`: a `python*` process that holds GPU memory during an AI session
/// counts.
pub fn ai_image_chain(chain: &[&str], cfg: &ClassifierConfig) -> bool {
    let chain = chain
        .get(..chain.len().min(MAX_TREE_DEPTH))
        .unwrap_or(chain);
    (0..chain.len()).any(|i| {
        let rest = chain.get(i..).unwrap_or_default();
        match rest.iter().find_map(|image| cfg.mapping(image)) {
            Some(Mapping::Workload(w)) => w == Workload::Ai,
            Some(Mapping::Never) => false,
            None => rest
                .first()
                .is_some_and(|image| is_inference_runtime(image) || is_python(image)),
        }
    })
}

impl WorkloadTagger {
    pub fn new() -> WorkloadTagger {
        WorkloadTagger::default()
    }

    /// An IDLE second or a gap in the input: the presenting streak restarts.
    pub fn reset(&mut self) {
        self.streak = None;
        self.game = None;
    }

    /// The process the GAME rule tests as the foreground (GAME-FOCUS): the foreground, or the GAME process of
    /// the last second while it keeps presenting with Perfy's own window in front (no limit) or another app in
    /// front (for [`GAME_AWAY_GRACE_SECONDS`]). Returns it with its count of away seconds.
    fn game_foreground(&self, input: &SecondInput) -> (Option<ProcessKey>, u32) {
        let fg = input.session.foreground;
        let Some((game, away)) = self.game else {
            return (fg, 0);
        };
        if fg == Some(game) {
            return (fg, 0);
        }
        if input.process(game).is_none() || !presents(input.frames, game) {
            return (fg, 0);
        }
        let own_window = fg
            .and_then(|k| input.process(k))
            .is_some_and(|p| is_own_window(&p.image));
        if own_window {
            (Some(game), away)
        } else if away < GAME_AWAY_GRACE_SECONDS {
            (Some(game), away.saturating_add(1))
        } else {
            (fg, 0)
        }
    }

    /// Workload of one ACTIVE second.
    pub fn tag(
        &mut self,
        input: &SecondInput,
        inv: &Inventory,
        cfg: &ClassifierConfig,
    ) -> WorkloadDecision {
        let procs: &[ProcessSample] = input.processes.as_deref().unwrap_or(&[]);
        let tree = Tree::new(procs);
        let dgpu = inv.dgpu();
        let (fg_key, away) = self.game_foreground(input);
        self.game = None;
        let fg = fg_key.and_then(|k| input.process(k));
        self.update_streak(input, fg_key, dgpu, &tree, cfg);
        let vr_runtime =
            |p: &ProcessSample| tree.counts_for(p, cfg, Workload::Vr, |q| is_ovr_server(&q.image));

        // 1. VR
        if let Some(d) = dgpu
            && let Some(ovr) = procs
                .iter()
                .filter(|p| vr_runtime(p))
                .map(|p| p.gpu_on(d).util_video_codec)
                .filter(|c| c.is_finite())
                .reduce(f64::max)
            && ovr >= VR_CODEC_SHARE
        {
            let members = procs
                .iter()
                .filter(|p| {
                    tree.in_tree(p, |q| vr_runtime(q)) || p.gpu_on(d).util_3d >= VR_MEMBER_3D
                })
                .map(|p| p.key)
                .collect();
            return WorkloadDecision {
                workload: Workload::Vr,
                rule: WorkloadRule::VrLinkStreaming { codec_share: ovr },
                members,
            };
        }

        // 2. GAME
        let game_rule = if input.session.game_mode == Some(true) {
            Some(WorkloadRule::GameMode)
        } else if fg.is_some_and(|p| tree.effective_label(p, cfg) == Some(Workload::Game)) {
            Some(WorkloadRule::GameUserMapped)
        } else {
            match self.streak {
                Some((key, secs, _))
                    if secs >= GAME_FPS_SECONDS && fg.is_some_and(|p| p.key == key) =>
                {
                    Some(WorkloadRule::GamePresenting { fps_seconds: secs })
                }
                _ => None,
            }
        };
        if let Some(rule) = game_rule {
            if rule != WorkloadRule::GameMode {
                self.game = fg.map(|f| (f.key, away));
            }
            let mut members: Vec<ProcessKey> = match fg {
                Some(f) => procs
                    .iter()
                    .filter(|p| tree.descends_from(p, f.key))
                    .map(|p| p.key)
                    .collect(),
                None => Vec::new(),
            };
            if let Some(fr) = input.frames
                && !members.contains(&fr.process)
            {
                members.push(fr.process);
            }
            return WorkloadDecision {
                workload: Workload::Game,
                rule,
                members,
            };
        }

        // 3. BUILD (a `perfy run --label build -- wsl.exe ...` tree makes vmmem count as BUILD)
        let wsl_build = procs.iter().any(|p| {
            image_stem(&p.image) == "wsl" && tree.effective_label(p, cfg) == Some(Workload::Build)
        });
        let build_member = |p: &ProcessSample| {
            tree.counts_for(p, cfg, Workload::Build, |q| {
                tree.in_tree(q, |a| is_build_tool(&a.image))
            }) || (wsl_build && is_vm_process(&p.image) && tree.effective_mapping(p, cfg).is_none())
        };
        let share = cpu_share(procs, build_member);
        if share >= CPU_SHARE_RULE {
            return WorkloadDecision {
                workload: Workload::Build,
                rule: WorkloadRule::BuildCpuShare { share },
                members: procs
                    .iter()
                    .filter(|p| build_member(p))
                    .map(|p| p.key)
                    .collect(),
            };
        }

        // 4. AI: the top VRAM or CPU consumer is an inference runtime.
        let ai_proc = |p: &ProcessSample| ai_process(&tree, p, dgpu, cfg);
        let top_vram = dgpu.and_then(|d| {
            procs
                .iter()
                .filter(|p| {
                    let g = p.gpu_on(d);
                    g.local_bytes.saturating_add(g.nonlocal_bytes) > 0
                })
                .max_by_key(|p| {
                    let g = p.gpu_on(d);
                    g.local_bytes.saturating_add(g.nonlocal_bytes)
                })
        });
        let top_cpu = procs
            .iter()
            .filter(|p| counted(p))
            .max_by(|a, b| a.cpu.total_cmp(&b.cpu));
        for (candidate, by_vram) in [(top_vram, true), (top_cpu, false)] {
            if let Some(p) = candidate
                && ai_proc(p)
            {
                return WorkloadDecision {
                    workload: Workload::Ai,
                    rule: WorkloadRule::AiRuntime {
                        image: p.image.clone(),
                        top_vram: by_vram,
                    },
                    members: ai_members(procs, dgpu, cfg),
                };
            }
        }

        // 5. VM
        let vm_member =
            |p: &ProcessSample| tree.counts_for(p, cfg, Workload::Vm, |q| is_vm_process(&q.image));
        let share = cpu_share(procs, vm_member);
        if share >= CPU_SHARE_RULE {
            return WorkloadDecision {
                workload: Workload::Vm,
                rule: WorkloadRule::VmCpuShare { share },
                members: procs
                    .iter()
                    .filter(|p| vm_member(p))
                    .map(|p| p.key)
                    .collect(),
            };
        }

        // 6. MEDIA: a browser or media player keeps a Video Codec engine busy while 3D stays low.
        for p in procs
            .iter()
            .filter(|p| tree.counts_for(p, cfg, Workload::Media, |q| is_browser_or_media(&q.image)))
        {
            for g in &p.gpu {
                // Use that is not per adapter (stored rows) is checked against the dGPU's 3D.
                let adapter = if g.adapter == crate::signals::ANY_ADAPTER {
                    dgpu
                } else {
                    Some(g.adapter)
                };
                let adapter_3d = adapter
                    .and_then(|a| input.gpu(a))
                    .and_then(|a| crate::signals::ratio(a.util_3d))
                    .unwrap_or(g.util_3d);
                if g.util_video_codec.is_finite()
                    && g.util_video_codec >= MEDIA_VIDEO_CODEC_BUSY
                    && adapter_3d < MEDIA_MAX_3D
                {
                    return WorkloadDecision {
                        workload: Workload::Media,
                        rule: WorkloadRule::MediaCodec {
                            image: p.image.clone(),
                            codec: g.util_video_codec,
                        },
                        members: vec![p.key],
                    };
                }
            }
        }

        WorkloadDecision {
            workload: Workload::Other,
            rule: WorkloadRule::Other,
            members: Vec::new(),
        }
    }

    /// `fg`: the process the GAME rule tests as the foreground ([`WorkloadTagger::game_foreground`]).
    fn update_streak(
        &mut self,
        input: &SecondInput,
        fg: Option<ProcessKey>,
        dgpu: Option<usize>,
        tree: &Tree<'_>,
        cfg: &ClassifierConfig,
    ) {
        let candidate = input.frames.and_then(|fr| {
            let fg = fg?;
            if fr.process != fg {
                return None;
            }
            let p = input.process(fg)?;
            // GAME-LOWFPS (DEC-140): from 10 fps when the present mode is flip or full screen, or the dGPU is near
            // full load (a GPU-bound game at 15 fps).
            let gpu_bound = dgpu
                .and_then(|d| input.gpu(d))
                .and_then(|g| crate::signals::ratio(g.util_3d))
                .is_some_and(|u| u >= GAME_GPU_BOUND_3D);
            let fps_ok = crate::signals::finite(fr.fps).is_some_and(|f| {
                f >= GAME_MIN_FPS
                    || (f >= GAME_LOW_MIN_FPS
                        && (flip_or_full_screen(fr.present_mode) || gpu_bound))
            });
            let gpu_ok = dgpu.is_some_and(|d| p.gpu_on(d).util_3d >= GAME_MIN_3D);
            // The automatic rule applies to unmapped processes only (a user map decides both ways).
            let unmapped = tree.effective_mapping(p, cfg).is_none();
            (fps_ok && gpu_ok && unmapped && !is_browser_or_media(&p.image)).then_some(fg)
        });
        self.streak = match (candidate, self.streak) {
            (Some(k), Some((prev, n, _))) if prev == k => Some((k, n.saturating_add(1), 0)),
            (Some(k), _) => Some((k, 1, 0)),
            // A confirmed streak keeps GAME through short drops while its process stays in the foreground.
            (None, Some((prev, n, misses)))
                if n >= GAME_FPS_SECONDS && misses < GAME_GRACE_SECONDS && fg == Some(prev) =>
            {
                Some((prev, n, misses.saturating_add(1)))
            }
            (None, _) => None,
        };
    }
}

/// The PresentMon target (§4): the foreground process when it is mapped GAME, or when it is unmapped, has dGPU
/// 3D ≥ 0.30 and is not a browser or media player. Desktop video and IDE presents therefore never feed CAPPED. A
/// process mapped `never` is never a target. Game Mode names no target (SG4-F04, DEC-106 D2): it is a per-user
/// setting, On by default, reported by the untrusted agent.
pub fn presentmon_target(
    input: &SecondInput,
    inv: &Inventory,
    cfg: &ClassifierConfig,
) -> Option<ProcessKey> {
    presentmon_target_or_why(input, inv, cfg).ok()
}

/// Why [`presentmon_target`] names no process for a second: the collector logs it when a running capture loses
/// its target (BC-295). Image names only.
#[derive(Debug, Clone, PartialEq)]
pub enum NoTarget {
    /// No foreground process is known for the second (no agent report, or one the sink refused).
    NoForeground,
    /// The foreground process has no sample in the second.
    NoSample,
    /// The foreground process, or an ancestor, is mapped `never` or to another workload than GAME.
    Mapped { image: String, mapping: Mapping },
    /// The machine has no discrete GPU, so no 3D use counts.
    NoDiscreteGpu { image: String },
    /// The foreground's dGPU 3D use is below [`GAME_MIN_3D`].
    Below3d { image: String, util_3d: f64 },
    /// The foreground is a browser or a media player.
    BrowserOrMedia { image: String },
}

impl NoTarget {
    /// A short stable name of the reason, to count seconds by reason.
    pub fn key(&self) -> &'static str {
        match self {
            NoTarget::NoForeground => "no-foreground",
            NoTarget::NoSample => "no-sample",
            NoTarget::Mapped { .. } => "mapped",
            NoTarget::NoDiscreteGpu { .. } => "no-dgpu",
            NoTarget::Below3d { .. } => "below-3d",
            NoTarget::BrowserOrMedia { .. } => "browser-or-media",
        }
    }
}

impl fmt::Display for NoTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoTarget::NoForeground => write!(f, "no foreground process"),
            NoTarget::NoSample => write!(f, "the foreground process has no sample in the second"),
            NoTarget::Mapped { image, mapping } => match mapping {
                Mapping::Never => write!(f, "the foreground {image} is mapped never"),
                Mapping::Workload(w) => write!(f, "the foreground {image} is mapped {}", w.name()),
            },
            NoTarget::NoDiscreteGpu { image } => {
                write!(f, "the foreground {image}: no discrete GPU")
            }
            NoTarget::Below3d { image, util_3d } => write!(
                f,
                "the foreground {image} used {:.0} % of the dGPU 3D engine (below {:.0} %)",
                util_3d * 100.0,
                GAME_MIN_3D * 100.0
            ),
            NoTarget::BrowserOrMedia { image } => {
                write!(f, "the foreground {image} is a browser or media player")
            }
        }
    }
}

/// [`presentmon_target`], with the reason when it names no process.
pub fn presentmon_target_or_why(
    input: &SecondInput,
    inv: &Inventory,
    cfg: &ClassifierConfig,
) -> Result<ProcessKey, NoTarget> {
    let fg_key = input.session.foreground.ok_or(NoTarget::NoForeground)?;
    let procs: &[ProcessSample] = input.processes.as_deref().unwrap_or(&[]);
    let fg = procs
        .iter()
        .find(|p| p.key == fg_key)
        .ok_or(NoTarget::NoSample)?;
    let image = || fg.image.to_string();
    let tree = Tree::new(procs);
    match tree.effective_mapping(fg, cfg) {
        Some(Mapping::Workload(Workload::Game)) => return Ok(fg_key),
        Some(mapping) => {
            return Err(NoTarget::Mapped {
                image: image(),
                mapping,
            });
        }
        None => {}
    }
    let Some(d) = inv.dgpu() else {
        return Err(NoTarget::NoDiscreteGpu { image: image() });
    };
    let util_3d = fg.gpu_on(d).util_3d;
    if util_3d < GAME_MIN_3D || util_3d.is_nan() {
        return Err(NoTarget::Below3d {
            image: image(),
            util_3d,
        });
    }
    if is_browser_or_media(&fg.image) {
        return Err(NoTarget::BrowserOrMedia { image: image() });
    }
    Ok(fg_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signals::{FrameSignals, GpuSignals, ProcessGpu};
    use perfy_model::time::Timestamp;

    /// BOUND (next step 45): the image-only AI test counts a runtime, a runtime's child and `python*`, never a game.
    #[test]
    fn the_image_chain_counts_runtimes_their_children_and_python() {
        let cfg = ClassifierConfig::default();
        assert!(ai_image_chain(&["ollama_llama_server.exe"], &cfg));
        assert!(ai_image_chain(&["node.exe", "LM Studio.exe"], &cfg));
        assert!(ai_image_chain(&["python.exe", "cmd.exe"], &cfg));
        assert!(!ai_image_chain(&["game.exe", "steam.exe"], &cfg));
        assert!(!ai_image_chain(&[], &cfg));
    }

    fn key(pid: u32) -> ProcessKey {
        ProcessKey {
            pid,
            create_time: i64::from(pid) * 1000,
        }
    }

    fn proc(pid: u32, image: &str, cpu: f64) -> ProcessSample {
        ProcessSample {
            key: key(pid),
            image: image.into(),
            cpu,
            ..ProcessSample::default()
        }
    }

    fn with_gpu(mut p: ProcessSample, g: ProcessGpu) -> ProcessSample {
        p.gpu.push(g);
        p
    }

    fn input(procs: Vec<ProcessSample>) -> SecondInput {
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.processes = Some(procs);
        i
    }

    fn frames(pid: u32, fps: f64) -> FrameSignals {
        FrameSignals {
            process: key(pid),
            fps: Some(fps),
            frame_ms: Some(1000.0 / fps),
            frame_p99_ms: None,
            cpu_busy_ms: None,
            gpu_busy_ms: None,
            cpu_wait_ms: None,
            sync_interval: None,
            present_mode: None,
            dropped: None,
        }
    }

    fn tag(i: &SecondInput) -> WorkloadDecision {
        WorkloadTagger::new().tag(
            i,
            &Inventory::reference_machine(),
            &ClassifierConfig::default(),
        )
    }

    #[test]
    fn link_streaming_is_vr_before_game_mode() {
        let ovr = with_gpu(
            proc(10, "OVRServer_x64.exe", 0.5),
            ProcessGpu {
                util_video_codec: 0.5,
                ..ProcessGpu::default()
            },
        );
        let mut i = input(vec![ovr]);
        i.session.game_mode = Some(true);
        assert_eq!(tag(&i).workload, Workload::Vr);
    }

    #[test]
    fn game_mode_gives_game() {
        let mut i = input(vec![proc(5, "game.exe", 2.0)]);
        i.session.game_mode = Some(true);
        assert_eq!(tag(&i).rule, WorkloadRule::GameMode);
    }

    #[test]
    fn user_mapped_foreground_gives_game_with_its_tree() {
        let mut child = proc(6, "helper.exe", 0.1);
        child.parent = Some(key(5));
        let mut i = input(vec![
            proc(5, "MyGame.exe", 2.0),
            child,
            proc(9, "x.exe", 1.0),
        ]);
        i.session.foreground = Some(key(5));
        let cfg = ClassifierConfig {
            app_map: vec![("mygame.exe".into(), Workload::Game)],
            wan_bps: None,
            never: Vec::new(),
        };
        let d = WorkloadTagger::new().tag(&i, &Inventory::reference_machine(), &cfg);
        assert_eq!(d.rule, WorkloadRule::GameUserMapped);
        assert_eq!(d.members, vec![key(5), key(6)]);
    }

    #[test]
    fn presenting_foreground_becomes_game_after_ten_seconds() {
        let game = with_gpu(
            proc(7, "unknown.exe", 2.0),
            ProcessGpu {
                util_3d: 0.6,
                ..ProcessGpu::default()
            },
        );
        let mut i = input(vec![game]);
        i.session.foreground = Some(key(7));
        i.frames = Some(frames(7, 90.0));
        let inv = Inventory::reference_machine();
        let cfg = ClassifierConfig::default();
        let mut tagger = WorkloadTagger::new();
        let seen: Vec<Workload> = (0..12)
            .map(|_| tagger.tag(&i, &inv, &cfg).workload)
            .collect();
        assert_eq!(seen[8], Workload::Other);
        assert_eq!(seen[9], Workload::Game);
        assert_eq!(seen[11], Workload::Game);
    }

    /// BC-316 (LUI-35): the live capture of 2026-10-09 had one second at 0 fps (20:14:44Z) inside a 100 fps game,
    /// which made the next 10 s OTHER. A confirmed game keeps GAME through up to 10 failing seconds while it stays
    /// in the foreground; a longer drop ends it, and so does another foreground (after 5 s while the game presents).
    #[test]
    fn a_confirmed_game_keeps_game_through_a_short_drop_in_the_foreground() {
        let game = with_gpu(
            proc(7, "unknown.exe", 2.0),
            ProcessGpu {
                util_3d: 0.6,
                ..ProcessGpu::default()
            },
        );
        let mut i = input(vec![game, proc(8, "explorer.exe", 0.1)]);
        i.session.foreground = Some(key(7));
        let presenting = |fps: f64| {
            let mut s = i.clone();
            s.frames = Some(frames(7, fps));
            s
        };
        let inv = Inventory::reference_machine();
        let cfg = ClassifierConfig::default();
        let mut tagger = WorkloadTagger::new();
        let mut run = |input: &SecondInput| tagger.tag(input, &inv, &cfg).workload;
        for _ in 0..12 {
            run(&presenting(100.0));
        }
        assert_eq!(run(&presenting(0.0)), Workload::Game, "one second at 0 fps");
        assert_eq!(run(&presenting(100.0)), Workload::Game);
        let drops: Vec<Workload> = (0..11).map(|_| run(&presenting(0.0))).collect();
        assert!(
            drops[..10].iter().all(|w| *w == Workload::Game),
            "{drops:?}"
        );
        assert_eq!(drops[10], Workload::Other, "a drop longer than the grace");
        for _ in 0..12 {
            run(&presenting(100.0));
        }
        // GAME-FOCUS: another foreground keeps GAME for 5 s while the game presents, then ends it; without the
        // game's frames it ends at once.
        let mut away = presenting(100.0);
        away.session.foreground = Some(key(8));
        let kept: Vec<Workload> = (0..6).map(|_| run(&away)).collect();
        assert!(kept[..5].iter().all(|w| *w == Workload::Game), "{kept:?}");
        assert_eq!(kept[5], Workload::Other, "after the grace");
        for _ in 0..12 {
            run(&presenting(100.0));
        }
        away.frames = None;
        assert_eq!(
            run(&away),
            Workload::Other,
            "another foreground without the game's frames ends GAME at once"
        );
    }

    #[test]
    fn a_browser_never_becomes_game_by_presenting() {
        let browser = with_gpu(
            proc(7, "chrome.exe", 1.0),
            ProcessGpu {
                util_3d: 0.6,
                ..ProcessGpu::default()
            },
        );
        let mut i = input(vec![browser]);
        i.session.foreground = Some(key(7));
        i.frames = Some(frames(7, 60.0));
        let inv = Inventory::reference_machine();
        let cfg = ClassifierConfig::default();
        let mut tagger = WorkloadTagger::new();
        for _ in 0..20 {
            assert_ne!(tagger.tag(&i, &inv, &cfg).workload, Workload::Game);
        }
        assert_eq!(presentmon_target(&i, &inv, &cfg), None);
    }

    #[test]
    fn compiler_trees_holding_half_the_cpu_are_build() {
        let cargo = proc(2, "cargo.exe", 0.1);
        let mut build_script = proc(3, "build-script-build.exe", 3.0);
        build_script.parent = Some(key(2));
        let i = input(vec![cargo, build_script, proc(4, "chrome.exe", 2.0)]);
        let d = tag(&i);
        assert_eq!(d.workload, Workload::Build);
        assert!(d.members.contains(&key(3)));
    }

    /// A parallel build keeps only its top 8 compilers in the stored rows; the rest of them, in the "other"
    /// bucket, must not dilute the share below the BUILD rule.
    #[test]
    fn compilers_folded_into_the_other_bucket_do_not_hide_a_build() {
        let mut i = input((10..18).map(|p| proc(p, "rustc.exe", 1.0)).collect());
        i.other = Some(crate::signals::OtherProcesses {
            processes: 30,
            cpu: 24.0,
            private_bytes: 0,
            io_bytes_per_s: 0.0,
        });
        assert_eq!(tag(&i).workload, Workload::Build);
    }

    #[test]
    fn compiler_below_half_the_cpu_is_not_build() {
        let i = input(vec![
            proc(3, "clang-cl.exe", 1.0),
            proc(4, "chrome.exe", 1.1),
        ]);
        assert_eq!(tag(&i).workload, Workload::Other);
    }

    #[test]
    fn wsl_build_under_perfy_run_is_build_and_vm_otherwise() {
        let mut wsl = proc(2, "wsl.exe", 0.0);
        wsl.label = Some(Workload::Build);
        let i = input(vec![wsl, proc(3, "VmmemWSL", 6.0)]);
        assert_eq!(tag(&i).workload, Workload::Build);
        let i = input(vec![proc(2, "wsl.exe", 0.0), proc(3, "VmmemWSL", 6.0)]);
        assert_eq!(tag(&i).workload, Workload::Vm);
    }

    /// BC-314 (LUI-36): prefix rules match runtimes, not their installers or temporary files.
    #[test]
    fn stress_tools_are_recognised_and_their_installers_are_not() {
        for image in [
            "OCCT.exe",
            "prime95.exe",
            "aida64.exe",
            "y-cruncher.exe",
            "FurMark.exe",
            "Cinebench.exe",
            "linpack_xeon64.exe",
            "LinX.exe",
            "HCIMemTest.exe",
            "TM5.exe",
            "testmem5.exe",
            "Karhu RAM Test.exe",
        ] {
            assert!(is_stress_tool(image), "{image}");
        }
        for image in [
            "OCCT-Setup.exe",
            "OCCTSetup.tmp",
            "aida64-update.exe",
            "unins000.exe",
            "cargo.exe",
            "linxvpn.exe",
            "explorer.exe",
        ] {
            assert!(!is_stress_tool(image), "{image}");
        }
    }

    #[test]
    fn installers_and_temporary_images_match_no_prefix_rule() {
        for image in [
            "ollama.exe",
            "ollama app.exe",
            "ollama_llama_server.exe",
            "llama-server.exe",
        ] {
            assert!(is_inference_runtime(image), "{image}");
        }
        for image in [
            "OllamaSetup.tmp",
            "ollama.tmp",
            "OllamaSetup.exe",
            "ollama-update.exe",
            "unins000.exe",
            "koboldcpp_installer.exe",
        ] {
            assert!(!is_inference_runtime(image), "{image}");
        }
        assert!(is_build_tool("clang++.exe") && is_build_tool("clang-cl.exe"));
        assert!(!is_build_tool("clang-setup.exe"));
        assert!(is_python("python.exe") && is_python("python3.12.exe"));
        assert!(!is_python("python-3.13.0-amd64-installer.exe"));
    }

    #[test]
    fn inference_runtime_as_top_vram_consumer_is_ai() {
        let ollama = with_gpu(
            proc(9, "ollama.exe", 0.2),
            ProcessGpu {
                local_bytes: 15 << 30,
                ..ProcessGpu::default()
            },
        );
        let i = input(vec![ollama, proc(4, "chrome.exe", 3.0)]);
        let d = tag(&i);
        assert_eq!(d.workload, Workload::Ai);
        assert!(matches!(
            d.rule,
            WorkloadRule::AiRuntime { top_vram: true, .. }
        ));
    }

    #[test]
    fn python_needs_dgpu_compute_to_count_as_ai() {
        let py = |compute| {
            with_gpu(
                proc(9, "python3.12.exe", 1.0),
                ProcessGpu {
                    util_compute: compute,
                    ..ProcessGpu::default()
                },
            )
        };
        assert_eq!(tag(&input(vec![py(0.1)])).workload, Workload::Other);
        assert_eq!(tag(&input(vec![py(0.3)])).workload, Workload::Ai);
    }

    #[test]
    fn browser_video_decode_with_low_3d_is_media() {
        let edge = with_gpu(
            proc(8, "msedge.exe", 0.3),
            ProcessGpu {
                util_video_codec: 0.08,
                util_3d: 0.04,
                ..ProcessGpu::default()
            },
        );
        let mut i = input(vec![edge]);
        i.gpus.push(GpuSignals {
            adapter: 0,
            util_3d: Some(0.06),
            ..GpuSignals::default()
        });
        assert_eq!(tag(&i).workload, Workload::Media);
        i.gpus[0].util_3d = Some(0.5);
        assert_eq!(tag(&i).workload, Workload::Other);
    }

    #[test]
    fn missing_snapshot_is_other_without_panicking() {
        let i = SecondInput::empty(Timestamp::from_secs(3));
        assert_eq!(tag(&i).workload, Workload::Other);
    }

    #[test]
    fn parent_cycles_terminate() {
        let mut a = proc(1, "a.exe", 1.0);
        let mut b = proc(2, "b.exe", 1.0);
        a.parent = Some(key(2));
        b.parent = Some(key(1));
        let procs = vec![a, b];
        let tree = Tree::new(&procs);
        assert!(!tree.in_tree(&procs[0], |p| is_build_tool(&p.image)));
    }

    #[test]
    fn codes_round_trip_and_are_unique() {
        for &w in Workload::all() {
            assert_eq!(Workload::from_code(w.code()), Some(w));
        }
        assert_eq!(Workload::from_code(0), None);
        assert_eq!(Workload::from_code(8), None);
    }

    fn mapped(apps: &[(&str, Workload)], never: &[&str]) -> ClassifierConfig {
        ClassifierConfig {
            app_map: apps.iter().map(|(n, w)| ((*n).to_owned(), *w)).collect(),
            never: never.iter().map(|n| (*n).to_owned()).collect(),
            wan_bps: None,
        }
    }

    fn three_d(pid: u32, image: &str, util_3d: f64) -> ProcessSample {
        with_gpu(
            proc(pid, image, 1.0),
            ProcessGpu {
                util_3d,
                ..ProcessGpu::default()
            },
        )
    }

    /// SG4-F04 (DEC-106 D2): Game Mode is a per-user setting, On by default, reported by the untrusted agent; it
    /// names no PresentMon target. Only the 3D rule or the `[analytics]` map do.
    #[test]
    fn game_mode_alone_names_no_target() {
        let inv = Inventory::reference_machine();
        let cfg = ClassifierConfig::default();
        for (name, util_3d) in [
            ("notepad.exe", 0.0),
            ("Elevated.exe", 0.1),
            ("msedge.exe", 0.6),
        ] {
            let mut i = input(vec![three_d(9, name, util_3d)]);
            i.session.foreground = Some(key(9));
            i.session.game_mode = Some(true);
            assert_eq!(presentmon_target(&i, &inv, &cfg), None, "{name}");
        }
        let mut i = input(vec![three_d(9, "Game.exe", 0.6)]);
        i.session.foreground = Some(key(9));
        i.session.game_mode = Some(true);
        assert_eq!(
            presentmon_target(&i, &inv, &cfg),
            Some(key(9)),
            "the 3D rule"
        );
    }

    /// BC-295: the rule says why it names no target (the collector logs it when a running capture loses its
    /// target), image names only, and names the same targets as before.
    #[test]
    fn the_target_rule_says_why_it_names_no_target() {
        let inv = Inventory::reference_machine();
        let auto = ClassifierConfig::default();
        let why = |i: &SecondInput, cfg: &ClassifierConfig| {
            presentmon_target_or_why(i, &inv, cfg).map_err(|e| (e.key(), e.to_string()))
        };
        let mut i = input(vec![three_d(9, "Game.exe", 0.12)]);
        assert_eq!(
            why(&i, &auto),
            Err(("no-foreground", "no foreground process".to_owned()))
        );
        i.session.foreground = Some(key(8));
        assert_eq!(why(&i, &auto).map_err(|e| e.0), Err("no-sample"));
        i.session.foreground = Some(key(9));
        assert_eq!(
            why(&i, &auto),
            Err((
                "below-3d",
                "the foreground Game.exe used 12 % of the dGPU 3D engine (below 30 %)".to_owned()
            ))
        );
        let never = mapped(&[], &["GAME.EXE"]);
        assert_eq!(
            why(&i, &never),
            Err((
                "mapped",
                "the foreground Game.exe is mapped never".to_owned()
            ))
        );
        let build = mapped(&[("game", Workload::Build)], &[]);
        assert_eq!(
            why(&i, &build).map_err(|e| e.1),
            Err("the foreground Game.exe is mapped BUILD".to_owned())
        );
        let mut b = input(vec![three_d(8, "msedge.exe", 0.6)]);
        b.session.foreground = Some(key(8));
        assert_eq!(why(&b, &auto).map_err(|e| e.0), Err("browser-or-media"));
        let mut igpu_only = inv.clone();
        igpu_only
            .gpus
            .retain(|g| g.kind != crate::inventory::GpuKind::Discrete);
        assert!(matches!(
            presentmon_target_or_why(&i, &igpu_only, &auto),
            Err(NoTarget::NoDiscreteGpu { .. })
        ));
        i.processes = Some(vec![three_d(9, "Game.exe", 0.62)]);
        assert_eq!(why(&i, &auto), Ok(key(9)));
        assert_eq!(presentmon_target(&i, &inv, &auto), Some(key(9)));
    }

    /// M8.15: the user map overrides the automatic target rule both ways.
    #[test]
    fn the_app_map_overrides_the_automatic_target_rule_both_ways() {
        let inv = Inventory::reference_machine();
        let mut i = input(vec![three_d(7, "Sim.exe", 0.6)]);
        i.session.foreground = Some(key(7));
        let auto = ClassifierConfig::default();
        assert_eq!(
            presentmon_target(&i, &inv, &auto),
            Some(key(7)),
            "automatic"
        );
        for w in [
            Workload::Other,
            Workload::Build,
            Workload::Media,
            Workload::Ai,
        ] {
            assert_eq!(
                presentmon_target(&i, &inv, &mapped(&[("sim", w)], &[])),
                None,
                "mapped to {w:?}: not a game"
            );
        }
        let never = mapped(&[], &["SIM.EXE"]);
        assert_eq!(presentmon_target(&i, &inv, &never), None);
        i.session.game_mode = Some(true);
        assert_eq!(
            presentmon_target(&i, &inv, &never),
            None,
            "not even under Game Mode"
        );
        // A browser or an app without GPU use mapped to GAME is a target.
        let mut b = input(vec![three_d(8, "msedge.exe", 0.0)]);
        b.session.foreground = Some(key(8));
        assert_eq!(presentmon_target(&b, &inv, &auto), None);
        let game = mapped(&[("MSEDGE.exe", Workload::Game)], &[]);
        assert_eq!(presentmon_target(&b, &inv, &game), Some(key(8)));
    }

    /// M8.15: a mapped process counts for its own workload only; the seed lists apply to unmapped processes, and
    /// `never` removes a process from every rule.
    #[test]
    fn the_app_map_overrides_the_seed_lists_both_ways() {
        let inv = Inventory::reference_machine();
        let tag_with = |i: &SecondInput, cfg: &ClassifierConfig| {
            WorkloadTagger::new().tag(i, &inv, cfg).workload
        };
        // A compiler mapped OTHER is not a build; an unknown tool mapped BUILD is.
        let cl = input(vec![proc(2, "cl.exe", 4.0), proc(3, "x.exe", 1.0)]);
        assert_eq!(tag_with(&cl, &ClassifierConfig::default()), Workload::Build);
        assert_eq!(
            tag_with(&cl, &mapped(&[("cl", Workload::Other)], &[])),
            Workload::Other
        );
        assert_eq!(tag_with(&cl, &mapped(&[], &["cl.exe"])), Workload::Other);
        let tool = input(vec![proc(2, "mytool.exe", 4.0), proc(3, "x.exe", 1.0)]);
        assert_eq!(
            tag_with(&tool, &ClassifierConfig::default()),
            Workload::Other
        );
        assert_eq!(
            tag_with(&tool, &mapped(&[("mytool", Workload::Build)], &[])),
            Workload::Build
        );
        // A browser decoding video is MEDIA unless excluded; a player mapped MEDIA counts.
        let video = |image: &str| {
            input(vec![with_gpu(
                proc(4, image, 0.2),
                ProcessGpu {
                    util_video_codec: 0.08,
                    ..ProcessGpu::default()
                },
            )])
        };
        assert_eq!(
            tag_with(&video("msedge.exe"), &ClassifierConfig::default()),
            Workload::Media
        );
        assert_eq!(
            tag_with(&video("msedge.exe"), &mapped(&[], &["msedge"])),
            Workload::Other
        );
        assert_eq!(
            tag_with(&video("player.exe"), &ClassifierConfig::default()),
            Workload::Other
        );
        assert_eq!(
            tag_with(
                &video("player.exe"),
                &mapped(&[("player.exe", Workload::Media)], &[])
            ),
            Workload::Media
        );
        // A streamer mapped VR counts like OVRServer for the codec share.
        assert_eq!(
            tag_with(
                &video("Streamer.exe"),
                &mapped(&[("streamer", Workload::Vr)], &[])
            ),
            Workload::Vr
        );
        // A mapping applies to the descendants.
        let mut child = proc(6, "cl.exe", 4.0);
        child.parent = Some(key(5));
        let tree = input(vec![proc(5, "ide.exe", 0.1), child]);
        assert_eq!(
            tag_with(&tree, &mapped(&[("ide", Workload::Other)], &[])),
            Workload::Other
        );
    }

    /// M8.15: the presenting fallback names GAME only for unmapped processes.
    #[test]
    fn a_process_mapped_to_another_workload_never_becomes_game_by_presenting() {
        let mut i = input(vec![three_d(7, "viewer.exe", 0.6)]);
        i.session.foreground = Some(key(7));
        i.frames = Some(frames(7, 60.0));
        let inv = Inventory::reference_machine();
        let cfg = mapped(&[("viewer", Workload::Other)], &[]);
        let mut tagger = WorkloadTagger::new();
        for _ in 0..20 {
            assert_ne!(tagger.tag(&i, &inv, &cfg).workload, Workload::Game);
        }
    }
}
