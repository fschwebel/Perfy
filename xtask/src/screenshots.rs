//! `cargo xtask screenshots` (docs/design/ui.md §7): runs the `perfy` example `gallery` with `--readme` (release
//! profile), which opens the real eframe glow window over the gallery's synthetic data (English, UTC, decimal point,
//! a 1280 × 800 window at 1 pixel per point, 1280 × 1300 for Advice, each image cropped to its content's height)
//! and writes `<page>-<theme>.png` for Now, Advice, History (the memory view over 1 h), Timeline, Compare,
//! Components, Know your PC and Settings through `ViewportCommand::Screenshot`. The default output is `docs/screenshots/` in dark
//! theme, the README's images.
//!
//! Review the images by eye, then run `cargo xtask leakcheck` and `cargo xtask licence` before committing them
//! (separately from code changes).
//!
//! `--gallery` runs the same example without `--readme`: every page and the states a UI review needs (full data,
//! new install, collector not running, protocol mismatch, access denied, connection lost, no agent, broker absent,
//! 7-day and zoomed History, open menus and tooltips), dark and light, at 1280 × 800, 1920 × 1080, 2560 × 1440 at
//! 150 %, 1024 × 768 and 960 × 1000 at 150 %, over synthetic data only, into the gitignored `target/ui-review/`
//! with an `images.tsv`
//! index. These images are never committed.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The default output folder.
pub const OUT: &str = "docs/screenshots";
/// The default output folder of the review gallery (gitignored).
pub const GALLERY_OUT: &str = "target/ui-review";

/// Parsed options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub theme: &'static str,
    pub out: PathBuf,
    /// The review gallery instead of the README images.
    pub gallery: bool,
    /// Gallery only: take the images whose name contains this text.
    pub only: Option<String>,
}

/// `rel` (with `/` separators) under `root`, with native separators.
fn under(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, c| p.join(c))
}

/// The folder `--out` names: an absolute path as given, a relative one under the repository root. A path with a
/// drive and no root (`C:shots`) or a root and no drive (`\shots`) is refused: joined to the root it names a folder
/// relative to a drive's current folder, the checkout's when cargo runs there (BC-3434).
fn out_folder(root: &Path, dir: &str) -> Result<PathBuf, String> {
    let path = Path::new(dir);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let drive = matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(_))
    );
    if drive || path.has_root() {
        return Err(format!(
            "--out takes a folder relative to the repository root or an absolute path with its drive, not {dir:?}"
        ));
    }
    Ok(under(root, dir))
}

/// `[--theme dark|light] [--out <dir>]` or `--gallery [--only <text>] [--out <dir>]`; a relative folder is taken from
/// the repository root.
pub fn parse(root: &Path, args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        theme: "dark",
        out: under(root, OUT),
        gallery: false,
        only: None,
    };
    let mut out = None;
    let mut theme = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--gallery" => options.gallery = true,
            "--only" => {
                let text = it.next().ok_or("--only needs a text")?;
                options.only = Some(text.clone());
            }
            "--theme" => {
                theme = true;
                options.theme = match it.next().map(String::as_str) {
                    Some("dark") => "dark",
                    Some("light") => "light",
                    _ => return Err("--theme takes dark or light".to_owned()),
                }
            }
            "--out" => {
                let dir = it.next().ok_or("--out needs a folder")?;
                out = Some(out_folder(root, dir)?);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if options.gallery && theme {
        return Err("--gallery takes both themes; --theme is for the README images".to_owned());
    }
    if !options.gallery && options.only.is_some() {
        return Err("--only needs --gallery".to_owned());
    }
    options.out =
        out.unwrap_or_else(|| under(root, if options.gallery { GALLERY_OUT } else { OUT }));
    Ok(options)
}

/// The cargo arguments that run the example.
pub fn cargo_args(options: &Options) -> Vec<String> {
    let mut args: Vec<String> = [
        "run",
        "--quiet",
        "--locked",
        "--release",
        "-p",
        "perfy",
        "--example",
        "gallery",
        "--",
        "--out",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    args.push(options.out.display().to_string());
    if options.gallery {
        if let Some(only) = &options.only {
            args.push("--only".to_owned());
            args.push(only.clone());
        }
    } else {
        args.push("--readme".to_owned());
        args.push("--theme".to_owned());
        args.push(options.theme.to_owned());
    }
    args
}

pub fn run(args: &[String]) -> bool {
    let root = crate::repo_root();
    let options = match parse(&root, args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("screenshots: {e}");
            return false;
        }
    };
    let status = Command::new(env!("CARGO"))
        .current_dir(&root)
        .args(cargo_args(&options))
        .status();
    match status {
        Ok(s) if s.success() && options.gallery => {
            println!(
                "screenshots: gallery in {} (images.tsv lists every image); not for commit",
                options.out.display()
            );
            true
        }
        Ok(s) if s.success() => {
            println!(
                "screenshots: ok; review the images by eye, then run cargo xtask leakcheck and licence"
            );
            true
        }
        Ok(s) => {
            eprintln!("screenshots: the example failed ({s})");
            false
        }
        Err(e) => {
            eprintln!("screenshots: cannot run cargo: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn defaults_are_the_dark_readme_images_into_docs_screenshots() {
        let root = Path::new("R:/repo");
        let o = parse(root, &[]).expect("defaults");
        assert_eq!(o.theme, "dark");
        assert_eq!(o.out, root.join("docs").join("screenshots"));
        let out = root.join("docs").join("screenshots").display().to_string();
        assert_eq!(
            cargo_args(&o),
            s(&[
                "run",
                "--quiet",
                "--locked",
                "--release",
                "-p",
                "perfy",
                "--example",
                "gallery",
                "--",
                "--out",
                &out,
                "--readme",
                "--theme",
                "dark",
            ])
        );
    }

    #[test]
    fn the_theme_and_folder_can_be_chosen_and_bad_arguments_are_refused() {
        let root = Path::new("R:/repo");
        let o = parse(root, &s(&["--theme", "light", "--out", "target/screens"])).expect("parsed");
        assert_eq!(
            o,
            Options {
                theme: "light",
                out: root.join("target").join("screens"),
                gallery: false,
                only: None,
            }
        );
        assert!(parse(root, &s(&["--theme", "blue"])).is_err());
        assert!(parse(root, &s(&["--out"])).is_err());
        assert!(parse(root, &s(&["--fast"])).is_err());
    }

    #[test]
    fn the_gallery_runs_its_release_example_into_target_ui_review() {
        let root = Path::new("R:/repo");
        let o = parse(root, &s(&["--gallery", "--only", "history"])).expect("gallery");
        assert!(o.gallery);
        assert_eq!(o.out, root.join("target").join("ui-review"));
        let out = root.join("target").join("ui-review").display().to_string();
        assert_eq!(
            cargo_args(&o),
            s(&[
                "run",
                "--quiet",
                "--locked",
                "--release",
                "-p",
                "perfy",
                "--example",
                "gallery",
                "--",
                "--out",
                &out,
                "--only",
                "history",
            ])
        );
    }

    /// BC-3434: an absolute folder joined part by part to the root became drive-relative (`C:` replaced the root,
    /// then `Users`, ... joined to it: `C:Users\...`), so the images went under the current folder of that drive,
    /// the checkout, instead of the folder named.
    #[test]
    fn an_absolute_folder_is_used_as_given_and_a_drive_or_root_relative_one_is_refused() {
        let root = Path::new("R:/repo");
        let o = parse(root, &s(&["--out", "C:/temp/shots"])).expect("absolute");
        assert_eq!(o.out, Path::new("C:/temp/shots"));
        let o = parse(root, &s(&["--gallery", "--out", r"D:\review\gallery"])).expect("absolute");
        assert_eq!(o.out, Path::new(r"D:\review\gallery"));
        let o = parse(root, &s(&["--out", r"target\screens"])).expect("relative");
        assert_eq!(o.out, root.join("target").join("screens"));
        for dir in ["C:shots", "/shots", r"\shots"] {
            let refused = parse(root, &s(&["--out", dir])).expect_err(dir);
            assert!(refused.contains("absolute path"), "{dir}: {refused}");
        }
    }

    #[test]
    fn gallery_and_readme_options_do_not_mix() {
        let root = Path::new("R:/repo");
        assert!(parse(root, &s(&["--gallery", "--theme", "dark"])).is_err());
        assert!(parse(root, &s(&["--only", "now"])).is_err());
        assert!(parse(root, &s(&["--gallery", "--only"])).is_err());
    }
}
