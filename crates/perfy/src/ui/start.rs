//! What `perfy.exe` shows when its window cannot start or stops on a failure (item 266, S-F13 of the 0.2.4
//! performance and stability audit; ui.md section 1.3).
//!
//! The Start menu starts `perfy.exe` without a console (DEC-98), so the line it writes on standard error is read by
//! nobody. When eframe returns an error or a panic unwinds out of it, the process writes that line and then shows a
//! Windows message box ([`report`], [`show`]) that says that the window could not start or stopped, what the user
//! can do, whether Perfy's service keeps recording, and the error as a technical detail. [`run_window`] runs eframe
//! and records how far the window got ([`Stage`]); [`outcome`] makes the line and the box from the stage, the part
//! that failed ([`Part`]), where a panic happened ([`Origin`], from the source file that the panic hook of
//! [`record_panics`] recorded) and the state of the PC ([`Situation`]: the service, a Remote Desktop session, a
//! virtual machine). The tests run them with stand-ins for eframe's run, for the queries and for the box.
//!
//! The refusal of the OpenGL library override ([`override_refusal`]) comes before eframe: it gets a box only when the
//! process has no standard error ([`has_std_error`]), as a Start-menu start has none.
//!
//! The window has one renderer, eframe's glow (OpenGL) backend: the `wgpu` feature is off (ui.md section 8, DEC-262),
//! so no second renderer is tried. The box of graphics that did not start therefore has to get the user to a working
//! OpenGL ([`graphics_start`]) and, until then, to a report without the window ([`REPORT_COMMAND`]).

use crate::ui::GL_LIBRARY_OVERRIDE;
use crate::ui::source_names::TECHNICAL_DETAIL;
use perfy_model::sanitize::{self, Redaction};
use perfy_win::smbios::Table;
use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;

/// The name of the Start-menu shortcut (`installer/perfy.wxs`), which the texts tell the user to open.
pub const SHORTCUT: &str = "Perfy";

/// The caption of the box.
pub const CAPTION: &str = "Perfy";

/// The most bytes of the technical detail in the box.
pub const MAX_DETAIL: usize = 300;

/// The words of eframe 0.37's panic when the pixel-format search finds no format ("failed to find a matching
/// configuration for creating glutin config", `config_iterator.next().expect(..)` in its glow integration): the
/// one panic of the renderer's start that names the graphics.
pub const PIXEL_FORMAT_PANIC: &str = "failed to find a matching configuration";

/// egui_glow's error when the OpenGL it gets is older than 2.0 (egui_glow 0.37 `Painter::new`): what Windows' own
/// OpenGL 1.1 gives, in a Remote Desktop session without the graphics card. Only this error proves that cause.
pub const OPENGL_VERSION_ERROR: &str = "egui_glow requires opengl 2.0+";

/// Perfy's issue page, where the box of a window stopped by a panic in Perfy's code asks the user to report it.
pub const ISSUE_PAGE: &str = "https://github.com/fschwebel/Perfy/issues";

/// The line that the box of graphics that did not start gives for a report without the window, while the service runs:
/// for PowerShell (a quoted program path needs `&` there), as `perfy.exe` is not on PATH. `$HOME` is the user's
/// profile folder, which always exists (Documents can have moved to OneDrive); `--out` takes only an absolute path to
/// a new file, and a `.txt` file opens in Notepad.
pub const REPORT_COMMAND: &str =
    r#"& "C:\Program Files\Perfy\perfy.exe" report --out "$HOME\Perfy-report.txt""#;

/// The file that [`REPORT_COMMAND`] writes in the user's profile folder.
pub const REPORT_FILE: &str = "Perfy-report.txt";

/// Where Windows 11's Settings app lists the drivers that Windows Update does not install by itself, under its Windows
/// Update page, by the names the pages show.
const DRIVER_UPDATES: &str = "Advanced options, Optional updates, Driver updates";

/// Microsoft's OpenGL on Direct3D 12, by its name in the Microsoft Store: it serves programs that use OpenGL 3.3 and
/// earlier on a PC without an OpenGL driver, and is not used where a driver has its own OpenGL (ui.md section 1.3).
const COMPATIBILITY_PACK: &str = "\"OpenCL, OpenGL, and Vulkan Compatibility Pack\"";

/// How far the window got before its run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// eframe was creating the window, its OpenGL context and its painter: the renderer.
    Renderer,
    /// The renderer had started and eframe was creating the application (which starts the data thread).
    Application,
    /// The application existed: the window was running.
    Running,
}

/// The part of the window that failed, from eframe's error ([`reason`]) or a panic ([`panic_part`]). With the stage,
/// it decides whether the box puts the failure down to the graphics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// OpenGL: glutin's display, pixel-format search, context or surface, or egui_glow's painter.
    Graphics,
    /// The window or its event loop (winit), the window that glutin-winit creates before OpenGL included.
    Window,
    /// Perfy's application creator (it starts the data thread).
    Application,
    /// A panic that names no part.
    Unknown,
}

/// The variants of eframe's error in `perfy.exe`'s eframe (glow, no wgpu); `NoGlutinConfigs` is split by its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    AppCreation,
    Winit,
    WinitEventLoop,
    Glutin,
    /// `NoGlutinConfigs` whose source is winit's error: glutin-winit's `DisplayBuilder::build` creates the window
    /// first on WGL (glutin-winit 0.5.0), and eframe reports every error of that call as `NoGlutinConfigs`.
    NoGlutinConfigsWindow,
    /// `NoGlutinConfigs` with any other source: the OpenGL display or the pixel-format search.
    NoGlutinConfigs,
    OpenGl,
}

/// Where a panic happened: the crate of the source file of its location ([`origin`]). It decides the advice of a box
/// for a window that stopped while it ran ([`Again`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Perfy's own crates (`crates\perfy`, `crates\perfy-*`).
    Perfy,
    /// The window's OpenGL code ([`GRAPHICS_CRATES`]).
    Graphics,
    /// The window and its events ([`WINDOW_CRATES`]).
    Window,
    /// Another crate (egui, egui_plot, the standard library), or no location recorded.
    Other,
}

/// The crates of [`Origin::Graphics`], by the name of their source folder in Cargo's registry (`<name>-<version>`):
/// eframe and its OpenGL integration (egui_glow, glow, glutin, glutin-winit, glutin_wgl_sys).
pub const GRAPHICS_CRATES: [&str; 6] = [
    "eframe",
    "egui_glow",
    "glow",
    "glutin",
    "glutin-winit",
    "glutin_wgl_sys",
];

/// The crates of [`Origin::Window`]: the window and its events.
pub const WINDOW_CRATES: [&str; 2] = ["winit", "egui-winit"];

/// What failed, in short words: the part, where a panic happened (none for an error), and the error's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub part: Part,
    pub origin: Option<Origin>,
    pub text: String,
}

/// How eframe's run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The window was closed.
    Closed,
    /// eframe returned an error ([`reason`]).
    Error(Failure),
    /// A panic unwound out of eframe: its message, the crate where it happened and the place in the source
    /// ([`PanicSite::shown`]: the file from its crate's folder and the line; none without the hook).
    Panic {
        message: String,
        origin: Origin,
        at: Option<String>,
    },
}

/// What the box of a window that stopped while it ran advises if it stops again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Again {
    /// Install the latest graphics driver: the graphics failed (a failed buffer swap, a panic in the window's OpenGL
    /// code).
    Driver,
    /// Report the problem: a panic in Perfy's own code or in another crate than the window's, which no driver fixes.
    Report,
    /// Nothing more than opening the window again: the window or its events failed (winit).
    Nothing,
}

/// The advice of a box for a window that stopped while it ran, if it stops again: from where a panic happened, or
/// for an error, from the part that failed.
pub fn again(part: Part, origin: Option<Origin>) -> Again {
    match (part, origin) {
        (_, Some(Origin::Graphics)) | (Part::Graphics, None) => Again::Driver,
        (_, Some(Origin::Perfy | Origin::Other)) => Again::Report,
        (_, Some(Origin::Window)) | (Part::Window | Part::Application | Part::Unknown, None) => {
            Again::Nothing
        }
    }
}

/// Where a panic located in the source file `file` happened. A dependency's file lies in its registry folder
/// `<name>-<version>` (`%CARGO_HOME%\registry\src\<index>\eframe-0.37.0\src\...`, the profile's `.cargo` folder in a
/// debug build); a file of Perfy's crates lies in `crates\perfy` or `crates\perfy-*` (relative to the workspace, as
/// Cargo compiles its members). No file is [`Origin::Other`].
pub fn origin(file: Option<&str>) -> Origin {
    let Some(file) = file else {
        return Origin::Other;
    };
    let folders: Vec<&str> = file.split(['\\', '/']).collect();
    let in_one_of = |crates: &[&str]| {
        folders
            .iter()
            .any(|folder| crates.iter().any(|name| is_crate_folder(folder, name)))
    };
    let in_perfy = folders.windows(2).any(
        |pair| matches!(pair, ["crates", name] if *name == "perfy" || name.starts_with("perfy-")),
    );
    if in_one_of(&GRAPHICS_CRATES) {
        Origin::Graphics
    } else if in_one_of(&WINDOW_CRATES) {
        Origin::Window
    } else if in_perfy {
        Origin::Perfy
    } else {
        Origin::Other
    }
}

/// Whether `folder` is the registry folder of the crate `name`: `<name>-<version>`, the version starting with a digit
/// (so `glutin-winit-0.5.0` is not `glutin`'s).
fn is_crate_folder(folder: &str, name: &str) -> bool {
    folder
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
}

/// Whether `folder` is a registry crate's folder `<name>-<major>.<minor>.<patch>[...]`, as Cargo names the folders
/// of `registry\src\<index>` (a profile folder such as `ann-2` is not one).
fn is_versioned_folder(folder: &str) -> bool {
    folder.match_indices('-').any(|(at, _)| {
        let Some(version) = folder.get(at..).and_then(|rest| rest.strip_prefix('-')) else {
            return false;
        };
        let mut parts = version.splitn(3, '.');
        let digits = |part: Option<&str>| {
            part.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        };
        at > 0
            && digits(parts.next())
            && digits(parts.next())
            && parts
                .next()
                .is_some_and(|patch| patch.starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// Where the crate's part of a source path's components starts, and how many components name the crate: Perfy's
/// crate `crates\perfy` or `crates\perfy-*` (2), a dependency's registry folder after `registry\src\<index>` or at
/// the start of a path already cut (1), the standard library's `library\core`, `library\alloc` or `library\std`
/// (2). Every root that the build or a release build's remapping writes (a profile folder, `%CARGO_HOME%`,
/// `%RUSTUP_HOME%`, `%PERFY%`) lies before these components, so the part from there holds none.
fn crate_part(folders: &[&str]) -> Option<(usize, usize)> {
    let perfy = folders.windows(2).rposition(
        |pair| matches!(pair, ["crates", name] if *name == "perfy" || name.starts_with("perfy-")),
    );
    let registry = || {
        folders
            .windows(4)
            .rposition(|w| matches!(w, ["registry", "src", _, krate] if is_versioned_folder(krate)))
            .and_then(|at| at.checked_add(3))
    };
    let already_cut = || {
        folders
            .first()
            .is_some_and(|first| is_versioned_folder(first))
            .then_some(0)
    };
    let library = || {
        folders.windows(2).rposition(
            |pair| matches!(pair, ["library", name] if ["core", "alloc", "std"].contains(name)),
        )
    };
    perfy
        .map(|at| (at, 2))
        .or_else(|| registry().or_else(already_cut).map(|at| (at, 1)))
        .or_else(|| library().map(|at| (at, 2)))
}

/// The part of the source path `path` that a report shows: from the crate's folder ([`crate_part`]:
/// `crates\perfy\src\ui\pages\mod.rs`, `egui-0.37.0\src\ui.rs`), so that a file whose name many crates share
/// (`mod.rs`, `lib.rs`) is told apart, and no folder of the build account (a profile, Cargo's registry, a remapped
/// root) is shown; the file name alone for a path without a crate's folder. Longer than `max` bytes, the folders
/// between the crate's and the last ones that fit become an ellipsis (`winit-0.30.13\…\runner.rs`); the file name
/// alone when even that does not fit (the caller bounds it).
fn source_place(path: &str, max: usize) -> String {
    let folders: Vec<&str> = path.split(['\\', '/']).collect();
    let name = folders.last().copied().unwrap_or_default();
    let Some((start, head)) = crate_part(&folders).filter(|&(start, head)| {
        start
            .checked_add(head)
            .is_some_and(|end| end < folders.len())
    }) else {
        return name.to_owned();
    };
    // Each component before the crate's is followed by one separator byte.
    let bytes_of = |components: &[&str]| {
        components.iter().fold(0_usize, |sum, c| {
            sum.saturating_add(c.len()).saturating_add(1)
        })
    };
    let shown = folders
        .get(..start)
        .and_then(|before| path.get(bytes_of(before)..))
        .unwrap_or(name);
    if shown.len() <= max {
        return shown.to_owned();
    }
    let head_end = folders
        .get(start..)
        .and_then(|from| from.get(..head))
        .map_or(0, bytes_of);
    let Some(head_text) = shown.get(..head_end) else {
        return name.to_owned();
    };
    let fixed = head_end.saturating_add(sanitize::ELLIPSIS.len_utf8());
    shown
        .match_indices(['\\', '/'])
        .map(|(at, _)| at)
        .filter(|&at| at >= head_end)
        .filter_map(|at| shown.get(at..))
        .find(|tail| fixed.saturating_add(tail.len()) <= max)
        .map_or_else(
            || name.to_owned(),
            |tail| format!("{head_text}{}{tail}", sanitize::ELLIPSIS),
        )
}

/// The most bytes of the file's part that [`PanicSite::shown`] keeps (with the panic's message cut to
/// [`MAX_PANIC_MESSAGE`], the place and a line number of any size fit in the [`MAX_DETAIL`] bytes of the detail).
pub(crate) const MAX_SITE_FILE: usize = 72;

const _: () = assert!(
    "panic: ".len() + MAX_PANIC_MESSAGE + " (at ".len() + MAX_SITE_FILE + ":4294967295)".len()
        <= MAX_DETAIL
);

/// Where a panic happened in the source, as the hook of [`record_panics`] sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanicSite {
    /// The source file as the build recorded it: relative to the workspace for Perfy's crates, under Cargo's registry
    /// for a dependency's (`%CARGO_HOME%\registry\src\...` after the release build's path remapping, the build
    /// account's profile folder in a debug build).
    pub file: String,
    pub line: u32,
}

impl PanicSite {
    /// The place as the technical detail shows it, `<file>:<line>`: the file from its crate's folder
    /// ([`source_place`]), so that a report tells `mod.rs` files apart and no folder of the build account (a profile
    /// folder, the registry's, a remapped root) reaches the box or a report, escaped and bounded by
    /// [`MAX_SITE_FILE`] bytes.
    pub fn shown(&self) -> String {
        let file = source_place(&self.file, MAX_SITE_FILE);
        format!("{}:{}", sanitize::text(&file, MAX_SITE_FILE), self.line)
    }
}

thread_local! {
    /// The place of the last panic on this thread, recorded by the hook of [`record_panics`]: one at most.
    static PANIC_SITE: Cell<Option<PanicSite>> = const { Cell::new(None) };
}

/// Installs, once per process, a panic hook that records the source file and line of each panic on the thread that
/// panics
/// and then calls the hook it replaced (the default one writes the panic on standard error). The file is read where
/// the panic ends the window's run ([`run_guarded`]): winit catches a panic of a window message's handler and raises
/// it again after the message with `resume_unwind`, which calls no hook and keeps the payload alone, so the hook is
/// the one place that sees where the panic happened. [`run_window`] calls it before eframe's run.
pub fn record_panics() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // `try_with`: a panic while the thread's locals are destroyed records nothing.
            let site = info.location().map(|at| PanicSite {
                file: at.file().to_owned(),
                line: at.line(),
            });
            let _ = PANIC_SITE.try_with(|last| last.set(site));
            previous(info);
        }));
    });
}

/// The place of the last panic on this thread that the hook of [`record_panics`] recorded, which it forgets.
pub fn last_panic_site() -> Option<PanicSite> {
    PANIC_SITE.try_with(Cell::take).ok().flatten()
}

/// Perfy's service (the collector) when the box is made: whether the box may say that it keeps recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    /// The service has a process.
    Running,
    /// No process: the service is stopped, or not installed.
    NotRunning,
    /// The query failed: the box says nothing about the service.
    Unknown,
}

impl Service {
    /// The service `Perfy` as the Service Control Manager reports it (`perfy_win::scm::service_process_id`, which asks
    /// only for `SERVICE_QUERY_STATUS`, as the window's pipe check does).
    pub fn query() -> Service {
        Service::from_answer(perfy_win::scm::service_process_id(
            perfy_ipc::client::SERVICE_PERFY,
        ))
    }

    /// The state for the SCM's `answer`: a process id, none, or an error.
    pub fn from_answer<E>(answer: Result<Option<u32>, E>) -> Service {
        match answer {
            Ok(Some(_)) => Service::Running,
            Ok(None) => Service::NotRunning,
            Err(_) => Service::Unknown,
        }
    }
}

/// SMBIOS type 1, "System Information", and the offsets of its manufacturer and product name (string numbers). The
/// serial number (0x07) and the UUID (0x08) of the same structure are not read.
const SYSTEM_INFORMATION: u8 = 1;
const SYSTEM_MANUFACTURER: usize = 0x04;
const SYSTEM_PRODUCT: usize = 0x05;

/// The virtual machine that Windows runs in, when its firmware names one whose way to OpenGL 2 the box can give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    VirtualBox,
    VMware,
    /// Hyper-V, which Windows Sandbox and Azure use too.
    HyperV,
    /// A PC, another virtual machine, or a firmware table that cannot be read.
    Other,
}

impl Machine {
    /// The machine that this PC's SMBIOS table names (`GetSystemFirmwareTable`: a copy of a table that Windows keeps,
    /// open to every user).
    pub fn query() -> Machine {
        perfy_win::smbios::table().map_or(Machine::Other, |table| Machine::of(&table))
    }

    /// The machine that `table` names in its first "System Information" structure.
    pub fn of(table: &Table) -> Machine {
        let Some(system) = table.of_kind(SYSTEM_INFORMATION).next() else {
            return Machine::Other;
        };
        let maker = system.string(SYSTEM_MANUFACTURER).unwrap_or_default();
        match system.string(SYSTEM_PRODUCT).unwrap_or_default() {
            "VirtualBox" => Machine::VirtualBox,
            "Virtual Machine" if maker == "Microsoft Corporation" => Machine::HyperV,
            // "VMware Virtual Platform", or "VMware20,1" with the virtual hardware's version.
            product if product.starts_with("VMware") => Machine::VMware,
            _ => Machine::Other,
        }
    }
}

/// The state of the PC that the box speaks of, read only once the window failed ([`outcome`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Situation {
    /// Perfy's service.
    pub service: Service,
    /// Whether this process runs in a Remote Desktop session, where Windows can give the window its OpenGL 1.1 alone.
    /// The enhanced session of a Hyper-V virtual machine and Windows Sandbox are such sessions too.
    pub remote: bool,
    /// The virtual machine that Windows runs in.
    pub machine: Machine,
}

impl Situation {
    /// The service's state ([`Service::query`]), the session's (`perfy_win::session::is_remote_session`) and the
    /// machine ([`Machine::query`]).
    pub fn query() -> Situation {
        Situation {
            service: Service::query(),
            remote: perfy_win::session::is_remote_session(),
            machine: Machine::query(),
        }
    }

    /// On a PC's own screen, with the service in `service`'s state.
    pub fn local(service: Service) -> Situation {
        Situation {
            service,
            remote: false,
            machine: Machine::Other,
        }
    }
}

/// The message box of a window that could not start or stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub caption: &'static str,
    pub text: String,
}

/// Why `ui::run` returned other than by the user closing the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunError {
    /// The line for standard error, after "perfy: the window failed: ".
    pub message: String,
    /// The box to show: for a failure of the window's renderer or run, none for a refusal before eframe starts.
    pub notice: Option<Notice>,
}

impl From<String> for RunError {
    /// A refusal before eframe starts (a release build's `--pipe`, the single-instance stand-in): standard error alone.
    fn from(message: String) -> Self {
        RunError {
            message,
            notice: None,
        }
    }
}

/// Whether this process has a standard-error handle. A start from a terminal or a script has one (a console or a
/// redirection); a Start-menu start has none: `perfy.exe` is detached from any console (DEC-98), and the shell passes
/// no handles, so `GetStdHandle` gives none (std's `AsRawHandle` for `Stderr` returns a null handle then).
pub fn has_std_error() -> bool {
    use std::os::windows::io::AsRawHandle;
    !std::io::stderr().as_raw_handle().is_null()
}

/// The refusal `message` of the OpenGL library override ([`GL_LIBRARY_OVERRIDE`], `ui::check_environment`): with a
/// box only when the process has no standard error (`std_error` false: a Start-menu start, where the line is read by
/// nobody); a start from a terminal or a script, which reads the line, gets none.
pub fn override_refusal(message: String, std_error: bool) -> RunError {
    RunError {
        message,
        notice: (!std_error).then(override_notice),
    }
}

/// The box of the OpenGL library override's refusal: what is refused and why, and how the user removes the variable
/// in Windows' Environment Variables dialog (user variables, or the system's with an administrator account).
pub fn override_notice() -> Notice {
    let text = [
        format!(
            "The Perfy window cannot open, because the environment variable {GL_LIBRARY_OVERRIDE} is set. It would \
             choose the graphics (OpenGL) library that the window loads, so Perfy does not open the window while it \
             is set."
        ),
        format!(
            "To remove it, search the Start menu for \"Edit environment variables for your account\" and open it, \
             select {GL_LIBRARY_OVERRIDE} under \"User variables\", click Delete, then OK."
        ),
        format!(
            "If {GL_LIBRARY_OVERRIDE} is listed under \"System variables\" instead, delete it there with an \
             administrator account: search the Start menu for \"Edit the system environment variables\", click \
             \"Environment Variables\", select it under \"System variables\", click Delete, then OK."
        ),
        format!("Then open {SHORTCUT} again from the Start menu."),
    ];
    Notice {
        caption: CAPTION,
        text: text.join("\n\n"),
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// eframe's error in short words ([`label`]). The variants' own texts add nothing (`NoGlutinConfigs` writes out the
/// whole configuration template it searched for).
pub fn reason(error: &eframe::Error) -> Failure {
    let (kind, inner) = match error {
        eframe::Error::AppCreation(e) => (Kind::AppCreation, e.to_string()),
        eframe::Error::Winit(e) => (Kind::Winit, e.to_string()),
        eframe::Error::WinitEventLoop(e) => (Kind::WinitEventLoop, e.to_string()),
        eframe::Error::Glutin(e) => (Kind::Glutin, e.to_string()),
        eframe::Error::NoGlutinConfigs(_, e) if is_source(eframe::Error::Winit, e.as_ref()) => {
            (Kind::NoGlutinConfigsWindow, e.to_string())
        }
        eframe::Error::NoGlutinConfigs(_, e) => (Kind::NoGlutinConfigs, e.to_string()),
        eframe::Error::OpenGL(e) => (Kind::OpenGl, e.to_string()),
    };
    label(kind, &inner)
}

/// Whether `source` has the type that eframe's error `variant` carries. The variant's constructor stands for a type
/// of a crate that `perfy` does not depend on directly (winit's `OsError` for `eframe::Error::Winit`).
pub fn is_source<T: std::error::Error + 'static>(
    _variant: fn(T) -> eframe::Error,
    source: &(dyn std::error::Error + 'static),
) -> bool {
    source.is::<T>()
}

/// An error of kind `kind` carrying `inner`: the part that failed, and the text that names it in front of `inner`.
pub fn label(kind: Kind, inner: &str) -> Failure {
    let (part, text) = match kind {
        Kind::AppCreation => (Part::Application, inner.to_owned()),
        Kind::Winit | Kind::NoGlutinConfigsWindow => (Part::Window, format!("window: {inner}")),
        Kind::WinitEventLoop => (Part::Window, format!("window events: {inner}")),
        Kind::Glutin => (Part::Graphics, format!("OpenGL: {inner}")),
        Kind::NoGlutinConfigs => (Part::Graphics, format!("OpenGL setup: {inner}")),
        // egui_glow writes "OpenGL: " itself.
        Kind::OpenGl => (Part::Graphics, inner.to_owned()),
    };
    Failure {
        part,
        origin: None,
        text: text.trim().to_owned(),
    }
}

/// The part a panic's `message` names: the graphics for eframe's failed pixel-format search
/// ([`PIXEL_FORMAT_PANIC`]), no part otherwise.
pub fn panic_part(message: &str) -> Part {
    if message.contains(PIXEL_FORMAT_PANIC) {
        Part::Graphics
    } else {
        Part::Unknown
    }
}

/// Runs eframe's application creator `create` and records how far the window got in `stage`: eframe calls the creator
/// once the renderer has started, so [`Stage::Application`] while `create` runs and [`Stage::Running`] once it has
/// returned the application. An error or a panic of `create` leaves [`Stage::Application`].
pub fn creating<T, E>(stage: &Cell<Stage>, create: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    stage.set(Stage::Application);
    let app = create()?;
    stage.set(Stage::Running);
    Ok(app)
}

/// Runs `run` (eframe's run) and says how it ended: a panic that unwinds out of it is caught here, so that the
/// window's failure gets its box instead of ending the process with the panic message on standard error alone. A
/// panic's origin and place come from the file and line that the hook of [`record_panics`] recorded on this thread
/// ([`Origin::Other`] and no place without the hook).
pub fn run_guarded(run: impl FnOnce() -> Result<(), eframe::Error>) -> End {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Ok(())) => End::Closed,
        Ok(Err(e)) => End::Error(reason(&e)),
        Err(payload) => {
            let site = last_panic_site();
            End::Panic {
                message: panic_message(payload.as_ref()),
                origin: origin(site.as_ref().map(|site| site.file.as_str())),
                at: site.as_ref().map(PanicSite::shown),
            }
        }
    }
}

/// The most bytes of a panic's message in the failure's text: the rest of [`MAX_DETAIL`] keeps the place of the
/// panic, which the detail's cut would otherwise take off the end.
const MAX_PANIC_MESSAGE: usize = 200;

/// The failure's text of a panic: `panic: <message> (at <file>:<line>)`, the message redacted and bounded by
/// [`MAX_PANIC_MESSAGE`] (redacted first, so that the cut leaves no part of a profile folder's name), the place left
/// out when the hook did not record it.
fn panic_text(message: &str, at: Option<&str>, redaction: &Redaction) -> String {
    let message = sanitize::redacted(message, redaction, MAX_PANIC_MESSAGE);
    match at {
        Some(at) => format!("panic: {message} (at {at})"),
        None => format!("panic: {message}"),
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned())
}

/// Runs the window and says how it ended. `run` stands for eframe's run (`eframe::run_native` in `ui::run`): it is
/// given the application creator made of `create`, which records how far the window got ([`creating`]: eframe
/// calls the creator once the window, its OpenGL context and its painter have started). A closed window is
/// `Ok(())`; any other end is the line for standard error and the box ([`outcome`]), and only then is `situation`
/// asked for the state of the service and the session.
pub fn run_window(
    run: impl for<'a> FnOnce(eframe::AppCreator<'a>) -> eframe::Result,
    create: impl FnOnce(&eframe::CreationContext<'_>) -> Result<Box<dyn eframe::App>, String>,
    situation: impl FnOnce() -> Situation,
    redaction: &Redaction,
) -> Result<(), RunError> {
    // Item 266: the box of a window that stopped advises by where a panic happened, which only the hook sees.
    record_panics();
    let stage = Cell::new(Stage::Renderer);
    let reached = &stage;
    let end = run_guarded(move || {
        run(Box::new(move |cc| {
            creating(reached, || create(cc)).map_err(Into::into)
        }))
    });
    outcome(stage.get(), end, situation, redaction)
}

/// What `ui::run` returns once eframe's run ended at `stage` the way `end` says: success for a closed window, else
/// the line for standard error and the box ([`notice`]); `situation` is asked only then.
pub fn outcome(
    stage: Stage,
    end: End,
    situation: impl FnOnce() -> Situation,
    redaction: &Redaction,
) -> Result<(), RunError> {
    let failure = match end {
        End::Closed => return Ok(()),
        End::Error(failure) => failure,
        End::Panic {
            message,
            origin,
            at,
        } => Failure {
            part: panic_part(&message),
            origin: Some(origin),
            text: panic_text(&message, at.as_deref(), redaction),
        },
    };
    Err(RunError {
        notice: Some(notice(stage, &failure, situation(), redaction)),
        message: failure.text,
    })
}

/// `steps` numbered in the order to follow them, one paragraph.
fn numbered(steps: &[String]) -> String {
    let lines: Vec<String> = (1_u32..)
        .zip(steps)
        .map(|(n, step)| format!("{n}. {step}"))
        .collect();
    lines.join("\n")
}

/// The first two paragraphs of the box for graphics that did not start: what happened, and what to do, the most
/// likely step first. `old_opengl`: egui_glow refused an OpenGL older than 2.0 ([`OPENGL_VERSION_ERROR`]), the one
/// failure whose cause is known. Any other can come from a driver that serves the session, so its text states no
/// cause, and leaves out the compatibility pack, which Windows does not use where a driver has its own OpenGL.
fn graphics_start(old_opengl: bool, situation: Situation) -> (String, String) {
    let needs = "OpenGL 2 or newer, a graphics feature that";
    let open = format!("open {SHORTCUT} again from the Start menu");
    let pack = format!("install the free {COMPATIBILITY_PACK} from the Microsoft Store");
    match situation.machine {
        // On its own screen and in an enhanced session alike, so the session does not matter here.
        Machine::HyperV if old_opengl => {
            return (
                format!(
                    "The Perfy window cannot open: it needs {needs} Hyper-V normally does not provide, and Hyper-V \
                     Manager has no setting for it."
                ),
                numbered(&[
                    format!("In this virtual machine, {pack}, which can add the missing OpenGL."),
                    format!("Open {SHORTCUT} again from the Start menu."),
                ]),
            );
        }
        _ if old_opengl && situation.remote => {
            return (
                format!(
                    "The Perfy window cannot open in this Remote Desktop session: it needs {needs} Windows does not \
                     provide in this session."
                ),
                format!(
                    "Open {SHORTCUT} from the Start menu on the PC's own screen, not through Remote Desktop."
                ),
            );
        }
        _ => {}
    }
    let source = match situation.machine {
        _ if situation.remote => "Windows may not provide in a Remote Desktop session",
        Machine::VirtualBox => "VirtualBox normally provides only with 3D acceleration on",
        Machine::VMware => "VMware normally provides only with 3D acceleration on",
        Machine::HyperV | Machine::Other => "normally comes with the graphics card's driver",
    };
    let what = if old_opengl {
        format!(
            "The Perfy window cannot open: it needs {needs} {source}. Windows has only an older version here."
        )
    } else {
        format!(
            "The Perfy window could not open, because its graphics did not start. It needs {needs} {source}."
        )
    };
    let mut steps = Vec::new();
    if situation.remote {
        steps.push(format!(
            "Open {SHORTCUT} on the PC's own screen, not through Remote Desktop. If the window does not open there \
             either, follow the next steps."
        ));
    }
    let restarted = format!("Start the virtual machine, then {open}.");
    match situation.machine {
        Machine::VirtualBox => steps.extend([
            "In this virtual machine, install VirtualBox's Guest Additions (menu Devices, Insert Guest Additions CD \
             Image)."
                .to_owned(),
            "Shut down the virtual machine, select it in VirtualBox, open Settings, Display, Screen and turn on 3D \
             Acceleration (click Expert if it is not listed)."
                .to_owned(),
            restarted,
        ]),
        Machine::VMware => steps.extend([
            "In this virtual machine, install the latest VMware Tools (in VMware Workstation, menu VM, Install \
             VMware Tools)."
                .to_owned(),
            "Shut down the virtual machine, open its Settings, Hardware, Display in VMware Workstation and select \
             \"Accelerate 3D graphics\"."
                .to_owned(),
            restarted,
        ]),
        Machine::HyperV | Machine::Other => {
            steps.extend([
                format!(
                    "In Settings, Windows Update, click \"Check for updates\", then install the graphics driver \
                     listed under {DRIVER_UPDATES}. If none is listed, get it from the website of your PC's or \
                     graphics card's maker."
                ),
                format!("Restart the PC, then {open}."),
            ]);
            if old_opengl {
                steps.push(format!(
                    "If the window still cannot open, {pack} and open {SHORTCUT} again."
                ));
            }
        }
    }
    (what, numbered(&steps))
}

/// The box for a run that ended at `stage` on `failure`: what happened, what the user can do, what Perfy's service
/// does meanwhile, and the failure's text as a technical detail ([`detail`]). Only a failure of the graphics while the
/// renderer starts is put down to the graphics ([`graphics_start`]), and egui_glow's version error to a missing
/// OpenGL 2 ([`OPENGL_VERSION_ERROR`]); a window that stopped while it ran gets the advice of [`again`]; the service
/// is said to keep recording only while it has a process, and only then does the box of graphics that did not start
/// give the line for a report without the window ([`REPORT_COMMAND`]), which the service answers.
pub fn notice(
    stage: Stage,
    failure: &Failure,
    situation: Situation,
    redaction: &Redaction,
) -> Notice {
    let open = format!("Open {SHORTCUT} again from the Start menu.");
    let no_graphics = (stage, failure.part) == (Stage::Renderer, Part::Graphics);
    let (what, todo) = match (stage, failure.part) {
        (Stage::Renderer, Part::Graphics) => {
            graphics_start(failure.text.contains(OPENGL_VERSION_ERROR), situation)
        }
        (Stage::Renderer | Stage::Application, _) => {
            ("The Perfy window could not start.".to_owned(), open)
        }
        (Stage::Running, part) => (
            "The Perfy window stopped.".to_owned(),
            match again(part, failure.origin) {
                Again::Driver => format!(
                    "{open} If the window stops again, install the latest driver for your graphics card, from the \
                     website of your PC's or graphics card's maker or from Settings, Windows Update, \
                     {DRIVER_UPDATES}."
                ),
                Again::Report => format!(
                    "{open} If the window stops again, report the problem on Perfy's issue page on GitHub, \
                     {ISSUE_PAGE}, with the technical detail below (Ctrl+C copies the text of this box)."
                ),
                Again::Nothing => open,
            },
        ),
    };
    let service = match situation.service {
        Service::Running => {
            let records = "Perfy's service does not need the window: it will keep recording in the background.";
            Some(if no_graphics {
                format!(
                    "{records} To write a report to {REPORT_FILE} in your user folder, open Windows PowerShell from \
                     the Start menu, paste the next line (Ctrl+C copies the text of this box) and press \
                     Enter:\n{REPORT_COMMAND}"
                )
            } else {
                records.to_owned()
            })
        }
        Service::NotRunning => Some(
            "The Perfy service is not running, so nothing is being recorded. Start it in Services (service \
             \"Perfy\") or restart the computer."
                .to_owned(),
        ),
        Service::Unknown => None,
    };
    let detail = format!("{TECHNICAL_DETAIL}: {}", detail(&failure.text, redaction));
    let paragraphs: Vec<&str> = [
        Some(what.as_str()),
        Some(todo.as_str()),
        service.as_deref(),
        Some(detail.as_str()),
    ]
    .into_iter()
    .flatten()
    .collect();
    Notice {
        caption: CAPTION,
        text: paragraphs.join("\n\n"),
    }
}

/// `raw` as the box shows it: each Rust source location cut to its crate's part ([`source_place`]; winit writes `os
/// error at <its source file's full path>:<line>: <the system's message>`, under the build account's profile in a
/// debug build; a panic's place is already cut and stays as it is), user profile folders redacted, control
/// characters escaped, at most [`MAX_DETAIL`] bytes.
pub fn detail(raw: &str, redaction: &Redaction) -> String {
    shown_text(raw, redaction, MAX_DETAIL)
}

/// `raw` with each Rust source location cut to its crate's part ([`source_place`]), user profile folders redacted
/// (after the cut, so that no part of a folder's name is left behind), control characters escaped, at most `max`
/// bytes: the box's [`detail`], and the message of a panic caught at a page's boundary (`ui::guard`, item 580).
pub(crate) fn shown_text(raw: &str, redaction: &Redaction, max: usize) -> String {
    let cut: Vec<String> = raw
        .split(' ')
        .map(|word| {
            word.find(".rs:")
                .and_then(|at| word.split_at_checked(at))
                .map_or_else(
                    || word.to_owned(),
                    |(path, rest)| format!("{}{rest}", source_place(path, max)),
                )
        })
        .collect();
    sanitize::redacted(&cut.join(" "), redaction, max)
}

/// What `perfy.exe` does when `ui::run` fails: the line on standard error (`err`), then, when the error carries a box,
/// the box through `show` ([`show`] in `main`), and a second line when the box itself failed.
pub fn report(
    error: &RunError,
    err: &mut dyn std::io::Write,
    show: impl FnOnce(&Notice) -> Result<bool, String>,
) {
    // Standard error is a sink without a console (a Start-menu start); nothing more can be done if it fails.
    let _ = writeln!(err, "perfy: the window failed: {}", error.message);
    if let Some(notice) = &error.notice
        && let Err(failed) = show(notice)
    {
        let _ = writeln!(err, "perfy: the message box failed: {failed}");
    }
}

/// Shows `notice` as an error message box and waits until the user closes it: `Ok(true)`. `Ok(false)` without a box
/// where nobody could see it or close it (`perfy_win::dialog::interactive`: session 0, a window station without
/// visible display surfaces, a desktop other than `Default`), so that the process never waits for ever on a box.
/// First it removes the raw-input registration that winit's event loop keeps on this thread after eframe's run
/// (`perfy_win::dialog::stop_raw_input`, BC-3397): the box's modal loop would deliver every mouse report and key
/// press to winit, which buffers them without a bound while no handler runs.
pub fn show(notice: &Notice) -> Result<bool, String> {
    if let Err(e) = perfy_win::dialog::stop_raw_input() {
        // The box matters more: without the removal, memory grows only while the box is in the foreground and the
        // mouse or the keyboard is used.
        eprintln!("perfy: cannot stop the raw input before the message box: {e}");
    }
    perfy_win::dialog::error_box(notice.caption, &notice.text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Redacts `<drive>:\Users\<name>` folders only, as `Redaction::from_env` does without a profile elsewhere.
    fn redaction() -> Redaction {
        Redaction::new(None, &[])
    }

    /// On the PC's own screen, with the service running.
    fn local() -> Situation {
        Situation::local(Service::Running)
    }

    fn text(stage: Stage, end: End) -> String {
        outcome(stage, end, local, &redaction())
            .unwrap_err()
            .notice
            .expect("a box")
            .text
    }

    fn failed(part: Part, text: &str) -> Failure {
        Failure {
            part,
            origin: None,
            text: text.to_owned(),
        }
    }

    fn failure(part: Part, text: &str) -> End {
        End::Error(failed(part, text))
    }

    /// The first paragraph of a box: what happened.
    fn first_line(text: &str) -> &str {
        text.split("\n\n").next().unwrap_or_default()
    }

    #[test]
    fn a_closed_window_ends_without_a_line_or_a_box() {
        for stage in [Stage::Renderer, Stage::Application, Stage::Running] {
            assert_eq!(outcome(stage, End::Closed, local, &redaction()), Ok(()));
        }
    }

    /// egui_glow's refusal of Windows' own OpenGL 1.1, and a graphics failure whose cause is not known.
    const OLD_OPENGL: &str = "OpenGL: egui_glow requires opengl 2.0+.";
    const OTHER_GRAPHICS: &str = "OpenGL: the context could not be made current";

    /// The service's paragraph of the box of graphics that did not start, while the service runs.
    const RECORDS_AND_REPORT: &str = "Perfy's service does not need the window: it will keep recording in the background. \
         To write a report to Perfy-report.txt in your user folder, open Windows PowerShell from the Start menu, paste \
         the next line (Ctrl+C copies the text of this box) and press Enter:\n\
         & \"C:\\Program Files\\Perfy\\perfy.exe\" report --out \"$HOME\\Perfy-report.txt\"";

    /// The driver steps on a PC.
    const DRIVER_STEP: &str = "In Settings, Windows Update, click \"Check for updates\", then install the graphics \
         driver listed under Advanced options, Optional updates, Driver updates. If none is listed, get it from the \
         website of your PC's or graphics card's maker.";

    /// The box of graphics that did not start with `error`, the service running.
    fn no_graphics(error: &str, remote: bool, machine: Machine) -> String {
        let situation = Situation {
            service: Service::Running,
            remote,
            machine,
        };
        notice(
            Stage::Renderer,
            &failed(Part::Graphics, error),
            situation,
            &redaction(),
        )
        .text
    }

    /// The whole box: what happened, the steps, the service's paragraph and the technical detail.
    fn whole(what: &str, steps: &str, error: &str) -> String {
        format!("{what}\n\n{steps}\n\n{RECORDS_AND_REPORT}\n\nTechnical detail: {error}")
    }

    /// Windows has only its own OpenGL 1.1 on the PC's own screen (S-F13: no graphics driver, or one without OpenGL
    /// 2): the box says what the window needs and gives the driver's steps, then Microsoft's compatibility pack, which
    /// serves a PC without an OpenGL driver.
    #[test]
    fn a_renderer_whose_graphics_did_not_start_names_the_graphics_driver() {
        assert_eq!(
            text(Stage::Renderer, failure(Part::Graphics, OLD_OPENGL)),
            whole(
                "The Perfy window cannot open: it needs OpenGL 2 or newer, a graphics feature that normally comes with \
                 the graphics card's driver. Windows has only an older version here.",
                &format!(
                    "1. {DRIVER_STEP}\n\
                     2. Restart the PC, then open Perfy again from the Start menu.\n\
                     3. If the window still cannot open, install the free \"OpenCL, OpenGL, and Vulkan \
                     Compatibility Pack\" from the Microsoft Store and open Perfy again."
                ),
                OLD_OPENGL
            )
        );
    }

    /// Another graphics failure on the PC's own screen: the box states no cause, and leaves out the compatibility
    /// pack, which Windows does not use where a driver has its own OpenGL.
    #[test]
    fn a_graphics_failure_of_unknown_cause_gives_the_driver_steps_without_a_cause() {
        assert_eq!(
            text(Stage::Renderer, failure(Part::Graphics, OTHER_GRAPHICS)),
            whole(
                "The Perfy window could not open, because its graphics did not start. It needs OpenGL 2 or newer, a \
                 graphics feature that normally comes with the graphics card's driver.",
                &format!(
                    "1. {DRIVER_STEP}\n2. Restart the PC, then open Perfy again from the Start menu."
                ),
                OTHER_GRAPHICS
            )
        );
    }

    /// A VirtualBox virtual machine: its Guest Additions and its 3D setting, not the graphics card's driver.
    #[test]
    fn graphics_that_did_not_start_in_virtualbox_name_its_3d_setting() {
        assert_eq!(
            no_graphics(OLD_OPENGL, false, Machine::VirtualBox),
            whole(
                "The Perfy window cannot open: it needs OpenGL 2 or newer, a graphics feature that VirtualBox \
                 normally provides only with 3D acceleration on. Windows has only an older version here.",
                "1. In this virtual machine, install VirtualBox's Guest Additions (menu Devices, Insert Guest \
                 Additions CD Image).\n\
                 2. Shut down the virtual machine, select it in VirtualBox, open Settings, Display, Screen and turn \
                 on 3D Acceleration (click Expert if it is not listed).\n\
                 3. Start the virtual machine, then open Perfy again from the Start menu.",
                OLD_OPENGL
            )
        );
    }

    /// A VMware virtual machine: VMware Tools and its 3D setting.
    #[test]
    fn graphics_that_did_not_start_in_vmware_name_its_3d_setting() {
        assert_eq!(
            no_graphics(OLD_OPENGL, false, Machine::VMware),
            whole(
                "The Perfy window cannot open: it needs OpenGL 2 or newer, a graphics feature that VMware normally \
                 provides only with 3D acceleration on. Windows has only an older version here.",
                "1. In this virtual machine, install the latest VMware Tools (in VMware Workstation, menu VM, \
                 Install VMware Tools).\n\
                 2. Shut down the virtual machine, open its Settings, Hardware, Display in VMware Workstation and \
                 select \"Accelerate 3D graphics\".\n\
                 3. Start the virtual machine, then open Perfy again from the Start menu.",
                OLD_OPENGL
            )
        );
    }

    /// A Hyper-V virtual machine has no 3D setting to look for: the box says so and names the compatibility pack. Its
    /// enhanced session is a Remote Desktop session, where the PC's own screen would not help: the same box.
    #[test]
    fn graphics_that_did_not_start_in_hyper_v_name_the_compatibility_pack_in_both_sessions() {
        let expected = whole(
            "The Perfy window cannot open: it needs OpenGL 2 or newer, a graphics feature that Hyper-V normally does \
             not provide, and Hyper-V Manager has no setting for it.",
            "1. In this virtual machine, install the free \"OpenCL, OpenGL, and Vulkan Compatibility Pack\" from the \
             Microsoft Store, which can add the missing OpenGL.\n\
             2. Open Perfy again from the Start menu.",
            OLD_OPENGL,
        );
        assert_eq!(
            [false, true].map(|remote| no_graphics(OLD_OPENGL, remote, Machine::HyperV)),
            [expected.clone(), expected]
        );
    }

    /// In a Remote Desktop session Windows gives the window its OpenGL 1.1 alone, so a driver cannot help: the box
    /// says so and sends the user to the PC's own screen, without the driver advice, and gives the report's line to
    /// who cannot use that screen.
    #[test]
    fn a_renderer_whose_graphics_did_not_start_in_remote_desktop_names_the_session() {
        assert_eq!(
            no_graphics(OLD_OPENGL, true, Machine::Other),
            whole(
                "The Perfy window cannot open in this Remote Desktop session: it needs OpenGL 2 or newer, a graphics \
                 feature that Windows does not provide in this session.",
                "Open Perfy from the Start menu on the PC's own screen, not through Remote Desktop.",
                OLD_OPENGL
            )
        );
    }

    /// The firmware's "System Information" with `strings`, whose first two are the manufacturer and the product name.
    fn firmware(kind: u8, strings: &[&str]) -> Table {
        Table {
            major: 3,
            minor: 0,
            structures: vec![perfy_win::smbios::Structure {
                kind,
                handle: 1,
                formatted: vec![kind, 6, 1, 0, 1, 2],
                strings: strings.iter().map(|s| (*s).to_owned()).collect(),
            }],
        }
    }

    /// The machine comes from the firmware's manufacturer and product name; a PC, a product that only shares
    /// Hyper-V's name, a missing string and a table without the structure name none.
    #[test]
    fn the_firmware_names_the_virtual_machine() {
        let system = |maker, product| Machine::of(&firmware(1, &[maker, product]));
        assert_eq!(
            [
                system("innotek GmbH", "VirtualBox"),
                system("VMware, Inc.", "VMware Virtual Platform"),
                system("VMware, Inc.", "VMware20,1"),
                system("Microsoft Corporation", "Virtual Machine"),
                system("Example Corp.", "Virtual Machine"),
                system("Microsoft Corporation", "Surface Laptop"),
                Machine::of(&firmware(1, &["VMware, Inc."])),
                Machine::of(&firmware(2, &["innotek GmbH", "VirtualBox"])),
            ],
            [
                Machine::VirtualBox,
                Machine::VMware,
                Machine::VMware,
                Machine::HyperV,
                Machine::Other,
                Machine::Other,
                Machine::Other,
                Machine::Other,
            ]
        );
    }

    /// The report's line is given only while the service, which answers it, runs, and only for graphics that did not
    /// start: opening the window again is the advice of the others.
    #[test]
    fn the_reports_line_is_given_only_while_the_service_runs() {
        let given = |stage, part, service| {
            notice(
                stage,
                &failed(part, OLD_OPENGL),
                Situation::local(service),
                &redaction(),
            )
            .text
            .contains(REPORT_COMMAND)
        };
        assert_eq!(
            [
                given(Stage::Renderer, Part::Graphics, Service::Running),
                given(Stage::Renderer, Part::Graphics, Service::NotRunning),
                given(Stage::Renderer, Part::Graphics, Service::Unknown),
                given(Stage::Renderer, Part::Window, Service::Running),
                given(Stage::Running, Part::Graphics, Service::Running),
            ],
            [true, false, false, false, false]
        );
    }

    /// The report's line names the program where the installer puts it, and asks the CLI for a redacted advice report
    /// in a new file of the user's profile folder, under the name the text gives.
    #[test]
    fn the_reports_line_matches_the_installer_and_the_cli() {
        let (program, arguments) = REPORT_COMMAND
            .strip_prefix("& \"")
            .and_then(|rest| rest.split_once("\" "))
            .expect("a quoted program, then its arguments");
        let arguments: Vec<String> = arguments
            .replace("$HOME", r"C:\Users\ann")
            .split(' ')
            .map(|word| word.trim_matches('"').to_owned())
            .collect();
        let parsed = crate::cli::report::parse(arguments.get(1..).unwrap_or_default());
        let wxs = include_str!("../../../../installer/perfy.wxs");
        let folder = wxs
            .split_once("<StandardDirectory Id=\"ProgramFiles64Folder\">")
            .is_some_and(|(_, rest)| {
                rest.trim_start()
                    .starts_with("<Directory Id=\"INSTALLFOLDER\" Name=\"Perfy\">")
            });
        let core = wxs
            .split_once("<ComponentGroup Id=\"CoreComponents\" Directory=\"INSTALLFOLDER\">")
            .and_then(|(_, rest)| rest.split_once("</ComponentGroup>"))
            .is_some_and(|(core, _)| core.contains("<File Id=\"PerfyExe\" Name=\"perfy.exe\""));
        assert_eq!(
            (
                program,
                arguments.first().map(String::as_str),
                parsed.map(|a| (a.out, a.redact, a.hardware, a.at.is_none())),
                folder,
                core,
            ),
            (
                format!(r"{}\perfy.exe", crate::ui::local::INSTALL_DIR).as_str(),
                Some("report"),
                Ok((
                    Some(format!(r"C:\Users\ann\{REPORT_FILE}")),
                    true,
                    false,
                    true
                )),
                true,
                true,
            )
        );
    }

    /// The lines that `text` takes in a message box, whose text is about 54 characters wide (measured at 150 %
    /// scaling, 2026-12-29: 482 of 641 pixels), wrapped between words at 52.
    fn wrapped_lines(text: &str) -> usize {
        text.split('\n')
            .map(|line| {
                let mut lines = 1;
                let mut width = 0;
                for word in line.split(' ').map(|word| word.chars().count()) {
                    if width > 0 && width + 1 + word > 52 {
                        lines += 1;
                        width = word;
                    } else {
                        width += word + usize::from(width > 0);
                    }
                }
                lines
            })
            .sum()
    }

    /// Every box of graphics that did not start is at most 10 lines before the technical detail, as written, and fits
    /// with the longest detail on the smallest display that Windows 11 supports (720 pixels high at 100 %): 34 lines
    /// of 15.3 pixels, beside the box's frame and the taskbar.
    #[test]
    fn the_boxes_of_graphics_that_did_not_start_stay_short() {
        let longest = "OpenGL: egui_glow requires opengl 2.0+ ".to_owned() + &"detail ".repeat(100);
        let other = "OpenGL: ".to_owned() + &"detail ".repeat(100);
        let mut tallest = (0, 0);
        for machine in [
            Machine::Other,
            Machine::HyperV,
            Machine::VirtualBox,
            Machine::VMware,
        ] {
            for (remote, error) in [
                (false, &longest),
                (true, &longest),
                (false, &other),
                (true, &other),
            ] {
                let text = no_graphics(error, remote, machine);
                let before = text.split("Technical detail").next().unwrap_or_default();
                let written = before.lines().filter(|line| !line.is_empty()).count();
                tallest = (tallest.0.max(written), tallest.1.max(wrapped_lines(&text)));
            }
        }
        assert!(tallest.0 <= 10 && tallest.1 <= 34, "{tallest:?}");
    }

    /// A Remote Desktop session changes only the box of graphics that did not start: a window that did not start
    /// for another reason, or that stopped, gets the same box as on the PC's own screen.
    #[test]
    fn a_remote_session_changes_only_the_box_of_graphics_that_did_not_start() {
        let cases = [
            (Stage::Renderer, Part::Window),
            (Stage::Application, Part::Application),
            (Stage::Running, Part::Graphics),
            (Stage::Running, Part::Window),
        ];
        let differs = cases.map(|(stage, part)| {
            let at = |remote| {
                notice(
                    stage,
                    &failed(part, "x"),
                    Situation {
                        service: Service::Running,
                        remote,
                        machine: Machine::Other,
                    },
                    &redaction(),
                )
            };
            at(true) != at(false)
        });
        assert_eq!(differs, [false; 4]);
    }

    /// Review of item 266: in a Remote Desktop session, a graphics failure other than egui_glow's version error (a
    /// context, surface or pixel-format failure, which a driver that serves the session can cause) keeps the
    /// session's step but states no cause, and keeps the driver advice.
    #[test]
    fn a_remote_graphics_failure_other_than_the_opengl_version_keeps_the_driver_advice() {
        assert_eq!(
            no_graphics(OTHER_GRAPHICS, true, Machine::Other),
            whole(
                "The Perfy window could not open, because its graphics did not start. It needs OpenGL 2 or newer, a \
                 graphics feature that Windows may not provide in a Remote Desktop session.",
                &format!(
                    "1. Open Perfy on the PC's own screen, not through Remote Desktop. If the window does not open \
                     there either, follow the next steps.\n\
                     2. {DRIVER_STEP}\n\
                     3. Restart the PC, then open Perfy again from the Start menu."
                ),
                OTHER_GRAPHICS
            )
        );
    }

    /// The version error of the box above is egui_glow's own text (egui_glow 0.37 writes it with a trailing space).
    #[test]
    fn the_opengl_version_error_is_egui_glows() {
        let failure = reason(&eframe::Error::OpenGL(
            eframe::egui_glow::PainterError::from("egui_glow requires opengl 2.0+. ".to_owned()),
        ));
        assert!(
            failure.text.contains(OPENGL_VERSION_ERROR),
            "{}",
            failure.text
        );
    }

    /// The issue page of the report advice is the one of the hardware-support form that the window opens.
    #[test]
    fn the_issue_page_is_perfys() {
        assert!(perfy_win::helper::HARDWARE_SUPPORT_FORM.starts_with(&format!("{ISSUE_PAGE}/")));
    }

    /// A window that Windows did not create (glutin-winit creates it before OpenGL, `Kind::NoGlutinConfigsWindow`)
    /// or an event loop that did not start says nothing about the graphics or their driver.
    #[test]
    fn a_renderer_whose_window_did_not_start_blames_no_graphics() {
        assert_eq!(
            text(
                Stage::Renderer,
                failure(
                    Part::Window,
                    "window: os error at window.rs:1389: Access is denied. (os error 5)"
                )
            ),
            "The Perfy window could not start.\n\n\
             Open Perfy again from the Start menu.\n\n\
             Perfy's service does not need the window: it will keep recording in the background.\n\n\
             Technical detail: window: os error at window.rs:1389: Access is denied. (os error 5)"
        );
    }

    /// eframe 0.37 panics when the pixel-format search returns no format: a start failure of the graphics like an
    /// error. Another panic while the renderer starts names no part and blames no driver.
    #[test]
    fn a_panic_while_the_renderer_starts_blames_the_graphics_only_for_the_pixel_format() {
        let pixel_format = outcome(
            Stage::Renderer,
            End::Panic {
                message: "failed to find a matching configuration for creating glutin config"
                    .to_owned(),
                origin: Origin::Graphics,
                at: None,
            },
            local,
            &redaction(),
        )
        .unwrap_err();
        let other = text(
            Stage::Renderer,
            End::Panic {
                message: "Failed to get window handle".to_owned(),
                origin: Origin::Graphics,
                at: None,
            },
        );
        let shown = pixel_format.notice.expect("a box").text;
        assert_eq!(
            (
                pixel_format.message.as_str(),
                first_line(&shown),
                shown.ends_with(
                    "Technical detail: panic: failed to find a matching configuration for creating glutin config"
                ),
                first_line(&other),
            ),
            (
                "panic: failed to find a matching configuration for creating glutin config",
                "The Perfy window could not open, because its graphics did not start. It needs OpenGL 2 or newer, a graphics \
                 feature that normally comes with the graphics card's driver.",
                true,
                "The Perfy window could not start.",
            )
        );
    }

    /// The renderer started and the application did not (its data thread): no graphics driver to blame.
    #[test]
    fn an_application_that_did_not_start_asks_to_try_again() {
        assert_eq!(
            text(
                Stage::Application,
                failure(
                    Part::Application,
                    "cannot start the data thread: out of memory"
                )
            ),
            "The Perfy window could not start.\n\n\
             Open Perfy again from the Start menu.\n\n\
             Perfy's service does not need the window: it will keep recording in the background.\n\n\
             Technical detail: cannot start the data thread: out of memory"
        );
    }

    /// A failure of the graphics while the window runs (a buffer swap that fails after a driver reset): open it
    /// again, and the driver if it stops again.
    #[test]
    fn a_window_that_stopped_asks_to_open_it_again() {
        assert_eq!(
            text(
                Stage::Running,
                failure(Part::Graphics, "OpenGL: [7d0] The pixel format is invalid.")
            ),
            "The Perfy window stopped.\n\n\
             Open Perfy again from the Start menu. If the window stops again, install the latest driver for your \
             graphics card, from the website of your PC's or graphics card's maker or from Settings, Windows Update, \
             Advanced options, Optional updates, Driver updates.\n\n\
             Perfy's service does not need the window: it will keep recording in the background.\n\n\
             Technical detail: OpenGL: [7d0] The pixel format is invalid."
        );
    }

    /// The second paragraph of the box of a window that stopped while it ran: its advice.
    fn stopped_advice(end: End) -> String {
        let text = text(Stage::Running, end);
        text.split("\n\n").nth(1).unwrap_or_default().to_owned()
    }

    /// This file as the place of a panic shows it: Cargo compiles a workspace member with paths relative to the
    /// workspace, which start at the crate's folder.
    const THIS_FILE: &str = r"crates\perfy\src\ui\start.rs";

    /// `end` without the place of a panic, which must be a line of this file (the tests that compare the ends of
    /// `run_guarded` leave the place to their own tests, as a line number moves with every edit).
    fn unlocated(end: End) -> End {
        match end {
            End::Panic {
                message,
                origin,
                at: Some(at),
            } if at.starts_with(&format!("{THIS_FILE}:")) => End::Panic {
                message,
                origin,
                at: None,
            },
            other => other,
        }
    }

    fn panicked(origin: Origin) -> End {
        End::Panic {
            message: "attempt to subtract with overflow".to_owned(),
            origin,
            at: None,
        }
    }

    /// A panic in Perfy's own code, or in another crate than the window's (egui, the standard library, no location),
    /// is no driver's fault: the box asks the user to report it with the technical detail.
    #[test]
    fn a_window_stopped_by_a_panic_in_perfys_code_asks_for_a_report() {
        let report = "Open Perfy again from the Start menu. If the window stops again, report the problem on \
                      Perfy's issue page on GitHub, https://github.com/fschwebel/Perfy/issues, with the technical \
                      detail below (Ctrl+C copies the text of this box).";
        assert_eq!(
            [
                stopped_advice(panicked(Origin::Perfy)),
                stopped_advice(panicked(Origin::Other))
            ],
            [report, report]
        );
    }

    /// A panic in the window's OpenGL code (eframe, egui_glow, glutin) keeps the driver advice; one in winit, and a
    /// window error, get none.
    #[test]
    fn a_window_stopped_in_its_graphics_keeps_the_driver_advice_and_its_window_gets_none() {
        let driver = "Open Perfy again from the Start menu. If the window stops again, install the latest driver \
                      for your graphics card, from the website of your PC's or graphics card's maker or from \
                      Settings, Windows Update, Advanced options, Optional updates, Driver updates.";
        let open = "Open Perfy again from the Start menu.";
        assert_eq!(
            [
                stopped_advice(panicked(Origin::Graphics)),
                stopped_advice(panicked(Origin::Window)),
                stopped_advice(failure(Part::Window, "window events: x")),
            ],
            [driver, open, open]
        );
    }

    /// The advice of a window that stopped, for each part and origin: a panic's origin decides (the window's OpenGL
    /// code the driver, winit nothing, any other crate a report); an error's part decides otherwise (the graphics the
    /// driver, any other part nothing).
    #[test]
    fn the_advice_after_a_stop_follows_the_origin_then_the_part() {
        let parts = [
            Part::Graphics,
            Part::Window,
            Part::Application,
            Part::Unknown,
        ];
        let by = |origin| parts.map(|part| again(part, origin));
        assert_eq!(
            [
                by(None),
                by(Some(Origin::Graphics)),
                by(Some(Origin::Window)),
                by(Some(Origin::Perfy)),
                by(Some(Origin::Other)),
            ],
            [
                [
                    Again::Driver,
                    Again::Nothing,
                    Again::Nothing,
                    Again::Nothing
                ],
                [Again::Driver; 4],
                [Again::Nothing; 4],
                [Again::Report; 4],
                [Again::Report; 4],
            ]
        );
    }

    /// A panic's source file gives its origin: Perfy's crates (relative to the workspace, as Cargo compiles them, or
    /// under the remapped checkout of a release build) against the window's crates in Cargo's registry (a debug
    /// build's profile folder, a release build's remapped `%CARGO_HOME%`), and anything else.
    #[test]
    fn a_panics_file_gives_its_origin() {
        let registry = r"C:\Users\Ann\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f";
        let files = [
            r"crates\perfy\src\ui\app.rs".to_owned(),
            r"crates\perfy-model\src\units.rs".to_owned(),
            r"%PERFY%\crates\perfy-ipc\src\client.rs".to_owned(),
            format!(r"{registry}\eframe-0.37.0\src\native\glow_integration.rs"),
            format!(r"{registry}\egui_glow-0.37.0\src\painter.rs"),
            "%CARGO_HOME%/registry/src/index.crates.io-1949cf8c6b5b557f/glutin-0.32.3/src/api/wgl/context.rs"
                .to_owned(),
            format!(r"{registry}\glutin-winit-0.5.0\src\lib.rs"),
            format!(r"{registry}\winit-0.30.13\src\platform_impl\windows\event_loop.rs"),
            format!(r"{registry}\egui-winit-0.37.0\src\lib.rs"),
            format!(r"{registry}\egui-0.37.0\src\context.rs"),
            format!(r"{registry}\perfy-0.1.0\src\lib.rs"),
            "/rustc/0123456789abcdef/library/core/src/option.rs".to_owned(),
            r"crates\perfyx\src\lib.rs".to_owned(),
        ];
        let origins: Vec<Origin> = files.iter().map(|f| origin(Some(f))).collect();
        assert_eq!(
            (origins, origin(None)),
            (
                vec![
                    Origin::Perfy,
                    Origin::Perfy,
                    Origin::Perfy,
                    Origin::Graphics,
                    Origin::Graphics,
                    Origin::Graphics,
                    Origin::Graphics,
                    Origin::Window,
                    Origin::Window,
                    Origin::Other,
                    Origin::Other,
                    Origin::Other,
                    Origin::Other,
                ],
                Origin::Other
            )
        );
    }

    /// The hook records where a panic happened on the panicking thread, and the guarded run reads it: a panic in this
    /// file is Perfy's own; a panic of another thread leaves this thread's record alone; the record is read once.
    #[test]
    fn the_panic_hook_locates_the_panic_that_ended_the_run() {
        record_panics();
        let end = unlocated(run_guarded(|| panic!("in App::ui")));
        let other_thread = std::thread::spawn(|| {
            catch_unwind(|| panic!("in the data thread")).is_err() && last_panic_site().is_some()
        })
        .join();
        let here = last_panic_site();
        assert_eq!(
            (end, other_thread.ok(), here),
            (
                End::Panic {
                    message: "in App::ui".to_owned(),
                    origin: Origin::Perfy,
                    at: None
                },
                Some(true),
                None
            )
        );
    }

    /// Item 578: a window stopped by a panic puts the panic's file and line in the technical detail, as the hook saw
    /// them, and in the line for standard error: a report carries the place and not the message alone.
    #[test]
    fn the_detail_of_a_window_stopped_by_a_panic_names_its_file_and_line() {
        record_panics();
        let line = Cell::new(0);
        let result = run_window(
            |creator| {
                let _app = call(creator)?;
                line.set(line!() + 1);
                panic!("attempt to subtract with overflow")
            },
            blank,
            local,
            &redaction(),
        )
        .unwrap_err();
        let shown = result.notice.expect("a box").text;
        let expected = format!(
            "panic: attempt to subtract with overflow (at {THIS_FILE}:{})",
            line.get()
        );
        assert_eq!(
            (
                shown.ends_with(&format!("Technical detail: {expected}")),
                result.message
            ),
            (true, expected)
        );
    }

    fn shown_at(file: &str) -> String {
        PanicSite {
            file: file.to_owned(),
            line: 12,
        }
        .shown()
    }

    /// The place is the file from its crate's folder, so that a report tells apart the many `mod.rs` and `lib.rs`
    /// files: a dependency under a user profile's registry folder (debug build), under a release build's remapped
    /// roots, one of Perfy's crates (workspace-relative) and the standard library show their crate and no folder
    /// above it; a path without a crate's folder (a profile folder whose name looks like a version included) shows
    /// its file name alone.
    #[test]
    fn the_place_of_a_panic_names_its_crate_and_no_folder_above_it() {
        let sites = [
            r"C:\Users\jdoe\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\egui-0.30.0\src\ui.rs",
            r"%USERPROFILE%\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\egui-0.30.0\src\ui.rs",
            r"%CARGO_HOME%/registry/src/x/egui-0.30.0/src/ui.rs",
            r"crates\perfy\src\ui\pages\mod.rs",
            r"%PERFY%\crates\perfy-model\src\lib.rs",
            r"%RUSTUP_HOME%\toolchains\1.100.0-x86_64-pc-windows-msvc\lib\rustlib\src\rust\library\core\src\cell.rs",
            r"C:\Users\ann-2\src\x.rs",
            "main.rs",
        ]
        .map(shown_at);
        assert_eq!(
            sites,
            [
                r"egui-0.30.0\src\ui.rs:12",
                r"egui-0.30.0\src\ui.rs:12",
                "egui-0.30.0/src/ui.rs:12",
                r"crates\perfy\src\ui\pages\mod.rs:12",
                r"crates\perfy-model\src\lib.rs:12",
                r"library\core\src\cell.rs:12",
                "x.rs:12",
                "main.rs:12",
            ]
            .map(str::to_owned)
        );
    }

    /// The box's detail keeps the place's crate folder (the cut of source locations in the detail leaves a place
    /// already cut as it is), and a message that holds a profile folder is redacted.
    #[test]
    fn the_detail_of_a_panic_keeps_the_crate_of_its_place_and_redacts_the_message() {
        let shown = text(
            Stage::Running,
            End::Panic {
                message: r"cannot read C:\Users\jdoe\AppData\x.toml".to_owned(),
                origin: Origin::Other,
                at: Some(shown_at(
                    r"C:\Users\jdoe\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\egui-0.30.0\src\ui.rs",
                )),
            },
        );
        assert!(
            shown.ends_with(
                r"Technical detail: panic: cannot read %USERPROFILE%\AppData\x.toml (at egui-0.30.0\src\ui.rs:12)"
            ),
            "{shown}"
        );
    }

    /// A place longer than MAX_SITE_FILE keeps its crate's folder and the last folders that fit, the others become an
    /// ellipsis, and the detail keeps that form; a file name longer than the bound alone is cut to it.
    #[test]
    fn a_long_place_keeps_its_crate_and_file_within_the_bound() {
        let deep = format!(
            r"%CARGO_HOME%\registry\src\x\winit-0.30.13\src\{}event_loop\runner.rs",
            r"platform_impl\windows\".repeat(4)
        );
        let long_name = format!(r"crates\perfy\src\{}.rs", "n".repeat(200));
        let [deep, long_name] = [deep, long_name].map(|file| shown_at(&file));
        let detail = detail(&format!("panic: x (at {deep})"), &redaction());
        assert_eq!(
            (
                deep.len() <= MAX_SITE_FILE + ":12".len(),
                deep.clone(),
                detail,
                long_name.len() <= MAX_SITE_FILE + ":12".len(),
            ),
            (
                true,
                format!(
                    r"winit-0.30.13\{}\windows\platform_impl\windows\event_loop\runner.rs:12",
                    sanitize::ELLIPSIS
                ),
                format!(r"panic: x (at {deep})"),
                true,
            )
        );
    }

    /// A control character in the place's file is escaped: the detail stays one line.
    #[test]
    fn a_control_character_in_the_place_is_escaped() {
        let shown = shown_at("crates\\perfy\\src\\a\nb.rs");
        assert_eq!(shown, r"crates\perfy\src\a\u{a}b.rs:12");
    }

    /// A long panic message (a failed assertion that prints its operands) is cut before the place, so that the
    /// 300-byte detail still ends with the place, even one of the longest size with the largest line number.
    #[test]
    fn a_long_panic_message_keeps_the_place_in_the_detail() {
        let at = PanicSite {
            file: format!(r"crates\perfy\{}.rs", "p".repeat(MAX_SITE_FILE)),
            line: u32::MAX,
        }
        .shown();
        let shown = text(
            Stage::Running,
            End::Panic {
                message: "x".repeat(2_000),
                origin: Origin::Perfy,
                at: Some(at.clone()),
            },
        );
        let detail = shown
            .rsplit("Technical detail: ")
            .next()
            .unwrap_or_default();
        assert!(
            detail.len() <= MAX_DETAIL
                && detail.ends_with(&format!("{} (at {at})", sanitize::ELLIPSIS)),
            "{detail}"
        );
    }

    /// The box says that the service keeps recording only while it has a process; stopped (or not installed), the box
    /// says that nothing is recorded and how to start it, in the words of the window's connection notice; without an
    /// answer it says nothing about the service (global rule: every promise of a text true in the code).
    #[test]
    fn the_service_sentence_follows_the_services_state() {
        let paragraphs = |service: Service| {
            let text = notice(
                Stage::Application,
                &failed(Part::Application, "x"),
                Situation::local(service),
                &redaction(),
            )
            .text;
            text.split("\n\n").map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(
            [
                paragraphs(Service::Running),
                paragraphs(Service::NotRunning),
                paragraphs(Service::Unknown),
            ],
            [
                vec![
                    "The Perfy window could not start.".to_owned(),
                    "Open Perfy again from the Start menu.".to_owned(),
                    "Perfy's service does not need the window: it will keep recording in the background."
                        .to_owned(),
                    "Technical detail: x".to_owned(),
                ],
                vec![
                    "The Perfy window could not start.".to_owned(),
                    "Open Perfy again from the Start menu.".to_owned(),
                    "The Perfy service is not running, so nothing is being recorded. Start it in Services (service \
                     \"Perfy\") or restart the computer."
                        .to_owned(),
                    "Technical detail: x".to_owned(),
                ],
                vec![
                    "The Perfy window could not start.".to_owned(),
                    "Open Perfy again from the Start menu.".to_owned(),
                    "Technical detail: x".to_owned(),
                ],
            ]
        );
    }

    /// The SCM's answer: a process is a running service; none is a stopped or missing one; an error is no answer.
    #[test]
    fn the_scm_answer_gives_the_services_state() {
        assert_eq!(
            [
                Service::from_answer::<String>(Ok(Some(4242))),
                Service::from_answer::<String>(Ok(None)),
                Service::from_answer(Err("OpenSCManagerW: access denied".to_owned())),
            ],
            [Service::Running, Service::NotRunning, Service::Unknown]
        );
    }

    /// winit's errors carry the full path of its source file: a debug build's lies under the build account's
    /// profile, a release build's under the remapped `%CARGO_HOME%` (xtask `remap`). The box keeps the file from
    /// its crate's folder, the line and the system's message, and no folder above the crate's.
    #[test]
    fn the_detail_keeps_a_source_files_crate_part_and_no_folder_above_it() {
        let registry = r"\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\winit-0.30.13\src\platform_impl\windows";
        let debug = format!(
            r"window: os error at C:\Users\Ann{registry}\window.rs:1234: Access is denied. (os error 5)"
        );
        let release = format!(
            r"window: os error at %CARGO_HOME%{}/window.rs:77: Access is denied. (os error 5)",
            &registry[7..]
        );
        assert_eq!(
            [detail(&debug, &redaction()), detail(&release, &redaction())],
            [
                r"window: os error at winit-0.30.13\src\platform_impl\windows\window.rs:1234: Access is denied. (os error 5)",
                r"window: os error at winit-0.30.13\src\platform_impl\windows/window.rs:77: Access is denied. (os error 5)"
            ]
        );
    }

    /// A profile folder outside a source location is redacted; one whose name has a space keeps no part of the
    /// path in front of the source file.
    #[test]
    fn the_detail_names_no_profile_folder() {
        let shown = [
            detail(
                r"window: cannot load C:\Users\Ann Lee\AppData\x.dll: denied",
                &redaction(),
            ),
            detail(
                r"window: os error at C:\Users\Ann Lee\.cargo\winit\src\window.rs:9: denied",
                &redaction(),
            ),
        ];
        assert_eq!(
            shown,
            [
                r"window: cannot load %USERPROFILE%\AppData\x.dll: denied",
                "window: os error at %USERPROFILE% window.rs:9: denied"
            ]
        );
    }

    /// The detail is one line of at most MAX_DETAIL bytes: line breaks and other controls of a driver's message are
    /// escaped, and a long message (a shader compiler's log) is cut with an ellipsis.
    #[test]
    fn the_detail_is_one_bounded_line() {
        let long = format!("OpenGL: shader log:\r\n{}", "x".repeat(2_000));
        let shown = detail(&long, &redaction());
        assert!(
            shown.len() <= MAX_DETAIL
                && shown.ends_with(sanitize::ELLIPSIS)
                && shown.starts_with(r"OpenGL: shader log:\u{d}\u{a}xxx")
                && !shown.chars().any(char::is_control),
            "{shown}"
        );
    }

    /// Every kind of eframe's error gets the part that failed and the words that name it; only OpenGL's kinds are
    /// the graphics.
    #[test]
    fn each_kind_of_error_names_the_part_that_failed() {
        let kinds = [
            Kind::AppCreation,
            Kind::Winit,
            Kind::WinitEventLoop,
            Kind::Glutin,
            Kind::NoGlutinConfigsWindow,
            Kind::NoGlutinConfigs,
            Kind::OpenGl,
        ];
        let labels: Vec<(Part, String)> = kinds
            .into_iter()
            .map(|kind| {
                let f = label(kind, "inner ");
                (f.part, f.text)
            })
            .collect();
        let expected = [
            (Part::Application, "inner"),
            (Part::Window, "window: inner"),
            (Part::Window, "window events: inner"),
            (Part::Graphics, "OpenGL: inner"),
            (Part::Window, "window: inner"),
            (Part::Graphics, "OpenGL setup: inner"),
            (Part::Graphics, "inner"),
        ]
        .map(|(part, text)| (part, text.to_owned()));
        assert_eq!(labels, expected);
    }

    /// The errors that a test can build get their part and words: egui_glow's painter (whose text starts with
    /// "OpenGL: "), the application creator, and a `NoGlutinConfigs` whose source is not winit's (the display or the
    /// pixel-format search).
    #[test]
    fn the_reasons_name_the_part_that_failed() {
        let painter = eframe::Error::OpenGL(eframe::egui_glow::PainterError::from(
            "egui_glow requires opengl 2.0+. ".to_owned(),
        ));
        let app = eframe::Error::AppCreation("cannot start the data thread: denied".into());
        let setup = eframe::Error::NoGlutinConfigs(
            Default::default(),
            Box::new(std::io::Error::other("no pixel format")),
        );
        assert_eq!(
            [reason(&painter), reason(&app), reason(&setup)],
            [
                failed(Part::Graphics, "OpenGL: egui_glow requires opengl 2.0+."),
                failed(Part::Application, "cannot start the data thread: denied"),
                failed(Part::Graphics, "OpenGL setup: no pixel format"),
            ]
        );
    }

    /// An error's source is matched by the type its variant carries, which a test can check with a variant whose
    /// type it can build (winit's `OsError` it cannot).
    #[test]
    fn a_source_is_matched_by_the_type_of_its_variant() {
        let painter = eframe::egui_glow::PainterError::from("x".to_owned());
        let other = std::io::Error::other("x");
        assert_eq!(
            [
                is_source(eframe::Error::OpenGL, &painter),
                is_source(eframe::Error::OpenGL, &other),
            ],
            [true, false]
        );
    }

    /// How far the window got follows eframe's call of the application creator: the application while it runs and
    /// after its error or panic (the window could not start), running once it returned the application (the window
    /// stopped).
    #[test]
    fn the_stage_follows_the_application_creator() {
        let (failed, panicked, created) = (
            Cell::new(Stage::Renderer),
            Cell::new(Stage::Renderer),
            Cell::new(Stage::Renderer),
        );
        let results = [
            creating(&failed, || Err("cannot start the data thread".to_owned())),
            creating(&created, || Ok(())),
        ];
        record_panics();
        let end = unlocated(run_guarded(|| {
            creating(&panicked, || panic!("in App::new"))
        }));
        assert_eq!(
            ([failed.get(), panicked.get(), created.get()], results, end),
            (
                [Stage::Application, Stage::Application, Stage::Running],
                [Err("cannot start the data thread".to_owned()), Ok(())],
                End::Panic {
                    message: "in App::new".to_owned(),
                    origin: Origin::Perfy,
                    at: None
                }
            )
        );
    }

    /// The run's three ends: a closed window, an error and a panic, which is caught.
    #[test]
    fn the_guarded_run_reports_a_closed_window_an_error_and_a_panic() {
        record_panics();
        let ends = [
            run_guarded(|| Ok(())),
            run_guarded(|| {
                Err(eframe::Error::AppCreation(
                    "cannot start the data thread: denied".into(),
                ))
            }),
            unlocated(run_guarded(|| panic!("swap failed"))),
            unlocated(run_guarded(|| std::panic::panic_any(7_u8))),
        ];
        assert_eq!(
            ends,
            [
                End::Closed,
                failure(Part::Application, "cannot start the data thread: denied"),
                End::Panic {
                    message: "swap failed".to_owned(),
                    origin: Origin::Perfy,
                    at: None
                },
                End::Panic {
                    message: "no message".to_owned(),
                    origin: Origin::Perfy,
                    at: None
                },
            ]
        );
    }

    struct Blank;

    impl eframe::App for Blank {
        fn ui(&mut self, _: &mut egui::Ui, _: &mut eframe::Frame) {}
    }

    fn blank(_: &eframe::CreationContext<'_>) -> Result<Box<dyn eframe::App>, String> {
        Ok(Box::new(Blank))
    }

    /// eframe's call of the application creator, as `run_native` makes it once the renderer has started.
    fn call(creator: eframe::AppCreator<'_>) -> eframe::Result<Box<dyn eframe::App + '_>> {
        creator(&eframe::CreationContext::_new_kittest(
            egui::Context::default(),
        ))
        .map_err(eframe::Error::AppCreation)
    }

    fn graphics_error() -> eframe::Error {
        eframe::Error::OpenGL(eframe::egui_glow::PainterError::from(
            "egui_glow requires opengl 2.0+.".to_owned(),
        ))
    }

    /// The window's run with stand-ins for eframe's run: the box's first line follows how far the run got before
    /// it failed, through the creator that `run_window` gives it.
    #[test]
    fn the_run_says_where_the_window_failed() {
        let first = |result: Result<(), RunError>| {
            let text = result.unwrap_err().notice.expect("a box").text;
            first_line(&text).to_owned()
        };
        let lines = [
            first(run_window(
                |_| Err(graphics_error()),
                blank,
                local,
                &redaction(),
            )),
            first(run_window(
                |creator| call(creator).map(drop),
                |_| Err("cannot start the data thread: denied".to_owned()),
                local,
                &redaction(),
            )),
            first(run_window(
                |creator| {
                    let _app = call(creator)?;
                    Err(graphics_error())
                },
                blank,
                local,
                &redaction(),
            )),
            first(run_window(
                |creator| {
                    let _app = call(creator)?;
                    panic!("in App::ui")
                },
                blank,
                local,
                &redaction(),
            )),
        ];
        assert_eq!(
            lines,
            [
                "The Perfy window cannot open: it needs OpenGL 2 or newer, a graphics feature that normally comes with \
                 the graphics card's driver. Windows has only an older version here.",
                "The Perfy window could not start.",
                "The Perfy window stopped.",
                "The Perfy window stopped.",
            ]
        );
    }

    /// Review of item 266: `run_window` installs the panic hook itself (`perfy.exe`'s `main` no longer has to), so
    /// a panic after a window's run is located without any other call of `record_panics` in the process (nextest
    /// runs each test in a process of its own); without the hook it would be `Origin::Other`.
    #[test]
    fn a_window_run_installs_the_panic_hook() {
        let closed = run_window(
            |creator| call(creator).map(drop),
            blank,
            local,
            &redaction(),
        );
        let end = unlocated(run_guarded(|| panic!("in App::ui")));
        assert_eq!(
            (closed, end),
            (
                Ok(()),
                End::Panic {
                    message: "in App::ui".to_owned(),
                    origin: Origin::Perfy,
                    at: None
                }
            )
        );
    }

    /// A window that ran and was closed ends without a box, and the service is not asked.
    #[test]
    fn a_window_closed_after_its_run_asks_nothing() {
        let asked = Cell::new(false);
        let result = run_window(
            |creator| call(creator).map(drop),
            blank,
            || {
                asked.set(true);
                local()
            },
            &redaction(),
        );
        assert_eq!((result, asked.get()), (Ok(()), false));
    }

    fn with_box() -> RunError {
        RunError {
            message: "OpenGL: egui_glow requires opengl 2.0+.".to_owned(),
            notice: Some(Notice {
                caption: CAPTION,
                text: "The Perfy window could not start.".to_owned(),
            }),
        }
    }

    /// `perfy.exe`'s answer to a failure that carries a box: its line on standard error, then the box, once.
    #[test]
    fn a_failure_with_a_box_writes_its_line_and_shows_the_box() {
        let mut err = Vec::new();
        let mut shown = Vec::new();
        report(&with_box(), &mut err, |notice| {
            shown.push(notice.clone());
            Ok(true)
        });
        assert_eq!(
            (String::from_utf8(err).unwrap(), shown),
            (
                "perfy: the window failed: OpenGL: egui_glow requires opengl 2.0+.\n".to_owned(),
                vec![with_box().notice.unwrap()]
            )
        );
    }

    const OVERRIDE_REFUSAL: &str = "GLUTIN_WGL_OPENGL_DLL is set; remove it to open the window";

    /// What `report` writes and shows for `error`: the lines on standard error and the boxes passed to `show`.
    fn reported(error: &RunError) -> (String, Vec<Notice>) {
        let mut err = Vec::new();
        let mut shown = Vec::new();
        report(error, &mut err, |notice| {
            shown.push(notice.clone());
            Ok(true)
        });
        (String::from_utf8(err).unwrap(), shown)
    }

    /// The OpenGL library override's refusal in a process with standard error (a terminal, a script, `tests/cli.rs`):
    /// its line alone, no box. A release build's `--pipe` refusal has none either.
    #[test]
    fn a_refusal_before_eframe_with_standard_error_writes_its_line_and_shows_no_box() {
        let line = format!("perfy: the window failed: {OVERRIDE_REFUSAL}\n");
        assert_eq!(
            [
                reported(&override_refusal(OVERRIDE_REFUSAL.to_owned(), true)),
                reported(&RunError::from(OVERRIDE_REFUSAL.to_owned())),
            ],
            [(line.clone(), vec![]), (line, vec![])]
        );
    }

    /// Without standard error (a Start-menu start), the refusal writes its line and shows the box that names the
    /// variable and how to remove it.
    #[test]
    fn a_refusal_of_the_opengl_override_without_standard_error_shows_its_box() {
        assert_eq!(
            reported(&override_refusal(OVERRIDE_REFUSAL.to_owned(), false)),
            (
                format!("perfy: the window failed: {OVERRIDE_REFUSAL}\n"),
                vec![override_notice()]
            )
        );
    }

    /// The box of the refusal: what is refused and why, the steps in Windows' Environment Variables dialog for a
    /// user variable and for a system variable, and the Start menu's Perfy.
    #[test]
    fn the_opengl_override_box_says_how_to_remove_the_variable() {
        assert_eq!(
            override_notice(),
            Notice {
                caption: "Perfy",
                text: "The Perfy window cannot open, because the environment variable GLUTIN_WGL_OPENGL_DLL is \
                       set. It would choose the graphics (OpenGL) library that the window loads, so Perfy does not \
                       open the window while it is set.\n\n\
                       To remove it, search the Start menu for \"Edit environment variables for your account\" and \
                       open it, select GLUTIN_WGL_OPENGL_DLL under \"User variables\", click Delete, then OK.\n\n\
                       If GLUTIN_WGL_OPENGL_DLL is listed under \"System variables\" instead, delete it there with an \
                       administrator account: search the Start menu for \"Edit the system environment variables\", \
                       click \"Environment Variables\", select it under \"System variables\", click Delete, then OK.\n\n\
                       Then open Perfy again from the Start menu."
                    .to_owned()
            }
        );
    }

    /// Review of item 266: `ui::run`'s check of the environment gives the override's box only without standard
    /// error, and passes when the variable is not set.
    #[test]
    fn the_environment_check_shows_the_override_box_only_without_standard_error() {
        let notice = |set, std_error| {
            crate::ui::check_environment(set, std_error)
                .err()
                .map(|e| (e.message, e.notice.is_some()))
        };
        assert_eq!(
            [
                notice(true, false),
                notice(true, true),
                notice(false, false)
            ],
            [
                Some((OVERRIDE_REFUSAL.to_owned(), true)),
                Some((OVERRIDE_REFUSAL.to_owned(), false)),
                None
            ]
        );
    }

    /// The test process has standard error (nextest captures it through a pipe): the refusal of a test run, like
    /// `tests/cli.rs`'s, carries no box.
    #[test]
    fn os_a_test_process_has_standard_error() {
        assert!(has_std_error());
    }

    /// A box that fails adds its own line after the failure's.
    #[test]
    fn a_box_that_fails_adds_its_own_line() {
        let mut err = Vec::new();
        report(&with_box(), &mut err, |_| {
            Err("MessageBoxW: Access is denied. (Windows error 5)".to_owned())
        });
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "perfy: the window failed: OpenGL: egui_glow requires opengl 2.0+.\n\
             perfy: the message box failed: MessageBoxW: Access is denied. (Windows error 5)\n"
        );
    }

    /// The texts send the user to the Start menu's Perfy: the installer's shortcut has that name.
    #[test]
    fn the_texts_name_the_installers_start_menu_shortcut() {
        let wxs = include_str!("../../../../installer/perfy.wxs");
        assert!(
            wxs.contains(&format!(
                "<Shortcut Id=\"PerfyStartMenu\" Name=\"{SHORTCUT}\""
            )),
            "the Start-menu shortcut of installer/perfy.wxs"
        );
        for stage in [Stage::Renderer, Stage::Application, Stage::Running] {
            for part in [
                Part::Graphics,
                Part::Window,
                Part::Application,
                Part::Unknown,
            ] {
                let text = notice(stage, &failed(part, "x"), local(), &redaction()).text;
                assert!(
                    text.to_lowercase().contains(&format!(
                        "open {} again from the start menu",
                        SHORTCUT.to_lowercase()
                    )),
                    "{text}"
                );
            }
        }
        let refused = override_notice().text;
        assert!(
            refused.contains(&format!("Then open {SHORTCUT} again from the Start menu.")),
            "{refused}"
        );
    }
}
