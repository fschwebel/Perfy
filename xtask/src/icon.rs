//! `cargo xtask icon` (M5.9): builds the application icon files from the committed PNG rasters
//! (`assets/icon/png/perfy-<size>.png`, rendered by `scripts/dev/render-icon.ps1`):
//!
//! - `assets/icon/perfy.ico`: an ICONDIR, one 16-byte ICONDIRENTRY per size, then the PNG files unchanged
//!   (PNG-compressed entries), largest first;
//! - `assets/icon/perfy.res`: a 32-bit Windows resource file for the MSVC linker: the empty leading entry, one
//!   `RT_ICON` per size (IDs 1 to 8, same order) and one `RT_GROUP_ICON` (ID 1) whose GRPICONDIRENTRYs point to
//!   them, all language neutral and DWORD aligned;
//! - `assets/icon/perfy-64.rgba`: the 64 px raster decoded to straight RGBA, for the eframe window icon (the UI
//!   crate has no image decoder of its own for it).
//!
//! The output depends on the PNG bytes only (no time stamp, no path), so the build is byte-for-byte
//! reproducible. The licence step of `cargo xtask check` rebuilds the three files from the PNGs of the git index
//! and refuses the commit when the indexed files differ ([`index_problems`]).

use std::collections::HashMap;
use std::path::Path;

/// The rasters, largest first: (size in pixels, repository-relative path).
pub const RASTERS: [(u32, &str); 8] = [
    (256, "assets/icon/png/perfy-256.png"),
    (128, "assets/icon/png/perfy-128.png"),
    (64, "assets/icon/png/perfy-64.png"),
    (48, "assets/icon/png/perfy-48.png"),
    (32, "assets/icon/png/perfy-32.png"),
    (24, "assets/icon/png/perfy-24.png"),
    (20, "assets/icon/png/perfy-20.png"),
    (16, "assets/icon/png/perfy-16.png"),
];

pub const ICO_PATH: &str = "assets/icon/perfy.ico";
pub const RES_PATH: &str = "assets/icon/perfy.res";
pub const RGBA_PATH: &str = "assets/icon/perfy-64.rgba";

/// The generated files, checked against a fresh build instead of a recorded hash.
pub const GENERATED: [&str; 3] = [ICO_PATH, RES_PATH, RGBA_PATH];

/// Size of the raster decoded for the window icon.
pub const WINDOW_ICON_SIZE: u32 = 64;

/// Resource types and the ID of the icon group (the first group is the one Explorer shows).
pub const RT_ICON: u16 = 3;
pub const RT_GROUP_ICON: u16 = 14;
pub const GROUP_ID: u16 = 1;

/// Memory flags `rc.exe` writes: MOVEABLE | DISCARDABLE for icons, MOVEABLE | PURE | DISCARDABLE for the group.
const ICON_FLAGS: u16 = 0x1010;
const GROUP_FLAGS: u16 = 0x1030;

/// One checked raster: its size and the PNG bytes.
pub struct Raster<'a> {
    pub size: u32,
    pub png: &'a [u8],
}

/// Checks that each PNG is 8-bit RGBA of its stated size and returns the rasters in [`RASTERS`] order.
pub fn rasters<'a>(lookup: impl Fn(&str) -> Option<&'a [u8]>) -> Result<Vec<Raster<'a>>, String> {
    let mut out = Vec::new();
    for (size, path) in RASTERS {
        let png = lookup(path).ok_or_else(|| format!("{path}: missing"))?;
        let (w, h) = crate::png::rgba8_size(png).map_err(|e| format!("{path}: {e}"))?;
        if (w, h) != (size, size) {
            return Err(format!("{path}: {w} x {h} px, expected {size} x {size}"));
        }
        out.push(Raster { size, png });
    }
    Ok(out)
}

/// Width or height as stored in an ICONDIRENTRY or GRPICONDIRENTRY: 0 means 256.
fn dimension_byte(size: u32) -> u8 {
    if size >= 256 { 0 } else { size as u8 }
}

/// The `.ico` file.
pub fn build_ico(rasters: &[Raster]) -> Vec<u8> {
    let count = rasters.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    out.extend_from_slice(&count.to_le_bytes());
    let mut offset = 6 + 16 * rasters.len() as u32;
    for r in rasters {
        let b = dimension_byte(r.size);
        out.extend_from_slice(&[b, b, 0, 0]); // width, height, colour count, reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(r.png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += r.png.len() as u32;
    }
    for r in rasters {
        out.extend_from_slice(r.png);
    }
    out
}

/// One RESOURCEHEADER with numeric type and name (32 bytes), the data, and padding to a DWORD boundary.
fn push_resource(out: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&[0xff, 0xff]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xff, 0xff]);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&flags.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&0u16.to_le_bytes()); // LanguageId: neutral
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// The `.res` file.
pub fn build_res(rasters: &[Raster]) -> Vec<u8> {
    let mut out = Vec::new();
    // The leading empty entry that marks a 32-bit resource file: type 0, name 0, no data.
    push_resource(&mut out, 0, 0, 0, &[]);
    for (i, r) in rasters.iter().enumerate() {
        push_resource(&mut out, RT_ICON, i as u16 + 1, ICON_FLAGS, r.png);
    }
    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(rasters.len() as u16).to_le_bytes());
    for (i, r) in rasters.iter().enumerate() {
        let b = dimension_byte(r.size);
        group.extend_from_slice(&[b, b, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&32u16.to_le_bytes());
        group.extend_from_slice(&(r.png.len() as u32).to_le_bytes());
        group.extend_from_slice(&(i as u16 + 1).to_le_bytes());
    }
    push_resource(&mut out, RT_GROUP_ICON, GROUP_ID, GROUP_FLAGS, &group);
    out
}

/// The straight RGBA pixels of the window-icon raster.
pub fn build_rgba(rasters: &[Raster]) -> Result<Vec<u8>, String> {
    let r = rasters
        .iter()
        .find(|r| r.size == WINDOW_ICON_SIZE)
        .ok_or("no raster of the window-icon size")?;
    Ok(crate::png::decode_rgba(r.png)?.pixels)
}

/// The three generated files, as (repository-relative path, content).
pub fn build_all<'a>(
    lookup: impl Fn(&str) -> Option<&'a [u8]>,
) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    let rasters = rasters(lookup)?;
    Ok(vec![
        (ICO_PATH, build_ico(&rasters)),
        (RES_PATH, build_res(&rasters)),
        (RGBA_PATH, build_rgba(&rasters)?),
    ])
}

/// Problems of the indexed files: each generated file must equal a fresh build from the indexed PNGs.
pub fn index_problems(by_path: &HashMap<&str, &[u8]>) -> Vec<String> {
    let built = match build_all(|p| by_path.get(p).copied()) {
        Ok(b) => b,
        Err(e) => return vec![format!("icon: {e}")],
    };
    built
        .into_iter()
        .filter_map(|(path, content)| match by_path.get(path) {
            None => Some(format!("{path}: missing; run `cargo xtask icon`")),
            Some(indexed) if *indexed != content.as_slice() => Some(format!(
                "{path}: differs from a fresh build from the PNGs; run `cargo xtask icon`"
            )),
            Some(_) => None,
        })
        .collect()
}

/// `cargo xtask icon [--check]`: writes the generated files from the working-tree PNGs, or with `--check` only
/// compares them.
pub fn run(args: &[String], repo: &Path) -> bool {
    let check = match args {
        [] => false,
        [flag] if flag == "--check" => true,
        _ => {
            eprintln!("icon: usage: cargo xtask icon [--check]");
            return false;
        }
    };
    let mut pngs = HashMap::new();
    for (_, path) in RASTERS {
        match std::fs::read(repo.join(path)) {
            Ok(bytes) => {
                pngs.insert(path, bytes);
            }
            Err(e) => {
                eprintln!("icon: {path}: {e}");
                return false;
            }
        }
    }
    let built = match build_all(|p| pngs.get(p).map(Vec::as_slice)) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("icon: {e}");
            return false;
        }
    };
    let mut ok = true;
    for (path, content) in built {
        let digest = crate::sha256::hex(&crate::sha256::sha256(&content)).to_ascii_lowercase();
        if check {
            match std::fs::read(repo.join(path)) {
                Ok(current) if current == content => {
                    println!("icon: {path} up to date, sha256 {digest}");
                }
                _ => {
                    eprintln!("icon: {path} differs from a fresh build; run `cargo xtask icon`");
                    ok = false;
                }
            }
        } else {
            match std::fs::write(repo.join(path), &content) {
                Ok(()) => println!(
                    "icon: wrote {path} ({} bytes, sha256 {digest})",
                    content.len()
                ),
                Err(e) => {
                    eprintln!("icon: {path}: {e}");
                    ok = false;
                }
            }
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([b[at], b[at + 1]])
    }

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    fn committed_pngs() -> HashMap<&'static str, Vec<u8>> {
        RASTERS
            .iter()
            .map(|(_, path)| {
                let bytes = std::fs::read(crate::repo_root().join(path)).expect("read raster");
                (*path, bytes)
            })
            .collect()
    }

    fn with_rasters<T>(f: impl FnOnce(&[Raster]) -> T) -> T {
        let pngs = committed_pngs();
        let rasters = rasters(|p| pngs.get(p).map(Vec::as_slice)).expect("rasters");
        f(&rasters)
    }

    #[test]
    fn the_ico_directory_lists_every_size_and_points_at_its_png() {
        with_rasters(|rasters| {
            let ico = build_ico(rasters);
            assert_eq!(&ico[..6], &[0, 0, 1, 0, 8, 0]);
            let mut expected_offset = 6 + 16 * 8;
            for (i, r) in rasters.iter().enumerate() {
                let e = 6 + 16 * i;
                let side = if r.size == 256 { 0 } else { r.size as u8 };
                assert_eq!(&ico[e..e + 4], &[side, side, 0, 0], "entry {i}");
                assert_eq!(u16_at(&ico, e + 4), 1, "planes {i}");
                assert_eq!(u16_at(&ico, e + 6), 32, "bit count {i}");
                let len = u32_at(&ico, e + 8) as usize;
                let offset = u32_at(&ico, e + 12) as usize;
                assert_eq!(offset, expected_offset, "offset {i}");
                assert_eq!(&ico[offset..offset + len], r.png, "data {i}");
                let (w, _) = crate::png::rgba8_size(&ico[offset..offset + len]).expect("png");
                assert_eq!(w, r.size);
                expected_offset += len;
            }
            assert_eq!(ico.len(), expected_offset);
        });
    }

    /// The entries of a `.res` file: (type, name, memory flags, language, data).
    fn parse_res(res: &[u8]) -> Vec<(u16, u16, u16, u16, &[u8])> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < res.len() {
            let size = u32_at(res, at) as usize;
            assert_eq!(u32_at(res, at + 4), 32, "header size at {at}");
            assert_eq!(u16_at(res, at + 8), 0xffff, "numeric type at {at}");
            assert_eq!(u16_at(res, at + 12), 0xffff, "numeric name at {at}");
            let entry = (
                u16_at(res, at + 10),
                u16_at(res, at + 14),
                u16_at(res, at + 20),
                u16_at(res, at + 22),
                &res[at + 32..at + 32 + size],
            );
            out.push(entry);
            at += 32 + size;
            at = at.div_ceil(4) * 4;
        }
        assert_eq!(at, res.len(), "the file ends on the last padded entry");
        out
    }

    #[test]
    fn the_res_file_holds_the_icons_and_one_group_that_names_them() {
        with_rasters(|rasters| {
            let res = build_res(rasters);
            assert_eq!(res.len() % 4, 0);
            let entries = parse_res(&res);
            assert_eq!(entries.len(), 1 + 8 + 1);
            assert_eq!(entries[0], (0, 0, 0, 0, &[][..]), "leading empty entry");
            for (i, r) in rasters.iter().enumerate() {
                let (kind, id, flags, lang, data) = entries[1 + i];
                assert_eq!((kind, id, flags, lang), (RT_ICON, i as u16 + 1, 0x1010, 0));
                assert_eq!(data, r.png);
            }
            let (kind, id, flags, lang, group) = entries[9];
            assert_eq!(
                (kind, id, flags, lang),
                (RT_GROUP_ICON, GROUP_ID, 0x1030, 0)
            );
            assert_eq!(group.len(), 6 + 14 * 8);
            assert_eq!(&group[..6], &[0, 0, 1, 0, 8, 0]);
            for (i, r) in rasters.iter().enumerate() {
                let e = 6 + 14 * i;
                let side = if r.size == 256 { 0 } else { r.size as u8 };
                assert_eq!(&group[e..e + 4], &[side, side, 0, 0]);
                assert_eq!(u16_at(group, e + 4), 1);
                assert_eq!(u16_at(group, e + 6), 32);
                assert_eq!(u32_at(group, e + 8) as usize, r.png.len());
                assert_eq!(u16_at(group, e + 12), i as u16 + 1, "icon id of entry {i}");
            }
        });
    }

    #[test]
    fn the_build_is_reproducible() {
        let pngs = committed_pngs();
        let a = build_all(|p| pngs.get(p).map(Vec::as_slice)).expect("first build");
        let b = build_all(|p| pngs.get(p).map(Vec::as_slice)).expect("second build");
        assert!(a == b);
    }

    #[test]
    fn the_window_icon_is_64_px_straight_rgba() {
        with_rasters(|rasters| {
            let rgba = build_rgba(rasters).expect("rgba");
            assert_eq!(rgba.len(), 64 * 64 * 4);
            assert_eq!(rgba[3], 0, "top-left corner is transparent");
            let centre = (32 * 64 + 32) * 4;
            assert_eq!(rgba[centre + 3], 255, "the tile is opaque");
        });
    }

    #[test]
    fn a_raster_of_the_wrong_size_is_refused() {
        let pngs = committed_pngs();
        let swapped = rasters(|p| {
            let p = if p.ends_with("perfy-16.png") {
                "assets/icon/png/perfy-20.png"
            } else {
                p
            };
            pngs.get(p).map(Vec::as_slice)
        });
        assert!(swapped.is_err());
    }

    #[test]
    fn a_changed_generated_file_is_reported() {
        let pngs = committed_pngs();
        let built = build_all(|p| pngs.get(p).map(Vec::as_slice)).expect("build");
        let mut by_path: HashMap<&str, &[u8]> =
            pngs.iter().map(|(p, b)| (*p, b.as_slice())).collect();
        for (path, content) in &built {
            by_path.insert(path, content.as_slice());
        }
        assert!(index_problems(&by_path).is_empty());
        let mut changed = built[0].1.clone();
        changed[6] ^= 1;
        by_path.insert(ICO_PATH, &changed);
        assert_eq!(index_problems(&by_path).len(), 1);
        by_path.remove(RES_PATH);
        assert_eq!(index_problems(&by_path).len(), 2);
    }
}
