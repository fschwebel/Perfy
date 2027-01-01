//! Pipe DACL tests with restricted tokens (testing.md §8, ipc.md §10 T1-T3), in the default tier: the test
//! process impersonates tokens derived from its own (`CreateRestrictedToken` or a lowered integrity level +
//! `ImpersonateLoggedOnUser`), which needs no privilege.
//!
//! The UI-pipe descriptor is built with the test's own SID as reader and as owner (a non-elevated process
//! cannot make `NT SERVICE\Perfy` the owner); its DACL is the production one.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use perfy_ipc::name::test_name;
use perfy_ipc::sddl::{PERFY_SERVICE, console_host, ui_pipe};
use perfy_win::pipe::{CLIENT_ACCESS, LOCAL_PREFIX, Pipe, ServerOptions};
use perfy_win::sddl::SecurityDescriptor;
use perfy_win::token::{INTERACTIVE, Token, process_user_sid};
use std::time::Duration;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

fn options(first_instance: bool) -> ServerOptions {
    ServerOptions {
        first_instance,
        max_instances: 4,
        out_buffer: 4096,
        in_buffer: 4096,
    }
}

/// A server instance of a fresh name with `sddl`; returns the name and the instance.
fn serve(sddl: &str) -> (String, Pipe) {
    let name = test_name();
    let mut sd = SecurityDescriptor::from_sddl(sddl).expect("sddl");
    let pipe = Pipe::create_server(&name, Some(&mut sd), &options(true)).expect("server");
    (name, pipe)
}

fn me() -> String {
    process_user_sid().expect("user")
}

fn ui_sddl() -> String {
    let me = me();
    // Owner = the test's user (the only owner a non-elevated process can set); full control stays with the
    // service SID as in production, so the test's user holds the client mask only.
    ui_pipe(&me, &[&me]).expect("sddl").replacen(
        &format!("(A;;FA;;;{me})"),
        &format!("(A;;FA;;;{PERFY_SERVICE})"),
        1,
    )
}

fn open(name: &str, access: u32) -> perfy_win::Result<Pipe> {
    Pipe::open_path(
        &format!("{LOCAL_PREFIX}{name}"),
        access,
        Duration::from_secs(1),
    )
}

/// Opens `name` with `access` while impersonating `token`.
fn open_as(token: &Token, name: &str, access: u32) -> perfy_win::Result<Pipe> {
    let _as = token.impersonate().expect("impersonate");
    open(name, access)
}

/// T1: a non-reader (user SID and INTERACTIVE deny-only) is denied, on the UI pipe and on a console-host
/// pipe.
#[test]
fn os_t1_a_non_reader_is_denied() {
    let me = me();
    let non_reader = Token::process()
        .and_then(|t| t.restricted(&[&me, INTERACTIVE]))
        .expect("restricted token");
    for sddl in [ui_sddl(), console_host(&me).expect("sddl")] {
        let (name, _server) = serve(&sddl);
        let e = open_as(&non_reader, &name, CLIENT_ACCESS)
            .err()
            .expect("denied");
        assert!(e.is_access_denied(), "{sddl}: {e}");
        open(&name, CLIENT_ACCESS).expect("the reader itself is allowed");
    }
}

/// T2: the reader with the explicit mask is allowed; GENERIC_WRITE is denied; adding an instance
/// (`CreateNamedPipe` on the name) is denied.
#[test]
fn os_t2_a_reader_gets_the_client_mask_only() {
    let (name, _server) = serve(&ui_sddl());
    let pipe = open(&name, CLIENT_ACCESS).expect("reader with GENERIC_READ | FILE_WRITE_DATA");
    drop(pipe);
    let e = open(&name, GENERIC_READ | GENERIC_WRITE)
        .err()
        .expect("GENERIC_WRITE");
    assert!(e.is_access_denied(), "{e}");
    let mut sd = SecurityDescriptor::from_sddl(&ui_sddl()).expect("sddl");
    let e = Pipe::create_server(&name, Some(&mut sd), &options(false))
        .err()
        .expect("extra instance");
    assert!(e.is_access_denied(), "{e}");
}

/// T3: a low-integrity program of the reader is denied whatever access it asks for: an open that only reads, or
/// asks for no data access at all, would hold one of the connections. The reader at its normal level gets each of
/// them, so the mandatory label alone makes the difference.
#[test]
fn os_t3_low_integrity_is_denied() {
    let low = Token::process()
        .and_then(|t| t.low_integrity())
        .expect("low token");
    for sddl in [ui_sddl(), console_host(&me()).expect("sddl")] {
        for (what, access) in [
            ("read and write", CLIENT_ACCESS),
            ("read only", GENERIC_READ),
            ("attributes only", 0),
        ] {
            let (name, _server) = serve(&sddl);
            let Err(e) = open_as(&low, &name, access) else {
                panic!("{what}: a low-integrity open of {sddl} succeeded");
            };
            assert!(e.is_access_denied(), "{what}, {sddl}: {e}");
            open(&name, access).unwrap_or_else(|e| panic!("{what}, the reader, {sddl}: {e}"));
        }
    }
}

/// A restricted squatter (another principal in effect) cannot add an instance to a console-host pipe.
#[test]
fn os_a_non_reader_cannot_add_an_instance() {
    let me = me();
    let (name, _server) = serve(&console_host(&me).expect("sddl"));
    let other = Token::process()
        .and_then(|t| t.restricted(&[&me, INTERACTIVE]))
        .expect("restricted token");
    let _as = other.impersonate().expect("impersonate");
    let e = Pipe::create_server(&name, None, &options(false))
        .err()
        .expect("denied");
    assert!(e.is_access_denied(), "{e}");
}
