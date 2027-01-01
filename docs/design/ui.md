# UI (`perfy.exe`)

`perfy.exe` is a native egui/eframe application (glow backend) that runs as the reader account and gets all its data
from the collector over the UI pipe. This document specifies the pages, the `DataSource` abstraction, theming
(auto/dark/light), the `FormatProfile` and units, AccessKit-based testing, the screenshot procedure, the pinned eframe
features and the URL allow-list.

Status: v1 design, 2026-10-03; M5 implementation notes 2026-10-04 (§11); checked against the code 2026-12-31
(0.3.485)

Sources: approved plan §4.7; detailed plan §3.7; UI research track (`wf_79bd1fb9-077`); design review PA-1, PA-9,
PA-10, VR-06, VR-07 (`wf_e72bb429-52a`); security review DEP-4, DEP-5, ADV-03, ADV-10 (`wf_e7219b8e-765`).
Milestones: M5 (UI v1: Now, Measurements, Sensors & coverage, Settings, Compare skeleton, screenshots), M6b (Bottlenecks +
Explain, Sessions & events, Now limiter line), M7b (Advice page, Compare statistics). The page names of M5 are
those of that milestone: §3 gives the present ones.

## 1. Process model and constraints

- Runs as the reader (the user's account), never elevated. The same exe hosts the CLI clients `report`, `export`,
  `mark` and `run` (`mark` and `run` since M7b.3, `perfy::cli`; advisor.md §12.3). It has no `doctor` or `status`
  command: the window's About page (§3.8) shows the service's status, sources and health, and
  `perfy-collector doctor --data-dir <dir>` writes the offline machine and store report ([sensors.md](sensors.md)
  §16).
- `main()` calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` before creating the window. This also stops
  glow's EGL fallback (`ApiPreference::FallbackEgl`) from loading a planted `libEGL.dll` by name.
- Manifest (MSVC linker arguments, M0.4): asInvoker (linker default), longPathAware, UTF-8 code page, PerMonitorV2,
  `<consoleAllocationPolicy xmlns="http://schemas.microsoft.com/SMI/2024/WindowsSettings">detached</consoleAllocationPolicy>`
  (documented for Windows 11 24H2 and later; behaviour measured on 2026-10-04, DEC-98 item 3).
- Pipe client only. It never opens database files, so it works without elevation against the installed service or a
  console host (`--pipe`). Client rules ([ipc.md](ipc.md) §4): open with
  `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` and access `GENERIC_READ | FILE_WRITE_DATA`; before the first byte,
  check that the pipe owner is `NT SERVICE\Perfy` and that the server PID equals the `Perfy` service PID;
  `Hello{proto_version, build_id, client_kind}` must match exactly. Security context:
  [security-architecture.md](security-architecture.md) §2.
- No network access and no web content. Input comes only from the collector pipe; URLs open only from the compiled-in
  allow-list (§9).
- Exports and reports are written by the client in its own context; the collector never opens a client-supplied path.
- When `Status` reports `NoAgentInSession`, the UI offers to start `perfy-agent.exe` as the user.
- MSI upgrades: the window handles no session-end message of its own (winit's window procedure receives them).
  Restart Manager closes it, and ends it if it does not exit (`MSIRMSHUTDOWN` 1,
  [architecture.md](architecture.md) §7.6), so that a silent upgrade needs no reboot. A running window that an
  upgraded service refuses says which side is older and what to do ("This window is older than the Perfy service
  (...). Close and reopen Perfy.").
- Rendering never waits on the pipe: requests run on a worker thread and results reach the UI thread through a channel,
  which then requests a repaint: at once for a change of the connection or an answer to a request, after 100 ms
  (`LIVE_REPAINT_DELAY`) for live data alone, so that the frames and snapshots of one second are drawn in one pass
  (a repaint asked without a delay is two passes in egui 0.37). The UI thread takes them at every repaint request,
  with or without a pass (eframe's `App::logic`), so a minimized window keeps its model current and queues nothing.
  Each pass asks for the next one after 1 s (`REPAINT_PERIOD`), so that ages, staleness and the reconnect countdown
  move with the clock; a pass that drew live data asks for it after 1.25 s (`LIVE_GRACE`), so that the next second's
  batch is drawn by its own pass and the timer's pass comes only when a batch does not. The 5 s refresh of the
  status, diagnostics, inventory and process rows is asked in the round after the live frame nearest to its time
  (`session::REFRESH_WITH_FRAME`; alone when no frame came for 1 s past it), so that its snapshots are drawn with
  that frame: a visible window draws one pass per second of data.
  The channel holds a bounded amount of live data (`session::MAX_QUEUED_SAMPLES`): beyond it the live frames and the
  5 s snapshots are dropped and the frames counted as "live frames dropped" (BC-2944).
- Values kept between passes (P-F06, `ui::kept`): the CPU facts, the device names and the hardware-support
  assessment are computed from the catalogue, the inventory and the status and asked many times per pass; the
  model keeps them until one of those parts changes. Each part carries a revision that every mutable access renews
  (`kept::Tracked`), and an answer of the 5 s refresh equal to the one before leaves it. The widths of the
  live-value cells and the line height are kept until the font, the pixels per point or the number format change
  (`widgets::live`). Bottlenecks keeps what it builds from the answer it shows (P-F21, `timeline::Built`: the
  strips, the lanes with the score lanes, the visible period, the legend's workloads and the events' texts) under
  the revision of that answer in the Timeline cache (`TimelineCache::revised`, a new one at each answer taken), the
  revision of the score lanes' columns, `Model::device_names_key` (inventory and catalogue), "Details", "Shade by
  confidence", the strip size, the number format with the time zone, and the theme's colours; the answer itself is
  shared with the cache (`Arc`), not copied. Over an answer of 4 096 runs a pass takes 2.4 ms instead of 4.4 ms
  (Details on: 4.0 instead of 6.6 ms; 5 min strips: 2.2 instead of 5.2 ms; release build, `ui_pass_cost`
  `slow_bench_pass_cost_bottlenecks_4096_runs`, 2026-11-17); the rest was drawing the lanes' shapes, one per segment,
  hatch line,
  outline and mark at each pass. Since item 312 (BC-175) the lanes are drawn from their tessellation, kept under the
  same key and the plot's geometry (`lanes::KeptDrawing`: the plot's rect and clip rect, the range, the pixels per
  point, the tessellation options, the painter's opacity and the theme's text and weak text colours): a lane is one
  mesh, cut after each hatch, whose lines keep a clip rect of their own, and after each segment wider than 9 points
  that has a text, which is laid out at each pass and drawn only when it fits. The window gets the same primitives as
  from the shapes, vertex for vertex, on the page dimmed while the window is disconnected too (DEC-119, BC-3390: each
  shape is faded before it is tessellated, as egui fades a shape it is given, and the meshes are added unfaded). The
  plot's rect is a screen position, which a scroll or a resize changes at every pass: a tessellation is made only for
  a plot that stands where the pass before drew it, and a pass whose plot moved draws the shapes one by one, as
  before item 312 (BC-3389: a tessellation made at each such pass, and left at the next, cost more than the shapes).
  Over the same answer a pass takes 0.90 ms instead of 2.23 ms with 1 936 shapes instead of 10 326 (Details on: 1.58
  instead of 4.08 ms, 1 960 shapes instead of 19 011; 5 min strips with Details: 1.15 instead of 2.01 ms, 400 shapes
  instead of 9 481; release build, the median of 10 interleaved runs under other builds' load, 2026-12-20).
  Disconnected, it takes 1.33 ms with 1 930 shapes instead of 2.60 ms with 10 320 shapes drawn one by one (Details on:
  2.42 instead of 5.42 ms, 1 951 shapes instead of 19 002; 10 runs interleaved with the same build forced to draw the
  shapes one by one, 2026-12-21). While the plot moves (the window a point lower or higher at each pass), a pass as
  the window draws it takes 1.51 ms, the cost of the shapes drawn one by one (1.52 ms), where a tessellation made at
  each such pass took 1.85 ms (16 interleaved runs, 2026-12-21). The 852 hatches drawn (the answer's capped runs and
  gaps), each a mesh of its own and a cut in its lane's mesh, are 1 704 of the 1 936 shapes left. With Details on the
  kept tessellation holds 149 880 vertices and 561 864 indices (5.0 MiB). Tests: `timeline::built_tests`,
  `timeline::cache::tests::each_answer_taken_has_a_revision_of_its_own`, `lanes::drawn_tests`. Measurements' lanes
  item, which draws at most one rectangle per column and lane (item 298) and keeps no tessellation, reads the same
  cache the same way (item 317): it reads the answer again only when the cache holds another,
  and keeps its lanes (`history::context::Built`) under the revision of the answer read, `Model::device_names_key`
  and the theme's visuals, where each pass computed a fingerprint of the runs (55 µs over 4 096 runs). With the page
  at 6 h, so that the lanes draw the whole answer of 4 096 runs, the first pass of a second of Measurements takes
  1.29 ms instead of 1.33 through the test harness and 1.02 ms instead of 1.09 as the window draws it, with the same
  shapes (release build, `ui_pass_cost` `slow_bench_pass_cost_measurements_4096_runs`, median of 40 interleaved runs
  under other builds' load, 2026-12-20). Tests: `history::context::tests::the_lanes_are_built_once_per_answer` and
  `the_kept_lanes_follow_each_of_their_inputs`.
  Now's seven tiles
  (item 509, `now::KeptStrip`) are kept under the model's revisions (`Model::revisions`: catalogue, live rings,
  status, inventory, drive numbers, the tiles' records), the latest and first ticks, the connection's state, the
  followed drive, what the clock decides (`Model::clock_key`: each series' freshness, whether it is recently valid
  and whether its first sample is late, the connection's first seconds, the wait for the replayed ring, and the whole
  seconds of the age of each series' latest samples and of the connection, as `FormatProfile::duration` writes an
  age), the number format, the power settings and the revision of today's energy answer: they are built once per
  second of data and at each whole second of an age, not at each of the 60 to 240 passes a second that the pointer
  drives. Each phase of a sample group and the connection's own phase add one whole second of an age a second: a live
  session builds the tiles 2 to 5 times a second (2 with the gallery's one group on whole seconds). The Power tile's
  ring of estimates is computed again only at the ticks within reach of the samples dropped from the rings' start or
  added at their end (`power::KeptEstimates`): about 6 of 900 ticks for a second of data, none for a build without new
  data. Measured with `ui_pass_cost` (release, 176 series, 1280 x 900 points, median of 5 runs under other builds'
  load, 2026-12-20): a pass with nothing new to show 2.91 to 2.52 ms through the test harness (AccessKit on) and
  2.28 to 1.84 ms as the window draws it with no accessibility client; the first pass of a second of data, which builds
  the tiles again, does not change (3.55 and 3.63 ms; 2.85 and 2.89 ms). Tests: `ui_now_pass`,
  `power::tests::the_kept_estimates_compute_only_the_ticks_whose_inputs_changed`. Components reads the key values of
  its rows from the same kept strip (item 515), taken once per pass with the live model, where each row with live
  values (up to nine) built the six tiles at each pass; while Now is paused, Now and Components each build the strip
  of their own model in their first pass. Measured with `ui_pass_cost` (release, 176 series, 1280 x 900 points,
  median of 10 interleaved runs under other builds' load, 2026-12-20): a pass of Components with nothing new to show
  1.69 to 0.53 ms through the test harness and 1.58 to 0.45 ms as the window draws it, the first pass of a second of
  data 1.81 to 0.95 ms and 1.69 to 0.84 ms; Now's passes do not change. Tests:
  `ui::pages::components::values::tests`, which count the builds of the tiles (`now::tile_builds`): none in 20 passes
  without new data, one in the pass of a new second. In debug builds, so in every test, a kept value is computed
  again at each use and compared: a key that misses an input fails a test instead of showing the value of before
  (BC-2976). A test that counts the builds of a value leaves out those of that comparison (`kept::comparing`), which
  release builds do not make.

### 1.1 Single instance (2026-10-09)

At most one window per user and session (`perfy::ui::single`). The command-line clients (`report`, `export`, `mark`,
`run`, `--version`, `--help`) never take part: only `perfy` without arguments and `perfy ui` do.

- Before the window opens, the process creates the mutex `Local\Perfy.Ui.<user SID>` (the session namespace, one name
  per user, so another account started in the same session with `runas` has its own) and holds it until the window
  closes.
- If the name exists, it looks for the window of the holder: a top-level window of winit's class (`Window Class`;
  eframe 0.37 cannot set another, and a test pins the locked winit version) owned by another process of this session
  whose token user is this user and whose image path is this process's image path
  (`perfy_win::window::find_peer_windows`). No window title is read. It allows that process to set the foreground
  (`AllowSetForegroundWindow`), restores the window if it is minimized (`ShowWindowAsync(SW_RESTORE)`), calls
  `SetForegroundWindow` and exits 0 without opening a window. Windows grants the foreground because the user just
  started the new process; otherwise the taskbar button flashes. A window that is still hidden (being created) is
  left alone: its own process shows it.
- Squatting: any process of the session can create the name first. If no matching window appears within 2 s, the
  process takes the name if it has become free and opens its window anyway, with a line on standard error. Holding the
  name therefore costs a 2 s delay at most, never the window (threat model TM-85).
- Test seam (debug builds only): `perfy ui --test-instance perfy-test-<id>` uses `Local\perfy-test-<id>` and, in place
  of the eframe window, a hidden stand-in window of class `perfy-test-<id>`; `crates/perfy/tests/ui_single.rs` starts
  two processes, a squatter with a decoy window of the right class, and the command-line clients.
- Verified with the real window on 2026-10-09: a second debug `perfy ui` exited 0 after 100 ms and restored the
  minimized first window.

### 1.2 Window placement (WINDOW-PLACE, 2026-10-13; bug class BC-890)

Where the window opens is a pure function (`perfy::ui::window_place::place`) of the stored place, the monitors and the
monitor it starts on. The monitors come from `perfy_win::workarea::monitors` (bounds, work area without the taskbar,
effective DPI, the monitor under the pointer), in physical pixels of the virtual desktop (the manifest declares
PerMonitorV2).

- First start (nothing stored, or a stored place that fails the restore rule): on the monitor under the pointer (else
  the primary one), 80 % of its work area, at most 1280 x 800 points, never above the work area (the frame of 16 x 47
  points is counted), centred on it.
- Restore: the stored place is used when its title bar (less 16 points of resize border at each end) lies within the
  work area of one monitor and at least a third of the window is on that work area; the size, in points, is brought
  within 640 x 400 and the work area of that monitor at its own scale (a side that shrank is also moved in). Else the
  first-start rule applies. Absurd stored values (not finite, beyond 100 000, a size of zero or less) count as nothing
  stored. A stored "maximized" is kept either way: the window opens maximized on the monitor it starts on.
- Stored in `ui.toml` `[window]`: `left` and `top` (outer position, pixels), `width` and `height` (inner size in points
  at a text zoom of 1, so the same on any monitor scale) and `maximized`; the place is that of the last frame in which
  the window was neither maximized, minimized nor full screen. The former keys `x` and `y` (points of one monitor) are
  ignored.
- Applying: the window is created with the size and a logical position (`native_options_at`); eframe maps a logical
  position with the scale of the monitor the system first puts the window on, so `App` nudges the window to the exact
  pixel position and size during its first frames (`window_place::commands`, at most 6 frames, once the text zoom
  applies) and then maximizes it. When the monitors cannot be read the system places the window as before.
- Tests: the unit tests of `window_place` (small work area, removed monitor, maximized, mixed scales, absurd values,
  the commands), `prefs` (round trip, former keys), `perfy-win` `workarea` (this machine) and `ui_shell`
  `the_page_and_the_window_place_persist_per_user`, `the_window_size_is_sent_at_the_stored_text_size`.

### 1.3 Start failure and a lost graphics context (item 266, 2026-12-21; bug class BC-3395)

The Start menu starts `perfy.exe` without a console (§1, DEC-98). Until item 266 a window that could not start wrote
its error on standard error, which nobody read, and ended (S-F13 of the
[0.2.4 audit](review-notes/performance-stability-audit-0.2.4-2026-11-15.md)).

- `ui::run` runs eframe through `ui::start::run_window`, which catches a panic that unwinds out of eframe (eframe
  0.37 panics when the pixel-format search finds no format) and records how far the window got through the
  application creator (eframe calls it once the window, its OpenGL context and its painter have started). An error
  and a panic end the run the same way. The stage, the part that failed, where a panic happened and the session choose
  the box (`ui::start::notice`):

  | Stage and part | First line | Advice |
  |---|---|---|
  | The renderer, and egui_glow's painter refused an OpenGL older than 2.0 ("egui_glow requires opengl 2.0+", `ui::start::OPENGL_VERSION_ERROR`), on the PC's own screen | The Perfy window cannot open: it needs OpenGL 2 or newer, a graphics feature that normally comes with the graphics card's driver. Windows has only an older version here. | The driver (Settings, Windows Update, "Check for updates", then Advanced options, Optional updates, Driver updates; else the maker's website); restart the PC and open Perfy again from the Start menu; if the window still cannot open, the "OpenCL, OpenGL, and Vulkan Compatibility Pack" of the Microsoft Store |
  | The same refusal in a Remote Desktop session | The Perfy window cannot open in this Remote Desktop session: it needs OpenGL 2 or newer, a graphics feature that Windows does not provide in this session. | Open Perfy from the Start menu on the PC's own screen |
  | The same refusal in a Hyper-V virtual machine, in either session | The Perfy window cannot open: it needs OpenGL 2 or newer, a graphics feature that Hyper-V normally does not provide, and Hyper-V Manager has no setting for it. | The compatibility pack, then open Perfy again from the Start menu |
  | The renderer, and another graphics failure (glutin's display, pixel-format search, context or surface, another painter error, or eframe's panic of a failed pixel-format search) on the PC's own screen | The Perfy window could not open, because its graphics did not start. It needs OpenGL 2 or newer, a graphics feature that normally comes with the graphics card's driver. | The driver's steps and the restart, without the pack |
  | The same failure in a Remote Desktop session, which a driver that serves the session can cause | The Perfy window could not open, because its graphics did not start. It needs OpenGL 2 or newer, a graphics feature that Windows may not provide in a Remote Desktop session. | The PC's own screen first; if the window does not open there either, the driver's steps and the restart |
  | Any of these on the own screen of a VirtualBox or VMware virtual machine | As above, with "a graphics feature that VirtualBox (VMware) normally provides only with 3D acceleration on" | The Guest Additions (VMware Tools) in the virtual machine; its 3D setting, with the virtual machine shut down; start it and open Perfy again from the Start menu. For the other failure in a Remote Desktop session into it, these steps follow the PC's own screen |
  | The renderer, and another part failed: the window or its event loop (winit; on WGL, glutin-winit creates the window before OpenGL, and eframe reports its failure as `NoGlutinConfigs`, told apart by its winit source), or a panic that names no part | The Perfy window could not start. | Open Perfy again from the Start menu |
  | The application creator (it starts the data thread) | The Perfy window could not start. | Open Perfy again from the Start menu |
  | After it: the window ran, and the graphics failed (an OpenGL error such as a failed buffer swap, or a panic in eframe, egui_glow, glow or glutin) | The Perfy window stopped. | Open Perfy again from the Start menu; if the window stops again, install the latest driver (the maker's website, or the same Settings page) |
  | The window ran, and a panic happened in Perfy's own crates or in another crate (egui, egui_plot, the standard library) | The Perfy window stopped. | Open Perfy again from the Start menu; if the window stops again, report the problem on Perfy's issue page on GitHub, https://github.com/fschwebel/Perfy/issues (`ui::start::ISSUE_PAGE`, the page of the hardware-support form), with the technical detail (Ctrl+C copies the box's text) |
  | The window ran, and the window failed (a winit error, or a panic in winit or egui-winit) | The Perfy window stopped. | Open Perfy again from the Start menu |

  Remote Desktop (`perfy_win::session::is_remote_session`, `GetSystemMetrics(SM_REMOTESESSION)`, asked only once the
  window failed): without a policy that lets a Remote Desktop session use the graphics card, Windows can give it its
  OpenGL 1.1 alone, and eframe then fails with "OpenGL: egui_glow requires opengl 2.0+.", which no driver changes.
  Only that error proves the cause: a vendor driver or the policy that gives a Remote Desktop session the graphics
  card serves the session's OpenGL itself, so another graphics failure there keeps the driver advice.

  The graphics boxes (2026-12-29, DEC-262) have to get the user to a working OpenGL, as the window has no second
  renderer. Each says what is missing, then gives the steps, the most likely first, with the names that the user sees;
  steps are separated by commas, never by ">", which PowerShell would read as a redirection in a pasted text:
  - The driver: the names are those of Windows 11's Settings app (read from its strings in `MusUpdateHandlers1.dll`,
    build 26300) and of "Automatically get recommended and updated hardware drivers" (support.microsoft.com), which
    also asks for a restart.
  - The compatibility pack is Microsoft's OpenGL on Direct3D 12. Its Microsoft Store page (9NQPSL29BFFF, updated
    2026-09-02): it lets more apps "run on a Windows 10 or Windows 11 PC that doesn't have these hardware drivers
    installed by default" and supports "OpenGL version 3.3 and earlier". Windows 11's own `opengl32.dll` names the
    package. With a native OpenGL driver the pack is not used (devblogs.microsoft.com/directx, 2020-11-17), so only the
    box of the version error names it. Perfy's window on the pack has not been measured.
  - The virtual machine (`ui::start::Machine`) comes from the manufacturer and the product name of the SMBIOS table
    (`perfy_win::smbios::table`, `GetSystemFirmwareTable`: Windows' copy, open to every user), read only once the
    window failed; the serial number and the UUID in the same structure are not read. An unreadable table, a PC and
    any other virtual machine get the PC's steps.
  - VirtualBox: with the Guest Additions and 3D acceleration, "Windows guests also have OpenGL 4.1 support"
    (VirtualBox 7.2 user guide, "Guest Additions" and "Display Settings"; the settings that the Basic experience level
    leaves out are listed under Expert). VMware Workstation: with the latest VMware Tools and "Accelerate 3D
    graphics" (Workstation Pro 25H2, "Configure Display Settings for a Virtual Machine", techdocs.broadcom.com), the
    guest's driver supports the OpenGL 3.3, 4.1 and 4.3 compatibility profiles (17.0, "Prepare the Host System to Use
    3D Accelerated Graphics"). Both settings need the virtual machine shut down.
  - Hyper-V: a virtual machine without a GPU of its own shows the "Microsoft Hyper-V Video" adapter paired with
    Windows' software renderer ("GPU paravirtualization", learn.microsoft.com). RemoteFX 3D adapters are gone
    (KB4570006), and a GPU is assigned with PowerShell or Windows Admin Center on Windows Server ("Partition and
    assign GPUs to a virtual machine in Hyper-V"), so the box says that Hyper-V Manager has no setting. Its enhanced
    session uses the Remote Desktop Protocol (techcommunity.microsoft.com, Virtualization blog), as Windows Sandbox
    does ("Use and configure Windows Sandbox", learn.microsoft.com), so "the PC's own screen" would send that user
    nowhere: the machine is asked before the session.
  - While the service runs, the box gives the line that writes a report without the window
    (`ui::start::REPORT_COMMAND`): `& "C:\Program Files\Perfy\perfy.exe" report --out "$HOME\Perfy-report.txt"`, for
    Windows PowerShell. `perfy report` uses no OpenGL: run on 0.3.135 from a standard, not elevated,
    PowerShell on 2026-12-29, it wrote 28 kB in 4 to 17 s with no window and no graphics driver library loaded. The
    file is in the profile folder, as Documents can have moved to OneDrive; an existing file is refused, never
    overwritten.
  - Length: at most 10 lines as written before the technical detail. A message box shows about 54 characters a line:
    with a one-line detail and the blank lines, 16 to 25 lines and a box 386 to 524 pixels high at 100 % scaling
    (measured 2026-12-29 at 150 %).

  Where a panic happened (`ui::start::Origin`): `perfy.exe` installs a panic hook (`ui::start::record_panics`, called
  by `ui::start::run_window` before eframe's run, once per process) that records the source file and line of each panic on the panicking thread (`ui::start::PanicSite`), then
  calls the default hook (the line on standard error stays). winit catches a panic of a window message's handler and raises it again with
  `resume_unwind`, which calls no hook and carries no location, so the hook is the one place that sees it.
  `ui::start::origin` reads the crate from the file: a registry folder `<name>-<version>` for eframe, egui_glow,
  glow, glutin, glutin-winit and glutin_wgl_sys (the graphics) or winit and egui-winit (the window), `crates\perfy`
  or `crates\perfy-*` for Perfy's own crates, anything else (or no file) another crate. The record holds one place per
  thread and is read once. The technical detail of a panic reads `panic: <message> (at <file>:<line>)`
  (`ui::start::panic_text`, item 578), the file from its crate's folder (`ui::start::source_place`):
  `crates\perfy\src\ui\pages\mod.rs:57` for Perfy's crates, `egui-0.37.0\src\ui.rs:12` for a dependency's registry
  folder, `library\core\src\cell.rs:3` for the standard library, so that a report tells apart the many files named
  `mod.rs` or `lib.rs`. Every root that the build writes lies above these folders: the account's profile folder and
  Cargo's registry index in a debug build, the roots `%USERPROFILE%`, `%CARGO_HOME%`, `%RUSTUP_HOME%` or `%PERFY%`
  that a release build's `--remap-path-prefix` (`xtask/src/remap.rs`) leaves, so none is shown. A path without one of
  these folders shows its file name alone. The place is escaped and at most 72 bytes (`MAX_SITE_FILE`): the folders
  between the crate's and the last ones that fit become an ellipsis (`winit-0.30.13\…\event_loop\runner.rs`). The
  message is redacted and cut to 200 bytes before the place is added, so that the 300-byte cut of the detail never
  takes the place off. Without a record (no hook), the detail has no place.

  The box then says what Perfy's service does meanwhile, from the Service Control Manager's answer for the service
  `Perfy` (`ui::start::Service::query`, `SERVICE_QUERY_STATUS` only): with a process, "Perfy's service does not need
  the window: it will keep recording in the background.", followed in the graphics boxes by the report's line; without one
  (stopped, or not installed), that nothing is being recorded and how to start it, in the words of the window's
  connection notice; without an answer, nothing.
  It ends with the error as a technical detail: eframe's error in short words (`ui::start::reason`, labelled by
  `ui::start::label`; the text of a failed pixel-format search writes out the whole configuration template), each
  Rust source location cut to its crate's part as a panic's place is (winit writes the full path of its source
  file, under the build account's profile in a debug build: `winit-0.30.13\src\platform_impl\windows\window.rs:1234`
  is kept, a panic's place stays as it is), profile folders redacted, controls escaped, at most 300 bytes
  (`ui::start::MAX_DETAIL`). The Start-menu shortcut's name in the installer is tested against the texts.
- `perfy.exe` writes the error line on standard error first ("perfy: the window failed: ..."), then shows the box
  (`ui::start::report` and `ui::start::show`; `perfy_win::dialog::error_box`: OK button, error icon,
  `MB_SETFOREGROUND`, no owner window, not topmost, so a box that comes while the user works in another program does
  not cover it) and exits with code 1 once it is closed.
- Before the box, `ui::start::show` removes the process's raw-input registration of mice and keyboards
  (`perfy_win::dialog::stop_raw_input`, BC-3397). winit's event loop registers them when it is created, and eframe
  keeps that event loop on the thread after its run; the box's modal loop runs on that thread and would deliver
  each mouse report and key press to winit, which buffers every event, without a bound, while no handler runs
  (winit 0.30.13 `EventLoopRunner::send_event`, `reset_runner`).
- No box where nobody can see or close it: `perfy_win::dialog::interactive` asks for a session other than 0, a
  window station with visible display surfaces (`WSF_VISIBLE`) and the thread's desktop `Default`. Session 0 runs
  the services and what they start; its `WinSta0` (an interactive service, `psexec -s -i 0`) can carry the flag, but
  nobody views session 0. A window station that a program creates has no visible surfaces, and a desktop that a
  program creates on `WinSta0` is seen only if that program switches to it. A box in any of these places would
  keep the process waiting for ever. A locked session keeps `Default` as the thread's desktop, so its box is seen
  at sign-in. The line on standard error stays.
- The refusal of the OpenGL library override `GLUTIN_WGL_OPENGL_DLL` (before eframe starts) shows a box only when the
  process has no standard-error handle (`ui::start::override_refusal`, `ui::start::has_std_error`): a Start-menu
  start has none (no console, DEC-98, and no handles from the shell), so its box says that the window cannot open
  while the variable is set and how to remove it ("Edit environment variables for your account" in the Start menu,
  the variable under "User variables", Delete, OK; under "System variables", "Edit the system environment
  variables" with an administrator account), then, after either, to open Perfy again from the Start menu. The
  decision is `ui::check_environment(override_set, std_error)`, which `ui::run` calls with the variable's presence
  and `has_std_error`. A start from a terminal or a script has a handle and keeps standard error alone; `tests/cli.rs` runs the binary into the refusal with a
  pipe, which a box would keep waiting. A release build's `--pipe` refusal (a command line) shows no box.
- One renderer: eframe's glow backend. The `wgpu` feature is off (§8, DEC-262), so no second renderer is tried.
- Lost context: eframe reports none. eframe 0.37 creates its OpenGL context without robustness attributes (glutin's
  default `Robustness::NotRobust`; `context_attributes_to_try` in its glow integration sets none). "The default value
  for WGL_CONTEXT_RESET_NOTIFICATION_STRATEGY_ARB is WGL_NO_RESET_NOTIFICATION_ARB" (`WGL_ARB_create_context_robustness`
  version 3, 2010-07-22), and with that strategy "the implementation will never deliver notification of reset
  events" and "GetGraphicsResetStatusARB will always return NO_ERROR" (`ARB_robustness` version 18, 2014-06-25; both
  read on the Khronos registry 2026-12-21). egui_glow only logs the GL errors it checks, through the
  `log` crate, which `perfy.exe` routes nowhere. eframe reports only a failure of its own calls: a buffer swap that
  fails ends its run with an error, a make-current that fails (`change_gl_context`, called when the context changes
  surfaces) panics; either ends the run, and the box says that the window stopped. What the window shows after a
  reset without such a failure depends on the driver (not measured). eframe cannot create a new context within a
  run, so the window is not started again by itself. Open: detecting such a reset needs a robust context, which
  eframe's `NativeOptions` cannot ask for
  ([pending note](review-notes/performance-stability-pending-2026-11-17.md), item 266).
- Tests: `ui::start::tests`: the texts by stage, part, origin, session and service state, the advice after a stop
  for each part and origin, the origin of a panic's file, the hook's record (a panic in Perfy's code, another
  thread's panic) and its installation by `run_window`, the Remote Desktop box of egui_glow's version error against
  another graphics failure, the boxes of a virtual machine and the firmware's strings that name it, the report's line
  against the installer's layout and the CLI's parser, the length of the graphics boxes, the issue page, the
  override's refusal with and without standard error, its box and
  `check_environment`'s choice, the run with stand-ins for eframe's run
  (where it failed, and a closed window that asks nothing), every kind of eframe's error, the detail's source
  locations, profile folders and bound, the line and the box of `report`, the shortcut's name. `perfy-win`
  `dialog::tests`: the decision of `can_show`, a window station of the process's own, `error_box` on a hidden
  desktop (it returns without a box), the removal of the raw input; `session::tests`: the console session is not a
  Remote Desktop session. `tests/report.rs` `os_the_start_failure_boxs_line_writes_the_report_from_windows_powershell`
  runs the report's line in Windows PowerShell against a console host. No test shows a box that someone could see
  ([testing.md](../dev/testing.md) section 1).

## 2. DataSource

All pages read through one trait, so the same UI code runs against production and test data.

| Implementation | Used by | Backing |
|---|---|---|
| Pipe client | production; UI ↔ console-host integration tests | UI pipe of the installed service or of `perfy-collector --console --pipe <name>` |
| Replay | kittest behaviour tests; `xtask screenshots` | a `perfy-replay` trace held in memory (`TraceSource`, M5: §11): the scrubbed recorded trace of `tests/fixtures/traces`, with synthetic series added over it (`ui::fixture`), or a synthetic scenario |

- The trait (`source::DataSource`) has a method for each request the window sends ([ipc.md](ipc.md) §6): `Hello`
  (`connect`), `Status`, `Diagnostics`, `Catalog`, `Inventory`, `QuerySeries{ids ≤ 64, from, to, px ≤ 8192}` and its
  column means (`QuerySeriesMeans`, `QuerySeriesCoverage`, and the `...NotRead` forms), `Subscribe`, `Processes`,
  `Advice`, `AdviceStatus`, `Compare`, `Timeline` (and `TimelineNotRead`), `Explain`, `Health`, `Sessions`,
  `QueryRecords`, `HistorySpan`, and since v7 `Settings`, `SetRetention`, `SetRecording` (§3.9; the in-memory source
  answers them through the wire codec, `source::trace_settings`). The window sends no `Cancel`, `Annotate` or
  `Mark`: annotations and marks, like exports, come from the command line (`perfy::cli`).
- Server quotas the UI must respect: ≤ 4 connections per SID (8 per Windows session), `Hello` within 2 s, a
  disconnect after 10 min without a request or a subscription, ≤ 8 subscriptions per connection, and ≤ 2 costly store
  reads (`QuerySeries`, `Timeline`, `Explain`, `Sessions` and the like) of one SID running at a time: one more gets
  `Unavailable` ([ipc.md](ipc.md) §6.2).
- Large ranges are answered from the right storage tier with M4 envelopes (first/min/max/last per pixel column), so
  the UI never receives millions of points; egui_plot has no decimation of its own.
- Errors are typed (unavailable, denied, timeout, protocol mismatch) and shown on the page, never as a crash.
- Of several queued `Timeline`, `Explain`, `Sessions` or session-detail requests the session (`source::session`) sends
  only
  the newest of each kind and answers each one it does not send with `Superseded`, which is neither an answer nor an
  error and is never shown: its owner stops waiting and asks again while it still needs the answer. Measurements'
  lanes item and Bottlenecks both ask the Timeline, through one cache since item 297 (`pages/timeline/cache.rs`),
  which forgets a key replaced unsent so that the next page that needs it asks it again; before item 289 a page whose
  request the other page's replaced waited for it until the window restarted (D1, BC-2963). `Settings` and
  `HistorySpan` name no request: the newest answer answers every one queued.
- The window renders whatever it gets (AGENTS.md section 15, BC-760 to BC-765). Every time of an answer or a push is
  brought within +-2^60 µs of the epoch before a page sees it (`ui::sane`, at `App::poll`), so that the pages'
  arithmetic with seconds, days and ranges cannot overflow. A page that panics while it draws is caught at its
  boundary (`ui::guard`): a notice "<page> could not be drawn" with the panic's technical detail (labelled
  "Technical detail:", item 498) and "Try again now" takes its place. The detail is the message, redacted as the
  start-failure box's (source paths cut to their crate's part, user profile folders replaced, at most 200 bytes),
  followed by the place of the panic, `(at <file>:<line>)`, the file from its crate's folder as the window's panic
  hook recorded it on the drawing thread (`ui::start::last_panic_site`, `PanicSite::shown`; no folder of the build
  account), so that a report of the notice can be traced to its place (item 580, BC-3597). The other pages, the side
  bar and the top line keep working, and the page is drawn again after a back-off of 1 s doubling to 30 s. A hang or
  a runaway allocation cannot be caught, so loops and lists sized by data are bounded where they are built (plot
  values within 1e30, at most 400 value marks, at most 100 000 bins per run). Tests:
  `tests/ui_faults.rs` (docs/dev/testing.md section 18.1).

## 3. Pages

Navigation: a side bar with ten entries: Now, Measurements, Bottlenecks, Sessions & events, Compare, Components,
Advice, Know your PC (§3.10, since 104 LEARN), then after a separator Settings and About (§3.8, DEC-212: About took
Perfy's own technical information from Sensors & coverage and Settings, and Components took the hardware; Sensors &
coverage is no longer a page). The top bar shows "Perfy", the state of the connection ("Service running", "Console
host running", "Connecting" or the error's headline; the pipe and both builds in the hover text), the live limiter
line (§3.1) and, at its right end, the UTC offset of the times.

Page names (N25, 2026-10-15): pages are named by the question they answer, without subtitles. Measurements (formerly
History) answers "what were the values?"; Bottlenecks (formerly Timeline) answers "what limited the PC, and when?".
The two link to each other (§3.2, §3.3). Code names (`pages/history`, `pages/timeline`, `Page::History`,
`Page::Timeline`) and the ui.toml keys (`page = "history"`, `[history]`, `[timeline]`) are unchanged, so a stored page
or view key opens the right page.

Advice count (ADVICE-BADGE): the Advice entry reads "Advice (5)" with the number of items in state Alert or Advised, not declined (DEC-208)
(an early signal is information, DEC-203), which is the number of the Advice page's header, "5 to act on" (one
list, `pages::advice::acting`, for the page's list, its count, its chips and the side bar, so they always agree),
and nothing at 0, before the first result, for an error, while disconnected or reconnecting, and for an answer received over an earlier
connection (`pages::advice::badge`). The count is in the warning colour when at least one item is an Alert; the
accessible name says it too: "Advice, 5 items to act on, 1 alert". Above 99 it reads "(99+)". The entry's row and
the other entries do not move; the label stays narrower than "Sessions & events" at the narrowest window.

Narrow windows (BC-305): every page fits from the window's minimum width, 640 points. A part with a wide and a
narrow form measures the wide one and, when it does not fit, draws the narrow one from that width down
(`widgets::WideForm`): Now's GPU and storage tables drop their 15-minute columns and headroom bars, the CPU card
takes one value per row and its limit rows keep the share without the bar; Measurements' legend table under its chart
drops its minimum and mean columns, which move to the series name's hover text. Rows of buttons and options wrap.
These records (the narrow form, Now's columns, the width kept for Measurements' tables beside their charts) are
measured again after 2 s at the same width (BC-2900, `widgets::kept_measure`), while no pointer button is in use, no
popup is open and the pointer is outside the window or moving; a part that was wider for a moment gets its wide
form or columns back without a resize. A measure that repeats the one before it is kept twice as long, up to 64 s
(`widgets::keep_measure`): measuring again draws the part in the form that does not fit and discards the pass, and
the tables that changed form ask for two more passes, so a part that stays too wide is measured less and less
often, and one that fitted again starts over at 2 s. The image column of Now's process tables has a fixed width
(BC-600), so rows with other names do not change the tables' layout.
Now's CPU heat strip wraps to its card (PG-08, `heat_strip::now_layout`): a core group that does not fit beside the
previous ones starts a new row under them, and a group wider than the card wraps its cores, each core keeping its
logical processors in one column (24 cores in five groups take 430 points in one row, 96 cores in 12 CCDs 1 666).
The narrow group table names a one-group V-Cache part "All cores (V-Cache)", the L3 size in its hover text. Tests:
`ui_cpu_families` `now_fits_narrow_windows_with_every_cpu_in_*` (the fixtures at 640, 680, 900 and 1 280 points),
unit tests in `heat_strip` (ten topologies at every 50 points from 200 to 2 000).

Fixed shapes (BC-600, BC-766): a value that changes every second never moves a table, a tile or a card. Live values
are drawn in cells of a fixed width, right-aligned (`widgets::live::cell`, the width of the widest ordinary text of the
unit); while a value of a column is not current, the column's value cells keep room for its age (UIR-07, item 344,
`now::age_room`): the age at the widest of its range (", 59 s old", ", 59 min 59 s old", ", 23 h 59 min old"), so
that "68.9 %, 21 s old" is never cut and the column widens only when a value goes stale and when its age passes a
minute or an hour, not with each second; the range and limit cells keep the ordinary width (on Now's cards, the CPU
card, Components' Live values, whose cap of 16 characters grows by the same room, and About's collector rows). A
wider value column can make a GPU or storage table take its narrow form (BC-305); the CPU card keeps the room in its
wide form only, its compact form cutting a value with its age as before (full text on hover and in the node; item
369, so that the compact form fits the narrowest column). Nothing of a Now card runs past its column (item 369,
BC-305): the state, the last column of a card's table, keeps one line in a table with the 15-minute columns (a table
it makes too wide takes its narrow form) and wraps at the card's edge, at least 160 points wide, in a table without
them; the lines under a card's tables (the absence lines, the devices not connected, the board note) wrap at the
card's width, also where a child ran past it (egui widens a `Ui` to include such a child; review gallery scene
`now-drives`). A sentence that changes with the
data sits in a cell as wide as the longest sentence it can say
(`live::sentence`: the frame state, "n other processes"); the summary tiles' texts are never cut
(LC-09): the title and every line wrap to the rows they need, up to 4 (`live::block_growing`, `tile::MAX_LINE_ROWS`), the
lines long by nature (the CCD loads) reserve two rows so that a value gaining a digit changes a tile's height only
where its text no longer fits its rows, and no break falls inside "CCD 0 (V-Cache) 35.0 %"; sentences that change with
the state, not with a reading, wrap as before; the Measurements legend's At cursor, Min, Mean and Max columns take the width of their widest row and
heading. `tests/common/shape.rs` compares the rectangles of a page over two data sets. The system's handles and
threads are sized for seven digits (`live::HIGH_COUNTS`, LE-06: 170 000 handles were cut at four). Now's process
rows stand in two tables side by side only when two tables of their columns' widths (the widest image a table holds)
and a gap fit the card (LE-07), and a hashed image name still wider than its column is cut once, measured, keeping its
extension (LE-13), so the cell never adds a second ellipsis.

Shares (item 623, A-08, 2026-12-29; `perfy_analyze::shares`): the lists of what limited a time, of its states and
workloads and of its top programs are rounded by one rule on every page, in `perfy report` and in the command line's
texts. Before, Bottlenecks rounded each share alone and left out one that rounds to zero, Measurements used largest
remainders and wrote "0 %": one range read 60 + 32 + 9 = 101 % on one page, and a drive that limited 2 s of 411 had a
"0 %" row on the other only (BC-2302, BC-321, BC-135).

- Largest remainders: each share is rounded down, then the points that leaves go to the shares with the largest
  remainders. A list that covers its whole (the workloads of the visible period or of a strip) adds up to 100 %, and
  each figure is less than one point from its share.
- A share above zero that gets no point reads "under 1 %" and has its row like the others; it counts as 0 in the sum,
  so the other rows add up to 100 % without it (in a list of two, "100 %" beside "under 1 %" is 99.5 % or more and
  0.5 % or less).
  With many tiny shares, some of them take the points left ("1 %") and the others read "under 1 %"; the sum stays 100.
  Only a share of exactly zero is left out.
- A list of a part of its whole (the limiters of a session, a side of Compare, a workload on Advice, the top programs)
  is not brought to 100: the time not listed takes part in the rounding, so the listed shares never add up to more
  than 100, and add up to 100 when the list covers everything.
- States and limiters of the same time are rounded together (reviews of item 623), as two lists (`shares::split`: an
  opened session, a workload on Advice, in `perfy report` and in the collector's `query advice`), where Limited is the
  sum of its limiters, or as one (`shares::one_list`: the rows of a workload of the visible period, the hover text of a
  strip, the legend of Measurements' lanes item, whose "Other (n)" is the sum of the shares it stands for). The limiters
  are rounded first, with the figure they have where they stand without the states (a session's heading and the hover
  text of its row on Bottlenecks), so that a limiter reads the same on every page; the points they leave go to the
  other states by largest remainders. The states, or the one list, still add up to 100 % when they cover the time.
  Rounded each on its own, one session read "GPU 62 %" in the visible period and "GPU 63 %" on Sessions & events. A
  state's figure can then be two points from its share, and a slightly larger state can show one point less than a
  smaller limiter, or the reverse, when their shares are less than a point apart.
- Compare, Advice's "Time by state" and "Time by limiting part", the same lines of `perfy report` and of `query advice`
  keep one decimal and apply the rule in tenths ("under 0.1 %"), as two periods or sessions are compared there.
- Not under this rule: shares that overlap ("Rendered on: ..."), each rounded alone with the same "under 1 %"; a load,
  a confidence or a value against its limit, which are no part of a list; the sentences of an Advice item, which have
  their own form (`words::pct`, [advisor.md](advisor.md) §12.7: one decimal under 10 %, "over 99 %"); and the program
  shares of the Explain trace, which is the classifier's own text, the same in the window and in the command line, and
  of the collector's `query top`, a table of raw figures that gives the rest on its last line. Now and the hardware
  report list no such share.

Tests: `perfy_analyze::shares::tests`; `timeline::tests`
`the_shares_of_the_period_add_up_to_100_and_a_small_one_has_its_row`,
`the_breakdown_of_a_strip_names_a_share_under_1_percent`, `the_shares_of_a_session_follow_the_one_rounding_rule`,
`a_strip_and_the_period_give_a_limiter_its_figure_in_the_session`;
`ui_sessions` `an_opened_sessions_states_and_limiters_agree_in_both_themes`; `ui_advice`
`limited_is_the_sum_of_its_limiters_in_both_themes`;
`ui_timeline` `the_shares_of_the_visible_period_add_up_to_100_in_both_themes`; `ui_history_lanes`
`both_pages_give_the_same_shares_in_both_themes`; `ui_compare`, `ui_advice` and `report` (their share tests);
`perfy_analyze::compare::tests::the_text_gives_the_limiter_shares_by_the_one_rounding_rule`.

Keys: Ctrl+1 to Ctrl+9 select the pages by a digit fixed per page (`Page::digit`), not by side-bar position, so that
a page added or removed moves no other page's key: Now 1, Measurements 2, Bottlenecks 3, Sessions & events 4,
Compare 5, Components 6, Advice 7, About 8 (the key of Sensors & coverage, which About replaced, DEC-212), Know your
PC 9. Ctrl+, opens Settings, F5 refreshes, and
Ctrl+Plus, Ctrl+Minus and Ctrl+0 change the text size (§3.9). The digits are matched by their position on the
keyboard (egui's physical key), so they work on non-QWERTY layouts whose top row types symbols without Shift; Ctrl+Alt
(AltGr) and the keypad's navigation keys do not count. Ctrl+, is matched by the typed character (BC-335).

### 3.1 Now (M5; limiter line M6b)

- Header (DEC-177 (1), #151): the title row (the page's icon and "Now" at the title size, the Pause button at its
  right end), then the status: the age "As of 13:59:59, 1 s ago" in the weak colour (the node `As of` and the hover
  text keep the whole text with the date and the offset, UIR-07), the limiter's fields and the session's (field
  names weak). On a page of 1 400 points or more it is one line; below, the session is a second line. The choice
  follows the page width, never the text, so that the tiles under it do not move when a value grows (BC-766,
  `ui_tiles`). The hardware-support notice is one row: dot, text, then "Show hardware support" and "Dismiss" at its
  right; the text wraps in the room left of the buttons. Test: `ui_now`
  `the_status_is_one_line_on_a_wide_page_and_two_below`.
- The live limiter line, in the top bar and on Now (DEC-128): labelled fields "Workload: <name>   Limited by: <resource>
  <High|Medium|Low> confidence"; a limiting drive reads "Disk D: (HDD)" (letter and medium, the model in the hover
  text), one of two drives of one model "Disk <model> #2 (NVMe)", an adapter without an alias "Network adapter 2" (its
  place among the catalogue's adapters; BC-3041); idle "No workload   Not limited (idle)", unconstrained "Not limited",
  capped "Capped by vsync (<n> fps)". The hover text of "Limited by" says: "The component that set the pace of this
  second. See Bottlenecks for its history." The line's hover text gives the classifier's codes ("Dominant resource: Disk
  (DISK)") and the device's name ("Device: D: <model> (HDD)", the model of a drive the inventory does not list), never
  the entity key, which holds a drive's serial number (item 302, BC-2999).
- Limiter and share codes name their device wherever they are shown (lanes, verdicts, Sessions & events, Compare,
  Advice, the legend of Measurements' lanes item; `glossary::share_name_with`): a GPU by its inventory name, a drive by
  its letters, model and medium (letters only when the inventory lists one disk of that model: a code names a model,
  which the classifier writes once for two drives of one model, and the inventory, without serial numbers, cannot say
  which holds which letters; BC-3041). A network code of the Timeline and Sessions & events (lanes, verdicts, the legend
  of Measurements' lanes item) carries the first 8 hex digits of the adapter's GUID (`NET {65616a6e...}`, the only shape
  read so): it names the adapter by its alias, found by those digits ("Network Wi-Fi"), else by its place among the
  catalogue's adapters, "Network adapter 2", as Measurements, the lanes and Components number it (BC-3041; it read
  "Network"), else "Network", never the digits (item 302, BC-2999), and its code in a hover text is "NET" alone
  (DEC-218, `glossary::shown_code`: a network code whose instance starts with a brace never shows it; a lane's hover
  text read "Network Wi-Fi (NET {65616a6e...}): ..."). A network code of Compare and Advice carries the adapter's kind,
  Wi-Fi or wired (`NET Wi-Fi`), no digits, and keeps it: "Network Wi-Fi", "Network wired". A GPU or adapter the
  inventory does not name reads as its resource ("GPU", "Network"), the code in the hover text, and two network lanes
  that would read the same are numbered by the adapters' places among the catalogue's adapters, the numbers
  Measurements, the score lanes and the Explain rows give them ("Network adapter 2", "Network adapter 3"; their order in
  the list without a catalogue). `perfy report` never names an adapter by its alias, the user's free text (CR-R10-F01):
  an Advice limiter keeps its kind ("Network Wi-Fi").
- Workloads read by their plain names everywhere the user sees them (DEC-129): Gaming, Compiling, Local AI, VR, Virtual
  machine, Media, General use, Rendering (`glossary::workload`); the codes stay in hover texts and Explain.
- Where several sources measure one quantity, Now shows the preferred source's value with no note and the others in the
  hover text. Sources are compared (DEC-127) only for temperatures, VRAM and voltages, never utilisation, over 60-second
  means; the tolerances are 3 °C for temperatures, 5 % and at least 64 MiB for VRAM in use, and 3 % for voltages (no
  voltage has two sources yet); a gap that lasts the whole window is reported on Components, in the row of the component
  it belongs to ("Sources that differ" under What Perfy reads: both sources, both values, §3.6), never on Now.
- A value flagged IMPLAUSIBLE (DEC-125) reads "implausible reading" (item 433; it was "<value>, implausible" in a row, which a value cell sized for the number cut off, and a dash with no reason on a tile), weak, in the same words in a tile's headline, a card row's value cell and the Components live values table, with "Implausible reading: 163.9 % as read, outside the plausible range -5 % to 105 %" ("no value as read" for a flagged sample without one) in its hover text; the value cell is as wide as the words (`cards::implausible_room`, added to the cell's room like an age). Its 15-minute range is not shown beside it: Min and Max read dashes while the latest reading is implausible, with the same line and "The range counts valid readings only" in the hover text, since the valid readings before it would read as the range it lies in (it read "0.0 % - 100.0 %" beside 163.9 %). It is in no statistic, sparkline or gauge (BC-560). The service clamps overlapping process sums of one GPU engine to 100 % (item 433), so that case reads 100 %, not implausible.
- The programs that hold GPU memory (item 434, `gpu.proc.first.*` and `gpu.proc.second.*` on a GPU's rows) are named by
  program: "Largest GPU memory user: ollama.exe", "Second GPU memory user: chrome.exe", the image name that the window
  looks up by process ID as the signed-in user (`Local::image_names`, `gpu_users::names_of` over
  `perfy_win::nt::process_image_name`: `NtQuerySystemInformation` class 88, no handle opened, each path cut to its file
  name at once; item 508, where a snapshot of every process and thread was read before) for at most 8 of the IDs the
  series hold, when they change and at most every 10 s, never faster than every 2 s (`gpu_users`). The System process
  (ID 4, no image file) is named "System" without a lookup, and an ID that is not a multiple of 4 is not looked up,
  since Windows would answer it with the process whose ID differs in the two low bits (BC-3340). "process 2328" when the
  name cannot be read (the program ended, an ID that names no process, an unsupported Windows build; the hover text
  gives the ID and the reason). The names stay in the window: the hardware report keeps per-program series out
  (`cli::hwreadings`). A row of names or IDs has no 15-minute cells, not dashes. When the programs listed hold less than
  half of the GPU's VRAM in use and leave at least 1 GiB unexplained, one note follows them: "The programs listed hold
  185 MiB of the 23.5 GiB in use; the rest belongs to other or shared programs, or to WSL or a virtual machine using the
  GPU." (`cards::gpu_users_note`, accessible name "<GPU>: GPU memory users note"). It does not name a remainder:
  per-process dedicated usage counts memory that processes share once for each of them (BC-3243), so the rest cannot be
  computed from it.
- The Processes card (the last of Now) ends with "Open Task Manager" (NOW-TASK-MANAGER, #157): Windows Task
  Manager, which lists every process, from System32 of the Windows folder the system names, as the window's
  user (its manifest asks for `asInvoker`) and with nothing inherited (`Local::open_task_manager`,
  `helper::start_program`); a start that fails is said under the button.
- Card columns (DEC-177 (3), #151; replacing the rows of equal height of NOW-CARD-HEIGHT, BC-880): the cards (CPU,
  GPU, Memory, Frame timing, Disks, Network) are drawn by `widgets::card_columns` in one or two columns of equal
  width (the count by the page width alone, DEC-178 and DEC-179: one column below 1 260 points, two from there
  at any width; a card too wide for its column takes its narrow form and is clipped at the column's edge, BC-2912, never
  given fewer columns); card `i` goes to
  column `i % n`, by its place in that order and never by the heights, so that no card moves to another column when
  a value changes its height; each column stacks its cards, each as high as its content, with the item spacing
  between them, so that no gap opens beside a short card. Under the columns, at the page's width, follow "AI
  inference" (while the live workload is AI), "Board, fans and cooler" and "Processes". Each frame is a node
  `Card: <title>`. The GPU and storage
  tables give the 15-minute minimum and maximum as one range column in the weak colour, "67.0 % - 75.0 %", headed
  by its span ("15 min", or "since 08:05:12" while the rings hold less, LD-03) with "The lowest and highest values
  of the last 15 minutes" in the heading's hover text; each value keeps its node (`<caption>: Min (15 min)`,
  `<caption>: Max (15 min)`) in a cell of its own width, so that neither moves when the other's text changes
  (BC-766). The CPU card keeps its own "Max" column. Tests: `ui_cards`, `ui_now`
  `the_15_minute_range_is_one_column_headed_by_its_span`, `now_sections_follow_the_priority_order`.
- A source switched off (DEC-166, `ui::off`, BC-2750): one notice per safety stop under the Hardware support line,
  with the attention dot: "Board sensors are off: Perfy turned PawnIO off as a precaution, because Windows'
  drivers and services changed while PawnIO was starting. CCD, DIMM and board temperatures, voltages and fans are
  not read until you turn it back on." (what is lost follows the series the catalogue holds; "Ryzen Master SDK
  readings are off: ..." for the SDK; "...; Perfy has not yet saved this decision. ... are not read for now." while
  the broker cannot write its mark, `StopNotRecorded`, DEC-173, §3.8; item 496), "How to turn it back on"
  ("Details" for a stop not recorded, which nothing can turn back on yet; review of #120 I-1) (Components with the
  rows of the components read through the source open, at What Perfy reads of its home component, §3.6) and "Dismiss", stored as `off.<source>.<reason code>` in
  `ui.toml` `[support] dismissed` and forgotten once the source is no longer off for that reason, so a later stop
  shows again (the recorded stop after one not recorded shows again too: its reason differs). A source turned off in
  the configuration has no notice. The cards' rows of a source that is off or faulty, without a recent value, are
  left to the card's one line (PA-02 generalised, `cards::left_to_line`; only where the card has a line for that
  source): "Board temperatures, voltages and fans: not read while PawnIO is off" in weak text, no fan table, no
  "Unidentified inputs" heading and no board note; a source in a passing state keeps its rows. When a source comes
  back to Ok after a safety stop, a weak line "PawnIO is back: Perfy reads it again." stands on Now and on About's
  Sources card for 5 minutes (`Model::recently_back`).
- Power (estimated) tile, the seventh and last tile of the summary strip, after Network (POWER-TILE, DEC-144,
  [sensors.md](sensors.md) §17; it replaces the card that stood under the tiles). Set, the headline is the estimated
  wall power in the window's number style ("481 W"), the mean of the last 5 s of the ring (DEC-145,
  `power::recent_mean`; the CPU power swings from second to second); detail lines give the split over the same 5 s
  ("CPU 120 W", "Graphics 280 W", "Rest of PC 60 W", then "PSU loss 27 W", the supply's loss, so that the lines sum to the headline: LC-11; several cards read "2 cards 280 W"; an integrated GPU is never
  counted) and today's energy ("Today 3.21 kWh, about 0.99 EUR" with a price set, "Today 3 Wh, less than 0.01 EUR"
  for a cost that rounds to nothing, LE-19, as in Sessions & events; "Today: loading" until the store
  has answered, "Today: not available" on an error, "Today: no estimate" when the day's columns give none; the figure
  ends with "(approximate: ...)" when the answer is approximate), over the 5-minute chart of the estimate (the tile's
  background). While the window waits for current data after a connection (`Model::waiting_for_data`) the headline and
  each part read a dash and the tile keeps its lines, the session line reads a dash for a value not yet sent and the
  Advice count of the new connection's answer shows (LC-15). The
  ring takes each tick's CPU power by the live value's rule (PPT while it is held, 2.5 periods, else the package
  power; N6 F4), so the ring and the headline agree. The hover text starts "Wall power, estimated: the mean of the
  last 5 s.", then the DC split with the allowance by load ("idle" at 40 W, "light load" between, "under load" at
  60 W; DEC-145), this second's estimate ("This second: 489 W at the wall; DC load ...") and the efficiency used
  ("Efficiency 95.7 % at 46 % of 1 000 W (80 PLUS Titanium)", with a note when the load of at least
  two thirds of the 15-minute ring was below the curve's lowest point or above the rated power: "; for most of the
  last 15 min the load was below the curve's lowest point, ..."; N6 F8, `power::ring_bound`, so the note does not
  come and go every second around the lowest point). A missing or implausible
  input reads "No estimate" with why in one short line under it (item 620, A-03; `power::short_reason`, about 20
  characters, one row of the tile from a window 840 points wide at 100 % and 130 % text size, wrapped but never cut
  at the minimum width): "Needs the Perfy agent" for the board power of an AMD or NVIDIA card (or of a card whose
  vendor its key does not give) while no Perfy agent serves the session (Now's no-agent banner above the tiles says
  so, and offers Start Perfy agent when the agent can be started from this window: it is installed, the window is
  not elevated, and the session is the console's), "GPU power not read" or "CPU power not read" when nothing reads
  the input (a card of another vendor, which the agent does not read, also without an agent), "No GPU power reading" or "No CPU power reading" for an input with no value now,
  "GPU power implausible" or "CPU power implausible". The hover text holds the full reason (`power::missing_reason`:
  the CPU power, or the board power of the named card and what it needs). With no power supply set (DEC-199, item
  220), the estimate assumes one: a 750 W 80 PLUS Gold supply on a desktop, a laptop power adapter with the laptop
  rest-of-PC allowance on a laptop (a lid or a battery in the inventory); beside an estimate the tile shows the
  headline and the one line "Choose your power supply in Settings" (as short as before), and its hover text names the
  assumption ("Assumed power supply: 750 W 80 PLUS Gold."), the split and a processor left out; without an estimate
  the tile keeps "No estimate" and the short line, and the hint goes to the hover text after the full reason
  (choosing a supply gives no estimate while the input is missing); Measurements' power chart names the assumed supply with a link "Choose your power supply in Settings". A dash while disconnected (DEC-119). The tile has no card to scroll to: its
  click opens Settings while no power supply is set, Measurements otherwise (accessible names "Open Settings, Power
  supply" and "Open Measurements, Estimated wall power (whole PC)", the chart's title, BC-2965), scrolled to its
  estimated wall power chart, which the click adds after the charts when the page has none and room (DEC-214,
  `App::open_power_chart`). Today's energy is derived in the window from the column means
  (`DataSource::query_series_means`) of the CPU and graphics card power
  over the local day so far (120 s columns, asked again when the columns or the inputs change, and only with a power
  supply set). The strip keeps its shape rules: seven tiles of equal width in one row from 1 400 points of content
  (DEC-177 (2); 1 000 before), below it two rows of four and three; the tiles of a row have one height and no
  headline is cut. Code: `ui::power`,
  `pages::now::power_tile`; tests: `ui_power`, `ui_tiles`.
- KPI tiles with a 5-minute chart as their background (live data through `Subscribe`; DEC-250; DEC-177 (2): the
  title in the medium weight and the weak colour, the number in the semibold weight from the look's title size, 26
  points, down to 22, 19, 16 and 14 where it does not fit): CPU (load, the load of each core group, the highest
  effective clock, Tctl); GPU (load, hotspot temperature with its 15-minute maximum, board power, VRAM in use); Memory
  (in use, commit, installed); Frames
  (rate, 99th percentile frame time); Storage (the followed drive and the sums over all drives); Network; Power (above).
  Fans and coolant are on the cards, not on a tile. A tile's usage bar (4 points; Memory, GPU VRAM) spans the tile's
  inner width (the frame's width minus
  its padding), at every tile width including the wrapped layout, and keeps that width and height while values change
  (TILE-SPARK-WIDTH). A value of a tile that is not current (an input with no sample for more than 2.5 periods, or
  estimated) is drawn in the tile's weak grey with the age of its oldest stale input, as on the cards (UIR-07, item
  343, `now::aged`): the headline ("68.9 %, 21 s old", a smaller step where it does not fit) and each line, the
  hotspot's age before its maximum ("Hotspot 80.9 °C, 21 s old (max 81.8 °C)"). A maximum over several inputs (the
  highest effective clock on the tile and the CPU card, the CCD table's Busiest CPU) is weak for an estimated input
  only when it is that input's reading, since the number shown is a measurement otherwise; a stale input still ages
  it, since it may hide a higher reading. The CPU card's hover text of the clock names the core it is read from and
  the estimated cores (item 346, `now::cards::aged_max`). A sum over devices (all drives'
  rates, the network's) counts the devices that read now and leaves out one that stopped (its card says so); with
  none reading it shows the last sum with its age. Frames' p99 is a dash while the game presents no frame (BC-302).
  Tests: `ui_tiles`.
  The chart (TILE-AREA, UIR-25; decided 2026-10-15, its place and line DEC-177 (2)): one filled area
  through every sample of the last 5 minutes at its own time (x is the sample's place in the window, y its place in
  the range; no mean or maximum over a span of time is computed, so a drawn value never changes and only moves to the
  left as time passes). It is drawn in pixel columns (item 509, `tile::chart_columns`, BC-3341): each pixel whose
  centre lies in the chart, from the pixel of a run's first sample to that of its last, is filled up to the highest
  point of the line over that pixel, so that every sample's extreme and every one-sample peak is drawn at its height
  at every scale and wherever it falls in its pixel (drawn by segments, a pixel showed the line at its centre: a peak
  between two centres was drawn up to half its height too low); a sample in a pixel the chart's edge cuts before its
  centre counts for the next pixel inside. The area lies over the whole tile inside its stroke, behind the title,
  value, secondary lines and bar, so that the tile's height is the scale (a ratio's 100 % is the top of the tile;
  DEC-250, which replaced the band of 36 points under the texts of DEC-177 (2); test
  `every_text_of_a_tile_lies_on_its_chart`). No line runs along the top of the
  fill: behind the texts it crossed them where the values jump; the fill alone keeps every text at 4.5:1
  (`the_chart_keeps_every_text_readable`). It covers exactly the last 5
  minutes (`tile::CHART_SPAN_US`, TILE-SPAN; decided 2026-10-15), 300 one-second samples across the tile's width,
  the newest at the right edge, and nothing older is drawn or counted in the scale; the live ring stays 15 minutes for
  the cards' minimum and maximum, Measurements' live tail and the tile's statistics. A gap of more than 2.5 times the
  usual spacing between samples (the median) breaks the area. A sample without a usable value (none, or an implausible
  one) is not kept in the ring, so it breaks the area only when the hole it leaves is that long: a single one does not
  (`widgets::tile` `a_gap_breaks_the_area`). It has no
  mid-scale line, no "15 min" or "now" label, no hover text, and no scale label other than the top of the tiles
  without a known maximum (TILE-TOP, below). The fill is the text
  colour at 25 % opacity (the warning and error colours at 22 % where a limit applies, from 80 % and 95 % of it, half
  as opaque while the values are not current). The texts of a tile use the strong text colour and a brighter weak grey
  (176 dark, 70 light) so that, where the area is at its highest, body, weak and strong text keep 4.5:1 (WCAG),
  measured on the composited colours in both themes (test `the_chart_keeps_every_text_readable`). For screen readers
  the chart is the node `Summary: <title>: chart`, "last 5 minutes, scale 0 to 20 kbit/s", and the statistics
  ("15 min: min x, max y, mean z, last at HH:mm:ss") stay the node `Summary: <title>: 15 min` and a line of the tile's
  hover text. Tests: `ui_tile_chart`, `widgets::tile`.
- The 15-minute statistics name the span the window holds (LD-03, BC-2301): a window just opened holds the minutes
  the service replayed (about 10 on a machine with many sample groups) and what came since, so until its rings cover
  15 minutes (`Model::ring_start`) the statistics read "Since 08:05:12: min ...", the sentences "since 08:05:12"
  (lifetime counters, drive health, the Power tile's efficiency note, the relabel line) and the column headings
  the whole minutes covered ("Max" over "10 min", "Mean, 10 min"); accessible names keep "15 min".
  The scale moves only in steps (TILE-SCALE, UIR-12, UIR-25), so that the area already drawn keeps its height while
  time passes: it never follows the minimum and maximum of the window. Ratios are 0-100 %, a limit (memory used
  against installed) 0 to the limit. Other non-negative quantities (rates, power, frame rate, counts, bytes) run from
  0 to the smallest 1, 2, 5 x 10^n step of the unit the tile writes (19 kbit/s gives 20 kbit/s, 4.3 Mbit/s 5 Mbit/s,
  410 W 500 W, 60.1 fps 100 fps) at or above the window's maximum; with no value above 0 the top is one unit. The top
  is at least one unit of the last decimal its scale is written with (`format::least_top`, item 314, BC-2957): an idle
  drive at 4 KiB/s scales to 0.1 MB/s, "0 to 0.1 MB/s"; before, it scaled to 0.005 MB/s and read "0 to 0.0 MB/s". The
  top is a function of the maximum alone: it grows at once on a new peak and shrinks only when the whole window is
  below the lower step. Temperatures are not zero-based: from the minimum floored to a multiple of 10 °C to the maximum
  ceiled to one, at least 10 °C apart. A series with a negative value gets the symmetric stepped range. Measurements'
  charts have labelled axes and keep their own bounds (UIR-15, UIR-16). Tests: `widgets::tile`
  (`a_stepped_top_is_one_unit_of_its_scales_last_decimal_or_more`, `every_stepped_top_is_written_exactly`),
  `ui_tile_top` (`an_idle_drive_scales_its_tile_to_the_last_decimal_of_its_unit_in_both_themes`).
  The tiles without a known maximum have a top of their own (TILE-TOP, DEC-251, item 479; `pages::now::tops`), so
  that a tile's full height means something one can read:
  - Frames: the highest refresh rate the display that shows the game advertises (its EDID facts
    `display.<n>.refresh_rates` and `display.<n>.vrr`, read as the GAME advice reads them, `n` being the per-second
    `session.display.index`, display 0 without a valid index), at least 120 Hz, so that a 60 Hz display reads at half
    height; 120 Hz without any display fact. Frames faster than the top are drawn at the top.
  - Storage (while it charts an SSD's rate, DEC-182), Network and Power: the highest 1-minute mean since the
    component last changed, and at least the stepped top of the last 5 minutes, so that the live chart never clips.
    The service answers it from its minute rollups (`QueryRecords`, [ipc.md](ipc.md) §6.3, protocol 9; a minute counts
    from 30 s of samples, so one second of a burst never sets a record; at most the last 366 days). The component is
    known by its newest inventory change event: for Storage the drives (`disk.count`, `disk.<i>.{model,class,bus}`,
    not their volume letters), for Network the adapters (`net.count`, `net.<i>.{entity,kind,physical,description,
    speed_max}`, not the name the user gives an interface), for Power the processor and the graphics cards
    (`cpu.{name,vendor,family,model,stepping}`, `gpu.count`, `gpu.<i>.{device,kind,vram}`, not a driver or the
    microcode). The series summed minute by minute: Storage, the followed drive's read and write rates; Network, the
    received rate of every adapter read on this connection; Power, the CPU power the estimate reads (with every other
    processor's package power) and each graphics card's board power, the record then turned into wall power by the
    estimate with the rest-of-PC allowance at load.
  - The window asks the records while Now is shown: at the first frame of a connection, every 5 minutes, and 30 s
    after the series of a tile or the inventory changed; a time-out is not asked again and does not make the service
    busy. The answer is kept with the query it answers, and a tile takes it only for its own series. Without one (a
    service of protocol 2 to 8, a request refused or timed out, a tile whose series changed since) the tile keeps the
    stepped top.
  - The top is written discreetly in the tile's corner after the word "max" (decision 488, option A: "max 120 Hz",
    "max 280 MB/s", "max 20 kbit/s", "max 520 W"; node `Summary: <title>: top`): top right, at 11 points, a step
    below the look's 12.5-point caption, in the grey of the least contrast that keeps 4.5:1 over the fill at its
    densest and over the tile (172 dark, 86 light: 4.52:1 at the densest fill, 7.3:1 over the tile; the tile's weak
    text is 176 and 70), so that it does not read as the tile's value (`the_chart_keeps_every_text_readable`,
    `the_corner_has_the_least_contrast_that_stays_readable`); on the title's first line while the title's longest
    word fits beside the room of the widest top ("max 888.8 Mbit/s", kept whatever the text, so that a top that
    changes never moves the title, the tile or the row, BC-766), else on a line of its own under the title. It never
    lies on the title, the number or a line, at any width and in both themes.
  - The tile's hover text (after the statistics) says what the top is: for Frames "Chart scale: 0 to 120 Hz, the
    highest refresh rate the display that shows the game advertises, at least 120 Hz"; for Storage, Network and
    Power, while the record is the top, "Chart scale: 0 to 280 MB/s, the highest 1-minute average since the drives
    last changed" (the network adapters; the processor or graphics card), and otherwise (no record yet, or one below
    the last 5 minutes) "Chart scale: 0 to 100 MB/s, a round number above the last 5 minutes". The chart's
    description gives the scale once, in the chart's unit, with the same words in brackets ("last 5 minutes, scale 0
    to 120 fps (the highest refresh rate ...)"; item 623, A-14). The Power tile shows no top while it has no estimate
    (item 623, A-13). Tests: `pages::now::tops`, `ui_tile_top`, `ui_tiles`
    (`every_text_of_a_tile_lies_on_its_chart`), `ui_now` (`the_summary_tiles_keep_their_shape_as_values_change`).
- Frames tile without frames (M5.313): "No capture", the reason ("No game in the foreground" while PresentMon runs:
  a game in the background is not captured; "Frame timing is not installed" while PresentMon reports `NotPresent`,
  T4-UI; otherwise the source's state) and, when the 15-minute ring holds one,
  "Last capture ended HH:mm:ss". The tile's frame-rate chart of the last 5 minutes stays drawn (286): switching to Perfy
  ends the game's capture, and that is when its graph is looked at.
- Frame timing card without a capture since the connection (BC-480, LA-03): one weak line, "Frame rate and frame
  times: no capture running: a capture starts when a game is in the foreground", without the frame rows.
- A series or source without a reading says why (BC-481, LA-01): with its source not Ok, "no reading ·
  <source>: <reason>"; with its source Ok, "no sample yet" only in the first 10 s of the connection
  (`tone::FIRST_READING_US`, weak), then "no reading for <time> from <source>" (warning). The Network tile's dash
  carries the same reason under "Reason" (LA-17). A series of a slow source (NVMe health every 30 s, drive fill
  every 60 s, SMART every 10 min; `perfy_model::metrics::SLOW_SOURCES`) waits for its own period (LD-02, BC-2300):
  "no reading yet: SATA health (SMART) reads every 10 min" (weak) until the window's data holds no reading of it
  over 2.5 periods (`Model::first_sample_late`, also for `Model::not_collected`); one sample of it goes stale after
  2.5 periods as well. The wait ends as soon as another series of the same source and device has a sample, since a
  provider writes all of a device's series at each reading (BC-3078): a series an earlier build described and the
  service no longer writes (the `disk.wear` of a SATA hard disk, LV-01) has no row from the window's first seconds.
- A device the service read once and collects nothing for now (LC-01, BC-2000; the catalogue is append-only: a USB
  stick or memory card removed since, a virtual disk no longer attached, an adapter or GPU taken out) is not a fault
  (`Model::not_collected`: no sample since the connection, past its first 10 s, while its source is Ok and delivers
  other series, or is not listed by the status). Its rows are not drawn, on the cards, the board's inputs and fans
  and the CPU card's other values.
- A drive, network adapter or GPU without any current reading while its source keeps reading the other devices of
  its card (`cards::gone`; decided 2026-10-15 on LC-01) is not drawn as a block: the card's gone devices share
  one weak line after its other devices, "Not connected: USB DISK 2.0, SanDisk Ultra USB 3.0, Generic Flash Disk" (row
  139, decided 2026-11-04; each device was its own line, "no activity data" or "not connected (no
  reading for 6 min 14 s)"), each name once and two drives of one model as "<model> ×2". The hover text gives
  each device's detail ("no reading since the window connected", "no reading for 6 min 14 s"), what they may be and
  that their values come back by themselves; with its next reading a device's block is drawn again. A device whose latest sample has no value or failed, or whose source stopped as a whole, keeps its
  rows and their state. A series with a single sample so far has no measured period and is judged by its source's
  (one second, or the slow source's period; `Model::judged_period`, BC-2901): a USB drive whose read latency was
  read once before the unplug collapses like the others.
- The CPU card's CCD table (LC-14): the Load's 15-minute maximum is headed "Max" over "15 min", the busiest logical
  processor "Busiest" over "CPU" (named "Busiest CPU": it read "Max CPU" beside "Max"; "Busiest thread" stays the
  software thread of the package block); two-line headings keep the card's width. The effective clock pair reads in
  MHz as soon as one clock is below 1 GHz ("200 / 1 160 MHz", "70 / 230 MHz"), in GHz otherwise.
- The standby cache lifetime at the PDH counter's ceiling, 14 400 s, reads "4 h 00 min or more", the ceiling in
  its hover text (LA-20).
- Sources are named by their display names in user text (LA-16): a row's state ("stale: no sample for 10 s ·
  Memory counters") and hover ("fresh; source AIO cooler Ok"), and a series label that two sources share
  ("Tctl, Ryzen Master SDK" and "Tctl, Board sensors (PawnIO)", also in Measurements). The names are one table,
  `perfy_model::source_names`, which Explain's missing-source lines, written by the service, read too (item 546).
- The entity blocks of the GPU and Storage cards share their name and value column widths (LA-21): each block's
  heading row reserves the card's widest name and value of the previous frame, so the values line up. The range column's
  heading stays short, what it holds in its hover text (LUI-52).
- Storage tile (M5.314, TILE-CHART): the active time of the followed drive, named on the next line ("Active time ·
  <model> (<medium>)", accessible name "Drive"), then "All drives: read …, write …", the sums over every drive. The
  followed drive is the one with the highest mean active time over the 15-minute ring (ties: the busiest now), kept
  until another drive's mean is more than 25 % higher or the drive has no current value (TILE-DRIVE,
  `Model::followed_disk`, reset by
  a new connection), so the chart is one drive's history and does not change drive with the busiest of the moment; the GPU tile follows
  its primary GPU the same way (`primary_gpu`). The drive letter is not in the catalogue or the inventory yet.
- Storage tile and disk card for SSDs (NVME-TILE, DEC-182): Windows counts a drive as active while one request is
  outstanding, so an NVMe drive reads 100 % far below its throughput. For a drive the inventory lists as NVMe or SATA
  SSD (`disk.N.class` `nvme` or `ssd`, joined on the model), the tile's value is the drive's read plus write rate in
  MB/s, named "Read and write · <drive>", with a line "Latency 0.47 ms": the read and write latencies weighted by
  their operations (PDH's `Avg. Disk sec/Transfer`), a dash without any transfer; its chart is the rate, without a
  limit or a level colour, as the Network tile. When at least one current drive is an SSD, the followed drive is the
  one with the highest mean read plus write rate (every drive compared so in a mix with hard disks; an inventory
  that changes the basis chooses again without the 25 % margin, `Model::follows_disk_by_rate`). A hard disk keeps
  active time, and so does a drive of unknown class (no inventory yet, `unknown` or another code), as before. On the
  disk card an SSD's active time row reads "Requests outstanding" (name "<drive>: Requests outstanding"); a hard
  disk's stays "Active time". Absurd rates and latencies (not finite, negative) are left out of the sums.
- Core-group labels by CPU family (CPU-SUPPORT track D, [cpu-support.md](cpu-support.md) §5.2-§5.4): the window names
  `cpu/pkgP/ccdC` by the inventory facts `cpu.vendor`, `cpu.pkgP.ccdC.kind` and `.l3_bytes` (`cpu_view::CpuFacts`,
  read in `Topology::{label, core_name, position}`), at every place that named a CCD: the Now CPU table (heading
  "CCD", or "Group" without CCDs), per-core table, heat-strip hovers, summary tile ("CCD load", "Group load"),
  Measurements legend, strip row labels and hover, Components and the inventory rows. Labels: "CCD 0"; "P-cores",
  "E-cores 1" to "E-cores 4", cores "P-core 3" and "E-core 12", hover "CPU 20 (E-core 12, cluster 2)" and "CPU 5
  (P-core 2, thread 1)"; one group is "All cores" (one table row, no group column or strip label, no second Measurements
  line). "SMT" is AMD's word; Intel and other vendors read "thread" (Hyper-Threading in the inventory row only). V-Cache
  mark: on AMD a group with at least 64 MiB of L3 ("CCD 0 (V-Cache)", "All cores (V-Cache, 96 MiB L3)"); without
  `cpu.vendor` the former relative rule (one CCD with the strictly largest L3). Without any fact every label reads as
  on a CPU with CCDs (old snapshots). A `ccd` kind on an Intel part, or a kind the window does not know, reads "Core
  group N". Intel cells: the package block shows "Package temperature" against TjMax (when there is no Tctl), a
  group's Temp is its hottest core, its cores power is a dash, and Other values spell `cpu.throttle` in words
  ("PL1, current limit"). On Intel (CP2-11), Now names no AMD-only source as missing: no Ryzen Master SDK line
  ("Tctl, PPT, TDC, EDC, the HTC limit and voltages", `source_names::rmsdk_reads`; on AMD, without Tctl while PawnIO
  gives it, by Components' rule `Support::tctl_elsewhere`, item 623) and no PawnIO DIMM temperatures line, which
  Perfy reads through AMD chipsets only so far (H2-16; Components keeps both reasons); the CPU card's PawnIO line reads "Package and core
  temperatures, throttle reasons and power limits"; the power estimate without a CPU power reading says it needs
  "the CPU's energy meter" (with "or the Ryzen Master SDK" elsewhere). A parked group's tag reads "cores parked"
  where the groups are not CCDs and "CCD parked" with CCDs or without facts (Bottlenecks, Sessions & events).
  Tests: `ui_cpu_families` (seven fixtures of §8.1, V-Cache variants, absent and absurd facts), unit tests in
  `cpu_view`, `ui_timeline` `a_parked_group_is_worded_by_the_cpu_in_both_themes`, `ui_power`
  `a_missing_cpu_power_names_the_sdk_on_amd_only_in_both_themes`.
- Several processors (TWO-SOCKET, DEC-190, [cpu-support.md](cpu-support.md) §1.1): the CPU card's headline Load,
  named "CPU: Load", is the whole machine's (the mean of every logical processor: each processor's Load weighted by
  its logical processors; a processor without a finite value is left out, the headline is drawn weak and its hover
  names the processor); under it one line per processor, "Processor 1" and "Processor 2" (named "Processor 1:
  Load"), then the highest effective clock of every core ("CPU: Max effective clock"). Each processor has its PPT,
  TDC, EDC, Tctl and package-temperature rows, labelled "PPT (P1)", "Package temperature (P2)"; the core voltage is
  the first processor's, marked "(P1)". The scheduler table has one column per processor and "System" for the
  machine's counters. Groups and cores carry the processor's mark everywhere a group or core is named: "All cores
  (P1)", "CCD 0 (P2)", "Core 24 (P2)" (cores keep the collector's machine-wide numbers), entity labels "CPU All cores
  (P2)", "CPU core 24 (P2)", a package "Processor 2"; the heat-strip hover names the processor once, "CPU 50 (P2
  core 26, thread 0)"; group colours follow the machine's group order (`Topology::colour_number`). The per-core table
  has no group column when each processor has one group of all cores. The CPU tile's value is the machine's load,
  its chart the same mean over the ring, its line "Processor load" ("Processor 1 100 %, Processor 2 0 %") when
  each processor has one group. Measurements draws each processor's Load line in the neutral colour, the second
  dotted, and no group line for one group per processor. Components and the inventory rows add "Cores" and "Logical
  processors" for the machine and name each processor's facts, "Cores, processor 2". The window learns the
  processors from the series keys too, so it needs no inventory to tell them. The Power (estimated) tile, Measurements'
  power chart and Sessions' energy add every processor's CPU power and take the machine's load for the allowance
  (#185, [sensors.md](sensors.md) §17); a processor without a value is left out of the estimate, named in a tile line
  "Left out" ("The CPU power of processor 2 has no value; the estimate leaves it out", also in the hover), in
  Measurements ("Left out for 5 min of it: the CPU power of processor 2 has no value") and in the session's energy
  line ("; left out for 5 min: ..."). Measurements' whole history (the navigator) draws the machine's Load (#186).
  One processor: nothing changes.
  Tests: `ui_two_sockets`, unit tests in `cpu_view` (`two_processors_mark_every_group_and_core`,
  `the_keys_alone_tell_two_processors_and_one_stays_unmarked`).
- Memory tile (M5.316): "64.0 GiB installed, 2.4 GiB reserved" from the inventory's `memory.N.size`, the usable
  total being `mem.total` (else used plus available); its hover text lists the modules ("2 × 32.0 GiB") and says
  the reserved part is held by the firmware and the hardware, the integrated GPU's memory included.
- GPU tile (BC-330): the inventory's discrete GPU (then the most dedicated VRAM, vendor sensors, the busiest over
  15 minutes), named when there are several; its values and the CPU tile's Tctl come from the source the card
  shows.

### 3.2 Measurements (M5)

- Range presets from 15 min to all, plus custom; synced stacked charts (linked axes and cursor); min/max bands when
  data is aggregated; drag and wheel zoom. On a narrow page the range row (`widgets::range_bar`, shared with
  Bottlenecks) wraps between its groups with no separator at the start of a row: a separator stands only where the
  item after it fits on the same row, else the row ends there (`widgets::separate`, item 295, BC-2994; before, "|
  Follow live" started a row). Bottlenecks' toolbar and legend rows and Now's status lines follow the same rule.
  Tests, each a sweep of window widths every 10 points in both themes that fails with a separator before every
  group: `ui_history_chart` `no_separator_starts_a_row_of_the_range_bar_at_any_width_in_both_themes`; `ui_timeline`
  `no_separator_starts_a_row_of_the_toolbar_or_the_legend_at_any_width_in_both_themes`; `ui_now`
  `no_separator_starts_a_row_of_the_status_lines_at_any_width_in_both_themes` (640 to 2 000 points, both arrangements
  of the status lines; `common::layout::row_lefts` reads a wrapped label by the rows of its text).
- One time context with Bottlenecks (item 297 SHARED-TIME, DEC-214 step 9, `pages/history/range.rs`): the range (a
  preset or a span), "Follow live", the ranges kept for "Back", the "Custom" fields and the selected second belong to
  both pages (`HistoryState`), so that switching pages keeps them, whichever page changed them; Bottlenecks draws the
  same range bar without "Whole history overview" (`history::shared_bar`). ui.toml's `[history] range` stays the
  stored preset. The selected second (`HistoryState::selected_second`) is set only by a selection: a click or a key
  on Bottlenecks' lanes, a click, Enter or Space on a second Measurements' lanes item shows (item 298), "What limited
  this?" on Measurements, "Show in Measurements" on Bottlenecks' Explain panel (SD6, SD10). Bottlenecks selects
  and explains it once its lanes hold it, and Measurements places its cursor on it (held, see the cursor readout
  below); the pointer on Measurements' charts moves the cursor only, and the second Bottlenecks explains
  stays (E2 of the item's review, BC-2969: before, the selected second was the latest second of Measurements'
  cursor, so that a pointer passed over a chart changed the second Bottlenecks explained once shown again, with an
  Explain request nobody asked for). "Now" (End) drops it on both pages, as Bottlenecks' "Now" did. Test:
  `ui_timeline` `pointing_at_a_chart_keeps_the_second_selected_on_bottlenecks_in_both_themes`. Before item 297,
  Bottlenecks kept its own range (presets of 15 min to 30 days, 1 h by default),
  "Follow live", "Back" and selected second, and the links between the pages zoomed (E10 of the
  [2026-11-16 review note](review-notes/measurements-bottlenecks-options-2026-11-16.md)). A range that does not
  follow live data is one concrete range on both pages (E1 of the item's review, BC-2969, `HistoryState::fixed`): a
  span is its own; a preset (7 days, 30 days, "All", or any preset once "Follow live" is off) ends, in whole seconds,
  at the clock reading of the first page that needs it after the change ("Refresh" and "Now" included), and the
  other page shows the same range however much later it is shown; "All" is then the range the charts narrowed it
  to. Turning "Follow live" off stops the range at the clock on both pages: a span keeps its length and ends then,
  and the charts are asked for it. Before, each page ended a preset at its own first query (on the column grid of
  item 238 for the charts): "7 days" chosen on Measurements, with Bottlenecks opened an hour later, ended an hour
  apart on the two pages, so that a second of Bottlenecks' last hour got no cursor on Measurements, and the 31-day
  note and "What limited this?" could refer to a range Bottlenecks did not draw. The range shown
  (`HistoryState::current`: the range bar's steps, "Custom", the overview's brush, Bottlenecks' note) is this range,
  not the charts' last query (E5: a further query of the same range, a fitting pass of "All" or a change of the
  charts, made it the preset ending now until the query was sent, which on Bottlenecks waited for Measurements).
  Both pages ask the classifier's runs for this range, `HistoryState::timeline_range`, in whole seconds; while
  following live data, the range's length ending at the clock, taken at the first ask and again once the live
  interval of the charts has passed (a sixtieth of the range, 10 s to 10 min); of a range longer than the 31 days
  the service answers, its last 31 days (SD9, `timeline::asked_part`). The runs come from one Timeline cache for
  the window (`pages/timeline/cache.rs`):
  answers kept by key, the range as the service accepts it (`timeline::service_range`), the resolution and the
  workload filter, for Bottlenecks and Measurements' lanes item (item 298, whose legend gives the limiter shares of
  "What limited my machine?" since item 299; Measurements reads the runs through `HistoryState::timeline_runs`). A key
  answered on the current connection or in flight is not asked again, whichever page needs it (except once more for an
  end not stored yet, §3.3, item 618); a request the session replaced unsent with a newer Timeline
  request (item 289, BC-2963) is forgotten and asked again by the next page that needs its key; "Refresh" or F5 on
  either page and a new connection make every answer stale, asked again as a page needs it and readable until its
  new answer arrives; an error is an answer, not asked again until stale (BC-91); at most 16 keys are kept, the least
  recently asked one without a request in flight leaving first; and the answers kept hold at most 32 MiB as
  `cache::answer_bytes` counts them (the lists' capacities and the texts; item 310): past it, the least recently
  asked key leaves, never the key just answered, the key asked last nor a key in flight. 16 answers of 31 days per
  minute of the development PC counted 12.7 MiB on 2026-12-21 (the process's private bytes grew 16.1 MiB with the
  allocator's overhead), so the bound leaves them all; one answer filled to every cap of the wire counts 14.6 MiB, and
  16 of them held 233 MiB under the entry bound alone (2 kept since, 29.2 MiB). Tests: `ui_timeline`
  `switching_pages_keeps_the_range_follow_live_and_the_second_in_both_themes`,
  `a_range_that_does_not_follow_ends_at_one_second_on_both_pages_in_both_themes`,
  `one_timeline_request_per_key_serves_both_pages_in_both_themes`,
  `a_shared_range_over_31_days_shows_its_last_31_days_on_bottlenecks_in_both_themes`,
  `superseded::the_limiter_shares_ask_again_after_bottlenecks_replaced_their_request_in_both_themes`,
  `superseded::bottlenecks_asks_again_after_the_limiter_shares_replaced_its_request_in_both_themes`;
  `timeline::cache::tests`, `timeline::cache::bytes_tests`; `range::tests`
  `the_timeline_range_is_kept_until_the_range_changes_or_the_live_interval_passes`,
  `a_range_that_does_not_follow_is_taken_once_for_both_pages`,
  `now_takes_the_timeline_range_again_and_drops_the_selected_second`; `history::tests`
  `a_query_of_the_same_range_keeps_the_range_shown`.
- Whole history (item 295 NAV-RANGE, DEC-214 SD1, `pages/history/navigator.rs`): the toggle "Whole history overview"
  in the range row (item 623, A-16: "Whole history" read like a range choice beside the preset "All"), after
  "Custom" (a Tab stop that Space or Enter toggles, drawn selected while open), opens the overview of the whole
  stored history under the row, above the View row, as wide as the page. It is closed by default and its
  state is kept in ui.toml's `[sections]` as `history_overview`. Bottlenecks' range row has no such toggle (the shared
  `widgets::range_bar` takes the overview as an optional part, `Bar::overview`). The overview is 40 points of bars over
  the retained span and a row of time marks under them:
  - per column, the whole machine's Load (on several processors, #186, the processors' Load weighted by their logical
    processors, as Now's headline, DEC-190): the column mean as the bar and the column maximum as a light band above
    it, from one `QuerySeriesMeans` of at most 401 columns. Before, the overview was a 36-point strip with a 10-point
    gap lane under the range line, each bar the column maximum (most bars were full height), its two dates painted
    over the bars and no mark between them (E4 of the
    [2026-11-16 review note](review-notes/measurements-bottlenecks-options-2026-11-16.md));
  - the gaps of its series by cause, in the patterns of the charts (UIR-28);
  - time marks under the bars, labelled outside them (`navigator::overview_marks`, BC-2967): while marks a week apart
    are at least 90 points apart, at the steps of the charts' axes (`axis::time_ticks`: hours over short spans, local
    days, every second day, weeks on Mondays), a local midnight read with its month ("Mon 05 Oct"); over longer spans,
    at the start of every 1, 2, 3 or 6 months or of every 1, 2, 5 or 10 years, the first step whose marks stay 90
    points apart, read "Oct 2026" (a year on a 1 090-point page: every second month). An unlabelled mark stands at
    each local midnight, or else each Monday, between the labelled ones while they are at least 4 points apart. Each
    label is centred on its mark and kept within the overview; one that would come within 6 points of the label
    before it (a label moved in from an end, or text wider than its spacing) is left out, its mark kept
    (`widgets::spaced_labels`). Before, a week was the longest step: a year of history put a label every 20.6 points
    on a 1 090-point page, and no label named a month;
  - the page range as a brush at least 4 points wide, with a handle at each end, the time outside it dimmed.

  Dragging the brush pans the range, dragging a handle resizes it, dragging outside it draws a new range, and a click
  outside it centres the range there; the range applies on release, as a selection on a chart does
  (`ViewChange::Select`). On a brush narrower than 10 points a press inside it pans and a press just outside an edge
  takes that edge. The node "Measurements whole history" is valued "<start> to <end>, range <from> to <to>"; without
  an answer the overview keeps its height and reads "Loading the whole history", "Waiting for the Perfy service" or
  "Not available: <cause>" (a service without column means, protocol 2). The query runs while Measurements is shown,
  open or not, so that the overview opens at once: one year back first to find where the data starts, then from
  there every 5 minutes on a fixed grid (item 238). A refused query, the first look back included, is asked again 5
  minutes after it was sent, from the year back ("Loading the whole history" meanwhile); "Refresh" or F5 on either
  page and a new connection ask the overview again the next time Measurements is drawn (at once while it is shown),
  and a pass found before them is asked up to the clock, not up to the end of the pass before. The 5 minutes are
  read on the wall clock, not on the range end, which the latest tick holds while the service records: a clock gone
  back before the latest query makes the refresh due at once (item 310: before, only a query that was not a fitting
  pass set the time of the next one, so a refused first look back stayed until the window was closed, and "Refresh"
  did not ask the overview). Tests: `ui_history_chart`
  `a_refused_overview_is_asked_again_once_its_refresh_is_due_in_both_themes`,
  `refresh_and_f5_ask_a_refused_overview_again_in_both_themes`,
  `a_new_connection_asks_a_refused_overview_again_in_both_themes`,
  `a_clock_set_back_asks_a_refused_overview_again_in_both_themes`,
  `a_pass_kept_while_away_is_asked_up_to_the_clock_after_f5_in_both_themes`,
  `whole_history_opens_and_closes_the_overview_under_the_range_row_in_both_themes`,
  `the_overviews_brush_pans_resizes_and_centres_the_range_in_both_themes`,
  `the_overviews_state_is_kept_for_the_next_session`,
  `the_overview_fits_the_narrowest_window_and_any_answer_in_both_themes`,
  `the_overview_of_more_than_a_year_renders_at_any_width_in_both_themes`; `ui_two_sockets`
  `the_navigator_reads_every_processors_load_in_both_themes`; `navigator::tests`.
- Status line (item 296 STATUS-LINE, DEC-214, `pages/history/readout.rs`): between the View row and the charts, one
  weak line in cells of a fixed width (BC-600), so that a text changing with the clock, the data or the pointer
  moves nothing else:
  - the range ("Measurements range"): "<date> <time> to <time> (<length>), UTC+02:00, raw samples", the end with
    its date when it falls on another local day, the offset at the start or "UTC+02:00 to UTC+01:00" when it changes
    within the range (UIR-D17), the tier of the answer, and ", updating" while the charts show another range; on
    hover, what a chart's line and band are on that tier (UIR-D16 (iii));
  - the page's gaps ("Measurements gaps"): "Gaps in range: 1 no data (5 s), 1 sleep (10 s)", or "No gaps in range"
    (the gap lines below);
  - the cursor ("Measurements cursor"): "Cursor: 14:03:22" or "Cursor: point at a chart", and at its end the
    button "What limited this?" (the cursor readout below).

  Each cell is as wide as the longest ordinary text of its part, measured in the font in use (a range of weeks across
  a new year in minute rollups while updating; two gap causes with long durations; a cursor with its date), at most
  the page's width, and the line wraps whole cells, so that its shape depends on the page's width only: at text size
  100 %, one row on a page of 2 213 points, two on 1 350 and 1 090 points. A text longer than its cell is cut with an
  ellipsis; its node's value and its hover text hold it whole. The disconnected note and the off-source lines
  (DEC-166) follow it only when present. Before, the page stacked the range line, the notes, the limiter shares (a
  heading, up to ten lines and a note), the navigator with its gap lane and gap line, and the cursor's row: the first
  chart started at 31 % to 48 % of a 1 158-point high page (E3 of the 2026-11-16 review note). At 1 158 points high
  and text size 100 %, the first time element (the first chart's plot; on the Overview and on "What limited my
  machine?", the Bottlenecks lanes item's plot, items 298 and 299) now starts at most 265, 327 and 358 points from the
  window's top on pages 2 213, 1 350 and 1 090 points wide, against 336, 336 and 398 (470, 470 and 532 on "What
  limited my machine?") with item 295's layout; until item 299, that view's limiter shares in one line under the
  status line put it at 286, 348 and 379 points. Tests:
  `ui_history_chart` `the_status_line_keeps_its_shape_across_data_sets_in_both_themes`
  (`tests/common/shape.rs`, a sleep and a cursor), `ui_history_views`
  `the_first_chart_starts_under_one_status_line_on_wide_and_narrow_pages`; `readout::tests`.
- A charted source that is off (DEC-166, `ui::off::history_lines`): one weak line for the page, under the status
  line, whatever the number of its series: "Board sensors (PawnIO) are off: there are no readings since Perfy
  turned PawnIO off." (for a source turned off in the configuration, "... no readings while they are turned off in
  Perfy's service settings (About, Sources says where)."; item 496). The legend keeps "no data" per series; the wire has no gap reason for it.
- The "Thermal zones" default chart (DEC-202) is built only while no CPU temperature is collected; Now's Board
  card shows the zones on the same rule.
- Default charts take one source per quantity, the one Now shows (UIR-21: `sources::QUANTITIES`, the first fresh
  source in preference order; `pages/history/defaults.rs`). They and the views leave out the series the service no
  longer collects (`Model::not_collected`, LC-01's rule: a drive removed, a GPU turned off; LE-11): default charts
  built in the first seconds of a connection, before that can be told, are built again once it can while the user
  has not changed them. The picker still lists those series and their earlier data. A GPU or network adapter the
  inventory no longer lists is named by the last-known name the service sends with the inventory (LE-11, DEC-173,
  `gone.*` items, [ipc.md](ipc.md) §6.4) and marked while the service collects none of its series
  (`Model::not_collected`, recomputed at each inventory refresh; N4-UI-03: a snapshot taken before a GPU arrived
  does not make a GPU that reports absent): "AMD Radeon 780M Graphics (integrated, not present)", "USB Ethernet (not
  present)" in the Measurements legends, Components, About and the accessible names; one whose series
  still report has the name without the mark. Without a last-known name (an older service, an empty store, a failed
  read) a GPU is named by its PCI ids, "AMD GPU 1002:<device id> (not present)", and an adapter keeps "Network adapter N".
  Now's "Not connected:" line already says the device is gone and drops the mark: "Not connected: AMD Radeon 780M
  Graphics" (the name as Now heads a GPU), else "Not connected: AMD GPU 1002:<device id>". Limiter names of an earlier time
  (Timeline, Advice, Compare, reports) and the Explain trace name a gone GPU by its last-known name too.
- Views (D10, DEC-134, `pages/history/views.rs`): a "View" row above the charts with Overview (the Bottlenecks lanes
  item, then the default charts; item 298) and six views, each named by the question it answers: What limited my
  machine? (item 299, SD3 of DEC-214, which changes the view of DEC-134: the Bottlenecks lanes item, then the load
  charts of the CPU, the GPU, the memory and the disks, "CPU load" (the CPU chart of the Overview), "GPU load",
  "Memory" (in use and committed) and "Disk active time", the series Now shows, one source per quantity; before, one
  chart of the nine saturation scores, which are no loads: they stay in the series picker, read from 0 to 1 as on
  Bottlenecks (D3: two decimals, no percent sign, an axis from 0 to 1 with 5 % of room above it, so that a score of
  exactly 1.00 is not drawn on the plot's frame, item 291, BC-261), and on Bottlenecks' score lanes, item 283),
  Is it running hot? (every temperature: AMD's Tctl and CCDs, Intel's package and cores, the ACPI thermal zone while
  no CPU temperature is read, the GPUs, DIMMs, drives, board and coolant; item 459), Is the cooling keeping up?
  (coolant, pump and fans; heat load), Is the CPU held back by its limits? (PPT, TDC and EDC with their limits;
  Intel's package power with PL1 and PL2, a chart left out without them since AMD PCs read the package power too;
  clock and load), Is memory running out? (memory,
  commit and its limit, hard page-ins; standby and compressed) and Do my games run smoothly? (frame rate and 99th
  percentile; frame build time; GPU load and VRAM). A view uses stored metrics or chart kinds only, at most two units
  per chart, and leaves out a chart without series. Choosing a view replaces the charts; an edit leaves no option
  chosen ("Custom charts"); the view is derived from the charts, which are stored by series key, so a stored layout
  that equals a view shows it as chosen; a layout is compared by the kind and the series of each item, so that the
  lanes item and the power chart, which have no series, are told apart. A layout stored as the former first view
  (the scores' chart) reads "Custom charts" and keeps its chart. The estimated wall power chart belongs to no view: a
  layout with it reads "Custom charts" (DEC-214). "Add series" ends the row (item 296; it was a line of its own): the
  options wrap in the room left of it, and it stands after them on their first row. The limiter shares of "What
  limited my machine?" are the legend of its lanes item,
  every share or the five largest and "Other (n)" (H2-18, BC-135; below). Before item 299 they were one line under
  the status line, "Measurements limiter shares" (item 296), which listed at most six shares and left out those
  under 0.5 % without counting them. Tests: `ui_history_views` `each_view_replaces_the_charts_with_its_own`,
  `the_first_view_is_the_lanes_and_the_load_charts_in_both_themes`,
  `the_first_view_is_recognised_and_its_former_layout_stays_custom_in_both_themes`,
  `the_first_view_says_when_the_lanes_are_not_available`; `ui_history_chart`
  `add_series_ends_the_view_row_in_both_themes`; `ui_timeline`
  `what_limited_this_and_the_shares_keep_to_the_last_31_days_of_a_longer_range_in_both_themes` (a custom range of 40
  days: the legend's shares count its last 31 days); `views::tests`.
- Bottlenecks lanes (item 298 CONTEXT-LANES, DEC-214 step 9, SD6 to SD9, UIR-46, `pages/history/context.rs`): the
  Workload, Limited by and Not recorded lanes of Bottlenecks (as it draws them with Details off, without shading by
  confidence) as an item of the chart list (`compose::ChartKind::Lanes`) that is no chart: no number (the first chart
  under it is chart 1), no size, "+ Series", rename, duplicate or sources item; one per page. It is first in the
  Overview and in "What limited my machine?" (item 299); it is added from the series picker's first section,
  "Bottlenecks" (the entry "Workload, Limited by and Not recorded lanes", node "Bottlenecks: Workload, Limited by and
  Not recorded lanes", at the top of the page whatever the target; checked and greyed, ", on the page", while the
  page has it). Its header: the title
  "Bottlenecks lanes", "Lanes menu" ("Collapse lanes" or "Expand lanes", "Move lanes up", "Move lanes down") and
  "Remove lanes"; collapsed, the title and the cursor row ("At 13:41:07: Gaming · Limited by: GPU, high confidence (86
  %)", "Last ..." without a cursor; node "Measurements Bottlenecks lanes: cursor row").
  - Storage: in its place in the `[history]` list of `ui.toml`, as a chart of the one reserved key "timeline.lanes
    window timeline" (`prefs::SeriesRef::context_lanes`), which no series has, so an earlier version drops it without
    a note. The list is written with `layout = 2` (`prefs::LAYOUT_LANES`); a list stored without it (by an earlier
    version) that equals that version's Overview, the Overview without the lanes item, gets the item once at its top
    (`HistoryState::offer_lanes`, settled at every pass of `App::poll` whatever the page shown: an equal list gets the
    item at once, and a list that differs ends the offer only once `Model::not_collected` can judge, LE-11); while the
    offer waits, the list is saved without `layout`, so that the
    next session offers the item again (BC-2971); any other list stays as it is, and so does a list from which the
    item was removed.
  - Data: the Timeline runs of the range both pages share, from the window's Timeline cache (item 297, see the time
    context above: per second up to 6 h, per minute beyond, at most the last 31 days, the key Bottlenecks asks for
    the same range without a filter), asked while the page has the item, whatever the view (`limiters::request`,
    which gives the item the range asked, `context::PageView::asked`), and read through two accessors,
    `HistoryState::timeline_runs` (the range the answer
    covers and the answer) and `HistoryState::timeline_error`. The lanes are built once per answer read, theme
    visuals and `Model::device_names_key` (inventory, catalogue and drive numbers), and kept (the answer is read from
    the cache only when the cache holds another, and the lanes are kept under its revision, item 317; not cloned); a
    run's segment keeps its whole point
    columns, and a column where shorter runs meet takes a gap of the Not recorded lane or a limited run of the Limited
    by lane that touches it (as Bottlenecks draws every run at least a point wide, a short sleep gap or limited burst
    stays visible; BC-175), else the fill that covers most of it, or none when the time without a run covers more, so
    a lane draws at most one rectangle per point (`context::by_column`: columns from the epoch, kept while the answer
    and the column width stay; 4 096 runs of 5 s at 6 h were 4 096 rectangles per lane, each widened to a point, 2.8
    ms of a 7-ms frame). Without an answer the item's place reads "Loading", "Connecting to the service", "Not
    connected: Measurements needs the service" or "Not available: <cause>" (node "Measurements Bottlenecks lanes:
    state").
  - Time column (SD7): the lanes' plot starts and ends where every chart's plot does (`TimeColumn::plot_x`), and the
    lane names stand whole in the left gutter (below). The plot is one node, "Measurements Bottlenecks lanes", valued
    by the second under the cursor ("13:41:07: Gaming · Limited by: CPU (all cores), high confidence (80 %)").
  - Colours and legend (SD8): the Limited by lane keeps the resource families' hues of Bottlenecks (DEC-130) and the
    Workload lane names the workloads in its runs; the charts keep their positional colours (UIR-29). The legend
    stands beside the lanes in the legend column above 1 500 points, as the charts' tables do, and under them
    otherwise: "Limited by, over 7 min 40 s of activity in the range shown:" ("... in the last 31 days of the range:"
    past 31 days; node "Measurements Bottlenecks lanes: shares"), then one row per limiter or state, the largest
    first: its swatch in the lane's colour (node "Legend: Memory"), its name and its whole percentage in a cell of
    fixed width (node "Measurements Bottlenecks lanes share: Memory"). Every share is listed while there are at most
    six, else the five largest and "Other (n)", the sum of the others; the percentages add up to 100, a share that
    rounds to zero reading
    "under 1 %" (the rule "Shares" of §3; BC-135); each run counts for its part inside the range shown,
    idle seconds are left out, a row "Not limited (idle), not counted" shows their swatch, and a row "Not recorded, not
    counted" shows the hatch of the Not recorded lane (node "Legend: Not recorded"; item 594: that hatch is the one of
    the Capped share, so the lane has its own entry). Without a counted
    second: "Limited by: no second with work in the range shown" (item 458). The legend keeps one height whatever the
    shares (BC-766): its first line is one line, cut with an ellipsis on a narrow page (the whole text in its node and
    hover text), and an empty row is kept for each of the six shares the range does not have, so that a limiter
    entering or leaving the range (at each refresh of a range that follows live data) moves no chart below the item.
    "The service left out N runs of the range: they are not drawn or counted." when the answer left some out.
  - Pointer (SD6): the pointer on a lane moves the page's one cursor, which the lanes, every chart (its line and its
    node, "cursor 13:41:07") and the status line show; when it leaves without a click, the cursor returns to the
    second held. A click on a lane selects the second under it on both pages (item 297,
    `HistoryState::select_clicked_second`): the readout holds it for "What limited this?" and Bottlenecks explains
    it, as a second selected there, without placing the cursor, which follows the pointer on the lanes (E2 of the
    review of item 297, BC-2969: before, the click held it for Measurements' readout only, and Bottlenecks kept
    explaining the second selected before; test `ui_timeline`
    `a_click_on_the_lanes_of_measurements_selects_the_second_for_bottlenecks_in_both_themes`). In a part the lanes do
    not show, hatched or pending (see "Range" below), which Bottlenecks' lanes do not hold either, a click holds the
    second for the readout only (`HistoryState::hold_second`): "What limited this?" stays disabled before the last 31
    days of the range, and the second selected on both pages stays (BC-2969: selected there, Bottlenecks neither
    explained nor marked it, kept the Explain before, and explained the old click, unasked, once a range change
    brought the second into its answer; test `ui_history_lanes`
    `a_click_on_the_hatched_part_selects_nothing_in_both_themes`). A click on a workload session in the Workload lane
    zooms the page to the session with a tenth of its length either side, not after the clock
    (`context::session_zoom`), where the lanes show it; Enter or Space on the focused lanes selects the cursor's
    second, or holds it for the readout as a click does. The charts and the heat strip keep their clicks. The hover text gives the run under the pointer field by field, or the time not
    recorded (or not read, item 531, §3.3), and what a click does there. The lanes' hover goes through the page's one rule (`history::Pointer`,
    `Pointer::lanes`): while a cursor placed from Bottlenecks holds, a pointer at rest on the lanes moves nothing and
    gets no hover text, and a move or a press on them ends the placed cursor, as on a chart (SD10, BC-2968; see the
    cursor readout).
  - Range (SD9): past 31 days the lanes cover the last 31 days of the range, the most the Timeline answers: the
    earlier part is hatched (up to the start the service answers, which its rounding to whole minutes can put a few
    seconds later), its hover text says why, and a note under the lanes reads "The lanes cover the last 31 days of the
    range, the most the service answers; the earlier part is hatched." (node "Measurements Bottlenecks lanes: note").
    A part is hatched only while the shared range is clipped so (`limiters::Asked::clipped`: longer than 31 days, or
    its start moved later by the service's rounding), never because the range the charts show, which changes when
    they answer, starts before the start already asked (BC-2993: "15 min" chosen at 1 h hatched three quarters of
    the plot as before the last 31 days, with the note moving every chart down by one line, until the charts
    answered). The request is for the range both pages share (item 297, `HistoryState::timeline_range` through
    `timeline::runs_key`, given to the item as `context::PageView::asked`, `limiters::Asked`): a range that follows
    live data is asked to the clock reading taken at the charts' live interval, so that it is not asked at every
    frame, any other range whole, its start rounded down and its end rounded up to whole seconds, so that every
    second of a selection or a session zoom is asked (BC-2925: asked to a mark rounded down, the last seconds of a
    range ending at 13:41:07 would read "not recorded", and asked to the second rounded down, so would the last half
    second of a session zoom ending at 13:41:07.5). Any other part of the range shown that the answer does not cover
    of the range asked is drawn faint: the end of a range that follows live data after the latest answer, the parts
    of an answer for another range, and, until the charts answer a new range, the part of the range they still show
    that the new request does not ask. Its hover text is "Waiting for the service's answer", except for the end
    after the range asked while the range follows live data and no request is in flight (`limiters::Asked::in_flight`,
    `TimelineCache::is_pending`): "Not asked yet: while the range follows live data, the lanes are updated every 6
    min 00 s", the charts' live interval, a sixtieth of the range from 10 s to 10 min (BC-2925: it said "Waiting for
    the service's answer" for up to 6 min at 6 h and 10 min at 24 h, with nothing asked).
  - Faults: the item's body is drawn inside a fault boundary of its own (`App::draw_part`, `guard::Part::HistoryLanes`;
    faults kept by page and part, `guard::Boundary`, with the back-off of a page): a panic shows "Bottlenecks lanes
    could not be drawn. The charts keep working." with "Try again now" in its place (node "Part failure notice") and
    every chart keeps drawing; the header stands outside the boundary, so the item can still be removed. The fault
    tests read `App::faults_on`, a page's own fault and those of its parts (BC-2970).
  - Charts are named by their number among the charts, not by their place in the list: their plots, kept lines and
    legend tables keep their state when the lanes item is added, moved or removed.
  - Frame time (DEC-214 step 10): accepted under the budget amended in DEC-214 (2026-11-17): the lanes may add at
    most 1 ms per frame to the Overview at 6 h, measured in a release build on an idle PC. The measurement is
    `ui_history_lanes` `slow_the_overview_at_6_h_reports_its_frame_times_with_and_without_the_lanes` (release build,
    draw and tessellation): the Overview at 6 h over 1 s data with 4 096 runs in the lanes, in the review's window of
    3 840 x 2 054 pixels at 150 %, the median of 100 frames over three runs on an idle PC: 3.7 ms per frame without
    the lanes, 3.9 ms with them, 4.1 ms with the pointer over them (whole page: 5.2 and 5.7 ms). The lanes add 0.2 to
    0.4 ms (measured 2026-11-17). The Overview's own cost against 4 ms per frame is a separate performance item. The
    test reports these
    times and fails only on a hang (a frame over 1 s). A range change sends one QuerySeries per chart of series (7 on
    the fixture's Overview), one QuerySeriesMeans for the page's gaps and one Timeline: 9 requests.
  Tests: `ui_history_lanes` (both themes; 640, 1 280 and 2 400 points; the legend's shape as its shares change,
  BC-600; the faults, hostile answers, storage and migration, the picker, the runs in any view, the query count, a
  range change while the charts' answers are held), `history::context::tests`, `history::limiters::tests`,
  `history::column::tests` `the_names_widen_the_gutter_within_its_bound`, `guard::tests::a_part_of_a_page_fails_alone`.
- Estimated wall power (whole PC) (DEC-144, DEC-214 SD2, `pages/history/power.rs`, [sensors.md](sensors.md) §17): a
  chart kind of the chart list (`compose::ChartKind::Power`), not a catalogue series. It is added from the series
  picker's "Power and battery" section, whose first entry it is ("Estimated wall power (W)" under "Whole PC", node
  "Whole PC: Estimated wall power (W)"; a chart of its own after the charts, whatever the target; checked and greyed,
  ", on the page", while the page shows it), or by a click on Now's Power (estimated) tile; one per page. It is
  placed, sized (S, M or L), collapsed (the title and the cursor row "At 13:42:10: Wall power (estimated) 481 W", "Last:
  ..." without a cursor), moved and removed as the other charts are; its header has no "+ Series", rename, duplicate or
  sources item, and it is no target of the picker. It is stored with the charts in the `[history]` list of `ui.toml`,
  in its place, as a chart of the one reserved key "power.wall window estimate" (`prefs::SeriesRef::wall_power`): no
  series has it, "window" being no entity kind, so a version without this chart reads the file without a note and
  drops it as a chart whose series are gone (`app::resolve_charts`). A Power (estimated) section stored open by an
  earlier version (`[sections] history_power = true`) becomes one power chart after the charts, once, when the
  charts are set; the key is no longer written. A page whose only chart is the power chart takes its range from the
  latest round (`power::page_data`); on "All" it narrows to the span of the chart's estimate as the series charts
  narrow to their data (BC-2964, `HistoryState::narrow_to_power`): the fitting round's columns with an estimate,
  within the round, with another fitting pass while that span is under a quarter of the round's (366 days of hourly
  columns, then 10 s columns over the hour or two found, then the span itself). As any change of the charts, adding
  it in the first seconds of a connection keeps default charts built then as they are (LE-11).
  Its plot is the charts' own (`chart::draw_chart`): it shares the linked time axis and cursor, the selection, wheel
  and Back, and the page's time column (item 293), whose gutters count its value marks too (`column::of` reads its
  plot from `power::plot_view`, BC-2964). The estimate of each column is the line of one series no
  catalogue holds (`power::WALL`, one value per column, so no band); each run of columns without an estimate before the
  last one with an estimate is a gap, shaded and named by an input's gap at the column's middle (sleep, the service
  stopped), else "no data", and the line breaks there. A legend table "Wall power (estimated)" in the columns of the
  other tables (its check box "Show Wall power (estimated)" hides and shows the line), beside the plot above 1 500
  points as they are, under it otherwise and without its Min and Mean columns on a narrow page (BC-305), gives At
  cursor, Min, Mean (the energy over the covered time, N6 F5) and Max in whole watts in cells of fixed width
  (BC-600), a dash without a value; nodes "Measurements Wall power (estimated) mean" (`power::cell`). Under it
  stand "Energy over the range: 3.21 kWh, about 0.99 EUR (estimated, covers 6 h 10 min)" (with "approximate:
  restart the computer to finish the Perfy upgrade" when it applies), "No estimate for 5 min of it: <the missing input>", "Left out for 5
  min of it: <the processor>" (#185), "No estimate in this range" when no column has an estimate, "Assumed power
  supply: 750 W 80 PLUS Gold." with the link "Choose your power supply in Settings" (item 220), the chart's gap line
  (the estimate's gaps with the page's, drawn only where it differs from the status line's count, as every chart's;
  see Gap lines) and, when the range spans several local days, a fold "Energy per day", closed by default, with one
  line per day; nodes "Measurements Estimated wall power (whole PC): energy" (`power::node`). Without a CPU power
  series its place reads "No estimate: Perfy has no CPU power reading on this PC (...)" and nothing is asked;
  "Loading" before an answer; a refused query "This chart could not be loaded: ...". Tests: `ui_power`
  (`the_power_chart_is_asked_only_while_it_is_on_the_page_in_both_themes`,
  `the_power_chart_derives_the_estimated_power_of_the_range_in_both_themes`,
  `the_power_chart_is_sized_collapsed_and_moved_like_any_chart_in_both_themes`,
  `the_power_chart_fits_the_narrowest_window_in_both_themes`,
  `an_open_power_section_becomes_one_power_chart_once_in_both_themes`,
  `the_power_chart_is_stored_in_its_place_and_an_earlier_version_drops_it`,
  `all_narrows_a_page_of_the_power_chart_alone_to_its_estimate_in_both_themes`,
  `refresh_asks_the_power_chart_again_on_an_unchanged_range_in_both_themes`,
  `the_power_chart_gap_line_shows_only_where_it_differs_from_the_page_in_both_themes`), `ui_faults`.
  It is asked only while such a chart is drawn, when its columns or inputs change and after "Refresh" or F5 on an
  unchanged range, as the other charts are queried again (BC-221, `PowerView::refreshed`; the former answer stays
  drawn until the new one arrives): one `QuerySeriesMeans` of the estimate's inputs over the page range in at most
  1 024 columns of 10 s to an hour, else in up to 16 384 columns of an hour (682 days, so the 366-day "All" range
  too; the session asks over 8 192 columns in two parts on column boundaries, `source::query_means_in_parts`,
  POWER-COVERAGE) or, beyond, of 2 h (`power::Grid`; N6 F7: no day columns, which would start on UTC midnight).
  Columns are aligned on the Unix epoch, so they start on local midnight in every zone whose offset the width
  divides: up to 15 min a quarter hour, an hour every whole-hour offset (CET and CEST), 2 h only an even-hour offset.
  An answer from a tier coarser than the columns (the minute or hour rollups of a range past the raw retention) is not
  used: the range is asked again in columns at least one bucket wide (N6 F3, `power::Asked::floor_us`; one more
  round trip, for old ranges only). It derives each column's wall power from the column means in the window, and
  the energy of the range and of each local day from them, once for each answer, range, power supply and set of
  inputs, not at every frame (BC-175, `PowerView::derived`). Each column counts its width less the gaps of the power
  inputs it used (merged): the CPU
  series that gave its value (PPT, else the package power) and the cards, never a fallback it did not use (N6 F2);
  a column without a CPU value counts the time every CPU series has data. A sleep adds nothing; a column at the
  range's edge counts only its part inside the range (N6 F6: the grid starts up to one column before the range).
  Each column also counts at most the time the samples of those inputs cover, count x period of the input with the
  fewest (POWER-COVERAGE, `QuerySeriesCoverage` of protocol 6, sent instead of `QuerySeriesMeans` on protocol 6):
  a minute or hour bucket with one sample is no gap, so without it a partly filled bucket counted whole. Over a
  service of protocol 3 to 5 the window asks `QuerySeriesMeans` and adds "approximate: restart the computer to
  finish the Perfy upgrade" to an energy from minute or hour columns, on Measurements, Now and Sessions. The series charts and their
  queries are untouched.
- A chart of PPT, TDC, EDC, Tctl, Intel's package temperature or the package power also draws the limit of the same
  entity (PPT, TDC and EDC limits; the HTC limit for Tctl, TjMax for the package temperature, CP2-11; Intel's PL1 and
  PL2 for the package power) as a dashed line in the
  neutral weak-text colour, with its own legend row (UIR-22).
- Min-max bands (`chart::envelope_lines`): where a column holds several samples, a series draws its columns' range as
  a band in its colour at 25 % opacity, in parts that end and start where its line does, at the gaps of the series
  (D2, BC-2960: one band over every column was filled across the time without data, 6 d 11 h on Frame rate at
  7 days); the CPU chart's band across logical processors splits at the gaps of the chart's series. A line and its
  band break between two columns when a gap starts in the first column or after it and ends in the second or
  before it, in another column than its start (`chart::gap_between`, the columns as the store places samples); a
  gap inside one column does not break them. So a lone column between two raw gaps that touch at its tick stands
  alone, wherever the tick lies in its column (item 548, BC-3500: the test compared the middle of the column before
  with the gap's start, so such a column kept its line to one side).
- Colours (UIR-29, `ui/palette.rs`): six categorical colours per theme derived from Okabe-Ito, tested to stay at
  least ΔE76 20 apart under simulated protanopia, deuteranopia and tritanopia (Machado 2009) and in normal vision,
  at 3:1 or more against the plot background and away from the ok and error hues. Beyond six series a colour
  repeats dotted, then dashed. CCD n takes colour n + 1 on Measurements and Now; package and busiest thread are neutral;
  in a chart of reads and writes each drive or adapter takes its own colour, reads and receives solid and writes and
  sends dashed (PA-09: a dotted line at one sample a second read as scattered dots). The line or legend row
  under the pointer draws its series at 2.5 points and the others at 40 % opacity.
- Legend table (UIR-14, PA-09): beside or under its chart, as high as its rows up to eight, then scrolling; the entities
  with a non-zero value in the range come first (an active drive before the idle ones), all the rows of such an entity
  with them, and each of the two groups keeps the chart's order of series.
- Gap lines (UIR-02, UIR-28, PA-10): "Gaps in range: 1 no data (13 min 30 s), 1 sleep (10 s)", per cause over the
  page range. The page's line is the status line's gaps cell ("Measurements gaps"): the collector's own gaps over the
  page range (item 296, `navigator::page_gaps`, `gaps::collector_lacking`), whatever the charts shown. With each round
  of the charts' queries the page asks the collector's witness series (`navigator::page_series`: the processors'
  Load, the memory in use and the collector's own working set, read by three providers whenever the collector
  records) over the round's range in its columns (one `QuerySeriesMeans`, `navigator::request_page`); the line counts
  where all of them with a sample in the answer lack data, each piece by the most specific cause they report for it
  (a sleep, a stop of recording, a full disk or a clock change leaves every one of them without data), and the time from
  the start of the range to their first sample. With no sample of any of them in the range, it counts the gaps they all
  report, else the whole range as no data. A hole of one of them alone, a provider that failed for a
  while, is not the page's, whatever its cause, and a witness without a sample in the answer is left out (BC-2974: a
  hole of the Load alone was the status line's "no data", and every chart's line, which counts the page's gaps,
  equalled it and was left out; then a gap of the collector's causes from any witness was the page's, and as the
  store named a series' gap after any event inside it before item 311, a witness without a sample over a week with
  one sleep read "1 sleep (7 d 00 h)", and a hole of the Load of 3 h around a sleep of 10 s a sleep of 3 h). Since
  item 311 the store sends such a gap in parts that touch, each named by what happened in it (no data, the sleep, no
  data; [storage.md](storage.md) §5), and the window keeps them apart: its gaps are merged as they are shaded
  (`gaps::merge`), where gaps of different causes overlap the overlap takes the most specific cause and the rest keeps
  its own, and touching gaps of one cause are one, of different causes apart (before, touching and overlapping gaps
  became one under the most specific cause, so the span before the first sample read as a sleep inside it); the
  cursor read-out inside overlapping gaps names the most specific, then the shortest (`gaps::at`), and so does a
  missing column of the estimated wall power. Until that answer is there, or when it fails (a service without column
  means), it counts the gaps every charted series reports and the time before the first sample of any of them, as
  before (`gaps::page_lacking`). Before, the page's line came from the charts' answers only, so that it depended on
  the charts shown (at 6 h, "1 no data (5 s)" on the Overview, "2 no data (24 min 54 s)" on "What limited my
  machine?"; E5 of the 2026-11-16 review note); the navigator's answer over the retained span cannot serve, as over
  weeks it comes from hour rollups, whose gaps are whole empty hours. Each chart's line counts the page's gaps with
  those its value series report, merged (`gaps::chart_lacking`): a gap of the page in which its value series have a
  sample more than a column and 5 s from its ends is not the chart's (AGENTS.md section 15, BC-2974); a limit drawn
  with them (the HTC limit with Tctl, the PPT, TDC and EDC limits; UIR-22) is context, not counted, unless the chart
  holds only limits (CH14); and the span before the first sample of its value series, which its plot shades, where
  it is longer than the page's at the range's start by more than a column and 5 s (the first minutes of the
  saturation scores, a frame rate captured later), as no data, a gap of the page inside it keeping its cause
  (BC-2974; shorter, it is the place of a sample in its column, or a provider that started a second or two after
  the others: the memory a second before the Load); and the line is drawn only where it differs from the page's (at
  7 days, 3 of 6 chart lines repeated it). The estimated
  wall power chart's line follows the same rule over the gaps of its estimate, whole columns of 10 s to 2 h, so
  where a column ends a gap later than the page's samples do (13 min 18 s against 13 min 17 s at 15 min), its line
  stays. Tests: `ui_history_chart`
  `a_chart_gap_line_counts_its_values_and_shows_only_where_it_differs_in_both_themes`,
  `a_chart_counts_the_span_before_its_first_sample_in_both_themes`,
  `a_hole_in_the_load_alone_is_no_gap_of_the_page_in_both_themes`,
  `a_hole_around_a_sleep_reads_by_part_in_both_themes`,
  `a_witness_without_samples_is_no_gap_of_the_page_in_both_themes`,
  `the_page_gaps_do_not_depend_on_the_charts_shown_in_both_themes`,
  `without_the_collectors_gaps_the_status_line_counts_the_charts_in_both_themes`; `ui_history`
  `the_page_and_every_chart_count_the_same_gaps_in_both_themes`; `ui_power`
  `the_power_chart_gap_line_shows_only_where_it_differs_from_the_page_in_both_themes`; `gaps::tests`.
- Not read (item 585, BC-3546, BC-977): time whose stored data the service could not read (a stored block or rollup
  row of a series that does not decode, or a raw block moved to quarantine where the query read raw data; [ipc.md](ipc.md)
  §6.3 v11) is not drawn as time without data. The charts' answers carry, per series, the spans not read (the window
  asks `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead` over protocol 11), cut to the answer's range, sorted,
  merged and at most 256 per series kept whatever the pipe sent (`history::NotRead`). Where a chart shades a gap of
  no data (cause unknown) inside a not-read span of one of its value series, that part is drawn as a solid grey, the
  Timeline's not-read grey (the weak text colour at 45 %, item 531, `gaps::not_read_fill`), instead of the light fill
  of no data; a gap of a known cause inside it (a sleep, a stop of recording, a full disk, a clock change) keeps its
  own pattern, as that cause says why the time has no data (`gaps::split_not_read`, `gaps::chart_shading`). The
  service sends a stop of the service and a crash as gaps of unknown cause (the store's events do not tell them
  apart, [ipc.md](ipc.md) §6.3), so such time inside a span is drawn and worded as not read (review 585-tests-4). The
  service cuts a raw block's span to the time its ticks row holds ticks, so the hours after a block's last tick (the
  PC off until midnight) stay a gap of no data, as on the Timeline (review 585-correctness-1). A chart without a
  sample shades its not-read spans whole. The navigator's track draws a witness's gap of unknown cause inside the
  witness's own not-read span in the same grey (`navigator::lacking`, review 585-correctness-3). The chart's gap line and the
  status line count those parts apart, "Gaps in range: 1 no data (3 min 00 s), 1 not read (6 min 00 s)"
  (`legend::chart_gap_text`; the status line from the not-read spans of the collector's witness series,
  `navigator::page_not_read`), and a chart whose value series had spans left out past the cap adds ". N older spans
  not read are counted as no data: choose a shorter range to see them", N the largest count among its value series
  (`gaps::chart_left_out`: not a limit drawn beside them, and spans left out at the same times by several series of
  one chart counted once; the status line likewise for its witness series; review 585-window-3). A series' "At
  cursor" value inside such a span reads "not read (the stored data do not decode, 13:25:00–13:31:00, 6 min 00 s)",
  unless a gap of a known cause holds the time (`legend::not_read_at`), and so do the estimated wall power chart's
  value and the CPU chart's heat-strip hover (reviews 585-window-1 and 585-window-2). The estimated wall power chart
  takes a column without an estimate whose middle lies in a not-read span of a power input, with no gap of a known
  cause there, as not read, with the largest count its inputs left out. A service of protocol 10 or older sends no span: that
  time keeps the no-data look and words, with no error. Tests: `ui_history_chart`
  `a_block_that_does_not_decode_is_named_not_read_on_its_chart_in_both_themes`,
  `hostile_not_read_spans_keep_the_charts_drawing`; `gaps::tests`, `history::tests`
  `the_value_at_the_cursor_reads_not_read_inside_a_not_read_span`, `the_gap_line_counts_not_read_apart_from_no_data`;
  `power::tests` `a_missing_column_in_a_not_read_span_of_an_input_is_not_read`; `pipe::tests`
  `os_the_series_come_without_not_read_spans_from_an_older_service`; the gallery scene `history-chart-not-read`.
- Cursor readout and link to Bottlenecks (N25, `pages/history/readout.rs`): the status line's last cell reads "Cursor:
  14:03:22" (the second under the pointer, with the date when the range spans days; "Cursor: point at a chart" before
  any) with the button "What limited this?" at its end. The readout keeps the latest second the pointer was on, so
  that the pointer can leave the charts and reach the button; it disables the button before any second, and, on a
  range longer than 31 days, for a second before its last 31 days, which Bottlenecks does not show ("Bottlenecks
  shows the last 31 days of this range: point at a second within them", SD9). A click switches to Bottlenecks on the
  shared range with the second selected and Explain open (`timeline::open_second`; SD10, item 297: before, it opened
  Bottlenecks on the hour around the second). The same cursor is placed the other way round: "Show in Measurements"
  on Bottlenecks' Explain panel calls `HistoryState::show_second`, which keeps the shared range (before item 297, it
  selected the 10 minutes around the second), puts the cursor on the second, draws its line on every chart and fills
  the legend tables' "At cursor" column. A cursor placed so (the link, or a second selected on Bottlenecks) holds
  until the pointer moves, or a pointer button is pressed, on a chart or on the lanes item (SD10, BC-2968,
  `HistoryState::cursor_placed`, `ChartView::held`, `context::PageView::held`): a pointer at rest on a plot or on the
  lanes, where the button of the other page was, is no cursor; the plots, the CPU chart's heat strip and per-core
  charts and the lanes draw the placed cursor and no crosshair, hover label or tooltip under it. A press off the
  charts and the lanes (the status line, a legend row, a header button) leaves it placed. The rule is the page's (E3
  of the item's review, `history::Pointer`): every item that reports the time under the pointer (a chart, the power
  chart, the lanes item of item 298, any item added to the chart list later) reports it through one gate, which
  takes none while the placed cursor holds; an item that set the cursor from its own hover would replace the placed
  cursor under a resting pointer, as the lanes item did before it went through the gate. Before, the plot under a
  pointer at rest replaced the placed cursor at once. It holds also when the range does not hold the second (the
  shared range moved after the second was explained): no cursor is drawn and the readout asks to point at a chart;
  before, the hold ended as soon as the placed cursor was not drawn (E1 of the item's review). Tests: `ui_timeline`
  `a_placed_cursor_holds_until_the_pointer_moves_or_presses_on_a_chart_in_both_themes`,
  `a_placed_cursor_holds_under_a_pointer_resting_on_any_chart_in_both_themes` (a rest on every plot and on the
  lanes, whose hover text is not shown), `a_pointer_moved_on_the_lanes_ends_a_placed_cursor_in_both_themes`,
  `a_placed_second_outside_the_range_holds_under_a_resting_pointer_in_both_themes`; `history::tests`
  `no_item_moves_a_placed_cursor_under_a_resting_pointer`. When the pointer leaves the
  charts, the cursor stays on the second the readout names (LD-11:
  the latest the pointer was on, set by a click or by pointing, or the one a link placed): its line on every chart,
  the chart's node value "cursor 14:03:22" and the "At cursor" values, while the page range holds it; before, the
  readout kept the second while the line went and "At cursor" read "-". The value at the cursor is its pixel column's,
  or, when that column holds no sample, the nearest column's with one within one sample period (LE-12, BC-2670: a
  query asks one column per physical pixel, so a 1 s series leaves empty columns between its samples); the period is
  the median distance between neighbouring columns with samples, at most 64 columns, or at most the source's own
  period for the sources that sample less often than once a second (N4-UI-05: battery and thermal zones every 5 s, NVMe
  every 30 s, drive fill every 60 s, SATA SMART every 10 min); "no data" is shown inside a gap or farther from any
  sample. The CPU heat strip's hover
  reads its cells the same way. Tests:
  `ui_timeline`
  `show_in_measurements_keeps_the_shared_range_with_the_cursor_on_the_second_in_both_themes`,
  `what_limited_this_keeps_the_shared_range_with_explain_open_in_both_themes`,
  `the_readout_keeps_the_second_the_pointer_left_and_its_button_opens_bottlenecks`,
  `what_limited_this_and_the_shares_keep_to_the_last_31_days_of_a_longer_range_in_both_themes` (SD9: the button
  disabled with its reason before the last 31 days of a 40-day range, opening Bottlenecks within them),
  `ui_history_chart` `a_cursor_set_on_a_chart_stays_drawn_and_filled_when_the_pointer_leaves_in_both_themes`.
- Chart header (UIR-30, `pages/history/compose.rs`): the title (the view's or the stored one; else the default chart's
  name, "CPU load", "CPU temperatures", "Thermal zones", "GPU temperatures", "Frame rate", "Memory", "Disk throughput"
  or "Network", when all the chart's values belong to it; else its first quantity's name), the size S, M
  or L (120, 170 or 260 points), "Remove chart n", and a menu with rename, duplicate, show all sources (or one per
  quantity), collapse to the title and a cursor row, and move up or down. On a CPU chart, "Per core" shows one
  small chart per core instead (4 per row, 60 points high, 0-100 %, both SMT siblings, linked time axis and cursor;
  nodes "Measurements <title> core <n> chart"); the legend table stays. The estimated wall power chart (DEC-214) has
  the size, "Remove chart n" and a menu with the collapse and the moves only: no "+ Series", rename, duplicate or
  sources item. The Bottlenecks lanes item has a header of its own (above); the charts are numbered without it.
- Two units (UIR-30, UIR-D14): a chart takes at most two units; the second unit's series are dashed and mapped onto
  the left axis, both axes take 4 intervals of a 1-2-2.5-5 step (temperatures on multiples of 5 °C, ratios 0-100 %,
  saturation scores 0-1) so they share their grid lines, and the right axis reads the marks in the second unit, with
  the decimals of its own step; with a saturation score on either axis the plot keeps 5 % of its height above the
  shared top (item 291). A
  flat range reaches one unit above its value, a millionth of its magnitude for an absurd value (BC-2962: a Tctl at
  `f32::MAX` in every column made Measurements fail). A saturation score is a unit of its own beside the ratios read
  in percent (D3), keyed "score". A third unit is refused with a message naming the chart's units. A chart that holds
  one anyway (stored before the scores became a unit of their own: a load in percent, a score and PPT were two units)
  draws the series of its first two units and names the others above its plot, in the words of the refusal: "A chart
  takes at most two units: Load has % and score; not drawn: CPU package 0: PPT (W), CPU package 0: PPT limit (W)"
  (node "Measurements <title>: units", BC-135; test `ui_history_views`
  `a_stored_chart_of_three_units_names_the_series_it_does_not_draw_in_both_themes`).
- Axis keys (UIR-30, item 275): a chart with two units has a strip one and a half text lines high above its plot,
  with a key over each value axis on its first line (the half line under it keeps the keys apart from the top mark's
  label, centred on the plot's top edge): the unit as its marks write it (the display unit of the format profile:
  "%", "°C", "MB/s") and a
  line sample as long and thick as a legend swatch, solid on the left, dashed on the right, both in the axis marks'
  neutral text colour, not a series colour, so the key holds for any number of series. The left key ends where the
  left marks end and the right key starts where the right marks start; a key wider than its axis reaches over the
  plot's top edge inside the strip, never over the plot or the header's controls. Nodes "Measurements <title>: left
  axis" and "...: right axis", valued "W (solid lines)" and "°C (dashed lines)" ("no unit" for a plain count); the
  tooltip says the same. A chart with one unit has no key: its marks already carry the unit (UIR-D13) and its lines
  have no axis to tell apart, so a key would only repeat the marks and take a line of height. Tests: `chart`
  `the_axis_keys_stand_over_their_axes`, `a_two_unit_chart_keys_its_axes_with_no_data_and_absurd_values`,
  `ui_history` `a_two_unit_chart_keys_its_axes_in_both_themes_and_the_narrowest_window`.
- Value marks (UIR-D13, item 291, `axis::y_formatter`, `axis::right_formatter`): each mark carries its unit after a
  no-break space, and the marks of one axis share one number of decimals, the fewest that write its step
  (`axis::step_decimals`), at most the decimals of the axis's unit (`format::display_scale`), or two where the unit has
  fewer: "0.00"
  to "1.00" by 0.25, "0.0" to "1.0" by 0.5, "70.0 °C" and "72.5 °C" by 2.5 °C, "70 °C" by 5 °C, "1.100 V" and
  "1.105 V" by 0.005 V. Before, a whole mark had none and the others the unit's: the score axis read "1", "0.50"
  and "0"; then the marks had two decimals at most, and a voltage over 13 mV on a 160-point chart read "1.10 V",
  "1.10 V" and "1.11 V" (BC-2957). Tests: `axis::tests::the_marks_of_an_axis_share_the_decimals_of_its_step`,
  `the_marks_of_a_volt_axis_by_five_millivolts_read_apart`; `ui_history_views`
  `the_saturation_scores_read_from_0_to_1_without_a_percent_sign_in_both_themes`.
- Least step of a value axis (item 314, BC-2957): an axis takes no step that its marks' decimals (above) do not write
  exactly (`axis::exact_decimals`, in `axis::value_grid` and `axis::shared_axis`): none finer than one unit of their
  last decimal, its least step (0.001 V for a voltage, 0.01 GHz for a clock, 0.01 % for a load), and none of 2.5
  units of it (0.0025 V). Every mark then reads exactly its value and no two read alike. Showing more decimals
  instead would mark values finer than the readings the window writes and the store keeps (voltages are stored to
  the millivolt, clocks are written to 10 MHz in GHz). Automatic bounds that would hold fewer than two marks of the
  least step reach its multiples around the drawn values (`axis::least_reach`, `chart::value_bounds`): a SoC voltage
  that moves between 1.1004 and 1.1006 V is drawn between "1.100 V" and "1.101 V", nearly flat, and a clock that
  moves by 3 MHz between "4.60 GHz" and "4.61 GHz". A flat line on an axis that does not start at zero reaches one
  least step either side of its value (item 525): a flat 1.2 V over 15 minutes is drawn between 1.199 and 1.201 V with
  the marks "1.199 V", "1.200 V" and "1.201 V", where egui_plot's widening by the time span drew it between about
  -449 and 451 V with the marks -250, 0 and 250 V. A value counts as on a multiple within the precision of the `f32`
  the store keeps (a stored 1.2 V is 1.200 000 047 7, a stored 1.3 V 1.299 999 952 3), so that such a flat line is
  drawn in the middle of the plot, not on its bottom or top edge; a flat value off the multiples (1.1004 V) gets the
  two around it, and units that start at zero, ratios, temperatures and charts of two units keep their bounds. Without
  the 2.5 step at the least step's decade, the steps there go from 2 to 5 units of the last decimal; a step that gives
  fewer than two marks gives way to a finer one wherever egui_plot labels its marks (more than 20 points apart,
  `axis::VALUE_LABEL_SHOWN`), not only from 24 points as for a third mark, so on a plot of 100 points or more any
  range that holds two multiples of the least step has two labelled marks or more. Labels 20 to 30 points apart are
  faded, as egui_plot fades them. Before, the step followed the plot's height alone: a voltage over 1 mV was marked by
  0.5 mV and read "1.100 V", "1.101 V", "1.101 V", a mark of 1.1025 V by 2.5 mV read "1.103 V", the clock read
  "4.60 GHz" four times, and the right axis of a chart with two units over 0.4 mV read "1.100 V" five times; then a
  Small chart (a plot of 103 to 106 points) of values over 8.6 to 10 least steps took the 5-unit step and read one
  mark, "1.105 V" alone for 1.1012 to 1.1095 V (BC-3381). Tests: `axis::tests`
  `no_axis_marks_a_step_finer_than_its_units_last_decimal`, `the_marks_of_a_volt_axis_over_one_millivolt_read_apart`,
  `a_two_unit_axis_marks_no_step_finer_than_its_units_last_decimal`,
  `a_step_is_written_exactly_with_a_whole_number_of_its_last_decimal`, `a_range_over_two_least_steps_labels_two_marks`,
  `the_reach_is_the_multiples_around_the_values_and_a_step_either_side_of_one_multiple`; `chart::tests`
  `automatic_bounds_reach_two_marks_of_the_least_step`, `a_value_axis_labels_two_marks_that_read_apart_and_exactly`
  (each plot height of the three chart sizes),
  `a_chart_of_values_within_their_last_decimal_draws_them_between_two_marks_in_both_themes`,
  `a_small_chart_of_values_over_nine_least_steps_paints_two_marks_in_both_themes`,
  `each_axis_of_a_two_unit_chart_takes_its_units_decimals_in_both_themes`.
- Time marks (UIR-16, item 295, `axis::time_step`): the charts' time axes, Bottlenecks' lanes and the overview of the
  whole history take one step rule, the first step whose marks stand at least 90 points apart: 1 s to 30 s, 1 min to
  30 min, 1 h to 12 h, a local day, two days, a week (on Mondays), then the local start of every 1, 2, 3 or 6 months
  or of every 1, 2, 5 or 10 years (`axis::MONTH_STEPS`, an hour less across a change to daylight time), a month mark
  read "Oct 2026". Before, a week was the longest step of the charts' axes: on "All" past about four months its marks
  stood closer than egui_plot labels them (60 points), and the axis had no time label (BC-2967). Tests:
  `axis::tests::long_spans_are_labelled_by_months_and_years`, `navigator::tests`.
- Time column (item 293, DEC-214 step 5, `pages/history/column.rs`; BC-601): every chart of the page lays its plot
  out in one column, after a left gutter for the value marks and before a right gutter for the right axis of the
  charts with two units (left empty by the others), so that one time stands at one x on every chart, in view or not,
  and the plots keep their place when the page scrolls. The gutters come from the marks every chart's axes will
  label: its value bounds (fixed, or egui_plot's automatic ones around its answer's values and live samples), display
  scale and formatter, at either height egui_plot gives its plot, both axes of a chart with two units; measured in
  the body font with egui_plot's margins, at least 64 and at most 200 points, measured again only when a label
  changes. The charts label their value axes in the gutters themselves, as egui_plot would (body font, faded while the
  marks stand 20 to 30 points apart, 4 points from the plot); a label wider than its gutter (an absurd value) is cut at
  the gutter's edge. Bounds of no height at their magnitude (a reading of 1e30 in every column) are fixed a millionth
  of it either side (BC-2962). Before, the charts shared the widest axis egui_plot had measured, and egui_plot measures
  an axis only in the visible area: at 7 days the column was at 287.5 pt at the top of the page and 310.7 pt further
  down (E2). The heat strip follows its chart; the per-core small charts, without a value axis, are exempt; the
  estimated wall power chart is a plot of the column like the others, its marks measured from the plot it draws
  (`power::plot_view`); other time elements of the page take the same column (`TimeColumn::plot_x`). SD7 (item 298):
  the left gutter also holds the names of the lanes item's lanes and the heat strip's row labels ("CCD 0 (V-Cache)",
  "cores 0–7"), in their 12-point font with a 6-point gap, so that it is the widest of the value marks, the lane
  names and the row labels, at most 200 points; a longer name or label is elided with "…" and whole on hover. A name
  within half a point of its room is kept whole (`lanes::elide`, BC-2972): the room each name gets is worked out
  from screen positions, which f32 can leave a hair short of the gutter measured from it, and the widest name was cut
  at some positions of the page at 125 and 150 %. Before, the strip's labels were painted past a gutter of the value
  marks' width and cut under the plot ("CCD 0 (V-C" in 64 points). The lanes item labels its times as the charts do
  (item 298): the charts' labelled marks (`axis::chart_ticks`: none closer than 32 points to an end of the plot,
  BC-260), each label centred on its mark (`lanes::show_at`), so one time stands at one x on the lanes and on the
  charts; Bottlenecks keeps its labels 2 points after their marks (§3.3). Before, the lanes item's labels started
  after their marks too, about half a label from the charts'. Tests: `ui_history_lanes`
  `a_time_stands_at_one_x_on_the_lanes_and_the_charts_in_both_themes`,
  `the_gutter_holds_the_lane_names_and_the_strip_labels_whole_in_both_themes` (100, 125 and 150 %),
  `lanes::tests::a_name_keeps_its_measured_room_wherever_the_page_stands`,
  `ui_history_column` `the_time_column_stays_when_the_page_scrolls_in_both_themes` (640, 1 090 and 2 213 points),
  `the_power_chart_stands_in_the_time_column_in_both_themes`,
  `absurd_values_keep_a_finite_bounded_column_in_both_themes`,
  `two_unit_charts_of_a_flat_absurd_value_keep_a_finite_bounded_column_in_both_themes`,
  `a_chart_without_data_keeps_a_finite_bounded_column_in_both_themes`; `chart`
  `a_chart_labels_the_marks_the_column_measured_in_both_themes`, `the_shown_bounds_are_those_egui_plot_shows`.
- Series picker (UIR-31, `pages/history/picker.rs`): "Add series" (new chart) or a chart's "+ Series" opens a
  window closed by its X, with no collapse toggle (284) (LAP-06: the `power.*` and `battery.*` series in a
  "Power and battery" section after Network, with the battery energies and capacities in Wh and the states in words:
  "Plugged in" or "On battery", Energy saver "On" or
  "Off", the effective power mode by Windows' name, "Battery saver" to "Mixed reality"; no Now card, LAP-D2) with a
  search field (words in any order in section, caption, unit, source and metric; a word also finds its synonyms
  as whole words, "processor" the CPU, "storage" the disks, 285), the series by
  section and entity as check boxes named "<caption> (<unit>)" (a saturation score "(0 to 1)", D3; a board input
  that is not connected, without a name in the board's profile and exactly 0 over the 15 minutes, is not listed,
  as on Now and Components: item 300, BC-286, `ui_history`
  `the_picker_leaves_out_the_unconnected_board_inputs_in_both_themes`), one row with
  "aggregate" and "all N" for a metric on
  4 or more logical processors or cores, series without data in the page range greyed (", no data in range", from
  one-column queries of 64 series each), a target ("New chart" or "Add to <title> (chart n)"; never the estimated
  wall power chart or the lanes item) and "Add n series". "Power and battery" starts with the estimated wall power
  chart's entry (DEC-214), listed while the catalogue is known, which "Add n series" adds as a chart of its own after
  the others, whatever the target, and counts as one; the list starts with a "Bottlenecks" section holding the lanes
  item's entry (item 298), added at the top of the page and counted as one; a selection that would pass the page's
  10 charts is refused with the reason (the lanes item is no chart of that limit).
- A chart none of whose series has a sample in the range counts one "no data" gap over the whole range and draws a
  0-based axis (BC-481, LA-02).

### 3.3 Bottlenecks + Explain (M6b)

- Lanes from top to bottom: workload lane; dominant-limiter band (fixed colour per resource family; IDLE faint,
  UNCONSTRAINED light, CAPPED hatched); the AI phase lane while there is one; with "Details" on, one lane per resource
  (dominant or on, with episode outlines), the score heat lanes, the tag lanes and the Events lane (change-event and
  annotation markers); the Not recorded lane last. The time axis above them takes the marks of Measurements' charts
  (`history::time_ticks`); each label starts 2 points after its mark, stays within the plot, and is left out where it
  would come within 6 points of the label before it (item 295, BC-2967; before, a label near the end was drawn before
  its mark, over its neighbour).
- Confidence is drawn as opacity while "Shade by confidence" is on (off by default); no hatch marks a low confidence.
- Time-share summary for the visible period; a click on a segment explains it in the Explain panel, with an "Open
  in Sessions & events" link (DEC-139).
- Explain side panel for the selected second (a click, Enter, or a Left, Right or Shift step): per-resource S̃ bars;
  each contributing signal with value, threshold and provenance tag; the rule path; the confidence breakdown; missing
  sources, each named as About, Sources names its row (item 546), with their `Unavailable` reason, or with what their
  samples carried when none had a usable value over the 300 s up to the second, and where About, Sources shows the
  source's state (item 116), or Components for the hardware sensors service while it is not installed (item 546). Beyond
  the raw retention: the label, episode and session only ([analytics.md](analytics.md)
  §12). The raw retention is the service's history size (1, 7 or 30 days, or forever; [storage.md](storage.md)
  "History size", item 87), read from its settings (`timeline::raw_days`, `raw_cutoff`: the start of the UTC day
  that many days before today's, as the store's daily job counts; a service without settings has the default choice's 30
  days). A second before the cutoff is not asked, and it, or one the collector
  holds no raw data for, reads "Second-by-second detail is kept 7 days (History and recording, in Settings): this
  second is explained from its label, episode and session." ("No second-by-second detail is stored for this second:
  ..." with raw data kept forever; item 281, BC-2959). Explain takes the default 30 days only from a service without
  settings (protocol before 7); before the settings of the connection are known (the window asks them again at each
  connection) and after a failed request of them, it takes no cutoff and asks the service, which says whether it
  holds the second (`timeline::explain_cutoff`, item 527, BC-3432: decided from the default 30 days, a second older
  than that read "No second-by-second detail is stored for this second" under "Keep everything", unasked). The
  expired sentence names the days only from known settings or from a service without them (the default 30 days);
  while the settings are unknown or their request failed, it names no duration, as under "Keep everything"
  (`timeline::raw_expired_sentence`, item 556, BC-3522, an instance of BC-3260). Tests:
  `timeline`
  `the_raw_retention_follows_the_services_choice`, `the_raw_cutoff_counts_whole_utc_days_before_today`,
  `the_explain_cutoff_waits_for_the_settings_of_the_connection`,
  `the_expired_sentence_names_no_default_while_the_settings_are_unknown`; `ui_timeline`
  `the_raw_retention_is_the_one_of_the_history_size_in_both_themes`,
  `the_expired_sentence_names_the_days_only_from_known_settings_in_both_themes`,
  `a_second_clicked_before_the_settings_of_a_connection_are_known_is_asked_in_both_themes`.
- Implemented (UIR-40, wire v3 `Timeline` and `Explain`; `pages/timeline.rs`, `lanes.rs`): the range bar of the range
  shared with Measurements (item 297, §3.2 "One time context"; `history::shared_bar` over `widgets::range_bar`,
  LUI-40: presets of 15 min to All, 15 min by default, "Custom", Earlier and Later by half the range, Zoom out, Back,
  Now, Follow live, Refresh, the same keys, without "Whole history overview"; per second up to 6 h, per minute beyond;
  before, a range of its own, 15 min to 30 days without "All", 1 h by default, "Custom" refused past 31 days). The
  service answers 31 days at most: on a longer range (SD9: "All", a custom range, "Zoom out") the page asks and draws
  its last 31 days (`timeline::asked_part`) and says so under the range line, "Bottlenecks range note": "The range is
  longer than 31 days: Bottlenecks shows its last 31 days, the most the service answers."; the shared range is not
  changed.
  The note follows the range both pages show (§3.2), so that "All" stands for its year until Measurements has
  narrowed it to where the data is. The runs come from the window's Timeline cache (§3.2): a key answered already,
  by this page or by Measurements' lanes item, is drawn without a request; the answer of another key stays drawn,
  "Updating", until the new one arrives. A workload filter, shading by confidence and "Details" (DEC-131,
  TIMELINE-TOGGLES: a toggle button first in the Workload row, "Details: off" or "Details: on", a button with a toggled
  state for AccessKit, followed by a small gap; DETAILS-TOGGLE: on, it is drawn in the selection style (filled with the
  selection colour, as the selected range button is), off, as a framed button with the inactive fill, strong text in
  both, at least 4.5:1 on the fill in both themes (`details_look`; tests `timeline`
  `the_details_toggle_differs_on_and_off_and_keeps_its_contrast`, `ui_timeline`
  `the_details_toggle_is_filled_when_on_and_framed_when_off_in_both_themes`); "Shade by confidence" is the row's check
  box; both off by default, each kept in ui.toml `[timeline]` as `details = true` and `shade = true`, an absent key
  meaning off, so an older file opens with both off; details off, only the Workload, Limited by and Not recorded lanes,
  and the AI phase lane while there is one; on, also the resource lanes, the score lanes (item 283), the tag lanes and
  Events); lanes for workload (one colour per workload, see below, the name in the bar), limiter (by resource family,
  see below), resources (one lane per device that was the dominant limiter, on or in an episode, and one empty lane for
  each other resource kind; the reply carries ON and dominant, not S̃: solid
  dominant, light on; its name's hover text gives the full name and the code, never an identifier: "Network Wi-Fi
  (NET): ...", "GPU <card name> (GPU 1002:<device id>): ...", DEC-218), one lane per tag named in words, events and unrecorded seconds, with a legend; a click or
  Enter explains one second (a worded summary, then the reply's text lines collapsed, in local time; one Explain
  in flight); Left and Right move by run, Shift by episode (the panel follows each step), End returns to now and
  drops the selected second. The selected second is the shared one (item 297, §3.2): a second selected from
  Measurements ("What limited this?", or a click on its lanes item, item 298) is selected on the lanes and explained
  when Bottlenecks shows it and its lanes
  hold it, once per second (compared with the second last asked, not with the answer's own); the pointer on
  Measurements' charts selects nothing (E2 of the item's review). "Refresh" or F5 on either page and a new connection
  ask the second explained again, its Explain and its stored record, the next time Bottlenecks is drawn and once
  (item 527, BC-221, BC-3392: before, a failed Explain read "The explanation could not be made" until another second
  was selected): the second keeps the count of "Refresh" and the connection it was asked on (or its Explain or record
  answered over: a second clicked while the service was away is asked once on the next connection, BC-3431), and is
  asked without being selected again, so that the selected second and Measurements' cursor stay where they are; a
  second selected after the refresh is asked once, by its selection. A new connection asks it once the connection's
  settings are known (they decide whether a second past the raw retention is asked, BC-3432), and not while a request
  of it is in flight: the session sends that request on the new connection (one held while the service is busy, too).
  While it is asked again, the panel keeps what it shows of the second, the fold "How Perfy decided" and its keyboard
  focus included, as the lanes keep theirs ("Updating"), until the new answer (BC-3433: before, it read "Explaining").
  Tests: `ui_timeline`
  `refresh_and_f5_ask_a_refused_explain_and_record_again_in_both_themes` (pressed on either page),
  `a_new_connection_asks_a_refused_explain_and_record_again_in_both_themes`,
  `asking_the_second_explained_again_moves_neither_it_nor_measurements_cursor_in_both_themes`,
  `a_second_selected_before_the_timeline_answer_is_asked_once_in_both_themes`,
  `a_second_explained_while_the_service_is_away_is_asked_once_in_both_themes`,
  `a_second_past_the_retention_clicked_while_the_service_is_away_is_read_once_in_both_themes`,
  `a_second_clicked_while_away_is_asked_once_after_a_busy_reconnection_in_both_themes`,
  `a_new_connection_on_bottlenecks_asks_an_old_second_kept_forever_in_both_themes`,
  `a_new_connection_on_bottlenecks_leaves_a_second_past_the_retention_unasked_in_both_themes`,
  `the_answer_stays_shown_while_the_second_is_asked_again_in_both_themes`,
  `f5_leaves_the_keyboard_focus_on_the_trace_fold_in_both_themes`. Over protocol 2 the page shows the
  "older service" sentence. Not yet: opening Compare
  from a segment (the per-resource S̃ bars are in the Explain panel, item 282).
- Details on click (DEC-139, TL-NO-LISTS): the page has no Runs, Episodes or Sessions list under the lanes (the full
  lists are on Sessions & events). A click or Enter on the lanes, or a Left, Right or Shift step, explains the second
  and the Explain panel (the lanes' text equivalent for AccessKit; item 280, EXPLAIN-LAYOUT) shows each fact once,
  in order:
  - A header row that wraps when narrow: "Explain heading" (the second), then two small buttons "Measurements"
    (accessible name "Show in Measurements", N25, SD10: Measurements on the shared range, the cursor placed and held
    on the second, §3.2; before item 297, the 10 minutes around it) and "Sessions & events" (accessible name "Open in
    Sessions & events", not in a gap: that page on the
    covering session, which it opens, else on the run's span, "Bottlenecks selection" in its range row); the full
    actions are their hover texts.
  - "Explain workload" ("Workload: Compiling"; "No workload" while idle or without a workload, as Now's limiter
    line, item 458), "Explain verdict" ("Limited by: GPU <card name>, high confidence (86 %)", "Capped by vsync, ...",
    "Not limited, ...", "Not limited (idle), ..."; while the verdict is still the run's, the resources also on in its
    hover text; with the second's record, they are the Saturation rows marked "on"), "Explain tags" ("Tags:
    ...", when the run has tags) and "Explain reason" ("Reason: tie broken by priority", only when a limited
    second's reason is not the highest score).
  - The second's own record (item 282, EXPLAIN-SCORES, `timeline/scores.rs`): explaining a second also asks the
    service, with `QuerySeries`, for the label series of that second (`label.state`, `workload`, `reason`,
    `confidence`, `headroom`, `tags`, and every `label.score.*` and `label.role.*` of the catalogue), in requests of
    at most 64 series; answers of an earlier second are ignored by request id. Once it has arrived, the workload,
    the verdict and its confidence are the second's own (the run's mean confidence until then; "low confidence
    (42 %): few signals" when coverage lowered it), the tags are the second's, a capped second adds "Explain
    headroom" ("Frame headroom: 45 %", its definition in the hover text), and "Explain reason" gives way to at most
    one "Explain why" line when the bars do not explain the verdict, in this order: a tie ("Tie with GPU at 1.00,
    broken by priority."), a higher bar not counted ("GPU scores higher but is caused by another resource.", "... but
    is ruled out by the frame timing."), frames held to vsync steps, a lead under 0.3 when the confidence is not
    high ("Leads CPU (all cores) by 0.08."; only a lead positive at the two decimals printed, item 323); for a
    second not limited or capped, a resource on but not counted.
    Then "Saturation" ("Explain saturation"; hover: "Score from 0 to 1, not a utilisation. A resource is on at 0.6 or
    more, and not saturated again below 0.4."; DEC-224), one row per resource: its name (cut with "…", the
    full name on hover), a bar on a 0-1 track with a tick at 0.6, in the resource's family colour and shade of the
    Limited by lane (DEC-130; at least 3:1 against the track in both themes), and the role word from `label.role`
    ("limiter", "on", "not counted", "not saturated"; item 318: the classifier's "off" has one word, the legend's,
    the fold's and Measurements' value of a `label.role.*` series, where a row had none and the hover texts and
    Measurements said "off"); a row not saturated draws no word, only its bar, so that "not saturated" on screen is
    the fold's title alone (item 334), while its hover and node keep the word. No number is drawn; each row is one
    AccessKit node "Explain score GPU"
    valued "0.97, limiter", with the same words on hover. A resource is named as the Limited by lane and the verdict
    name its device (item 302, BC-2999, `scores::resource_names`): the kind alone when one resource of that kind
    is listed that second (item 323: an integrated GPU without a score does not count), else a drive the inventory lists with letters by its letters and medium ("Disk D: (HDD)", as its
    lane, LD-08) and any other device by its name ("GPU <card name>", "Network Wi-Fi"); the hover text gives
    the full name ("Disk D: <model> (HDD)"), a drive the inventory does not list by the model its key
    holds ("Disk CBM Flash Disk"), a device known by identifiers only by its PCI ids ("GPU 1002:<device id>") or its place
    among those of its kind ("Disk 2"), an adapter by its place among the catalogue's adapters, the number
    Measurements and the resource lanes give it ("Network adapter 2"; its place in the list without a catalogue);
    never by the entity key, which holds a drive's escaped model and
    serial number (the list read "Disk CBM%20Flash%20Disk/<serial>"). A device the inventory no longer lists (a USB
    drive unplugged since; BC-2952, decided before any of its facts is read, a drive by the model its key holds,
    compared word by word with `disk.N.model`, which keeps the whitespace runs the key collapses; an inventory
    without devices of the kind leaves them all in) has no row and is not in the fold below, unless it is the
    second's limiter, which the verdict names; such a GPU is not taken as discrete. CPU (all cores), CPU (single
    thread), memory and each
    discrete GPU and its VRAM always have a row; memory bandwidth only while on (from the minute means, at 0.4 and
    above); any other resource (commit, disks, adapters, an integrated GPU) while on or at 0.4 and above. Rows are
    sorted by score, highest first; equal scores (at the stored 0.001) keep the catalogue order (CPU (all cores), CPU
    (single thread), memory, each GPU and its VRAM, then the others); each row's egui id is its resource's entity, not
    its place (BC-2955). Under them the fold "Not saturated (4)" (item 302, EXPLAIN-FOOTER; it was a line "Off: ..."),
    collapsed by default, with the resources that have a score and no row (not saturated and below 0.4) inside, one node
    "Explain not saturated" valued "Commit charge, Memory bandwidth, Disk, Network"; its header is the AccessKit button
    "Not saturated (4)" with its expanded state, its hover text "The resources not saturated this second, below 0.4 and
    without a row; the CPU, memory and a discrete GPU always have a row." (the fold is not every resource not saturated,
    item 318) (past the raw retention "The resources whose minute mean is below 0.4: they have no row.", no role being
    read), and it keeps its own id, so that it stays open or closed from one second to the next whatever its count. A
    resource without a score this second (a drive not connected now, a source not read) is not listed: the line "No
    data: ..." that listed them is gone. An idle or unlabelled second stores no score
    and has no block. While the next second's record is pending, the previous rows stay, faint. Past the raw
    retention (or when the service answers from the minute tier) the minute's means are asked
    (`QuerySeriesMeans`): "Saturation (minute means)", rows without role words, and the verdict stays the run's. A
    failed read says so in one line ("Explain scores status"). The "Shade by confidence" opacity is not applied to
    the bars. Tests: `timeline::scores::tests` (order, ties, absurd values, minute means, why lines, the record's
    verdict, stale parts, contrast, names without keys, devices no longer connected, numbered devices),
    `device_names::tests` (`a_device_is_listed_by_the_inventory_or_left_in_without_one`,
    `a_resources_device_is_named_without_its_key`), `ui_timeline` `the_seconds_record_gives_the_verdict_and_the_score_rows_in_both_themes`,
    `two_seconds_with_different_leaders_order_their_rows_differently`,
    `a_capped_second_gives_its_headroom_and_an_idle_one_no_rows_in_both_themes`,
    `past_the_raw_retention_the_rows_are_the_minutes_means`, `a_record_of_more_than_64_series_is_asked_in_parts`,
    `the_why_line_and_the_tags_come_from_the_record_in_both_themes`,
    `resources_without_a_score_are_not_listed_in_both_themes`,
    `explain_names_drives_by_their_device_and_leaves_out_unplugged_ones_in_both_themes`.
  - One "how long" row, a weak name in a label column and its value: the limiter's episode when one covers the
    second ("GPU episode" and "Explain episode", its span and length; the episode's own confidence, "sustained" (60 s
    or more), workload and tags, then "Same label:" with the run's span and "Labelled:" in its hover text; the
    episode of a limited second is its limiter's, none without one, and a second that is not limited has none,
    `timeline::limiter_episode_at`, BC-2958), else the run's span under its state's name ("Capped", "Idle", "Not
    limited", "Limited"; "Explain span"). The programs, "Explain top processes" ("Top processes by GPU use:
    game.exe 91 %"), stand under the row they come from: the episode's, else the session's.
  - "Session" ("Explain session": "Gaming, 11:05:00–11:42:59 (38 min 00 s)"; the limiter shares, and its programs
    when the episode's are listed, in its hover text), "Explain frame rates" under it ("142 fps median, 97 fps 1 %
    low").
  - "Explain status" while the answer is pending, failed or expired, or when the service could not read the second's
    stored process list (item 513: "The processes stored for this second cannot be read (the stored data is
    damaged): this second is explained from its label, episode and session."), some of its other measurements when
    the ticks of its 1 s block do not decode, or from a service before item 571 (item 528: "Some of the measurements
    stored for this second cannot be read (the stored data is damaged): this second is explained from its label,
    episode and session."; the others decode, and Measurements shows them), or the label
    that tells whether its process list was thinned away, when none is stored (item 528: "The label stored for this
    second cannot be read (the stored data is damaged), so Perfy cannot tell whether its processes were recorded:
    this second is explained from its episode and session."; the Timeline leaves an unreadable label out of its runs,
    item 514). "Explain note" for a second the service explained without the samples of some series, whose stored
    block does not decode (item 571, BC-3454; the answer's line "explained without <series>..."): "Some of the
    measurements stored for this second cannot be read (the stored data is damaged): Frame time p50 and 2 more series.
    "How Perfy decided" is recomputed without them, so it can differ from the label above, which Perfy computed with
    them." (the first series by its Measurements name, `timeline::explained_without`), then the fold as for any
    second (tests `a_second_explained_without_some_measurements_shows_the_trace_and_a_note_in_both_themes`,
    `a_second_explained_from_all_its_measurements_has_no_note`). Then the fold "How Perfy decided" (its
    line count and the start of the recompute in the header's hover text): "Explain warm-up" ("Warm-up: up to 5 min
    00 s of stored data before this second": the trace's first line counts the seconds read), the key of the trace's
    notation ("Explain trace key", weak, item 623, A-19, 2026-12-29, `timeline::TRACE_KEY`: "[PAL] PAL thresholds, [MS]
    Microsoft documentation, [G] Gregg's USE method, [P] Perfy default; S~ smoothed score; ramp a..b gives 0 at a and 1
    at b"; it wraps between its parts; the four tags are those of [analytics.md](analytics.md) §1, and a test compares
    them with the tags the trace's code writes; the conditions in brackets of a signal, "[Q >= 1]", and the check boxes
    of the idle gate, "[x]", are no tags and are left out; tests `timeline::tests`
    `the_trace_key_names_the_tags_the_code_writes`, `a_trace_holds_what_its_key_explains`; `ui_timeline`
    `the_opened_trace_has_the_key_of_its_notation_above_it_in_both_themes`), then the classifier's
    trace in local time (beside the lanes it scrolls in the
    height they leave, between 120 and 520 points; under them its box takes the page's view height, LE-17; a network
    adapter is named, "Network 0 = Wi-Fi", not by its shortened interface GUID; one the window does not name, not in the
    catalogue or sharing its 8 hex digits with another, reads "(unknown adapter)", DEC-218; any brace followed by 8 hex
    digits is taken with the hex digits, hyphens and dots after it and its closing brace: `{90d4b67a...}`, `{90d4b67a}`,
    a whole or cut GUID).

  Beside the lanes the panel's content is 338 points wide; under them at least about 540. Notes "N more runs,
  episodes or sessions are not shown" remain when the reply left some out. Tests: `ui_timeline`
  `a_click_on_a_segment_explains_its_run_episode_and_session_in_both_themes`,
  `the_rows_keep_the_hidden_fields_in_their_hover_texts`,
  `idle_and_capped_seconds_give_their_state_and_its_span_in_both_themes`,
  `the_explain_header_and_rows_fit_beside_and_under_the_lanes_in_both_themes` (layout faults at 1280 and 640
  points), `open_in_sessions_opens_the_session_or_the_span_in_both_themes`,
  `cursor_keys_step_by_run_and_episode_and_the_panel_follows_in_both_themes`, `many_runs_add_no_rows_to_the_page`.
- Labelled fields (DEC-128), one wording from `glossary::limit_phrase`, `confidence_phrase` and `with_confidence`: a
  hover or block shows one field per line ("17:50:00–17:50:59 (1 min 00 s)", "Workload: Compiling", "Limited by: CPU
  (single thread), high confidence (76 %)", "Tags: ..."); a single-line row (the cursor)
  gives the time, then joins its fields with " · " ("17:50:00: Compiling · Limited by: CPU (single thread), high
  confidence (76 %)"). States read "Not limited", "Not limited (idle)", "Capped by vsync"; the confidence always follows
  a comma as "high|medium|low confidence (n %)". The Explain panel has the lines Workload, Limited by and, when it is
  not the highest score, Reason. A second inside a gap shows one line, "Not recorded: no data from the Perfy service
  (not running, asleep, recording stopped or without sensors) · span (length)", in the cursor, the hover and Explain
  (which then shows only its heading, the "Measurements" button and that line); the wire
  carries no cause, except that a gap reaching into the current stop of recording reads "Not recorded: recording
  stopped in Settings since <date time>" (#88, §3.9). While a workload filter is on,
  that time is the filter's: the lane is "Filtered out" (neutral, with its own legend entry), the line reads
  "Filtered out (Compiling only): ..." and the period closes with "Filtered out: <length>" (H3-01, BC-1056). Test:
  `ui_timeline` `no_label_runs_the_limit_and_the_confidence_together_in_both_themes`,
  `a_workload_filter_draws_its_other_time_as_filtered_out_in_both_themes`.
- Not read (item 531, BC-132): a second no run covers that lies in a span whose stored labels the service could not
  read (a block that does not decode, in place or moved to quarantine; [ipc.md](ipc.md) §6.3 v10) is not a gap: the
  cursor, the hover and Explain show one line, "Not read: the stored labels of this block do not decode · span
  (length)" (the span's part within the gap), with or without a workload filter. A second of the same gap outside
  the span keeps the gap's line, naming only the gap's part between the spans that holds it (from the end of the span
  before it to the start of the span after it), as the lane draws it and the visible period counts it. In the Not
  recorded lane (Filtered out under a filter) its part is a solid grey fainter than a gap's hatch (the gap's grey at
  45 %), named "Not read" in the segment; the lane's hover adds that its "Not read" parts hold stored labels that do
  not decode, and the legend's State row has the entry "Not read" (its accessible text names the lane as shown,
  "Not recorded" or "Filtered out") while the answer holds such a span. Item 594: the gap's diagonal hatch is the
  Capped state's, so Bottlenecks' State row also has the entry "Not recorded" ("hatched, in the Not recorded lane";
  "Capped" reads "hatched, in the Limited by lane") without a workload filter, and Measurements' lanes legend has the
  row "Not recorded, not counted" (§3.2); the gap's pattern itself is not changed. Many short not-read spans differ
  between the pages on purpose: Bottlenecks, per second, draws each span as its own segment at least a point wide, so
  that spans of 1 s on a long range read as fine vertical stripes that show where each unread second lies (with a strip
  size, a strip is Not read only when most of its seconds without a run are not read, below), while Measurements'
  lanes item draws its lanes in columns one point wide (`context::by_column`): a column that holds a not-read second
  takes it, and touching columns of one fill are joined, so 1 s spans less than a point apart read as one solid "Not
  read" block, which summarises. Tests: `ui_timeline`
  `the_legend_names_the_colours_of_the_lanes_in_both_themes`, `ui_history_lanes`
  `the_legend_names_the_hatch_of_the_not_recorded_lane_in_both_themes`. A strip of the aggregated sizes is drawn so
  when most of its seconds without a run are not read, touching strips joined only when drawn alike, and its hover
  gives "Not recorded: n %" and "Not read: n %" apart; the shares of every strip are worked out from one split of the
  gaps by the spans (a 31-day answer at the wire's caps, 4 096 runs and 256 spans in 5 min strips: 0.05 s in the test
  profile, against 15 s before). The visible period closes with "· Not read: <length>" after the gaps, which no
  longer count those seconds. When the service left out older spans past its cap of 256, a row under the lanes
  ("Not-read spans left out") says "N older spans of stored labels that do not decode are not shown: their seconds
  are drawn as gaps. Choose a shorter range to see them." Measurements' lanes item (§3.2) words and draws them the
  same and says the same under its lanes. A service of protocol 9 or older sends no span: those seconds keep the
  gap's line, with no error. Tests: `ui_timeline` `a_second_not_read_is_worded_not_read_in_both_themes`,
  `a_second_beside_a_not_read_span_names_only_the_gap_part_in_both_themes`,
  `a_not_read_span_under_a_workload_filter_is_worded_not_read_in_both_themes`,
  `a_bin_hovers_its_not_recorded_and_not_read_shares_apart_in_both_themes`,
  `not_read_spans_left_out_are_named_in_both_themes`,
  `an_older_service_keeps_the_gap_words_without_an_error_in_both_themes`,
  `hostile_not_read_spans_keep_bottlenecks_drawing`; `ui_history_lanes`
  `a_second_not_read_is_worded_not_read_on_the_lanes_in_both_themes`,
  `hostile_not_read_spans_keep_the_lanes_and_the_charts_drawing`; `timeline::tests`
  `the_not_recorded_lane_draws_mostly_not_read_bins_apart_from_gaps`,
  `the_lane_of_a_month_with_many_not_read_spans_is_built_within_its_bound`.
- Not stored yet (item 618, BC-3789): the classifier labels a second about 3 s after it and the service reads the
  labels the writer has committed (every 5 s), so that a range asked at the live edge ends in seconds no run covers.
  When the answer arrives, the window takes that end from the classifier's live label (`label.state` on `sys`, whose
  15-minute ring it already receives; no wire change, `timeline::cache::pending_from`): while that label is no older
  than the top bar's staleness (5 s), the end starts at the first second after the last run (and the last not-read span)
  that the live labels hold, at most 30 s before the latest one (under a workload filter, after the latest live label).
  Seconds after the last run that the live labels do not hold stay a gap, and with a stale label the whole end is a gap.
  That end is neither hatched nor counted in "Not recorded" (no strip of the aggregated sizes covers it); the cursor,
  the hover and Explain read "Not stored yet: Perfy labels and stores each second a few seconds after it. This page
  will ask for these seconds again once Perfy has labelled the end of this range, and will show those still missing
  then as Not recorded · span (length)", on Bottlenecks and in Measurements' lanes item. The Timeline cache asks such
  an answer once more when the latest live label is 7 s past its range (the stage interval and 2 s), or when the label
  goes stale; the answer of that ask has no pending end and is not asked again, so the seconds it still lacks are gaps
  (review 618), and the score lanes are asked again with it. A failed ask once more keeps the answer it would have
  replaced, without its pending end. Tests: `timeline::live_edge_tests`, `timeline::cache::tests`
  `a_pending_end_is_asked_once_more_once_labelled` and the `pending_from` cases, `timeline::score_lanes_tests`
  `the_answer_of_a_pending_end_asks_the_scores_again`.
- Visible period (DEC-128): a block under the lanes, each line its own node: the heading "Visible period (<length>)",
  or "Visible period (<length>, <labelled time> labelled)" when fewer seconds are labelled, since the workloads'
  shares are of the labelled time (item 623, A-07): "labelled and read" when some stored labels were not read
  (their seconds were labelled, and the closing line counts them as "Not read"), and "<time> of <workload>" under a
  workload filter, whose other seconds are labelled but filtered out; one sub-heading per workload by time ("Gaming · 1 h 00 min (62 %)"), under it one row per limiter or state by
  share ("Limited by GPU · 93 %", "Not limited", "Not limited (idle)", "Capped by vsync") with a small bar, and the
  closing line "19 episodes · Not recorded: 2 gaps (3 min 00 s)". Every share above zero has its row, rounded by the
  rule "Shares" of §3: the workloads add up to 100 %, so do the rows of each, and a share that rounds to zero reads
  "under 1 %" (item 623, A-08; LUI-39 left it out; item 470: three rows were kept and the others dropped without a
  count). A session's line
  and hover text name its three largest limiters and count the others ("Limited by: GPU 62 %, CPU 13 %, Disk 2 %
  of the time, and 2 more"). Test: `ui_timeline`
  `the_visible_period_is_a_block_of_headings_rows_and_a_gap_line_in_both_themes`.
- Bottlenecks colours (DEC-130): the Limited by lane, its strips, the resource lanes and the visible period's bars are
  coloured by resource family, five hues from the chart palette (`palette::Family`): CPU blue (CPU single thread
  the second shade), GPU and VRAM orange (VRAM the second shade), memory and commit bluish green (commit the
  second shade), disk reddish purple, network vermillion. The second shade moves toward white on the dark theme
  and toward black on the light one. Not limited, idle and capped stay neutral (light, faint, hatched). The
  workload lane (LC-17, reported 2026-10-15: one grey for every workload was unclear) gives each workload its own
  muted colour of another family than the resource hues (`palette::workload`, the one table of workload colours:
  VR violet, Gaming teal, Compiling olive, Local AI sand, Virtual machine slate, Media mauve, General use sage,
  Rendering plum, DEC-172),
  with the workload name in the bar (black or white ink, at least 4.5:1, also at the lowest confidence shading); a
  second without a workload stays the lane's background. Touching runs (or strips) of one workload drawn alike are one
  segment, named once, as in Measurements' lanes item (item 313, `lanes::merge_touching`; before, ten minutes of
  Compiling with six limiter changes could read "Compiling" six times): the Limited by lane keeps one segment per run,
  and with "Shade by confidence" on, runs of another confidence have another fill and stay apart. Hovering a merged
  segment per second gives the stretch in the workload line, "Workload: Compiling, 13:00:00–13:10:00 (10 min 00 s)",
  after the run's own span; with a strip size, after the strip's span and shares, the line "Mostly Compiling,
  13:00–15:00 (2 h 00 min)" (tests: `timeline` `touching_runs_of_one_workload_are_one_workload_segment`,
  `shaded_runs_of_another_confidence_keep_their_workload_segments`, `a_gap_keeps_a_workload_segment_either_side`,
  `touching_bins_of_one_workload_are_one_workload_segment`, `the_workload_hover_gives_the_stretch_and_the_run`,
  `the_workload_hover_of_a_bin_gives_its_stretch`;
  `ui_timeline` `touching_runs_of_one_workload_hover_as_one_stretch_in_both_themes`,
  `touching_bins_of_one_workload_hover_their_stretch_in_both_themes`,
  `shaded_runs_of_another_confidence_hover_alone_in_both_themes`, `a_gap_keeps_two_workload_stretches_in_both_themes`).
  The legend's first row names the workloads of the
  visible range and "No workload"; the next lists the families, the states and, while Details draws the resource
  lanes, their roles: "Dominant", "On" and "Not saturated" (item 318, LEGEND-OFF: the word Explain gives the same
  state, `scores::NOT_SATURATED`, also in a resource lane's hover text, "empty while it is not saturated"; it read
  "Off", and the roles were listed with Details off, without the lanes they describe). Tests: `ui_timeline`
  `the_resource_lanes_legend_says_not_saturated_and_only_with_details_in_both_themes`,
  `the_legend_names_the_colours_of_the_lanes_in_both_themes`; `palette`
  `the_family_colours_stay_apart_contrast_and_avoid_the_status_hues`
  (colour-vision simulation, contrast against the plot, status hues), `timeline` `lane_colours_follow_the_resource_family`.
- Score lanes (item 283, SCORE-LANES, `timeline/score_lanes.rs`): with "Details" on, one heat lane per resource of the
  stored saturation score (`label.score.*`), "GPU score", "VRAM score", ..., in the catalogue order of the Saturation
  rows, after the resource lanes and before the tag lanes. They are read with `QuerySeries` over the range shown
  (requests of at most 64 series, one column per point of the plot and at most one per second up to 6 h, per minute
  beyond: the Timeline's own resolution), asked again when the range or the columns change, and after "Refresh" or F5
  and on a new connection, also over an unchanged range, once the Timeline answer they bring is shown (item 310,
  BC-221: before, a range asked or answered last was not asked again, and the lanes kept the scores of before). The
  workload filter, which the scores do not depend on, asks nothing, and nothing is asked while the service is not
  connected; with Details off nothing is asked. Each column takes the resource's family colour (DEC-130), more opaque
  the higher its highest score (in tenths; touching columns of one level are one segment); a column without a finite
  value or under 0.05 is not drawn, a score out of 0-1 is clamped. A lane is named as the resource's Saturation row
  (item 302, BC-2999: "Disk D: (HDD) score", never the entity key), its full name in the hover text; a device the
  inventory no longer lists has no lane (BC-2952). A resource with no value of 0.05 or more over the range has no lane.
  The lane's name has the meaning on hover ("saturation score, 0 to 1 (not a utilisation), the highest of each column;
  darker is higher"); hovering a lane names the value under the pointer first ("GPU score: 0.97", or "GPU score: highest
  0.97 over 13:30:00–13:30:04" for a longer column). The legend adds "Score lanes: Low score, Score 1" while they are
  drawn. The text equivalent is the lane names and the Explain panel's Saturation rows of the second explained. A failed
  read says so in one line ("Bottlenecks scores status") and the other lanes stay; the refused range is asked again 2 s
  later, then after a wait that doubles at each refusal that follows, at most a minute, until an answer; another range
  is asked at once (BC-91, item 297: before, a range refused while no earlier answer was kept was asked again at each
  answer, as fast as the service refused it). The gallery's scene `timeline-full-details` shows them. Tests:
  `timeline::score_lanes::tests` (`a_refused_key_waits_before_it_is_asked_again`,
  `a_refresh_or_a_new_connection_asks_the_scores_of_the_same_range_again`); `ui_timeline`
  `score_lanes_appear_with_details_on_only_in_both_themes`, `a_score_lane_names_its_value_on_hover`,
  `absurd_or_absent_scores_keep_the_page_rendering`,
  `score_lanes_name_drives_by_their_device_and_leave_out_unplugged_ones_in_both_themes`,
  `a_refused_score_query_is_not_asked_again_at_every_frame_in_both_themes`,
  `refresh_asks_the_score_lanes_again_on_an_unchanged_range_in_both_themes`,
  `the_workload_filter_asks_the_score_lanes_nothing_in_both_themes`,
  `the_workload_filter_keeps_the_wait_of_a_refused_score_range_in_both_themes`.
- Strip selector (TL-AGG): "Per second", "1 min", "5 min", "30 min" under the range bar. "Per second" asks the service
  per second and is offered for ranges up to 6 h (disabled, with the reason as hover text, beyond); the default is per
  second up to 6 h, else 1 min, and the choice is kept for the session only. The other sizes ask per minute; 5 and
  30 min aggregate the minutes in the UI into bins aligned to the local clock, the same bins on every lane of the
  default set (TL-AGG-ALL; "Per second" keeps the exact runs on all of them). A strip of the limiter lane shows the
  limiter with the most recorded seconds in the bin (ties: the resource order, then idle, not limited, capped),
  shaded by its share of them while "Shade by confidence" is on; hovering it lists the breakdown one field per line
  ("Limited by: GPU 62 %, CPU (single thread) 25 %", "Not limited: 13 %"). A strip of the Workload lane shows the
  workload with the most recorded seconds (ties: the workload filter's order, "No workload" last), shaded by its share
  under the same check box; a bin led by "No workload" stays the lane's background; the hover reads
  "Workload: Gaming 80 %, No workload 20 %". The Not recorded lane (Filtered out under a workload filter) marks a bin
  when more than half of its seconds are not recorded (the bin's length less the seconds its runs record; touching
  bins are one span), and its hover reads "Not recorded: 80 %" ("0 %" on a bin recorded whole, "under 1 %" for a gap
  that rounds to zero). The shares of each hover follow the rule "Shares" of §3. A click on a bin of
  any of these lanes selects the bin's first second for Explain. The Details lanes (resources, tags, Events) and the
  AI phase lane keep the runs of the answer. Tests: `timeline` `every_lane_is_aggregated_into_bins`,
  `the_bins_give_the_shares_of_the_workloads_and_of_the_unrecorded_seconds`, `per_second_keeps_the_exact_runs_on_every_lane`;
  `ui_timeline` `every_lane_hovers_its_bin_with_shares_in_both_themes`,
  `a_click_on_a_bin_of_any_lane_selects_its_first_second_in_both_themes`.

### 3.4 Sessions & events (M6b; annotations M7b)

- Workload sessions → episodes → events. Session summaries: duration, limiter shares, peaks, top processes, fps p50 /
  p1 for games.
- Events: change events (driver, BIOS, memory speed, BAR, …), annotations, runs and marks, sleep and wake,
  clock steps, a full disk and data set aside; throttling shows in a session's episodes.
- Implemented (SESSIONS-PAGE, wire v4 `Sessions`, ipc.md §6.3; `pages/sessions.rs`): range "24 h", "7 days" (the
  default) or "30 days" ending now, or the range an evidence link opened ("Advice window", or "Bottlenecks selection"
  from Bottlenecks), a workload filter as the Bottlenecks', Refresh (F5); the side-bar entry is enabled (Ctrl+4).
  Sessions newest first, each a collapsible
  one-line heading ("Gaming · 2026-10-03 18:02:00–19:40:59 · 1 h 38 min · Limited by: GPU 62 % of the time", cut with an
  ellipsis when wider than the page, LV-05); one open at a time,
  showing labelled fields (Time, States in the DEC-128 words, Limited by, "Came close to the limit:" (each resource
  whose highest score reached 0.6, "high", or 0.9, "at its limit"), Top CPU time, Frame rate median and 1 % low, and
  for a Rendering session "Rendered on: graphics card N %, processor N %", DEC-172), the events of its span and its
  episodes, asked
  when it opens as a `Timeline` per minute over its span (throttling shows as an episode's tags in words: "CPU at
  its temperature limit", "NVMe drive throttling"). Then the events of the range, newest first (changes, annotations,
  runs and marks, sleep and wake, clock steps, a full disk, data set aside), the changes of one second grouped per
  device as on Advice and Compare (LE-20, decisions U34 A and U24 a: one display unplug is "Display ...
  removed: ..." and the count's row, not one line per inventory key), and lines counting the shorter sessions
  and less important events the reply left out. Over protocol 3 the page shows the "older service" sentence.
  Refresh and F5 ask the open session's episodes and energy again; what the page showed of them stays drawn until
  the new answer or error replaces it (BC-3433, item 555; before, they read "Loading the episodes from the service"
  and "Energy (estimated): loading"), an energy answer from a coarser tier included, which is asked again in wider
  columns meanwhile. An answer to a request sent before the refresh is not taken.
  Tests: `tests/ui_sessions.rs` (both themes), the hostile battery (`hostile::sessions`, `ui_faults`);
  `ui_sessions` `refresh_and_f5_keep_the_open_sessions_episodes_and_energy_until_the_new_answers_in_both_themes`,
  `an_error_after_refresh_replaces_the_open_sessions_episodes_and_energy_in_both_themes`; `sessions::tests`
  `an_answer_asked_before_a_refresh_is_not_taken`,
  `a_coarser_energy_answer_after_a_refresh_keeps_the_shown_energy_until_the_wider_answer`.
- Energy per session (DEC-144, [sensors.md](sensors.md) §17): an opened session also asks one `QuerySeriesMeans` of
  the estimate's inputs over its span (at most 1 024 columns, `power::Grid`; asked again in columns at least one
  bucket wide when the answer comes from a coarser tier, as on Measurements) and shows "Energy (estimated): 0.42 kWh,
  about 0.13 EUR, mean 390 W at the wall (covers 1 h 05 min)" (the mean is the energy over the covered time), with
  "; none for 10 s: <reason>" for time without an
  estimate, "none for this session: <reason>" when no column has one, and "choose your power supply in Settings to
  see it" while none is set. Tests: `tests/ui_power.rs`.
- Not built: temperature-threshold and stability-watch events (no such record exists yet), service restarts and
  sensor gaps other than sleep, clock steps and a full disk (the collector does not record its own starts and
  stops), adding an annotation from the page.

### 3.5 Compare (skeleton M5, statistics M7b)

- Three modes: "Before / after a change" (the two sides of a change event), "Runs of a label" (`perfy run`) and "Two
  periods"; each side is 15 min, 1 h, 24 h (the default), 7 days or 30 days, with a workload filter ("Sessions:",
  except for a label). Per metric (fps median and 1 % low, wall time, CPU time, CPU and GPU temperature, CPU power,
  unit length) the means with bootstrap 95 % confidence intervals over the units, then the limiter shares and a "not
  comparable" warning ([advisor.md](advisor.md) §7).
- A typed start (`yyyy-MM-dd HH:mm`, local time) must fall in the years 2000 to 2199 (UTC), the times the service
  accepts; the page refuses another year in words and disables the button before anything is sent (H3-04, BC-1090).
  A must also start at most 20 years before B ends (`perfy_wire::advice::MAX_COMPARE_SPAN_US`, the service's bound,
  item 330): the page refuses an earlier A start in the same way ("A must start at most 20 years before B ends:
  choose a later A start"). A refusal by the service reads on every page as what the page could not do plus the
  service's sentence (`SourceError::page_text`), never as the protocol's code name (BC-1057).
- A change anchor (the changes of one second) names what can affect performance first (`glossary::performance_change`:
  BIOS, CPU, X3D, memory, page file, GPU, display, power plan, VBS, WSL), then the other changes of the machine (the
  drive and adapter counts), at most four, "and n more", and counts the minor ones ("and 3 minor changes": agent
  facts, list positions, adapter names); an identifier change (`net.N.entity`, a GUID key) is never shown (LC-05,
  BC-320). The default is the latest anchor of the last 30 days with a change that can affect performance, so a USB
  stick or a VPN adapter alone is no default. The chosen change wraps in its box instead of being cut. A change of
  minor churn only (an agent restart, adapters renumbered) is left out of the list unless "Show minor changes" is
  ticked (DEC-134 P2 A; offered only when there is one, not kept between sessions); the chosen change stays
  listed.
- A change reads with its share of A ("−26 s (−8.6 %)"), except a temperature change, whose zero is arbitrary
  ("−19.3 °C", LE-18). Each side's limiter shares list only that side's limiters: one without a second on one side is
  left out of that side, one that rounds to zero reads "under 0.1 %" (the rule "Shares" of §3), and a side without any
  reads "none".

### 3.6 Components (D15, DEC-134 P6 B, DEC-212)

The one page about the hardware (DEC-212, item 277): what is in this PC, how each part is doing now and what Perfy
reads of it. It took over the Hardware support card (§3.8.1), the vendor runtimes and drivers and the sources that
differ from Sensors & coverage, which is no longer a page (its technical cards are on About, §3.8). Code:
`pages/components.rs` (the page, the live tables), `pages/components/row.rs` (the painted row),
`pages/components/values.rs` (the key values), `pages/components/reads.rs` (What Perfy reads).

- **Summary line** on top (`Components summary`): "8 components · Perfy reads 7 fully · BIOS and board partial",
  then "off: ..." and "not checked now: ..." when some are; the count is of the rows with a support state other than
  None. Before the first status, "Not checked now: BIOS and board, CPU, ...". While disconnected the line "Not
  connected: these states come from the last status the service sent." (or "... no status received from the service
  yet.", BC-2855) stands above it, and "Inventory taken <date>" (or what the page waits for) above both.
- **Rows** (layout L1, the pattern of the Advice page's rows, DEC-210), one per component in this order: BIOS and
  board, CPU, Memory, GPU, Display, Frame timing, Storage, Network, Battery, Cooling, OS, Other. A row is drawn when its
  inventory group has facts, it has live values, or its support state is other than None; the Battery row only with the
  battery facts (`battery.count` above 0 or a `battery.source`, DEC-168) or a state other than Not checked, so a desktop
  has none. A row
  is one painted button (`Component: <name>`, expanded or collapsed) whose height follows the number of its lines, not
  their texts: the component's icon in a
  column of fixed width, its name (semibold), the device in the weak colour (`ui::support`'s device, else the
  display's name or the Windows edition and version; cut, whole in the hover text), the support chip at the right
  before the chevron; under them the key live values (`<name> values`); for a Partial or Not supported component its
  first limitation line (`<name> limitation`, in the text colour; for an Off component its first off line, weak); for
  a Not checked component, while its row is closed, why (`<name> reason`, weak; below).
  Each line is cut with an ellipsis to the row's width, so that a value gaining a digit never moves a row (BC-600).
- **Why a row is Not checked** (item 623, R-B-15, 2026-12-29; `support::Row::why_not_checked`): one short line, made
  with the line of What Perfy reads that says it in full, so the two never differ: "Not read now: the Perfy agent is
  not running in this session.", or "Partly read now: ..." while the row shows a current value, closed or open (the
  GPU's load by Windows' counters, the board's fans under Cooling): by the test of its key values
  (`components::current`), not by the state of a source, since a Degraded source may give every value or none, and an Ok
  one may have stopped (`values::shows_a_value`). The open row's line of a Degraded source follows its values the same
  way ("...: partly read now." or "...: not read now.", `support::degraded_values`); the hardware report, made without
  live data, says "partly read now". The reason is the first sentence of the first passing state's cause, with Perfy's
  reading as its subject where the sentence says "It" (`source_names::reading`: "Not read now: Perfy's reading of the network
  adapters stopped responding; Perfy retries
  it."), never the device, its driver or a part of Windows, which did not fail (review of item 623: "Network adapters
  failed unexpectedly"; `support::tests` `no_closed_rows_reason_says_that_a_device_or_its_driver_failed`); before the
  first status "Not
  known yet: waiting for the service's status.", without an inventory "Not known yet: the service has not sent an
  inventory.", for a source that an older service does not have "Not known: this version of the service does not report
  ..."; no line when nothing known says why. Opened, the row leaves it to What Perfy reads. Before, the closed row gave
  no reason. Tests: `support::tests` `a_not_checked_component_says_why_in_one_short_line`,
  `the_line_of_a_degraded_source_follows_its_values`,
  `a_not_checked_component_says_what_it_waits_for_or_what_is_not_reported`,
  `every_cause_of_a_not_checked_component_gives_one_sentence_of_its_open_row`; `ui_support`
  `a_not_checked_row_says_why_until_it_is_open_in_both_themes`,
  `a_not_checked_row_is_partly_read_only_beside_a_current_value_in_both_themes`,
  `a_not_checked_row_in_another_session_names_that_sessions_cause_in_both_themes`,
  `a_closed_row_waits_for_the_services_status_in_both_themes`.
- **Chips** (`components::chip`, named `<support name> support`, value the state word): Partial and Not supported in
  the warning tone, Supported, Off and Not checked neutral; None (no such device) has no chip. Only a limitation
  draws attention.
- **Key values** (`components::values`, the rules of Now, LC-02; a dash for a missing value, the whole line a dash
  while the window shows no live values, DEC-119): CPU "Load 23 % · Tctl 74.0 °C" (the package temperature where there
  is no Tctl), GPU "Load · Hotspot · VRAM used / total", Memory "Used 27.6 / 63.4 GiB · Commit 57 %", Frame timing
  the frame rate and the p99 frame time ("No capture" without a game), Storage the followed drive's value as on
  Now's tile ("Active time 3 %" or "Read and write 38.5 MB/s", DEC-182) and its latency, Network "Received ... · sent
  ...", BIOS and board "Hottest sensor 61.1 °C" (named inputs only), Cooling "Coolant 34.8 °C · Fastest fan 1 566 rpm",
  Battery "Charge 85 %". CPU, GPU, Memory, Frame timing, Storage and Network take them from Now's tiles
  (`now::tiles`, read from Now's kept strip once per pass, item 515, section 1), so both pages show the same figures,
  a value that is not current with its age and in the weak colour as on the tile ("Load 68.9 %, 21 s old · Hotspot
  80.9 °C, 21 s old", item 343; the separators keep the text colour); the board, cooling and battery values are the
  highest current reading. Display, OS and Other have no values line.
- **Open row**: a click opens the row in place, indented under its name, with three sections in this order, each
  headed in bold (`<name>: Details`, `<name>: Live values`, `<name>: What Perfy reads`), and a line under it:
  - Details: the inventory facts of its group (`sensors::inventory_rows`), or "The inventory lists nothing for this
    component." Each row's hover text and accessible description are its raw `key = value` lines (UIR-41), every key
    kept, an identifier's value in words (DEC-218): an adapter's interface GUID reads `net.0.entity = (interface
    identifier)` (`glossary::identifier_value`; it read `net/{65616a6e…}`), and a braced GUID inside any other value
    "(identifier)" (`glossary::inventory_value`). The adapters' rows are numbered by their places among the
    catalogue's adapters, as their live values below and every other page number them, those the catalogue does not
    hold after them (`sensors::inventory_groups_with`, BC-3041; the inventory's order, by GUID, gave "Network adapter
    1" to another adapter than its live values). Under Storage's rows, for a model the inventory lists two or more
    times while the catalogue numbers its drives, one weak line, "Storage drives of one model": "Which of
    <model> #1 and #2 holds which drive letters is not known: the inventory reads no serial number."
    (`components::unmatched_text`, review m1: the rows "Disk 1" and "Disk 2" are the inventory's, by letter, and
    cannot be matched to the numbers the live values and every other page give).
  - Live values: the name, latest value and the 15-minute minimum and maximum, in fixed-width cells under
    right-aligned headings (a dash for a state code or a process id, which have no range, as on Now and in
    Measurements' legend, LV-09); a latest value that is not current reads with its age in the weak colour, as on
    Now ("196.6 W, 21 s old", UIR-07, item 343). LV-05 (option B): a table keeps its Min and Max columns while its names (up to 280
    points of them) fit beside them; below that width it shows the name and the value only, the range in the name's
    hover text, and a name that still does not fit ends with an ellipsis. CPU shows the package and CCD series (cores
    and logical processors stay with the CPU card and the heat strip), GPU all but the two largest memory holders
    (the AI card's), Frame timing PresentMon's series, Cooling the cooler and the board's fans. Storage starts with
    one health line per drive: a non-zero NVMe critical warning (failure for degraded reliability or read-only media)
    or a lifetime error counter that grew over the 15 minutes shows a dot and the cause; a drive that reports health
    and shows none says so, in neutral. Each line starts with its drive ("WDC WD80EAZZ-00BKLB0: no warning, ..."),
    so that two drives never read the same line (LE-23; two drives of one model by their numbers among the
    catalogue's drives of that model, "<model> #2 (NVMe)", as every page names them, BC-3041). Without
    any: "No live values."
  - What Perfy reads (`components::reads`): the component's Hardware support lines (§3.8.1, `<support name> support,
    line N`; "Perfy reads everything it has for this component." when Supported without a line) and its "Why?"
    (the lesson of Know your PC, DEC-157); the sources its rule asks (`support::Row::sources`, those the status
    lists), each with its status dot, display name and id, status word (`<support name>: <id> status`), its reason
    (`<support name>: <id> reason`; for a safety stop the explanation, the command with "Copy the command" and the
    broker's detail, DEC-166, named `<support name>: <id> ...`) and "Show in Sources", which opens About at the
    source's row of the Sources table; the vendor runtimes and drivers this window checks (`sensors::runtime_rows`,
    "Checking" while the check runs, "Check again"): the GPU has AMD's runtimes and NVIDIA's nvml.dll, BIOS and board
    the PawnIO device; and the sources that differ (DEC-127) for a quantity of the component, by its domain. Display,
    OS and Other read "Perfy reads what Windows reports of this component in the inventory; it has no sensor for it."
- **Open state**: kept in ui.toml, `[sections] component_<key> = true|false` (`component_cpu`,
  `component_bios_and_board`, ...), written at each click; closed by default. Not the Advice page's session-only
  open rows: a user who keeps the CPU open finds it open again.
- **Frame timing** (PresentMon) is a row of its own, after Display, not part of GPU: it is not an inventory group,
  but the support assessment judges it as a component with its own state and limitation ("not installed" is a
  component of Perfy's setup, not of the GPU), and Now's Hardware support line names it ("Frame timing partial"), so
  that line needs a row to lead to; under GPU its Partial would have made the GPU read Partial with a working GPU.
- **Entry points**: Now's Hardware support line ("Show hardware support") opens Components with the rows of every
  Partial or Not supported component open, scrolled to the first; Now's off notice ("How to turn it back on",
  "Details") opens the rows of every component whose rule asks the source open, scrolled to What Perfy reads of the
  source's home component (`support::home`: PawnIO the board sensors, opened with the CPU and the memory where it
  reads them; the Ryzen Master SDK the CPU), where the PawnIO line holds the command and "Show in Sources" leads to
  About's row (`components::reveal`, `reveal_source`). A ui.toml whose page is the retired key `sensors` opens
  Components.
- **Report**: the page ends with the Hardware support card: "Copy the report", the invitation and "Save the report"
  (§3.8.1).
- The live values follow Now's rules (LC-02): a board input without a name that read exactly 0 over its 15 minutes
  is unconnected and not shown (BC-286), a series the service collects nothing for now has no row (BC-2000), and the
  board inputs without a name in the board's profile are collapsed under "Unidentified inputs (not checked)". Rows
  are ordered by their labels with numbers compared as numbers ("temp2" before "temp10").
- The live values of a source that is off (DEC-166) without a recent value are one weak line per source in each
  row, "Not read while PawnIO is off." under "Live values", instead of a row of dashes per series.
- The value columns of a live table are as wide as the widest of the unit's ordinary texts, the headings and the
  texts the table shows, up to 16 characters, and never narrower than in an earlier frame (LC-10, BC-2001), so that
  "1 533 790 /s" is whole and the minimum and maximum keep their gap. The ordinary widths (`widgets::live`) cover
  seven-digit rates for system calls, context switches, page faults, repurposed pages and NVMe operations, and
  storage rates up to 99 999.9 MB/s, on every page.
- The page file is one row of the Memory facts (LC-19): "Page file: managed by Windows on all drives; in use:
  C:\pagefile.sys", "custom size: D:\pagefile.sys 4 096 to 8 192 MB; ...", "size managed by Windows: C:\pagefile.sys"
  or "none" (`pagefile.mode`, `pagefile.config` and `pagefile.files`, which were three rows; the keys stay in the
  row's hover text).
- Battery (DEC-168) holds the `battery.*` facts ("Battery 1": name, maker, kind, chemistry, design capacity;
  "Batteries"; the battery error) and no live table (the battery series stay in Measurements' "Power and battery";
  its charge is the row's key value); it exists only when `battery.count` is a whole number above 0 or `battery.source`
  is not empty (`sensors::has_battery`); otherwise the battery facts stay in Other. The chassis, the lid and Modern
  Standby stay in BIOS and board and OS.
- Everything is on the wire already: no collector or wire change. The page draws with no connection, no inventory,
  no status, no series, unknown source codes and absurd values.
- Tests: `ui_components` (facts, live values, health, battery, narrow tables, faults, with every row open),
  `ui_support` (the chips, the summary, the reasons, the sections in order, the open state in ui.toml, the retired
  key, hostile statuses with every row open, Now's line), `ui_off` (the off notice lands at What Perfy reads, the link
  to About), `ui_widths` `components_with_every_row_open_fits_the_narrowest_window`, unit tests in
  `pages::components`.
- Not built, left to a later item: the memory slot table (rated profile from the part number against the configured
  speed, with the stability watch of Advice D2) and the heat strip on the page.

### 3.7 Advice (M7b)

Layout (252 ADVICE-PAGE, DEC-210, DEC-203, DEC-207; `pages::advice`, `pages::advice::groups`, `pages::advice::row`):
one ranked list of what to act on, the rest in collapsed groups below it. Chosen over a list with a detail pane and
over per-section summary cards.

- **Header**: one line, "5 to act on · computed 3 min ago, at 14:00:00 · Refresh". The count is the list's (the hover
  text says how it is ordered); the age is measured on the wall clock (ADVICE-BG) and an answer older than 75 min is led
  by a warning dot, its text plain (LA-06). Refresh asks for the advice as of now (LC-06); its hover text names what it
  reads again (the power plan, the V-Cache service and driver, the page file and the PATH folders; the other facts
  come from the last inventory), and while the new answer is computed a line says "Computing the advice again; the
  advice below is the previous one" (T5-04). Under it, while the service relabels the stored seconds, the relabel
  notice (LD-05), and with a decimal comma the note that the collector's texts use a decimal point (UIF-46).
- **Items to act on**: Alert, then Advised, from every section (the setup checks, each workload, the cross-workload
  items) in one list: within a state the cheapest cost class first, then by score, an unscored item (a setup check)
  before the scored ones of its cost class, the answer's order for ties (`groups::ranked`). An early signal is not
  to act on (DEC-203): `to_act_on`, the header's count, the chips and the side-bar badge count Alert and Advised only.
  An empty list reads "Nothing to act on now", or "Nothing else to act on now; 2 declined items are under Declined"
  when items to act on were declined (T5-02: the answer's window is always the last 30 days whatever the store
  holds, and the setup checks read the current inventory, so the line names no period). While the store holds less
  than the 30 days the workload rules read (D-20, item 393; `lookback::WORKLOAD_DAYS`), a second line says how long
  Perfy has recorded, so that an empty list on a new install does not read as a clean bill of health: "Perfy has
  recorded for 3 days so far; workload advice needs more days of use." ("1 day"), under a day "Perfy has recorded
  for less than a day so far; workload advice needs a few days of use.", and with a history size that keeps fewer days
  than that (also while the recorded span is not known) "The history size in Settings keeps 1 week; workload advice
  looks at the last 30 days." The days
  are whole days from the store's oldest samples (the service's `HistorySpan`, protocol 8: the oldest raw sample when
  it lies within a day of the oldest minute rollup, which is dated by its UTC day; not the history tier, which holds
  the System-log events the first read imports from the 30 days before the install, item 633) to the later of the
  advice's evaluation and the span's own time. The page asks for the span once per connection while its list or its
  change list is empty, or no workload has data, and the window holds none (Settings asks for it while it
  is shown; one store-wide read per connection, item 219's review L2); without a span (an older service, an error) the
  empty list keeps its first line, and the history-size line when that applies. The count's hover text says how the list
  is ordered, the setup checks
  (unscored) before the workload items at the same cost (T5-03).
- **Chips** above the list: "Show: All (5) Setup (2) Gaming (2) Across workloads (1)", one per section with an item to
  act on, each with its count (an option row: one Tab stop, Left and Right choose). They filter the list only; no
  chips when the items are all in one section. With All the rows name their section next to their cost ("Gaming ·
  Free"); under a section's chip the cost alone.
- **Rows**: one compact row per item, two lines whatever the width: the state marker (shape and colour of the state,
  BC-480; the state's name as hover text and accessible value: "Not enough data" for Insufficient evidence, as its
  group, and "For information" for an Ok item in that group, T5-10, T5-11), the title (a check of a rule other than
  its day-0 check is named after it, "BIOS update, checks after the update", "Memory profile (EXPO), stability
  watch", T5-09), the cost at the right ("Free", "Medium cost") with a chevron, and under them the one-line finding:
  the first sentence of the item's summary, for every row (D-19, item 393: it says what was found; until then
  DEC-210 lifted the `cause` and `when` evidence lines, DEC-206, into it when the item had them, and their shares
  read unexplained without the summary). The cause and episodes are shown in the open row only; the "All good" and
  "Not enough data" lines and `perfy report`'s short lists take the same finding. Each line is cut with an ellipsis
  to the row's width, the whole text in its hover text and accessible value (its UTC times, and those of the open
  row's cause, episodes and evidence, in the page's local time, T5-24), so a row's height never depends on its texts
  (BC-766). The row is one button named by the title, with its expanded state; a click opens
  it in place and several rows can be open. An open row shows each thing once, with light structure and no extra
  frames: its second line becomes the item's summary, wrapped, in the text colour (the one-line finding is not
  repeated); then "Based on <data period>" for a telemetry item in the weak colour; then label and value lines in
  two columns, the labels in the weak colour as wide as the widest: "Cause" and "When" (DEC-206), "Do first" (LC-08,
  T5-15: the items it follows by their titles, a setup check outside the answer by its check's title, "D4" is
  "Commit pressure"; each a link when the item is on the page, which opens its row and its group, brings back the
  chips' All and scrolls to it) and, for a waiting item, "Missing inputs" (the technical list, joined by "; ", not
  repeated as a collapsed list; T5-06); then a small weak label "What to do" over the numbered steps, the purchase
  ("Purchase, high cost, only if the limit remains after the free fixes: <what>", "Purchase, high cost, after Memory
  profile (EXPO): ...", T5-13) and "Possible gain: ..." (T5-14; REL-F04, 2026-11-22: "Upper bound of the gain" called
  estimates upper bounds, and the text now says which kind of figure it gives; the report's line reads the same); the
  notes in the weak colour without a
  prefix; the evidence (other than the cause and episodes, its sources in words, T5-29), sources and missing inputs
  as collapsed lists ("Evidence (3)", named "Evidence of BIOS update (3)"); and last a row of "Decline", "Why?"
  (DEC-157), "Show in Measurements" and "Show sessions" that wraps, with the cost and confidence at its right in the
  weak colour ("Free, confidence high", "Medium cost, confidence high"; no confidence for an item that concludes
  nothing, T5-07; severity only when Critical; LUI-44), on a line of its own when they do not fit. "Why?" is there only
  when Know your PC has a lesson for the rule, and the setup checks have no "Show in Measurements" or "Show sessions".
  Accessible names are "<title>: <part>" (the parts: `state`, `finding` closed or `summary` open, `cost`, `data period`,
  `details`, `decline`, `why`, `action n`, `cause`, `when`, `after`, `missing`, `purchase`, `ceiling`, `notes n`,
  `evidence n`), "Advice item without a title" standing for a blank title; the AutomationIds are "<item id> <part>".
- **Groups below the list**, collapsed, each "<title> (n)" and absent when empty: "For information" (Watching, and
  an Ok or Insufficient evidence item with steps, a purchase, a ceiling or notes; rows as above), "Early signals"
  (rows whose third line is the data period of their evidence, "Based on 1.0 h of compiling in 4 builds on 2 days,
  2026-10-03 to 2026-10-04"), "All good" (one line per passing check without such content: marker, "<title>:
  <finding>", named "<title>: all good"), "Not enough data" (the same for an Insufficient evidence item without such
  content, its missing inputs in the hover text, "Missing inputs: ..."). A Not applicable item is not shown at all
  (DEC-207).
- **Declined** (251 ADVICE-DECLINE, DEC-208, `pages::advice::decline`): an open row (to act on, for information or
  an early signal) has "Decline" next to "Why?". A declined item leaves the list, the header's count, the chips and
  the side-bar badge and is one line of the collapsed group "Declined (n)": "Undo", the marker in the weak colour
  (not to act on, BC-480) and the title, the date and what brings the item back by itself (D-18): "VRAM spill:
  declined on 2026-11-15; comes back only when you undo it", "All-core CPU-bound builds: declined on 2026-11-15;
  comes back by itself if it becomes advice" (named "<title>: declined", the button "<title>: undo").
  The decline is kept in the window's per-user settings (`ui.toml`, `[advice] declined`, written at once): one string
  per item, "<UTC date> <fingerprint> <level> <item id>", the id (rule and check) last since it may hold spaces, at most
  128, the oldest going first. The item returns when undone, or when its finding becomes another one: the fingerprint
  (FNV-1a over the
  id, the devices of its inventory evidence, `gpu.1`, `disk.0`, `display.0`, with the identity fields a name,
  model, part number, PCI device, slot locator or folder, and its device lines) differs, or its level is higher;
  changing readings, facts, dates and a lower level keep it declined. The level of a setup check is its severity
  twice (Info 0, Warning 1, Critical 2) plus one for an Alert. A workload or cross-workload item has no severity and
  is never an alert: its level is its phase (D-18, item 393), -1 while it is an early signal or information and 0
  once it is advice, so an early signal declined comes back once it becomes advice, and advice declined stays
  declined when it falls back to an early signal. Such an item has no resource field on the wire: it names its
  device through its inventory evidence (GAME.display's `display.0`, AI.membw's `memory.0`) or, from item 396 (D-18),
  through device lines with the source `telemetry device` ([advisor.md](advisor.md) §7): the graphics card of a GPU
  or VRAM item by its PCI vendor and device ids (`GPU 1002:<device id>`), the drives of GAME.disk, X.nvme and X.hdd by model
  (`DISK WDC WD60EZAZ`), shown as "Device" in the item's evidence. A drive named inside a summary sentence is not read
  out of the wording, since a rewording would bring declined items back. A decline made with device lines comes back
  once they name another device (or none). A decline stored before item 396, or made while the item named no device,
  holds the fingerprint without the device lines: it cannot tell the device and holds whichever the item names, so an
  item that stayed the same never comes back, and its line under Declined does not promise a return on another device.
  A build before item 396 does not read the device lines: a decline made with them does not hold there, and the item
  shows again. Declines stored before item 393 keep their form: the level 0 they hold for every workload item reads
  as declined at the advice phase, the reading that never brings back an item that stayed the same (an early signal
  declined then stays declined when it becomes advice: the stored form cannot tell); a build before item 393 refuses
  the level -1 and shows that item again. The hover text of
  "Decline" says what brings the item back, for that item (T5-05, D-18): "Hides this item until you undo it under
  Declined. It also comes back by itself if it concerns another device, becomes more severe or becomes an alert"
  ("another folder" for PATH folders; "becomes more severe" below Critical, "becomes an alert" while it is none,
  "becomes advice" for a workload item declined before it was advice), the first sentence alone when nothing else
  brings it back. A string that does not parse is dropped (the item shows again) with a settings note; a damaged or
  missing file declines nothing. `perfy report` reads the same settings and lists the declined items under "Declined"
  with their date. Know your PC marks the lessons of the items to act on that are
  not declined.
- **Changes, annotations and runs** (collapsed, LUI-46) and **Details** (collapsed) close the page. The change list
  names an annotation "Note" or "Change note" (one label, T5-28) and a run's time "took" and "CPU time" (the service
  sends "wall", which Compare reads); the Bottlenecks event list and the hover text of its Events lane, Sessions &
  events, Compare's change list and the report word them the same (`glossary::event_line`, BC-3132, item 397); empty, it says "None from 2026-09-04 to 2026-10-04" (starting at the store's first data when that is later than the period's start and the history span is known, item 570);
  when both dates are the same day of the reader's time zone, "None on 2026-12-23 (Perfy has recorded since 14:05)", the
  part in brackets only when the store's first data lie in that day, "None on 2026-12-23" otherwise, also while the
  store's start is not known (item 623, R-B-24, 2026-12-29, `advice::none_dates`; it read "None from 2026-12-23 to
  2026-12-23"; the dates and the time in the user's formats; Details' "No labelled workload data ..." the same, and
  "Period read: 2026-12-23" and the hover text of "Show in Measurements" give a one-day period as its date; no other
  page names a range by dates alone). Tests: `ui_advice`
  `empty_lists_of_a_one_day_store_name_the_day_and_when_perfy_began_in_both_themes`,
  `a_one_day_period_reads_as_one_date_in_both_themes`; `advice::tests`
  `a_one_day_sentence_follows_the_readers_time_zone`. Details holds the period
  the advice read ("Period read: 2026-09-04 to 2026-10-04", T5-25), the inventory line, "Inputs read (n)" with the
  classifier version, and the evidence of each workload Perfy has seen: the early-advice line, the sessions and time,
  "Time by state", "Time by limiting part" and the frame rate ("typical session median 60 fps; lowest 1 % low of a
  session 41 fps", T5-26). Its times are durations of the window ("16 h 00 min"); the item texts keep the analysis's
  short form ("16 h", `words::duration`, T5-18).
- The inventory line names the snapshot Components shows and, when the advice read the facts a user fixes again after
  it, when: "Inventory of 2026-10-31 22:48:47; power plan, V-Cache service, page file and PATH read again at
  23:59:13" (LE-15: two different "Inventory taken" times on Advice and Components). "Inputs read (17)" counts the
  inputs a capped list stands for (its last line "... and 2 more" counts 2), and the service's UTC times in the
  inputs read in the page's local time to the second (LE-16).
- Evidence per workload (DEC-138, in Details): while a workload with rules is below its evidence minimum, one plain
  line from the reply's workload blocks (no wire change), "Early signals only: 25 min 00 s and 4 builds of compiling
  so far; full advice needs at least 1 h 35 min more or 6 more builds." It names what is missing, the time, the
  sessions (builds for Compiling) or both, joined as the rule joins them ("and" for Gaming, Local AI and VR, "or" for
  Compiling), with the remainder rounded up to whole minutes and written without seconds, and the days the sessions
  must span ("2 sessions of gaming on 1 day so far; ... at least 1 more session, on 1 more day"). "At least": meeting
  the minimum is necessary, not sufficient, since each item must also recur (T5-16). A minimum text this build does
  not know gives "Early signals only: 25 min 00 s of compiling so far; full advice needs more data." Once the minimum
  is met there is no such line. A workload Perfy never saw (no sessions,
  time, days or items) is not mentioned on the page. DEC-143: neither is a workload with less than 10 minutes of
  labelled time in the window and no advice item; one with any item is always shown, whatever its time. `perfy
  report` follows the same rule. The evidence line ("4 sessions, 16 h 00 min on 4 days") has no mean label
  confidence: confidence stays on each advice item.
- The change list says when the service's cap left events out (H3-07, BC-1055): the number comes from the note among
  the reply's inputs, the title reads "(12 listed, 44 more not listed)" and a line "44 more are not listed: setting
  and device changes come first, then the newest runs, annotations and other changes" closes the list (the Bottlenecks'
  "Events" list reads the same from its notes). The wire has no count field before its next version, so the window
  reads the number from the note (BC-1091): `perfy_wire::advice::capped_events_note`, which the collector
  writes and the window reads back with `capped_events_in_note` (item 577, BC-3526). Compare's "No perfy run in the last 30 days" is said only without such a
  note; with one the page says a run may be missing and to type its label.
- The same lists say when the service's read refused stored event rows (item 554, BC-3329): the Advice reply's inputs
  hold "N event row(s) of the range could not be read ...: they are not listed"
  (`perfy_wire::advice::refused_events_note`, which the collector writes and the window reads back with
  `refused_events_in_note`). Advice's title then reads
  "(12 listed, 2 not read)", a line "2 event rows could not be read, so they are not listed: open Details, then
  Inputs read, to see why" closes the list (an empty list reads "None listed from ... to ..." with that line), Compare's
  runs mode says "2 event rows of the last 30 days could not be read, so a run may be missing here: type its label."
  (joined with the cap's sentence by "and" when both apply, also when a run is listed), and its change mode does not
  say that no change happened. Bottlenecks shows the note among its notes. Sessions & events shows it at the
  top of the page, and its Events list reads the same count from it: "Events (0 listed, 2 not read)", "No event
  listed in this period" instead of "No event in this period" ("... since Perfy started recording, <date and time>"
  when the store began inside the range, item 623, BC-3528), and the line "... so they are not listed: the note at
  the top of the page says why" (`ui_sessions`
  `event_rows_the_service_could_not_read_are_named_under_the_events_in_both_themes`).
- Change rows name devices by identity (85b, BC-04; Advice's change list and Compare's anchors, `glossary::event_rows`):
  the inventory numbers the devices of a kind by list position, so within one second the devices whose identity
  field changed (a GPU's PCI device id; a disk's model; a display's monitor id; a memory module's slot locator; a
  PATH folder) are paired by identity across indexes, in index order: "GPU 1002:<device id> removed: name AMD
  Radeon(TM) Graphics; kind integrated; Resizable BAR off", "Disk WDC WD80EAZZ-00BKLB0 added: class hdd" (item
  449: each value with its field's name, `sensors::field_name`, "; " between them; a display's "refresh rates 60.00,
  59.95, 30.00 Hz; range 30-75 Hz; variable refresh not advertised; EDID 1.4"), and for a device that moved only the
  fields that differ ("GPU 1002:<device id>: Resizable BAR on -> off"); a move without such a field has no row, the
  count row stays. An
  old and a new identity without a partner at one index are a change of that index, not a device removed and another
  added (N4-UI-01: a disk model or a slot label that a driver or BIOS update rewrites); a GPU's name is no identity,
  since a driver install or update renames the adapter at its PCI id ("GPU 1: name Microsoft Basic Display Adapter ->
  <card name>; kind integrated -> discrete; ..."). Indexes whose identity has no event keep their rows by
  index, memory slots are positional, and network adapters stay per index (their identity is an interface GUID). The
  event lists of Sessions & events and Bottlenecks pair devices the same way (`glossary::event_rows`, H6). An adapter's
  identifier (`net.N.entity`, its interface
  GUID) is no name: a row leaves its values out, the alias naming the adapter ("Network adapter in inventory slot 5
  added: alias Ethernet"), and says "identifier changed" after the other changes, since a GUID changed at an index is
  another interface there, not a renamed one ("Network adapter in inventory slot 3: alias Wi-Fi -> Wi-Fi 4;
  identifier changed"; alone, "Network adapter in inventory slot 6: identifier changed"; item 302, BC-2999; the row
  keeps the key, which Compare leaves out, LC-05). A row names the adapter's inventory slot at that time, not
  "Network adapter N", which every other page gives the catalogue's adapter N (`sensors::key_subject`, BC-3041
  review m2).
- Telemetry items: "Show in Measurements" opens Measurements on the period the advice read (30 days; the exact range
  of one item is not on the wire). The trend of an item's share and the peak VRAM (by game for GAME, by AI
  process for AI) are notes and evidence lines of the item ([advisor.md](advisor.md) 12.2a).
- `perfy report` follows the same groups (`groups`): "To act on" ranked, each item headed "### <id> <title>
  (<section>)", then "For information" and "Early signals" in full, "All good" and "Not enough data" as short lists,
  not-applicable checks left out, then "Declined" ("- GAME.vram VRAM spill (Gaming): declined on 2026-11-15"), then
  each workload's evidence under "Workloads"; the cause and episodes stay evidence lines ("cause: ...", "when:
  ...").
- Tests: `tests/ui_advice.rs` (dark and light: the list's order across sections, the one-line header, a row opening
  in place and several open, a closed row's finding the summary's first sentence with the cause and when in the open
  row only (D-19), the empty list's recorded history (D-20), the chips filtering and counting, early signals
  outside the count with their data period, passing checks in "All good", not-applicable items hidden, information
  rows, the open row's summary in place of its finding, "After" by title and as a link that opens its item (a
  link named and seen as a link, `widgets::link`), marker colours, hostile answers with every group open, 404 rows
  at 640 points without a layout fault, the golden of the page's text), `tests/ui_advice_badge.rs` (an early signal outside the badge), `tests/report.rs` (the
  report's groups and order), and the unit tests of `groups`. Declines: `tests/ui_advice_decline.rs` (dark and
  light: decline and undo with the count and the badge, the settings file written and read by the next window, a
  changed device or a higher severity bringing the item back, an early signal declined coming back once it is
  advice, a decline stored before item 393 still holding, a workload item declined for one graphics card coming
  back on another and a decline stored before item 396 holding whatever the card, what the Declined line says brings
  the item back, a damaged or missing file ignored), the unit tests of `decline` (fingerprint, level and phase, device
  lines, former stored lines, the fingerprint of an item without a device line pinned, what brings an item back,
  stored lines, the cap) and of `prefs` (the `[advice]` round trip), and `tests/report.rs` (the "Declined" group).
  The device lines themselves: the unit tests of `workload_rules::device` in perfy-analyze.

### 3.8 About (DEC-212; Sensors & coverage, M5, until item 277)

The last entry of the side bar, under Settings (icon `info`, Ctrl+8, ui.toml key `about`): Perfy's own technical
information, which was spread over Sensors & coverage and Settings (`pages/about.rs`; the cards of Perfy itself are
drawn by `pages/sensors.rs`, which keeps the derivations shared with the hardware report). The hardware it described
(the inventory, Hardware support, the vendor runtimes and drivers, the sources that differ) is on Components (§3.6);
a ui.toml whose page is the retired key `sensors` opens Components. While disconnected About is not dimmed, as
Settings: its connection card (the pipe and Reconnect) matters most then (DEC-119). Cards, in order:

1. Version and licence: both versions and protocols, the data folder, the retention, the copyright and licence
   notices, the third-party notices, the font licences and the changelog (the bullets below). The database size is
   stated once, in the Storage card (LUI-48).
2. Perfy health, 3. Perfy's own cost, 4. Collector process (handles and threads), 5. Agent (the agent of this
   session and its Start button), 6. Sources (the sources summary, the configuration error, the parts that keep
   failing, one row per source with its status, reason, feeds and reads), 7. Storage (storage efficiency), as the
   bullets below say.
8. Connection: the pipe in use and its server check, Reconnect; debug builds add the developer pipe field.
9. Diagnostics: "Live updates skipped", the live frames of the pipe that the window skipped on this connection
   ("Frames dropped" before item 623; the health card no longer repeats it: it keeps the configuration flag).
10. Installation: Change components (bullet below).

Tests: `ui_pages_other` (`settings_keeps_the_choices_and_about_takes_the_technical_cards`, the versions, the
licence, the changelog, the frames dropped), `ui_sensors`, `ui_sensors_cost`, `ui_settings_components`, `ui_shell`
(the side bar, the fixed digits, the opacity rule).

- Sources: which source feeds each metric; each source's status (`Ok`, `Off`, `Degraded`, `Retrying`, `Failed`,
  `Unavailable`; §4) with its reason code (for example `DriverNotRunning`, `NoAgentInSession`, `BuiltWithoutFeature`);
  storage efficiency (bytes per sample).
- Perfy health (UIR-34, `pages/health.rs`): the service's build, protocol and uptime, the collector's CPU share and
  working set (the share is measured from the `Diagnostics` answers over the awake time of this connection, "Collector
  CPU 0.31 % of the whole CPU over the last 12 min", the words of the cost card's "Of the whole CPU" column, item
  623, R-B-09, "measured after 30 s of this connection" before that, LE-21: the
  share since the service started divided by an uptime that counts every sleep; an uptime step of more than a minute
  between two answers starts the measurement again), the wire v3 `Health` counters (failed
  writes, dropped analytics seconds, refused
  reports, workload-analysis and frame-capture losses, the free space inside the database), how long the last advice
  evaluation took, the recorded data set aside by setup, and the configuration flag (the window's dropped live frames
  are the Diagnostics card's). Over
  protocol 2 the counters give way to the "older service" sentence. Database growth per day and the gaps of the last
  7 days by cause are not shown yet.
- Perfy's own cost (SELF-COST-CARD, `sensors::own_cost`): a card with the collector's CPU time now, its mean and p95 over the window's 15-minute ring of the stored `self.cpu.time` series (a per-tick delta in seconds, shown in ms of CPU per second of wall time), its share of one logical processor (ms/s over 1000, 13.6 ms/s is 1.4 %) and of the whole CPU (over the logical processors the window knows, 0.04 % on 32), and the private bytes (`self.mem.private`, MiB, under "Private memory", item 623, R-B-09: "Memory" beside the health card's working set did not say which measure it was). The DEC-81 budget ("budget 15 ms/s") stands beside the row, in the warning tone only when the mean is above it. LV-05 (option B): when that row is wider than the card (the narrowest windows), the figures go one per line under "Collector", the budget beside the mean. While the relabel after a classifier upgrade runs (DEC-153, mean of `self.relabel.busy` over the ring at least 0.05 ms/s), a line under the row says how much of it is the relabel and that it stops once the stored seconds follow the current rules (N3R-F09). From a service that publishes the relabel's whole-store progress (RELABEL-PROGRESS, DEC-170: the recent values of `self.relabel.done`, `self.relabel.pending`, `self.relabel.pause` and `self.relabel.time_left`, analytics.md §11.3), the line says instead how far it is, what is left and why it pauses, while anything is pending, paused or not: "Updating the stored seconds to the new workload rules: 62 % of the stored data done, about 40 min left at the recent pace, not counting pauses; up to 49.3 ms/s (mean, 15 min)." The share is whole percent of done over done and pending, at most 99 % while anything is left ("in progress" when it is not known). The time left is running time (pauses are not counted, N125-SR-05), rounded: "less than a minute", to the minute below an hour, to 5 min below a day, then to the hour; "time left not known yet" without an estimate (before 5 min of running time, or without progress). A pause is said in words after it: "paused while a game runs", "paused while a VR app runs", "paused while memory, commit or the store's disk is saturated", "paused while the PC runs on battery", "paused: the store's disk is full"; blocks waiting for a seal are not a pause: "the rest is updated within 4 h, once its block of data is closed", without a time left. The busy time is appended when its mean is at least 0.05 ms/s. The line disappears once nothing is pending (even while the ring still holds busy time); a pending count that is not a reading (no recent value, NaN, an infinity, a negative, beyond 10^10 s) falls back to the busy-time line; an absurd share, pause code or time left counts as not known. Figures are live cells (fixed width); no value, NaN, a negative or a rate beyond 10^6 ms/s is a dash and stays out of the statistics. The window has no history longer than its ring, so the column headings name the span it holds ("Mean, 10 min" in a window just opened, LD-03), at most "15 min". The broker and the agent have no row yet: the service stores process rows only for the busiest processes of each second (no history of a given image, and nothing the window can request), so a row would be a gap most of the time; a note under the card says so. Follow-up: a stored per-image process series for `perfy-broker.exe` and `perfy-agent.exe` (a collector and wire change), then their rows and the total. It replaces the "CPU time per tick" and "Private bytes" rows of the Collector process card, which keeps handles and threads.
- A source listed as Ok without any series in the catalogue delivers nothing: warning dot and the reason line
  "Listed as working, but Perfy has stored no reading from it." (BC-481, LA-01; item 496). A source that stores
  events and no series (`perfy_model::source_names::EVENT_SOURCES`: the Windows System log, `eventlog`) is exempt:
  it keeps the good dot and has no reason line (item 621, BC-3780).
- The sources summary (`sensors::sources_summary`, DEC-167) counts a source whose device this computer does not
  have apart (`support::no_device`: Unavailable with `NotPresent` from the AIO cooler's source, `nvme`, `ata`, `wlan` or
  `battery`, the sources the Hardware support card reads as "None", or from `nvml`, `adlx`, `adl` (the library
  finds no GPU of its vendor), `emi` (no energy meter for this CPU), `rmsdk` (the Ryzen Master SDK's folder, which
  setup configures on an AMD CPU only) or `pdh-tz` (no ACPI thermal zone, as on most desktops; item 622)): "17 of
  18 sources Ok; 3 have no device on this computer; 1 needs the agent". A source that is switched off
  (`tone::Standing::Off`) is named by its own clause after those ("14 of 20 sources Ok; 2 have no device on this
  computer; 1 is off; 5 need the agent") and stays in the total as not Ok. Degraded, any other reason and a
  `NotPresent` from another source (PawnIO or PresentMon not installed) have no clause and stay in the count as not
  Ok, so the clauses explain every source only when none of those is listed. The hardware report's first line names
  the sources without their device apart in the same way: "21 sources listed, 1 not ok: pawnio; 2 with no device on this computer: nvml, battery." ("all ok
  except 2 with no device on this computer: nvml, battery." when nothing else is not ok). LV-08: it counts the
  sources of the service's status, as this page does, and names after it a source with series but no status entry
  ("With series but not in the status: analytics."). The advice report names states and devices as the Advice page
  does ("Limited", "GPU <card name>", from the inventory it asks for) and lists each source once.
- The sources table's count column is "Reads" (LA-12): the collector's successful reads of the source since the
  service started, one per tick, whether or not a read brought a value (it was headed "Samples").
- A hung source's reason says how long Perfy waited, without the collector's internal detail (LA-13): "It did not
  answer within 2 s; Perfy retries it."
- Inventory values in words (LA-24, the facts of Components, §3.6): a voltage of 1 V or more in volts ("1.10 V", not "1100 mV"); the monitor's EDID
  id and the power plan's GUID only in the hover text (the GUID under the plan's name).
- A source switched off (DEC-166, `ui::off`): its status word is "Off". A safety stop (the broker switched PawnIO
  or the Ryzen Master SDK off after a side effect, `UnexpectedSideEffect`) has the attention dot and, under the row,
  "Perfy turned PawnIO off as a precaution: Windows' drivers and services changed while PawnIO was starting, and
  Perfy cannot tell whether PawnIO made the change. The line "What changed" below names the change; it often
  comes from another program, such as a vendor utility that installs its own driver when it starts. Your hardware is fine. To turn
  PawnIO back on, open Terminal as administrator, paste the command below and press Enter. Perfy will read PawnIO's
  sensors again within two minutes." (item 496: the check cannot tell who made a change; two minutes, review R499-3: the broker's 60 s recheck, then, after a boot, the first start's settle phase), the command `reg.exe delete "HKLM\SOFTWARE\Perfy" /v PawnioDisabled /f` (`RmsdkDisabled` for
  the Ryzen Master SDK; none for a source without a known mark) with "Copy the command" and "To open Terminal as
  administrator, right-click the Start button and choose Terminal (Admin).", then the broker's detail verbatim in weak text ("What changed: ...", item 497: the changes the broker's check
  found, without the reason code, with "..." at the end when the wire's 64 characters cut them,
  `perfy-broker` `supervisor::stop_detail`). The window
  gains no privilege: deleting the value is enough, the broker reads it again every 60 s. While the broker cannot
  write the mark (OFF-EDGE, #120, DEC-173), it publishes the stop with the code `CODE_MARK_NOT_WRITTEN` (its detail
  holds the changes, as for a written stop, item 497), the collector reports the reason `StopNotRecorded`, and the row shows no
  command, no copy button and no "To open Terminal ..." line (the delete would find nothing). It reads "Perfy
  turned PawnIO off as a precaution: Windows' drivers and services changed while PawnIO was starting, and Perfy
  cannot tell whether PawnIO made the change. Your hardware is fine. Perfy has not yet saved this decision in the
  registry, so there is nothing to undo yet: it tries again every minute, and the command that turns PawnIO back on
  will appear here once the decision is saved." (the last clause only for a source with a known mark), then "If the
  decision is still not saved when Perfy's hardware sensors service stops, for example when Windows restarts, Perfy
  will try PawnIO again when the service starts." (ADM-SR-01: the broker writes the mark once more at its stop), then
  the detail. Now's notice ends its first sentence "...; Perfy has not yet saved this decision."; the Hardware support card, the cards'
  short lines and Measurements read it as the recorded stop. Once the mark is written the broker publishes code 0
  and the row shows the command; a code this build does not name is read as 0. A source turned off in
  the configuration reads "Off" with a weak dot and its reason. The other status words follow the standing (§4):
  "Unavailable" (not installed, not present, not in this session), "Degraded", "Retrying" (a passing state) and
  "Failed" (a fault). Now's off notice opens Components at What Perfy reads (§3.6), which holds the same lines for
  the source and whose "Show in Sources" opens About scrolled to the source's row.

- Version and licence: version and build id, third-party notices and font licences. One line says that Perfy contains
  libraries and fonts made by other people and names the licences of the fonts (OFL-1.1, Ubuntu-font-1.0; DEC-59);
  the embedded Inter font and Lucide icons (DEC-174) are named there with their copyright lines. Under it, a
  "Third-party notices" button opens the whole `THIRD-PARTY-NOTICES.txt` of the repository root, compiled into the
  window (item 713): every library, font and other work the package contains, `clipboard-win` and `error-code`
  (BSL-1.0) among them, with its copyright lines and the text of its licence. The text is wrapped to the page once
  per width and only the rows in view are laid out (`ui/notices.rs`; `Third-party notices line <n>`). A "Font
  licences" button opens the licence texts of Inter and Lucide alone, compiled into the window from `assets/fonts/`
  (`Font licence paragraph <n>`).
- Licence (DEC-155, the Appropriate Legal Notices of GPL-3.0 sections 0 and 5(d)): the card states "Copyright (C) 2026
  the Perfy authors", that Perfy may be redistributed and modified under the GNU General Public License, version 3
  or any later version, and that it comes with no warranty; a Licence button opens the full text, compiled into
  `perfy.exe` from `LICENSE` at the repository root (no network), one paragraph per block of the file with its lines
  joined so that it wraps at any width; the button reads "Hide licence" while it is open.
- Changelog (item 27; the card's Changelog button): the main changes per bundled
  release in plain user language, compiled into `perfy.exe` from `CHANGELOG.md` at the repository root (no network).
  Format and rules in section 3.9.1.
- Installation (211c, DEC-194; `about::CHANGE_COMPONENTS`): one line ("Opens Perfy's setup with administrator
  approval: ...") and a **Change components** button that starts `%SystemRoot%\System32\msiexec.exe /i
  {ProductCode}` with the "runas" verb (`perfy_win::helper::start_elevated`, ShellExecuteExW on a worker thread, so
  the window keeps drawing while Windows asks); the ProductCode is read from Windows Installer's registration of
  Perfy's UpgradeCode (`perfy_win::installed`, read-only). The note under it says "Windows asks for administrator
  approval; ...", then "Perfy's setup is open in its own window.", or why nothing opened (approval declined, Perfy
  not installed by its setup). A click while an approval is awaited asks nothing more. It is the way a standard
  account changes components, since the setup refuses that account's changes (install.md §6). Tests:
  `ui_settings_components` (both themes; the local actions injected, no program started).

#### 3.8.1 Hardware support (HW-SUPPORT, DEC-151; on Components since DEC-212)

The assessment is drawn by Components (§3.6): a component's state is its row's chip, its first limitation line the
reason under the row, all its lines are under What Perfy reads, and the page ends with the Hardware support card
("Copy the report", the invitation, "Save the report"). The assessment has one row per component (CPU, GPU, Memory,
BIOS and board, Cooling, Storage, Network, Battery, Frame timing: each named by its Components row's title, in Now's
notice, the summary, the accessible names and the hardware report, item 623, A-10 and R-B-06) with its state, the device
it names from the inventory, and one line per missing or unchecked part with the reason in words; it ends with the
invitation to report. The window derives it alone (`ui::support`) from what it already receives: each source's status
and reason code (the merged entry of `merged_sources`), the catalogue's series (metric, source) and the inventory facts.
No wire change. The Storage row
names the drives' models, at most eight each. The Network row names the hardware adapters by kind and driver
description and counts the virtual ones, "Wired: Realtek PCIe 2.5GbE Family Controller; Wi-Fi: Intel(R) Wi-Fi 6E AX211
160MHz; 13 virtual adapters" (DEC-248 HRS-4: `net.N.kind` is `wired`, `wifi` or `other`; an adapter is named only when
`net.N.physical` is `yes`, the collector's reading of its bus; `net.virtual_count` counts the others, whose
descriptions can name the software they belong to); it never shows an alias, which is the user's own text. A service
that predates these facts gives the older row, the adapters by the names Windows shows (`net.N.alias`, LC-18: it named
none; with the window's live data the adapters the service reads now and the others counted, "Wi-Fi, Ethernet and 3
adapters not connected", LD-09, `providers::net::describable`). The inventory has no bus or removable fact for
drives, so the Storage row does not mark removable drives.

States (only Partial and Not supported are limitations; they make the card's summary and the Now line; Off is named in
the summary, "off: BIOS and board", and is not one):

| State | Meaning |
|---|---|
| Supported | every source Perfy has for this kind of hardware delivers, on checked knowledge |
| Partial | Perfy has sources for this kind of hardware, and one of them is missing (not installed, refused, failing, not supported by the device) or runs on unchecked knowledge |
| Not supported | the device is there and Perfy has no reader for it: only what Windows reports for every device |
| None | this machine has no such device (a device source reports `NotPresent`): not a limitation |
| Not checked | it cannot be judged now: no status or inventory yet, or each source that would decide is in a passing state (below); the closed row says why in one line (§3.6), the Sources table shows the fault |
| Off | its only source is switched off, by Perfy's safety check or in the configuration (DEC-166): not a limitation, not counted as partial; a weak dot |

Source classes, from the merged status:

| Class | Status and reason | In the card |
|---|---|---|
| delivers | Ok or Degraded, and the catalogue has a series of the source for the rule's metrics | nothing; a Degraded source adds a line with its reason |
| silent | Ok without those series | a limitation, "it delivers no reading", except where the rule says what that means |
| optional, not installed | `pawnio`, `rmsdk`: `BrokerNotRunning` (the setup's hardware sensors service, offered when its prerequisite is found, DEC-194); `pawnio`, `rmsdk`: `NotPresent`, `DriverNotRunning`; `presentmon`: `NotPresent` (the Frame timing feature) | a limitation that says what to install and what it adds, never an error; for the hardware sensors service and Frame timing, the steps from About, Installation, Change components (Windows asks for an administrator's approval; the setup's box, its Change components button, or Repair for a service installed and not running) and what follows: the setup restarts Perfy's service and the readings then appear on their own, or the line says why they cannot be read (`support::READINGS_FOLLOW`: the service can run without PawnIO or the SDK). A service not installed first asks for the line's own prerequisite, PawnIO or the Ryzen Master SDK: the setup shows its box when either is found and configures the service for PawnIO only when PawnIO is there (review of item 619, BC-3835). No delay is stated (the helpers' start has no bound; `support::OPEN_SETUP`, item 619, R-B-05). Settings > Apps is not given: for a standard account it disables Change components (DEC-194 item 10) |
| no device | the AIO cooler's source, `nvme`, `ata`, `wlan`, `battery`: `NotPresent` (`nvml`, `adlx` and `adl` are asked only for a GPU of their vendor; `rmsdk` `NotPresent`, its folder not configured, which setup does on an AMD CPU only, item 211, counts as no device in the source summaries and is asked for on an AMD CPU only; Now says nothing about `rmsdk` on a CPU of another named vendor) | None |
| refused or failing | `VendorRuntimeMissing` (a Visual C++ runtime file missing from System32, BC-3291), `VersionNotAllowListed`, `SignatureInvalid`, `HashNotAllowListed`, `UnsafeDirectoryAcl`, `ExposedToNonAdmins`, `CrashLoop`, `NotSupported`, `OsBuildNotAllowed`, `BuiltWithoutFeature`; `NotPresent` of any other source | a limitation with the reason's sentence for the source (`source_names::source_reason_sentence`, item 496: the component and the action) |
| passing | `NoAgentInSession`, `NoUserLoggedOn`, `NeedsElevation`, `NeedsUserSession`, `Hung`, `Panicked`, `Contended`, `Transient`, `PartRestarting` | a weak "not read now" line, no limitation |
| not listed | the status has no entry for the source; the cause is said from what is known (`source_names::unlisted`, T4-UI): an agent source (`adlx`, `adl`, `nvml`, the AIO cooler's, `agent`) while the status says no agent runs in the session is passing ("not read now. The Perfy agent is not running in this session."); `pawnio` and `rmsdk`, which the service, once it has published its sources' statuses, leaves out only when the service manager says that the broker service is not installed (SIDE-01, item 619), are optional, not installed ("Perfy's hardware sensors service is not installed; Perfy reads this through it and PawnIO. To add it, press Change components on About, under Installation; ...", `support::BROKER_MISSING`), except on a console host's window, where a missing entry means a console host started with a `--source` other than `native`, which reads no hardware (`source_names::CONSOLE_NOT_NATIVE`, item 619); any other source is one an older service does not have. A status that lists no source, in the `Starting` state or (except on a console host's window, whose running host may have been started with `--source none`) in any state, was sent before the service published its sources' statuses: it is read as no status, and every row says "Not known yet: waiting for the service's status." (`support::NO_STATUS`; Now's lines "waiting for the service's status", About's Sources card "Waiting for the service's status", the hardware report "not known yet" and `perfy report`'s appendix; `source_names::status_pending`, item 647); a status that lists sources is read entry by entry in every state | the agent and broker cases as their classes; otherwise a weak "This version of the service does not report ..." line, no limitation; a status sent before the first publication as no status yet |
| broker not connected or not queried | `pawnio`, `rmsdk` with a detail that names the state (item 619, `source_names::broker_link`): `DisabledByConfig` from a console host started without `--broker-pipe`, `BrokerNotRunning` from a service whose query of the service manager failed | a limitation with the state's sentence: the console host's says how to start it with `--broker-pipe`, the failed query's to restart Windows, after which the service asks again; Now's cards give the short form; neither says that the service is not installed |
| off | the Off standing (§4): `Disabled`, or Unavailable with `UnexpectedSideEffect` (Perfy's safety stop) or `DisabledByConfig` | one weak line, the cause once under the component the source mainly reads ("Temperatures, voltages and fans: off. Perfy turned PawnIO off as a precaution; About, Sources says why and how to turn it back on.", or "...: off. " followed by the source's sentence, which names `C:\ProgramData\Perfy\config.toml` and the setting, item 496), elsewhere in short ("CCD temperatures: not read while PawnIO is off.", "... while the Ryzen Master SDK is off."); no limitation. A component whose only source is off is Off, one with other sources delivering stays Supported. The hardware report, which "Copy the report" copies, prints the same, and the report's Sources table says "off: ..." with the detail |

The agent's GPU sources (`adlx`, `adl`, `nvml`) carry the agent's one merged GPU status, whose detail has a part per
vendor ("adlx: Hung: ...; nvml: SignatureInvalid: ...", item 309). Each source shows and is judged by its own state
(decided 2026-11-18; `source_names::own_status`, `Model::source_status`, `sensors::shown_status`), on About's
Sources table, Components, Now's rows, dots and tones and the Hardware support card: a part of its vendor (`adl` is
the AMD vendor's, but the ADLX sample states below are `adlx`'s only: the agent still sends ADL's values while an
ADLX sample is frozen) gives its state; no part of its own leaves it Ok; a detail that cannot be split, or a part
whose reason is not known, keeps the merged status. Two AMD states are said in their own words, not by their
reason codes: a frozen ADLX sample (`Hung`; its values withheld until they change, nothing restarted) is Degraded
on `adlx` with a passing line, "...: not read now. The driver repeats the same GPU sample; Perfy waits for new
values." ("... of one GPU" when the inventory lists several AMD GPUs, "partly read now" while ADLX still gives a value
of another, item 623), and a timestamp the driver
does not keep (`NotSupported`; the values still sent) is Ok with a note, "...: read. The driver gives no sample
time; Perfy shows the GPU's values without checking their age.", no limitation. A refused vendor beside a running
one is Unavailable with its own reason. A vendor switched off has a part of its own without a detail ("nvml:
DisabledByConfig: ", item 339; the agent's merged status is Degraded only to carry it beside a running vendor): its
sources are Off, as any source turned off in the configuration ("Off" with a weak dot, "It is turned off in
config.toml." on About and Components, "...: disabled in config.toml" on Now, "...: off. It is turned off in the
service's configuration." on the Hardware support card, no limitation), and the running vendor's sources stay Ok;
an older agent left that part out, and the vendor read Ok. About's Sources table and Components' sources say each part as a sentence
(`source_names::gpu_reason_line`): the source's own first, the others headed by their source's name ("AMD GPU
(ADLX): ..."), never the reason's code name, and the GPU named by its label when the catalogue's ADLX series are of
one GPU and the inventory lists one AMD GPU, "one GPU" when it lists several (`Model::adlx_gpu_words`; the agent's
"GPU 0" is a position in ADLX's list); Now's lines say the source's own part in short ("AMD GPU (ADLX): the driver
repeats the same sample of <card name>", `cards::source_reason`). Know your PC's conditions and slots read
the same own states (`sensors::shown_sources`, item 338), and the hardware report's Sources table and summary and
`perfy report`'s sources say each source's own state and its own parts only, another vendor's part being on that
vendor's line (`source_names::own_words`): "degraded: the driver repeats the same GPU sample (<the agent's
detail>) (code 18)" on `adlx`, "ok" on `adl` and `nvml`; "ok, with a note: the driver gives no sample time (...)"
for an unkept timestamp; "unavailable: <reason> (<detail>) (code n)" for a refused vendor. A library whose vendor has
no GPU in the inventory (PCI vendor IDs of `gpu.N.device`: 1002 for `adlx` and `adl`, 10DE for `nvml`) and that reads
Ok, or `NotPresent`, reads "not used: no AMD GPU" or "not used: no NVIDIA GPU" in the hardware report's Sources table
and in `perfy report`'s sources (DEC-248, `support::unused_gpu_library`), and the hardware report's summary counts it
with the sources that have no device on this computer; a library that fails keeps its status, and an inventory
without GPUs claims nothing. The review gallery draws
the two AMD states on Now, About and Components (scenes `gpu-frozen` and `gpu-undated`) and an estimated value's
hover text on Now (`now-value-estimated`; item 340).

A component with a limitation line is Partial (Not supported where its rule says so); otherwise it is Not checked
when a passing line stands or when nothing of its rule delivers and no device is absent, None when its device is
absent, and Supported.

Rules per component:

| Component | Device | Rule |
|---|---|---|
| CPU | `cpu.name` | Vendor from `cpu.vendor`, else the name's vendor word (`cpus::name_vendor`); family and model from `cpu.family`, `cpu.model`. Every CPU: `pdh-cpu` (load, clocks), `emi` (`cpu.power.package`; `NotPresent` is a limitation here: no energy meter for this CPU); `nt-proc` (processes and threads: any `proc.*` series or `cpu.thread.max_busy`; `OsBuildNotAllowed` names the Windows build of `os.build`, whose process list Perfy has not checked, PG-02); `emi.unknown_channels` names channels Perfy does not store (unchecked). Facts table (`perfy_analyze::advice::cpus::find`): no row, or a row other than the 9950X3D's (the checked one, cpu-support.md §3.1), is unchecked knowledge. AMD families 17h-1Ah: `rmsdk` (`cpu.ppt`: `source_names::rmsdk_reads`, "Tctl, PPT, TDC, EDC, the HTC limit and voltages", without Tctl while PawnIO gives it, Ok or Degraded with `cpu.tctl` in its catalogue (`Support::tctl_elsewhere`, the one rule of this line and of Now's CPU card, item 623); while its reads fail, a temporary error or the crash loop, the line adds `RMSDK_AMD_CLIENT`, AMD Software's CPU metrics, CPUMetricsServer.exe, as the likely cause, #148, #153), `pawnio` (`cpu.tctl`); CCD temperatures by `zen_thermal::ccd_layout`: a checked layout needs `cpu.temp.ccd`, an unchecked one is a line, no layout (APUs, Zen 1) none. AMD outside 17h-1Ah without a Tctl series: Not supported. Intel: `pawnio` with any of the IntelMSR metrics (`cpu.temp.package`, `cpu.temp.core`, `cpu.temp.limit`, `cpu.throttle`, `cpu.voltage.core`, `cpu.pl1.time`, `cpu.pl1.limit`, `cpu.pl2.limit`; CP2-08A); PawnIO Ok without them: this version does not load PawnIO's IntelMSR module yet, or, once the broker pins it (`intel_msr::MODULE_PINNED`, kept equal to the broker's pin by a broker test), the module returned none of the processor's registers; with them, a model outside `intel_msr::LISTED_MODELS` reads no power limits, limit reasons or core voltages (CP2-04), a listed model has one Missing line for each part the catalogue lacks (package and core temperatures, power limits by `cpu.pl1.time`, core voltages), and Intel readings stay unchecked until a tester's report (cpu-support.md §8.4, T5). Another vendor: Not supported |
| GPU | `gpu.N.name`, else the device id | The discrete GPUs (`gpu.N.kind`), else the integrated ones; vendor 1414 (Microsoft's software adapters) left out; none: None. Every GPU: `pdh` (engine load, memory). AMD (1002): `adlx` (temperatures, clocks, power, fan, VRAM) and `adl` (memory controller load). NVIDIA (10DE): `nvml`, its readings unchecked until a real card is read (compatibility.md §3.1). Intel (8086) and other vendors: Partial, no vendor library (C-D2), `d3dkmt` for the temperature. Lines name the GPU when more than one counts |
| Memory | `memory.count`, `memory.0.type` | `pdh-mem`. DDR5 with an AMD CPU: `pawnio` with `mem.dimm.temp` (Ok without it: no module answered). DDR5 with an Intel CPU: Partial, DIMM temperatures are read through AMD chipsets only. Other types: no DIMM rule |
| BIOS and board | `board.manufacturer`, `board.product` | `pawnio` with a `board.*` series: Supported; on an MSI 800-series board (`support::checked_board_family`: an MS code by `boards::ms_code` and a chipset of `nct6687::MSI_800_CHIPSETS`, `nct6687::msi_800_board`) a Note that the input names follow the family's layout, checked against HWiNFO on one of its boards, else unchecked input names (a limitation). `pawnio` Ok without: Not supported (Perfy reads the NCT6687D of MSI boards only). PawnIO missing: Partial with what installing it adds. A laptop without board readings: Not supported, as its embedded controller holds these sensors. The ACPI thermal zones (`pdh-tz`) have a note |
| Cooling | the supported AIO cooler's name; while a listed cooler sends no status report, the model the agent's detail names (`model_in` of the cooler module) | the cooler source delivers: Supported; `NotSupported` (a listed cooler that has sent no status report; Perfy does not ask for one, sensors.md §11): a passing line, Not checked; `NotPresent`: None, with a text that no supported AIO cooler was found, that Perfy reads no other AIO cooler and that fans on the board's headers show with the board sensors. |
| Storage | `disk.N.model`, with "(USB)" for a drive on the USB bus (`disk.N.bus`) | `pdh` (activity, throughput, latency), `nvme`, `ata` (`NotPresent`: no such drive); PG-03: one line per drive whose bus (`disk.N.bus`) has no health source, at most 8: RAID, SCSI, SAS Missing (behind a RAID or VMD controller, not queried for health), USB, SD, MMC Note (the adapters pass no health query), Storage Spaces and virtual disks Note (no health of their own), any other bus Missing (health from NVMe and SATA drives only); NVMe, SATA and ATA drives none. The inventory row names the bus in words ("USB", "NVMe bus") |
| Network | none | `iphlp`, `wlan` (`NotPresent`: no Wi-Fi adapter) |
| Battery | `battery.N.name` (with `battery.N.maker` when the name does not hold it; "UPS: <name>" for `battery.N.kind` `ups`) | `battery` (LAP-06, LAP-T11): "Charge, energy and charge rate" (`battery.charge`, `battery.energy`, `battery.rate`, `power.ac`) and "Design and full-charge capacity" (`battery.capacity.*`); `NotPresent` (a desktop): None, with "This computer has no battery."; while it delivers, "Battery readings: not checked on a laptop yet; values may be wrong." (Unchecked, `BATTERY_READINGS_CHECKED` false until a tester's laptop is read, DEC-151), so a laptop reads Partial |
| Frame timing | "PresentMon" | `presentmon` |

- A line reads "<what>: not read. <why>" ("CCD temperatures: not read. PawnIO is not installed or its driver is not
  running; installing it adds them."); an unchecked part reads "<what>: <what is unchecked>.". Texts pass
  `perfy_analyze::advice::words::problems` and have no exclamation mark.
- Chips (§3.6): Partial and Not supported in the warning tone, Supported, Off and Not checked neutral, None without a
  chip (and no row when nothing else is to show: a desktop's battery, no cooler and no fan). While disconnected
  Components says its states come from the last status received.
- "Copy the report" (HR-2, DEC-248 HRS-1), on its own line under the rows: copies the whole hardware report for the
  body of an issue: the text `perfy report --hardware` writes for the answers the window holds (the last status,
  diagnostics, catalogue and inventory, and the vendor runtimes of its local checks), from the same renderer
  (`cli::hwreport::Answers::render`), redacted and escaped as Markdown, so that on GitHub the lines show as plain text
  and no link, image or HTML can come from a device string; an adapter's alias is `<interface-alias>`. A report over
  60,000 characters (an issue's text holds 65,536) is not copied. A weak line under the button (accessible name
  "Copy status") says "Copied the hardware report to the clipboard, redacted (4917 characters)." or, over the limit,
  "Not copied: the hardware report has 71234 characters, too long for an issue's text. Save the report and attach the
  file." It replaced "Copy these lines", which copied the card's rows only.
- "Open the issue form" (item 439), beside "Copy the report": asks Windows to open the "Hardware support" form of
  Perfy's GitHub project page in the default browser. The window shows no link and makes no connection; the browser
  does. The click calls `Local::open_url` with the one constant address (`perfy_win::helper::HARDWARE_SUPPORT_FORM`,
  its hover text); `perfy_win::helper::open_url` refuses every other text before Windows is called, then calls
  `ShellExecuteExW` with the verb `open` (the call `start_elevated` uses: shell32 was already imported, no network
  import is added) on a worker thread that the window waits for at most 1.5 s. A line under it (accessible name
  "Issue form status") says "Opened the issue form in your browser." or, with the attention dot, "The issue form was not
  opened: <reason>. On Perfy's GitHub project page, choose Issues, New issue, then "Hardware support"." `perfy report
  --hardware --out <file>` prints, after its "written to" line, one line with the same address (it opens nothing). The
  address names the project's account, which leakcheck refuses everywhere else
  ([publishing.md](../dev/publishing.md#1-rules), the one exception).
- Invitation, last in the card, in three steps: press "Copy the report", press "Open the issue form" (the "Hardware
  support" form on Perfy's GitHub project page opens in the browser) and paste the report in the form (or, when
  it is too long, attach the file that "Save the report" writes). It says what the report holds (the hardware, the
  state of each source, the sensors' readings of the last 10 minutes and the versions of the vendor files, with no
  program names and no record of what the user did) and what it leaves out, each part checked against
  `cli::hwreport::render`: user and computer names,
  profile paths, e-mail addresses, SIDs, UUIDs, MAC addresses and interface aliases (`cli::redact::CLASSES`, the
  invitation says network adapter names), the adapters' interface identifiers, and every inventory family that is not
  hardware (`HARDWARE_ONLY`: counted by name, not listed). The form is `.github/ISSUE_TEMPLATE/hardware-support.yml`:
  it opens by saying that a report is the only way Perfy supports more hardware, as Perfy has no telemetry and sends
  nothing about the computer; then the pasted report (required) and what is missing or wrong (2026-11-25: its
  required box "I read the report before sending it" is removed, and neither the form nor the card asks the
  reader to read the report through: it is redacted, and too long to read before each issue).
  "Save the report" (HW-REPORT-BUTTON, decided 2026-10-15; `ui::report_save`) writes the same hardware report, never the
  advice report: that one names the PC's programs (games and tools, with their shares of GPU time), and its redaction
  does not cover program names. The window builds the text on a worker thread from the answers it holds (no request to
  the service, so no wait), redacted, and creates a new file `perfy-hardware-report-<local date>-<hhmmss>.md` in
  the Documents folder Windows knows (`SHGetKnownFolderPath`, also when OneDrive moved it; else
  `%USERPROFILE%\Documents`; refused inside Program Files, ProgramData or the
  Windows folder), `-2`, `-3`, ... when the name is taken, never overwriting (`perfy_win::outfile::write_new`).
  While the service is not connected it writes the report too, which says so (item 451). The line under the button reads
  "Writing the report", then "Saved to
  Documents\perfy-hardware-report-....md" with "Open the folder" (Explorer with the file selected), or why it was not
  saved, in words, with the attention dot (the file refused). The window has no other way to write the
  advice report: `perfy report` is the command-line way. "Save the report" replaced a command and its "Copy the
  command" button: `"C:\Program Files\Perfy\perfy.exe" report ...` failed in PowerShell (a quoted path needs `&`
  there), and Perfy is not on PATH. `perfy report --hardware` (compatibility.md §5, HR-1) writes the hardware report
  from the command line. The card and the report share `ui::support::Input::from_replies` and
  `cli::hwreport::support_section`.
- Now line, under the summary lines while connected and while any component is Partial or Not supported: "Hardware
  support: CPU partial, ... Some readings are missing or unchecked on this computer; Components says which and
  why.", "Show hardware support", which opens Components with the rows of the Partial and Not supported components
  open, scrolled to the first (DEC-212), and Dismiss. Dismiss stores the keys of the limitation lines in `ui.toml` (`[support]
  dismissed`); the line comes back when a new limitation appears, not when one goes.
- Tests: `ui_support` (this machine all Supported without a Now line, Intel without PawnIO, a machine without a
  discrete GPU, sources missing or absurd, the dismissal, the rows of Components, both themes); unit tests in
  `ui::support`.

### 3.9 Settings (M5)

The choices (DEC-212): Appearance, Power supply, Units and time, History and recording, in this order. The versions,
the licence, the changelog, the connection, the diagnostics and the installation are on About (§3.8).

- Colour mode (auto, dark, light).
- Numbers: "Decimal point (1 234.5)" or "Decimal comma (1 234,5)" (§5).
- Text size (UIR-36): 100, 115 or 130 %, a zoom of the whole window saved per user. Ctrl+Plus, Ctrl+Minus and Ctrl+0
  step the same saved size; egui's own keyboard zoom, which is not saved, is off (M5.310). The minimum window
  keeps its 640 x 400 points of layout at every text size: once a new size applies, the window sends its
  minimum again, which egui-winit turns into pixels with that zoom, at most 80 % of the monitor (PG-08,
  `ui::min_window_size`); before, a text size of 130 % left 492 points at the minimum width.
- Accent colour (DEC-175, `settings::ACCENT_ROW`): "Windows" (the default) or "Perfy", an option row like the
  text size, saved per user in ui.toml (`[view] accent = "perfy"`, the default not written). §4.1.
- Units and time (M5.317): "Times: Local: Amsterdam, Berlin, Bern, Rome, Stockholm, Vienna (UTC+02:00)", the zone by the display
  name Windows Settings uses (its registry id in the hover text); "Units: SI, fixed (memory and VRAM in GiB and MiB,
  IEC)"; then one row per quantity with its display unit.
- Power supply (DEC-144, DEC-146, estimated power; [sensors.md](sensors.md) §17): the supply is described by two
  things only. "Certification": "Not set" (the default: the estimates assume a supply, DEC-199), 80 PLUS Bronze, Silver, Gold,
  Platinum or Titanium, or Cybenetics ETA Bronze, Silver, Gold, Platinum, Titanium or Diamond (one option row; no
  model list, no "Other"); once one is chosen, "Rated power" (200 to 3 000 W, 850 W at first, kept when the
  certification changes). The curve line names the certification's generic 230 V EU curve and where its points come
  from. An optional price per kWh (point or comma, empty for none) with the user's own unit label (up to 12
  characters, any currency): the energy then also reads as a cost. Saved per user in the `[power]` table of `ui.toml`
  (`certification`, `rated_w`); a table written before DEC-146 with an 80 PLUS tier choice is read as
  the same setting without a note and rewritten in the new form on the next save; a damaged table is "Not set" with a note. Perfy never detects the supply.
- History and recording (#87, #88; DEC-183 to DEC-185, DEC-193; `pages::recording`), a card after Units and time,
  before the connection. The window asks `Settings` (protocol 7) at each connection, every 60 s while connected and
  on F5; a change is `SetRetention` or `SetRecording`, answered with the settings after it.
  - Served: an intro line, then "Sizes are the whole history, estimated from 15 recorded days on this PC, which
    recorded 49 % of the last 30 days" (node `History size basis`; "The sizes will show once the service has
    measured a day of recording on this PC." while no day is measured). The six choices (DEC-198) are a list of radio
    buttons,
    shortest first: 1 day, 1 week, 1 month, 1 year, 1 year + summaries forever (the default, labelled "1 year + summaries forever
    (default)"; "Keep summaries" before DEC-198, "All" before DEC-193), Everything forever ("Keep everything"
    before DEC-198); 2 years is retired (a stored 2 years is in force as 1 year + summaries forever). Each is followed by the size the whole history reaches, when, and what the choice keeps
    (`perfy_model::retention::estimate` on the reply's measured profile; hour rollups and the rest summed, an
    unmeasured minor tier counted as nothing, an unknown recording share as all the time), in SI units rounded to
    two figures (node `History size <choice>`): "about 1.7 GB after 1 year (per-second data 1 month, summaries and
    events 1 year)", "about 230 MB after 1 week (all data 1 week)". A choice that keeps a tier forever is
    anchored when its last bounded tier is full, or at 1 year when none is, and adds its yearly growth: 1 year +
    summaries forever "about 1.7 GB after 1 year (per-second data 1 month, minute summaries 1 year), then about 62 MB
    more
    each year (hourly summaries and events)", Everything forever "about 12 GB after 1 year, then about 12 GB more each year
    (everything is kept)". Without a measured day: "size not known yet (all data 1 week)". Under the list, for the
    choice in force only when it takes something away (DEC-189), a small weak line: "With 1 week: 5 Advice checks
    lack evidence; Compare reaches back 1 week" (node `History warning <choice>`; the full list in its hover text;
    the other choices' losses show in the confirmation a shorter choice opens): the Advice lookbacks the choice does
    not keep (`perfy_analyze::advice::lookback::lacking`, so 1 month too, for the SSD check's 90 days of minute
    rollups), and Compare's reach when the per-second data is kept less than 30 days (1 day, 1 week). With
    Everything forever the line warns of its growth: "With Everything forever: disk use grows without bound, about 12 GB more
    each year" ("by a year of per-second data each year" while no day is measured).
  - A shorter choice (a lower code) that deletes nothing stored (DEC-200: no tier it keeps less holds a row older than
    the cutoff of the latest run it reaches, by the service's `HistorySpan`) is sent at once, without the question and
    without the pending notice; the line under the list then says what Advice and Compare lack with it.
  - Any other shorter choice opens a framed question under the list (node `History and recording
    confirmation`): "Shorten the history from 1 year + summaries forever to 1 week? The first nightly maintenance at least
    12 hours from now deletes per-second data older than 1 week, ... Until then nothing is deleted, and you can undo
    the change here.", followed by the warnings in full, with "Shorten to 1 week" and Cancel; Cancel sends nothing.
    From Everything forever to 1 year + summaries forever it deletes "per-second data older than 1 month and minute summaries
    older than 1 year". A longer choice is sent at once.
  - While a shortening is in its grace (RS-1), a notice with the attention dot (node `History deletion pending`):
    "The history is being shortened from 1 year + summaries forever to 1 week. Nothing is deleted before <date time>; the
    nightly maintenance of <date time> deletes per-second data before <date>, ... Undo goes back to 1 year +
    summaries forever.", and "Undo: back to 1 year + summaries forever", which sends the previous choice. A deletion
    whose run is already past reads "The deletion was planned for <date time> and runs at the next nightly maintenance".
  - Recording: "On" with "Stop recording", which opens a framed question ("Stop recording? The Perfy service stops
    sampling and storing, and the agent stops ... until you turn recording on here again, also after a restart ...")
    with "Yes, stop recording" and Cancel; or "Stopped since <date time>" with the attention dot and "Turn recording
    on", sent at once. After a start that the service confirms, the window starts the agent (RS-5, DEC-189) on the
    installed service only, whether or not the agent starts at sign-in.
  - The reply's settings file error, sanitized, with the attention dot (node `Settings file problem`): "... Until you
    save these settings again, Perfy keeps recording and keeps at least the history of the last saved choice." (206b: the
    service keeps the longest choice its store recorded; the first change saved after it shows as a pending
    shortening from that choice, with Undo); a refused change in the error colour under the card ("Recording was not stopped: ..."). The controls are disabled while a
    change waits for its answer.
  - Not served: one line (node `History and recording state`) and nothing to click. A service of protocol 6 or
    older: the older-service sentence ("The Perfy service is older than this window (service protocol 6, window
    protocol 11): the history and recording settings needs the upgraded service ..."); nothing is sent to it. A
    protocol 7 service that answers `Unavailable` (since S6 only while it starts): "The Perfy service did not give its
    settings; the window asks again shortly. The service said: ..." (#191).
    An answer that does not decode (an unknown choice code): "The service's settings could not be read: ...". While
    disconnected or connecting, the shared one-line wording.
  - About's Retention row names the served choice and its tiers ("1 week: raw samples 7 days, ..."; "Keep
    everything: raw samples, 1-minute rollups, hourly rollups, events, sessions and inventory snapshots are all
    kept"), else the fixed retention.
- Recording stopped (DEC-184): while the service says recording is stopped, every page, Settings included, shows a
  line above the page with the attention dot: "Recording has been stopped since <date time>: Perfy samples and stores
  nothing until it is turned on again in Settings, History and recording." and, except on Settings, "Open Settings"
  (one node `Recording stopped banner`). It is not drawn while disconnected (the disconnected banner says why).
  Bottlenecks names a gap that reaches into the current stop "Not recorded: recording stopped in Settings since
  <date time>" (the Timeline reply carries no cause; older stops keep the generic line, which now lists "recording
  stopped" among its causes); Measurements' gap lines count "recording stopped" from the gap reason of protocol 7.
  The System log is read for the stopped time afterwards (R412-F04): Windows keeps its own records while recording is
  stopped, so once recording is on again the `eventlog` source reads the events written meanwhile, with their times,
  and D15 and the stability watch count them, while the Timeline shows that time as not recorded
  ([sensors.md](sensors.md) §20); the first read likewise reads the 30 days before installation.
  Tests: `tests/ui_recording.rs` (sizes in the three themes, Cancel and the shortening with Undo, a longer choice,
  the stop and the banner on every page with RS-5, a console host starting no agent, an older service, a service
  that does not serve the settings, an unknown choice code, absurd answers, the Measurements gap line),
  `ui_timeline` `a_gap_of_a_stop_of_recording_is_named_in_both_themes`, the hostile settings of `ui_faults`, unit
  tests in `pages::recording`, `source::trace_settings` and `source::pipe` (`os_an_older_service_is_sent_no_settings_request`,
  `os_a_service_that_does_not_serve_the_settings_says_so`).
- Not built: a read-only view of the effective service configuration (readers, vendor sources, the app→workload map
  and the optional WAN speed). Apart from the history choice and the recording switch above (reader SIDs only,
  rate-limited; ipc.md §6.2), no pipe request changes configuration; changes are admin edits of `config.toml`
  followed by `PARAMCHANGE` (ADV-03).

#### 3.9.1 CHANGELOG.md

Status: done: the format and build side (xtask, N1 track x) and the window side (About's "Changelog" button).

- One entry per bundled release (the MSI version), newest first. Releases up to 0.1.233 have a few summary entries by
  milestone instead of one per release; such an entry is headed with the last version of its group and its one-line
  summary names the range ("Summary of the releases 0.1.86 to 0.1.113.").
- Layout: `# Changelog`, free intro lines, then `## Unreleased` (at most one, first) or `## <x.y.z> - <yyyy-mm-dd>`
  (the build date in UTC).
  Under a heading: an optional one-line summary, then 1 to 10 bullets (`Unreleased`: 1 to 12) written `- text`, a
  continuation line indented by two spaces, at most 300 characters per bullet. Versions fall and dates do not rise
  down the file.
- Content: what a user of the window sees or gains, in plain words. No item IDs (`M5.12`, `BC-285`, `DEC-130`, `D2`; a
  few product names such as DDR5 are allowed), no commit hashes, no internal crate names.
- Text is printable ASCII only: the window draws the file with its built-in fonts, so no accents or typographic
  characters; write `->` and `-`.
- `cargo xtask changelog --draft [--version x.y.z] [--since <commit>]` prints the heading and the commit subjects since
  the previous release, grouped (window, advice, collection and storage, installer, security, other, records) with their
  item IDs for the editor. The previous release is the last row below the version in
  [../dev/releases.tsv](../dev/releases.tsv) (`version`, build date, stamped commit, tab-separated; the orchestrator adds
  the row when a package is staged, with the commit of its lint record). The orchestrator rewrites the draft for users;
  while work lands, user-visible changes are added to `Unreleased` and the heading is renamed at release. Between two
  releases the file may hold the placeholder `- Nothing yet.` (the check needs one bullet); About does not list an
  `Unreleased` entry that holds only the placeholder (ABOUT-UNRELEASED, `changelog::shown`). One with changes is
  listed: the window cannot tell a release package from a development one, and a release has none.
- `cargo xtask msi --version <x.y.z>` refuses to start unless `CHANGELOG.md` is valid and has an entry for that version
  (an `Unreleased` heading does not count). A build without `--version` gets a time-derived development version, needs no
  entry and records `changelog: none (development version)` in its lint record; a release uses `--version`.
- Tests: the parser, the entry rule, the register and the draft grouping are unit tests in `xtask/src/changelog.rs`;
  the committed file is parsed by a test (`the_committed_changelog_is_valid_and_its_releases_are_registered`), so the
  format is enforced at every gate.

### 3.10 Know your PC (104 LEARN, DEC-157)

Lessons on what the parts of this PC are and how they work, chosen by the hardware Perfy has read and quoting this
PC's own values: the theory, while Advice (§3.7) is the practice. Code: `ui::learn` (`text` parser, `cond`
conditions, `slots`, `lessons::ALL` and the wording checks), `ui::pages::learn` (the page), `ui::facts` (the flat
fact lookup shared with the Hardware support card). Proposal of 2026-11-01: `git show 8d0a6152:docs/dev/proposals-2026-11-01-learn.md`; picks in DEC-157.

- **Side bar**: "Know your PC", after Advice (Ctrl+9, kept when About replaced Sensors & coverage, DEC-212), ui.toml key
  `learn`.
- **Lists**: "For your PC" holds at most 6 lessons that apply to this PC, those linked from an Advice item to act
  on (Alert, Advised) first and marked "Advice points here", then module order (no history, no read
  state). "All topics" lists the lessons that apply by module (0 Reading Perfy, 1 Processor, 2 Memory, 3 Graphics,
  4 Storage, 5 Power and cooling, 6 Your workloads, 7 BIOS, firmware and drivers, 8 Laptops, 9 Windows and
  background). "N topics are for other hardware" and the "Show all topics" check box add the others, marked "For
  other hardware", shown in their general form; the switch lasts for the session (no preference).
- **Look** (DEC-174, §4.1): the page header (graduation cap, title, intro). "For your PC" is a grid of tiles, three
  across at most (at least 230 points each), each with its module's icon and name, the lesson's title and, for a
  lesson behind an Advice item, the chip "Advice points here" in the warning tone; the tiles of a row share one
  height. "All topics" is one card per module, in two columns from 360 points each, a module going to the column
  with fewer rows so far: the module's icon and title, a one-line summary (`MODULE_CARDS`, named `Module summary:
  <module>`) and one row per lesson (a chevron; the chip "For other hardware" on the lessons for other hardware).
  Tiles and rows are painted, one button named by the lesson's title each.
- **Lesson view** (a text column of at most 740 points, about 90 characters, left-aligned, narrower with the
  window; the topic lists keep the page width): "Back to the topics", the module's icon and name, the title at the
  title size, the essentials at the reading size (15 points), a collapsed "More detail", the sources line
  ("Based on this PC's facts as Perfy reads them and general knowledge.") and, when the lesson links Advice rules,
  the button "Advice checks this on your PC" (to the Advice page, not to a verdict), then "Previous topic" and "Next
  topic" in the order of "All topics" as shown (the topic's title in their hover text). This PC's values are set
  apart in the semibold weight, and in the essentials a run of paragraphs that quote them is gathered in an "On
  your PC" callout with the module's icon (`learn::Line`: the filled text and its value ranges; ranges that do not
  fit the text give the whole text, never a panic). A new view starts at the top of the page (BC-2904). A lesson
  for other hardware says so in one line ("This topic is about hardware this PC does not have, so it is written for
  any PC."), with the chip "For other hardware", and has neither the link, nor "this PC's facts" in its sources
  line, nor an "On your PC" callout (the general form reads no fact).
- **Without the service**: with no connection, while connecting, or before the first inventory, the lessons whose
  condition is `always` show, in their general form (§3.10.1), with one line saying the topics about this PC's
  hardware need the service's inventory. The page never fails on facts: absent, unknown or absurd values remove their paragraph (AGENTS.md §15),
  and a failure of the page shows the shell's notice (BC-760).
- **"Why?" links**: an Advice item whose rule id (the first word of its id) is in an applying lesson's `links` has
  a "Why?" button (accessible name `<item id> why`) that opens that lesson. Each rule id is linked from one
  lesson at most (a test over `lessons::ALL`), so the routing never depends on the order of the lessons. A Hardware support row with a limitation (Partial, Not supported, Off since DEC-166, or a missing, unchecked or
  off line) has "Why?" (`<component> why`) when an applying lesson names the row in `support`.
- **Tests**: `ui::learn` unit tests (conditions, the parser on malformed files, slots with absent, NaN, huge and
  hostile values, the wording, overlap, link, slot, vendor and size checks over every lesson, a property test that
  no vendor lesson shows on other vendors' facts, a slow campaign of 10^6 random conditions and fact sets);
  `tests/ui_learn.rs` (the fixture machines' lessons and texts, golden `learn-machines.txt`; the page in both
  themes, narrow windows, no connection, absurd facts, the fault notice, "Show all topics", both "Why?" links; the
  page text golden `learn-page.txt`); the shell tables of `ui_shell`, `ui_faults` and `ui_widths`.

#### 3.10.1 Lesson files

- One file per lesson, `crates/perfy/src/ui/learn/lessons/m<module>/l<module>_<n>.md`, ASCII, LF line endings
  (CR before LF is tolerated), at most 8 KiB, compiled in through one entry of `lessons::ALL`. Parsed once at the
  page's first use; a file that does not parse is left out of the page and fails the tests.
- Header between two `+++` lines, one `key = value` per line, no quoting; every other key, or a key given twice,
  is an error:

  ```
  +++
  id = 1.3
  title = 3D V-Cache: the large cache and the CCDs
  module = 1
  applies = cpu.vendor = "AuthenticAMD" and any(cpu.pkg*.ccd*.l3_bytes >= 64 MiB)
  links = D5
  support = cpu
  sources = measured, general
  +++
  ```

  - `id`: `<module>.<n>` without leading zeros, unique, never shown; its module is `module` (0-9).
  - `title`: 1 to 60 characters, no final period, no slot.
  - `applies`: a condition (§3.10.2); `always` for a general lesson.
  - `links` (required, may be empty): Advice rule ids, day-0 (`D1` to `D14`) and telemetry (`GAME.cpu1t`,
    `X.power`, ...); a test checks each against perfy-analyze's `RuleId::ALL` and `RuleKey::id`. The page adds
    "Advice checks this on your PC"; the lesson does not write it.
  - `support` (optional): Hardware support rows (`cpu`, `gpu`, `memory`, `board`, `cooler`, `storage`, `network`,
    `frames`) whose "Why?" opens the lesson.
  - `sources`: any of `measured` (this PC's facts), `table` (Perfy's own tables of hardware facts, such as the CPU
    table of cpu-support.md), `general` (general knowledge, reviewed as text).
- Body, a small subset of Markdown: `## ` headings, paragraphs (consecutive lines joined), `- ` items (one level;
  an item continues on the next lines until a blank line, a new item or a directive), `{slot}` placeholders,
  conditional blocks (`[if <condition>]`, an optional `[else]`, an optional `[general]` after the first branch or
  the `[else]` one, then `[end]`, not nested; headings, paragraphs, items and slots inside, no slot in `[general]`), and one line `---more---` (never inside a block) before "More detail". Errors: the characters
  `` ` `` `*` `<` `>` `|` `\` `#` `[` `]` `_` and a `}` outside a slot in a text, a line starting with `-`, `+` or `=`
  that is not an item or `---more---`, a numbered list, a control character, a non-ASCII byte, a line over 2 200
  bytes, more than 160 blocks, more than 16 slots in a text, an unclosed or nested block, a second `[else]` or `[general]`, an `[else]` after
  `[general]`.
- A paragraph, item or heading with a slot that has no value is removed whole; a heading whose section ends empty
  is not shown. An `[if]` shows its first branch when its condition is true, its `[else]` branch when false,
  neither when unknown, and never its `[general]` branch. The general form (a lesson for other hardware shown by
  "Show all topics", and every lesson while the service has sent no inventory) reads no fact and never contradicts
  itself (decision of 2026-11-03, DEC-157): text outside blocks shows as usual with every slot absent, and a block
  shows only its `[general]` branch, nothing without one. A `[general]` branch is written for any PC ("On AMD
  processors the limits are called PPT, TDC and EDC; on Intel processors PL1, PL2 and Tau."), never "your"; a
  vendor word there needs the lesson's own condition for that vendor, a second vendor in the same text, or a
  sentence opening with "On" that names it (tests).
- Sizes (tests): essentials 40 to 220 words (the longer branch of a block counts, and of consecutive blocks, the
  vendor variants, the longest; aim at 80 to 160), "More detail"
  at most 320 words (aim at 250).

#### 3.10.2 Conditions

```text
cond   := or
or     := and ("or" and)*
and    := unary ("and" unary)*
unary  := "not" unary | "(" cond ")" | atom
atom   := "always"
        | KEY ("=" | "!=" | "^=") STRING                        ^= is "starts with"
        | KEY ("=" | "!=" | ">" | ">=" | "<" | "<=") NUMBER [UNIT]
        | "has(" PATTERN ")"
        | "any(" PATTERN op value ")"                           some matching key compares true
        | "count(" PATTERN ")" op INTEGER                       the number of matching keys
        | "any(" PATTERN "where" cond ")"                       some instance's own keys make cond true
        | "count(" PATTERN "where" cond ")" op INTEGER          the instances whose keys make cond true
        | "source(" NAME ")" ("ok" | "unavailable")
UNIT   := KiB | MiB | GiB
PATTERN: a key whose segments may hold one * standing for an index: cpu.pkg*.ccd*.l3_bytes, gpu.*.kind
```

- Keys are the inventory snapshot's (sensors.md §12; `ui::facts`): lower-case segments of letters, digits and `_`.
  Values are trimmed; a blank value is absent.
- Three-valued: a missing fact makes its atom unknown; `not` keeps unknown; `and` is false if a part is false, true
  if all are true; `or` is true if a part is true, false if all are false. A lesson shows only when `applies` is
  true (fail closed). Without an inventory every atom but `always` is unknown, `has` and `count` included; with one
  they are never unknown. `any(PATTERN op value)` with no matching key is unknown.
- Numbers: a fact compares as a number when it is `<number>` or `<number> <unit>`. A condition with a byte unit
  compares in bytes with a bare number (the `*_bytes` facts) or a byte-unit fact (`32 GiB`); one without a unit
  with a bare number or a non-byte unit (`6000 MT/s`). Any other pairing, a list (`30.00, 60.00 Hz`) or a non-number
  (NaN, infinities, more than 24 digits) is unknown.
- `where`: PATTERN ends with an index (`gpu.*`, `disk.*`, `memory.slot.*`) and the keys inside are relative to the
  instance: `any(gpu.* where device ^= "1002:" and kind = "discrete")`. `any ... where` is unknown without
  instances; `count ... where` counts the instances whose condition is true. At most 64 instances.
- `source(NAME) ok` holds for Ok and Degraded, `unavailable` for Unavailable and Disabled (the status About's
  Sources table shows: one per source name, each of the agent's GPU sources by its own state, §3.8.1,
  `sensors::shown_sources`; item 338); a source the status does not list is unknown.
- Bounds: 2 048 bytes, 64 atoms, nesting depth 8; a malformed condition is a parse error.

#### 3.10.3 Slots

Values from the facts and the source states only, formatted as the window writes them (number style, no-break
space before a unit) and escaped by `perfy_model::sanitize` (at most 120 bytes):

| Slot | Value |
|---|---|
| `{fact:KEY}` | a `*_bytes` fact in KiB, MiB or GiB ("96 MiB"); any other as written ("6000 MT/s") |
| `{count:PATTERN}` | the number of matching keys ("0" is a value) |
| `{cpu_name}` | `cpu.name` without (R) and (TM) marks |
| `{core_count}`, `{thread_count}` | the sums of `.cores` and `.lps` over every core group |
| `{ccd_count}`, `{ccd_cores}` | package-0 groups of kind `ccd` (2 or more), their cores when equal |
| `{vcache_ccd}`, `{other_ccd}` | bare CCD indexes on an AMD CPU with one V-Cache CCD (`other_ccd` with exactly two) |
| `{vcache_l3}`, `{other_l3}` | their L3 with its unit |
| `{p_core_count}`, `{e_core_count}` | the cores of the `p_cores` and of the `e_cluster` groups |
| `{render_gpu}`, `{render_gpu_vram}`, `{render_gpu_vendor}` | the first discrete GPU, else the first integrated one (never the 1414: software adapter): its name, its dedicated memory, "AMD", "NVIDIA" or "Intel" |
| `{gpu_count}` | GPUs with a PCI id other than 1414: |
| `{display_refresh_max}` | the highest rate of any `display.N.refresh_rates`, with "Hz" |
| `{memory_total}` | the sum of `memory.N.size` (absent when `memory.count` names more modules than sizes) |
| `{source_count}` | the sources that deliver (Ok or Degraded) |
| `{cpu_ppt}`, `{cpu_tjmax}`, `{cpu_base_power}`, `{cpu_turbo_power}` | the row of Perfy's CPU table for `cpu.name` (`advice::cpus`): the stock PPT (AMD), the temperature limit ("95 degrees Celsius"), the base and maximum turbo power (Intel) |
| `{e_cluster_count}`, `{e_cluster_l2}` | the `e_cluster` groups and their L2 when every cluster has the same |
| `{fast_l3}`, `{compact_l3}` | on an AMD CPU with two efficiency classes or more: the largest L3 of the highest class and of the others (their cores are `{p_core_count}` and `{e_core_count}`) |
| `{memory_rated_speed}` | the rated speed every module's part number decodes to (`advice::part`) |
| `{memory_channels}`, `{memory_slot_list}` | the channels of the populated modules (`advice::slots`; absent when one is unknown); their locators with the channel ("DIMMA2 (channel A) and DIMMB2 (channel B)") |
| `{memory_peak_bandwidth}` | 8 bytes times the lowest configured speed times the channels, in GB/s with one decimal |
| `{render_gpu_bar}`, `{render_gpu_rebar}` | the render GPU's largest BAR and its Resizable BAR state (`on`, `off`; absent when unknown) |
| `{igpu_name}`, `{igpu_vram}` | the first integrated GPU's name and memory |
| `{display_frame_period}`, `{display_vrr}` | 1000 ms over the highest refresh rate (1 to 1 000 Hz), one decimal; the VRR range of the display with that rate (absent when not advertised) |
| `{disk_list}`, `{system_disk}`, `{nvme_model}` | up to 8 drives as "model (NVMe SSD, SSD, hard disk or unknown type)"; the drive holding Windows; the NVMe drive, the system one first |
| `{board_name}` | `board.manufacturer` and `board.product` |
| `{self_budget_share}` | Perfy's budget of 1.5 % of one core over the logical processors, two significant digits ("0.047 %") |
| `{battery_design}` | the design capacity of the first system battery that reports watt-hours, in the window's number style ("70.0 Wh") |

#### 3.10.4 Wording checks

Every title and text of every lesson (slots written as a number) passes `learn::lessons::problems`: the window's
words rules (`perfy_analyze::advice::words::problems`: no rule, milestone or decision id, no inventory key, no
classifier code, no `snake_case`), no sentence opened by an instruction verb (enable, disable, set, buy, update,
upgrade, raise, lower, increase, decrease, reduce, install, uninstall, turn, change, check, open, close, run, try,
use, consider, switch, replace, move, remove, select, choose, keep, avoid, make, add, go, click, press, reset,
restart, reboot, apply, adjust, overclock, undervolt, tune), no advice or verdict phrase (you should, you must, you
need to, you can set, you can change, we recommend, recommend, consider, make sure, be sure, too low, too high, too
hot, too slow, too little, too much, is/are/was/were limited by, runs below, below its rating, is wrong,
misconfigured, not optimal, suboptimal), and no sentence with "set" and a value with MT/s, W, %, MHz, GHz, mV or V.
No text equals an Advice title or holds one of three words or more, or holds a clause of five words or more of an
Advice action (the advice goldens). Vendor words (AMD, Ryzen, Radeon, EXPO, Adrenalin, Smart Access Memory,
PPT, TDC, EDC, Tctl, V-Cache; Intel, Core Ultra, XMP, Thread Director, PL1, PL2, XeSS, Arc; NVIDIA, GeForce, DLSS,
RTX) stand under a positive condition for that vendor (`AuthenticAMD` or `1002:`, `GenuineIntel` or `8086:`,
`10DE:`). Temperatures are written "degrees Celsius". Every factual claim cites a design document or is reviewed
as general.

## 4. Theming

- Three modes: auto (default), dark, light, mapped to egui `ThemePreference::System`, `Dark` and `Light`. Auto follows
  the Windows app theme: with a dark app theme, auto resolves to dark.
- The preference is per user. eframe's `persistence` feature is excluded by the pinned feature list (§8), so
  `perfy.exe` stores the preference itself in `%APPDATA%\Perfy\ui.toml` (its keys include `theme` and `number_style`).
- Resource colours are fixed per resource and defined for both themes. Meaning never relies on colour alone: Capped
  and gaps are hatched, confidence is written in words with a percentage, and lanes carry text labels.
- A test checks that `ThemePreference::System` follows an injected OS theme.
- Status tones (BC-480, `ui::tone`): the warning colour marks what the user should look at or can act on; an
  expected or normal state (no agent in the session, no device, not configured, not built, no game for the frame
  capture, a source the service does not list, the status not received yet) is one plain weak line without a dot;
  the error colour marks a real failure (a stopped broker or driver, a crash loop, a refused runtime).
  Another tool holding the bus, a temporary fault and a hung or panicked source being restarted are warnings. While
  the service is not connected every live state is weak: the disconnected banner says why. Now's absence lines and
  state cells and the status dots of About's Sources table and Components' sources take their colour from this one mapping. A warning line is one
  pattern (LA-06): the dot carries the tone, the explanation is in the text colour; a short status word ("Not
  comparable") may take the tone.
- Source standing (DEC-166, `ui::tone::standing`, BC-2750): every page reads a source's state through one
  classification, pinned for every reason code by `crates/perfy/tests/golden/standing.txt`:

  | Standing | Status and reason | Tone |
  |---|---|---|
  | Reads | Ok | good |
  | Off | `Disabled` (any reason); Unavailable with `UnexpectedSideEffect` (the broker's safety stop, which the collector forwards as Unavailable), `StopNotRecorded` (the same stop whose mark the broker could not write, DEC-173), `DisabledByConfig` or `RecordingStopped` | weak; a safety stop is to look at where the user can act (its row of About's Sources table and of Components' What Perfy reads, Now's off notice) |
  | NotHere | `NotPresent`, `NotSupported`, `NeedsUserSession`, `NoUserLoggedOn`, `NoAgentInSession`, `BuiltWithoutFeature` | weak |
  | Passing | Degraded (any reason); `Contended`, `Transient`, `Hung`, `Panicked`, `PartRestarting` | warning |
  | Fault | every other reason (`BrokerNotRunning`, `DriverNotRunning`, `CrashLoop`, `SignatureInvalid`, `VendorRuntimeMissing`, ...) | error |

  The Off reading of an Unavailable `UnexpectedSideEffect` rests on the broker publishing that reason only with
  its `Disabled` state; `tone::tests::the_broker_publishes_its_safety_stop_only_as_disabled` reads the broker's
  supervisor and fails if a publish of the reason names another state.

### 4.1 Visual system (DEC-174)

One set of design tokens gives every page the same look (`ui::look`, "Slate" chosen of three rendered
proposals, 2026-11-05); the shared components that read them are in `ui::kit`. The tokens live in the egui context
(`look::install`, `look::current`), never in a global.

- **Fonts**: Inter (Regular, Medium, SemiBold) for text and Lucide for icons, embedded and cut down
  (`assets/fonts/README.md`, dependencies.md §11.4). Inter is first in every text family, Lucide second (first in
  `Monospace`, where egui's Hack has Powerline glyphs at the same code points), egui's bundled fonts after them and,
  on a CJK display language, a Windows font last (PG-09). Inter's digits are tabular. The window installs the fonts
  in its first frame (`App::ui`, so that tests and the gallery draw as the window does) and the look once they are in
  effect; widgets ask `fonts::medium_in` and `fonts::semibold_in`, which fall back to `Proportional` before
  (BC-2905).
- **Text scale**, points: caption 12.5, body 14 (egui's `Body` and `Button`), subheading 16, heading 19, title 26,
  reading (a lesson's running text) 15. Headings and titles in the semibold weight, the side bar and chips in the
  medium one. The top bar's text is one step under the body (13), so that the live line keeps its room beside the
  time offset (BC-2850).
- **Spacing**, points: xs 4, s 8, m 14, l 20, xl 28. Rows are 4 apart (egui uses 3); the room is between cards
  (m inside, l between) and around a page's header (xl).
- **Surfaces** per theme (all pairs checked by `look::tests` at 4.5:1 or more): the page, the chrome (side bar and
  top bar), the card, its hairline border, the hover tint, text, weak text, the accent, a fill tinted with the
  accent and the text on that fill. Dark: page `#14171C`, chrome `#101317`, card `#1B1F26`, text `#E4E7EB`, weak
  `#9AA3AE`, accent `#4CC9DE`. Light: page `#F3F5F7`, chrome `#E9ECF0`, card `#FFFFFF`, text `#1A1E24`, weak
  `#58616D`, accent `#0B7285`. The plot background stays egui's (the chart palette is checked against it, §4 and
  `ui::palette`); the tiles' chart fill takes egui's text grey, not the brighter text, so that their weak text keeps
  4.5:1.
- **Accent**: marks the current page, selection, links and the "On your PC" callouts; never a status (the ok,
  warning and error colours keep that role, BC-480) and never a chart series. It follows the accent colour of
  Windows Settings (DEC-175, `ui::accent`): `HKCU\Software\Microsoft\Windows\DWM\AccentColor` (0xAABBGGRR),
  read through `Local::windows_accent` (one registry read; `perfy_win::reg::hkcu_dword`) at the first frame and
  every `app::ACCENT_PERIOD` (2 s), so a change in Windows shows without a restart. For each theme the colour is
  moved towards white (dark theme) or black (light theme) until it keeps 4.5:1 on the page, the card and the
  hover tint; the tinted fill is the accent over the card at a fifth (dark) or a sixth (light), and the text on
  it is moved likewise until it keeps 4.5:1 (`accent::surfaces_with`, checked over 4 000 random colours). Settings,
  "Accent colour: Perfy", or no value from Windows, keeps the look's cyan. Only the accent tokens change; the
  surfaces and texts are the look's.
- **Radii**: cards and callouts 10, buttons, chips and side-bar entries 6.
- **Side bar**: 196 points, each entry the page's icon and title, the current page on a pill of the accent fill.
  Below a window width of 1 000 points it is a rail of icons, 52 points wide (the Advice count small at the icon's
  top right; the page's name stays in the accessible name and the hover text), so that the narrowest window (640
  points) keeps its page width. The page's left margin is xl, m with the rail.
- **Components** (`ui::kit`): `page_header` (icon, title, intro named as before), `section_header`, `card` and
  `card_frame` (also used by `widgets::card`, `card_row` and Now's tiles), `chip` (a label node named by its text),
  `callout`, `list_row` and `tile` (painted: one button named by its title, each chip a node of its own), `nav_item`,
  `empty_state`, `icon` (decoration, never in an accessible name). A status line led by a dot uses
  `widgets::with_dot` (a hanging indent, BC-2903).
- **Icons** (`ui::icons`): the 86 Lucide icons of `assets/fonts/icons.txt`, one constant each; a page's icon is
  `Page::icon`.
- **Tests**: `look::tests` (contrast of every text on every surface), `ui::fonts` tests (the fonts parse, family
  order, tabular digits, every icon has a glyph), `ui_shell` (the rail opens every page; weak text on the look's
  page; the hanging indent), and the width, contrast and layout suites of every page at the look's sizes.

## 5. FormatProfile and units

- `FormatProfile` = decimal separator, group separator, date pattern, time pattern, time zone. Production takes the
  separators from the number style in Settings, dates `yyyy-MM-dd`, times `HH:mm:ss` and the OS time zone
  (`FormatProfile::production`); tests inject it, together with the clock.
- A custom profile: en-US base with decimal comma, space as group separator, `yyyy-MM-dd`, `HH:mm:ss`; time zone
  W. Europe Standard Time (DST ends 2026-10-25, when local 02:00-03:00 occurs twice; the local axis shows the repeated
  hour). The measurement setting is U.S. (`LOCALE_IMEASURE` = 1) and is ignored: units are always SI.
- Timestamps are stored in UTC and shown in local time per the profile.
- CSV export always uses '.' as decimal separator and ',' as field separator, whatever the profile (the user's list
  separator equals the decimal separator).

| Quantity | Display unit | Stored resolution |
|---|---|---|
| Utilisation | % | 0.1 % |
| Saturation score (`label.score.*`) | none: 0 to 1 with 2 decimals, as Bottlenecks writes it (D3, `format::is_score`) | 0.001 |
| Temperature | °C | 0.1 °C |
| Power | W | 0.1 W |
| Current | A | 0.1 A |
| Voltage | V (mV resolution) | 1 mV |
| Clock | GHz with 2 decimals, MHz below 1 GHz; MHz in the Now per-core table (UIR-24) | 1 MHz |
| Display refresh rate (`session.display.refresh`) and any hertz value below 1 kHz | Hz with 2 decimals ("143.98 Hz"; BC-3161, item 408: `format::LOW_HERTZ`; the clock units gave "0 MHz"); listed in the Measurements picker under Session | 0.01 Hz |
| Fan and pump speed | rpm | 1 rpm |
| Energy | J; battery values in Wh | 1 mJ (deltas) |
| Memory, VRAM | GiB, MiB (IEC) | 1 MiB |
| Storage capacity | GB, TB (SI) | - |
| Storage throughput | MB/s (SI) | 1 KiB/s |
| Network throughput | Mbit/s, Gbit/s (bit/s with SI prefixes) | 1 KiB/s |
| Frame time, latency | ms with 1 decimal; µs below 1 ms, s from 1 s (UIR-24) | - |

A value written as text never has a decimal finer than its metric's resolution in the catalogue (the finest of its
sources): a whole-kelvin NVMe temperature reads 48 °C, a whole-percent fan duty 100 %, a network rate stored in
1 KiB/s steps in whole kbit/s, as the store and the export keep them (`format::scale_value`, BC-337). Axis ticks
keep the decimals of the table. Durations of a minute or more read in minutes and seconds ("30 min 10 s"), no time
at all reads "0 s", event rates of 100/s or more and duties have no decimals (M5.311). A negative number takes
U+2212 MINUS SIGN ("−56 dBm"), never the hyphen-minus (M5.312).

Unit and locale rules for all code: [../dev/conventions.md](../dev/conventions.md) §7.

Format tests use three profiles: a custom profile (decimal comma, space grouping), a day-first profile (no-break space as group separator) and plain
en-US, covering °C, W, GHz and bytes. A DST test covers 2026-10-25 00:00-04:00 Europe/Berlin: UTC storage unchanged,
repeated local hour visible.

## 6. Accessibility and AccessKit testing

- eframe's `accesskit` feature exposes the UI to Windows UI Automation. Rule: every widget and every displayed value
  has an accessible label. AccessKit does not expose plot contents, so each plot also carries a text summary (series,
  range, last/min/max; built for Measurements, §11), and the Components and Compare pages show key values as labelled
  text.
- AccessKit is on from the moment an accessibility client (a screen reader, Accessibility Insights, any UI
  Automation client) asks for the tree (eframe's `InitialTreeRequested`), and on Windows it stays on until the window
  closes: accesskit_winit 0.34 drops the deactivation handler, so eframe's `AccessibilityDeactivated` never comes. The
  test harness keeps it on. While it is off and no widget has the keyboard focus, Now draws a card that lies wholly
  outside the view as its place only, as high as the card was when laid out last at that width
  (`widgets::may_place_hidden_cards`, `card_columns`, `card_or_place`; item 509), so that the page keeps its height,
  its scroll bar and its scroll position:
  - every card is laid out again in the first pass after what shapes the cards changed (`now::CardsShape`: the
    catalogue, the status, the inventory, the drives' numbers, the records, the connection, the first data), and at
    least every 5 s (`CARDS_LAID_OUT_EVERY_US`), so that a place follows the cards' contents (rows that come with the
    data, a capture that stops, a drive that goes idle) within 5 s; a card whose contents changed since takes its new
    height when it comes into view. Not at every second of data: egui drops the shaped texts of a card not laid out in
    a pass, and laying every card out again shapes them all anew (1.3 ms for the gallery's desktop);
  - each time, every card is laid out in two passes in a row before any is placed (item 536): egui 0.37 sizes a
    grid's rows and columns from the grid's previous pass and draws a new grid invisible, so the first pass after a
    change, or after 5 s of places, can leave a card a few points from its height (the gallery's board card 4 points
    short when the whole replay arrived in the window's first pass); the second pass gives the height kept;
  - every card is laid out in the pass in which a tile asks to scroll to its card: egui computes the scroll's target
    once, from the card's place as laid out in that pass;
  - the page's last card (Processes, with Open Task Manager) is always laid out: with nothing focused, Shift+Tab gives
    the focus to the last widget laid out in the pass before (egui 0.37), which is then the same as without placing;
  - a place takes the automatic id a laid-out card takes, so that every widget after it keeps its id (focus, presses
    and hovers follow widgets by id);
  - nothing is placed, and no height kept, in a pass egui will discard (every rectangle reads as hidden in it).

  With AccessKit on, or once Tab gave a widget the focus, every card is laid out, so that a screen reader finds every
  value and Tab reaches every button. So the gain of placing applies only in a session where no accessibility client
  asked for the tree, and only to the cards outside the view: at the top of the page in a window 900 points high, 6 of
  the 8 cards of the gallery's desktop; scrolled down, or in a taller window, more cards are laid out. Measured with
  `ui_pass_cost` as the window draws it with no accessibility client (release, 176 series, 1280 x 900 points, at the
  top of the page, median of 5 runs under other builds' load, 2026-12-20): the first pass of a second of data 2.87 ms
  before item 509, 2.72 ms with the kept tiles alone and 1.78 ms with the cards placed; a pass with nothing new to show
  2.27, 1.80 and 0.95 ms. Every 5 s, and after a change of what shapes the cards, the pass that lays every card out
  again costs about 1.3 ms more. Through the test harness (AccessKit on, every card laid out) the first pass does not
  change (4.42 and 3.81 ms, within the load's noise) and a pass with nothing new goes from 3.61 to 2.59 ms. Tests:
  `ui_now_pass`, `widgets::tests::a_card_outside_the_view_keeps_its_place`,
  `widgets::tests::a_pass_to_be_discarded_places_no_card_and_keeps_no_height`.
- Tests use `egui_kittest` with `default-features = false` (no `wgpu`, `snapshot` or `eframe` features). They find
  widgets through AccessKit queries (`get_by_label` and similar) and step the UI with the harness.
- Harness defaults: dark and light runs; fixed window size and scale (1 pixel per point); bundled fonts only; fixed
  step time; injected clock and `FormatProfile`; Windows as the OS (the builder options need no `snapshot`
  feature, §11).
- Test kinds:
  - behaviour tests with the replay `DataSource`: navigation, page content, theme switching, error states
    (`NoAgentInSession`, protocol mismatch, source `Unavailable`);
  - integration tests: the real pipe client against a console host (`perfy-collector --console --data-dir <temp>
    --pipe perfy-test-<uuid> --source replay:<trace>`), checked through AccessKit queries;
  - theme test (§4) and format tests (§5);
  - a glyph test for °, µ, ≤ and the U+00A0 / U+202F separators (`Fonts::has_glyphs`), and a scan of every
    string literal under `crates/perfy/src/ui` against the bundled fonts (BC-370; the fonts have no arrows, so a
    change reads "old -> new").
- No GPU pixel-snapshot tests (decision): wgpu snapshots add 57 dev crates and their images change with GPU drivers.
  Screenshots (§7) are reviewed by eye.

## 7. Screenshots procedure

1. The images show the review gallery's synthetic data (`examples/gallery/machine.rs`, built from the metric
   catalogue, with placeholder process names): never this machine's data. They must pass `xtask leakcheck`.
2. `cargo xtask screenshots` builds and runs `examples/gallery --readme` (release) with the glow backend, in-memory
   sources, a fixed window of 1280 × 800 pixels (1280 × 1300 for Advice) at 1 pixel per point, an injected clock, UTC
   and the decimal point, in English.
3. For each README page (Now, Advice, Measurements on its memory view over 1 h, Bottlenecks, Compare, Components,
   Know your PC, Settings; the scenes listed in `README_SCENES`, #205), in one theme (dark by default), the example sends `ViewportCommand::Screenshot`, receives the
   image in the screenshot event, drops the empty rows under the content (it keeps 16 px under the last row that
   differs from the empty page, `crop_empty_bottom`: the row above the bottom edge, since the window draws the side
   panel's bottom border on the edge, a row within egui's dithering of one level being empty too; BC-139) and
   writes a PNG with the `image` crate already in the UI tree, to `docs/screenshots/<page>-<theme>.png`. GitHub
   scales README images down to its text column, so the 1280-pixel width keeps the text larger there than a wider
   window would.
4. eframe's `__screenshot` feature is never enabled (it writes files driven by the `EFRAME_SCREENSHOT_TO` environment
   variable). A scene's clicks and hovers are pointer events injected at the positions AccessKit queries find on an
   egui_kittest twin of the same size and scale, which draws the app over the whole window as eframe does
   (`whole_window`, BC-2973): egui_kittest draws an app 8 points in from each edge, and a twin drawn there wrapped the
   View row of Measurements before another option than the window, so that the README scene chose "Do my games run
   smoothly?" instead of "Is memory running out?" (item 296). Test: the gallery example's
   `the_readme_measurements_scene_chooses_its_view_in_the_window`, which draws the scene as eframe does and injects
   the click found on the twin. A hover whose node lies below the fold of the window (`Action::HoverInView`, item
   340) is preceded by wheel scrolls over the page, found and injected the same way, until the node is in view; a
   hover off the window shows no tooltip. After a scene's actions the example releases the keyboard focus a click
   gave a widget, and waits 6 frames, before its first capture (item 347, `release_focus`; the twin does the same): a
   click on Bottlenecks' lanes focuses them, and whether a later frame took the focus away depended on timing, so
   that their focus outline showed in two of six renders of `timeline-full`, the README's Bottlenecks image. Test:
   `the_capture_shows_no_focus_outline_after_a_click`.
5. Review the images by eye. The README embeds the dark versions right after its intro paragraph (dark theme, English).
   Keep each file under 400 KB: when one is larger, recompress it losslessly (RGB instead of the screenshot's opaque
   RGBA, zlib level 9, for example Pillow's `optimize=True`) and check that the pixels are unchanged.
6. Refresh after every change with a visual impact; commit screenshot updates separately from code changes.

Local feedback with live data is allowed only into the gitignored `target\screens\`, so real process names stay
local.

## 8. eframe pinned features and why

```toml
eframe = { version = "=0.37.0", default-features = false, features = ["accesskit", "clipboard", "default_fonts", "glow"] }
egui = { version = "=0.37.0", default-features = false, features = ["default_fonts", "monochrome_emoji_fonts"] }
egui_plot = { version = "=0.38.0", default-features = false }
# dev-only
egui_kittest = { version = "=0.37.0", default-features = false }
```

| Feature | State | Reason |
|---|---|---|
| `accesskit` | on | screen-reader support through UI Automation; kittest queries widgets through AccessKit |
| `clipboard` | on | "Copy the report" (Components, "Hardware support") and the other copy buttons put text on the Windows clipboard, and text fields copy and paste; a separate feature since eframe 0.37 (item 352), forced on before |
| `default_fonts` | on | rendering does not depend on the Windows build's fonts; needs the crate-scoped licence exceptions OFL-1.1 and Ubuntu-font-1.0 for `epaint_default_fonts` (texts in THIRD-PARTY-NOTICES and About). Loading Segoe UI at runtime was rejected because rendering would vary with the Windows build. PG-09: the bundled fonts have no Chinese, Japanese or Korean glyphs, so on a display language of those (`perfy_win::locale::ui_language`) the window appends one Windows font last to the proportional and monospace families (`ui::fonts`): `msyh.ttc` (else `simsun.ttc`), `msjh.ttc` (else `mingliub.ttc`), `YuGothM.ttc` (else `msgothic.ttc`), `malgun.ttf`, read by full path under the Windows folder (`GetSystemWindowsDirectoryW`), at most 64 MiB, and installed only when egui parses it; otherwise, and for every other language, the bundled fonts alone. The kittest harness keeps the bundled fonts |
| `monochrome_emoji_fonts` (egui) | on | egui 0.37 moved Noto Emoji and the emoji icon font out of `default_fonts` (item 352); on, the symbols and emoji Inter lacks are drawn as before, from the same `epaint_default_fonts` crate (no other crate). A character no font has is drawn as a box (`MissingGlyphPolicy::Tofu`, set by the window) |
| `glow` | on | OpenGL backend; keeps wgpu and its dx12/vulkan/gles/metal stack out of the tree |
| `wgpu` | off | larger tree; GPU-driver-dependent images; not taken as a fallback for a PC without OpenGL 2 either (DEC-262, §1.3) |
| `x11`, `wayland` | off | not Windows |
| `links` | off | pulls `webbrowser`, which launches programs; links go through the allow-list (§9) |
| `persistence` | off | not needed; the theme preference is stored by Perfy (§4) |
| `web_screen_reader` | off | web only |
| `system_fonts` | off | eframe 0.37: finds system fonts at runtime (`egui_system_font_provider`, `fontique`); rendering would vary with the installed fonts, and PG-09 loads its one CJK font itself |
| `inspection` | off | eframe 0.37: a debugging plugin; nothing to inspect in a shipped window |
| `__screenshot` | never | environment-driven file writes; screenshots use `Context::request_screenshot` (`ViewportCommand::Screenshot` with a callback since egui 0.37) |

Consequences, recorded in [../security/dependencies.md](../security/dependencies.md) §10.5:

- The `clipboard` feature pulls `arboard`, `clipboard-win` and `error-code` (BSL-1.0, crate-scoped exception), and
  eframe a non-optional image/png stack; epaint pulls `vello_cpu`, `peniko`, `kurbo`, `skrifa`, `read-fonts`,
  `harfrust` and, since 0.37, `unicode-properties`. 107 packages on normal edges build for `x86_64-pc-windows-msvc`,
  with 5
  proc-macros, two `windows-sys` versions and one `windows_x86_64_msvc` crate with prebuilt import libraries (three
  and two until item 349, when `arboard` 3.7.0 moved to `windows-sys` 0.61).
- Certification: own publisher trust in the egui release account (rerunio, UI and dev only, end date ≤ 12 months) or
  exemptions with a written rationale, allowed only for crates that link solely into `perfy.exe` and run no code at
  build time; every build script and proc-macro needs a safe-to-deploy audit. The graph test fails if a UI-only crate
  reaches the collector, broker or agent.
- Exact `=` pins: any version change goes through the 14-day cooldown, cargo-vet and the cargo-deny allow-list.
- Backlog B8: an own Win32 + WGL egui backend (about 73 crates instead of 117, no winit, glutin, arboard, image,
  BSL-1.0 crates or prebuilt import libraries; about 1-1.5k lines of unsafe code).

## 9. URL allow-list

- The UI opens a URL only from a compiled-in table of https URLs (exact scheme, host and path). The table is reviewed
  with the code; it has one entry (below).
- Strings from data or from the pipe (process names, inventory and EDID strings, annotations, advice text) are never
  passed to `ShellExecute` and never rendered as links: they are plain text. The sources of advice and evidence are
  plain text too.
- The `links` feature is off. Item 439 is the first use: the table has one entry, the address of the "Hardware support"
  issue form (`perfy_win::helper::HARDWARE_SUPPORT_FORM`), and the one call is `perfy_win::helper::open_url`, which
  refuses any other text and calls `ShellExecuteExW` with the verb `open` (§3.8.1).

## 10. Verification and open items

Verification: M5 kittest behaviour tests and UI ↔ console-host tests through AccessKit (V3); screenshots reviewed by
eye and refreshed after every change with a visual impact (§7).

Open items and resolved inconsistencies:

1. The UI research recommended a local web dashboard (axum, uPlot, Playwright); a native egui UI was chosen. Its
   tests use AccessKit through `egui_kittest` instead of Playwright.
2. VR-06 planned wgpu WARP snapshots and `with_accessibility_check`; DEP-5 and the plan removed GPU pixel snapshots.
   Which kittest builder options remain without the `snapshot` feature is confirmed in M5.
3. The execution review (A7) kept UI preferences in eframe storage; eframe `persistence` is off, so Perfy stores them
   itself (§4).
4. PA-1 and PA-12 put the app→workload map and WAN speed in Settings as editable; ADV-03 forbids configuration changes
   over the pipe. Settings does not show them (§3.9).
5. The Components page had no milestone in the plan (M5 lists Now, Measurements, Sensors & coverage, Settings and the Compare
   skeleton), but VR-06 includes it in the README screenshots. Built 2026-10-13 (D15, §3.6).
6. Restart Manager shutdown handling through winit is unverified (§1); `perfy.exe` has no handling of its own.
7. The Windows user number format is not read (it would need `GetLocaleInfoEx`): the number style is a user
   setting. Time zones come from Windows itself (`perfy_win::tz`, PG-04, §11).
8. M5: the Components page has no data source beyond the catalogue yet; it is shown disabled. Resolved 2026-10-13: its
   data is the inventory and the live series (§3.6).

## 11. M5 implementation notes

Code: `crates/perfy/src/ui/` (library `perfy`, used by `perfy.exe`, the tests and `examples/gallery`).

- **DataSource** (`source`): the trait mirrors the wire requests, plus `top_processes`. `PipeSource` wraps
  `perfy_ipc::client::Client` (endpoint `Perfy.Ui.v1` with `ServerCheck::collector_service()`, or in debug builds
  only a console host with the current-user check, from `perfy ui --pipe <name>` or the developer field of About's
  Connection card).
  `TraceSource` answers from a trace in memory: catalogue, pushes up to "now" (with `with_live_span` only the frames
  that hold each series' last 15 minutes, which the window keeps, item 510), M4 envelopes with the store's
  column formula, gaps beyond two periods, injected statuses, inventory and gap causes. A `Session` connects,
  sends Catalog, Status, Diagnostics, Inventory and the process request, subscribes to all series, refreshes every
  5 s and reconnects with backoff 1 s to 30 s; `ThreadFeed` runs it on a worker thread (the window), `InlineFeed`
  on the UI thread (tests, screenshots). A panic in a round of the worker (a bug in the source's decoding or in the
  handling of a command) is caught there (`guard::catch`, its message redacted as a page's, without its place): the
  command being served is answered with the error, and the connection is reported lost ("The window's connection
  stopped on an internal error") and opened again on the
  backoff, as after a lost pipe (item 289, BC-522; before, the worker ended without a word and every page waited for
  its answers; test `session::tests::a_panic_in_the_source_is_reported_as_a_lost_connection_and_the_session_starts_again`).
  Panics in a row wait longer each time, 1 s doubling to 30 s, whether or not the connection opened in between, and
  a connection that stays open for 30 s without one ends the run (`Session::panics`, BC-91: an open reset the
  backoff, so a panic that came back on the same data, a push decoded after each subscription or a query asked again
  each round, reconnected every second, each time asking Catalog, Status, Diagnostics, Inventory and the subscription
  again; tests `session::tests::a_source_that_panics_at_each_connection_is_opened_again_less_and_less_often`,
  `panics_in_a_row_wait_longer_until_a_connection_stays_open`).
- **Errors** shown as a banner and in the top line, in the user's word "service" (DEC-119; "collector" stays in
  developer-facing details only): service not running, connection refused (owner or PID check
  failed, nothing sent), access denied (not a reader, or the name held by another account: SG3A-F01), protocol mismatch,
  closed, and an internal error of the window's own connection code (item 289). A timeout keeps the connection: the page
  stays, not dimmed, with its values and a busy notice, and the request is asked again up to 3 times; after 120 s of
  timeouts the connection is lost. A server error is read on the page that asked. After a protocol mismatch or a refused
  access the window tries again every 60 s, after other losses with the backoff.
- **Service down** (DEC-119, replaces the thin-barred banner of UIR-18 and the demoted last values of UIR-07): while
  the window is disconnected (any cause of `SourceError::cause`):
  - the banner spans the content width on a filled deep red (`widgets::alert_fill`) with white text, at least
    4.5:1 in both themes (unit test): a heading that names the state ("The Perfy service is not running" when
    nothing serves the pipe; "The Perfy service stopped" when the pipe broke; "Perfy cannot reach its service", "Perfy
    is not allowed to read its
    service", "This window and the Perfy service do not match" or "Perfy refused a program posing as its service"
    otherwise), the cause and what to do without repeating the heading, the countdown, "Reconnect now" (red on
    white) and the raw text under a collapsed "Details";
  - the top bar shows a red "Service stopped" badge beside the title ("Service unreachable" for the other causes)
    on every page;
  - the window title reads "Perfy - service not running" ("Perfy - service unreachable", "- version mismatch",
    "- access denied" for the other causes; ASCII only), back to "Perfy" once connected; the title is sent only
    when it changes;
  - every page except Settings and About is drawn at 45 % opacity, still scrollable;
  - from the moment the connection is lost, the model answers no live value (`Model::live_values_shown`): Now's
    tiles, card rows, limiter and session lines, top processes, the live tables of Components and the top bar's limiter
    read "–", and "As of" reads "No live values; last sample at ..."; the 15-minute rings (sparklines, minimum and
    maximum cells) stay as dated history;
  - Measurements, Bottlenecks and Sessions & events keep their last answers (dated ranges), dimmed, with a note under
    the range line (Measurements: under its status line; Compare has its own, "From before the disconnection"): "From
    before the disconnection. The Perfy service is not running."
  - a page with nothing to show says so in one line, in one wording on every page (LE-28, `app::not_connected_text`):
    "Not connected: <page> needs the service" (Now, Measurements, Bottlenecks, Sessions & events, Components,
    Advice), "Connecting to the service" while connecting; Now showed its title only, and the others read "Waiting
    for the connection to the service" or "Loading the advice from the service". The Hardware support summary reads
    "Not checked now: CPU, GPU, ..." when no component could be checked, not "0 of 8 components supported";
  - a request made while the service is away waits in the session's queue and goes on the next connection, and its
    answer belongs to that connection: Advice, Compare, and Bottlenecks for the Explain and the stored record of the
    second it explains, keep the connection an answer came over when they take it (item 527, BC-3431: before, such
    advice was cleared with "The advice from before the reconnection was cleared; it is loaded again" and asked a
    second time, and such a comparison read "From before the disconnection"). Tests: `ui_advice`
    `advice_asked_while_the_service_is_away_is_shown_once_connected_in_both_themes`, `ui_compare`
    `a_comparison_asked_while_the_service_is_away_has_no_disconnection_note_in_both_themes`, `ui_timeline`
    `a_second_explained_while_the_service_is_away_is_asked_once_in_both_themes`,
    `a_second_past_the_retention_clicked_while_the_service_is_away_is_read_once_in_both_themes`.
- **FormatProfile**: no `perfy-win` API reads the Windows user locale (`GetLocaleInfoEx`). The decimal style is a
  per-user setting (decimal point with U+202F grouping, or decimal comma with space grouping), dates are ISO 8601
  and times 24-hour. The zone (PG-04, `ui::tz::TimeZone::system`) is the zone Windows uses, named by its registry
  key, with Windows' own conversion of each instant (`perfy_win::tz::offset_min`: any Windows zone, its dynamic
  daylight-saving rules of each year, "Adjust for daylight saving time automatically" as on Windows' clock,
  BC-2661); daylight time is an offset other than the standard offset of the year the window started. When
  Windows' zone cannot be read, or for an instant Windows does not convert (before 1601, after 30827), the zone is
  the HKLM `TimeZoneKeyName` mapped through a compiled-in table of European Windows zones (EU daylight rule); an
  unknown zone then falls back to UTC and Settings says so. Tests and the gallery name their zone from the table.
- **Accessibility**: every displayed value is a node with role Unknown whose label names it
  (`<entity>: <metric>`, for example `Memory: Used`) and whose value is the formatted text; Measurements adds one node
  per series, "Measurements <caption>", with "last <value>, min <value>, max <value>" or "no data in this range"; gaps
  and their causes are read per chart and for the whole page ("Gaps in range: ...", "No gaps in range"). Tests query
  `get_by_role_and_label`.
- **kittest harness** (`crates/perfy/tests/common`): `with_size(1280 x 900)`, `with_pixels_per_point(1.0)`,
  `with_os(Windows)`, `with_step_dt(1/60)`, `with_max_steps(16)` work without the `snapshot` feature; the theme
  comes from the app's preferences; the OS theme is injected through `RawInput::system_theme`; the glyph check
  uses `Fonts::has_glyphs` on the proportional family.
- **Screenshots** (§7): the eight scenes of `README_SCENES`, dark, UTC; PNG
  through `eframe::icon_data::IconDataExt::to_png_bytes` (the `image` crate of the UI tree, no new dependency).
  Renders are byte-identical between runs on this machine.
- **Application icon** (M5.9, `assets/icon/README.md`): `perfy.exe` and `perfy-agent.exe` link `assets/icon/perfy.res`
  (RT_GROUP_ICON 1, used by Explorer and the Start-menu shortcut) through their build scripts; the window icon
  is the 64 px raster as raw RGBA (`perfy-64.rgba`, no image decoding at run time), which eframe scales to the
  display's big and small icon sizes, so the title bar shows the full artwork scaled down rather than the small
  artwork. `cargo xtask manifests` and `hardening` require the icon group in both executables and no icon
  resource in the collector, broker and probes.
- **Vendor-source fixture** (M5.10, `ui::fixture`): synthetic series of every source added after M5 (rmsdk,
  pawnio, adlx, adl, the AIO cooler's, agent, presentmon and the classifier's state), built with `ScenarioBuilder` from the
  metric catalogue, never from a recording; `overlay` adds them over the span of a recorded trace (new groups and
  series ids) and `with_foreground` adds a placeholder `game.exe` foreground row. The UI tests use the committed
  E2E trace with this overlay, so that its span starts with the game's loading (5 s at 0 fps, then warm-up ramps
  over 40 s). The screenshot example overlays its hour with `overlay_running`, whose scenario starts a minute
  before the hour, so that the README and review images show a game running through it (item 296: the 1-hour Frame
  rate chart read a minimum of 0 fps at its left edge).
- **Now with the vendor sources** (M5.11, `pages::now`): cards CPU (Tctl from rmsdk and pawnio, CCD
  temperatures, PPT, TDC and EDC as value / limit and % of the limit, HTC limit, voltages), Memory (DIMM
  temperatures), GPU (ADLX edge, hotspot and memory temperatures, board power, clocks, fan, VRAM in MiB or GiB, ADL
  memory controller load; each GPU a framed block titled by the inventory's `gpu.N.name` and `gpu.N.kind`, discrete
  first, with its own column headings and the PCI id in the heading's hover text; each drive of Storage likewise,
  titled by its model and medium, BC-301), Board and fans (Super I/O inputs named after the MSI layout; the note says
  "Input names follow the layout of MSI's
  800-series boards, checked against HWiNFO on one of them" on such a board (`support::checked_board_family`,
  sensors.md §10.1) and marks the names unverified on any other board, BC-287; an
  unnamed input that read only 0 over the 15-minute ring is unconnected and not shown, BC-286), Cooler (AIO cooler
  coolant, pump and fan) and Frame timing (fps, frame times, vsync, present mode, and the classifier's
  state such as "CAPPED (vsync)"); the session line shows the foreground image name (from the process rows,
  `Processes`), Game Mode and Interactive. Each row shows its unit, its freshness (the latest sample
  without a value, or no sample for more than 2.5 periods; a series' period is the median of its latest 9 intervals
  between two samples, so that a 2 s Super I/O series written once per reading, one reading of which came a tick
  late, stays a 2 s series, `Live::note_gap`, BC-3048; a value flagged ESTIMATED, which only the CPU provider's
  means and maxima over part of their logical processors are, is weak with "estimated: from the logical processors
  that had a reading" in its hover text, and a value of another source flagged so with "estimated: from part of its
  inputs") and its source's status (accessible as
  `<caption> status`); a value undefined without activity (a disk latency without operations, the frame values
  without frames) reads as a dash with the reason in its hover text and no warning (BC-302). A card whose source
  delivers no fresh value names the reason (`hardware sensors service not running`, `PawnIO not configured`,
  `Needs the Perfy agent`, `no capture running`, `Frame timing is not installed`, `Hardware sensors service not
  installed`
  for `pawnio` or `rmsdk` without a status entry, on a console host that it does not read them, `not reported by this
  service` for another source without one). Two sources of one metric on one entity add the source's name to the label
  (`Tctl, Ryzen Master SDK`).
- **Vendor sources on About and Components** (M5.12, `pages::sensors`, `ui::local`): About's Agent card; when
  `Status` reports `NoAgentInSession`, a "Start Perfy agent" button starts `C:\Program Files\Perfy\perfy-agent.exe
  --supervise --replace` (the installer's Run value, checked by a test against `installer/perfy.wxs`, with
  `--replace`, AGENT-UPGRADE, item 207: an agent that runs while the service lists none, for example one a
  double-clicked upgrade left running, is asked to close and replaced) as the user, from the
  install folder, inheriting no handle of the window (`perfy_win::helper::start_program`, BC-2610; Explorer for the
  saved report starts the same way, from the Windows folder, never from the window's working folder, BC-2710); it is
  offered only when that file exists and the window is not elevated (the agent refuses an elevated start anyway), and it
  is refused on a console host, since the started agent serves the installed service.
  The refusal (`AgentOffer::refusal`, a clause after a colon, so in lower case) says to open Perfy from a standard
  window; on the built-in Administrator account (a user SID `S-1-5-21-...-500`) without a split token, where every
  program runs elevated and there is no standard window, it says to sign in with a standard account (T4-UI,
  `local::agent_offer_for`).
  The window also starts it once by itself (AGENT-AUTOSTART, DEC-180, `App::autostart_agent`): when it is opened on
  the installed service and the first status reports `NoAgentInSession`, while the agent starts at sign-in
  (`local::starts_at_sign_in`: the HKLM Run value is there and Windows' Startup apps does not turn it off); the
  note then starts with "Perfy started the agent by itself." (or "Perfy tried to start the agent by itself.").
  The collector counts only the agent of the active console session (the session shown on the computer's own
  screen), so a window in another session (Remote Desktop, a switched-out user, no console session) has no Start
  button and starts nothing by itself or after recording is turned on, and its sentences say so (item 565,
  `ui::agent_session::AgentSession`: the Agent card, the banner of Now, About's Sources rows, Components, the
  Hardware support lines): "No Perfy agent is running in the session shown on the computer's own screen, and an
  agent started from this session is not counted. To have it read, sign in at the computer's own screen: the agent
  will start with the sign-in. If someone is already signed in there, or the agent is turned off in Windows' Startup
  apps, open Perfy in that session and click Start Perfy agent on About." (Explain's words since item 546, with what
  the window adds; the installer's HKLM Run value starts the agent at each sign-in). The banner of Now gives the
  sign-in step too, and the "Agent start" line of the Agent card both steps; a missing `perfy-agent.exe` keeps its
  Repair advice there first, as no session can start it.
  `perfy report` and `perfy report --hardware` word it the same way for the session the command runs in (item 576):
  each reads the session pair once (`ui::local::agent_session_now`) and hands the choice to its renderer
  (`ReportInput::agent_session`, `HardwareInput::agent_session`; tests inject it, so that no golden reads the PC's
  sessions). In the console session the Sources line "No Perfy agent in this session: ..." (`pages::now::NO_AGENT`),
  the support lines and the Sources table's "unavailable: the Perfy agent is not running in this session (code 6)"
  stay as they are; in another session the line is the banner of Now (`AgentSession::no_agent_banner`), the support
  lines Explain's sentence above, and the table cells "unavailable: no Perfy agent is running in the session shown on
  the computer's own screen (code 6)" (`AgentSession::status_text`). The window's "Copy the report" and "Save the
  report" use the window's own session. A failed query of the command's session keeps the console words. A part of
  the agent's merged GPU status whose reason is `NoAgentInSession` is worded the same way (item 579,
  `source_names::gpu_reason_line` and `own_words` take the session): About's Sources rows and Components say Explain's
  sentence, and the reports' status cells the phrase of `AgentSession::no_agent_short`. Since item 648 the agent's
  merged detail cannot carry that reason: only the collector derives `NoAgentInSession` (ipc.md section 8,
  BC-3896), so `source_names::vendor_parts` reads such a part as `Transient`, a failed read, in both sessions.
  The session pair (`perfy_win::session::current_session`, `active_console_session`, `Local::agent_session`) is
  read at start, at each connection, at each status reply (every 5 to 6 s while connected) and in `App::start_agent`
  just before each start of the agent (buttons, start after recording is on), never per frame: a Remote Desktop
  connection that takes the console session over keeps the window and its pipe, and the window sees the switch at
  the next status (both ways). A click on Start made before that status starts nothing and says why in "Agent start
  result". The automatic start waits for the first status the window gets in the console session, so a window
  opened in another session, or a session switch that leaves no console session for a moment, does not cancel it
  for good. A failed query of the window's own session keeps the console words and the button. The check in a real
  Remote Desktop session has not been made.
  The window keeps the started process's handle: if it ends before the service lists it, the note says how instead
  of "not listed" after 30 s (`app::agent_exit_note`, item 207): a refusal at the start check, or the exit code.
  ALREADY_RUNNING (review L3: the other agent is younger than 30 s and starting, or did not close) keeps the start
  pending with "Another Perfy agent is starting in this session; Perfy waits for the service to list it"
  (`app::AGENT_STARTING`); listed, the note goes; not listed after 30 s, the note says the agent could not start, with
  what to do (end `perfy-agent.exe` in Task Manager, Details, or sign out and in).
  Under
  What Perfy reads on Components, "Vendor runtimes and drivers" shows the trust state of the
  System32 AMD runtimes (audited build, newer unaudited build within the signer window, missing or refused;
  DEC-101), assessed as `doctor` does without loading them, the version of System32 `nvml.dll` (HR-5: opened
  under the agent loader's link rule and folder-rights check and its version resource read, without loading it and
  without a trust verdict, which stays the agent's; "not installed" without an NVIDIA driver, a refusal in the error
  colour; also a line of the hardware report), and whether the PawnIO device opens for this
  account (TM-59, DEC-105 item 2: a refused open is the expected result; a window run as administrator does not
  open the device, which always admits it, and its line reads "not checked", BC-2401); both are read when a page
  first needs them and on "Check again". The "Feeds" cell of About's Sources table says what a source feeds, its
  metrics in the hover text. Tests and screenshots inject `FixedLocal`, so
  no test starts a program, reads System32 or opens a device; `hw_the_local_facts_of_this_machine` checks the real
  facts.
- **Measurements with the vendor sources** (M5.13, `pages::history`): the default charts
  (`history::defaults::DEFAULT_CHARTS`) include the CPU temperatures (Tctl, CCD, package), the GPU temperatures and
  the frame rate when those series exist (one unit per chart, checked against the catalogue); the picker lists every
  series by section with its display unit (`PPT (W)`,
  `Frame rate (fps)`, `VRAM used (MiB, GiB)`) and is named after its label for screen readers; temperature,
  voltage and clock charts scale to their data instead of starting at zero; whole axis marks have no decimals.
- **Wire v1 gaps** for the UI (the wire format was frozen in M5; later versions added the messages):

  | Need | Page | Message |
  |---|---|---|
  | Process rows of the latest tick | Now | `Processes` (wire v3) |
  | Gap causes (recorded by the store) | Measurements | none: store change |
  | Read-only effective configuration (readers, vendor sources, app-to-workload map, WAN speed) | Settings (§3.9) | `ConfigView`, not built |
  | Limiter of the current workload | status line, Now | the `label.*` series and `Timeline` |
  | Bottlenecks lanes, episodes, events, explain | Bottlenecks + Explain | `Timeline`, `Explain` |
  | Sessions and their summaries | Sessions & events | `Sessions` (done: wire v4, SESSIONS-PAGE) |
  | Advice items and evidence | Advice | `Advice` |
  | Statistics of two windows | Compare | `Compare` |
  | Starting `perfy-agent.exe` when `NoAgentInSession` | About | none: client side (done in M5.12) |

## 12. M7b implementation notes

- Advice page (`pages::advice`, M7b.6; its layout since 252 ADVICE-PAGE in §3.7): asks the collector for `Advice` when
  first opened, when opened with a result older than 10 min, and on "Refresh". Every string from the collector is
  escaped (`sanitize::text`); accessible names are "<title>: <part>" and AutomationIds "<item id> <part>" (§3.7).
  ADVICE-BG: the service computes the advice in the background, so the header shows the result's age
  ("computed 3 min ago, at 14:00:00"); before its first result the page says "Advice is being prepared" (the
  `ADVICE_PREPARING` refusal, `ErrorKind::Preparing`, not a busy service) and asks again every 3 s; a real
  time-out keeps the busy handling (BUSY-1). While the service relabels the stored seconds after a classifier
  upgrade (DEC-153), a line under it reads "Perfy is updating older data to the current rules: 70 % done; advice may
  change when it ends" (LD-05, node `Advice relabel`), from the labels line of the inputs (`glossary::relabel_progress`,
  BC-1091: the wire has no field; the line starts with `perfy_wire::advice::relabel_share_line`, which the
  collector writes and the window reads back with `relabel_share_in_line`, item 577, BC-3526); it is gone with the next result once
  the relabel ended.
  ADVICE-BADGE (side-bar count, §3): the shell asks for the advice on every page, not only on Advice: when none is
  known, while the service is preparing (every 3 s), when the known answer came over an earlier connection (it is
  kept for Compare's anchors until the new one arrives), and every `BACKGROUND_PERIOD_US` (2 min) after the last
  request. The service evaluates the advice when a client asks for it and its inputs changed (DEC-215: a
  configuration change within seconds, ended sessions and episodes within about 10 minutes, otherwise 60 minutes
  after the last evaluation; nothing while no client asks), so a new result reaches the count within 2 minutes;
  the first request after a pause that finds the result out of date is told "Advice is being prepared" (`PREPARING`,
  with `PREPARING_NOTE` under it) until the evaluation it started ends. An answer is marked old only after 75 min (`OLD_AFTER_US`: the service's hour and the window's request). No
  wire change: it is the same `Advice` request, answered from the service's cache.
  Evidence links (SESSIONS-PAGE): each telemetry item has "Show sessions" next to "Show in Measurements", which opens
  Sessions & events on the reply's telemetry window with the item's workload (all workloads for a cross-workload
  item); the exact range of one item is not on the wire. Day-0 cards have none.
- Compare page (`pages::compare`, M7b.6): window A is the earlier ("before") and B the latest ("after"), now up
  to 30 days long; the units are the sessions of a workload (or all) or the `perfy run` runs of a label (a valid
  label replaces the workload filter; an invalid one disables "Compare the windows" and says why). The row of the
  workloads is captioned "Sessions:" and, before a request, the page says "Choose the windows and the sessions, then
  press Compare the windows; the statistics will show here." (in the runs of a label, whose Sessions row is disabled:
  "Choose the label and the windows, then ..."); the intro names runs "made with the perfy run command"
  (item 623, R-B-18: "Units:" is Settings' word for measurement units). The answer
  shows per metric A and B with their 95 % intervals and n (counted "4 sessions", or "4 runs" for a request with a
  label, in the Result for line and the column heads, and the length row "Session length" or "Run length"), B − A
  with its interval, the not-comparable reasons and the checks not made, and the limiter shares. No frame-time
  distribution is computed.
- Tests of the count (`tests/ui_advice_badge.rs`, dark and light): shown on every page, singular and plural names,
  equal to the page's "n to act on" on the fixtures (an early signal counted by neither) and on seeded random results, warning colour on an Alert, hidden at 0 and before a result, follows each new result (a 2-minute clock step), gone
  at a reconnection until the new answer, absurd and empty results, and the label's fit at 1024 x 768.
- Tests (`tests/ui_advice.rs`, dark and light; the page's since 252 in §3.7): rows, groups, early signals without purchase,
  escaping of a bidirectional override in evidence, the page without advice, Compare intervals and reasons, an
  invalid label; `tests/ui_console_host.rs` asks a replaying console host for the advice over the pipe.
- Screenshots of the Advice and Compare pages are among the README scenes (§7).
