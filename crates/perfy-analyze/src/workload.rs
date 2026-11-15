//! Workloads and workload tagging (docs/design/analytics.md §4).
//!
//! Each ACTIVE second gets one workload; the first matching rule wins (VR, GAME, BUILD, RENDER, AI, VM, MEDIA,
//! OTHER). Labels from `perfy run --label` and the admin app→workload map apply to a process and its
//! descendants (process trees come from parent keys, (PID, CreateTime)). The map overrides the automatic
//! rules both ways (M8.15): a mapped process counts for its own workload's rule only, the seed lists and the
//! automatic GAME rule apply to unmapped processes only, and a `never` process counts for no rule and is never
//! a PresentMon target.

use crate::inventory::{ClassifierConfig, Inventory, Mapping};
use crate::signals::{
    FrameSignals, ProcessGpu, ProcessKey, ProcessSample, SecondInput, image_stem,
};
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
    /// Rendering and encoding (DEC-172): 3D renderers, video editors' exports and encoders.
    Render = 8,
}

/// Every workload in the rule order (§4), which is also the order of the window's lists; codes are not in order.
const ALL_WORKLOADS: [Workload; 8] = [
    Workload::Vr,
    Workload::Game,
    Workload::Build,
    Workload::Render,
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
            Workload::Render => "RENDER",
        }
    }
}

/// VR: a VR streaming runtime's share of the dGPU Video Codec engine ([`VR_STREAMERS`]) [P].
pub const VR_CODEC_SHARE: f64 = 0.05;
/// VR (#202, DEC-196): a VR compositor's ([`VR_COMPOSITORS`], or a process mapped `vr`) share of the dGPU 3D or
/// Compute engine, the larger one. A compositor that drives a headset warps, distorts and composes every frame (one
/// SteamVR log: 0.37 ms of GPU per frame, about 3 % at 90 Hz); Meta's runtime measured 0.000 on every engine with no
/// headset connected (2026-11-11, the development PC) [P].
pub const VR_COMPOSITOR_GPU: f64 = 0.01;
/// VR (#202): consecutive seconds the compositor passes [`VR_COMPOSITOR_GPU`] before the seconds count as VR [P].
pub const VR_COMPOSITOR_SECONDS: u32 = 5;
/// VR (#202): seconds below [`VR_COMPOSITOR_GPU`] that a VR session survives (a loading screen, the dashboard, the
/// headset lifted for a moment) [P].
pub const VR_COMPOSITOR_HOLD_SECONDS: u32 = 15;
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
/// RENDER CPU route (DEC-172): besides [`CPU_SHARE_RULE`] of the CPU time, the members use at least this share of
/// the logical processors, and at least [`RENDER_MIN_CPUS`] CPUs [P]. The floor keeps editing out: modelling,
/// scrubbing or a preview in an editor holds most of the CPU time of a quiet PC on a few cores.
pub const RENDER_CPU_LOAD: f64 = 0.25;
/// RENDER CPU route: the lowest load floor in CPUs [P].
pub const RENDER_MIN_CPUS: f64 = 2.0;
/// RENDER GPU route: the members' Compute engine use (CUDA, OptiX, HIP, oneAPI) [P].
pub const RENDER_GPU_COMPUTE: f64 = 0.50;
/// RENDER GPU route for raster renderers: the members' 3D engine use, held for [`RENDER_3D_SECONDS`] seconds, so
/// that a viewport which redraws on input stays out [P].
pub const RENDER_GPU_3D: f64 = 0.80;
pub const RENDER_3D_SECONDS: u32 = 30;
/// RENDER hardware-encode route: the members' Video Codec engine use (a 4K60 decode uses a few percent, an export
/// encode most of the engine) [P].
pub const RENDER_VIDEO_CODEC: f64 = 0.20;
/// RENDER after its last passing second: the seconds that pass no route and stay RENDER while a process of that
/// second is still running (the saves and scene loads between the frames of an animation; as GAME, BC-316) [P].
pub const RENDER_GRACE_SECONDS: u32 = 10;

/// Compiler, linker and build-tool family (BUILD; docs/design/workload-coverage.md §3, DEC-172): exact stems,
/// sorted (the lookup is a binary search). Compilers and linkers that only ever run under one of these are listed
/// too, so a build started from a shell or an IDE counts, and so do the processes that outlive the tool that
/// started them (`mspdbsrv`, the C# compiler server `vbcscompiler`, the `sccache` server: BC-2830). Ambiguous
/// hosts (`java`, `node`, `dotnet`, `python`) are not listed: they count inside a listed tool's tree only.
const BUILD_EXACT: [&str; 94] = [
    "as",
    "bazel",
    "bazelisk",
    "bee_backend",
    "buck2",
    "buildcache",
    "buildconsole",
    "c++",
    "cabal",
    "cargo",
    "cargo-clippy",
    "cc1",
    "cc1plus",
    "ccache",
    "cicc",
    "cl",
    "clippy-driver",
    "cmake",
    "collect2",
    "csc",
    "cudafe++",
    "cvtres",
    "dcc32",
    "dcc64",
    "dune",
    "dxc",
    "fatbinary",
    "fxc",
    "g++",
    "gcc",
    "ghc",
    "glslangvalidator",
    "glslc",
    "gmake",
    "go",
    "il2cpp",
    "iscc",
    "javac",
    "jom",
    "ld",
    "ld.bfd",
    "ld.gold",
    "ld.lld",
    "ld64.lld",
    "lib",
    "link",
    "lld",
    "lld-link",
    "lto-wrapper",
    "lto1",
    "make",
    "makeappx",
    "makensis",
    "meson",
    "midl",
    "mingw32-make",
    "ml",
    "ml64",
    "moc",
    "mold",
    "msbuild",
    "msbuildtaskhost",
    "mspdbsrv",
    "mt",
    "ninja",
    "nmake",
    "nvcc",
    "nvlink",
    "ocamlc",
    "ocamlc.opt",
    "ocamlopt",
    "ocamlopt.opt",
    "protoc",
    "ptxas",
    "qmake",
    "rc",
    "rcc",
    "rust-lld",
    "rustc",
    "rustdoc",
    "sccache",
    "shadercompileworker",
    "stack",
    "swift-build",
    "swift-frontend",
    "swiftc",
    "uic",
    "unrealbuildtool",
    "vbc",
    "vbcscompiler",
    "wasm-ld",
    "wix",
    "xgconsole",
    "zig",
];
/// BUILD stem prefixes, matched through [`prefix_candidate`] (installers and `.tmp` images never match):
/// `clang*`, versioned GCC drivers (`gcc-14`, `g++-14`, `gcc-ar`) and versioned GHC (`ghc-9.8.2`).
const BUILD_PREFIXES: [&str; 4] = ["clang", "gcc-", "g++-", "ghc-"];
/// BUILD stem suffixes, matched through [`prefix_candidate`]: GCC cross drivers (`x86_64-w64-mingw32-gcc`).
const BUILD_SUFFIXES: [&str; 2] = ["-gcc", "-g++"];
/// Renderers, editors that export and encoders (RENDER; docs/design/workload-coverage.md §4, DEC-172): exact stems,
/// sorted (binary search). Not listed: Maya's `Render.exe` (too generic a name), Unreal Editor (editing, playing,
/// cooking and rendering in one process) and screen capture (OBS: encoding while a game runs belongs to the game).
const RENDER_EXACT: [&str; 34] = [
    "3dsmax",
    "3dsmaxcmd",
    "adobe media encoder",
    "adobe premiere pro",
    "aerender",
    "afterfx",
    "blender",
    "cinema 4d",
    "commandline",
    "ffmpeg",
    "handbrake",
    "handbrake.worker",
    "handbrakecli",
    "houdini",
    "houdinicore",
    "houdinifx",
    "husk",
    "hython",
    "keyshot",
    "keyshot_network_worker",
    "kick",
    "maya",
    "mayabatch",
    "melt",
    "octane",
    "octane-cli",
    "qmelt",
    "redshiftcmdline",
    "redshiftusdcmdline",
    "resolve",
    "svtav1encapp",
    "vray",
    "x264",
    "x265",
];
/// Inference runtimes (AI): stem prefixes, and the exact stems of [`AI_EXACT`] (docs/design/workload-coverage.md
/// §6).
const AI_PREFIXES: [&str; 4] = ["ollama", "llama-", "lm studio", "koboldcpp"];
/// Inference runtimes (AI) matched by their exact stem: LM Studio's CLI, Msty's local engine, stable-diffusion.cpp
/// and whisper.cpp.
const AI_EXACT: [&str; 5] = [
    "lms",
    "msty-local",
    "sd-cli",
    "whisper-cli",
    "whisper-server",
];
/// VR runtimes that encode the headset's video on the graphics card (VR; docs/design/workload-coverage.md §7): exact
/// stems. Meta's runtime (Quest Link and Air Link), SteamVR's server (it hosts the streaming drivers of Steam Link,
/// ALVR and iVRy) and Virtual Desktop's streamer. A wired headset encodes nothing: [`VR_COMPOSITORS`] covers it.
const VR_STREAMERS: [&str; 3] = ["ovrserver_x64", "virtualdesktop.streamer", "vrserver"];
/// VR runtimes that compose the headset's frames in their own process, wired headsets included (#202, DEC-196;
/// docs/design/workload-coverage.md §7): exact stems. Meta's runtime (Rift, Rift S, Link), Pimax Play's server in
/// its native mode *(inferred)*, Varjo Base's compositor, Virtual Desktop's streamer (it composes for VDXR) and
/// SteamVR's compositor (Index, the Vive family, Bigscreen Beyond, PlayStation VR2, Pimax and Varjo in SteamVR mode,
/// Windows Mixed Reality headsets through Oasis).
const VR_COMPOSITORS: [&str; 5] = [
    "ovrserver_x64",
    "pi_server",
    "varjocompositor",
    "virtualdesktop.streamer",
    "vrcompositor",
];
/// The VR runtimes' helper processes: members of a VR session, never what makes one (exact stems).
const VR_HELPERS: [&str; 10] = [
    "oculusdash",
    "ovrredir",
    "steamtours",
    "varjohmdserver",
    "varjoprocessserver",
    "vrdashboard",
    "vrmonitor",
    "vrserver",
    "vrstartup",
    "vrwebhelper",
];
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

/// A compiler, linker or build tool of the BUILD seed list ([`BUILD_EXACT`], [`BUILD_PREFIXES`],
/// [`BUILD_SUFFIXES`]).
pub fn is_build_tool(image: &str) -> bool {
    let stem = image_stem(image);
    BUILD_EXACT.binary_search(&stem.as_str()).is_ok()
        || prefix_candidate(image).is_some_and(|s| {
            BUILD_PREFIXES.iter().any(|p| s.starts_with(p))
                || BUILD_SUFFIXES.iter().any(|x| s.ends_with(x))
        })
}

/// A renderer, an editor that exports or an encoder of the RENDER seed list ([`RENDER_EXACT`]). Such a program is
/// never a GAME candidate of the presenting fallback nor a PresentMon target (DEC-172), as browsers and players.
pub fn is_render_app(image: &str) -> bool {
    RENDER_EXACT
        .binary_search(&image_stem(image).as_str())
        .is_ok()
}

pub fn is_inference_runtime(image: &str) -> bool {
    let stem = image_stem(image);
    AI_EXACT.contains(&stem.as_str())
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

fn is_vr_streamer(image: &str) -> bool {
    VR_STREAMERS.contains(&image_stem(image).as_str())
}

fn is_vr_compositor(image: &str) -> bool {
    VR_COMPOSITORS.contains(&image_stem(image).as_str())
}

fn is_vr_helper(image: &str) -> bool {
    VR_HELPERS.contains(&image_stem(image).as_str())
}

/// A compositor's use of the dGPU for the VR compositor rule: the larger of its 3D and Compute shares (reprojection
/// may run on a compute queue). Not finite reads as 0.
fn compositor_gpu(g: ProcessGpu) -> f64 {
    [g.util_3d, g.util_compute]
        .into_iter()
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max)
}

/// Which rule chose the workload, with the values it tested (shown by Explain).
#[derive(Debug, Clone, PartialEq)]
pub enum WorkloadRule {
    /// A VR streaming runtime ([`VR_STREAMERS`], or a process mapped `vr`) and its share of the Video Codec engine.
    VrStreaming {
        image: String,
        codec_share: f64,
    },
    /// A VR compositor ([`VR_COMPOSITORS`], or a process mapped `vr`) and its dGPU 3D or Compute share, after
    /// [`VR_COMPOSITOR_SECONDS`] passing seconds; `held` counts the seconds below the share since, up to
    /// [`VR_COMPOSITOR_HOLD_SECONDS`] (#202).
    VrCompositor {
        image: String,
        gpu_share: f64,
        held: u32,
    },
    GameMode,
    GameUserMapped,
    GamePresenting {
        fps_seconds: u32,
    },
    BuildCpuShare {
        share: f64,
    },
    /// RENDER by measured use of the rendering programs' trees (DEC-172).
    Render(RenderUse),
    /// RENDER kept after its last passing second ([`RENDER_GRACE_SECONDS`]).
    RenderHeld {
        seconds: u32,
    },
    AiRuntime {
        image: String,
        top_vram: bool,
    },
    VmCpuShare {
        share: f64,
    },
    MediaCodec {
        image: String,
        codec: f64,
    },
    Other,
}

impl fmt::Display for WorkloadRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkloadRule::VrStreaming { image, codec_share } => write!(
                f,
                "VR: {image} Video Codec {codec_share:.2} >= {VR_CODEC_SHARE} [P]"
            ),
            WorkloadRule::VrCompositor {
                image,
                gpu_share,
                held: 0,
            } => write!(
                f,
                "VR: {image} dGPU 3D or Compute {gpu_share:.3} >= {VR_COMPOSITOR_GPU} for {VR_COMPOSITOR_SECONDS} s or more [P]"
            ),
            WorkloadRule::VrCompositor { image, held, .. } => write!(
                f,
                "VR: {image} below {VR_COMPOSITOR_GPU} for {held} s of the {VR_COMPOSITOR_HOLD_SECONDS} s a VR session keeps [P]"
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
            WorkloadRule::Render(u) => {
                let mut parts = Vec::new();
                if u.routes.cpu {
                    parts.push(format!(
                        "rendering programs hold {:.2} of CPU time >= {CPU_SHARE_RULE} and use {:.1} CPUs >= {:.1}",
                        u.share, u.cpus, u.floor
                    ));
                }
                if u.compute >= RENDER_GPU_COMPUTE {
                    parts.push(format!(
                        "GPU Compute {:.2} >= {RENDER_GPU_COMPUTE}",
                        u.compute
                    ));
                }
                if u.three_d_seconds >= RENDER_3D_SECONDS {
                    parts.push(format!(
                        "GPU 3D {:.2} >= {RENDER_GPU_3D} for {} s",
                        u.three_d, u.three_d_seconds
                    ));
                }
                if u.routes.encode {
                    parts.push(format!(
                        "Video Codec {:.2} >= {RENDER_VIDEO_CODEC}",
                        u.codec
                    ));
                }
                write!(f, "RENDER: {} [P]", parts.join("; "))
            }
            WorkloadRule::RenderHeld { seconds } => write!(
                f,
                "RENDER: kept {seconds} s after the render's last busy second (at most {RENDER_GRACE_SECONDS} s) [P]"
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

/// The RENDER routes a second passed (DEC-172); each is a tag of the second (`render_cpu`, `render_gpu`,
/// `render_hwenc`), so a CPU, GPU or hardware-encoder render is told apart by measured use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderRoutes {
    /// The CPU route: [`CPU_SHARE_RULE`] of the CPU time and the load floor.
    pub cpu: bool,
    /// The GPU routes: Compute ≥ [`RENDER_GPU_COMPUTE`], or 3D ≥ [`RENDER_GPU_3D`] for [`RENDER_3D_SECONDS`].
    pub gpu: bool,
    /// The hardware encoder: Video Codec ≥ [`RENDER_VIDEO_CODEC`].
    pub encode: bool,
}

impl RenderRoutes {
    pub fn any(self) -> bool {
        self.cpu || self.gpu || self.encode
    }
}

/// What the RENDER rule measured in one second: the members' share of the listed CPU time, their CPUs and the load
/// floor, and their engine use (summed over the members, at most 1 each).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RenderUse {
    pub routes: RenderRoutes,
    pub share: f64,
    pub cpus: f64,
    pub floor: f64,
    pub compute: f64,
    pub three_d: f64,
    /// Consecutive seconds with 3D ≥ [`RENDER_GPU_3D`], this one included.
    pub three_d_seconds: u32,
    pub codec: f64,
}

/// A use ratio of one engine (0 to 1); not finite or negative is 0.
fn ratio01(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// The most a process used of each engine on any adapter: (Compute, 3D, Video Codec).
fn engine_use(p: &ProcessSample) -> (f64, f64, f64) {
    p.gpu.iter().fold((0.0, 0.0, 0.0), |(c, t, v), g| {
        (
            c.max(ratio01(g.util_compute)),
            t.max(ratio01(g.util_3d)),
            v.max(ratio01(g.util_video_codec)),
        )
    })
}

/// The load floor of the RENDER CPU route for `logical` logical processors (0 when unknown).
pub fn render_cpu_floor(logical: u32) -> f64 {
    (f64::from(logical) * RENDER_CPU_LOAD).max(RENDER_MIN_CPUS)
}

/// The RENDER measurements of the processes matching `member`, before the 3D streak (`three_d_seconds` 0).
pub fn render_use(
    processes: &[ProcessSample],
    logical: u32,
    member: impl Fn(&ProcessSample) -> bool,
) -> RenderUse {
    let members: Vec<&ProcessSample> = processes.iter().filter(|p| member(p)).collect();
    let cpus: f64 = members.iter().filter(|p| counted(p)).map(|p| p.cpu).sum();
    let (compute, three_d, codec) = members
        .iter()
        .map(|p| engine_use(p))
        .fold((0.0, 0.0, 0.0), |(c, t, v), (pc, pt, pv)| {
            (c + pc, t + pt, v + pv)
        });
    let share = cpu_share(processes, &member);
    let floor = render_cpu_floor(logical);
    let (compute, three_d, codec) = (ratio01(compute), ratio01(three_d), ratio01(codec));
    RenderUse {
        routes: RenderRoutes {
            cpu: share >= CPU_SHARE_RULE && cpus >= floor,
            gpu: compute >= RENDER_GPU_COMPUTE,
            encode: codec >= RENDER_VIDEO_CODEC,
        },
        share,
        cpus,
        floor,
        compute,
        three_d,
        three_d_seconds: 0,
        codec,
    }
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

/// GAME-TARGET (274): whether the classifier's seed lists give `image` to another workload than GAME, or make it
/// Perfy's own window: a compiler, linker or build tool, a rendering program, an inference runtime or `python*`, a
/// browser or media player, a virtual machine process, a VR runtime or helper. User mappings are not read. A GAME
/// session stored without its game (older summaries, Game Mode alone) names as its game its busiest program that is
/// none of these: a compiler running beside a game is not the game.
pub fn seeds_another_workload(image: &str) -> bool {
    is_build_tool(image)
        || is_render_app(image)
        || is_inference_runtime(image)
        || is_python(image)
        || is_browser_or_media(image)
        || is_vm_process(image)
        || is_vr_streamer(image)
        || is_vr_compositor(image)
        || is_vr_helper(image)
        || is_own_window(image)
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
    /// RENDER: consecutive ACTIVE seconds whose rendering programs kept the 3D engine at ≥ [`RENDER_GPU_3D`].
    render_3d: u32,
    /// RENDER: the members of the last second that passed a route, and the seconds since that passed none
    /// ([`RENDER_GRACE_SECONDS`]).
    render_hold: Option<(Vec<ProcessKey>, u32)>,
    /// VR compositor rule (#202): consecutive ACTIVE seconds in which a compositor passed [`VR_COMPOSITOR_GPU`].
    vr_gpu: u32,
    /// VR compositor rule: while a VR session holds, its compositor's image and the seconds below the share since.
    vr_hold: Option<(String, u32)>,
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
        self.render_3d = 0;
        self.render_hold = None;
        self.vr_gpu = 0;
        self.vr_hold = None;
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
        let decision = self.decide(input, inv, cfg);
        // The RENDER grace follows RENDER seconds only: another workload in between ends it.
        if decision.workload != Workload::Render {
            self.render_hold = None;
        }
        decision
    }

    /// GAME-TARGET (274): the process that the GAME label of the second just tagged (`decision`, from [`Self::tag`])
    /// is about. For a user mapping or a presenting streak it is the process the rule tested as the foreground
    /// (GAME-FOCUS included); otherwise the PresentMon target, when the second has frames. `None` for a second of
    /// Game Mode alone (Game Mode names no process, SG4-F04) and for every other workload. The session summary stores
    /// the image named most often as the session's game.
    pub fn game_target(
        &self,
        decision: &WorkloadDecision,
        input: &SecondInput,
    ) -> Option<ProcessKey> {
        if decision.workload != Workload::Game {
            return None;
        }
        let tested = match decision.rule {
            WorkloadRule::GameUserMapped | WorkloadRule::GamePresenting { .. } => {
                self.game.map(|(key, _)| key)
            }
            _ => None,
        };
        tested
            .or_else(|| input.frames.map(|f| f.process))
            .filter(|key| key.pid != 0)
    }

    fn decide(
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
        // PG-06: GAME-LOWFPS reads the load of the card the frames are drawn on.
        self.update_streak(input, fg_key, inv.render_gpu(input), &tree, cfg);
        // RENDER's measurements, and its 3D streak, every ACTIVE second whichever rule decides.
        let render_member = |p: &ProcessSample| {
            tree.counts_for(p, cfg, Workload::Render, |q| {
                tree.in_tree(q, |a| is_render_app(&a.image))
            })
        };
        let mut render = render_use(procs, inv.logical_processors, render_member);
        self.render_3d = if render.three_d >= RENDER_GPU_3D {
            self.render_3d.saturating_add(1)
        } else {
            0
        };
        render.three_d_seconds = self.render_3d;
        render.routes.gpu |= self.render_3d >= RENDER_3D_SECONDS;
        let vr_runtime =
            |p: &ProcessSample| tree.counts_for(p, cfg, Workload::Vr, |q| is_vr_streamer(&q.image));
        let vr_compositor = |p: &ProcessSample| {
            tree.counts_for(p, cfg, Workload::Vr, |q| is_vr_compositor(&q.image))
        };

        // 1. VR: a streaming runtime's encoding decides at once; a compositor's GPU use (wired headsets, #202)
        // after VR_COMPOSITOR_SECONDS, and a session it started survives VR_COMPOSITOR_HOLD_SECONDS below it.
        let streaming = dgpu.and_then(|d| {
            procs
                .iter()
                .filter(|p| vr_runtime(p))
                .map(|p| (p, p.gpu_on(d).util_video_codec))
                .filter(|(_, c)| c.is_finite())
                .reduce(|a, b| if b.1 > a.1 { b } else { a })
                .filter(|(_, c)| *c >= VR_CODEC_SHARE)
        });
        let composing = dgpu.and_then(|d| {
            procs
                .iter()
                .filter(|p| vr_compositor(p))
                .map(|p| (p, compositor_gpu(p.gpu_on(d))))
                .reduce(|a, b| if b.1 > a.1 { b } else { a })
                .filter(|(_, g)| *g >= VR_COMPOSITOR_GPU)
        });
        self.vr_gpu = if composing.is_some() {
            self.vr_gpu.saturating_add(1)
        } else {
            0
        };
        let compositor_rule = match (composing, self.vr_hold.take()) {
            (Some((p, gpu_share)), hold)
                if hold.is_some() || self.vr_gpu >= VR_COMPOSITOR_SECONDS =>
            {
                self.vr_hold = Some((p.image.clone(), 0));
                Some(WorkloadRule::VrCompositor {
                    image: p.image.clone(),
                    gpu_share,
                    held: 0,
                })
            }
            (None, Some((image, below))) if below < VR_COMPOSITOR_HOLD_SECONDS => {
                let held = below.saturating_add(1);
                self.vr_hold = Some((image.clone(), held));
                Some(WorkloadRule::VrCompositor {
                    image,
                    gpu_share: 0.0,
                    held,
                })
            }
            _ => None,
        };
        let vr_rule = streaming
            .map(|(p, codec_share)| WorkloadRule::VrStreaming {
                image: p.image.clone(),
                codec_share,
            })
            .or(compositor_rule);
        if let Some(rule) = vr_rule {
            let members = procs
                .iter()
                .filter(|p| {
                    tree.in_tree(p, |q| {
                        vr_runtime(q) || vr_compositor(q) || is_vr_helper(&q.image)
                    }) || dgpu.is_some_and(|d| p.gpu_on(d).util_3d >= VR_MEMBER_3D)
                })
                .map(|p| p.key)
                .collect();
            return WorkloadDecision {
                workload: Workload::Vr,
                rule,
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

        // 4. RENDER: the rendering programs' trees load the CPU, a GPU engine or the video encoder (DEC-172).
        if render.routes.any() {
            let members: Vec<ProcessKey> = procs
                .iter()
                .filter(|p| render_member(p))
                .map(|p| p.key)
                .collect();
            self.render_hold = Some((members.clone(), 0));
            return WorkloadDecision {
                workload: Workload::Render,
                rule: WorkloadRule::Render(render),
                members,
            };
        }
        if let Some((held, misses)) = self.render_hold.take()
            && misses < RENDER_GRACE_SECONDS
        {
            let members: Vec<ProcessKey> = held
                .iter()
                .copied()
                .filter(|k| input.process(*k).is_some())
                .collect();
            if !members.is_empty() {
                let seconds = misses.saturating_add(1);
                self.render_hold = Some((held, seconds));
                return WorkloadDecision {
                    workload: Workload::Render,
                    rule: WorkloadRule::RenderHeld { seconds },
                    members,
                };
            }
        }

        // 5. AI: the top VRAM or CPU consumer is an inference runtime.
        let ai_proc = |p: &ProcessSample| ai_process(&tree, p, dgpu, cfg);
        // PG-06: the top holder of GPU memory on any discrete card, not on the first one in entity order only.
        let held = |p: &ProcessSample| {
            inv.discrete_gpus()
                .map(|d| {
                    let g = p.gpu_on(d);
                    g.local_bytes.saturating_add(g.nonlocal_bytes)
                })
                .max()
                .unwrap_or(0)
        };
        let top_vram = procs.iter().filter(|p| held(p) > 0).max_by_key(|p| held(p));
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

        // 6. VM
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

        // 7. MEDIA: a browser or media player keeps a Video Codec engine busy while 3D stays low.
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
        render: Option<usize>,
        tree: &Tree<'_>,
        cfg: &ClassifierConfig,
    ) {
        let candidate = input.frames.and_then(|fr| {
            let fg = fg?;
            if fr.process != fg {
                return None;
            }
            let p = input.process(fg)?;
            // GAME-LOWFPS (DEC-140): from 10 fps when the present mode is flip or full screen, or the card the frames
            // are drawn on is near full load (a GPU-bound game at 15 fps; PG-06: the render GPU).
            let gpu_bound = render
                .and_then(|d| input.gpu(d))
                .and_then(|g| crate::signals::ratio(g.util_3d))
                .is_some_and(|u| u >= GAME_GPU_BOUND_3D);
            let fps_ok = crate::signals::finite(fr.fps).is_some_and(|f| {
                f >= GAME_MIN_FPS
                    || (f >= GAME_LOW_MIN_FPS
                        && (flip_or_full_screen(fr.present_mode) || gpu_bound))
            });
            let gpu_ok = render.is_some_and(|d| p.gpu_on(d).util_3d >= GAME_MIN_3D);
            // The automatic rule applies to unmapped processes only (a user map decides both ways).
            let unmapped = tree.effective_mapping(p, cfg).is_none();
            // DEC-172: a rendering program's viewport is not a game (nor a browser's or a player's video).
            let not_a_game =
                is_browser_or_media(&p.image) || tree.in_tree(p, |a| is_render_app(&a.image));
            (fps_ok && gpu_ok && unmapped && !not_a_game).then_some(fg)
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
/// 3D ≥ 0.30 and is not a browser, a media player or a rendering program (DEC-172). Desktop video and IDE presents therefore never feed CAPPED. A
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
    /// The foreground is a rendering program or runs in one's tree (DEC-172).
    RenderApp { image: String },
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
            NoTarget::RenderApp { .. } => "render-app",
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
            NoTarget::RenderApp { image } => {
                write!(f, "the foreground {image} is a rendering program")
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
    if tree.in_tree(fg, |a| is_render_app(&a.image)) {
        return Err(NoTarget::RenderApp { image: image() });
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
        for runtime in [
            "lms.exe",
            "msty-local.exe",
            "sd-cli.exe",
            "whisper-cli.exe",
            "whisper-server.exe",
        ] {
            assert!(ai_image_chain(&[runtime], &cfg), "{runtime}");
        }
        assert!(!ai_image_chain(&["sd.exe"], &cfg));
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

    /// #200: every VR streaming runtime of [`VR_STREAMERS`] makes VR when it uses the Video Codec engine, and the
    /// rule names it; SteamVR's compositor alone (a wired headset) does not.
    #[test]
    fn every_vr_streamer_makes_vr_and_is_named() {
        for image in [
            "OVRServer_x64.exe",
            "vrserver.exe",
            "VirtualDesktop.Streamer.exe",
        ] {
            let streamer = with_gpu(
                proc(10, image, 0.5),
                ProcessGpu {
                    util_video_codec: 0.3,
                    ..ProcessGpu::default()
                },
            );
            let decision = tag(&input(vec![streamer]));
            assert_eq!(decision.workload, Workload::Vr, "{image}");
            assert_eq!(
                decision.rule.to_string(),
                format!("VR: {image} Video Codec 0.30 >= {VR_CODEC_SHARE} [P]")
            );
        }
        let compositor = with_gpu(
            proc(10, "vrcompositor.exe", 0.5),
            ProcessGpu {
                util_video_codec: 0.3,
                ..ProcessGpu::default()
            },
        );
        assert_ne!(tag(&input(vec![compositor])).workload, Workload::Vr);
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

    /// #202: a VR compositor and a game rendering for it, `n` seconds through one tagger.
    fn compositor_seconds(
        t: &mut WorkloadTagger,
        compositor: &str,
        gpu: ProcessGpu,
        cfg: &ClassifierConfig,
        n: u32,
    ) -> Vec<WorkloadDecision> {
        let i = input(vec![
            with_gpu(proc(10, compositor, 0.5), gpu),
            three_d(20, "game.exe", 0.6),
        ]);
        (0..n)
            .map(|_| t.tag(&i, &Inventory::reference_machine(), cfg))
            .collect()
    }

    fn three_d_share(util_3d: f64) -> ProcessGpu {
        ProcessGpu {
            util_3d,
            ..ProcessGpu::default()
        }
    }

    /// #202 (DEC-196): a wired headset encodes nothing; SteamVR's compositor composing every frame makes VR from
    /// its VR_COMPOSITOR_SECONDS-th second, names the compositor, and counts the game and the runtime as members.
    #[test]
    fn a_wired_steamvr_session_is_vr_after_its_compositor_seconds() {
        let mut t = WorkloadTagger::new();
        let cfg = ClassifierConfig::default();
        let d = compositor_seconds(
            &mut t,
            "vrcompositor.exe",
            three_d_share(0.03),
            &cfg,
            VR_COMPOSITOR_SECONDS,
        );
        let before = usize::try_from(VR_COMPOSITOR_SECONDS - 1).unwrap();
        assert!(d[..before].iter().all(|d| d.workload != Workload::Vr));
        let last = &d[before];
        assert_eq!(last.workload, Workload::Vr);
        assert_eq!(
            last.rule.to_string(),
            format!(
                "VR: vrcompositor.exe dGPU 3D or Compute 0.030 >= {VR_COMPOSITOR_GPU} for {VR_COMPOSITOR_SECONDS} s or more [P]"
            )
        );
        assert_eq!(last.members, vec![key(10), key(20)]);
    }

    /// #202: every compositor of VR_COMPOSITORS (a wired Rift through Meta's runtime, Pimax, Varjo, Virtual
    /// Desktop, SteamVR) makes VR, and so does a compositor whose reprojection runs on the Compute engine only.
    #[test]
    fn every_vr_compositor_makes_vr_also_on_compute() {
        let cfg = ClassifierConfig::default();
        for image in [
            "OVRServer_x64.exe",
            "pi_server.exe",
            "VarjoCompositor.exe",
            "VirtualDesktop.Streamer.exe",
            "vrcompositor.exe",
        ] {
            for gpu in [
                three_d_share(0.02),
                ProcessGpu {
                    util_compute: 0.02,
                    ..ProcessGpu::default()
                },
            ] {
                let mut t = WorkloadTagger::new();
                let d = compositor_seconds(&mut t, image, gpu, &cfg, VR_COMPOSITOR_SECONDS);
                assert_eq!(d.last().unwrap().workload, Workload::Vr, "{image} {gpu:?}");
            }
        }
    }

    /// #202: an idle runtime is never VR. Meta's runtime measured 0.000 on every engine with no headset
    /// (2026-11-11); a compositor below VR_COMPOSITOR_GPU for a minute beside a game is the game.
    #[test]
    fn an_idle_vr_runtime_is_never_vr() {
        let cfg = ClassifierConfig::default();
        for (image, share) in [
            ("OVRServer_x64.exe", 0.0),
            ("vrcompositor.exe", VR_COMPOSITOR_GPU / 2.0),
        ] {
            let mut t = WorkloadTagger::new();
            let d = compositor_seconds(&mut t, image, three_d_share(share), &cfg, 60);
            assert!(d.iter().all(|d| d.workload != Workload::Vr), "{image}");
        }
    }

    /// #202: a VR session survives VR_COMPOSITOR_HOLD_SECONDS below the share (a loading screen) and ends after;
    /// a second above the share within the hold resumes it at once.
    #[test]
    fn a_vr_session_holds_through_a_dip_and_then_ends() {
        let cfg = ClassifierConfig::default();
        let mut t = WorkloadTagger::new();
        let start = compositor_seconds(
            &mut t,
            "vrcompositor.exe",
            three_d_share(0.03),
            &cfg,
            VR_COMPOSITOR_SECONDS,
        );
        assert_eq!(start.last().unwrap().workload, Workload::Vr);
        let dip = compositor_seconds(&mut t, "vrcompositor.exe", three_d_share(0.0), &cfg, 3);
        assert!(dip.iter().all(|d| d.workload == Workload::Vr));
        assert_eq!(
            dip[2].rule.to_string(),
            format!(
                "VR: vrcompositor.exe below {VR_COMPOSITOR_GPU} for 3 s of the {VR_COMPOSITOR_HOLD_SECONDS} s a VR session keeps [P]"
            )
        );
        let back = compositor_seconds(&mut t, "vrcompositor.exe", three_d_share(0.03), &cfg, 1);
        assert_eq!(back[0].workload, Workload::Vr, "resumed within the hold");
        let idle = compositor_seconds(
            &mut t,
            "vrcompositor.exe",
            three_d_share(0.0),
            &cfg,
            VR_COMPOSITOR_HOLD_SECONDS + 1,
        );
        let hold = usize::try_from(VR_COMPOSITOR_HOLD_SECONDS).unwrap();
        assert!(idle[..hold].iter().all(|d| d.workload == Workload::Vr));
        assert_ne!(idle[hold].workload, Workload::Vr, "the hold has ended");
        t.reset();
        let after_reset =
            compositor_seconds(&mut t, "vrcompositor.exe", three_d_share(0.0), &cfg, 1);
        assert_ne!(
            after_reset[0].workload,
            Workload::Vr,
            "an IDLE second ends it"
        );
    }

    /// #202: the user's `vr` mapping counts on the compositor's GPU use, not only on encoding (the former
    /// documentation's "map its runtime vr" did nothing for a wired headset); `never` takes a compositor out.
    #[test]
    fn a_runtime_mapped_vr_counts_by_gpu_and_never_takes_a_compositor_out() {
        let mut t = WorkloadTagger::new();
        let d = compositor_seconds(
            &mut t,
            "headsetruntime.exe",
            three_d_share(0.03),
            &mapped(&[("headsetruntime", Workload::Vr)], &[]),
            VR_COMPOSITOR_SECONDS,
        );
        assert_eq!(d.last().unwrap().workload, Workload::Vr);
        let mut t = WorkloadTagger::new();
        let d = compositor_seconds(
            &mut t,
            "headsetruntime.exe",
            three_d_share(0.03),
            &ClassifierConfig::default(),
            VR_COMPOSITOR_SECONDS,
        );
        assert_ne!(d.last().unwrap().workload, Workload::Vr, "unmapped");
        let mut t = WorkloadTagger::new();
        let d = compositor_seconds(
            &mut t,
            "vrcompositor.exe",
            three_d_share(0.03),
            &mapped(&[], &["vrcompositor"]),
            VR_COMPOSITOR_SECONDS,
        );
        assert_ne!(d.last().unwrap().workload, Workload::Vr, "never");
    }

    /// #202, AGENTS.md §15: absurd GPU readings of a compositor (NaN, infinities, negative) never make VR and never
    /// panic.
    #[test]
    fn absurd_compositor_readings_are_not_vr() {
        let cfg = ClassifierConfig::default();
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            let mut t = WorkloadTagger::new();
            let gpu = ProcessGpu {
                util_3d: v,
                util_compute: v,
                ..ProcessGpu::default()
            };
            let d = compositor_seconds(&mut t, "vrcompositor.exe", gpu, &cfg, 30);
            assert!(d.iter().all(|d| d.workload != Workload::Vr), "{v}");
        }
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

    /// GAME-TARGET (274): a user mapping names the mapped foreground, even when the second's frames are another
    /// process's.
    #[test]
    fn the_game_target_of_a_user_mapping_is_the_mapped_foreground() {
        let mut i = input(vec![proc(5, "MyGame.exe", 2.0), proc(9, "rustc.exe", 9.0)]);
        i.session.foreground = Some(key(5));
        i.frames = Some(frames(9, 60.0));
        let cfg = ClassifierConfig {
            app_map: vec![("mygame.exe".into(), Workload::Game)],
            wan_bps: None,
            never: Vec::new(),
        };
        let mut tagger = WorkloadTagger::new();
        let d = tagger.tag(&i, &Inventory::reference_machine(), &cfg);
        assert_eq!(tagger.game_target(&d, &i), Some(key(5)));
    }

    /// GAME-TARGET (274): Game Mode names no process; its seconds name the PresentMon target only when they have
    /// frames.
    #[test]
    fn game_mode_alone_names_no_game_target() {
        let mut i = input(vec![proc(5, "game.exe", 2.0)]);
        i.session.game_mode = Some(true);
        i.session.foreground = Some(key(5));
        let mut tagger = WorkloadTagger::new();
        let inv = Inventory::reference_machine();
        let cfg = ClassifierConfig::default();
        let d = tagger.tag(&i, &inv, &cfg);
        assert_eq!(d.rule, WorkloadRule::GameMode);
        assert_eq!(tagger.game_target(&d, &i), None);
        i.frames = Some(frames(5, 60.0));
        let d = tagger.tag(&i, &inv, &cfg);
        assert_eq!(
            tagger.game_target(&d, &i),
            Some(key(5)),
            "the frames' process"
        );
        // A second of another workload names no game, whatever its frames.
        let mut build = input(vec![proc(3, "rustc.exe", 8.0)]);
        build.frames = Some(frames(3, 60.0));
        let d = tagger.tag(&build, &inv, &cfg);
        assert_eq!(d.workload, Workload::Build);
        assert_eq!(tagger.game_target(&d, &build), None);
    }

    /// GAME-TARGET (274): the classifier's seed lists of the other workloads, which a session without a stored game
    /// leaves out when it names its game from its busiest program.
    #[test]
    fn the_other_workloads_seed_lists_leave_out_compilers_runtimes_browsers_and_perfy() {
        for image in [
            "rustc.exe",
            "link.exe",
            "cl.exe",
            "python3.13.exe",
            "ollama.exe",
            "chrome.exe",
            "vmmemwsl.exe",
            "vrserver.exe",
            "perfy.exe",
        ] {
            assert!(seeds_another_workload(image), "{image}");
        }
        for image in ["game.exe", "MyGame.exe", "explorer.exe", ""] {
            assert!(!seeds_another_workload(image), "{image}");
        }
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
        // GAME-TARGET (274): the presenting foreground is the game; with Perfy's window in front (GAME-FOCUS) the
        // game it holds stays the target, not the window.
        let d = tagger.tag(&i, &inv, &cfg);
        assert_eq!(tagger.game_target(&d, &i), Some(key(7)));
        let mut behind = i.clone();
        if let Some(p) = behind.processes.as_mut() {
            p.push(proc(8, "perfy.exe", 0.5));
        }
        behind.session.foreground = Some(key(8));
        let d = tagger.tag(&behind, &inv, &cfg);
        assert_eq!(d.workload, Workload::Game);
        assert_eq!(tagger.game_target(&d, &behind), Some(key(7)));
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

    /// The lookup is a binary search: the list must stay sorted, each stem once, lower case without `.exe`.
    #[test]
    fn the_build_seed_list_is_sorted_and_unique() {
        assert!(
            BUILD_EXACT.windows(2).all(|w| w[0] < w[1]),
            "BUILD_EXACT is sorted and has no duplicate"
        );
        for stem in BUILD_EXACT {
            assert_eq!(image_stem(stem), stem, "{stem}");
            assert!(is_build_tool(&format!("{stem}.exe")), "{stem}");
        }
    }

    /// DEC-172 (workload-coverage.md §3): the build tools of each ecosystem count by their own image, also when a
    /// shell or an IDE started them.
    #[test]
    fn build_tools_of_every_ecosystem_are_recognised() {
        for image in [
            "VBCSCompiler.exe",
            "csc.exe",
            "MSBuildTaskHost.exe",
            "mspdbsrv.exe",
            "lib.exe",
            "ml64.exe",
            "mingw32-make.exe",
            "make.exe",
            "nmake.exe",
            "jom.exe",
            "gcc.exe",
            "g++.exe",
            "cc1plus.exe",
            "x86_64-w64-mingw32-gcc.exe",
            "x86_64-w64-mingw32-g++.exe",
            "gcc-14.exe",
            "ld.lld.exe",
            "mold.exe",
            "rust-lld.exe",
            "clippy-driver.exe",
            "go.exe",
            "javac.exe",
            "nvcc.exe",
            "ptxas.exe",
            "cudafe++.exe",
            "fxc.exe",
            "dxc.exe",
            "ShaderCompileWorker.exe",
            "UnrealBuildTool.exe",
            "il2cpp.exe",
            "bee_backend.exe",
            "BuildConsole.exe",
            "sccache.exe",
            "zig.exe",
            "swift-frontend.exe",
            "ghc-9.8.2.exe",
            "ocamlopt.opt.exe",
            "dcc64.exe",
            "moc.exe",
            "protoc.exe",
            "makensis.exe",
            "clang-cl.exe",
        ] {
            assert!(is_build_tool(image), "{image}");
        }
    }

    /// Ambiguous hosts count only inside a build tool's tree (workload-coverage.md §5); prefix and suffix forms
    /// refuse installers and temporary images (BC-314).
    #[test]
    fn ambiguous_hosts_and_installers_are_not_build_tools() {
        for image in [
            "java.exe",
            "javaw.exe",
            "node.exe",
            "dotnet.exe",
            "python.exe",
            "pwsh.exe",
            "compile.exe",
            "Render.exe",
            "gcc-14-setup.exe",
            "x86_64-w64-mingw32-gcc.tmp",
            "ghc-9.8.2-installer.exe",
            "golang-update.exe",
            "explorer.exe",
            "makemkv.exe",
        ] {
            assert!(!is_build_tool(image), "{image}");
        }
    }

    /// BC-2830: the C# compiler server outlives the build that started it (`dotnet build` can leave
    /// `VBCSCompiler.exe` without a parent), so the tree rule never reached it and a .NET build was OTHER.
    #[test]
    fn a_detached_compiler_server_is_build() {
        let mut server = proc(30, "VBCSCompiler.exe", 6.0);
        server.parent = Some(key(29));
        let i = input(vec![
            server,
            proc(31, "dotnet.exe", 0.4),
            proc(4, "chrome.exe", 1.0),
        ]);
        let d = tag(&i);
        assert_eq!(d.workload, Workload::Build);
        assert_eq!(d.members, vec![key(30)], "dotnet.exe is not a build tool");
    }

    fn gpu_use(
        p: ProcessSample,
        util_compute: f64,
        util_3d: f64,
        util_video_codec: f64,
    ) -> ProcessSample {
        with_gpu(
            p,
            ProcessGpu {
                util_compute,
                util_3d,
                util_video_codec,
                ..ProcessGpu::default()
            },
        )
    }

    /// The reference machine has 32 logical processors: the CPU route's floor is 8 CPUs.
    #[test]
    fn a_cpu_render_needs_half_the_cpu_time_and_the_load_floor() {
        assert_eq!(render_cpu_floor(32), 8.0);
        assert_eq!(render_cpu_floor(4), RENDER_MIN_CPUS, "at least 2 CPUs");
        assert_eq!(render_cpu_floor(0), RENDER_MIN_CPUS, "unknown processors");
        let render = input(vec![
            proc(5, "blender.exe", 30.0),
            proc(6, "chrome.exe", 1.0),
        ]);
        let d = tag(&render);
        assert_eq!(d.workload, Workload::Render);
        assert!(
            matches!(d.rule, WorkloadRule::Render(u) if u.routes == RenderRoutes { cpu: true, gpu: false, encode: false })
        );
        assert_eq!(d.members, vec![key(5)]);
        // Modelling: most of a quiet PC's CPU time, on a few cores.
        let modelling = input(vec![
            proc(5, "blender.exe", 1.5),
            proc(6, "chrome.exe", 0.2),
        ]);
        assert_eq!(tag(&modelling).workload, Workload::Other);
        // A busy PC where the renderer holds less than half of the CPU time.
        let shared = input(vec![proc(5, "blender.exe", 9.0), proc(6, "game.exe", 10.0)]);
        assert_eq!(tag(&shared).workload, Workload::Other);
    }

    #[test]
    fn a_gpu_render_and_a_hardware_export_are_render() {
        let optix = input(vec![gpu_use(proc(5, "blender.exe", 1.0), 0.95, 0.05, 0.0)]);
        let d = tag(&optix);
        assert!(matches!(d.rule, WorkloadRule::Render(u) if u.routes.gpu && !u.routes.cpu));
        let nvenc = input(vec![gpu_use(
            proc(7, "HandBrake.Worker.exe", 1.0),
            0.0,
            0.1,
            0.6,
        )]);
        let d = tag(&nvenc);
        assert!(matches!(d.rule, WorkloadRule::Render(u) if u.routes.encode && !u.routes.gpu));
        // A 4K60 decode in an editor's preview is not an export.
        let preview = input(vec![gpu_use(proc(8, "Resolve.exe", 1.0), 0.1, 0.2, 0.08)]);
        assert_eq!(tag(&preview).workload, Workload::Other);
    }

    /// Two members on one engine add up; a member's use counts once even with several adapter entries.
    #[test]
    fn engine_use_adds_members_and_takes_each_members_busiest_adapter() {
        let mut worker = gpu_use(proc(9, "ffmpeg.exe", 0.5), 0.0, 0.0, 0.12);
        worker.parent = Some(key(8));
        let mut twice = gpu_use(proc(8, "HandBrake.exe", 0.1), 0.0, 0.0, 0.12);
        twice.gpu.push(ProcessGpu {
            adapter: 1,
            util_video_codec: 0.1,
            ..ProcessGpu::default()
        });
        let u = render_use(&[worker, twice], 32, |p| is_render_app(&p.image));
        assert!((u.codec - 0.24).abs() < 1e-9, "{u:?}");
        assert!(u.routes.encode);
        let garbage = gpu_use(
            proc(3, "blender.exe", f64::NAN),
            f64::NAN,
            f64::INFINITY,
            -1.0,
        );
        let u = render_use(&[garbage], 0, |p| is_render_app(&p.image));
        assert_eq!(
            (u.cpus, u.compute, u.three_d, u.codec),
            (0.0, 0.0, 0.0, 0.0)
        );
        assert!(!u.routes.any());
    }

    /// A raster render (Eevee) keeps the 3D engine busy for 30 s; a viewport that redraws on input does not.
    #[test]
    fn the_3d_route_needs_thirty_seconds() {
        let eevee = input(vec![gpu_use(proc(5, "blender.exe", 1.0), 0.0, 0.9, 0.0)]);
        let inv = Inventory::reference_machine();
        let cfg = ClassifierConfig::default();
        let mut tagger = WorkloadTagger::new();
        let seen: Vec<Workload> = (0..31)
            .map(|_| tagger.tag(&eevee, &inv, &cfg).workload)
            .collect();
        assert_eq!(seen[28], Workload::Other);
        assert_eq!(seen[29], Workload::Render, "the 30th second");
        assert_eq!(seen[30], Workload::Render);
        tagger.reset();
        assert_eq!(
            tagger.tag(&eevee, &inv, &cfg).workload,
            Workload::Other,
            "an IDLE second restarts it"
        );
    }

    /// The saves between the frames of an animation stay RENDER for up to 10 s while the renderer runs; another
    /// workload or the renderer's exit ends the grace.
    #[test]
    fn a_render_keeps_render_through_a_short_pause() {
        let busy = input(vec![
            proc(5, "blender.exe", 30.0),
            proc(6, "explorer.exe", 0.1),
        ]);
        let saving = input(vec![
            proc(5, "blender.exe", 0.8),
            proc(6, "explorer.exe", 0.1),
        ]);
        let gone = input(vec![proc(6, "explorer.exe", 0.1)]);
        let inv = Inventory::reference_machine();
        let cfg = ClassifierConfig::default();
        let mut tagger = WorkloadTagger::new();
        let mut run = |i: &SecondInput| tagger.tag(i, &inv, &cfg);
        run(&busy);
        let pause: Vec<WorkloadDecision> = (0..11).map(|_| run(&saving)).collect();
        assert!(
            pause[..10].iter().all(|d| d.workload == Workload::Render),
            "{pause:?}"
        );
        assert_eq!(pause[9].rule, WorkloadRule::RenderHeld { seconds: 10 });
        assert_eq!(pause[10].workload, Workload::Other, "after the grace");
        run(&busy);
        assert_eq!(run(&gone).workload, Workload::Other, "the renderer exited");
        run(&busy);
        let build = input(vec![proc(5, "blender.exe", 0.8), proc(7, "cl.exe", 20.0)]);
        assert_eq!(run(&build).workload, Workload::Build);
        assert_eq!(
            run(&saving).workload,
            Workload::Other,
            "BUILD in between ends the grace"
        );
    }

    /// DEC-172 (Q3): a rendering program's viewport is never GAME by presenting and never a PresentMon target;
    /// a `game` mapping still decides.
    #[test]
    fn a_rendering_program_is_never_a_game_by_presenting() {
        let mut i = input(vec![three_d(7, "blender.exe", 0.6)]);
        i.session.foreground = Some(key(7));
        i.frames = Some(frames(7, 60.0));
        let inv = Inventory::reference_machine();
        let auto = ClassifierConfig::default();
        let mut tagger = WorkloadTagger::new();
        for _ in 0..20 {
            assert_ne!(tagger.tag(&i, &inv, &auto).workload, Workload::Game);
        }
        assert_eq!(
            presentmon_target_or_why(&i, &inv, &auto).map_err(|e| (e.key(), e.to_string())),
            Err((
                "render-app",
                "the foreground blender.exe is a rendering program".to_owned()
            ))
        );
        let game = mapped(&[("blender", Workload::Game)], &[]);
        assert_eq!(presentmon_target(&i, &inv, &game), Some(key(7)));
        assert_eq!(
            WorkloadTagger::new().tag(&i, &inv, &game).workload,
            Workload::Game
        );
    }

    /// The rule order: BUILD before RENDER, RENDER before AI and MEDIA; a `render` mapping counts an unknown
    /// tool, a mapping elsewhere or `never` removes a seed.
    #[test]
    fn render_takes_its_place_in_the_rule_order_and_follows_the_map() {
        let inv = Inventory::reference_machine();
        let tag_with = |i: &SecondInput, cfg: &ClassifierConfig| {
            WorkloadTagger::new().tag(i, &inv, cfg).workload
        };
        let auto = ClassifierConfig::default();
        let gpu_render_and_build = input(vec![
            gpu_use(proc(5, "blender.exe", 0.5), 0.9, 0.0, 0.0),
            proc(6, "cl.exe", 20.0),
        ]);
        assert_eq!(tag_with(&gpu_render_and_build, &auto), Workload::Build);
        let ollama = with_gpu(
            proc(9, "ollama.exe", 0.2),
            ProcessGpu {
                local_bytes: 15 << 30,
                ..ProcessGpu::default()
            },
        );
        let render_and_ai = input(vec![ollama, proc(5, "blender.exe", 30.0)]);
        assert_eq!(tag_with(&render_and_ai, &auto), Workload::Render);
        let export_and_video = input(vec![
            gpu_use(proc(7, "ffmpeg.exe", 1.0), 0.0, 0.0, 0.5),
            gpu_use(proc(8, "msedge.exe", 0.3), 0.0, 0.04, 0.08),
        ]);
        assert_eq!(tag_with(&export_and_video, &auto), Workload::Render);
        let tool = input(vec![proc(2, "MyRenderer.exe", 30.0)]);
        assert_eq!(tag_with(&tool, &auto), Workload::Other);
        assert_eq!(
            tag_with(&tool, &mapped(&[("myrenderer", Workload::Render)], &[])),
            Workload::Render
        );
        let blender = input(vec![proc(5, "blender.exe", 30.0)]);
        assert_eq!(
            tag_with(&blender, &mapped(&[], &["blender.exe"])),
            Workload::Other
        );
        assert_eq!(
            tag_with(&blender, &mapped(&[("blender", Workload::Build)], &[])),
            Workload::Build
        );
    }

    /// DEC-172: `perfy run --workload render` labels its tree RENDER: an unknown tool counts for RENDER (with a route's
    /// load), never for BUILD.
    #[test]
    fn a_render_run_counts_its_tree_for_render() {
        let mut tool = proc(2, "mytool.exe", 30.0);
        tool.label = Some(Workload::Render);
        let mut child = proc(3, "cl.exe", 1.0);
        child.parent = Some(key(2));
        child.label = Some(Workload::Render);
        let d = tag(&input(vec![tool, child]));
        assert_eq!(d.workload, Workload::Render);
        assert_eq!(d.members, vec![key(2), key(3)]);
    }
    /// Every seed counts, through its tree as well; the list stays sorted for the binary search.
    #[test]
    fn the_render_seed_list_is_sorted_and_counts_children() {
        assert!(RENDER_EXACT.windows(2).all(|w| w[0] < w[1]));
        for stem in RENDER_EXACT {
            assert!(is_render_app(&format!("{stem}.exe")), "{stem}");
            assert!(
                !is_build_tool(&format!("{stem}.exe")),
                "{stem} is not a build tool"
            );
        }
        for image in [
            "Render.exe",
            "UnrealEditor.exe",
            "obs64.exe",
            "blender-setup.exe",
        ] {
            assert!(!is_render_app(image), "{image}");
        }
        let mut child = proc(6, "python.exe", 30.0);
        child.parent = Some(key(5));
        let i = input(vec![proc(5, "aerender.exe", 0.1), child]);
        let d = tag(&i);
        assert_eq!(d.workload, Workload::Render);
        assert_eq!(d.members, vec![key(5), key(6)]);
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
        assert_eq!(Workload::from_code(8), Some(Workload::Render));
        assert_eq!(Workload::from_code(9), None);
        let mut codes: Vec<u8> = Workload::all().iter().map(|w| w.code()).collect();
        codes.sort_unstable();
        assert_eq!(
            codes,
            (1..=8).collect::<Vec<u8>>(),
            "codes 1 to 8, each once"
        );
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
        // A streamer mapped VR counts like the listed VR streamers for the codec share.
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
