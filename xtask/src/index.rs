//! Files as they are in the git index, which is exactly what a commit of the index contains. The
//! repository scanners (leakcheck, licence) read these blobs instead of the working tree. [`tree_files`] reads
//! the files of a committed tree the same way (`cargo xtask snapshot` scans the tree it publishes), and
//! [`changed_files`] the files one tree adds or changes against another (`snapshot --replay` scans each commit).
//! [`worktree_changes`] reads the working-tree files that a later `git add` would stage (item 228: the gate runs
//! before staging, so leakcheck scans them too).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::Stdio;

/// Largest blob the scanners accept; bigger ones are reported instead of being read.
pub const MAX_BLOB_BYTES: usize = 64 * 1024 * 1024;

/// One indexed file: repository-relative path (forward slashes) and its staged content.
pub struct IndexFile {
    pub path: String,
    pub content: Vec<u8>,
}

/// Parses `git ls-files -s -z` output into (path, object id) pairs; submodule entries are skipped.
pub fn parse_ls_files(output: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for record in output.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let record = String::from_utf8_lossy(record);
        let (meta, path) = record
            .split_once('\t')
            .ok_or("unexpected git ls-files output")?;
        let mut fields = meta.split(' ');
        let (Some(mode), Some(object)) = (fields.next(), fields.next()) else {
            return Err("unexpected git ls-files output".to_owned());
        };
        if mode != "160000" {
            out.push((path.to_owned(), object.to_owned()));
        }
    }
    Ok(out)
}

/// Parses `git ls-tree -r -z --full-tree` output into (path, object id) pairs; submodule entries (type
/// `commit`) are skipped.
pub fn parse_ls_tree(output: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for record in output.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let record = String::from_utf8_lossy(record);
        let (meta, path) = record
            .split_once('\t')
            .ok_or("unexpected git ls-tree output")?;
        let mut fields = meta.split(' ');
        let (Some(_mode), Some(kind), Some(object)) = (fields.next(), fields.next(), fields.next())
        else {
            return Err("unexpected git ls-tree output".to_owned());
        };
        match kind {
            "blob" => out.push((path.to_owned(), object.to_owned())),
            "commit" => {}
            _ => return Err(format!("unexpected git ls-tree entry type {kind:?}")),
        }
    }
    Ok(out)
}

/// Every indexed file with its staged content. Fails if any blob cannot be read or is too large.
pub fn files(repo: &Path) -> Result<Vec<IndexFile>, String> {
    let listed = crate::gitcmd::git(repo)
        .args(["ls-files", "-s", "-z"])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !listed.status.success() {
        return Err("git ls-files failed".to_owned());
    }
    let entries = parse_ls_files(&listed.stdout)?;
    // A scanner given no file would report "ok" without checking anything (BC-21).
    if entries.is_empty() {
        return Err("the git index lists no file to scan".to_owned());
    }
    read_blobs(repo, entries)
}

/// The working-tree files that differ from the index or are not in it and not ignored (`git ls-files --modified
/// --others --exclude-standard`), read from disk: what a later `git add` would stage. A deleted file, a folder or a
/// link is skipped; a file larger than [`MAX_BLOB_BYTES`] or one that cannot be read is an error, so that a scan
/// never passes without reading it.
pub fn worktree_changes(repo: &Path) -> Result<Vec<IndexFile>, String> {
    let listed = crate::gitcmd::git(repo)
        .args([
            "ls-files",
            "-z",
            "--modified",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !listed.status.success() {
        return Err("git ls-files --modified --others failed".to_owned());
    }
    let mut out: Vec<IndexFile> = Vec::new();
    for path in listed.stdout.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        let path = String::from_utf8_lossy(path).into_owned();
        if out.iter().any(|f| f.path == path) {
            continue;
        }
        let full = repo.join(&path);
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{path}: {e}")),
        };
        if !meta.is_file() {
            continue;
        }
        if meta.len() > MAX_BLOB_BYTES as u64 {
            return Err(format!(
                "{path}: larger than {} MiB, not scanned",
                MAX_BLOB_BYTES >> 20
            ));
        }
        let content = std::fs::read(&full).map_err(|e| format!("{path}: {e}"))?;
        out.push(IndexFile { path, content });
    }
    Ok(out)
}

/// The index with the working-tree changes laid over it (item 228): each changed file with its content on disk, each
/// new file added, files deleted from the working tree kept as staged. What the tree holds once the changes are
/// staged; the scanners that compare files with each other (licence: the icon rasters, the bundled executables)
/// scan it next to the index.
pub fn files_with_worktree(repo: &Path) -> Result<Vec<IndexFile>, String> {
    let mut files = files(repo)?;
    for changed in worktree_changes(repo)? {
        match files.iter_mut().find(|f| f.path == changed.path) {
            Some(f) => f.content = changed.content,
            None => files.push(changed),
        }
    }
    Ok(files)
}

/// Every file of the committed tree `tree` (an object id or any tree-ish git accepts) with its content. Fails
/// if the tree lists no file, or if any blob cannot be read or is too large.
pub fn tree_files(repo: &Path, tree: &str) -> Result<Vec<IndexFile>, String> {
    let listed = crate::gitcmd::git(repo)
        .args(["ls-tree", "-r", "-z", "--full-tree", tree])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !listed.status.success() {
        return Err(format!("git ls-tree {tree} failed"));
    }
    let entries = parse_ls_tree(&listed.stdout)?;
    // As for the index (BC-21): no file is an error, not a passing scan.
    if entries.is_empty() {
        return Err(format!("the tree {tree} lists no file to scan"));
    }
    read_blobs(repo, entries)
}

/// Parses `git diff-tree -r -z --no-renames` raw output into the (path, new object id) pairs of the files that
/// the second tree adds or changes; deleted files and submodule entries (mode 160000) are skipped.
pub fn parse_diff_tree(output: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let mut records = output.split(|&b| b == 0);
    while let Some(meta) = records.next() {
        if meta.is_empty() {
            continue;
        }
        let meta = String::from_utf8_lossy(meta);
        let path = records
            .next()
            .filter(|p| !p.is_empty())
            .ok_or("unexpected git diff-tree output")?;
        let path = String::from_utf8_lossy(path).into_owned();
        let fields: Vec<&str> = meta.strip_prefix(':').unwrap_or("").split(' ').collect();
        let [_old_mode, new_mode, _old, new, status] = fields.as_slice() else {
            return Err("unexpected git diff-tree output".to_owned());
        };
        match *status {
            "D" => {}
            "A" | "M" | "T" if *new_mode == "160000" => {}
            "A" | "M" | "T" => out.push((path, (*new).to_owned())),
            other => return Err(format!("unexpected git diff-tree status {other:?}")),
        }
    }
    Ok(out)
}

/// The files that the tree `to` adds or changes against the tree `from` (both object ids or tree-ishes), with
/// their content in `to`; deleted files are not listed. No change gives no file.
pub fn changed_files(repo: &Path, from: &str, to: &str) -> Result<Vec<IndexFile>, String> {
    let listed = crate::gitcmd::git(repo)
        .args([
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--no-abbrev",
            from,
            to,
        ])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !listed.status.success() {
        return Err(format!("git diff-tree {from} {to} failed"));
    }
    let entries = parse_diff_tree(&listed.stdout)?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    read_blobs(repo, entries)
}

/// The content of each (path, blob id) of `entries`, read in one `git cat-file --batch`.
fn read_blobs(repo: &Path, entries: Vec<(String, String)>) -> Result<Vec<IndexFile>, String> {
    let mut child = crate::gitcmd::git(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git cat-file: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin for git cat-file")?;
    let request: String = entries.iter().map(|(_, id)| format!("{id}\n")).collect();
    // Written from another thread: git starts answering before it has read every request.
    let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
    let mut reader = BufReader::new(child.stdout.take().ok_or("no stdout for git cat-file")?);
    let mut out = Vec::with_capacity(entries.len());
    for (path, id) in entries {
        let mut header = String::new();
        reader
            .read_line(&mut header)
            .map_err(|e| format!("git cat-file: {e}"))?;
        let mut fields = header.split_whitespace();
        let (Some(got), Some(_kind), Some(size)) = (fields.next(), fields.next(), fields.next())
        else {
            return Err(format!("{path}: blob {id} cannot be read"));
        };
        let size: usize = size
            .parse()
            .map_err(|_| format!("{path}: unexpected git cat-file header"))?;
        if got != id || size > MAX_BLOB_BYTES {
            return Err(format!(
                "{path}: blob is unreadable or larger than {MAX_BLOB_BYTES} bytes"
            ));
        }
        let mut content = vec![0u8; size + 1];
        reader
            .read_exact(&mut content)
            .map_err(|e| format!("{path}: {e}"))?;
        content.truncate(size);
        out.push(IndexFile { path, content });
    }
    writer
        .join()
        .map_err(|_| "git cat-file writer panicked".to_owned())?
        .map_err(|e| format!("git cat-file: {e}"))?;
    let status = child.wait().map_err(|e| format!("git cat-file: {e}"))?;
    if !status.success() {
        return Err("git cat-file failed".to_owned());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ls_files_records_are_parsed_and_submodules_skipped() {
        let output = b"100644 1111111111111111111111111111111111111111 0\ta dir/file.txt\0\
160000 2222222222222222222222222222222222222222 0\tsub\0\
100755 3333333333333333333333333333333333333333 0\tx.ps1\0";
        let entries = parse_ls_files(output).expect("parse");
        assert_eq!(
            entries,
            [
                (
                    "a dir/file.txt".to_owned(),
                    "1111111111111111111111111111111111111111".to_owned()
                ),
                (
                    "x.ps1".to_owned(),
                    "3333333333333333333333333333333333333333".to_owned()
                ),
            ]
        );
        assert!(parse_ls_files(b"garbage\0").is_err());
    }

    #[test]
    fn ls_tree_records_are_parsed_and_submodules_skipped() {
        let output = b"100644 blob 1111111111111111111111111111111111111111\ta dir/file.txt\0\
160000 commit 2222222222222222222222222222222222222222\tsub\0\
120000 blob 3333333333333333333333333333333333333333\tlink\0";
        let entries = parse_ls_tree(output).expect("parse");
        assert_eq!(
            entries,
            [
                (
                    "a dir/file.txt".to_owned(),
                    "1111111111111111111111111111111111111111".to_owned()
                ),
                (
                    "link".to_owned(),
                    "3333333333333333333333333333333333333333".to_owned()
                ),
            ]
        );
        assert!(parse_ls_tree(b"garbage\0").is_err());
        // `-r` lists no tree; one would mean the listing is not recursive, and its files would go unscanned.
        assert!(
            parse_ls_tree(b"040000 tree 4444444444444444444444444444444444444444\tdir\0").is_err()
        );
    }

    /// Added, modified and type-changed files are listed with their new blob; deleted files and submodules are not.
    #[test]
    fn diff_tree_records_list_the_added_and_changed_files() {
        let z = "0".repeat(40);
        let (a, b) = ("1".repeat(40), "2".repeat(40));
        let output = format!(
            ":000000 100644 {z} {a} A\0new dir/a.txt\0:100644 100644 {a} {b} M\0b.txt\0\
             :100644 000000 {a} {z} D\0gone.txt\0:000000 160000 {z} {b} A\0sub\0:100644 120000 {a} {b} T\0link\0"
        );
        assert_eq!(
            parse_diff_tree(output.as_bytes()).expect("parse"),
            [
                ("new dir/a.txt".to_owned(), a.clone()),
                ("b.txt".to_owned(), b.clone()),
                ("link".to_owned(), b.clone()),
            ]
        );
        assert_eq!(parse_diff_tree(b""), Ok(Vec::new()));
        assert!(parse_diff_tree(b"garbage\0").is_err());
        assert!(parse_diff_tree(format!(":100644 100644 {a} {b} M\0").as_bytes()).is_err());
        // A rename (no --no-renames) has a score and two paths: refused, not misread.
        assert!(
            parse_diff_tree(format!(":100644 100644 {a} {a} R100\0x\0y\0").as_bytes()).is_err()
        );
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = crate::gitcmd::git(dir)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(ok, "git {args:?}");
    }

    /// An empty index is an error, not an empty (passing) scan.
    #[test]
    fn an_empty_index_is_an_error() {
        let dir = std::env::temp_dir().join(format!("perfy-index-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create");
        git(&dir, &["init", "-q"]);
        assert!(files(&dir).is_err());
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    /// The staged content is returned, not the working-tree content.
    #[test]
    fn staged_blobs_are_read_instead_of_the_working_tree() {
        let dir = std::env::temp_dir().join(format!("perfy-index-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create");
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), b"staged").expect("write");
        std::fs::write(dir.join("b.bin"), [0u8, 159, 146, 150]).expect("write");
        git(&dir, &["add", "a.txt", "b.bin"]);
        std::fs::write(dir.join("a.txt"), b"edited after staging").expect("edit");
        let files = files(&dir).expect("read index");
        let found: Vec<(&str, &[u8])> = files
            .iter()
            .map(|f| (f.path.as_str(), f.content.as_slice()))
            .collect();
        assert_eq!(
            found,
            [
                ("a.txt", &b"staged"[..]),
                ("b.bin", &[0u8, 159, 146, 150][..])
            ]
        );
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    /// Item 228: the working-tree changes are the modified and the new (not ignored) files, with their content on
    /// disk; unchanged, ignored and deleted files are not listed.
    #[test]
    fn working_tree_changes_are_the_modified_and_new_files() {
        let dir = std::env::temp_dir().join(format!("perfy-index-worktree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).expect("create");
        git(&dir, &["init", "-q"]);
        for (name, text) in [
            ("same.txt", "same"),
            ("edited.txt", "staged"),
            ("gone.txt", "x"),
            (".gitignore", "ignored.txt\n"),
        ] {
            std::fs::write(dir.join(name), text).expect("write");
        }
        git(
            &dir,
            &["add", "same.txt", "edited.txt", "gone.txt", ".gitignore"],
        );
        std::fs::write(dir.join("edited.txt"), b"edited after staging").expect("edit");
        std::fs::remove_file(dir.join("gone.txt")).expect("delete");
        std::fs::write(dir.join("sub").join("new.txt"), b"new").expect("write");
        std::fs::write(dir.join("ignored.txt"), b"ignored").expect("write");
        let mut found: Vec<(String, Vec<u8>)> = worktree_changes(&dir)
            .expect("read")
            .into_iter()
            .map(|f| (f.path, f.content))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                ("edited.txt".to_owned(), b"edited after staging".to_vec()),
                ("sub/new.txt".to_owned(), b"new".to_vec()),
            ]
        );
        // Laid over the index: the edited content replaces the staged one, the new file is added, the deleted one
        // stays as staged.
        let mut over: Vec<(String, Vec<u8>)> = files_with_worktree(&dir)
            .expect("read")
            .into_iter()
            .map(|f| (f.path, f.content))
            .collect();
        over.sort();
        let names: Vec<&str> = over.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            names,
            [
                ".gitignore",
                "edited.txt",
                "gone.txt",
                "same.txt",
                "sub/new.txt"
            ]
        );
        assert_eq!(over[1].1, b"edited after staging");
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    /// A committed tree is read as committed, subfolders included, not as the index or the working tree holds it;
    /// a tree without a file is an error.
    #[test]
    fn a_committed_tree_is_read_as_committed() {
        let dir = std::env::temp_dir().join(format!("perfy-index-tree-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).expect("create");
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), b"committed").expect("write");
        std::fs::write(dir.join("sub").join("b.txt"), b"deep").expect("write");
        git(&dir, &["add", "a.txt", "sub/b.txt"]);
        git(
            &dir,
            &[
                "-c",
                "user.name=Index Test",
                "-c",
                "user.email=index-test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                "one",
            ],
        );
        std::fs::write(dir.join("a.txt"), b"staged later").expect("edit");
        git(&dir, &["add", "a.txt"]);
        std::fs::write(dir.join("a.txt"), b"edited later").expect("edit");
        let files = tree_files(&dir, "HEAD^{tree}").expect("read tree");
        let found: Vec<(&str, &[u8])> = files
            .iter()
            .map(|f| (f.path.as_str(), f.content.as_slice()))
            .collect();
        assert_eq!(
            found,
            [("a.txt", &b"committed"[..]), ("sub/b.txt", &b"deep"[..])]
        );
        // The empty tree of git: no file to scan.
        assert!(tree_files(&dir, "4b825dc642cb6eb9a060e54bf8d69288fbee4904").is_err());
        assert!(tree_files(&dir, "no-such-tree").is_err());
        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}
