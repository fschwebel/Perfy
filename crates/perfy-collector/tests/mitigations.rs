//! SG2-16 (SG2 B2-F01): the collector applies its process mitigation set first in `main`, in every mode. The
//! console host is started as a child process and its policies are read back with `GetProcessMitigationPolicy`
//! through the child's handle while it serves its pipe.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Host, WAIT, cli};
use perfy_win::process::{COLLECTOR_MITIGATIONS, Mitigation, flags_of};

#[test]
fn os_the_console_host_runs_with_the_collector_mitigations() {
    let mut host = Host::start("mitigations");
    for &m in COLLECTOR_MITIGATIONS {
        let flags = flags_of(&host.child, m).expect("GetProcessMitigationPolicy");
        assert_eq!(
            flags & m.flags(),
            m.flags(),
            "{}: {flags:#x} lacks the bits {:#x}",
            m.name(),
            m.flags()
        );
    }
    // The collector imports gdi32 (the D3DKMT GPU queries go through Win32k): Win32k stays enabled.
    let win32k = Mitigation::DisableWin32kSystemCalls;
    assert_eq!(
        flags_of(&host.child, win32k).expect("read") & win32k.flags(),
        0
    );
    // The host works under them: a client request is answered.
    std::thread::sleep(WAIT / 10);
    let status = cli(&host, &["status"]);
    assert!(status.contains("state running"), "{status}");
    host.stop();
}
