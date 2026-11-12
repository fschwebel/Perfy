# Workload coverage: build tools, renderers, encoders, AI runtimes and VR streaming

What the workload rules of [analytics.md](analytics.md) §4 recognise today, by ecosystem, and what they miss. Perfy
reads process image names and parent links only (no command lines, no window titles: AGENTS.md §8), so a tool is
recognised by its image name or by running inside the process tree of a recognised one.

Status: measured 2026-11-03 against `crates/perfy-analyze/src/workload.rs` at 57d4f216 (CLASSIFIER_VERSION 9). The
gaps are closed by DEC-172 ([decisions.md](../decisions.md)): the BUILD extension and the RENDER workload of
analytics.md §4, the RENDER items of [advisor.md](advisor.md) §6, and CLASSIFIER_VERSION 10. "Today" in the tables
below means before DEC-172.

## 1. Method

- "Today" is read in the code: `BUILD_EXACT` (`cl`, `link`, `lld-link`, `rustc`, `cargo`, `msbuild`, `ninja`,
  `cmake`), the `clang*` prefix, `Tree::in_tree` (a process counts when it or an ancestor in the same second's
  snapshot is a build tool), and the rule order VR, GAME, BUILD, AI, VM, MEDIA, OTHER. Image names are compared as
  lower-case stems without `.exe` (`signals::image_stem`).
- Coverage classes:
  - **direct**: the image itself is on a seed list;
  - **tree**: counted only while it runs under a recognised tool (for example `nmake` under `msbuild`); missed when
    started from a shell, an IDE or a daemon;
  - **detached**: the process outlives its parent or is started by a service or daemon, so no recognised ancestor
    exists in the snapshot; missed unless the image itself is listed;
  - **none**: never counted.
- Image names: **verified** with the source named in the table (vendor documentation, a vendor forum, or the tool's
  installed files); **unverified** where no public vendor source was read in this pass. Unverified names are proposed only
  where a wrong name is harmless (it matches nothing).
- Local checks (read-only, named commands and named install paths of a development install, 2026-11-03) confirmed
  the names marked verified. Under the .NET SDK a `dotnet build` runs in `dotnet.exe` (no `MSBuild.exe` image), and
  `VBCSCompiler.exe` keeps running with its parent gone (detached).

## 2. Today's rules per workload

| Workload | Recognised by | Known misses |
|---|---|---|
| VR | `OVRServer_x64` Video Codec share ≥ 5 % | other runtimes (SteamVR, Virtual Desktop, ALVR): map them `vr`; closed by #200 for streaming and #202 for wired headsets (§7) |
| GAME | Game Mode clause, a `game` mapping, or the presenting fallback (foreground, ≥ 30 fps or the low-fps variants, dGPU 3D ≥ 30 %, not a browser or player) | any 3D application that presents in the foreground, such as Blender's viewport or Unreal Editor, also passes the fallback after 10 s (read in the code: only browsers and players are excluded) |
| BUILD | ≥ 50 % of the listed processes' CPU time in the 8 exact stems, `clang*`, or their trees | §3 |
| AI | top VRAM or CPU consumer is `ollama*`, `llama-*`, `LM Studio*`, `lms`, `koboldcpp*`, or `python*` with dGPU Compute ≥ 20 % | §6 (#200) |
| VM | `vmmem`, `VmmemWSL` ≥ 50 % of CPU time | out of scope here |
| MEDIA | a browser or player keeps Video Codec ≥ 5 % with 3D < 20 % | encoders are not players: §4 |
| OTHER | anything else | every renderer and encoder of §4 |

## 3. Build tools

| Ecosystem | Images (stem) | Today | Name check |
|---|---|---|--- |
| Rust | `cargo`, `rustc` | direct | verified |
| Rust | `rustdoc`, `clippy-driver`, `cargo-clippy`, `rust-lld` | tree (under `cargo`/`rustc`) | verified |
| MSVC | `cl`, `link` | direct | verified |
| MSVC | `lib`, `cvtres`, `rc`, `mt`, `midl`, `ml`, `ml64` | tree | verified (`ml` unverified) |
| MSVC | `mspdbsrv` (PDB server shared by `cl` and `link`) | detached once its starting `cl` exits | verified |
| MSBuild | `msbuild` | direct | verified |
| MSBuild | `msbuildtaskhost` | tree | verified |
| .NET | `vbcscompiler` (Roslyn compiler server, where C# compiles) | detached (observed on a run) | verified (run) |
| .NET | `csc`, `vbc` | tree | verified (`vbc` unverified) |
| .NET | `dotnet build` (`dotnet.exe` root and MSBuild nodes) | none: `dotnet` also runs every .NET app | verified (run) |
| CMake, Ninja | `cmake`, `ninja` | direct | verified |
| make family | `make`, `mingw32-make`, `gmake`, `nmake`, `jom` | tree (`nmake` under MSBuild/CMake); none from a shell | unverified (`nmake` ships with MSVC) |
| Meson, Bazel, Buck2 | `meson`, `bazel`, `bazelisk`, `buck2` | none; Bazel's server is a detached `java.exe` | unverified |
| GCC / MinGW | `gcc`, `g++`, `c++`, `cc1`, `cc1plus`, `collect2`, `lto1`, `lto-wrapper`, `as`, triplet forms `*-gcc`, `*-g++` | tree (under `ninja`/`cmake`); none under `make` or a shell | unverified |
| LLVM | `clang*`, `lld-link` | direct | verified (`lld-link`) |
| LLVM | `lld`, `ld.lld`, `ld64.lld`, `wasm-ld` | tree | verified (`ld.lld`, `wasm-ld` in the Rust toolchain) |
| Linkers | `ld`, `ld.bfd`, `ld.gold`, `mold` | tree | unverified |
| Go | `go` (spawns `compile`, `link`, `asm`, `cgo` from `pkg\tool`) | none for `go`; `link` matches BUILD by name; `compile` none | unverified (pkg.go.dev documents `go tool compile` and `go tool link`, not the file names) |
| Java | `javac` | none | unverified |
| Java/Kotlin | Gradle, Maven, `kotlinc`: `.bat`/`.cmd` scripts that start `java.exe`; the Gradle and Kotlin daemons are long-lived `java.exe` processes | none; `java` is an ambiguous host (§5) | verified: Gradle daemon is `java.exe` with class `GradleDaemon`, Kotlin daemon is a separate JVM ([Kotlin docs](https://kotlinlang.org/docs/gradle-compilation-and-caches.html)) |
| CUDA | `nvcc`, `ptxas`, `nvlink` | tree (CUDA's MSBuild integration); none standalone | verified ([nvcc docs](https://docs.nvidia.com/cuda/cuda-compiler-driver-nvcc/index.html): `ptxas`, `nvlink`, host compiler `cl.exe`) |
| CUDA | `cicc`, `cudafe++`, `fatbinary` | tree | unverified |
| Shaders | `fxc`, `dxc` | tree | verified |
| Shaders | `glslc`, `glslangvalidator` | tree | unverified |
| Unreal Engine | `shadercompileworker` (started by the editor), `unrealbuildtool` | none (UBT counted only for the `cl` it starts) | verified ([Epic: UBT](https://dev.epicgames.com/documentation/unreal-engine/unreal-build-tool-in-unreal-engine), [Epic: shader compile](https://dev.epicgames.com/documentation/unreal-engine/debugging-the-shader-compile-process-in-unreal-engine)) |
| Unity | `il2cpp`, `bee_backend` | none (their `clang`/`cl` children count) | verified ([Unity IL2CPP](https://docs.unity.cn/Manual/scripting-backends-il2cpp.html), [Unity incremental pipeline](https://docs.unity3d.com/2022.3/Documentation/Manual/incremental-build-pipeline.html)) |
| Distributed | `buildconsole` (IncrediBuild), `xgconsole` | none; the compilers it runs locally still count by name | verified ([IncrediBuild BuildConsole](https://incredibuild.atlassian.net/wiki/x/AoCLT); `xgConsole` "still supported") |
| Caching | `sccache` (its server is detached and parents the compilers), `ccache`, `buildcache` | tree only for `ccache`; `sccache` server none | verified for the sccache server behaviour ([sccache README](https://docs.rs/crate/sccache/0.17.0/source/README.md)); names unverified |
| Caching | `distcc` | no native Windows build (MSYS2/Cygwin only) | - |
| Zig | `zig` | none | unverified |
| Swift | `swiftc`, `swift-frontend`, `swift-build` | none | unverified |
| Haskell | `ghc`, `ghc-<version>`, `cabal`, `stack` | none | unverified |
| OCaml | `ocamlopt`, `ocamlopt.opt`, `ocamlc`, `ocamlc.opt`, `dune` | none | unverified |
| Delphi | `dcc32`, `dcc64` | none (tree under MSBuild) | unverified |
| Qt | `moc`, `uic`, `rcc`, `qmake` | tree | unverified |
| Protobuf | `protoc` | tree (often under a `cargo` build script) | unverified |
| Packagers | `makensis`, `iscc` (Inno Setup), `wix`, `makeappx` | none | verified (`makeappx`); others unverified |
| Node/JS | `tsc`, webpack, Vite (in `node.exe`), `esbuild` | none; `node` is ambiguous | - |

Gap count (rows whose images are not direct today): 33 of 38 rows. By coverage class: 15 rows tree only (missed
when started from a shell or an IDE), 3 detached (`mspdbsrv`, `VBCSCompiler`, the sccache server), 15 none. The ones that cost the most
build time on a developer PC are the detached .NET compiler server (C# compile time is in `VBCSCompiler`), make-
and shell-driven GCC builds, Go, Unreal's shader compiles and Unity's IL2CPP.

## 4. Renderers and encoders

No rule recognises rendering or encoding today: a CPU render is OTHER, and an application that presents in the
foreground with dGPU 3D ≥ 30 % for 10 s becomes GAME (read in the code). The RENDER workload of
[analytics.md](analytics.md) §4 adds them (DEC-172).

| Application | Images (stem) | Kind | Name check |
|---|---|---|--- |
| Blender | `blender` (the same image renders in the window and with `-b` in the background); `blender-launcher` starts it | interactive and batch | verified ([Blender manual: command line rendering](https://docs.blender.org/manual/ru/2.90/advanced/command_line/render.html)) |
| Cinema 4D | `commandline` (Commandline renderer); `cinema 4d` (application) | batch; interactive | verified `Commandline.exe` ([Maxon help](https://help.maxon.net/c4d/2025/en-us/Content/html/52193.html)); application name unverified |
| 3ds Max | `3dsmaxcmd`; `3dsmax` | batch; interactive | verified `3dsmaxcmd.exe` ([Autodesk help](https://help.autodesk.com/cloudhelp/2016/ENU/3DSMax/files/GUID-B30BA517-B3C1-4D7C-AFB6-B220C2EDC529.htm)); `3dsmax` unverified |
| Maya | `Render.exe` (stem `render`, too generic to seed), `mayabatch`, `maya` | batch; interactive | verified `Render.exe` in Maya's `bin` ([Autodesk help](https://help.autodesk.com/cloudhelp/2023/ENU/Maya-Rendering/files/GUID-EB558BC0-5C2B-439C-9B00-F97BCB9688E4.htm)); `mayabatch`, `maya` unverified |
| Houdini | `husk` (USD renders), `hython`, `houdini`, `houdinifx`, `houdinicore` | batch; interactive | verified `husk` ([SideFX](https://sidefx.com/docs/houdini/ref/utils/husk.html)); others unverified |
| V-Ray Standalone | `vray` | batch | unverified (Chaos's options page not read) |
| Arnold | `kick` | batch | verified ([AWS Deadline Cloud Arnold example](https://docs.aws.amazon.com/deadline-cloud/latest/developerguide/examples-jb-arnold-render.md), [Arnold Answers](https://answers.arnoldrenderer.com/questions/1311/kick-ass-animation-sequences.html)) |
| Redshift | `redshiftcmdline`, `redshiftusdcmdline` | batch | verified ([Maxon Redshift help](https://help.maxon.net/r3d/cinema/en-us/Content/html/The+redshiftCmdLine+tool.html)) |
| Octane | `octane-cli`, `octane` | batch; interactive | verified ([OTOY docs](https://docs.otoy.com/StandaloneH_STA/StandaloneSTA/LaunchingOctanefromthe.htm)) |
| KeyShot | `keyshot_network_worker`; `keyshot` | batch; interactive | verified worker ([KeyShot manual](https://manual.keyshot.com/keyshot11/manual/getting-started/setup/headless-setup/headless-setup-windows/)); `keyshot` unverified |
| Unreal Engine | `UnrealEditor` (editing, Play in Editor, Movie Render Queue), `UnrealEditor-Cmd` (MRQ command line, also cooking and commandlets) | ambiguous | verified MRQ command line ([Epic](https://dev.epicgames.com/documentation/en-us/unreal-engine/using-command-line-rendering-with-move-render-queue-in-unreal-engine)) |
| DaVinci Resolve | `resolve` (edits and exports in one process) | interactive | verified (`Resolve.exe` in crash logs, [Blackmagic forum](https://forum.blackmagicdesign.com/viewtopic.php?p=762247)) |
| Premiere Pro | `adobe premiere pro` | interactive | verified (App Paths key name, [Adobe community](https://community.adobe.com/questions-729/how-do-you-find-app-installation-path-1368530)) |
| Adobe Media Encoder | `adobe media encoder` | batch | verified ([Adobe community](https://community.adobe.com/t5/adobe-media-encoder-discussions/adobe-encoder-no-abre-no-funciona/m-p/13642244)) |
| After Effects | `aerender`; `afterfx` | batch; interactive | verified `aerender` ([Adobe help](https://helpx.adobe.com/after-effects/using/automated-rendering-network-rendering.html)); `afterfx` unverified |
| HandBrake | `handbrake.worker` (the GUI's encoder process), `handbrakecli`, `handbrake` | batch | verified (`HandBrake.Worker.exe`; [HandBrake CLI docs](https://handbrake.fr/docs/en/1.8.0/cli/command-line-reference.html)) |
| FFmpeg | `ffmpeg` | batch | verified |
| x264, x265 | `x264`, `x265` | batch | unverified |
| SVT-AV1 | `svtav1encapp` | batch | verified ([SVT-AV1 man page](https://www.mankier.com/1/SvtAv1EncApp)) |
| Kdenlive, Shotcut | `melt`, `qmelt` (the MLT renderer they start) | batch | unverified |

Gap count: 20 applications, all none today (0 recognised). 17 have at least one verified image name; 3 (V-Ray
Standalone, x264/x265, MLT) have unverified names only.

## 5. What stays out, and why

- **Ambiguous hosts** (`java`, `node`, `python`, `dotnet`, `pwsh`, `cmd`, `bash`, `wsl`): they run builds and
  everything else, and only a command line would tell which. Perfy does not read command lines (AGENTS.md §8), so
  they count only inside a recognised tool's tree. Not covered as a result: Gradle, Maven and Kotlin builds, `dotnet
  build` outside `VBCSCompiler`, Bazel's server, JavaScript bundlers. The ways in are `perfy run -- <command>` (the
  tree is BUILD) and the `[analytics]` map.
- **Generic image names**: Maya's `Render.exe` (stem `render`) and Go's `compile.exe` would match unrelated
  programs; they are not seeded. Go's `link.exe` already matches BUILD by name.
- **Editors that do several jobs in one process**: Unreal Editor and `UnrealEditor-Cmd` (editing, playing, shader
  compiles in `ShaderCompileWorker`, cooking, Movie Render Queue). They are not seeded for RENDER; their shader
  workers are BUILD. A user who renders with them maps them `render`.
- **Real-time capture and streaming** (OBS): encoding while a game runs is part of the game session, not a render.
- **Window titles**: never read, so an export dialog or a render window cannot be told from editing; RENDER uses
  measured load instead (analytics.md §4, rule RENDER).

## 6. AI inference runtimes (#200)

The AI rule needs the top VRAM or CPU consumer to be a runtime; a GUI that starts an engine counts through the
engine's own image or, with the `[analytics]` map, through the GUI's tree. Names read 2026-11-10 from the sources
below; *inferred* names are listed only where a wrong name matches nothing.

| Application | Images | Matched by | Source |
|---|---|---|---|
| Ollama | `ollama app.exe` (tray), `ollama.exe` (server), `llama-server.exe` (current engine), `ollama_llama_server.exe` (older engine) | prefixes `ollama`, `llama-` | [ollama.iss](https://github.com/ollama/ollama/blob/main/app/ollama.iss), [llama_server.go](https://github.com/ollama/ollama/blob/main/llm/llama_server.go), [issue 4008](https://github.com/ollama/ollama/issues/4008) |
| llama.cpp | `llama-server.exe`, `llama-cli.exe` and the other `llama-*` tools | prefix `llama-` | [release workflow](https://github.com/ggml-org/llama.cpp/blob/master/.github/workflows/release.yml) |
| LM Studio | `LM Studio.exe`, `lms.exe` (CLI) | prefix `lm studio`, exact `lms` | [bug tracker issue 1860](https://github.com/lmstudio-ai/lmstudio-bug-tracker/issues/1860) |
| KoboldCpp | `koboldcpp.exe`, `koboldcpp-nocuda.exe`, `koboldcpp-oldpc.exe` | prefix `koboldcpp` | [release assets](https://github.com/LostRuins/koboldcpp/releases/latest) |
| Jan | `Jan-Desktop.exe` (GUI), a `llama-server` engine | the engine's prefix `llama-` | [tauri.conf.json](https://github.com/janhq/jan/blob/dev/src-tauri/tauri.conf.json) (GUI); engine *inferred* |
| Msty | `msty-local.exe` (local engine) | exact | *inferred* from [Msty troubleshooting](https://docs.msty.app/troubleshooting) and user reports |
| whisper.cpp | `whisper-cli.exe`, `whisper-server.exe` | exact | [CMakeLists.txt](https://github.com/ggml-org/whisper.cpp/blob/master/CMakeLists.txt) (target names) |
| stable-diffusion.cpp | `sd-cli.exe` | exact | [examples/cli/CMakeLists.txt](https://github.com/leejet/stable-diffusion.cpp/blob/master/examples/cli/CMakeLists.txt) |
| ComfyUI, Text Generation WebUI, Stable Diffusion WebUI, Forge | `python.exe` (ComfyUI Desktop's window is `ComfyUI.exe`) | `python*` with dGPU Compute ≥ 20 % | [ComfyUI Desktop FAQ](https://docs.comfy.org/installation/desktop/faq) |

Not matched by name: llamafile (the user names the file), GPT4All (`chat.exe`, too generic), AnythingLLM and Lemonade
(they start `llama-server`, matched above), Foundry Local (runs inside its host application). Their users map the
image `ai`.

## 7. VR runtimes (#200, #202)

Rule 1 has two ways in (DEC-196):

- **Streaming.** A runtime that encodes the headset's frames for a USB or Wi-Fi link keeps the graphics card's
  Video Codec engine at ≥ 5 % (`VR_CODEC_SHARE`): VR at once.
- **Composing (#202).** A runtime's compositor warps, distorts and composes every frame for a wired headset too: VR
  once the compositor's dGPU 3D or Compute share, the larger, is ≥ 1 % (`VR_COMPOSITOR_GPU`) for 5 consecutive
  seconds; the session survives 15 s below it (a loading screen, the dashboard, the headset lifted). One SteamVR
  log shows 0.37 ms of compositor GPU time per frame, about 3 % at 90 Hz *(one source)*; Meta's runtime measured
  0.000 % on every engine with no headset connected (2026-11-11, the development PC). Both thresholds are [P].
- A process the user maps `vr` counts on either test; `never` takes a listed runtime out. The runtimes' helper
  processes and every process with dGPU 3D ≥ 5 % are members of the session, never what starts one.

Research of 2026-11-11 (vendor documentation, logs and issue threads; no vendor publishes per-process GPU figures):

| Runtime and headsets | Encoding image | Compositor image | Helpers (members only) | Sources |
|---|---|---|---|---|
| SteamVR: Valve Index, the HTC Vive family, Bigscreen Beyond, PlayStation VR2 (PC adapter), Pimax and Varjo in SteamVR mode, Windows Mixed Reality headsets through the Oasis driver; Steam Link, ALVR, iVRy | `vrserver.exe` (the streaming drivers load into it) | `vrcompositor.exe` | `vrserver`, `vrmonitor`, `vrwebhelper`, `vrdashboard`, `vrstartup`, `steamtours` (SteamVR Home) | [ALVR troubleshooting](https://github.com/alvr-org/ALVR/wiki/Troubleshooting); [the compositor pipe](https://forums.developer.nvidia.com/t/closing-pipe-steamvr-namespace-because-it-was-broken-from-the-other-end-in-steamvr-logs/185543); [device sleep states](https://github.com/ValveSoftware/openvr/wiki/Device-sleep-states); [Oasis](https://www.uploadvr.com/oasis-steamvr-driver-revives-windows-mr-headsets-on-windows-11/) |
| Meta PC runtime: Rift CV1, Rift S, Quest Link, Air Link | `OVRServer_x64.exe` | `OVRServer_x64.exe` *(inferred: Meta documents "the runtime compositor")* | `OVRRedir`, `OculusDash`; `OVRServiceLauncher` keeps the runtime running with no headset | [Meta HUD](https://developers.meta.com/horizon/documentation/native/pc/dg-hud/); [VR focus](https://developers.meta.com/horizon/documentation/native/pc/dg-vr-focus/) |
| Pimax Play, native mode (Crystal, Dream Air, 8K/5K) | none | `pi_server.exe` *(inferred: it owns the direct-mode display and the distortion map)* | `Pimax Play.exe`, `PiServiceLauncher.exe` (not listed) | [CustomHeadsetOpenVR #13](https://github.com/sboys3/CustomHeadsetOpenVR/issues/13); [AMF #599](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/issues/599) |
| Varjo Base (Aero, XR-3, XR-4) | none | `VarjoCompositor.exe` | `VarjoHMDServer`, `VarjoProcessServer` | [Varjo support](https://support.varjo.com/hc/en-us/headset-does-not-render-the-image-when-i-start-application-as-an-administrator); [Analytics window](https://support.varjo.com/hc/en-us/analytics-window) |
| Virtual Desktop, its VDXR runtime included | `VirtualDesktop.Streamer.exe` | `VirtualDesktop.Streamer.exe` *(inferred)* | `VirtualDesktop.Service.exe` (not listed) | [UploadVR on VDXR](https://www.uploadvr.com/virtual-desktops-vdxr-runtime/) |
| PICO Connect | not matched: `capture_server.exe` probably encodes, but the name is too generic | not matched (unknown) | `PICO Connect.exe` | install listings *(inferred)* |

Not covered: Windows Mixed Reality's own runtime (removed in Windows 11 24H2; its headsets work through Oasis),
PICO Connect, VIVE Business Streaming's own OpenXR mode, a runtime that composes inside the game's process (none
found), and a PC without a discrete graphics card (rule 1 reads the dGPU).

Facts for a tester (each would move a threshold or an image name): `vrcompositor`'s share in a game at 90 and
120 Hz and the engine its reprojection uses (NVIDIA and AMD); its share with the headset in the dashboard, in
standby, with "headset not detected" and with the null driver; `OVRServer_x64`'s share with a wired Rift S worn and
not worn; whether `pi_server.exe` composes in Pimax's native mode and with its OpenXR runtime; `VarjoCompositor.exe`
in Varjo Base 4.x; PICO Connect's images.
