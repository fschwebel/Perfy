//! Checks the application manifest embedded in every shipped executable, and the application icon (M5.9):
//! `perfy` and `perfy-agent` carry one `RT_GROUP_ICON` (ID 1) whose entries name embedded PNG `RT_ICON`s; the
//! other shipped binaries carry no icon resource.

use crate::pe::Pe;

/// Expected manifest content per binary: (binary, required fragments).
const EXPECTED: &[(&str, &[&str])] = &[
    ("perfy-collector", &[]),
    ("perfy-broker", &[]),
    ("perfy-probe", &[]),
    ("rm_probe", &[]),
    (
        "perfy-agent",
        &["<dpiAwareness", "PerMonitorV2</dpiAwareness>"],
    ),
    (
        "perfy",
        &[
            "<dpiAwareness",
            "PerMonitorV2</dpiAwareness>",
            "<consoleAllocationPolicy",
            "detached</consoleAllocationPolicy>",
        ],
    ),
];

/// Shipped binaries that carry the application icon; the others in [`EXPECTED`] carry none.
const WITH_ICON: &[&str] = &["perfy", "perfy-agent"];

const RT_ICON: u32 = crate::icon::RT_ICON as u32;
const RT_GROUP_ICON: u32 = crate::icon::RT_GROUP_ICON as u32;

/// Fragments every manifest must contain.
const COMMON: &[&str] = &[
    "{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}",
    "true</longPathAware>",
    "UTF-8</activeCodePage>",
    "level=\"asInvoker\"",
];

/// Fragments no manifest may contain.
const FORBIDDEN: &[&str] = &[
    "requireAdministrator",
    "highestAvailable",
    "uiAccess=\"true\"",
];

/// Problems found in one manifest (empty when it is as expected). Attribute quotes, spacing around `=`
/// and, for the forbidden fragments, letter case are normalised first: the MSVC linker writes
/// single-quoted attributes.
pub fn problems(manifest: &str, required: &[&str]) -> Vec<String> {
    let compact = manifest
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('\'', "\"")
        .replace(" =", "=")
        .replace("= ", "=");
    let lower = compact.to_ascii_lowercase();
    let mut out = Vec::new();
    for fragment in COMMON.iter().chain(required) {
        if !compact.contains(fragment) {
            out.push(format!("missing {fragment}"));
        }
    }
    for fragment in FORBIDDEN {
        if lower.contains(&fragment.to_ascii_lowercase()) {
            out.push(format!("forbidden {fragment}"));
        }
    }
    out
}

/// Manifest problems of one executable image: the full expectation for the four shipped binaries, and
/// only the forbidden fragments for any other executable (test binaries).
pub fn image_manifest_problems(name: &str, bytes: &[u8]) -> Vec<String> {
    let manifest = match Pe::parse(bytes).and_then(|pe| pe.manifest()) {
        Ok(m) => m,
        Err(e) => return vec![format!("cannot read the manifest: {e}")],
    };
    match (EXPECTED.iter().find(|(bin, _)| *bin == name), manifest) {
        (Some((_, required)), Some(m)) => problems(&m, required),
        (Some(_), None) => vec!["no embedded manifest".to_owned()],
        (None, Some(m)) => {
            let lower = m.replace('\'', "\"").replace(' ', "").to_ascii_lowercase();
            FORBIDDEN
                .iter()
                .filter(|f| lower.contains(&f.to_ascii_lowercase()))
                .map(|f| format!("forbidden {f}"))
                .collect()
        }
        (None, None) => Vec::new(),
    }
}

/// Icon problems of one executable image: for `perfy` and `perfy-agent`, exactly one icon group, ID 1, with one
/// entry per raster of `cargo xtask icon`, each naming an `RT_ICON` that holds a PNG of the stated length; for the
/// other shipped binaries, no icon resource at all; nothing for any other executable (test binaries).
pub fn icon_problems(name: &str, bytes: &[u8]) -> Vec<String> {
    if !EXPECTED.iter().any(|(bin, _)| *bin == name) {
        return Vec::new();
    }
    match image_icon_problems(WITH_ICON.contains(&name), bytes) {
        Ok(found) => found,
        Err(e) => vec![format!("cannot read the icon resources: {e}")],
    }
}

fn image_icon_problems(with_icon: bool, bytes: &[u8]) -> Result<Vec<String>, crate::pe::PeError> {
    let pe = Pe::parse(bytes)?;
    let groups = pe.resource_ids(RT_GROUP_ICON)?;
    let icons = pe.resource_ids(RT_ICON)?;
    if !with_icon {
        return Ok(if groups.is_empty() && icons.is_empty() {
            Vec::new()
        } else {
            vec![format!(
                "unexpected icon resources ({} group, {} icon)",
                groups.len(),
                icons.len()
            )]
        });
    }
    let want = u32::from(crate::icon::GROUP_ID);
    if groups != [Some(want)] {
        return Ok(vec![format!(
            "expected one RT_GROUP_ICON with ID {want}, found {groups:?}"
        )]);
    }
    let Some(group) = pe.resource_data(RT_GROUP_ICON, want)? else {
        return Ok(vec!["the RT_GROUP_ICON has no data".to_owned()]);
    };
    let count = match group.get(4..6) {
        Some(c) if group.get(..4) == Some(&[0, 0, 1, 0][..]) => {
            usize::from(u16::from_le_bytes([c[0], c[1]]))
        }
        _ => {
            return Ok(vec![
                "the RT_GROUP_ICON header is not an icon directory".to_owned(),
            ]);
        }
    };
    let mut out = Vec::new();
    if count != crate::icon::RASTERS.len() || group.len() != 6 + 14 * count {
        out.push(format!(
            "the icon group lists {count} entries in {} bytes, expected {}",
            group.len(),
            crate::icon::RASTERS.len()
        ));
        return Ok(out);
    }
    if icons.len() != count {
        out.push(format!(
            "{} RT_ICON resources for {count} group entries",
            icons.len()
        ));
    }
    for e in group[6..].as_chunks::<14>().0 {
        let length = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let id = u32::from(u16::from_le_bytes([e[12], e[13]]));
        match pe.resource_data(RT_ICON, id)? {
            None => out.push(format!(
                "the icon group names RT_ICON {id}, which is missing"
            )),
            Some(data) if data.len() != length || !data.starts_with(crate::png::SIGNATURE) => {
                out.push(format!(
                    "RT_ICON {id} is not the {length}-byte PNG its group entry states"
                ));
            }
            Some(_) => {}
        }
    }
    Ok(out)
}

/// Import problems of one executable against its allow-list. The release-only `hardening` command checks
/// the same lists; checking them here on the per-commit debug build catches an import added by a commit
/// (imports do not depend on the profile).
pub fn import_problems_of(bin: &str, bytes: &[u8]) -> Vec<String> {
    match Pe::parse(bytes).and_then(|pe| pe.imported_dlls()) {
        Ok(dlls) => crate::hardening::import_problems(&dlls, crate::hardening::binary_dlls(bin)),
        Err(e) => vec![format!("cannot read the import tables: {e}")],
    }
}

pub fn run() -> bool {
    let exes = match crate::artifacts::build_executables(&[
        "build",
        "--locked",
        "--quiet",
        "--workspace",
        "--bins",
    ]) {
        Ok(exes) => exes,
        Err(e) => {
            eprintln!("manifests: {e}");
            return false;
        }
    };
    let mut ok = true;
    for (bin, _) in EXPECTED {
        let Some(path) = exes.iter().find(|p| crate::artifacts::stem(p) == *bin) else {
            eprintln!("manifests: cargo did not report an executable for {bin}");
            ok = false;
            continue;
        };
        let found = match std::fs::read(path) {
            Ok(bytes) => {
                let mut found = image_manifest_problems(bin, &bytes);
                found.extend(import_problems_of(bin, &bytes));
                found.extend(icon_problems(bin, &bytes));
                found
            }
            Err(e) => vec![e.to_string()],
        };
        if found.is_empty() {
            println!("manifests: {bin} ok (manifest, imports and icon)");
        } else {
            eprintln!("manifests: {bin}: {}", found.join("; "));
            ok = false;
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"<assembly><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
        <longPathAware>true</longPathAware> <activeCodePage>UTF-8</activeCodePage>
        <requestedExecutionLevel level='asInvoker' uiAccess='false'/></assembly>"#;

    #[test]
    fn an_image_without_icon_resources_passes_only_where_none_is_expected() {
        let exe =
            std::fs::read(std::env::current_exe().expect("test exe path")).expect("read test exe");
        assert!(icon_problems("perfy-collector", &exe).is_empty());
        assert!(icon_problems("perfy-broker", &exe).is_empty());
        assert!(icon_problems("perfy_elevated_tests-0123", &exe).is_empty());
        for bin in WITH_ICON {
            let found = icon_problems(bin, &exe);
            assert!(
                found.iter().any(|p| p.contains("RT_GROUP_ICON")),
                "{bin}: {found:?}"
            );
        }
    }

    #[test]
    fn accepts_a_complete_manifest() {
        assert!(problems(GOOD, &[]).is_empty(), "{:?}", problems(GOOD, &[]));
    }

    #[test]
    fn reports_missing_and_forbidden_fragments() {
        let bad = GOOD.replace("asInvoker", "requireAdministrator");
        let found = problems(&bad, &["PerMonitorV2</dpiAwareness>"]);
        assert!(found.iter().any(|p| p.contains("asInvoker")), "{found:?}");
        assert!(
            found.iter().any(|p| p.contains("PerMonitorV2")),
            "{found:?}"
        );
        assert!(
            found.iter().any(|p| p.contains("requireAdministrator")),
            "{found:?}"
        );
    }

    #[test]
    fn ui_access_true_is_forbidden_in_any_quoting_case_or_spacing() {
        for variant in [
            "uiAccess='true'",
            "uiAccess=\"true\"",
            "uiAccess = 'TRUE'",
            "UIACCESS=\"True\"",
        ] {
            let manifest = GOOD.replace("uiAccess='false'", variant);
            let found = problems(&manifest, &[]);
            assert!(
                found.iter().any(|p| p.contains("uiAccess")),
                "{variant}: {found:?}"
            );
        }
    }
}
