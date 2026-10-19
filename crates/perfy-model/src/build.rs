//! The product version and the build id of this build (BC-285). `cargo xtask msi` sets `PERFY_PRODUCT_VERSION`
//! (the package's `x.y.z`) and `PERFY_BUILD_COMMIT` (the short commit) for its release build only; every other build
//! is a development build of the workspace version. All binaries of one package are built by that one cargo
//! invocation, so they carry the same values (ipc.md §2.3).
//!
//! Both variables are checked at compile time: a version other than digits and dots, or a commit other than 7 to
//! 40 lowercase hexadecimal digits, fails the build.

/// The product version: the package's (`0.1.134`) or, in a development build, the workspace version (`0.1.0`).
pub const PRODUCT_VERSION: &str = match option_env!("PERFY_PRODUCT_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

/// The short commit of a package build; `None` in a development build.
pub const COMMIT: Option<&str> = match option_env!("PERFY_BUILD_COMMIT") {
    Some(c) if !c.is_empty() => Some(c),
    _ => None,
};

const _: () = assert!(
    is_version(PRODUCT_VERSION.as_bytes()),
    "PERFY_PRODUCT_VERSION is not digits and dots"
);
const _: () = assert!(
    match COMMIT {
        Some(c) => is_commit(c.as_bytes()),
        None => true,
    },
    "PERFY_BUILD_COMMIT is not 7 to 40 lowercase hexadecimal digits"
);

// LINT-1 (b): evaluated at compile time only; an index out of bounds is a build error, never a runtime panic.
#[allow(clippy::indexing_slicing)]
const fn is_version(b: &[u8]) -> bool {
    if b.is_empty() || b.len() > 23 {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        if !(b[i].is_ascii_digit() || b[i] == b'.') {
            return false;
        }
        i += 1;
    }
    true
}

// LINT-1 (b): evaluated at compile time only; an index out of bounds is a build error, never a runtime panic.
#[allow(clippy::indexing_slicing)]
const fn is_commit(b: &[u8]) -> bool {
    if b.len() < 7 || b.len() > 40 {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        if !(b[i].is_ascii_digit() || matches!(b[i], b'a'..=b'f')) {
            return false;
        }
        i += 1;
    }
    true
}

const BUILD_ID_LEN: usize = match COMMIT {
    Some(c) => PRODUCT_VERSION.len() + 1 + c.len(),
    None => PRODUCT_VERSION.len(),
};

// LINT-1 (b): evaluated at compile time only; an index out of bounds is a build error, never a runtime panic.
#[allow(clippy::indexing_slicing)]
const BUILD_ID_BYTES: [u8; BUILD_ID_LEN] = {
    let mut out = [0u8; BUILD_ID_LEN];
    let v = PRODUCT_VERSION.as_bytes();
    let mut i = 0;
    while i < v.len() {
        out[i] = v[i];
        i += 1;
    }
    if let Some(c) = COMMIT {
        out[i] = b'+';
        let c = c.as_bytes();
        let mut j = 0;
        while j < c.len() {
            out[i + 1 + j] = c[j];
            j += 1;
        }
    }
    out
};

/// The build id of the IPC `Hello` (ipc.md §2.3): the product version and, in a package build, the commit
/// (`0.1.134+6477df3`); `0.1.0` in a development build. At most 64 printable ASCII characters without spaces.
pub const BUILD_ID: &str = match core::str::from_utf8(&BUILD_ID_BYTES) {
    Ok(s) => s,
    Err(_) => panic!("the build id is ASCII"),
};

/// The version as shown to people: `0.1.134 (6477df3)`, or `0.1.0 (dev)` in a development build.
pub fn version_text() -> String {
    describe(PRODUCT_VERSION, COMMIT)
}

/// [`version_text`] for the given values.
pub fn describe(version: &str, commit: Option<&str>) -> String {
    format!("{version} ({})", commit.unwrap_or("dev"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_build_shows_its_version_and_commit() {
        assert_eq!(describe("0.1.134", Some("6477df3")), "0.1.134 (6477df3)");
    }

    #[test]
    fn a_development_build_says_dev() {
        assert_eq!(describe("0.1.0", None), "0.1.0 (dev)");
    }

    #[test]
    fn this_build_text_matches_its_parts() {
        assert_eq!(version_text(), describe(PRODUCT_VERSION, COMMIT));
    }

    #[test]
    fn the_build_id_is_the_version_and_the_commit() {
        let expected = match COMMIT {
            Some(c) => format!("{PRODUCT_VERSION}+{c}"),
            None => PRODUCT_VERSION.to_owned(),
        };
        assert_eq!(BUILD_ID, expected);
    }

    #[test]
    fn the_build_id_fits_the_hello() {
        assert!(
            (1..=64).contains(&BUILD_ID.len()) && BUILD_ID.bytes().all(|b| b.is_ascii_graphic()),
            "{BUILD_ID}"
        );
    }

    #[test]
    fn versions_and_commits_are_checked() {
        assert!(is_version(b"0.1.134") && !is_version(b"0.1.134 x") && !is_version(b""));
        assert!(is_commit(b"6477df3") && !is_commit(b"6477DF3") && !is_commit(b"6477df"));
    }
}
