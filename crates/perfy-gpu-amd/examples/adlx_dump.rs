//! M0b.6 capability dump (`docs/design/sensors.md` §13 item 4): run once as the user, never elevated.
//!
//! usage: `adlx_dump [--out <new file>]` (default: standard output). Exit code 0 also when ADLX is
//! missing or refused (the document says why); 1 on a usage or write error.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![forbid(unsafe_code)]

use perfy_gpu_amd::dump::{self, Options};
use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    // First, before any library can load: no loader dialog (item 414), then the DLL search limited to System32
    // (security-architecture §3).
    perfy_win::errormode::turn_off_dialogs();
    if let Err(e) = perfy_win::dll::restrict_dll_search_to_system32() {
        eprintln!("adlx_dump: cannot restrict the DLL search path: {e}");
        return ExitCode::FAILURE;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = match args.as_slice() {
        [] => None,
        [flag, path] if flag == "--out" => Some(path.clone()),
        _ => {
            eprintln!("usage: adlx_dump [--out <new file>]");
            return ExitCode::FAILURE;
        }
    };
    let opts = match Options::for_this_process() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("adlx_dump: {e}");
            return ExitCode::FAILURE;
        }
    };
    let text = dump::run(&opts).render();
    let written = match out {
        None => std::io::stdout().write_all(text.as_bytes()),
        Some(path) => {
            std::fs::File::create_new(&path).and_then(|mut f| f.write_all(text.as_bytes()))
        }
    };
    match written {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("adlx_dump: cannot write the document: {e}");
            ExitCode::FAILURE
        }
    }
}
