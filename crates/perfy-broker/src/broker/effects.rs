//! SDK side-effect detection (security-architecture.md §4 steps 6 and 8, threat model TM-20, gate item
//! SG3b-07): the broker snapshots the services before it starts (or resumes) the Ryzen Master helper and again
//! once the helper reports `Running`, and compares them. `Device.dll` imports `CreateServiceW`, `StartServiceW`,
//! `OpenSCManagerW` and `RegSetValueExW`; a SYSTEM process can register and start a driver through the SCM, and a
//! job object does not contain that, so the comparison is the control.
//!
//! A snapshot holds every driver and Win32 service with its state, type, image path and start type
//! (`perfy_win::scm`), the pinned driver's configuration, and every key under
//! `HKLM\SYSTEM\CurrentControlSet\Services` with its last-write time and raw `ImagePath`, `Start`, `Type` and
//! `ObjectName` (`perfy_win::svcreg`; a direct registry write takes effect only at the next boot, so the SCM does
//! not show it). The rules are `rm_probe`'s (SG1A-F03, SG1S-F03). Side effects: a new service or key, a
//! changed image path, start type or registry value (the registry `Type` included), an SCM type change with
//! a driver bit before or after, a driver state change, a changed last-write time and a failed snapshot.
//! Foreign changes, never disabling: a vanished service or key other than the pinned driver's (BC-2512:
//! registering or starting a driver deletes no foreign service, and other vendors' transient services —
//! an RGB lighting utility's `<vendor>LLAccess<hex>` — disappear on their own cycle), and an SCM type change
//! of a service that is Win32-only before and after (DEC-165, BC-2731: Windows sets the bits of its per-user
//! instances such as `P9RdrService_<luid>` itself, and such a change loads no kernel code). Since DEC-176
//! (three false stops: an RGB lighting utility's driver, WSL's `P9RdrService`, Windows' `IsolationSession` at
//! every boot) the services unrelated to the helper are compared apart and all their changes are foreign ([`unrelated`]): Win32-only
//! services outside the vendor folders whose image and account stay the same, and new such services; drivers,
//! the pinned driver and services in the vendor folders keep every rule above. State changes of
//! Win32 services are neither (trigger-start services change state on their own). The snapshots are taken
//! around the initialisation only, a window of about a second, which keeps device arrivals (a driver started
//! by Plug and Play) unlikely inside it (SG1S-F04); after a resume the reference is taken once two
//! consecutive snapshots are equal (the settle phase of the supervisor, DEC-91).

/// One snapshot of the service configuration.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub services: perfy_win::Result<Vec<perfy_win::scm::ServiceEntry>>,
    pub driver: perfy_win::Result<Option<perfy_win::scm::ServiceConfig>>,
    pub registry: perfy_win::Result<Vec<perfy_win::svcreg::ServiceKey>>,
    /// The pinned driver service a comparison is attributed against (BC-2512); empty in tests that name
    /// none, which matches no service.
    pub driver_name: String,
    /// The folders of the vendor components (the Ryzen Master SDK's, PawnIO's), lower case with a trailing
    /// backslash: a service whose image is in one of them is related to the helper (DEC-176).
    pub related: Vec<String>,
}

impl Snapshot {
    /// The machine's services now; `driver` is the pinned driver service, `related` the vendor folders.
    pub fn take(driver: &str, related: &[String]) -> Snapshot {
        Snapshot {
            services: perfy_win::scm::list_services(),
            driver: perfy_win::scm::query_service(driver),
            registry: perfy_win::svcreg::snapshot(),
            driver_name: driver.to_owned(),
            related: related.iter().filter_map(|d| folder_prefix(d)).collect(),
        }
    }

    /// A snapshot with nothing in it (tests).
    #[cfg(test)]
    pub fn empty() -> Snapshot {
        Snapshot {
            services: Ok(Vec::new()),
            driver: Ok(None),
            registry: Ok(Vec::new()),
            driver_name: String::new(),
            related: Vec::new(),
        }
    }
}

/// `dir` as a prefix of image paths: lower case, forward slashes as backslashes, with one trailing backslash;
/// `None` for an empty or relative folder (it would match nothing safely, so it is left out).
pub fn folder_prefix(dir: &str) -> Option<String> {
    let d = dir
        .trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_ascii_lowercase();
    let d = d.trim_end_matches('\\');
    let absolute = d.len() >= 3 && d.as_bytes().get(1) == Some(&b':');
    absolute.then(|| format!("{d}\\"))
}

/// The executable of an image path as a lower-case path: quotes, the `\??\`, `\\?\` and `\\.\` prefixes removed,
/// forward slashes as backslashes. `\SystemRoot\` and environment variables are not expanded: the SCM reports the
/// image expanded, and the folder test ([`unrelated`]) treats a path it cannot place (an 8.3 short name, `.` or
/// `..` segments) as related, so such a service stays held to the rules (fail closed, delta review L-a).
fn image_of(path: &str) -> String {
    let p = path.trim();
    let p = match p.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => p,
    };
    let p = [r"\??\", r"\\?\", r"\\.\"]
        .iter()
        .find_map(|prefix| p.strip_prefix(prefix))
        .unwrap_or(p);
    p.replace('/', "\\").to_ascii_lowercase()
}

/// The text of a registry string value (`REG_SZ` or `REG_EXPAND_SZ`, UTF-16LE), without its terminating NULs;
/// `None` for anything else.
fn reg_text(v: &perfy_win::svcreg::RegValue) -> Option<String> {
    match v {
        perfy_win::svcreg::RegValue::Data { kind: 1 | 2, data } => {
            let units: Vec<u16> = data
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            Some(
                String::from_utf16_lossy(&units)
                    .trim_end_matches('\0')
                    .to_owned(),
            )
        }
        _ => None,
    }
}

/// Whether a registry `Type` value is a `REG_DWORD` of a Win32-only service type (`scm::is_win32_only`).
fn reg_win32_only(v: &perfy_win::svcreg::RegValue) -> bool {
    match v {
        perfy_win::svcreg::RegValue::Data { kind: 4, data } => data
            .get(..4)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .is_some_and(|b| perfy_win::scm::is_win32_only(u32::from_le_bytes(b))),
        _ => false,
    }
}

/// The names (lower case) of the services the comparison treats as unrelated to the helper (DEC-176). Both views
/// must agree that the service is a Win32 service and stays one: the SCM type (`scm::is_win32_only`, fail closed
/// on undocumented bits) and the registry key, which must be readable with a Win32-only `REG_DWORD` `Type` in every
/// snapshot that has it (a direct registry write takes effect only at the next boot, so the SCM alone would miss a
/// service turned into a driver, review H1). Then:
/// - an existing service: not the pinned driver, the same SCM image path, registry `ImagePath` and `ObjectName`
///   before and after, its image outside the vendor folders. Its start type, Win32 type bits and key write time
///   change on their own (Windows' `IsolationSession` at every boot, WSL's `P9RdrService_<luid>`);
/// - a new service: not the pinned driver, its registry `ImagePath` naming the SCM's image, outside the vendor
///   folders.
///
/// Their changes are foreign, never disabling. Anything else (a new or changed driver, a related or pinned service,
/// a moved image or account, a key that cannot be read) stays disabling.
fn unrelated(before: &Snapshot, after: &Snapshot) -> std::collections::BTreeSet<String> {
    use perfy_win::scm::is_win32_only;
    let mut out = std::collections::BTreeSet::new();
    let (Ok(bs), Ok(as_), Ok(bk), Ok(ak)) = (
        &before.services,
        &after.services,
        &before.registry,
        &after.registry,
    ) else {
        return out;
    };
    let related = |image: &str| {
        let image = image_of(image);
        // A path the prefix test cannot place counts as related (fail closed, delta review L-a).
        let unplaceable = image.contains('~') || image.contains(r"\..\") || image.contains(r"\.\");
        unplaceable
            || before
                .related
                .iter()
                .chain(&after.related)
                .any(|dir| image.starts_with(dir.as_str()))
    };
    let key = |list: &[perfy_win::svcreg::ServiceKey], name: &str| {
        list.iter()
            .find(|k| k.name.eq_ignore_ascii_case(name))
            .filter(|k| k.open_error.is_none())
            .cloned()
    };
    let pinned = |name: &str| {
        name.eq_ignore_ascii_case(&before.driver_name)
            || name.eq_ignore_ascii_case(&after.driver_name)
    };
    for a in as_ {
        if pinned(&a.name) || !is_win32_only(a.kind) {
            continue;
        }
        let Ok((a_image, _)) = &a.config else {
            continue;
        };
        let Some(ka) = key(ak, &a.name) else {
            continue;
        };
        if !ka.values.get(2).is_some_and(reg_win32_only) || related(a_image) {
            continue;
        }
        let reg_image = ka.values.first().and_then(reg_text);
        match bs.iter().find(|b| b.name.eq_ignore_ascii_case(&a.name)) {
            Some(b) => {
                let Ok((b_image, _)) = &b.config else {
                    continue;
                };
                let Some(kb) = key(bk, &b.name) else {
                    continue;
                };
                let same = is_win32_only(b.kind)
                    && kb.values.get(2).is_some_and(reg_win32_only)
                    && b_image == a_image
                    && kb.values.first() == ka.values.first()
                    && kb.values.get(3) == ka.values.get(3)
                    && !reg_image.as_deref().is_some_and(related);
                if same {
                    out.insert(a.name.to_ascii_lowercase());
                }
            }
            None => {
                // A new Win32 service: its key must name the image the SCM reports (a key written apart from the
                // SCM takes effect at the next boot) and stay outside the vendor folders.
                let agrees = reg_image
                    .as_deref()
                    .is_some_and(|r| image_of(r) == image_of(a_image) && !related(r));
                if agrees {
                    out.insert(a.name.to_ascii_lowercase());
                }
            }
        }
    }
    out
}

/// `s` with only the services (and keys) whose lower-case names `keep` accepts.
fn filtered(s: &Snapshot, keep: impl Fn(&str) -> bool) -> Snapshot {
    Snapshot {
        services: s.services.as_ref().map_err(Clone::clone).map(|l| {
            l.iter()
                .filter(|e| keep(&e.name.to_ascii_lowercase()))
                .cloned()
                .collect()
        }),
        registry: s.registry.as_ref().map_err(Clone::clone).map(|l| {
            l.iter()
                .filter(|k| keep(&k.name.to_ascii_lowercase()))
                .cloned()
                .collect()
        }),
        ..s.clone()
    }
}

/// The differences between two snapshots, split by attribution (BC-2512).
#[derive(Debug, Default)]
pub struct Effects {
    /// Differences the vendor component is held to: they kill the helper and disable the source.
    pub disabling: Vec<String>,
    /// Changes not attributed to the vendor component, never disabling: foreign services and keys that
    /// disappeared in the window (BC-2512) and SCM type changes of Win32-only services (DEC-165). The
    /// supervisor names them in the passed-check event at `Running`; the comparison at the other ends of the
    /// window uses `disabling` only and does not log them.
    pub foreign: Vec<String>,
}

impl Effects {
    /// No difference at all (a settle step's equal snapshots).
    pub fn is_empty(&self) -> bool {
        self.disabling.is_empty() && self.foreign.is_empty()
    }

    /// Every difference, disabling first (a settle phase's change log).
    pub fn into_changes(self) -> Vec<String> {
        let mut out = self.disabling;
        out.extend(self.foreign);
        out
    }
}

/// The differences between two snapshots, by name. Win32 service state changes are not listed. The services
/// unrelated to the helper ([`unrelated`], DEC-176) are compared on their own and every difference of theirs is
/// foreign, named "(unrelated Win32 service)".
pub fn compare(before: &Snapshot, after: &Snapshot) -> Effects {
    let skip = unrelated(before, after);
    if skip.is_empty() {
        return compare_all(before, after);
    }
    let mut fx = compare_all(
        &filtered(before, |n| !skip.contains(n)),
        &filtered(after, |n| !skip.contains(n)),
    );
    let (b, a) = (
        filtered(before, |n| skip.contains(n)),
        filtered(after, |n| skip.contains(n)),
    );
    let mut theirs = Vec::new();
    if let (Ok(bs), Ok(as_)) = (&b.services, &a.services) {
        let d = perfy_win::scm::diff(bs, as_, &before.driver_name);
        theirs.extend(d.side_effects);
        theirs.extend(d.foreign_changes);
    }
    if let (Ok(bk), Ok(ak)) = (&b.registry, &a.registry) {
        let d = perfy_win::svcreg::diff(bk, ak, &before.driver_name);
        theirs.extend(d.side_effects);
        theirs.extend(d.foreign_changes);
    }
    fx.foreign.extend(
        theirs
            .into_iter()
            .map(|t| format!("{t} (unrelated Win32 service)")),
    );
    fx
}

/// [`compare`] without the split of unrelated services: every service is held to the rules.
fn compare_all(before: &Snapshot, after: &Snapshot) -> Effects {
    let pinned = &before.driver_name;
    let (mut out, mut foreign) = match (&before.services, &after.services) {
        (Ok(b), Ok(a)) => {
            let d = perfy_win::scm::diff(b, a, pinned);
            (d.side_effects, d.foreign_changes)
        }
        _ => (vec!["a service snapshot failed".to_owned()], Vec::new()),
    };
    match (&before.driver, &after.driver) {
        (Ok(Some(b)), Ok(Some(a))) => out.extend(perfy_win::scm::config_diff(b, a)),
        (Ok(None), Ok(None)) => {}
        _ => out.push("the driver configuration could not be read twice".to_owned()),
    }
    match (&before.registry, &after.registry) {
        (Ok(b), Ok(a)) => {
            let d = perfy_win::svcreg::diff(b, a, pinned);
            out.extend(d.side_effects);
            foreign.extend(d.foreign_changes);
        }
        _ => out.push("a service registry snapshot failed".to_owned()),
    }
    Effects {
        disabling: out,
        foreign,
    }
}

/// The disabling side effects between two snapshots, by name; empty when there is none.
pub fn side_effects(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    compare(before, after).disabling
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use perfy_win::scm::{RUNNING, ServiceConfig, ServiceEntry};

    fn entry(name: &str, kind: u32, state: u32) -> ServiceEntry {
        ServiceEntry {
            name: name.to_owned(),
            kind,
            state,
            config: Ok((format!("\\SystemRoot\\{name}.sys"), 3)),
        }
    }

    fn with(services: Vec<ServiceEntry>) -> Snapshot {
        Snapshot {
            services: Ok(services),
            ..Snapshot::empty()
        }
    }

    /// A new driver service, a driver that started, a changed pinned driver and a failed snapshot are side
    /// effects; a Win32 service that started is not.
    #[test]
    fn service_changes_are_side_effects_but_win32_state_changes_are_not() {
        let base = with(vec![entry("Drv", 1, 1), entry("Svc", 0x10, 1)]);
        assert!(side_effects(&base, &base).is_empty());
        let svc_started = with(vec![entry("Drv", 1, 1), entry("Svc", 0x10, RUNNING)]);
        assert!(side_effects(&base, &svc_started).is_empty());
        let drv_started = with(vec![entry("Drv", 1, RUNNING), entry("Svc", 0x10, 1)]);
        assert_eq!(side_effects(&base, &drv_started).len(), 1);
        let added = with(vec![
            entry("Drv", 1, 1),
            entry("NewDrv", 1, 1),
            entry("Svc", 0x10, 1),
        ]);
        assert_eq!(
            side_effects(&base, &added),
            ["new service NewDrv"],
            "named in the record"
        );
        let failed = Snapshot {
            registry: Err(perfy_win::Error::last("test")),
            ..base.clone()
        };
        assert_eq!(
            side_effects(&base, &failed),
            ["a service registry snapshot failed"]
        );
        let config = ServiceConfig {
            image_path: "\\??\\C:\\WINDOWS\\system32\\x.sys".to_owned(),
            start_type: 2,
            kind: 1,
            state: RUNNING,
        };
        let pinned = Snapshot {
            driver: Ok(Some(config.clone())),
            ..base.clone()
        };
        let mut moved = config;
        moved.start_type = 3;
        let changed = Snapshot {
            driver: Ok(Some(moved)),
            ..base.clone()
        };
        assert_eq!(side_effects(&pinned, &changed).len(), 1);
        assert_eq!(side_effects(&pinned, &base).len(), 1, "driver vanished");
    }

    /// BC-2512 (next step 86): a foreign service and its key that disappear in the window (an RGB lighting
    /// utility's transient driver service) are foreign changes, not side effects; the pinned driver's
    /// disappearance still disables.
    #[test]
    fn a_foreign_service_that_disappears_is_no_side_effect() {
        let key = |name: &str| perfy_win::svcreg::ServiceKey {
            name: name.to_owned(),
            last_write: 1,
            open_error: None,
            values: [
                perfy_win::svcreg::RegValue::Missing,
                perfy_win::svcreg::RegValue::Missing,
                perfy_win::svcreg::RegValue::Missing,
                perfy_win::svcreg::RegValue::Missing,
            ],
        };
        let before = Snapshot {
            services: Ok(vec![
                entry("Drv", 1, RUNNING),
                entry("VendorFake", 1, RUNNING),
            ]),
            registry: Ok(vec![key("Drv"), key("VendorFake")]),
            driver_name: "Drv".to_owned(),
            ..Snapshot::empty()
        };
        let after = Snapshot {
            services: Ok(vec![entry("Drv", 1, RUNNING)]),
            registry: Ok(vec![key("Drv")]),
            ..before.clone()
        };
        let fx = compare(&before, &after);
        assert!(fx.disabling.is_empty(), "{fx:?}");
        assert_eq!(
            fx.foreign,
            [
                "service VendorFake disappeared",
                "service key VendorFake disappeared"
            ]
        );
        assert!(side_effects(&before, &after).is_empty());
        let pinned_gone = Snapshot {
            services: Ok(vec![entry("VendorFake", 1, RUNNING)]),
            registry: Ok(vec![key("VendorFake")]),
            ..before.clone()
        };
        let fx = compare(&before, &pinned_gone);
        assert_eq!(
            fx.disabling,
            ["service Drv disappeared", "service key Drv disappeared"]
        );
        assert!(fx.foreign.is_empty(), "{fx:?}");
    }

    /// DEC-165, BC-2731: a type change of a Win32-only service (Windows' per-user instance
    /// `P9RdrService_<luid>`, 0xE0 to 0xF0) is a foreign change; a user service that becomes a driver
    /// still disables.
    #[test]
    fn a_win32_only_type_change_is_no_side_effect() {
        let user = |kind: u32| {
            with(vec![
                entry("Drv", 1, RUNNING),
                entry("P9RdrService_b2af4", kind, 1),
            ])
        };
        let fx = compare(&user(0xE0), &user(0xF0));
        assert_eq!(
            (fx.disabling, fx.foreign),
            (
                Vec::<String>::new(),
                vec![
                    "service P9RdrService_b2af4 changed type (0xE0 to 0xF0, no driver bit)"
                        .to_owned()
                ]
            )
        );
        assert_eq!(
            side_effects(&user(0xE0), &user(0xE1)),
            ["service P9RdrService_b2af4 changed type"]
        );
    }

    /// SVC-F01, SVC-F05: a type change made through the SCM's configuration (`ChangeServiceConfigW` from
    /// own to shared process) also writes the registry `Type` and moves the key's last-write time: for a service
    /// related to the helper (its image in a vendor folder) the exempted SCM line is a foreign change, but the
    /// registry change still disables. Since DEC-176 the same change of an unrelated Win32 service, its image and
    /// account unchanged, is foreign in full.
    #[test]
    fn a_configured_type_change_disables_through_the_registry() {
        let image = format!(r"{SDK}\vendor.exe");
        let state = |kind: u32, last_write: u64, image: &str| {
            let key = perfy_win::svcreg::ServiceKey {
                name: "VendorSvc".to_owned(),
                last_write,
                open_error: None,
                values: [
                    perfy_win::svcreg::RegValue::Missing,
                    perfy_win::svcreg::RegValue::Missing,
                    perfy_win::svcreg::RegValue::Data {
                        kind: 4,
                        data: kind.to_le_bytes().to_vec(),
                    },
                    perfy_win::svcreg::RegValue::Missing,
                ],
            };
            Snapshot {
                services: Ok(vec![svc("VendorSvc", kind, image, 3)]),
                registry: Ok(vec![key]),
                related: vec![folder_prefix(SDK).unwrap()],
                ..Snapshot::empty()
            }
        };
        let fx = compare(&state(0x10, 100, &image), &state(0x20, 200, &image));
        assert_eq!(
            (fx.disabling, fx.foreign),
            (
                vec!["service key VendorSvc changed its Type".to_owned()],
                vec!["service VendorSvc changed type (0x10 to 0x20, no driver bit)".to_owned()]
            )
        );
        let elsewhere = r"C:\Program Files\Other\other.exe";
        let fx = compare(&state(0x10, 100, elsewhere), &state(0x20, 200, elsewhere));
        assert!(fx.disabling.is_empty(), "{fx:?}");
        assert_eq!(fx.foreign.len(), 2, "{fx:?}");
    }

    /// A service with an image path and its key with `ImagePath`, `Start`, `Type` and `ObjectName`.
    fn svc(name: &str, kind: u32, image: &str, start: u32) -> ServiceEntry {
        ServiceEntry {
            name: name.to_owned(),
            kind,
            state: 1,
            config: Ok((image.to_owned(), start)),
        }
    }

    fn reg(
        name: &str,
        image: &str,
        start: u32,
        kind: u32,
        account: &str,
        last_write: u64,
    ) -> perfy_win::svcreg::ServiceKey {
        let text = |t: &str| perfy_win::svcreg::RegValue::Data {
            kind: 2,
            data: t.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        };
        let dword = |v: u32| perfy_win::svcreg::RegValue::Data {
            kind: 4,
            data: v.to_le_bytes().to_vec(),
        };
        perfy_win::svcreg::ServiceKey {
            name: name.to_owned(),
            last_write,
            open_error: None,
            values: [text(image), dword(start), dword(kind), text(account)],
        }
    }

    const ISO: &str = r"C:\WINDOWS\system32\svchost.exe -k IsolationSession -p";
    const SDK: &str = r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin";

    /// Windows' `IsolationSession` (Win32, svchost) at a given start type, with the pinned driver beside it.
    fn machine(start: u32, image: &str, account: &str, last_write: u64) -> Snapshot {
        Snapshot {
            services: Ok(vec![
                entry("Drv", 1, RUNNING),
                svc("IsolationSession", 0x20, image, start),
            ]),
            registry: Ok(vec![reg(
                "IsolationSession",
                image,
                start,
                0x20,
                account,
                last_write,
            )]),
            driver_name: "Drv".to_owned(),
            related: vec![folder_prefix(SDK).unwrap()],
            ..Snapshot::empty()
        }
    }

    /// DEC-176: Windows sets `IsolationSession` to automatic at every boot and back to manual a minute later; in
    /// the helper's window that start type change (in the SCM and its key, with the key's write time) is foreign,
    /// named, and does not disable (the false stop of 2026-11-05).
    #[test]
    fn an_unrelated_win32_service_that_changes_its_start_type_is_foreign() {
        let fx = compare(
            &machine(2, ISO, "LocalSystem", 1),
            &machine(3, ISO, "LocalSystem", 2),
        );
        assert!(fx.disabling.is_empty(), "{fx:?}");
        assert!(!fx.foreign.is_empty());
        assert!(
            fx.foreign
                .iter()
                .all(|f| f.contains("IsolationSession") && f.ends_with("(unrelated Win32 service)")),
            "{fx:?}"
        );
    }

    /// DEC-176: the same service repointed to another program, or moved to another account, still disables;
    /// so does one whose image is in a vendor folder.
    #[test]
    fn a_moved_image_or_account_or_a_related_service_still_disables() {
        let before = machine(2, ISO, "LocalSystem", 1);
        let moved = machine(2, r"C:\Users\Public\x.exe", "LocalSystem", 2);
        assert!(
            !compare(&before, &moved).disabling.is_empty(),
            "image moved"
        );
        let account = machine(2, ISO, "NT AUTHORITY\\LocalService", 2);
        assert!(
            !compare(&before, &account).disabling.is_empty(),
            "account moved"
        );
        let sdk_image = format!(r#""{SDK}\RmHelper.exe""#);
        let related = compare(
            &machine(2, &sdk_image, "LocalSystem", 1),
            &machine(3, &sdk_image, "LocalSystem", 2),
        );
        assert!(!related.disabling.is_empty(), "{related:?}");
    }

    /// DEC-176, the user's pick: a new driver disables whoever made it (an RGB lighting utility's
    /// `<vendor>LLAccess<hex>` still would); a new Win32 service outside the vendor folders is foreign; one inside
    /// them disables.
    #[test]
    fn a_new_driver_disables_and_a_new_unrelated_win32_service_does_not() {
        let base = machine(3, ISO, "LocalSystem", 1);
        // A new service as the SCM reports it, with its key (`key_kind` its registry `Type`, `key_image` its
        // registry `ImagePath`).
        let with_new = |e: ServiceEntry, key_kind: u32, key_image: &str| {
            let mut s = base.clone();
            if let Ok(l) = s.registry.as_mut() {
                l.push(reg(&e.name, key_image, 3, key_kind, "LocalSystem", 9));
            }
            if let Ok(l) = s.services.as_mut() {
                l.push(e);
            }
            s
        };
        let sys = r"\??\C:\Windows\temp\c.sys";
        let driver = with_new(svc("VendorLLAccessAB12", 1, sys, 3), 1, sys);
        assert!(
            !compare(&base, &driver).disabling.is_empty(),
            "a new driver"
        );
        let exe = r"C:\Program Files\Vendor\u.exe";
        let win32 = with_new(svc("VendorUpdater", 0x10, exe, 3), 0x10, exe);
        let fx = compare(&base, &win32);
        assert!(fx.disabling.is_empty(), "{fx:?}");
        assert_eq!(
            fx.foreign,
            [
                "new service VendorUpdater (unrelated Win32 service)",
                "new service key VendorUpdater (unrelated Win32 service)"
            ]
        );
        let in_sdk_image = format!(r"{SDK}\u.exe");
        let in_sdk = with_new(
            svc("RmUpdater", 0x10, &in_sdk_image, 3),
            0x10,
            &in_sdk_image,
        );
        assert!(
            !compare(&base, &in_sdk).disabling.is_empty(),
            "a new service in the SDK folder"
        );
        // Review H1: the SCM says Win32, but the key was written as a boot-start driver (it takes effect at the
        // next boot), or it names another image, or it is missing: each still disables.
        let as_driver = with_new(svc("X", 0x10, exe, 3), 1, sys);
        assert!(
            !compare(&base, &as_driver).disabling.is_empty(),
            "key Type 1"
        );
        let other_image = with_new(svc("Y", 0x10, exe, 3), 0x10, r"C:\ProgramData\y.exe");
        assert!(
            !compare(&base, &other_image).disabling.is_empty(),
            "key image differs"
        );
        let mut keyless = base.clone();
        if let Ok(l) = keyless.services.as_mut() {
            l.push(svc("Z", 0x10, exe, 3));
        }
        assert!(!compare(&base, &keyless).disabling.is_empty(), "no key");
    }

    /// Review H1, M1: an existing unrelated Win32 service whose registry `Type` turns into a driver (written behind
    /// the SCM, effective at the next boot), or whose SCM type has an undocumented bit, still disables.
    #[test]
    fn a_service_turned_into_a_driver_in_its_key_still_disables() {
        let before = machine(2, ISO, "LocalSystem", 1);
        let mut after = machine(2, ISO, "LocalSystem", 2);
        if let Ok(l) = after.registry.as_mut() {
            l[0] = reg("IsolationSession", ISO, 1, 1, "LocalSystem", 2);
        }
        assert!(!compare(&before, &after).disabling.is_empty(), "key Type 1");
        let undocumented = |kind: u32| Snapshot {
            services: Ok(vec![
                entry("Drv", 1, RUNNING),
                svc("IsolationSession", kind, ISO, 3),
            ]),
            ..machine(3, ISO, "LocalSystem", 1)
        };
        assert!(
            !compare(&undocumented(0x20), &undocumented(0x420))
                .disabling
                .is_empty(),
            "an undocumented bit is not Win32-only"
        );
    }

    /// Delta review L-a: an existing Win32 service whose image path uses an 8.3 short name or `..` segments (it
    /// could be in a vendor folder) is held to the rules: its start type change still disables.
    #[test]
    fn an_image_path_that_cannot_be_placed_counts_as_related() {
        for image in [
            r"C:\PROGRA~1\AMD\RYZENM~1\bin\svc.exe",
            r"C:\Program Files\Other\..\AMD\RyzenMasterMonitoringSDK\svc.exe",
        ] {
            let fx = compare(
                &machine(2, image, "LocalSystem", 1),
                &machine(3, image, "LocalSystem", 2),
            );
            assert!(!fx.disabling.is_empty(), "{image}: {fx:?}");
        }
    }

    #[test]
    fn a_folder_prefix_is_absolute_lower_case_with_one_backslash() {
        assert_eq!(
            folder_prefix(r"C:\Program Files\PawnIO\").as_deref(),
            Some(r"c:\program files\pawnio\")
        );
        assert_eq!(
            folder_prefix("\"D:/Tools/SDK\"").as_deref(),
            Some(r"d:\tools\sdk\")
        );
        assert_eq!(folder_prefix(""), None);
        assert_eq!(folder_prefix(r"relative\dir"), None);
        assert_eq!(image_of(r#""C:\A B\x.exe" -k y"#), r"c:\a b\x.exe");
        assert_eq!(image_of(r"\??\C:\X\y.sys"), r"c:\x\y.sys");
    }

    /// The machine compared with itself shows nothing (the real snapshot functions, read-only).
    #[test]
    fn the_real_snapshot_compares_equal_to_itself() {
        let s = Snapshot::take("PerfyNoSuchDriver0f3a", &[]);
        assert!(s.services.is_ok() && s.registry.is_ok());
        assert_eq!(s.driver.as_ref().unwrap(), &None);
        assert!(side_effects(&s, &s).is_empty());
    }
}
