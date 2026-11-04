//! Files as they are in the git index, which is exactly what a commit of the index contains. The
//! repository scanners (leakcheck, licence) read these blobs instead of the working tree. [`tree_files`] reads
//! the files of a committed tree the same way (`cargo xtask snapshot` scans the tree it publishes).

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
