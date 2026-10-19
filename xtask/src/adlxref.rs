//! `amd-adlx` helper reference check (docs/security/dependencies.md section 6): the crate's helper loader
//! loads `amdadlx64.dll` by bare name with `LoadLibraryW` (DLL search order). Perfy uses only the crate's
//! types and vtables and loads the DLL through `perfy-win`'s verified loader, so no tracked Rust source may
//! name the helper type. Runs inside the licence step, over the files of the git index.

// Split so that this source file does not contain the name it searches for.
const HELPER: &str = concat!("Adlx", "Helper");

/// Problems for one repository-relative path (`rel` uses forward slashes) with its content: every line of a
/// Rust source that names the helper type, comments included (a comment can turn into code unnoticed).
pub fn path_problems(rel: &str, content: &[u8]) -> Vec<String> {
    if !rel.ends_with(".rs") {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(content);
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.contains(HELPER))
        .map(|(i, _)| {
            format!(
                "{rel}:{}: references the amd-adlx helper loader (bare-name LoadLibraryW); use perfy-win's verified loader",
                i + 1
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_use_or_a_call_of_the_helper_is_refused_with_its_line() {
        let src = concat!(
            "use amd_adlx::*;\n",
            "fn f() { let h = Adlx",
            "Helper::new(); }\n"
        );
        let problems = path_problems("crates/perfy-gpu-amd/src/lib.rs", src.as_bytes());
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("crates/perfy-gpu-amd/src/lib.rs:2:"));
    }

    #[test]
    fn an_import_path_naming_the_helper_is_refused() {
        let src = concat!("use amd_adlx::{IADLXSystem, Adlx", "Helper};\n");
        assert_eq!(path_problems("crates/x/src/a.rs", src.as_bytes()).len(), 1);
    }

    #[test]
    fn documents_and_other_names_are_not_refused() {
        let doc = concat!("The Adlx", "Helper is never referenced.");
        assert!(path_problems("docs/design/sensors.md", doc.as_bytes()).is_empty());
        assert!(path_problems("crates/x/src/a.rs", b"use amd_adlx::IADLXSystem;\n").is_empty());
    }
}
