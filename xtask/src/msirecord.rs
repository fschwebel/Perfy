//! The lint record that binds a built package to its audit (D-F01, C1-F05). `cargo xtask msi` writes
//! `target\msi\<package>.lint.json` after the lint passed: the package SHA-256 (read before and after the lint,
//! and equal), the commit and whether the build inputs were clean, the lint result (`ok`, or `blessed` when the
//! golden was rewritten), the golden's SHA-256, the VC runtime pin, the broker's build features (`rmsdk`, M4b.7),
//! the bundled PresentMon release and SHA-256 (M8) and the SHA-256 of every payload file. `cargo xtask stage`
//! accepts a `.msi` payload only when such a record exists for that exact file, from the current commit, with a
//! clean tree, `lint: ok`, the rmsdk broker and the pinned PresentMon. Builds are not reproducible, so the record is the only
//! link between the audited build and the staged file.
//!
//! The record is a flat JSON object of string values, written and read only here (std only, no escapes:
//! every value is checked to be printable ASCII without `"` or `\`).

use std::path::{Path, PathBuf};

/// The paths whose changes affect the package; a build with any of them modified is recorded as dirty.
pub const BUILD_INPUTS: [&str; 7] = [
    "crates",
    "xtask",
    "installer",
    "Cargo.toml",
    "Cargo.lock",
    ".cargo",
    "rust-toolchain.toml",
];

/// `target\msi\<file name>.lint.json`.
pub fn path_for(repo: &Path, package_file_name: &str) -> PathBuf {
    repo.join("target")
        .join("msi")
        .join(format!("{package_file_name}.lint.json"))
}

fn plain(value: &str) -> bool {
    value
        .bytes()
        .all(|b| (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\')
}

/// Renders the record; refuses a key or value that would need escaping.
pub fn render(pairs: &[(String, String)]) -> Result<String, String> {
    let mut out = String::from("{\n");
    for (i, (k, v)) in pairs.iter().enumerate() {
        if !plain(k) || !plain(v) || k.is_empty() {
            return Err(format!(
                "record field {k:?} cannot be written without escapes"
            ));
        }
        let comma = if i + 1 < pairs.len() { "," } else { "" };
        out.push_str(&format!("  \"{k}\": \"{v}\"{comma}\n"));
    }
    out.push_str("}\n");
    Ok(out)
}

/// Parses a record written by [`render`]; anything else is an error.
pub fn parse(text: &str) -> Result<Vec<(String, String)>, String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.first() != Some(&"{") || lines.last() != Some(&"}") {
        return Err("not a lint record".into());
    }
    let body = &lines[1..lines.len() - 1];
    let mut pairs = Vec::new();
    for (i, line) in body.iter().enumerate() {
        let last = i + 1 == body.len();
        let line = if last {
            *line
        } else {
            line.strip_suffix(',')
                .ok_or("a record line lacks its comma")?
        };
        let inner = line
            .strip_prefix("  \"")
            .and_then(|l| l.strip_suffix('"'))
            .ok_or_else(|| format!("malformed record line {line:?}"))?;
        let (k, v) = inner
            .split_once("\": \"")
            .ok_or_else(|| format!("malformed record line {line:?}"))?;
        if k.is_empty()
            || !plain(k)
            || !plain(v)
            || pairs.iter().any(|(p, _): &(String, String)| p == k)
        {
            return Err(format!("malformed or repeated record field {k:?}"));
        }
        pairs.push((k.to_owned(), v.to_owned()));
    }
    Ok(pairs)
}

fn get<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map_or("", |(_, v)| v.as_str())
}

/// Why `cargo xtask stage` refuses a `.msi` payload (empty: accepted). `record` is the record's text, if any;
/// `sha256` the payload's actual SHA-256 (upper case); `head` the current commit.
pub fn stage_problems(record: Option<&str>, sha256: &str, head: &str) -> Vec<String> {
    let Some(text) = record else {
        return vec![
            "no lint record: build and lint this package with `cargo xtask msi` at the current commit".into(),
        ];
    };
    let pairs = match parse(text) {
        Ok(p) => p,
        Err(e) => return vec![format!("unreadable lint record: {e}")],
    };
    let mut out = Vec::new();
    if !get(&pairs, "sha256").eq_ignore_ascii_case(sha256) {
        out.push(format!(
            "the lint record is for SHA-256 {}, not for this file ({sha256})",
            get(&pairs, "sha256")
        ));
    }
    if get(&pairs, "lint") != "ok" {
        out.push(format!(
            "the lint result is {:?}, not \"ok\" (a blessed build is not an audited one)",
            get(&pairs, "lint")
        ));
    }
    if get(&pairs, "commit") != head {
        out.push(format!(
            "the package was built at commit {:?}, not at the current commit {head}",
            get(&pairs, "commit")
        ));
    }
    if get(&pairs, "tree") != "clean" {
        out.push("the package was built from modified build inputs".into());
    }
    // M4b.7: a package whose broker lacks the Ryzen Master shim would install a broker that reports
    // BuiltWithoutFeature; records written before M4b.7 have no such field.
    if get(&pairs, "broker_features") != "rmsdk" {
        out.push(format!(
            "the package's broker was not built with feature rmsdk (broker_features {:?})",
            get(&pairs, "broker_features")
        ));
    }
    // M8: the FrameTiming feature carries exactly the pinned PresentMon (checked by `cargo xtask msi` against the
    // pin before packaging and by the lint on the packed bytes); records written before M8 have no such field.
    let presentmon = format!(
        "{} {}",
        crate::presentmon::RELEASE,
        crate::presentmon::SHA256
    );
    if get(&pairs, "presentmon") != presentmon
        || !get(&pairs, &format!("payload {}", crate::presentmon::FILE_NAME))
            .eq_ignore_ascii_case(crate::presentmon::SHA256)
    {
        out.push(format!(
            "the package does not carry the pinned PresentMon {presentmon} (presentmon {:?})",
            get(&pairs, "presentmon")
        ));
    }
    out
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = crate::gitcmd::git(repo)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {} failed", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The current commit.
pub fn head(repo: &Path) -> Result<String, String> {
    git(repo, &["rev-parse", "HEAD"])
}

/// `clean` or `dirty` for [`BUILD_INPUTS`] (untracked files included).
pub fn tree_state(repo: &Path) -> Result<&'static str, String> {
    let mut args = vec!["status", "--porcelain", "--"];
    args.extend(BUILD_INPUTS);
    Ok(if git(repo, &args)?.is_empty() {
        "clean"
    } else {
        "dirty"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "6F54A50E870498AEDE2AECF373A6D79FD18F6E46F6B381E5A32879B80C0D8B43";
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// The record's key of the pinned PresentMon payload.
    fn payload_key() -> String {
        format!("payload {}", crate::presentmon::FILE_NAME)
    }

    /// A record of a package carrying the pinned PresentMon (taken from the pin, so a pin change needs no edit here).
    fn record(changes: &[(&str, &str)]) -> String {
        let presentmon = format!(
            "{} {}",
            crate::presentmon::RELEASE,
            crate::presentmon::SHA256
        );
        let payload = crate::presentmon::SHA256.to_ascii_uppercase();
        let payload_key = payload_key();
        let mut pairs: Vec<(String, String)> = [
            ("package", "perfy-0.1.84-x64.msi"),
            ("sha256", SHA),
            ("commit", HEAD),
            ("tree", "clean"),
            ("lint", "ok"),
            ("broker_features", "rmsdk"),
            ("presentmon", presentmon.as_str()),
            (payload_key.as_str(), payload.as_str()),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        for (k, v) in changes {
            pairs.iter_mut().find(|(p, _)| p == k).unwrap().1 = (*v).to_owned();
        }
        render(&pairs).unwrap()
    }

    #[test]
    fn records_round_trip_and_refuse_escapes() {
        let pairs = vec![
            ("a".to_owned(), "1".to_owned()),
            ("b".to_owned(), "x y".to_owned()),
        ];
        assert_eq!(parse(&render(&pairs).unwrap()).unwrap(), pairs);
        assert!(render(&[("a".to_owned(), "q\"".to_owned())]).is_err());
        assert!(render(&[("a".to_owned(), "C:\\x".to_owned())]).is_err());
        assert!(
            parse("{\n  \"a\": \"1\"\n  \"b\": \"2\"\n}").is_err(),
            "missing comma"
        );
        assert!(
            parse("{\n  \"a\": \"1\",\n  \"a\": \"2\"\n}").is_err(),
            "repeated key"
        );
        assert!(parse("not json").is_err());
    }

    /// Regression (D-F01, C1-F05, BC-73): stage accepts a `.msi` only with a record of that exact file, linted
    /// (not blessed), from the current commit and a clean tree.
    #[test]
    fn stage_accepts_only_a_package_linted_at_this_commit() {
        assert!(stage_problems(Some(&record(&[])), SHA, HEAD).is_empty());
        assert!(stage_problems(Some(&record(&[])), &SHA.to_ascii_lowercase(), HEAD).is_empty());
        for (what, rec, sha, head) in [
            ("no record", None, SHA, HEAD),
            ("unreadable", Some("{}x".to_owned()), SHA, HEAD),
            (
                "other file",
                Some(record(&[])),
                &"A".repeat(64) as &str,
                HEAD,
            ),
            ("blessed", Some(record(&[("lint", "blessed")])), SHA, HEAD),
            ("other commit", Some(record(&[])), SHA, "fedcba"),
            ("dirty", Some(record(&[("tree", "dirty")])), SHA, HEAD),
            (
                "broker without rmsdk",
                Some(record(&[("broker_features", "")])),
                SHA,
                HEAD,
            ),
            (
                "no PresentMon (record before M8)",
                Some(record(&[("presentmon", "")])),
                SHA,
                HEAD,
            ),
            (
                "another PresentMon",
                Some(record(&[(
                    payload_key().as_str(),
                    "0000000000000000000000000000000000000000000000000000000000000000",
                )])),
                SHA,
                HEAD,
            ),
            (
                "the previous PresentMon 2.5.1 (item 357)",
                Some(record(&[(
                    "presentmon",
                    "2.5.1 9bec3083069f58f911e6a512f4806db51a27bd096103087bc1d05ef54c80a191",
                )])),
                SHA,
                HEAD,
            ),
        ] {
            assert!(
                !stage_problems(rec.as_deref(), sha, head).is_empty(),
                "{what} was accepted"
            );
        }
    }
}
