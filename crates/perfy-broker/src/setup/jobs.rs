//! The custom actions' jobs (architecture.md §7.4): configure (first install, including the new product of a
//! major upgrade), the FrameTiming and Broker feature steps, unconfigure (real uninstall), purge and commit,
//! with the rollback twins.
//!
//! Every deferred job journals its steps in `HKLM\SOFTWARE\Perfy\Setup` (value `Journal`, one
//! `<action>:<step>[:<argument>]` entry per step, written before a file step and after a membership change
//! that really happened, which is undone at once if its entry cannot be written), so its rollback twin undoes
//! exactly what this transaction did and nothing that existed before (TM-51, SG2-24). A commit action clears the journal. Rollback twins never fail: what they
//! cannot undo safely is left in place and logged.

use super::data::{self, Data};
use super::helpers;
use super::plan::{
    self, ADMINISTRATORS, Expected, GROUP_LOG, GROUP_MONITOR, JOURNAL_VALUE, READER_VALUE, Record,
    SERVICE, SERVICE_SID, SETUP_SUBKEY,
};
use super::system::System;
use super::tree::{self, Names, Trust};
use perfy_win::account::SID_TYPE_USER;
use perfy_win::regsetup::{self, Hive};
use std::path::PathBuf;

/// Where the jobs act. Production: [`Ctx::production`]; tests: a scratch root, `HKEY_CURRENT_USER` and the
/// test trust.
pub struct Ctx<'a> {
    pub sys: &'a dyn System,
    pub names: &'a dyn Names,
    pub log: &'a dyn Fn(&str),
    pub hive: Hive,
    pub perfy_key: String,
    /// The descriptor of `perfy_key` and its `Setup` subkey ([`plan::key_sddl`] in production).
    pub key_sddl: String,
    pub root: PathBuf,
    pub trust: Trust,
    /// The values the setters must have passed (`root`, `install`).
    pub expected_root: String,
    pub expected_install: String,
    /// The folder of the broker's helper image and its check (R475-F8, [`helpers`]).
    pub helpers: PathBuf,
    pub helpers_check: helpers::FolderCheck,
}

impl<'a> Ctx<'a> {
    pub fn production(sys: &'a dyn System, names: &'a dyn Names, log: &'a dyn Fn(&str)) -> Ctx<'a> {
        Ctx {
            sys,
            names,
            log,
            hive: Hive::LocalMachine,
            perfy_key: plan::PERFY_KEY.to_owned(),
            key_sddl: plan::key_sddl(),
            root: tree::production_root(),
            trust: Trust::production(),
            expected_root: plan::PROGRAMDATA_ROOT.to_owned(),
            expected_install: plan::INSTALL_DIR.to_owned(),
            helpers: helpers::production_folder(),
            helpers_check: helpers::admin_only_folder,
        }
    }

    fn setup_key(&self) -> String {
        format!("{}\\{SETUP_SUBKEY}", self.perfy_key)
    }

    fn log(&self, text: &str) {
        (self.log)(text);
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// --- journal ---------------------------------------------------------------------------------------------

fn journal(ctx: &Ctx) -> Result<Vec<String>, String> {
    Ok(
        regsetup::read_strings(ctx.hive, &ctx.setup_key(), JOURNAL_VALUE)
            .map_err(err)?
            .unwrap_or_default(),
    )
}

fn journal_write(ctx: &Ctx, entries: &[String]) -> Result<(), String> {
    let key = regsetup::create_key(ctx.hive, &ctx.setup_key(), &ctx.key_sddl).map_err(err)?;
    if entries.is_empty() {
        regsetup::delete_value(&key, JOURNAL_VALUE).map_err(err)?;
        return Ok(());
    }
    regsetup::set_multi(&key, JOURNAL_VALUE, entries).map_err(err)
}

/// Deletes the `Setup` subkey (absent is fine); a failure is logged, never fatal.
fn journal_clear(ctx: &Ctx) {
    if let Err(e) = regsetup::delete_tree(ctx.hive, &ctx.setup_key()) {
        ctx.log(&format!("cannot delete the journal key: {e}"));
    }
}

fn journal_append(ctx: &Ctx, action: &str, step: &str) -> Result<(), String> {
    let mut entries = journal(ctx)?;
    entries.push(format!("{action}:{step}"));
    journal_write(ctx, &entries)
}

/// Journals a group-membership change that has just happened. The change comes first because only its result
/// tells whether it happened (a membership that existed before is never journaled, so never undone); if the
/// journal cannot be written, the change is undone here before the job fails, so the rollback twin, which
/// finds no entry, leaves nothing unrecorded behind (C2-F06).
fn journal_change(
    ctx: &Ctx,
    action: &str,
    step: &str,
    undo: impl FnOnce() -> Result<bool, String>,
) -> Result<(), String> {
    let Err(e) = journal_append(ctx, action, step) else {
        return Ok(());
    };
    match undo() {
        Ok(_) => ctx.log(&format!("cannot journal {step}; the change was undone")),
        Err(u) => ctx.log(&format!(
            "cannot journal {step}, and undoing the change failed: {u}"
        )),
    }
    Err(format!("cannot journal {step}: {e}"))
}

/// Removes and returns the steps of `action` (without the prefix), oldest first. Creates nothing: with no
/// journal it returns nothing, and when no other action's steps remain it deletes the `Setup` subkey, which
/// only ever holds this transaction's journal (C2-F01).
fn journal_take(ctx: &Ctx, action: &str) -> Vec<String> {
    let entries = match regsetup::read_strings(ctx.hive, &ctx.setup_key(), JOURNAL_VALUE) {
        Ok(Some(e)) => e,
        Ok(None) => {
            journal_clear(ctx);
            return Vec::new();
        }
        Err(e) => {
            ctx.log(&format!("rollback cannot read the journal: {e}"));
            return Vec::new();
        }
    };
    let prefix = format!("{action}:");
    let (mine, rest): (Vec<String>, Vec<String>) =
        entries.into_iter().partition(|e| e.starts_with(&prefix));
    if rest.is_empty() {
        journal_clear(ctx);
    } else if let Err(e) = journal_write(ctx, &rest) {
        ctx.log(&format!("rollback cannot rewrite the journal: {e}"));
    }
    mine.into_iter()
        .map(|e| e[prefix.len()..].to_owned())
        .collect()
}

// --- reader -------------------------------------------------------------------------------------------------

/// The largest `ReaderSid` value a job journals, in bytes: 4 readers of the longest S-1-5-21 shape (55 units
/// each with its NUL) take under 500, and the whole value, hex-encoded, must leave the journal far below the
/// 64 KiB that `read_strings` reads back.
const MAX_READER_BYTES: usize = 2048;

/// The most readers the collector accepts (`perfy_collector::service::MAX_READERS`).
const MAX_STORED_READERS: usize = 4;

/// `ReaderSid` as stored, with what makes its key unsafe to keep it from ([`stored_reader_value`]).
struct StoredReader {
    value: Option<regsetup::RawValue>,
    /// Why another trustee than `Trust::admins` could have written the value (the key's owner is not one of them,
    /// or another trustee holds a write right on the key), or its descriptor is malformed; `None` for a key only
    /// they could write.
    foreign_writer: Option<String>,
}

/// `ReaderSid` as stored (`REG_SZ` from the installer, or a `REG_MULTI_SZ` list of up to 4 readers written by
/// an administrator; architecture.md §4), checked before any change: a string type, at most
/// [`MAX_READER_BYTES`]. The key's owner and DACL are read through the same handle and checked as the collector
/// checks them (`perfy_collector::service::settings_key`, R475b-1), because `configure` sets the key's DACL again
/// before the collector reads it: a value written while another trustee could write the key would otherwise be
/// kept and then trusted.
fn stored_reader_value(ctx: &Ctx) -> Result<StoredReader, String> {
    let Some(read) =
        regsetup::read_value_and_descriptor(ctx.hive, &ctx.perfy_key, READER_VALUE).map_err(err)?
    else {
        return Ok(StoredReader {
            value: None,
            foreign_writer: None,
        });
    };
    let trusted: Vec<&str> = ctx.trust.admins.iter().map(String::as_str).collect();
    let foreign_writer = match perfy_win::secdesc::parse(&read.descriptor) {
        None => Some("malformed security descriptor".to_owned()),
        Some(d) => perfy_win::secdesc::key_writable_only_by(&d, &trusted)
            .err()
            .map(|problem| problem.to_string()),
    };
    let Some(value) = read.value else {
        return Ok(StoredReader {
            value: None,
            foreign_writer,
        });
    };
    if !value.is_string() {
        return Err(format!("{READER_VALUE} is not REG_SZ or REG_MULTI_SZ"));
    }
    if value.data.len() > MAX_READER_BYTES {
        return Err(format!(
            "{READER_VALUE} holds {} bytes, more than a list of readers ({MAX_READER_BYTES})",
            value.data.len()
        ));
    }
    Ok(StoredReader {
        value: Some(value),
        foreign_writer,
    })
}

/// The readers of a stored list, trimmed, blank entries skipped, as the collector reads the list
/// (`service::readers`): the readers an upgrade without READER_SID keeps.
fn stored_readers(value: &regsetup::RawValue) -> Result<Vec<String>, String> {
    Ok(value
        .strings()
        .map_err(err)?
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect())
}

/// The stored readers an upgrade without READER_SID keeps, refused as the collector would refuse them
/// (`service::readers`, R475b-1): none, more than [`MAX_STORED_READERS`], one listed twice, and any entry that
/// [`check_stored_reader`] refuses. Before, only the first entry was checked, so a list whose second entry is a
/// group was kept and the collector then refused to start. Returns the accounts for the log.
fn check_stored_readers(
    sys: &dyn System,
    readers: &[String],
    log: &dyn Fn(&str),
) -> Result<String, String> {
    if readers.is_empty() {
        return Err(
            "READER_SID is required on first install (it is kept from the installed version on upgrade)"
                .to_owned(),
        );
    }
    if readers.len() > MAX_STORED_READERS {
        return Err(format!(
            "the stored {READER_VALUE} lists {} readers, at most {MAX_STORED_READERS}",
            readers.len()
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut accounts = Vec::new();
    for sid in readers {
        if !seen.insert(sid.to_ascii_uppercase()) {
            return Err(format!("the stored reader {sid} is listed twice"));
        }
        accounts.push(format!("{sid} is {}", check_stored_reader(sys, sid, log)?));
    }
    Ok(accounts.join(", "))
}

/// A journal argument holding a value whole, `<type>:<data in hex>`, so a rollback restores a list of readers
/// with its type and every entry, blank ones included (BC-193).
fn encode_value(value: &regsetup::RawValue) -> String {
    let hex: String = value.data.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}:{hex}", value.kind)
}

/// The inverse of [`encode_value`]; `None` for anything else, including a type that is not a string type.
fn decode_value(text: &str) -> Option<regsetup::RawValue> {
    let (kind, hex) = text.split_once(':')?;
    if kind.is_empty()
        || !kind.bytes().all(|b| b.is_ascii_digit())
        || !hex.len().is_multiple_of(2)
        || !hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let data = hex
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let value = regsetup::RawValue {
        kind: kind.parse().ok()?,
        data,
    };
    value.is_string().then_some(value)
}

/// Rollback: writes back the reader value a job journaled; a malformed entry or a failed write is logged.
fn restore_reader(ctx: &Ctx, key: &regsetup::WriteKey, prev: &str) {
    let result = match decode_value(prev) {
        Some(value) => regsetup::set_value(key, READER_VALUE, &value).map_err(err),
        None => Err(format!("malformed journal entry {prev:?}")),
    };
    if let Err(e) = result {
        ctx.log(&format!("rollback cannot restore {READER_VALUE}: {e}"));
    }
}

/// The prefixes of a user account SID: a local or domain account (`S-1-5-21-`) and a Microsoft Entra ID account
/// (`S-1-12-1-`, the signed-in user of an Entra-joined PC; item 211, D-08). Both are followed by four
/// sub-authorities; well-known, service and group SIDs never have either prefix.
pub const READER_PREFIXES: [&str; 2] = ["S-1-5-21-", "S-1-12-1-"];

/// `S-1-5-21-<a>-<b>-<c>-<rid>` or `S-1-12-1-<a>-<b>-<c>-<d>`, each part a decimal 32-bit number without a leading
/// zero.
pub fn valid_reader_shape(sid: &str) -> bool {
    let Some(rest) = READER_PREFIXES.iter().find_map(|p| sid.strip_prefix(p)) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 10
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
                && p.parse::<u64>().is_ok_and(|v| v <= u64::from(u32::MAX))
        })
}

/// Validates the reader: shape, a user account (`SidTypeUser`), a profile on this machine; returns the
/// account for the log. Service, local-system and other well-known SIDs never have a reader shape.
pub fn validate_reader(sys: &dyn System, sid: &str) -> Result<String, String> {
    if !valid_reader_shape(sid) {
        return Err(format!(
            "READER_SID {sid:?} is not a local, domain or Microsoft Entra user SID (S-1-5-21-... or S-1-12-1-...)"
        ));
    }
    let account = sys
        .lookup_sid(sid)?
        .ok_or_else(|| format!("READER_SID {sid} does not resolve to an account"))?;
    if account.kind != SID_TYPE_USER {
        return Err(format!(
            "READER_SID {sid} ({}) is not a user account",
            account.display()
        ));
    }
    if !sys.has_profile(sid)? {
        return Err(format!(
            "READER_SID {sid} ({}) has no profile on this machine",
            account.display()
        ));
    }
    Ok(account.display())
}

/// The reader an upgrade without READER_SID keeps, checked as the collector reads it (R475-F5): the shape, and a SID
/// that resolves must be a user account (the collector refuses anything else, `service::readers`); a SID that does
/// not resolve, a failed lookup and a missing profile are warnings, because the collector accepts them (a domain or
/// Entra account may not resolve while the PC is offline, a deleted account's data stays readable by
/// administrators). Before, the full [`validate_reader`] ran on it, and an upgrade whose stored reader no longer
/// resolved failed with 1603 and rolled back, with no other reader to choose in the setup window. Returns the
/// account for the log, or what could not be checked.
pub fn check_stored_reader(
    sys: &dyn System,
    sid: &str,
    log: &dyn Fn(&str),
) -> Result<String, String> {
    if !valid_reader_shape(sid) {
        return Err(format!(
            "the stored reader {sid:?} is not a local, domain or Microsoft Entra user SID (S-1-5-21-... or S-1-12-1-...)"
        ));
    }
    let account = match sys.lookup_sid(sid) {
        Ok(Some(account)) if account.kind != SID_TYPE_USER => {
            return Err(format!(
                "the stored reader {sid} ({}) is not a user account",
                account.display()
            ));
        }
        Ok(Some(account)) => account.display(),
        Ok(None) => {
            log(&format!(
                "warning: the stored reader {sid} does not resolve to an account; it is kept"
            ));
            "an account that does not resolve".to_owned()
        }
        Err(e) => {
            log(&format!(
                "warning: the stored reader {sid} could not be looked up ({e}); it is kept"
            ));
            "an account that could not be looked up".to_owned()
        }
    };
    match sys.has_profile(sid) {
        Ok(true) => {}
        Ok(false) => log(&format!(
            "warning: the stored reader {sid} ({account}) has no profile on this machine; it is kept"
        )),
        Err(e) => log(&format!(
            "warning: the profile of the stored reader {sid} ({account}) could not be checked ({e}); it is kept"
        )),
    }
    Ok(account)
}

fn same_path(a: &str, b: &str) -> bool {
    a.trim_end_matches('\\')
        .eq_ignore_ascii_case(b.trim_end_matches('\\'))
}

fn check_paths(ctx: &Ctx, d: &Data, keys: &[&str]) -> Result<(), String> {
    for key in keys {
        let expected = match *key {
            "root" => &ctx.expected_root,
            _ => &ctx.expected_install,
        };
        if !same_path(d.get(key), expected) {
            return Err(format!(
                "CustomActionData {key}={:?} differs from the fixed layout {expected:?}",
                d.get(key)
            ));
        }
    }
    Ok(())
}

fn check_service(ctx: &Ctx, expected: &Expected) -> Result<(), String> {
    ctx.sys.set_failure_actions(expected.name)?;
    let got = ctx
        .sys
        .read_back(expected.name)?
        .ok_or_else(|| format!("service {} does not exist", expected.name))?;
    let problems = plan::settings_problems(&got, expected);
    if problems.is_empty() {
        ctx.log(&format!("service {} read back as designed", expected.name));
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

// --- configure ------------------------------------------------------------------------------------------------

const CONFIGURE: &str = "configure";

/// First install (and the new product of a major upgrade): reader, `HKLM\SOFTWARE\Perfy`, the data tree,
/// Performance Monitor Users, the collector's failure actions and the read-back of its configuration.
///
/// Reader (DEC-113): an empty READER_SID keeps `ReaderSid` as it is (a list included, every reader checked as the
/// collector reads it, [`check_stored_readers`]), and only from a key no other trustee could write (R475b-1); a
/// non-empty READER_SID (the command line, or the setup window's
/// signed-in user) is fully validated ([`validate_reader`]) and sets exactly that one reader as `REG_SZ`, whatever
/// is stored (a stored `REG_SZ` of exactly that reader is left untouched). A replaced value is journaled whole (type
/// and data), so the rollback restores a list of readers as it was (BC-193).
///
/// Data tree (485, R475-F6): `fresh=1` (the setup page's Start empty, `PERFY_START_EMPTY`) sets an existing tree
/// aside first ([`tree::set_aside`]), so the install starts with an empty history; empty keeps and reuses a trusted
/// tree, as before. Any other value is refused before any change.
pub fn configure(ctx: &Ctx, text: &str) -> Result<(), String> {
    let d = data::parse(text, &["root", "install", "reader", "fresh"])?;
    check_paths(ctx, &d, &["root", "install"])?;
    let fresh = match d.get("fresh") {
        "" => false,
        "1" => true,
        other => return Err(format!("CustomActionData fresh={other:?}")),
    };
    let StoredReader {
        value: stored_value,
        foreign_writer,
    } = stored_reader_value(ctx)?;
    let reader = match d.get("reader") {
        "" => {
            let readers = match &stored_value {
                Some(value) => stored_readers(value)?,
                None => Vec::new(),
            };
            if let (Some(why), false) = (&foreign_writer, readers.is_empty()) {
                return Err(format!(
                    "the stored {READER_VALUE} is not kept: the key {} could be written by others ({why}); give \
                     READER_SID to set the reader",
                    ctx.perfy_key
                ));
            }
            let accounts = check_stored_readers(ctx.sys, &readers, ctx.log)?;
            ctx.log(&format!("kept the stored readers: {accounts}"));
            None
        }
        given => {
            let account = validate_reader(ctx.sys, given)?;
            ctx.log(&format!("reader {given} is {account}"));
            Some(given)
        }
    };

    // In the package, WriteRegistryValues has already created the key (the shortcut's KeyPath value), so
    // `existed` is true there and the engine's own rollback removes the key; the rollback twin removes only
    // what this action adds (ReaderSid, the Setup subkey). A journal left by an earlier transaction that never
    // finished belongs to nobody now: it is deleted, not recreated.
    let existed = regsetup::open_key(ctx.hive, &ctx.perfy_key)
        .map_err(err)?
        .is_some();
    let key = regsetup::create_key(ctx.hive, &ctx.perfy_key, &ctx.key_sddl).map_err(err)?;
    regsetup::delete_tree(ctx.hive, &ctx.setup_key()).map_err(err)?;
    if !existed {
        journal_append(ctx, CONFIGURE, "key-created")?;
    }
    if let Some(reader) = reader {
        let exactly_reader = regsetup::RawValue {
            kind: regsetup::REG_SZ,
            data: reader
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(u16::to_le_bytes)
                .collect(),
        };
        if stored_value.as_ref() != Some(&exactly_reader) {
            match &stored_value {
                Some(prev) => journal_append(
                    ctx,
                    CONFIGURE,
                    &format!("reader-prev:{}", encode_value(prev)),
                )?,
                None => journal_append(ctx, CONFIGURE, "reader-new")?,
            }
            regsetup::set_string(&key, READER_VALUE, reader).map_err(err)?;
        }
    }
    drop(key);

    let mut step = |s: &str| journal_append(ctx, CONFIGURE, s);
    if fresh {
        tree::set_aside(&ctx.root, ctx.names, &mut step, ctx.log)?;
    }
    tree::ensure(&ctx.root, &ctx.trust, ctx.names, &mut step, ctx.log)?;

    if ctx.sys.add_member(GROUP_MONITOR, SERVICE_SID)? {
        journal_change(
            ctx,
            CONFIGURE,
            &format!("group-added:{GROUP_MONITOR}"),
            || ctx.sys.remove_member(GROUP_MONITOR, SERVICE_SID),
        )?;
        ctx.log(&format!("added {SERVICE_SID} to {GROUP_MONITOR}"));
    }
    check_service(ctx, &Expected::collector())
}

/// Undoes this transaction's configure steps, newest first.
pub fn configure_rollback(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    let steps = journal_take(ctx, CONFIGURE);
    let set_aside_prefix = format!("{}:", tree::ROOT_QUARANTINED);
    let first_set_aside = steps
        .iter()
        .find_map(|s| s.strip_prefix(set_aside_prefix.as_str()));
    let mut delete_key = false;
    for step in steps.iter().rev() {
        if let Some(group) = step.strip_prefix("group-added:") {
            match ctx.sys.remove_member(group, SERVICE_SID) {
                Ok(_) => ctx.log(&format!("rollback removed {SERVICE_SID} from {group}")),
                Err(e) => ctx.log(&format!(
                    "rollback cannot remove the membership in {group}: {e}"
                )),
            }
        } else if step == "reader-new" || step.starts_with("reader-prev:") {
            let result = regsetup::open_key(ctx.hive, &ctx.perfy_key).and_then(|k| match k {
                None => Ok(()),
                Some(k) => match step.strip_prefix("reader-prev:") {
                    Some(prev) => {
                        restore_reader(ctx, &k, prev);
                        Ok(())
                    }
                    None => regsetup::delete_value(&k, READER_VALUE).map(|_| ()),
                },
            });
            if let Err(e) = result {
                ctx.log(&format!("rollback cannot restore {READER_VALUE}: {e}"));
            }
        } else if step == "key-created" {
            delete_key = true;
        } else {
            tree::undo(
                &ctx.root,
                &ctx.trust,
                ctx.names,
                step,
                first_set_aside,
                ctx.log,
            );
        }
    }
    if delete_key && let Err(e) = regsetup::delete_tree(ctx.hive, &ctx.perfy_key) {
        ctx.log(&format!("rollback cannot delete the key: {e}"));
    }
    Ok(())
}

// --- features -----------------------------------------------------------------------------------------------

const FT_ON: &str = "ft-on";
const FT_OFF: &str = "ft-off";

fn restart(ctx: &Ctx) -> Result<(), String> {
    restart_for(ctx, "its new group membership")
}

fn restart_for(ctx: &Ctx, why: &str) -> Result<(), String> {
    if ctx.sys.restart_if_running(SERVICE)? {
        ctx.log(&format!("restarted {SERVICE} for {why}"));
    }
    Ok(())
}

fn restart_logged(ctx: &Ctx) {
    if let Err(e) = restart(ctx) {
        ctx.log(&format!("rollback cannot restart {SERVICE}: {e}"));
    }
}

/// FrameTiming added: Performance Log Users, then a restart of a running collector.
pub fn frametiming_on(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    if ctx.sys.add_member(GROUP_LOG, SERVICE_SID)? {
        journal_change(ctx, FT_ON, &format!("group-added:{GROUP_LOG}"), || {
            ctx.sys.remove_member(GROUP_LOG, SERVICE_SID)
        })?;
        ctx.log(&format!("added {SERVICE_SID} to {GROUP_LOG}"));
        restart(ctx)?;
    }
    Ok(())
}

pub fn frametiming_on_rollback(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    for step in journal_take(ctx, FT_ON).iter().rev() {
        if let Some(group) = step.strip_prefix("group-added:") {
            match ctx.sys.remove_member(group, SERVICE_SID) {
                Ok(_) => restart_logged(ctx),
                Err(e) => ctx.log(&format!(
                    "rollback cannot remove the membership in {group}: {e}"
                )),
            }
        }
    }
    Ok(())
}

/// FrameTiming removed (admin feature change), or a new product without FrameTiming (first install, or a major
/// upgrade that omits it, SG4-F08): Performance Log Users removed when the service is a member, then a restart of a
/// running collector.
pub fn frametiming_off(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    if ctx.sys.remove_member(GROUP_LOG, SERVICE_SID)? {
        journal_change(ctx, FT_OFF, &format!("group-removed:{GROUP_LOG}"), || {
            ctx.sys.add_member(GROUP_LOG, SERVICE_SID)
        })?;
        ctx.log(&format!("removed {SERVICE_SID} from {GROUP_LOG}"));
        restart(ctx)?;
    }
    Ok(())
}

pub fn frametiming_off_rollback(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    for step in journal_take(ctx, FT_OFF).iter().rev() {
        if let Some(group) = step.strip_prefix("group-removed:") {
            match ctx.sys.add_member(group, SERVICE_SID) {
                Ok(_) => restart_logged(ctx),
                Err(e) => ctx.log(&format!(
                    "rollback cannot restore the membership in {group}: {e}"
                )),
            }
        }
    }
    Ok(())
}

const BROKER_ON: &str = "broker-on";
const BROKER_OFF: &str = "broker-off";

/// The SDK folder `RMSDK_DIR` names, validated (SG3b-10): exactly the pinned folder of the allow-listed SDK
/// build ([`plan::RMSDK_DIR`], compared without case and without a trailing backslash); empty keeps a stored
/// value that is itself the pinned folder (a major upgrade without the property); empty without a stored value
/// means the SDK is not configured (`None`), which the Broker feature allows since item 211 (D-03: PawnIO alone,
/// on a PC without the AMD SDK; the package passes the pinned folder on an AMD CPU, `SetPerfyRmsdkDefault`).
/// Anything else refuses the Broker feature.
pub fn rmsdk_dir(given: &str, stored: Option<&str>) -> Result<Option<String>, String> {
    let (value, origin) = match (given, stored) {
        ("", Some(s)) => (s, "the stored RmsdkDir"),
        ("", None) => return Ok(None),
        (g, _) => (g, "RMSDK_DIR"),
    };
    if same_path(value, plan::RMSDK_DIR) && !value.ends_with('\\') {
        Ok(Some(plan::RMSDK_DIR.to_owned()))
    } else {
        Err(format!(
            "{origin} {value:?} is not the allow-listed SDK folder {:?}",
            plan::RMSDK_DIR
        ))
    }
}

/// The PawnIO folder `PAWNIO_DIR` names (M9.12, DEC-105), validated like `RMSDK_DIR`: exactly the pinned folder
/// ([`plan::PAWNIO_DIR`], compared without case, without a trailing backslash); empty keeps a stored value that is
/// itself the pinned folder; empty without a stored value means PawnIO is not configured (`None`), which the
/// Broker feature allows.
pub fn pawnio_dir(given: &str, stored: Option<&str>) -> Result<Option<String>, String> {
    let (value, origin) = match (given, stored) {
        ("", Some(s)) => (s, "the stored PawnioDir"),
        ("", None) => return Ok(None),
        (g, _) => (g, "PAWNIO_DIR"),
    };
    if same_path(value, plan::PAWNIO_DIR) && !value.ends_with('\\') {
        Ok(Some(plan::PAWNIO_DIR.to_owned()))
    } else {
        Err(format!(
            "{origin} {value:?} is not the allow-listed PawnIO folder {:?}",
            plan::PAWNIO_DIR
        ))
    }
}

/// A string value of `HKLM\SOFTWARE\Perfy` (the first string).
fn stored_value(ctx: &Ctx, name: &str) -> Result<Option<String>, String> {
    Ok(regsetup::read_strings(ctx.hive, &ctx.perfy_key, name)
        .map_err(err)?
        .and_then(|v| v.into_iter().next()))
}

/// Restores the value `name` to `prev` (`None`: deletes it); logs and never fails (rollback twins).
fn restore_value(ctx: &Ctx, name: &str, prev: Option<&str>) {
    let result = regsetup::open_key(ctx.hive, &ctx.perfy_key).and_then(|k| match (k, prev) {
        (None, _) => Ok(()),
        (Some(k), Some(prev)) => regsetup::set_string(&k, name, prev),
        (Some(k), None) => regsetup::delete_value(&k, name).map(|_| ()),
    });
    if let Err(e) = result {
        ctx.log(&format!("rollback cannot restore {name}: {e}"));
    }
}

fn stored_rmsdk_dir(ctx: &Ctx) -> Result<Option<String>, String> {
    Ok(
        regsetup::read_strings(ctx.hive, &ctx.perfy_key, plan::RMSDK_DIR_VALUE)
            .map_err(err)?
            .and_then(|v| v.into_iter().next()),
    )
}

/// Restores `RmsdkDir` to `prev` (`None`: deletes it); logs and never fails (rollback twins).
fn restore_rmsdk_dir(ctx: &Ctx, prev: Option<&str>) {
    let result = regsetup::open_key(ctx.hive, &ctx.perfy_key).and_then(|k| match (k, prev) {
        (None, _) => Ok(()),
        (Some(k), Some(prev)) => regsetup::set_string(&k, plan::RMSDK_DIR_VALUE, prev),
        (Some(k), None) => regsetup::delete_value(&k, plan::RMSDK_DIR_VALUE).map(|_| ()),
    });
    if let Err(e) = result {
        ctx.log(&format!(
            "rollback cannot restore {}: {e}",
            plan::RMSDK_DIR_VALUE
        ));
    }
}

/// Broker added (first install, the new product of a major upgrade, or an admin feature change): the SDK
/// folder validated and, when configured, written to `HKLM\SOFTWARE\Perfy` as `RmsdkDir` (none: the broker
/// reports the SDK source as not configured), then the broker's failure actions and the read-back of its
/// configuration. The validation comes first, so a refused folder changes nothing. The
/// value is journaled; the engine's own rollback deletes the service it installed. Last, a running collector
/// is restarted: it starts its broker client only when the broker service exists at its own start
/// (`broker_client::service_provider`), so after an admin feature change it would never connect. On a first
/// install or a major upgrade the collector is not running here (StartServices comes later): nothing happens.
pub fn broker_on(ctx: &Ctx, text: &str) -> Result<(), String> {
    let d = data::parse(text, &["rmsdk", "pawnio"])?;
    let stored = stored_rmsdk_dir(ctx)?;
    let dir = rmsdk_dir(d.get("rmsdk"), stored.as_deref())?;
    let stored_pawnio = stored_value(ctx, plan::PAWNIO_DIR_VALUE)?;
    let pawnio = pawnio_dir(d.get("pawnio"), stored_pawnio.as_deref())?;
    let key = regsetup::open_key(ctx.hive, &ctx.perfy_key)
        .map_err(err)?
        .ok_or("HKLM\\SOFTWARE\\Perfy does not exist (PerfyConfigure creates it)")?;
    check_service(ctx, &Expected::broker())?;
    if let Some(dir) = &dir
        && stored.as_deref() != Some(dir.as_str())
    {
        match &stored {
            Some(prev) => journal_append(ctx, BROKER_ON, &format!("rmsdk-prev:{prev}"))?,
            None => journal_append(ctx, BROKER_ON, "rmsdk-new")?,
        }
        regsetup::set_string(&key, plan::RMSDK_DIR_VALUE, dir).map_err(err)?;
    }
    match &dir {
        Some(d) => ctx.log(&format!("{} is {d}", plan::RMSDK_DIR_VALUE)),
        None => ctx.log(&format!(
            "{} is not configured (no RMSDK_DIR)",
            plan::RMSDK_DIR_VALUE
        )),
    }
    if let Some(pawnio) = &pawnio
        && stored_pawnio.as_deref() != Some(pawnio.as_str())
    {
        match &stored_pawnio {
            Some(prev) => journal_append(ctx, BROKER_ON, &format!("pawnio-prev:{prev}"))?,
            None => journal_append(ctx, BROKER_ON, "pawnio-new")?,
        }
        regsetup::set_string(&key, plan::PAWNIO_DIR_VALUE, pawnio).map_err(err)?;
    }
    match &pawnio {
        Some(p) => ctx.log(&format!("{} is {p}", plan::PAWNIO_DIR_VALUE)),
        None => ctx.log(&format!(
            "{} is not configured (no PAWNIO_DIR)",
            plan::PAWNIO_DIR_VALUE
        )),
    }
    restart_for(ctx, "the broker service it connects to")
}

/// Undoes this transaction's `RmsdkDir` and `PawnioDir` changes.
pub fn broker_on_rollback(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    for step in journal_take(ctx, BROKER_ON).iter().rev() {
        if step == "rmsdk-new" {
            restore_rmsdk_dir(ctx, None);
        } else if let Some(prev) = step.strip_prefix("rmsdk-prev:") {
            restore_rmsdk_dir(ctx, Some(prev));
        } else if step == "pawnio-new" {
            restore_value(ctx, plan::PAWNIO_DIR_VALUE, None);
        } else if let Some(prev) = step.strip_prefix("pawnio-prev:") {
            restore_value(ctx, plan::PAWNIO_DIR_VALUE, Some(prev));
        }
    }
    Ok(())
}

/// Broker removed (admin feature change), or a new product without Broker (first install, or a major upgrade that
/// drops it, SG5-F14): `RmsdkDir` and `PawnioDir` deleted when present (journaled). The engine stops and deletes the
/// service; `RmsdkDisabled` and `PawnioDisabled`, an administrator's record of a side effect, are kept. The broker's
/// helper-image leftovers are removed first (R475-F8; the service stopped before this action, and a broker started
/// again by a rollback makes its copy again).
pub fn broker_off(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    helpers::remove_leftovers(&ctx.helpers, ctx.helpers_check, ctx.log);
    let Some(key) = regsetup::open_key(ctx.hive, &ctx.perfy_key).map_err(err)? else {
        return Ok(());
    };
    for (name, tag) in [
        (plan::RMSDK_DIR_VALUE, "rmsdk-removed"),
        (plan::PAWNIO_DIR_VALUE, "pawnio-removed"),
    ] {
        let Some(prev) = stored_value(ctx, name)? else {
            continue;
        };
        journal_append(ctx, BROKER_OFF, &format!("{tag}:{prev}"))?;
        regsetup::delete_value(&key, name).map_err(err)?;
        ctx.log(&format!("removed {name}"));
    }
    Ok(())
}

/// Restores the `RmsdkDir` and `PawnioDir` this transaction removed.
pub fn broker_off_rollback(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    for step in journal_take(ctx, BROKER_OFF).iter().rev() {
        if let Some(prev) = step.strip_prefix("rmsdk-removed:") {
            restore_rmsdk_dir(ctx, Some(prev));
        } else if let Some(prev) = step.strip_prefix("pawnio-removed:") {
            restore_value(ctx, plan::PAWNIO_DIR_VALUE, Some(prev));
        }
    }
    Ok(())
}

// --- uninstall ------------------------------------------------------------------------------------------------

const UNCONFIGURE: &str = "unconfigure";

/// Real uninstall: memberships removed by SID (and none may remain), the reader value removed. The data tree
/// stays unless purge runs at commit. The reader value is journaled whole (type and data), so the rollback
/// restores a list of readers as it was (BC-193); it is checked before any change. Last, the broker's helper-image
/// leftovers are removed (R475-F8: this action runs after StopServices and before RemoveFiles, so the install folder
/// is left empty for RemoveFolders; nothing is journaled, a broker started again by a rollback makes its copy again).
pub fn unconfigure(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    let stored = stored_reader_value(ctx)?.value;
    for group in [GROUP_MONITOR, GROUP_LOG] {
        if ctx.sys.remove_member(group, SERVICE_SID)? {
            journal_change(ctx, UNCONFIGURE, &format!("group-removed:{group}"), || {
                ctx.sys.add_member(group, SERVICE_SID)
            })?;
            ctx.log(&format!("removed {SERVICE_SID} from {group}"));
        }
    }
    for group in [GROUP_MONITOR, GROUP_LOG, ADMINISTRATORS] {
        if ctx.sys.members(group)?.iter().any(|m| m == SERVICE_SID) {
            return Err(format!("{SERVICE_SID} is still a member of {group}"));
        }
    }
    if let Some(prev) = stored
        && let Some(key) = regsetup::open_key(ctx.hive, &ctx.perfy_key).map_err(err)?
    {
        journal_append(
            ctx,
            UNCONFIGURE,
            &format!("reader-removed:{}", encode_value(&prev)),
        )?;
        regsetup::delete_value(&key, READER_VALUE).map_err(err)?;
    }
    helpers::remove_leftovers(&ctx.helpers, ctx.helpers_check, ctx.log);
    Ok(())
}

pub fn unconfigure_rollback(ctx: &Ctx, text: &str) -> Result<(), String> {
    data::expect_empty(text)?;
    for step in journal_take(ctx, UNCONFIGURE).iter().rev() {
        if let Some(group) = step.strip_prefix("group-removed:") {
            if let Err(e) = ctx.sys.add_member(group, SERVICE_SID) {
                ctx.log(&format!(
                    "rollback cannot restore the membership in {group}: {e}"
                ));
            }
        } else if let Some(prev) = step.strip_prefix("reader-removed:") {
            match regsetup::create_key(ctx.hive, &ctx.perfy_key, &ctx.key_sddl) {
                Ok(k) => restore_reader(ctx, &k, prev),
                Err(e) => ctx.log(&format!("rollback cannot restore {READER_VALUE}: {e}")),
            }
        }
    }
    Ok(())
}

// --- services after a rollback ------------------------------------------------------------------------------

/// Rollback of every run that deletes a Perfy service: a real uninstall, the old product's removal in an upgrade, the
/// removal of the broker, and the upgrade itself (item 732). Windows Installer creates a deleted service again from its
/// basic record ([`plan::Record::Basic`]); with the privileges that Windows gives such a service, Perfy's service
/// refuses to start (TM-33). This action runs in the rollback once the services exist again and before the engine
/// starts those it had stopped, and gives them the settings of the package, from constants.
///
/// It changes a service only when it is Perfy's and has the basic record, creates and starts none, takes nothing from
/// `CustomActionData`, and never fails: what it cannot do is logged. The required privileges come last: they are the
/// sign that the settings are back.
pub fn services_rollback(ctx: &Ctx, _text: &str) -> Result<(), String> {
    for expected in [Expected::collector(), Expected::broker()] {
        if let Err(e) = give_settings_back(ctx, &expected) {
            ctx.log(&format!("rollback cannot read {}: {e}", expected.name));
        }
    }
    Ok(())
}

fn give_settings_back(ctx: &Ctx, expected: &Expected) -> Result<(), String> {
    let name = expected.name;
    let Some(got) = ctx.sys.read_back(name)? else {
        return Ok(());
    };
    match plan::record_of(&got, expected) {
        Record::Foreign(why) => {
            ctx.log(&format!("left the service {name} as it is: {why}"));
            return Ok(());
        }
        Record::Complete => {
            ctx.log(&format!("the service {name} has its settings"));
            return Ok(());
        }
        Record::Basic => {}
    }
    for (what, result) in [
        ("the SID type", ctx.sys.set_sid_type(name)),
        ("the preshutdown timeout", ctx.sys.set_preshutdown(name)),
        ("the failure actions", ctx.sys.set_failure_actions(name)),
        (
            "the required privileges",
            ctx.sys.set_required_privileges(name),
        ),
    ] {
        if let Err(e) = result {
            ctx.log(&format!("rollback cannot set {what} of {name}: {e}"));
        }
    }
    let problems = match ctx.sys.read_back(name)? {
        Some(now) => plan::settings_problems(&now, expected),
        None => vec![format!("{name} is gone")],
    };
    ctx.log(&if problems.is_empty() {
        format!("gave the service {name} its settings back")
    } else {
        format!(
            "the service {name} is not as designed after the rollback: {}",
            problems.join("; ")
        )
    });
    Ok(())
}

/// Commit of a real uninstall with `PERFY_PURGE=1`: deletes a trusted data tree, then the quarantine folders next to
/// it that pass the same checks (an earlier install's quarantine of Perfy's own tree); any other is kept and named
/// in the log.
///
/// R475-F2: a data tree that is not deleted (not Perfy's, so never entered, or one that could not be renamed aside
/// for its deletion, R475b-4) fails the action, and the log says the data was not deleted. Before, the action logged it and succeeded, so the removal
/// ended with success and the exit page said that the data was deleted. Windows Installer documents that a failed
/// commit action starts the rollback of the transaction, so Perfy stays installed; the quarantine folders are left
/// untouched in that case. A kept quarantine folder does not fail the action: it is not Perfy's by the checks, or
/// could not be deleted, and is named in the log. Once the tree is renamed aside, a deletion that fails partway
/// does not fail the action either: the root is gone, and what is left keeps its quarantine name, named in a
/// warning and examined again by the quarantine part of this purge and by the next one ([`tree::purge`]).
pub fn purge(ctx: &Ctx, text: &str) -> Result<(), String> {
    let d = data::parse(text, &["root"])?;
    check_paths(ctx, &d, &["root"])?;
    match tree::purge(&ctx.root, &ctx.trust, ctx.names) {
        Ok(tree::Purged::Deleted) => ctx.log(&format!("purged {}", ctx.root.display())),
        Ok(tree::Purged::Leftover { name, why }) => ctx.log(&format!(
            "warning: purged {}, but part of it could not be deleted ({why}); the rest is kept as {name} next to it, \
             which the next purge with deletion examines again and an administrator can delete",
            ctx.root.display()
        )),
        Ok(tree::Purged::Absent) => ctx.log(&format!("{} does not exist", ctx.root.display())),
        Err(why) => {
            return Err(format!(
                "Perfy's recorded data in {} was not deleted ({why}); the removal fails so that it does not end as \
                 if the data were deleted. Remove Perfy without deleting its data, then have an administrator check \
                 that folder",
                ctx.root.display()
            ));
        }
    }
    purge_quarantines(ctx);
    Ok(())
}

/// Most kept quarantine folders the purge names in the log; the others are counted.
const MAX_KEPT_NAMED: usize = 16;

/// The second part of [`purge`]: every quarantine folder next to the root is classified (R475b-2), the trusted ones
/// are deleted, the others kept; the log names each one deleted and the first [`MAX_KEPT_NAMED`] kept, and counts the
/// rest. Never fails.
fn purge_quarantines(ctx: &Ctx) {
    let folders = match tree::quarantine_folders(&ctx.root) {
        Ok(found) => found,
        Err(e) => {
            ctx.log(&format!("the quarantine folders were not listed: {e}"));
            return;
        }
    };
    let mut kept = 0usize;
    for folder in folders {
        match tree::purge_in_place(&folder, &ctx.trust) {
            Ok(true) => ctx.log(&format!("purged {}", folder.display())),
            Ok(false) => {}
            Err(why) => {
                kept = kept.saturating_add(1);
                if kept <= MAX_KEPT_NAMED {
                    ctx.log(&format!("kept {}: {why}", folder.display()));
                }
            }
        }
    }
    if kept > MAX_KEPT_NAMED {
        ctx.log(&format!(
            "kept {} more quarantine folder(s) that are not Perfy's or could not be deleted",
            kept.saturating_sub(MAX_KEPT_NAMED)
        ));
    }
}

/// Commit: clears the journal; after a real uninstall (`remove=1`) deletes `HKLM\SOFTWARE\Perfy`, except the
/// broker's safety marks ([`remove_key_keeping_marks`]).
pub fn commit(ctx: &Ctx, text: &str) -> Result<(), String> {
    let d = data::parse(text, &["remove"])?;
    match d.get("remove") {
        "1" => remove_key_keeping_marks(ctx),
        "0" => regsetup::delete_tree(ctx.hive, &ctx.setup_key())
            .map(|_| ())
            .map_err(err),
        other => Err(format!("CustomActionData remove={other:?}")),
    }
}

/// 484 (R475-F4, decided 2026-12-06): `RmsdkDisabled` and `PawnioDisabled` ([`plan::SAFETY_MARKS`]) record that the
/// broker stopped a source after a side effect, and stay "until an administrator deletes the value"; a feature
/// removal keeps them, and an uninstall followed by a reinstall cleared them, so the source ran again without an
/// administrator's action. Without a mark the whole key goes, as before; with one, every other value and every
/// subkey (the `Setup` journal) are deleted and the key stays with its marks and its admin-only descriptor.
fn remove_key_keeping_marks(ctx: &Ctx) -> Result<(), String> {
    let Some(key) = regsetup::open_key(ctx.hive, &ctx.perfy_key).map_err(err)? else {
        return Ok(());
    };
    let names = regsetup::value_names(&key).map_err(err)?;
    let kept: Vec<&String> = names
        .iter()
        .filter(|n| plan::SAFETY_MARKS.iter().any(|m| n.eq_ignore_ascii_case(m)))
        .collect();
    if kept.is_empty() {
        drop(key);
        return regsetup::delete_tree(ctx.hive, &ctx.perfy_key)
            .map(|_| ())
            .map_err(err);
    }
    for name in names.iter().filter(|n| !kept.contains(n)) {
        regsetup::delete_value(&key, name).map_err(err)?;
    }
    for sub in regsetup::subkey_names(&key).map_err(err)? {
        regsetup::delete_tree(ctx.hive, &format!("{}\\{sub}", ctx.perfy_key)).map_err(err)?;
    }
    let kept: Vec<&str> = kept.iter().map(|n| n.as_str()).collect();
    ctx.log(&format!(
        "kept HKLM\\{} with {} only: the broker's safety marks stay until an administrator deletes them",
        ctx.perfy_key,
        kept.join(" and ")
    ));
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::plan::BROKER;
    use crate::plan::tests::{basic, designed};
    use perfy_win::account::Account;
    use perfy_win::regsetup::{REG_EXPAND_SZ, REG_MULTI_SZ, REG_SZ, RawValue};
    use perfy_win::svcsetup::ServiceSettings;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    const READER: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";
    /// A second valid reader (a user with a profile).
    const READER_2: &str = "S-1-5-21-1111111111-2222222222-3333333333-1006";
    /// Other readers an administrator listed; they need not resolve (only READER_SID is validated).
    const OTHER_A: &str = "S-1-5-21-1111111111-2222222222-3333333333-1003";
    const OTHER_B: &str = "S-1-5-21-1111111111-2222222222-3333333333-1004";
    const OTHER_C: &str = "S-1-5-21-1111111111-2222222222-3333333333-1005";

    /// The recording stand-in of the OS layer: group memberships and service settings in memory.
    #[derive(Default)]
    struct Fake {
        groups: RefCell<BTreeMap<String, BTreeSet<String>>>,
        services: RefCell<BTreeMap<String, ServiceSettings>>,
        failure_actions_set: RefCell<Vec<String>>,
        running: RefCell<BTreeSet<String>>,
        restarts: RefCell<Vec<String>>,
        fail_failure_actions: bool,
        /// Each setting written to a service, `<service>: <setting>`, in order.
        settings_set: RefCell<Vec<String>>,
        /// After each membership change, `HKCU\<this>` value `Journal` becomes a DWORD, so the next journal
        /// read or write fails (C2-F06).
        poison_journal: RefCell<Option<String>>,
    }

    impl Fake {
        fn installed() -> Fake {
            let f = Fake::default();
            f.services
                .borrow_mut()
                .insert(SERVICE.into(), designed(&Expected::collector()));
            f.services
                .borrow_mut()
                .insert(BROKER.into(), designed(&Expected::broker()));
            f
        }

        /// Writes the designed value of one setting, as the SCM would.
        fn set_designed(
            &self,
            service: &str,
            what: &str,
            write: impl Fn(&mut ServiceSettings, ServiceSettings),
        ) -> Result<(), String> {
            let expected = if service == BROKER {
                Expected::broker()
            } else {
                Expected::collector()
            };
            let mut services = self.services.borrow_mut();
            if let Some(entry) = services.get_mut(service) {
                write(entry, designed(&expected));
            }
            self.settings_set
                .borrow_mut()
                .push(format!("{service}: {what}"));
            Ok(())
        }

        /// Sets the membership directly, without the journal poison.
        fn set_member(&self, group: &str, on: bool) {
            let mut groups = self.groups.borrow_mut();
            let members = groups.entry(group.into()).or_default();
            if on {
                members.insert(SERVICE_SID.into());
            } else {
                members.remove(SERVICE_SID);
            }
        }

        fn poison(&self) {
            if let Some(key) = self.poison_journal.borrow().as_deref() {
                let reg = std::path::Path::new(&std::env::var("SystemRoot").unwrap())
                    .join("System32")
                    .join("reg.exe");
                let status = std::process::Command::new(reg)
                    .args(["add", &format!("HKCU\\{key}"), "/v", JOURNAL_VALUE])
                    .args(["/t", "REG_DWORD", "/d", "1", "/f"])
                    .stdout(std::process::Stdio::null())
                    .status()
                    .unwrap();
                assert!(status.success());
            }
        }

        fn member(&self, group: &str) -> bool {
            self.groups
                .borrow()
                .get(group)
                .is_some_and(|m| m.contains(SERVICE_SID))
        }
    }

    impl System for Fake {
        fn lookup_sid(&self, sid: &str) -> Result<Option<Account>, String> {
            Ok(match sid {
                READER | READER_2 => Some(Account {
                    domain: "HOST".into(),
                    name: "reader".into(),
                    kind: SID_TYPE_USER,
                }),
                "S-1-5-21-1-2-3-513" => Some(Account {
                    domain: "HOST".into(),
                    name: "None".into(),
                    kind: 2,
                }),
                "S-1-5-21-1-2-3-1002" => Some(Account {
                    domain: "HOST".into(),
                    name: "never-logged-on".into(),
                    kind: SID_TYPE_USER,
                }),
                _ => None,
            })
        }

        fn has_profile(&self, sid: &str) -> Result<bool, String> {
            Ok(sid == READER || sid == READER_2)
        }

        fn add_member(&self, group: &str, member: &str) -> Result<bool, String> {
            let added = self
                .groups
                .borrow_mut()
                .entry(group.into())
                .or_default()
                .insert(member.into());
            self.poison();
            Ok(added)
        }

        fn remove_member(&self, group: &str, member: &str) -> Result<bool, String> {
            let removed = self
                .groups
                .borrow_mut()
                .entry(group.into())
                .or_default()
                .remove(member);
            self.poison();
            Ok(removed)
        }

        fn members(&self, group: &str) -> Result<Vec<String>, String> {
            Ok(self
                .groups
                .borrow()
                .get(group)
                .map(|m| m.iter().cloned().collect())
                .unwrap_or_default())
        }

        fn set_failure_actions(&self, service: &str) -> Result<(), String> {
            if self.fail_failure_actions {
                return Err("injected failure".into());
            }
            self.failure_actions_set.borrow_mut().push(service.into());
            self.set_designed(service, "failure actions", |s, d| {
                s.failure_actions = d.failure_actions;
                s.failure_actions_on_non_crash = true;
            })
        }

        fn set_sid_type(&self, service: &str) -> Result<(), String> {
            self.set_designed(service, "SID type", |s, d| s.sid_type = d.sid_type)
        }

        fn set_preshutdown(&self, service: &str) -> Result<(), String> {
            self.set_designed(service, "preshutdown", |s, d| {
                s.preshutdown_ms = d.preshutdown_ms;
            })
        }

        fn set_required_privileges(&self, service: &str) -> Result<(), String> {
            self.set_designed(service, "privileges", |s, d| {
                s.required_privileges = d.required_privileges;
            })
        }

        fn read_back(&self, service: &str) -> Result<Option<ServiceSettings>, String> {
            Ok(self.services.borrow().get(service).cloned())
        }

        fn restart_if_running(&self, service: &str) -> Result<bool, String> {
            let running = self.running.borrow().contains(service);
            if running {
                self.restarts.borrow_mut().push(service.into());
            }
            Ok(running)
        }
    }

    struct FixedNames(RefCell<u32>);

    impl Names for FixedNames {
        fn utc_stamp(&self) -> String {
            "20261004T120000Z".into()
        }

        fn random_hex16(&self) -> String {
            *self.0.borrow_mut() += 1;
            format!("{:016x}", *self.0.borrow())
        }
    }

    /// A scratch root and HKCU key, both removed on drop.
    struct Scratch {
        dir: PathBuf,
        key: String,
    }

    impl Scratch {
        fn new(label: &str) -> Scratch {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let id = format!("{label}-{}-{nanos}", std::process::id());
            let dir = std::env::temp_dir().join(format!("perfy-setup-{id}"));
            std::fs::create_dir(&dir).unwrap();
            Scratch {
                dir,
                key: format!("Software\\perfy-test-setup-{id}"),
            }
        }

        fn root(&self) -> PathBuf {
            self.dir.join("Perfy")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = regsetup::delete_tree(Hive::CurrentUser, &self.key);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn ctx<'a>(
        s: &Scratch,
        sys: &'a dyn System,
        names: &'a dyn Names,
        log: &'a dyn Fn(&str),
    ) -> Ctx<'a> {
        Ctx {
            sys,
            names,
            log,
            hive: Hive::CurrentUser,
            perfy_key: s.key.clone(),
            key_sddl: format!(
                "D:P(A;CI;KA;;;{})(A;CI;KA;;;S-1-5-18)(A;CI;KR;;;S-1-5-32-545)",
                perfy_win::token::process_user_sid().unwrap()
            ),
            root: s.root(),
            trust: Trust::for_tests().expect("not elevated"),
            expected_root: s.root().to_str().unwrap().to_owned(),
            expected_install: r"C:\Program Files\Perfy\".to_owned(),
            // A scratch folder: the production check needs an admin-only folder, which %TEMP% is not.
            helpers: s.dir.join("helpers"),
            helpers_check: |_| Ok(None),
        }
    }

    fn configure_data(s: &Scratch, reader: &str) -> String {
        format!(
            r"v=1;root={};install=C:\Program Files\Perfy\;reader={reader};fresh=",
            s.root().display()
        )
    }

    fn reader_of(c: &Ctx) -> Option<Vec<String>> {
        regsetup::read_strings(c.hive, &c.perfy_key, READER_VALUE).unwrap()
    }

    fn junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }

    #[test]
    fn reader_shapes() {
        assert!(valid_reader_shape(READER));
        assert!(valid_reader_shape("S-1-5-21-0-1-2-500"));
        for bad in [
            "S-1-5-18",
            "S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743",
            "S-1-5-21-1-2-3",
            "S-1-5-21-1-2-3-4-5",
            "S-1-5-21-1-2-3-4294967296",
            "S-1-5-21-01-2-3-4",
            "S-1-5-21-1-2-3-x",
            "S-1-5-21-1-2-3-4 ",
            "S-1-12-1-1-2-3",
            "S-1-12-1-1-2-3-4-5",
            "S-1-12-2-1-2-3-4",
            "S-1-12-1-01-2-3-4",
            "",
        ] {
            assert!(!valid_reader_shape(bad), "{bad}");
        }
    }

    /// Item 211 (D-08): the signed-in user of a Microsoft Entra-joined PC (`S-1-12-1-` and four sub-authorities)
    /// can be the reader; before, a double-clicked first install by such a user failed late in PerfyConfigure.
    #[test]
    fn an_entra_account_can_be_the_reader() {
        assert!(valid_reader_shape(
            "S-1-12-1-1111111111-2222222222-3333333333-4294967295"
        ));
        assert!(valid_reader_shape("S-1-12-1-0-1-2-3"));
        let sys = Fake::installed();
        let e = validate_reader(&sys, "S-1-12-1-1-2-3").unwrap_err();
        assert!(e.contains("Microsoft Entra"), "{e}");
    }

    /// An independent statement of the reader shape: eight `-` parts, the prefix `S-1-5-21` or `S-1-12-1`, and
    /// four 32-bit numbers each written canonically (its own decimal form: no sign, leading zero or space).
    fn reference_shape(sid: &str) -> bool {
        let parts: Vec<&str> = sid.split('-').collect();
        parts.len() == 8
            && (parts[..4] == ["S", "1", "5", "21"] || parts[..4] == ["S", "1", "12", "1"])
            && parts[4..]
                .iter()
                .all(|p| p.parse::<u32>().is_ok_and(|n| n.to_string() == *p))
    }

    const SID_CHARS: &[char] = &[
        '0', '1', '2', '5', '9', '-', '-', 'S', 's', '+', ' ', '\u{0}', '\u{661}', '\u{FF10}', 'x',
    ];

    /// The reader-shape parser against [`reference_shape`] (C2-F07, SG2-33): generated SIDs (parts near
    /// 2^32, leading zeros, three to five parts) with up to two inserted or replaced characters, and random
    /// texts. Returns how many were accepted.
    fn reader_shape_campaign(cases: u64) -> u64 {
        use crate::data::tests::Rng;
        let mut accepted = 0;
        for case in 0..cases {
            let mut rng = Rng::new(0x51D0_0000_0000_0000 ^ case);
            let mut text: Vec<char> = if rng.below(4) == 0 {
                (0..rng.below(40))
                    .map(|_| SID_CHARS[rng.below(SID_CHARS.len() as u64) as usize])
                    .collect()
            } else {
                let n = 3 + rng.below(3);
                let parts: Vec<String> = (0..n)
                    .map(|_| match rng.below(4) {
                        0 => rng.below(10).to_string(),
                        1 => (u64::from(u32::MAX) + rng.below(3) - 1).to_string(),
                        2 => format!("0{}", rng.below(100)),
                        _ => rng.below(5_000_000_000).to_string(),
                    })
                    .collect();
                let prefix = if rng.below(4) == 0 {
                    "S-1-12-1"
                } else {
                    "S-1-5-21"
                };
                format!("{prefix}-{}", parts.join("-")).chars().collect()
            };
            for _ in 0..rng.below(3) {
                let at = rng.below(text.len() as u64 + 1) as usize;
                let c = SID_CHARS[rng.below(SID_CHARS.len() as u64) as usize];
                if rng.below(2) == 0 || at == text.len() {
                    text.insert(at, c);
                } else {
                    text[at] = c;
                }
            }
            let text: String = text.into_iter().collect();
            let got = valid_reader_shape(&text);
            assert_eq!(got, reference_shape(&text), "case {case}: {text:?}");
            accepted += u64::from(got);
        }
        accepted
    }

    /// Regression (C2-F07): `valid_reader_shape` had fixed cases only.
    #[test]
    fn the_reader_shape_matches_its_reference_on_generated_sids() {
        let accepted = reader_shape_campaign(100_000);
        assert!(accepted > 1_000, "only {accepted} accepted");
    }

    /// The SG2-33 reader-SID campaign: 10^6 cases (slow tier).
    #[test]
    fn slow_reader_sid_campaign_of_a_million_cases() {
        assert!(reader_shape_campaign(1_000_000) > 10_000);
    }

    #[test]
    fn readers_must_be_users_with_a_profile() {
        let sys = Fake::installed();
        assert!(validate_reader(&sys, READER).unwrap().contains("reader"));
        assert!(
            validate_reader(&sys, "S-1-5-21-1-2-3-513")
                .unwrap_err()
                .contains("not a user")
        );
        assert!(
            validate_reader(&sys, "S-1-5-21-1-2-3-1002")
                .unwrap_err()
                .contains("no profile")
        );
        assert!(
            validate_reader(&sys, "S-1-5-21-1-2-3-1003")
                .unwrap_err()
                .contains("resolve")
        );
        assert!(
            validate_reader(&sys, "S-1-5-18")
                .unwrap_err()
                .contains("not a local")
        );
    }

    /// First install: reader written, tree created with Perfy's descriptors, 558 added, failure actions set and
    /// read back; the commit clears the journal and keeps the key.
    #[test]
    fn configure_then_commit_installs_everything() {
        let s = Scratch::new("configure");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &configure_data(&s, READER)).unwrap();
        assert_eq!(reader_of(&c), Some(vec![READER.to_owned()]));
        assert_eq!(
            tree::classify(&c.root, &c.trust),
            tree::State::Trusted { missing: vec![] }
        );
        let config = std::fs::read_to_string(c.root.join("config.toml")).unwrap();
        assert!(config.starts_with("config_version = 1"), "{config}");
        assert!(sys.member(GROUP_MONITOR) && !sys.member(GROUP_LOG));
        assert_eq!(*sys.failure_actions_set.borrow(), [SERVICE]);
        assert!(!journal(&c).unwrap().is_empty());
        commit(&c, "v=1;remove=0").unwrap();
        assert!(journal(&c).unwrap().is_empty());
        assert_eq!(reader_of(&c), Some(vec![READER.to_owned()]));
    }

    /// The rollback twin undoes exactly what configure did: no key, no tree, no membership.
    #[test]
    fn configure_rollback_restores_the_pre_state() {
        let s = Scratch::new("rollback");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &configure_data(&s, READER)).unwrap();
        configure_rollback(&c, "").unwrap();
        assert!(regsetup::open_key(c.hive, &c.perfy_key).unwrap().is_none());
        assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
        assert!(!sys.member(GROUP_MONITOR));
    }

    /// Regression (BC-193): an upgrade whose READER_SID replaces a stored list of readers, rolled back,
    /// restores the whole list.
    #[test]
    fn configure_rollback_restores_a_multi_reader_list() {
        let s = Scratch::new("readers-configure");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let list = vec![OTHER_A.to_owned(), OTHER_B.to_owned()];
        let key = regsetup::create_key(c.hive, &c.perfy_key, &c.key_sddl).unwrap();
        regsetup::set_multi(&key, READER_VALUE, &list).unwrap();
        drop(key);
        configure(&c, &configure_data(&s, READER)).unwrap();
        assert_eq!(reader_of(&c), Some(vec![READER.to_owned()]));
        configure_rollback(&c, "").unwrap();
        assert_eq!(reader_of(&c), Some(list));
    }

    /// Regression (BC-193): an uninstall rolled back restores the whole list of readers.
    #[test]
    fn unconfigure_rollback_restores_a_multi_reader_list() {
        let s = Scratch::new("readers-unconfigure");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let list = vec![READER.to_owned(), OTHER_A.to_owned(), OTHER_B.to_owned()];
        let key = regsetup::create_key(c.hive, &c.perfy_key, &c.key_sddl).unwrap();
        regsetup::set_multi(&key, READER_VALUE, &list).unwrap();
        drop(key);
        unconfigure(&c, "").unwrap();
        assert_eq!(reader_of(&c), None);
        unconfigure_rollback(&c, "").unwrap();
        assert_eq!(reader_of(&c), Some(list));
    }

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    fn raw(kind: u32, text: &str) -> RawValue {
        RawValue {
            kind,
            data: utf16(text),
        }
    }

    fn raw_reader(c: &Ctx) -> Option<RawValue> {
        regsetup::read_value(c.hive, &c.perfy_key, READER_VALUE).unwrap()
    }

    fn store_reader(c: &Ctx, value: &RawValue) {
        let key = regsetup::create_key(c.hive, &c.perfy_key, &c.key_sddl).unwrap();
        regsetup::set_value(&key, READER_VALUE, value).unwrap();
    }

    /// Stored reader values whose first reader is not READER: a REG_SZ, lists of 1 to 4 readers, a list with
    /// blank entries, a list with an empty entry inside (a reader after it is not read), an empty list and a
    /// REG_EXPAND_SZ.
    fn other_readers() -> Vec<RawValue> {
        vec![
            raw(REG_SZ, &format!("{OTHER_A}\0")),
            raw(REG_MULTI_SZ, &format!("{OTHER_A}\0\0")),
            raw(REG_MULTI_SZ, &format!("{OTHER_A}\0{OTHER_B}\0\0")),
            raw(REG_MULTI_SZ, &format!("{OTHER_A}\0{OTHER_B}\0{READER}\0\0")),
            raw(
                REG_MULTI_SZ,
                &format!("{OTHER_A}\0{OTHER_B}\0{READER}\0{OTHER_C}\0\0"),
            ),
            raw(REG_MULTI_SZ, &format!("  \0 {OTHER_A}\t\0{READER}\0\0")),
            raw(REG_MULTI_SZ, &format!("{OTHER_A}\0\0{READER}\0\0")),
            raw(REG_MULTI_SZ, "\0"),
            raw(REG_EXPAND_SZ, &format!("{OTHER_A}\0")),
        ]
    }

    /// Regression (BC-193): a READER_SID other than the first stored reader replaces the stored value with
    /// itself as REG_SZ, and the rollback restores the old value with its type and bytes; with no stored value
    /// the rollback deletes it again.
    #[test]
    fn configure_replaces_the_stored_readers_and_its_rollback_restores_them_exactly() {
        let mut cases: Vec<Option<RawValue>> = other_readers().into_iter().map(Some).collect();
        cases.push(None);
        for (i, before) in cases.iter().enumerate() {
            let s = Scratch::new(&format!("readers-replace-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            if let Some(value) = before {
                store_reader(&c, value);
            }
            configure(&c, &configure_data(&s, READER)).unwrap();
            assert_eq!(
                raw_reader(&c),
                Some(raw(REG_SZ, &format!("{READER}\0"))),
                "case {i}"
            );
            configure_rollback(&c, "").unwrap();
            assert_eq!(raw_reader(&c).as_ref(), before.as_ref(), "case {i}");
        }
    }

    /// Stored values whose first reader, read as the collector reads it (trimmed, blank entries skipped), is
    /// READER: a single REG_SZ, lists of 1, 2 and 4 readers, a list with blank entries.
    fn first_reader_is_reader() -> Vec<RawValue> {
        vec![
            raw(REG_SZ, &format!("{READER}\0")),
            raw(REG_MULTI_SZ, &format!("{READER}\0\0")),
            raw(REG_MULTI_SZ, &format!("{READER}\0{READER_2}\0\0")),
            raw(
                REG_MULTI_SZ,
                &format!("{READER}\0{OTHER_A}\0{OTHER_B}\0{OTHER_C}\0\0"),
            ),
            raw(REG_MULTI_SZ, &format!("  \0 {READER}\t\0{OTHER_A}\0\0")),
        ]
    }

    /// An upgrade without READER_SID keeps the stored value as it is (a list of up to 4 readers, blank
    /// entries included) and journals nothing for it, so its rollback leaves it so.
    #[test]
    fn an_upgrade_without_reader_sid_keeps_the_stored_list() {
        for (i, before) in first_reader_is_reader().iter().enumerate() {
            let s = Scratch::new(&format!("readers-keep-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            store_reader(&c, before);
            configure(&c, &configure_data(&s, "")).unwrap();
            assert_eq!(raw_reader(&c).as_ref(), Some(before), "case {i}");
            assert!(
                !journal(&c).unwrap().iter().any(|e| e.contains("reader")),
                "case {i}"
            );
            configure_rollback(&c, "").unwrap();
            assert_eq!(raw_reader(&c).as_ref(), Some(before), "case {i}");
        }
    }

    /// DEC-113: a non-empty READER_SID sets exactly that reader as REG_SZ even when it is the first (or the
    /// second) reader of a stored list, and the rollback restores the list exactly.
    #[test]
    fn reader_sid_narrows_a_list_to_exactly_that_reader_and_the_rollback_restores_the_list() {
        let list = raw(REG_MULTI_SZ, &format!("{READER}\0{READER_2}\0\0"));
        let mut cases: Vec<(RawValue, &str)> = vec![(list.clone(), READER), (list, READER_2)];
        cases.extend(
            first_reader_is_reader()
                .into_iter()
                .skip(1)
                .map(|value| (value, READER)),
        );
        cases.push((raw(REG_SZ, &format!(" {READER} \0")), READER));
        for (i, (before, given)) in cases.iter().enumerate() {
            let s = Scratch::new(&format!("readers-narrow-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            store_reader(&c, before);
            configure(&c, &configure_data(&s, given)).unwrap();
            assert_eq!(
                raw_reader(&c),
                Some(raw(REG_SZ, &format!("{given}\0"))),
                "case {i}"
            );
            configure_rollback(&c, "").unwrap();
            assert_eq!(raw_reader(&c).as_ref(), Some(before), "case {i}");
        }
    }

    /// A READER_SID equal to a stored single REG_SZ reader leaves it untouched and journals nothing for it.
    #[test]
    fn reader_sid_leaves_an_identical_single_reader_untouched() {
        let s = Scratch::new("readers-same");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let before = raw(REG_SZ, &format!("{READER}\0"));
        store_reader(&c, &before);
        configure(&c, &configure_data(&s, READER)).unwrap();
        assert_eq!(raw_reader(&c).as_ref(), Some(&before));
        assert!(!journal(&c).unwrap().iter().any(|e| e.contains("reader")));
        configure_rollback(&c, "").unwrap();
        assert_eq!(raw_reader(&c), Some(before));
    }

    /// Without READER_SID, a stored value with no reader in it is refused like a missing one.
    #[test]
    fn an_upgrade_without_reader_sid_needs_a_stored_reader() {
        for (i, before) in [raw(REG_MULTI_SZ, "\0"), raw(REG_MULTI_SZ, " \0\t\0\0")]
            .iter()
            .enumerate()
        {
            let s = Scratch::new(&format!("readers-none-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            store_reader(&c, before);
            let refused = configure(&c, &configure_data(&s, "")).unwrap_err();
            assert!(refused.contains("READER_SID is required"), "{refused}");
            assert_eq!(raw_reader(&c).as_ref(), Some(before), "case {i}");
        }
    }

    /// Regression (R475-F5): an upgrade without READER_SID keeps a stored reader that has a reader's shape but does
    /// not resolve (a deleted account, a domain or Entra account offline) or has no profile, as the collector does,
    /// and logs a warning; before, the full validation failed the upgrade with 1603. A stored reader that resolves to
    /// something other than a user, or has no reader's shape, is still refused, and so is a READER_SID given on the
    /// command line (or from the setup window) that does not resolve.
    #[test]
    fn an_upgrade_keeps_a_stored_reader_that_does_not_resolve() {
        for (i, stored) in [OTHER_A, "S-1-5-21-1-2-3-1002"].iter().enumerate() {
            let s = Scratch::new(&format!("readers-unresolved-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let lines = RefCell::new(Vec::<String>::new());
            let log = |t: &str| lines.borrow_mut().push(t.to_owned());
            let c = ctx(&s, &sys, &names, &log);
            let before = raw(REG_SZ, &format!("{stored}\0"));
            store_reader(&c, &before);
            configure(&c, &configure_data(&s, "")).unwrap();
            assert_eq!(raw_reader(&c).as_ref(), Some(&before), "case {i}");
            assert!(
                lines
                    .borrow()
                    .iter()
                    .any(|l| l.starts_with("warning:") && l.contains(stored)),
                "case {i}: {:?}",
                lines.borrow()
            );
            assert_eq!(
                tree::classify(&c.root, &c.trust),
                tree::State::Trusted { missing: vec![] }
            );
        }
        for (i, stored) in ["S-1-5-21-1-2-3-513", "S-1-5-18"].iter().enumerate() {
            let s = Scratch::new(&format!("readers-unfit-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            store_reader(&c, &raw(REG_SZ, &format!("{stored}\0")));
            assert!(configure(&c, &configure_data(&s, "")).is_err(), "case {i}");
            assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
        }
        let s = Scratch::new("readers-given-unresolved");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        store_reader(&c, &raw(REG_SZ, &format!("{READER}\0")));
        let refused = configure(&c, &configure_data(&s, OTHER_A)).unwrap_err();
        assert!(refused.contains("does not resolve"), "{refused}");
    }

    /// Regression (R475b-1): an upgrade without READER_SID checks every stored reader as the collector reads the
    /// list, not only the first: a group, a SID without a reader's shape, a reader listed twice and a fifth reader
    /// are refused before any change. Before, only the first entry was checked and such a list was kept, which the
    /// collector then refused.
    #[test]
    fn an_upgrade_checks_every_stored_reader() {
        let cases = [
            format!("{READER}\0S-1-5-21-1-2-3-513\0\0"),
            format!("{READER}\0S-1-5-18\0\0"),
            format!("{READER}\0 {READER} \0\0"),
            format!("{READER}\0{READER_2}\0{OTHER_A}\0{OTHER_B}\0{OTHER_C}\0\0"),
        ];
        for (i, list) in cases.iter().enumerate() {
            let s = Scratch::new(&format!("readers-every-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            let before = raw(REG_MULTI_SZ, list);
            store_reader(&c, &before);
            assert!(
                configure(&c, &configure_data(&s, "")).is_err(),
                "case {i} was kept"
            );
            assert_eq!(raw_reader(&c).as_ref(), Some(&before), "case {i}");
            assert_eq!(
                tree::classify(&c.root, &c.trust),
                tree::State::Absent,
                "case {i}"
            );
        }
    }

    /// Regression (R475b-1): a stored reader is not kept from a key that another trustee could write (here,
    /// Everyone holds `KEY_WRITE`): configure without READER_SID fails before any change, its key's DACL included,
    /// and asks for READER_SID; with READER_SID it sets the reader and the key's DACL again. Before, the stored
    /// value was kept and `create_key` reset the DACL, so a value planted through the open DACL became trusted.
    #[test]
    fn a_stored_reader_is_not_kept_from_a_key_others_could_write() {
        let s = Scratch::new("readers-foreign-writer");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let open = format!("{}(A;CI;KW;;;S-1-1-0)", c.key_sddl);
        let before = raw(REG_SZ, &format!("{READER}\0"));
        let key = regsetup::create_key(c.hive, &c.perfy_key, &open).unwrap();
        regsetup::set_value(&key, READER_VALUE, &before).unwrap();
        drop(key);
        let trusted: Vec<&str> = c.trust.admins.iter().map(String::as_str).collect();
        let writable_only_by_admins = || {
            let read = regsetup::read_value_and_descriptor(c.hive, &c.perfy_key, READER_VALUE)
                .unwrap()
                .unwrap();
            let parsed = perfy_win::secdesc::parse(&read.descriptor).unwrap();
            perfy_win::secdesc::key_writable_only_by(&parsed, &trusted).is_ok()
        };
        let refused = configure(&c, &configure_data(&s, "")).unwrap_err();
        assert!(
            refused.contains("could be written by others") && refused.contains("READER_SID"),
            "{refused}"
        );
        assert_eq!(raw_reader(&c).as_ref(), Some(&before));
        assert!(!writable_only_by_admins());
        assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
        configure(&c, &configure_data(&s, READER)).unwrap();
        assert_eq!(raw_reader(&c).as_ref(), Some(&before));
        assert!(writable_only_by_admins());
    }

    /// R475-F5: the stored reader's lookup or profile check failing (not answering "no") is a warning too.
    #[test]
    fn a_failed_lookup_of_the_stored_reader_is_a_warning() {
        struct Failing;
        impl System for Failing {
            fn lookup_sid(&self, _: &str) -> Result<Option<Account>, String> {
                Err("RPC server unavailable".into())
            }
            fn has_profile(&self, _: &str) -> Result<bool, String> {
                Err("access denied".into())
            }
            fn add_member(&self, _: &str, _: &str) -> Result<bool, String> {
                unreachable!()
            }
            fn remove_member(&self, _: &str, _: &str) -> Result<bool, String> {
                unreachable!()
            }
            fn members(&self, _: &str) -> Result<Vec<String>, String> {
                unreachable!()
            }
            fn set_failure_actions(&self, _: &str) -> Result<(), String> {
                unreachable!()
            }
            fn set_sid_type(&self, _: &str) -> Result<(), String> {
                unreachable!()
            }
            fn set_preshutdown(&self, _: &str) -> Result<(), String> {
                unreachable!()
            }
            fn set_required_privileges(&self, _: &str) -> Result<(), String> {
                unreachable!()
            }
            fn read_back(&self, _: &str) -> Result<Option<ServiceSettings>, String> {
                unreachable!()
            }
            fn restart_if_running(&self, _: &str) -> Result<bool, String> {
                unreachable!()
            }
        }
        let lines = RefCell::new(Vec::<String>::new());
        let log = |t: &str| lines.borrow_mut().push(t.to_owned());
        let account = check_stored_reader(&Failing, READER, &log).unwrap();
        assert!(account.contains("could not be looked up"), "{account}");
        let lines = lines.borrow();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().all(|l| l.starts_with("warning:")), "{lines:?}");
        assert!(validate_reader(&Failing, READER).is_err());
    }

    /// Regression (BC-193): an uninstall journals the stored value whole, and its rollback restores it with
    /// its type and bytes.
    #[test]
    fn unconfigure_rollback_restores_the_stored_readers_exactly() {
        let mut cases = other_readers();
        cases.push(raw(
            REG_MULTI_SZ,
            &format!("{READER}\0{OTHER_A}\0{OTHER_B}\0{OTHER_C}\0\0"),
        ));
        for (i, before) in cases.iter().enumerate() {
            let s = Scratch::new(&format!("readers-uninstall-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            store_reader(&c, before);
            unconfigure(&c, "").unwrap();
            assert_eq!(raw_reader(&c), None, "case {i}");
            unconfigure_rollback(&c, "").unwrap();
            assert_eq!(raw_reader(&c).as_ref(), Some(before), "case {i}");
        }
    }

    /// A `ReaderSid` that is not a string or is larger than a list of readers fails configure and unconfigure
    /// before any change: the value, the tree and the memberships stay.
    #[test]
    fn a_reader_value_that_is_no_list_fails_before_any_change() {
        let reg =
            std::path::Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\reg.exe");
        let s = Scratch::new("readers-bad");
        let sys = Fake::installed();
        sys.set_member(GROUP_MONITOR, true);
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        store_reader(&c, &raw(REG_SZ, "x"));
        let out = std::process::Command::new(reg)
            .args(["add", &format!(r"HKCU\{}", c.perfy_key)])
            .args(["/v", READER_VALUE, "/t", "REG_DWORD", "/d", "1", "/f"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let dword = raw_reader(&c).unwrap();
        let large = raw(REG_SZ, &format!("{}\0", "S".repeat(MAX_READER_BYTES / 2)));
        for (i, before) in [dword, large].iter().enumerate() {
            if i > 0 {
                store_reader(&c, before);
            }
            assert!(
                configure(&c, &configure_data(&s, READER)).is_err(),
                "case {i}"
            );
            assert!(unconfigure(&c, "").is_err(), "case {i}");
            assert_eq!(raw_reader(&c).as_ref(), Some(before), "case {i}");
            assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
            assert!(sys.member(GROUP_MONITOR));
            assert!(journal(&c).unwrap().is_empty());
        }
    }

    /// The journal argument round-trips a string value; anything else is refused, including a non-string
    /// type and the earlier `reader-prev:<sid>` form.
    #[test]
    fn reader_journal_entries_decode_strictly() {
        for value in other_readers() {
            assert_eq!(decode_value(&encode_value(&value)), Some(value));
        }
        assert_eq!(encode_value(&raw(REG_SZ, "A")), "1:4100");
        for bad in [
            "",
            "1",
            "1:410",
            "1:4g00",
            "+1:4100",
            ":4100",
            "4:01000000",
            READER,
        ] {
            assert_eq!(decode_value(bad), None, "{bad:?}");
        }
    }

    /// The value names and subkeys under the scratch key, as `reg.exe` enumerates them (a real enumeration,
    /// not a lookup of the names the code is expected to write).
    fn key_contents(c: &Ctx) -> Vec<String> {
        let reg =
            std::path::Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\reg.exe");
        let out = std::process::Command::new(reg)
            .args(["query", &format!(r"HKCU\{}", c.perfy_key), "/s"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let header = format!(r"HKEY_CURRENT_USER\{}", c.perfy_key);
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && *l != header)
            .map(|l| {
                if l.starts_with("HKEY_") {
                    l.to_owned()
                } else {
                    l.split_whitespace().next().unwrap_or_default().to_owned()
                }
            })
            .collect()
    }

    /// Regression (C2-F01, BC-71): in the package, WriteRegistryValues creates the key (holding only the
    /// shortcut's KeyPath value) before PerfyConfigure runs. The rollback of a configure that succeeded, of one
    /// that refused its reader and of a feature action that journaled nothing each leave exactly that value: no
    /// ReaderSid and no Setup subkey.
    #[test]
    fn rollback_leaves_only_what_the_engine_wrote_before_configure() {
        let s = Scratch::new("engine-key");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let key = regsetup::create_key(c.hive, &c.perfy_key, &c.key_sddl).unwrap();
        regsetup::set_string(&key, "StartMenuShortcut", "1").unwrap();
        drop(key);
        let engine_only = vec!["StartMenuShortcut".to_owned()];
        assert_eq!(key_contents(&c), engine_only);

        configure(&c, &configure_data(&s, READER)).unwrap();
        assert!(key_contents(&c).len() > 1, "configure wrote its values");
        configure_rollback(&c, "").unwrap();
        assert_eq!(key_contents(&c), engine_only);
        assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
        assert!(!sys.member(GROUP_MONITOR));

        let refused = configure(&c, &configure_data(&s, "S-1-5-21-1-2-3-513")).unwrap_err();
        assert!(refused.contains("not a user"), "{refused}");
        configure_rollback(&c, "").unwrap();
        assert_eq!(key_contents(&c), engine_only);

        frametiming_on_rollback(&c, "").unwrap();
        unconfigure_rollback(&c, "").unwrap();
        assert_eq!(key_contents(&c), engine_only);
    }

    /// Regression (C2-F06, BC-33): when the journal cannot be written after a membership change, the job undoes
    /// the change before it fails, so its rollback twin (which finds no entry) leaves no unrecorded
    /// membership: configure and FrameTiming on leave no addition, FrameTiming off and unconfigure no removal.
    #[test]
    fn a_membership_change_that_cannot_be_journaled_is_undone() {
        let s = Scratch::new("journal-fail");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        *sys.poison_journal.borrow_mut() = Some(c.setup_key());

        let e = configure(&c, &configure_data(&s, READER)).unwrap_err();
        assert!(e.contains("cannot journal group-added"), "{e}");
        assert!(!sys.member(GROUP_MONITOR));

        sys.running.borrow_mut().insert(SERVICE.into());
        assert!(frametiming_on(&c, "").is_err());
        assert!(!sys.member(GROUP_LOG));
        assert!(
            sys.restarts.borrow().is_empty(),
            "no restart after a failed step"
        );

        sys.set_member(GROUP_LOG, true);
        assert!(frametiming_off(&c, "").is_err());
        assert!(sys.member(GROUP_LOG));

        sys.set_member(GROUP_MONITOR, true);
        assert!(unconfigure(&c, "").is_err());
        assert!(sys.member(GROUP_MONITOR));
    }

    /// A membership and a reader that existed before the transaction survive its rollback.
    #[test]
    fn rollback_keeps_what_existed_before() {
        let s = Scratch::new("pre-existing");
        let sys = Fake::installed();
        sys.add_member(GROUP_MONITOR, SERVICE_SID).unwrap();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let other = "S-1-5-21-9-9-9-1001";
        let key = regsetup::create_key(c.hive, &c.perfy_key, &c.key_sddl).unwrap();
        regsetup::set_string(&key, READER_VALUE, other).unwrap();
        drop(key);
        configure(&c, &configure_data(&s, READER)).unwrap();
        configure_rollback(&c, "").unwrap();
        assert!(
            sys.member(GROUP_MONITOR),
            "a pre-existing membership is kept"
        );
        assert_eq!(reader_of(&c), Some(vec![other.to_owned()]));
    }

    /// An injected failure after the tree step fails configure; its rollback leaves nothing behind.
    #[test]
    fn a_failing_service_step_fails_configure_and_rolls_back() {
        let s = Scratch::new("inject");
        let sys = Fake {
            fail_failure_actions: true,
            ..Fake::installed()
        };
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        assert!(configure(&c, &configure_data(&s, READER)).is_err());
        configure_rollback(&c, "").unwrap();
        assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
        assert!(!sys.member(GROUP_MONITOR));
        assert!(regsetup::open_key(c.hive, &c.perfy_key).unwrap().is_none());
    }

    #[test]
    fn a_tampered_service_fails_configure() {
        let s = Scratch::new("tampered");
        let sys = Fake::installed();
        sys.services
            .borrow_mut()
            .get_mut(SERVICE)
            .unwrap()
            .required_privileges
            .push("SeImpersonatePrivilege".into());
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let e = configure(&c, &configure_data(&s, READER)).unwrap_err();
        assert!(e.contains("required privileges"), "{e}");
    }

    #[test]
    fn first_install_needs_a_reader_and_upgrade_keeps_the_stored_one() {
        let s = Scratch::new("reader");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        assert!(
            configure(&c, &configure_data(&s, ""))
                .unwrap_err()
                .contains("required")
        );
        assert!(regsetup::open_key(c.hive, &c.perfy_key).unwrap().is_none());
        configure(&c, &configure_data(&s, READER)).unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        // Major upgrade without READER_SID: the stored reader is kept and validated again.
        configure(&c, &configure_data(&s, "")).unwrap();
        assert_eq!(reader_of(&c), Some(vec![READER.to_owned()]));
    }

    #[test]
    fn paths_other_than_the_fixed_layout_fail_configure() {
        let s = Scratch::new("paths");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let moved = format!(
            r"v=1;root={};install=D:\Perfy\;reader={READER};fresh=",
            s.root().display()
        );
        assert!(configure(&c, &moved).unwrap_err().contains("install"));
        let elsewhere = format!(
            r"v=1;root=C:\Users\Public\Perfy;install=C:\Program Files\Perfy\;reader={READER};fresh="
        );
        assert!(configure(&c, &elsewhere).unwrap_err().contains("root"));
    }

    /// MSI-T10/T11 fixtures: a root planted by a user (inherited DACL, planted config.toml, a junction root
    /// and a junction as `data`) is quarantined untouched, a fresh tree is created, and the junction targets are
    /// never written; the rollback renames the planted root back.
    #[test]
    fn planted_roots_are_quarantined_untouched() {
        let s = Scratch::new("planted");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let outside = s.dir.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("victim.txt"), b"v").unwrap();

        // 1. A plain user folder with a planted config.toml and a junction as data.
        std::fs::create_dir(c.root.as_path()).unwrap();
        std::fs::write(c.root.join("config.toml"), b"planted").unwrap();
        junction(&c.root.join("data"), &outside);
        configure(&c, &configure_data(&s, READER)).unwrap();
        let q1 = s.dir.join(tree::quarantine_name(
            "20261004T120000Z",
            "0000000000000001",
        ));
        assert_eq!(std::fs::read(q1.join("config.toml")).unwrap(), b"planted");
        assert!(
            perfy_win::fsobj::inspect(q1.join("data").to_str().unwrap())
                .unwrap()
                .unwrap()
                .is_reparse_point()
        );
        assert_eq!(
            tree::classify(&c.root, &c.trust),
            tree::State::Trusted { missing: vec![] }
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        configure_rollback(&c, "").unwrap();
        assert_eq!(
            std::fs::read(c.root.join("config.toml")).unwrap(),
            b"planted",
            "the planted root is back, untouched"
        );
        std::fs::remove_dir(c.root.join("data")).unwrap();
        std::fs::remove_dir_all(&c.root).unwrap();

        // 2. The root itself is a junction: the junction is renamed, its target untouched. (The second name went to
        // the rollback's purge, which renames the fresh tree aside before deleting it.)
        junction(&c.root, &outside);
        configure(&c, &configure_data(&s, READER)).unwrap();
        let q2 = s.dir.join(tree::quarantine_name(
            "20261004T120000Z",
            "0000000000000003",
        ));
        assert!(
            perfy_win::fsobj::inspect(q2.to_str().unwrap())
                .unwrap()
                .unwrap()
                .is_reparse_point()
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        assert!(matches!(
            tree::classify(&c.root, &c.trust),
            tree::State::Trusted { .. }
        ));
        std::fs::remove_dir(&q2).unwrap();
    }

    /// A hard link planted as config.toml in an otherwise trusted tree makes the root untrusted.
    #[test]
    fn a_hard_linked_config_makes_the_tree_untrusted() {
        let s = Scratch::new("hardlink");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &configure_data(&s, READER)).unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        std::fs::hard_link(c.root.join("config.toml"), s.dir.join("second-name")).unwrap();
        assert!(matches!(
            tree::classify(&c.root, &c.trust),
            tree::State::Untrusted(why) if why.contains("links")
        ));
    }

    /// A trusted tree from the installed version is kept on upgrade; a missing entry is recreated.
    #[test]
    fn an_upgrade_keeps_a_trusted_tree() {
        let s = Scratch::new("upgrade");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &configure_data(&s, READER)).unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        std::fs::write(c.root.join("data").join("perfy.db"), b"db").unwrap();
        std::fs::remove_dir(c.root.join("logs")).unwrap();
        configure(&c, &configure_data(&s, "")).unwrap();
        assert_eq!(
            std::fs::read(c.root.join("data").join("perfy.db")).unwrap(),
            b"db"
        );
        assert!(c.root.join("logs").is_dir());
        // Rolling back the upgrade removes only the recreated folder.
        configure_rollback(&c, "").unwrap();
        assert!(!c.root.join("logs").exists());
        assert_eq!(
            std::fs::read(c.root.join("data").join("perfy.db")).unwrap(),
            b"db"
        );
    }

    #[test]
    fn frametiming_membership_follows_the_feature_and_restarts_a_running_service() {
        let s = Scratch::new("ft");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &configure_data(&s, READER)).unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        sys.running.borrow_mut().insert(SERVICE.into());
        frametiming_on(&c, "").unwrap();
        assert!(sys.member(GROUP_LOG));
        assert_eq!(sys.restarts.borrow().len(), 1);
        frametiming_on_rollback(&c, "").unwrap();
        assert!(!sys.member(GROUP_LOG));
        assert_eq!(sys.restarts.borrow().len(), 2);
        frametiming_on(&c, "").unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        frametiming_off(&c, "").unwrap();
        assert!(!sys.member(GROUP_LOG));
        frametiming_off_rollback(&c, "").unwrap();
        assert!(sys.member(GROUP_LOG));
        // Already a member: nothing journaled, no restart.
        let before = sys.restarts.borrow().len();
        frametiming_on(&c, "").unwrap();
        assert_eq!(sys.restarts.borrow().len(), before);
        assert!(frametiming_on(&c, "v=1").is_err());
    }

    const SDK: &str = r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin";

    const PAWNIO: &str = r"C:\Program Files\PawnIO";

    fn broker_data(dir: &str) -> String {
        format!("v=1;rmsdk={dir};pawnio=")
    }

    fn pawnio_of(c: &Ctx) -> Option<Vec<String>> {
        regsetup::read_strings(c.hive, &c.perfy_key, plan::PAWNIO_DIR_VALUE).unwrap()
    }

    /// M9.12: only the pinned PawnIO folder is accepted; empty keeps a stored pinned value, and without one PawnIO
    /// is simply not configured.
    #[test]
    fn only_the_pinned_pawnio_folder_is_accepted() {
        assert_eq!(pawnio_dir(PAWNIO, None).unwrap().as_deref(), Some(PAWNIO));
        assert_eq!(
            pawnio_dir(&PAWNIO.to_ascii_lowercase(), None)
                .unwrap()
                .as_deref(),
            Some(PAWNIO)
        );
        assert_eq!(
            pawnio_dir("", Some(PAWNIO)).unwrap().as_deref(),
            Some(PAWNIO)
        );
        assert_eq!(pawnio_dir("", None).unwrap(), None);
        assert!(
            pawnio_dir("", Some(r"C:\Users\x"))
                .unwrap_err()
                .contains("stored")
        );
        for bad in [
            r"C:\Program Files\PawnIO\",
            r"C:\Program Files\PawnIO\..\PawnIO",
            r"D:\Program Files\PawnIO",
            r"C:\Users\Public\PawnIO",
            r"\\server\share\PawnIO",
            r"C:\Program Files\PawnIO ",
        ] {
            assert!(
                pawnio_dir(bad, None)
                    .unwrap_err()
                    .contains("not the allow-listed"),
                "{bad}"
            );
        }
    }

    /// M9.12: broker on writes PawnioDir when PAWNIO_DIR is given (journaled, removed by the rollback), keeps a
    /// stored one on an upgrade without the property, refuses another folder before writing anything; broker off
    /// removes it and its rollback restores it.
    #[test]
    fn broker_on_and_off_handle_the_pawnio_folder() {
        let s = Scratch::new("broker-pawnio");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = installed_ctx(&s, &sys, &names, &log);
        broker_on(&c, &format!("v=1;rmsdk={SDK};pawnio={PAWNIO}")).unwrap();
        assert_eq!(pawnio_of(&c), Some(vec![PAWNIO.to_owned()]));
        broker_on_rollback(&c, "").unwrap();
        assert_eq!((pawnio_of(&c), rmsdk_of(&c)), (None, None));
        assert!(
            broker_on(
                &c,
                &format!("v=1;rmsdk={SDK};pawnio=C:\\Users\\Public\\PawnIO")
            )
            .is_err()
        );
        assert_eq!(
            (pawnio_of(&c), rmsdk_of(&c)),
            (None, None),
            "nothing written"
        );
        broker_on(&c, &format!("v=1;rmsdk={SDK};pawnio={PAWNIO}")).unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        broker_on(&c, &broker_data("")).unwrap();
        broker_on_rollback(&c, "").unwrap();
        assert_eq!(
            pawnio_of(&c),
            Some(vec![PAWNIO.to_owned()]),
            "kept by an upgrade"
        );
        broker_off(&c, "").unwrap();
        assert_eq!((pawnio_of(&c), rmsdk_of(&c)), (None, None));
        broker_off_rollback(&c, "").unwrap();
        assert_eq!(pawnio_of(&c), Some(vec![PAWNIO.to_owned()]));
        assert_eq!(rmsdk_of(&c), Some(vec![SDK.to_owned()]));
        assert_eq!(
            broker_on(&c, &format!("v=1;rmsdk={SDK}")),
            Err("CustomActionData lacks pawnio".to_owned()),
            "the setter always passes the pawnio key"
        );
    }

    fn rmsdk_of(c: &Ctx) -> Option<Vec<String>> {
        regsetup::read_strings(c.hive, &c.perfy_key, plan::RMSDK_DIR_VALUE).unwrap()
    }

    /// A configured install (key, reader, tree), committed.
    fn installed_ctx<'a>(
        s: &Scratch,
        sys: &'a dyn System,
        names: &'a dyn Names,
        log: &'a dyn Fn(&str),
    ) -> Ctx<'a> {
        let c = ctx(s, sys, names, log);
        configure(&c, &configure_data(s, READER)).unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        c
    }

    /// SG3b-10: only the pinned SDK folder is accepted (case and a missing trailing backslash aside); an
    /// empty property keeps a stored pinned value; nothing else passes.
    #[test]
    fn only_the_pinned_sdk_folder_is_accepted() {
        assert_eq!(rmsdk_dir(SDK, None).unwrap().as_deref(), Some(SDK));
        assert_eq!(
            rmsdk_dir(&SDK.to_ascii_uppercase(), Some(r"C:\x\bin"))
                .unwrap()
                .as_deref(),
            Some(SDK)
        );
        assert_eq!(rmsdk_dir("", Some(SDK)).unwrap().as_deref(), Some(SDK));
        // Item 211 (D-03): no SDK folder is "not configured", as for PawnIO.
        assert_eq!(rmsdk_dir("", None).unwrap(), None);
        assert!(
            rmsdk_dir("", Some(r"C:\Users\x\bin"))
                .unwrap_err()
                .contains("stored")
        );
        for bad in [
            r"C:\Program Files\AMD\RyzenMasterMonitoringSDK",
            r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin\",
            r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin\..\bin",
            r"D:\Program Files\AMD\RyzenMasterMonitoringSDK\bin",
            r"C:\Users\Public\RyzenMasterMonitoringSDK\bin",
            r"\\server\share\RyzenMasterMonitoringSDK\bin",
            r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin ",
            r"C:\SDK\bin",
        ] {
            assert!(
                rmsdk_dir(bad, None)
                    .unwrap_err()
                    .contains("not the allow-listed"),
                "{bad}"
            );
        }
    }

    /// Broker on: the folder is written, the broker's failure actions set and read back; the rollback
    /// removes only what it wrote; an upgrade without the property keeps the stored folder.
    #[test]
    fn broker_on_writes_the_validated_folder_and_checks_the_service() {
        let s = Scratch::new("broker");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = installed_ctx(&s, &sys, &names, &log);
        sys.failure_actions_set.borrow_mut().clear();
        broker_on(&c, &broker_data(SDK)).unwrap();
        assert_eq!(*sys.failure_actions_set.borrow(), [BROKER]);
        assert_eq!(rmsdk_of(&c), Some(vec![SDK.to_owned()]));
        assert!(
            sys.restarts.borrow().is_empty(),
            "no running collector, no restart"
        );
        broker_on_rollback(&c, "").unwrap();
        assert_eq!(rmsdk_of(&c), None);
        assert_eq!(reader_of(&c), Some(vec![READER.to_owned()]));
        // Admin feature change: the running collector restarts, so that it starts its broker client.
        sys.running.borrow_mut().insert(SERVICE.into());
        broker_on(&c, &broker_data(SDK)).unwrap();
        assert_eq!(*sys.restarts.borrow(), [SERVICE]);
        broker_on_rollback(&c, "").unwrap();

        broker_on(&c, &broker_data(SDK)).unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        // Major upgrade without RMSDK_DIR: the stored folder is kept and nothing is journaled.
        broker_on(&c, &broker_data("")).unwrap();
        broker_on_rollback(&c, "").unwrap();
        assert_eq!(rmsdk_of(&c), Some(vec![SDK.to_owned()]));
    }

    /// Regression for the negative cases of SG3b-10: a refused folder, a missing property or a broker
    /// service that differs from the design (extra privilege, wrong account, demand start) fails the
    /// action before RmsdkDir is written.
    #[test]
    fn broker_on_refuses_before_writing_anything() {
        let s = Scratch::new("broker-refused");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = installed_ctx(&s, &sys, &names, &log);
        assert!(broker_on(&c, &broker_data(r"C:\Users\Public\bin")).is_err());
        assert_eq!(
            broker_on(&c, "v=1;pawnio="),
            Err("CustomActionData lacks rmsdk".to_owned()),
            "the setter's key is required"
        );
        assert_eq!(
            broker_on(&c, &format!("v=1;rmsdk={SDK};pawnio=;reader={READER}")),
            Err("CustomActionData key \"reader\" is not expected".to_owned()),
            "no other key"
        );
        type Edit = fn(&mut ServiceSettings);
        let edits: [(&str, Edit); 3] = [
            ("required privileges", |s| {
                s.required_privileges
                    .push("SeLoadDriverPrivilege".to_owned())
            }),
            ("the account", |s| {
                s.account = "NT SERVICE\\PerfyBroker".to_owned()
            }),
            ("the start type", |s| s.start_type = 3),
        ];
        for (what, edit) in edits {
            let mut settings = designed(&Expected::broker());
            edit(&mut settings);
            sys.services.borrow_mut().insert(BROKER.into(), settings);
            let e = broker_on(&c, &broker_data(SDK)).unwrap_err();
            assert!(e.contains(what), "{what}: {e}");
        }
        sys.services.borrow_mut().remove(BROKER);
        assert!(
            broker_on(&c, &broker_data(SDK))
                .unwrap_err()
                .contains("does not exist")
        );
        assert_eq!(rmsdk_of(&c), None);
        assert!(journal(&c).unwrap().is_empty());
    }

    /// Item 211 (D-03): the broker with PawnIO alone (a PC without the AMD SDK): no RMSDK_DIR and none stored writes
    /// PawnioDir only and still checks the service; the rollback removes it; with neither folder the broker is
    /// installed with both sources not configured.
    #[test]
    fn broker_on_without_the_sdk_configures_pawnio_alone() {
        let s = Scratch::new("broker-pawnio-alone");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let lines = RefCell::new(Vec::new());
        let log = |l: &str| lines.borrow_mut().push(l.to_owned());
        let c = installed_ctx(&s, &sys, &names, &log);
        sys.failure_actions_set.borrow_mut().clear();
        broker_on(&c, &format!("v=1;rmsdk=;pawnio={PAWNIO}")).unwrap();
        assert_eq!(
            (rmsdk_of(&c), pawnio_of(&c)),
            (None, Some(vec![PAWNIO.to_owned()]))
        );
        assert_eq!(*sys.failure_actions_set.borrow(), [BROKER]);
        assert!(
            lines
                .borrow()
                .iter()
                .any(|l| l == "RmsdkDir is not configured (no RMSDK_DIR)"),
            "{:?}",
            lines.borrow()
        );
        broker_on_rollback(&c, "").unwrap();
        assert_eq!((rmsdk_of(&c), pawnio_of(&c)), (None, None));
        broker_on(&c, &broker_data("")).unwrap();
        assert_eq!((rmsdk_of(&c), pawnio_of(&c)), (None, None));
        assert!(
            journal(&c).unwrap().is_empty(),
            "nothing written, nothing journaled"
        );
    }

    /// Broker off: RmsdkDir removed and restored by the rollback; RmsdkDisabled is kept; without a stored
    /// folder nothing happens.
    #[test]
    fn broker_off_removes_the_folder_and_its_rollback_restores_it() {
        let s = Scratch::new("broker-off");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = installed_ctx(&s, &sys, &names, &log);
        broker_off(&c, "").unwrap();
        assert!(journal(&c).unwrap().is_empty());
        broker_on(&c, &broker_data(SDK)).unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        let key = regsetup::open_key(c.hive, &c.perfy_key).unwrap().unwrap();
        regsetup::set_string(&key, "RmsdkDisabled", "UnexpectedSideEffect: x").unwrap();
        drop(key);
        broker_off(&c, "").unwrap();
        assert_eq!(rmsdk_of(&c), None);
        assert!(
            regsetup::read_strings(c.hive, &c.perfy_key, "RmsdkDisabled")
                .unwrap()
                .is_some()
        );
        broker_off_rollback(&c, "").unwrap();
        assert_eq!(rmsdk_of(&c), Some(vec![SDK.to_owned()]));
        assert!(broker_off(&c, "v=1").is_err());
    }

    /// SG4-F08, SG5-F14: the new product of a major upgrade without FrameTiming and Broker runs Configure,
    /// FrameTimingOff and BrokerOff over the old product's state (its removal ran no Perfy action): 559, RmsdkDir and
    /// PawnioDir are gone after the commit, 558 and the reader stay; if the transaction fails, the rollback twins
    /// (newest first) restore exactly that state.
    #[test]
    fn a_new_product_without_the_features_removes_their_state_and_its_rollback_restores_it() {
        for fail in [false, true] {
            let s = Scratch::new(if fail {
                "upgrade-off-rb"
            } else {
                "upgrade-off"
            });
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            // The old product: FrameTiming and Broker with PawnIO.
            configure(&c, &configure_data(&s, READER)).unwrap();
            frametiming_on(&c, "").unwrap();
            broker_on(&c, &format!("v=1;rmsdk={SDK};pawnio={PAWNIO}")).unwrap();
            commit(&c, "v=1;remove=0").unwrap();
            // The new product (READER_SID kept from the installed version).
            configure(&c, &configure_data(&s, "")).unwrap();
            frametiming_off(&c, "").unwrap();
            broker_off(&c, "").unwrap();
            if fail {
                broker_off_rollback(&c, "").unwrap();
                frametiming_off_rollback(&c, "").unwrap();
                configure_rollback(&c, "").unwrap();
                assert!(sys.member(GROUP_LOG), "559 restored");
                assert_eq!(rmsdk_of(&c), Some(vec![SDK.to_owned()]));
                assert_eq!(pawnio_of(&c), Some(vec![PAWNIO.to_owned()]));
            } else {
                commit(&c, "v=1;remove=0").unwrap();
                assert!(!sys.member(GROUP_LOG), "559 removed");
                assert_eq!((rmsdk_of(&c), pawnio_of(&c)), (None, None));
                assert!(journal(&c).unwrap().is_empty());
            }
            assert!(sys.member(GROUP_MONITOR));
            assert_eq!(reader_of(&c), Some(vec![READER.to_owned()]));
        }
    }

    /// Uninstall removes memberships and the reader; its rollback restores them; the commit with remove=1
    /// deletes the key; purge deletes a trusted tree, a junction inside `data` leaves its target intact.
    #[test]
    fn uninstall_purge_and_their_rollback() {
        let s = Scratch::new("uninstall");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &configure_data(&s, READER)).unwrap();
        frametiming_on(&c, "").unwrap();
        commit(&c, "v=1;remove=0").unwrap();
        unconfigure(&c, "").unwrap();
        assert!(!sys.member(GROUP_MONITOR) && !sys.member(GROUP_LOG));
        assert_eq!(reader_of(&c), None);
        unconfigure_rollback(&c, "").unwrap();
        assert!(sys.member(GROUP_MONITOR) && sys.member(GROUP_LOG));
        assert_eq!(reader_of(&c), Some(vec![READER.to_owned()]));

        unconfigure(&c, "").unwrap();
        let outside = s.dir.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("victim.txt"), b"v").unwrap();
        junction(&c.root.join("data").join("planted"), &outside);
        let root_data = format!("v=1;root={}", s.root().display());
        purge(&c, &root_data).unwrap();
        assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
        assert_eq!(std::fs::read(outside.join("victim.txt")).unwrap(), b"v");
        commit(&c, "v=1;remove=1").unwrap();
        assert!(regsetup::open_key(c.hive, &c.perfy_key).unwrap().is_none());
    }

    /// The services as a rollback finds them, and the log of `services_rollback` over them.
    fn rolled_back(label: &str, sys: &Fake) -> Vec<String> {
        let s = Scratch::new(label);
        let names = FixedNames(RefCell::new(0));
        let lines = RefCell::new(Vec::<String>::new());
        let log = |t: &str| lines.borrow_mut().push(t.to_owned());
        services_rollback(&ctx(&s, sys, &names, &log), "").unwrap();
        lines.into_inner()
    }

    /// Item 732: the services Windows Installer created again get every setting of the package back, the required
    /// privileges last, and are as designed; they are not started.
    #[test]
    fn a_rollback_gives_both_services_their_settings_back() {
        let sys = Fake::installed();
        for e in [Expected::collector(), Expected::broker()] {
            sys.services.borrow_mut().insert(e.name.into(), basic(&e));
        }
        let lines = rolled_back("services-both", &sys);
        for e in [Expected::collector(), Expected::broker()] {
            let got = sys.services.borrow().get(e.name).cloned().unwrap();
            assert_eq!(got, designed(&e));
            assert!(
                lines.contains(&format!("gave the service {} its settings back", e.name)),
                "{lines:?}"
            );
        }
        let set = sys.settings_set.borrow();
        assert_eq!(set.len(), 8, "{set:?}");
        assert_eq!(set[3], "Perfy: privileges");
        assert_eq!(set[7], "PerfyBroker: privileges");
        assert!(sys.restarts.borrow().is_empty());
    }

    /// Item 732: a service that kept its settings, one that is not Perfy's and one that does not exist are not
    /// changed, and none is created.
    #[test]
    fn a_rollback_changes_no_other_service() {
        let sys = Fake::installed();
        let mut foreign = basic(&Expected::broker());
        foreign.binary_path = r#""C:\Tools\perfy-broker.exe" --service"#.to_owned();
        sys.services
            .borrow_mut()
            .insert(BROKER.into(), foreign.clone());
        let lines = rolled_back("services-other", &sys);
        assert!(sys.settings_set.borrow().is_empty());
        assert_eq!(sys.services.borrow().get(BROKER), Some(&foreign));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("left the service PerfyBroker as it is")),
            "{lines:?}"
        );
        let none = Fake::default();
        assert!(rolled_back("services-none", &none).is_empty());
        assert!(none.services.borrow().is_empty());
    }

    /// Item 732: one setting that cannot be written is logged and keeps none of the others from being written.
    #[test]
    fn a_setting_that_cannot_be_written_is_logged_and_the_others_are_set() {
        let sys = Fake {
            fail_failure_actions: true,
            ..Fake::default()
        };
        let e = Expected::collector();
        sys.services.borrow_mut().insert(SERVICE.into(), basic(&e));
        let lines = rolled_back("services-failing", &sys);
        let got = sys.services.borrow().get(SERVICE).cloned().unwrap();
        assert_eq!(got.required_privileges, designed(&e).required_privileges);
        assert_eq!(got.sid_type, 1);
        for part in [
            "cannot set the failure actions of Perfy: injected failure",
            "not as designed after the rollback: Perfy: the failure actions",
        ] {
            assert!(lines.iter().any(|l| l.contains(part)), "{part}: {lines:?}");
        }
    }

    /// A complete tree of Perfy's descriptors, made at the root and then renamed `name` next to it, as an install's
    /// quarantine of Perfy's own tree leaves it; it holds `data\perfy.db`.
    fn perfy_quarantine(c: &Ctx, name: &str) -> PathBuf {
        let mut step = |_: &str| Ok(());
        tree::ensure(&c.root, &c.trust, c.names, &mut step, &|_: &str| {}).unwrap();
        std::fs::write(c.root.join("data").join("perfy.db"), b"db").unwrap();
        let held = c.root.parent().unwrap().join(name);
        std::fs::rename(&c.root, &held).unwrap();
        held
    }

    /// Regression (R475-F2 b): a tampered root is kept and the purge fails with "not deleted" in its error, so the
    /// removal does not end as a success with an exit page that says the data was deleted (it logged "purge kept"
    /// and succeeded); a quarantine folder of Perfy's next to it is left as it is.
    #[test]
    fn purge_refuses_a_tampered_root() {
        let s = Scratch::new("purge-tampered");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        let held = perfy_quarantine(&c, "Perfy.quarantine-20261204T120000Z-00000000000000aa");
        std::fs::create_dir(c.root.as_path()).unwrap();
        std::fs::write(c.root.join("keep.txt"), b"k").unwrap();
        let e = purge(&c, &format!("v=1;root={}", s.root().display())).unwrap_err();
        assert!(e.contains("was not deleted"), "{e}");
        assert_eq!(std::fs::read(c.root.join("keep.txt")).unwrap(), b"k");
        assert_eq!(
            std::fs::read(held.join("data").join("perfy.db")).unwrap(),
            b"db"
        );
    }

    /// Regression (R475-F2 c): the purge also deletes a quarantine folder that passes the tree's checks (Perfy's own
    /// tree, quarantined by an earlier install); a quarantine folder that does not (a folder anyone could have made,
    /// with its contents) is kept and named in the log, and a folder whose name is not a quarantine name is never
    /// examined. Before, every quarantine folder outlived a purge.
    #[test]
    fn purge_deletes_perfys_quarantine_folders_and_keeps_the_others() {
        let s = Scratch::new("purge-quarantine");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let lines = RefCell::new(Vec::<String>::new());
        let log = |t: &str| lines.borrow_mut().push(t.to_owned());
        let c = ctx(&s, &sys, &names, &log);
        let ours = perfy_quarantine(&c, "Perfy.quarantine-20261204T120000Z-00000000000000aa");
        let foreign = s
            .dir
            .join("Perfy.quarantine-20261205T120000Z-00000000000000bb");
        std::fs::create_dir(&foreign).unwrap();
        std::fs::write(foreign.join("keep.txt"), b"k").unwrap();
        let other = s.dir.join("Perfy.quarantine-old");
        std::fs::create_dir(&other).unwrap();
        configure(&c, &configure_data(&s, READER)).unwrap();
        purge(&c, &format!("v=1;root={}", s.root().display())).unwrap();
        assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
        assert!(!ours.exists(), "Perfy's quarantine folder was kept");
        assert_eq!(std::fs::read(foreign.join("keep.txt")).unwrap(), b"k");
        assert!(other.exists());
        let lines = lines.borrow();
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("kept ") && l.contains("00000000000000bb")),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("quarantine-old")),
            "{lines:?}"
        );
    }

    /// Regression (R475b-2): 70 folders anyone could create, named as quarantines stamped in 1970 (lower than any real
    /// one), do not keep Perfy's own set-aside tree from the purge: every quarantine name is classified, Perfy's is
    /// deleted, the others are kept, and the log names 16 of them and counts the rest. Before, the purge examined
    /// the 64 lowest names only.
    #[test]
    fn decoy_quarantine_names_do_not_hide_perfys_own_from_the_purge() {
        let s = Scratch::new("purge-decoys");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let lines = RefCell::new(Vec::<String>::new());
        let log = |t: &str| lines.borrow_mut().push(t.to_owned());
        let c = ctx(&s, &sys, &names, &log);
        let ours = perfy_quarantine(&c, "Perfy.quarantine-20261204T120000Z-00000000000000aa");
        for i in 0..70 {
            std::fs::create_dir(
                s.dir
                    .join(format!("Perfy.quarantine-19700101T000000Z-{i:016x}")),
            )
            .unwrap();
        }
        purge(&c, &format!("v=1;root={}", s.root().display())).unwrap();
        assert!(!ours.exists(), "Perfy's quarantine folder was kept");
        assert_eq!(
            std::fs::read_dir(&s.dir)
                .unwrap()
                .filter(|e| e
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("19700101"))
                .count(),
            70
        );
        let lines = lines.borrow();
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.starts_with("kept ") && l.contains("19700101"))
                .count(),
            16,
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("kept 54 more quarantine folder(s)")),
            "{lines:?}"
        );
    }

    /// Regression (R475b-4): a purge whose tree cannot be renamed aside (a file in it is open without delete
    /// sharing) deletes nothing and fails, so the rollback restores Perfy over its whole tree. Before, `remove_dir_all`
    /// ran on the root and deleted what it reached before the open file, then failed with the tree partly deleted.
    #[test]
    fn a_purge_that_cannot_rename_the_tree_aside_deletes_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        let s = Scratch::new("purge-in-use");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &configure_data(&s, READER)).unwrap();
        let config = c.root.join(tree::CONFIG_FILE);
        assert!(config.exists());
        std::fs::write(c.root.join("logs").join("a.log"), b"log").unwrap();
        let db = c.root.join("data").join("perfy.db");
        std::fs::write(&db, b"db").unwrap();
        // FILE_SHARE_READ only: no delete sharing.
        let open = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&db)
            .unwrap();
        let e = purge(&c, &format!("v=1;root={}", s.root().display())).unwrap_err();
        assert!(e.contains("was not deleted"), "{e}");
        drop(open);
        assert!(config.exists(), "config.toml was deleted");
        assert_eq!(
            std::fs::read(c.root.join("logs").join("a.log")).unwrap(),
            b"log"
        );
        assert_eq!(std::fs::read(&db).unwrap(), b"db");
        assert_eq!(
            tree::classify(&c.root, &c.trust),
            tree::State::Trusted { missing: vec![] }
        );
    }

    /// Regression (R475b-4): once the tree is renamed aside, a deletion that fails partway (a file inside that the
    /// account may not delete) leaves the root absent and the rest under the quarantine name, named in a warning,
    /// and the purge succeeds. Before, the purge failed with the root partly deleted.
    #[test]
    fn a_purge_that_fails_partway_keeps_the_rest_under_a_quarantine_name() {
        let s = Scratch::new("purge-partway");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let lines = RefCell::new(Vec::<String>::new());
        let log = |t: &str| lines.borrow_mut().push(t.to_owned());
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &configure_data(&s, READER)).unwrap();
        let user = perfy_win::token::process_user_sid().unwrap();
        // The account may not delete `stuck`: no DELETE on it, and FILE_DELETE_CHILD (0x40) denied on its folder.
        let stuck_dir = c.root.join("data").join("x");
        let mut sd = perfy_win::sddl::SecurityDescriptor::from_sddl(&format!(
            "D:P(D;;0x40;;;{user})(A;;FA;;;{user})"
        ))
        .unwrap();
        perfy_win::fsobj::create_dir(stuck_dir.to_str().unwrap(), &mut sd).unwrap();
        let mut sd =
            perfy_win::sddl::SecurityDescriptor::from_sddl(&format!("D:P(A;;FR;;;{user})"))
                .unwrap();
        perfy_win::fsobj::create_file(stuck_dir.join("stuck").to_str().unwrap(), &mut sd, b"s")
            .unwrap();
        let result = purge(&c, &format!("v=1;root={}", s.root().display()));
        let leftovers: Vec<PathBuf> = tree::quarantine_folders(&c.root).unwrap().collect();
        let reset = std::process::Command::new(
            std::path::Path::new(&std::env::var("SystemRoot").unwrap())
                .join(r"System32\icacls.exe"),
        )
        .args([s.dir.to_str().unwrap(), "/reset", "/t", "/c", "/q"])
        .output()
        .unwrap();
        assert!(reset.status.success(), "{reset:?}");
        result.unwrap();
        assert_eq!(tree::classify(&c.root, &c.trust), tree::State::Absent);
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
        assert!(leftovers[0].join("data").join("x").join("stuck").exists());
        let name = leftovers[0]
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let lines = lines.borrow();
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("warning: purged ") && l.contains(&name)),
            "{lines:?}"
        );
    }

    /// Regression (R475b-5): the rollback puts back only the first tree the transaction set aside (the one found at
    /// the root), after moving aside, untouched, whatever has taken the root's place since; a later quarantine (a
    /// folder planted at the root after the first was set aside) stays where it is, and a journaled name that is not a
    /// quarantine name is never followed. Before, each journaled quarantine was renamed back while the root was
    /// free, newest first, so the planted folder took the root and the tree found at install stayed aside.
    #[test]
    fn the_rollback_puts_back_only_the_first_tree_set_aside() {
        let found = "Perfy.quarantine-20261004T120000Z-00000000000000a1";
        let planted = "Perfy.quarantine-20261004T120000Z-00000000000000b2";
        for occupied in [false, true] {
            let s = Scratch::new(&format!("rollback-first-{occupied}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let lines = RefCell::new(Vec::<String>::new());
            let log = |t: &str| lines.borrow_mut().push(t.to_owned());
            let c = ctx(&s, &sys, &names, &log);
            for (name, file) in [(found, "found.txt"), (planted, "planted.txt")] {
                std::fs::create_dir(s.dir.join(name)).unwrap();
                std::fs::write(s.dir.join(name).join(file), b"x").unwrap();
            }
            for step in [found, planted, "..\\outside"] {
                journal_append(&c, CONFIGURE, &format!("{}:{step}", tree::ROOT_QUARANTINED))
                    .unwrap();
            }
            if occupied {
                std::fs::create_dir(&c.root).unwrap();
                std::fs::write(c.root.join("occupant.txt"), b"x").unwrap();
            }
            configure_rollback(&c, "").unwrap();
            let lines = lines.borrow();
            assert!(c.root.join("found.txt").exists(), "{occupied}: {lines:?}");
            assert!(
                s.dir.join(planted).join("planted.txt").exists(),
                "{occupied}"
            );
            let aside: Vec<PathBuf> = tree::quarantine_folders(&c.root).unwrap().collect();
            assert_eq!(aside.len(), 1 + usize::from(occupied), "{aside:?}");
            assert_eq!(
                aside.iter().any(|p| p.join("occupant.txt").exists()),
                occupied
            );
            assert!(
                lines.iter().any(|l| l.contains("not a quarantine name")),
                "{lines:?}"
            );
        }
    }

    #[test]
    fn quarantine_names_are_exactly_the_ones_the_install_gives() {
        assert!(perfy_model::datatree::is_quarantine_name(
            &tree::quarantine_name("20261204T120000Z", "0123456789abcdef")
        ));
        for bad in [
            "Perfy",
            "Perfy.quarantine-",
            "Perfy.quarantine-20261204T120000Z-0123456789ABCDEF",
            "Perfy.quarantine-20261204T120000Z-0123456789abcde",
            "Perfy.quarantine-20261204T120000Z-0123456789abcdef0",
            "Perfy.quarantine-20261204X120000Z-0123456789abcdef",
            "Perfy.quarantine-2026120AT120000Z-0123456789abcdef",
            "perfy.quarantine-20261204T120000Z-0123456789abcdef",
            "Perfy.quarantine-20261204T120000Z_0123456789abcdef",
        ] {
            assert!(!perfy_model::datatree::is_quarantine_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_stale_membership_fails_unconfigure() {
        let s = Scratch::new("stale");
        let sys = Fake::installed();
        sys.add_member(ADMINISTRATORS, SERVICE_SID).unwrap();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        assert!(unconfigure(&c, "").unwrap_err().contains(ADMINISTRATORS));
    }

    /// 485 (R475-F6): a first install over the data an earlier installation left keeps and reuses it by default;
    /// with the setup page's Start empty (`fresh=1`) the earlier tree is set aside untouched (its database kept in
    /// the quarantine folder) and a fresh, empty tree is created; the rollback renames it back. Another value is
    /// refused before any change.
    #[test]
    fn start_empty_sets_the_earlier_data_aside_and_the_default_keeps_it() {
        let earlier = |label: &str| {
            let s = Scratch::new(label);
            let mut step = |_: &str| Ok(());
            let trust = Trust::for_tests().expect("not elevated");
            let names = FixedNames(RefCell::new(100));
            tree::ensure(&s.root(), &trust, &names, &mut step, &|_: &str| {}).unwrap();
            std::fs::write(s.root().join("data").join("perfy.db"), b"history").unwrap();
            s
        };
        let db = |c: &Ctx| c.root.join("data").join("perfy.db");
        let fresh_data = |s: &Scratch, fresh: &str| {
            format!(
                r"v=1;root={};install=C:\Program Files\Perfy\;reader={READER};fresh={fresh}",
                s.root().display()
            )
        };

        let s = earlier("fresh-keep");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &fresh_data(&s, "")).unwrap();
        assert_eq!(std::fs::read(db(&c)).unwrap(), b"history");

        let s = earlier("fresh-empty");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        configure(&c, &fresh_data(&s, "1")).unwrap();
        assert!(!db(&c).exists(), "the new tree is empty");
        assert_eq!(
            tree::classify(&c.root, &c.trust),
            tree::State::Trusted { missing: vec![] }
        );
        let aside: Vec<PathBuf> = tree::quarantine_folders(&c.root).unwrap().collect();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(
            std::fs::read(aside[0].join("data").join("perfy.db")).unwrap(),
            b"history"
        );
        configure_rollback(&c, "").unwrap();
        assert_eq!(std::fs::read(db(&c)).unwrap(), b"history", "renamed back");
        assert!(tree::quarantine_folders(&c.root).unwrap().next().is_none());

        let s = earlier("fresh-bad");
        let sys = Fake::installed();
        let names = FixedNames(RefCell::new(0));
        let log = |_: &str| {};
        let c = ctx(&s, &sys, &names, &log);
        assert!(configure(&c, &fresh_data(&s, "yes")).is_err());
        assert_eq!(std::fs::read(db(&c)).unwrap(), b"history");
        assert!(regsetup::open_key(c.hive, &c.perfy_key).unwrap().is_none());
    }

    /// Regression (484, R475-F4): a real uninstall keeps the broker's safety marks (`RmsdkDisabled`,
    /// `PawnioDisabled`) and deletes every other value and the `Setup` journal; a reinstall finds the marks. Before,
    /// the commit deleted the whole key, so the stopped source ran again after a reinstall. Without a mark the key
    /// goes as before.
    #[test]
    fn a_real_uninstall_keeps_the_safety_marks_and_nothing_else() {
        for marks in [
            &["RmsdkDisabled"][..],
            &["RmsdkDisabled", "PawnioDisabled"][..],
            &[][..],
        ] {
            let s = Scratch::new("uninstall-marks");
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let log = |_: &str| {};
            let c = ctx(&s, &sys, &names, &log);
            configure(&c, &configure_data(&s, READER)).unwrap();
            broker_on(&c, &format!("v=1;rmsdk={SDK};pawnio={PAWNIO}")).unwrap();
            commit(&c, "v=1;remove=0").unwrap();
            let key = regsetup::open_key(c.hive, &c.perfy_key).unwrap().unwrap();
            for mark in marks {
                regsetup::set_string(&key, mark, "the SDK changed a service").unwrap();
            }
            regsetup::set_string(&key, "LeftByAnotherVersion", "x").unwrap();
            drop(key);
            unconfigure(&c, "").unwrap();
            commit(&c, "v=1;remove=1").unwrap();
            if marks.is_empty() {
                assert!(regsetup::open_key(c.hive, &c.perfy_key).unwrap().is_none());
                continue;
            }
            let mut want: Vec<String> = marks.iter().map(|m| (*m).to_owned()).collect();
            want.sort();
            let mut got = key_contents(&c);
            got.sort();
            assert_eq!(got, want, "{marks:?}");
            // The next install keeps them.
            configure(&c, &configure_data(&s, READER)).unwrap();
            commit(&c, "v=1;remove=0").unwrap();
            for mark in marks {
                assert!(
                    regsetup::read_strings(c.hive, &c.perfy_key, mark)
                        .unwrap()
                        .is_some(),
                    "{mark}"
                );
            }
        }
    }

    /// The marks are the broker's own value names.
    #[test]
    fn the_safety_marks_are_the_brokers_values() {
        let settings = include_str!("../broker/settings.rs");
        for (constant, name) in [
            ("RMSDK_DISABLED_VALUE", plan::SAFETY_MARKS[0]),
            ("PAWNIO_DISABLED_VALUE", plan::SAFETY_MARKS[1]),
        ] {
            let line = format!("pub const {constant}: &str = \"{name}\";");
            assert!(settings.contains(&line), "{line}");
        }
    }

    /// 484: the staged removal checks (`Get-PerfyRemovedStateProblem`) accept a key holding exactly these marks.
    #[test]
    fn the_safety_marks_are_kept_by_the_admin_checks() {
        let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
        let line = format!(
            "$script:PerfySafetyMarks = @('{}', '{}')",
            plan::SAFETY_MARKS[0],
            plan::SAFETY_MARKS[1]
        );
        assert!(module.contains(&line), "{line}");
    }

    /// Regression (R475-F8): the uninstall's custom actions remove the broker's helper copy and a temporary file of
    /// an interrupted copy, then the empty `helpers` folder; before, a copy the broker could not remove at its stop
    /// outlived the uninstall with the install folder. The broker's feature removal (`PerfyBrokerOff`) does the same.
    #[test]
    fn the_uninstall_removes_the_helper_image_leftovers() {
        for (i, job) in [
            unconfigure as fn(&Ctx, &str) -> Result<(), String>,
            broker_off,
        ]
        .iter()
        .enumerate()
        {
            let s = Scratch::new(&format!("helpers-{i}"));
            let sys = Fake::installed();
            let names = FixedNames(RefCell::new(0));
            let lines = RefCell::new(Vec::<String>::new());
            let log = |t: &str| lines.borrow_mut().push(t.to_owned());
            let c = ctx(&s, &sys, &names, &log);
            std::fs::create_dir(&c.helpers).unwrap();
            for name in ["perfy-broker-0123456789abcdef.exe", "perfy-broker-4242.tmp"] {
                std::fs::write(c.helpers.join(name), b"MZ").unwrap();
            }
            job(&c, "").unwrap();
            assert!(!c.helpers.exists(), "case {i}: {:?}", lines.borrow());
            assert!(
                lines.borrow().iter().any(|l| l.starts_with("removed ")),
                "case {i}: {:?}",
                lines.borrow()
            );
        }
    }
}
