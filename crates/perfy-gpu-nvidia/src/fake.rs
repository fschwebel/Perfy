//! Test support: a private copy of the first-party fake `nvml.dll` (`examples/fake_nvml`), its script and counters.
//! Each [`Fake`] copies the built DLL into its own temporary folder, so every test has its own module and state.

use crate::monitor::{Monitor, Unavailable};
use perfy_testkit::TestDir;
use perfy_win::vendor::{self, VendorModule};
use std::ffi::c_int;

/// The fake of a current driver.
pub const CURRENT: &str = "perfy_fake_nvml";
/// The fake of an older driver (unversioned symbols only).
pub const OLD: &str = "perfy_fake_nvml_old";

type ScriptFn = unsafe extern "C" fn(*const u8, usize) -> c_int;
type CounterFn = unsafe extern "C" fn(u32) -> u32;

/// One loaded copy of a fake. Fields drop in order: the control module, then the folder.
pub struct Fake {
    ctl: VendorModule,
    path: String,
    _dir: TestDir,
}

/// The built fake `name`: `examples\<name>.dll` next to the `deps` folder of this test executable.
fn built(name: &str) -> std::path::PathBuf {
    let exe = std::env::current_exe().expect("test executable path");
    let profile = exe
        .parent()
        .and_then(|deps| deps.parent())
        .expect("target profile folder");
    let dll = profile.join("examples").join(format!("{name}.dll"));
    assert!(
        dll.is_file(),
        "{} is missing: the fakes are built with the examples (cargo nextest run builds them; else run \
         cargo build -p perfy-gpu-nvidia --examples)",
        dll.display()
    );
    dll
}

impl Fake {
    /// A private copy of fake `name` with `script` loaded.
    pub fn new(name: &str, script: &str) -> Fake {
        let dir = TestDir::new("nvml");
        let path = dir.join(&format!("{name}.dll"));
        std::fs::copy(built(name), &path).expect("copy the fake DLL");
        let path = path.to_str().expect("UTF-8 path").to_owned();
        let ctl = vendor::load_test_dll(&path).expect("load the fake DLL");
        let fake = Fake {
            ctl,
            path,
            _dir: dir,
        };
        fake.script(script);
        fake
    }

    /// The copy's path.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Replaces the script.
    pub fn script(&self, script: &str) {
        let f = self
            .ctl
            .proc_address(c"perfy_fake_nvml_script")
            .expect("control export");
        // SAFETY: the fake's control export has exactly this signature (examples/fake_nvml/main.rs).
        let f: ScriptFn =
            unsafe { std::mem::transmute::<*mut std::ffi::c_void, ScriptFn>(f.as_ptr()) };
        // SAFETY: the pointer and length describe the live `script` bytes.
        let r = unsafe { f(script.as_ptr(), script.len()) };
        assert_eq!(r, 0, "script refused");
    }

    /// Counter `which`: 0 successful inits, 1 shutdowns, 2 live initialisations, 3 device field reads.
    pub fn counter(&self, which: u32) -> u32 {
        let f = self
            .ctl
            .proc_address(c"perfy_fake_nvml_counter")
            .expect("control export");
        // SAFETY: the fake's control export has exactly this signature (examples/fake_nvml/main.rs).
        let f: CounterFn =
            unsafe { std::mem::transmute::<*mut std::ffi::c_void, CounterFn>(f.as_ptr()) };
        // SAFETY: the export takes a plain integer.
        unsafe { f(which) }
    }

    /// Opens a session on the copy (the loader's test path).
    pub fn open(&self) -> Result<Monitor, Unavailable> {
        Monitor::open_test(&self.path)
    }
}
