//! A stand-in for the PresentMon console executable in non-elevated tests (M8): it takes PresentMon's
//! arguments and writes rows in PresentMon's format (2.5.1 and 2.6.0; byte-order mark, UTF-16LE, CRLF, the
//! captured header) to its standard output, so the supervisor's job, limits and kill can be tested without ETW or the
//! pinned executable. Never shipped (not in any MSI or release list); the standard library only.
//!
//! `--fake <mode>` selects the behaviour:
//!
//! - `frames` (default): a 60 Hz frame of the `--process_id` target every 16 ms, until killed;
//! - `foreign`: the same, for another process ID;
//! - `exit`: ten frames, then exit code 3;
//! - `flood`: output as fast as the pipe takes it;
//! - `silent`: no output, sleeps until killed;
//! - `child`: tries to start `cmd.exe` and writes `child-started` or `child-refused` to the standard error,
//!   then behaves like `frames`;
//! - `paced`: frames of the target at `--fps <n>` (default 60), each row written and flushed on its own when it
//!   is due, until killed (the frame-capture CPU benchmark).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![forbid(unsafe_code)]

use std::io::Write;
use std::time::Duration;

const HEADER: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,AllowsTearing,PresentMode,TimeInQPC,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,MsRenderPresentLatency,MsUntilDisplayed,CPUStartQPC,MsBetweenAppStart,MsCPUBusy,MsCPUWait,MsGPULatency,MsGPUTime,MsGPUBusy,MsGPUWait,MsAnimationError,AnimationTime,MsFlipDelay,MsAllInputToPhotonLatency,MsClickToPhotonLatency";

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn row(pid: u32, n: u64) -> String {
    let qpc = 1_000_000 + n * 166_667;
    format!(
        "game.exe,{pid},0x1,DXGI,1,0,0,Hardware: Independent Flip,{qpc},NA,16.66700000000000,16.66700000000000,0.10000000000000,9.00000000000000,12.0000,{qpc},16.6670,6.0000,10.6670,0.5000,9.0000,9.0000,7.6670,0.0000,1.0000,NA,NA,NA\r\n"
    )
}

/// A frame of a `fps` frame rate (times in ms with PresentMon's digits).
fn paced_row(pid: u32, n: u64, fps: u32) -> String {
    let ms = 1000.0 / f64::from(fps);
    let qpc = 1_000_000 + n * (10_000_000 / u64::from(fps.max(1)));
    format!(
        "game.exe,{pid},0x1,DXGI,0,0,1,Hardware: Independent Flip,{qpc},NA,{ms:.14},{ms:.14},0.10000000000000,{:.14},{:.4},{qpc},{ms:.4},{:.4},{:.4},0.5000,{:.4},{:.4},{:.4},0.0000,1.0000,NA,NA,NA\r\n",
        ms * 0.6,
        ms * 1.5,
        ms * 0.4,
        ms * 0.6,
        ms * 0.7,
        ms * 0.7,
        ms * 0.3,
    )
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let Some(pid) = value("--process_id").and_then(|p| p.parse::<u32>().ok()) else {
        eprintln!("fake presentmon: --process_id is required");
        std::process::exit(2);
    };
    let mode = value("--fake").unwrap_or_else(|| "frames".to_owned());
    let mut out = std::io::stdout().lock();
    let mut write = |bytes: &[u8]| {
        if out.write_all(bytes).and_then(|()| out.flush()).is_err() {
            std::process::exit(0);
        }
    };
    if mode == "silent" {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    if mode == "child" {
        let started = std::process::Command::new(r"C:\Windows\System32\cmd.exe")
            .args(["/d", "/c", "exit 0"])
            .status()
            .is_ok();
        eprintln!(
            "{}",
            if started {
                "child-started"
            } else {
                "child-refused"
            }
        );
    }
    let mut head = vec![0xFF, 0xFE];
    head.extend(utf16(&format!("{HEADER}\r\n")));
    write(&head);
    if mode == "flood" {
        let junk = utf16(&"x,".repeat(4000));
        loop {
            write(&junk);
        }
    }
    if mode == "paced" {
        let fps = value("--fps")
            .and_then(|f| f.parse::<u32>().ok())
            .unwrap_or(60)
            .clamp(1, 2000);
        let start = std::time::Instant::now();
        let mut n = 0u64;
        loop {
            let due = (start.elapsed().as_secs_f64() * f64::from(fps)) as u64;
            while n < due {
                write(&utf16(&paced_row(pid, n, fps)));
                n += 1;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let target = if mode == "foreign" {
        pid.wrapping_add(1)
    } else {
        pid
    };
    for n in 0.. {
        write(&utf16(&row(target, n)));
        if mode == "exit" && n == 9 {
            std::process::exit(3);
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}
