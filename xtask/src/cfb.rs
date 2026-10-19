//! A reader of Compound File Binary files ([MS-CFB]), the container of a Windows Installer package, for the
//! artefact leak check (SG6-10, SG6D-F09): every stream of the file as contiguous bytes, so that a string stored in
//! sectors that are not adjacent (tables, summary information, binaries, cabinets) is checked whole. Read only,
//! standard library only; every offset and chain is bounds-checked, a chain longer than its table and a DIFAT sector
//! seen twice are refused, and so is a sector that two objects use (entries sharing a chain), so the bytes read never
//! exceed the file and its mini stream (N3-SG6R-03, N3-SG6R-04). Streams are handed over one at a time.

/// One stream: its directory name and its bytes.
#[derive(Debug)]
pub struct Stream {
    pub name: String,
    pub bytes: Vec<u8>,
}

const SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const FREESECT: u32 = 0xFFFF_FFFF;
const HEADER_DIFAT: usize = 109;
const DIR_ENTRY: usize = 128;
const MINI_SECTOR: usize = 64;
const STREAM: u8 = 2;
const ROOT: u8 = 5;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([*s.first()?, *s.get(1)?]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let s: [u8; 4] = b.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(s))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    let s: [u8; 8] = b.get(at..at.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_le_bytes(s))
}

fn index(n: u32) -> Result<usize, String> {
    usize::try_from(n).map_err(|_| format!("sector {n} is out of range"))
}

/// The 32-bit little-endian entries of a table (FAT, mini FAT, DIFAT sector).
fn entries(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect()
}

/// Which chain holds each entry of one allocation table (0: none yet). MS-CFB gives each sector to one object;
/// refusing a sector that a second chain reaches bounds the bytes read by the file's size, where directory entries
/// that share a chain would otherwise multiply them (N3-SG6R-04).
struct Owners {
    of: Vec<u32>,
    chains: u32,
}

impl Owners {
    fn new(len: usize) -> Self {
        Self {
            of: vec![0; len],
            chains: 0,
        }
    }
}

/// The sectors of the chain that starts at `first` in `table`, each recorded in `owners`; refuses a free entry, a
/// sector outside the table, a chain that reaches one of its own sectors again (a loop) and a sector that an
/// earlier chain holds.
fn chain(table: &[u32], owners: &mut Owners, first: u32) -> Result<Vec<u32>, String> {
    owners.chains = owners.chains.checked_add(1).ok_or("too many chains")?;
    let id = owners.chains;
    let mut out = Vec::new();
    let mut n = first;
    while n != ENDOFCHAIN {
        if out.len() >= table.len() || n == FREESECT {
            return Err(format!("the chain from sector {first} is broken or loops"));
        }
        let at = index(n)?;
        let held = owners
            .of
            .get_mut(at)
            .ok_or_else(|| format!("sector {n} is outside its allocation table"))?;
        if *held == id {
            return Err(format!("the chain from sector {first} loops"));
        }
        if *held != 0 {
            return Err(format!("sector {n} belongs to two chains"));
        }
        *held = id;
        out.push(n);
        n = *table
            .get(at)
            .ok_or_else(|| format!("sector {n} is outside its allocation table"))?;
    }
    Ok(out)
}

struct File<'a> {
    bytes: &'a [u8],
    sector: usize,
}

impl File<'_> {
    /// Sector `n` (sector 0 follows the header, which takes one sector).
    fn sector(&self, n: u32) -> Result<&[u8], String> {
        let start = index(n)?
            .checked_add(1)
            .and_then(|k| k.checked_mul(self.sector))
            .ok_or_else(|| format!("sector {n} is out of range"))?;
        self.bytes
            .get(start..start.saturating_add(self.sector))
            .ok_or_else(|| format!("sector {n} is past the end of the file"))
    }

    /// Every sector of a chain, joined; the sectors are recorded in `owners`.
    fn read_all(&self, fat: &[u32], owners: &mut Owners, first: u32) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        for n in chain(fat, owners, first)? {
            out.extend_from_slice(self.sector(n)?);
        }
        Ok(out)
    }

    /// The first `size` bytes of a chain, recorded in `owners`; a stream of size 0 is empty whatever its start sector
    /// (N3-SG6R-10).
    fn read(
        &self,
        fat: &[u32],
        owners: &mut Owners,
        first: u32,
        size: usize,
    ) -> Result<Vec<u8>, String> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut out = self.read_all(fat, owners, first)?;
        if out.len() < size {
            return Err(format!(
                "a stream of {size} B has {} B of sectors",
                out.len()
            ));
        }
        out.truncate(size);
        Ok(out)
    }
}

/// The first `size` bytes of a chain of 64-byte sectors in the mini stream, each recorded in `owners`; a stream of
/// size 0 is empty whatever its start sector.
fn read_mini(
    mini_stream: &[u8],
    mini_fat: &[u32],
    owners: &mut Owners,
    first: u32,
    size: usize,
) -> Result<Vec<u8>, String> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for n in chain(mini_fat, owners, first)? {
        let at = index(n)?
            .checked_mul(MINI_SECTOR)
            .ok_or_else(|| format!("mini sector {n} is out of range"))?;
        out.extend_from_slice(
            mini_stream
                .get(at..at.saturating_add(MINI_SECTOR))
                .ok_or_else(|| format!("mini sector {n} is past the mini stream"))?,
        );
    }
    if out.len() < size {
        return Err(format!(
            "a stream of {size} B has {} B of mini sectors",
            out.len()
        ));
    }
    out.truncate(size);
    Ok(out)
}

/// The readable form of a Windows Installer stream name: the package stores table and stream names with two
/// characters of `0-9A-Za-z._` packed in one code point of U+3800 to U+47FF, one in U+4800 to U+483F, and U+4840 for
/// the `!` of a table name; any other code point is kept.
pub fn msi_name(name: &str) -> String {
    const ALPHABET: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";
    let letter = |i: u32| char::from(ALPHABET[(i & 0x3F) as usize]);
    let mut out = String::new();
    for c in name.chars() {
        match u32::from(c) {
            v @ 0x3800..=0x47FF => {
                out.push(letter(v - 0x3800));
                out.push(letter((v - 0x3800) >> 6));
            }
            v @ 0x4800..=0x483F => out.push(letter(v - 0x4800)),
            0x4840 => out.push('!'),
            _ => out.push(c),
        }
    }
    out
}

/// The FAT sectors: 109 in the header, then the DIFAT chain from `next`, whose sectors end with the next one's
/// number. The chain is followed at most `count` times and never more often than the file has `sectors`; a DIFAT
/// sector seen twice is refused (N3-SG6R-03: a sector pointing to itself, with free entries only, was followed up
/// to 2^32 times).
fn fat_sectors(f: &File, mut next: u32, count: u32, sectors: usize) -> Result<Vec<u32>, String> {
    let mut list: Vec<u32> = (0..HEADER_DIFAT)
        .filter_map(|i| u32_at(f.bytes, 0x4C + 4 * i))
        .filter(|&n| n != FREESECT)
        .collect();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..count.min(u32::try_from(sectors).unwrap_or(u32::MAX)) {
        if next == ENDOFCHAIN || next == FREESECT || list.len() > sectors {
            break;
        }
        if !seen.insert(next) {
            return Err(format!("the DIFAT chain loops at sector {next}"));
        }
        let mut sector = entries(f.sector(next)?);
        next = sector.pop().ok_or("an empty DIFAT sector")?;
        list.extend(sector.into_iter().filter(|&n| n != FREESECT));
    }
    Ok(list)
}

/// Calls `visit` with every stream of the compound file `bytes`, one at a time in directory order, so that one
/// stream is held at a time (N3-SG6R-04), and returns how many there were. On an error, the streams before it have
/// been visited.
pub fn for_each_stream(bytes: &[u8], mut visit: impl FnMut(Stream)) -> Result<usize, String> {
    if bytes.get(..8) != Some(&SIGNATURE[..]) {
        return Err("not a compound file (signature)".to_owned());
    }
    let header = |at: usize| u32_at(bytes, at).ok_or_else(|| "truncated header".to_owned());
    let shift = u16_at(bytes, 0x1E).ok_or("truncated header")?;
    let mini_shift = u16_at(bytes, 0x20).ok_or("truncated header")?;
    if !matches!(shift, 9 | 12) || mini_shift != 6 {
        return Err(format!(
            "unsupported sector sizes 2^{shift} and 2^{mini_shift}"
        ));
    }
    let f = File {
        bytes,
        sector: 1usize << shift,
    };
    let sectors = bytes.len() / f.sector;
    let fat_count = index(header(0x2C)?)?;
    let (first_dir, cutoff, first_mini_fat) = (header(0x30)?, header(0x38)?, header(0x3C)?);
    let fat_list = fat_sectors(&f, header(0x44)?, header(0x48)?, sectors)?;
    if fat_count > sectors || fat_list.len() < fat_count {
        return Err(format!(
            "{} FAT sectors listed, {fat_count} announced",
            fat_list.len()
        ));
    }
    let mut fat = Vec::new();
    for &n in fat_list.iter().take(fat_count) {
        fat.extend(entries(f.sector(n)?));
    }
    // The owner of each sector: the directory, the mini FAT, the mini stream and each stream hold their own.
    let mut owners = Owners::new(fat.len());
    let dir = f.read_all(&fat, &mut owners, first_dir)?;
    let mut dir_entries = dir.as_chunks::<DIR_ENTRY>().0.iter().map(|e| &e[..]);
    let root = dir_entries.next().ok_or("no directory entry")?;
    if root.get(66) != Some(&ROOT) {
        return Err("the first directory entry is not the root".to_owned());
    }
    let size_of = |e: &[u8]| -> Result<usize, String> {
        let raw = u64_at(e, 120).ok_or("truncated directory entry")?;
        // Version 3 files (512-byte sectors) leave the high half undefined.
        let raw = if shift == 9 { raw & 0xFFFF_FFFF } else { raw };
        usize::try_from(raw).map_err(|_| "a stream size is out of range".to_owned())
    };
    let start_of = |e: &[u8]| u32_at(e, 116).ok_or_else(|| "truncated directory entry".to_owned());
    let mini_stream = f.read(&fat, &mut owners, start_of(root)?, size_of(root)?)?;
    let mini_fat = if first_mini_fat == ENDOFCHAIN {
        Vec::new()
    } else {
        entries(&f.read_all(&fat, &mut owners, first_mini_fat)?)
    };
    let mut mini_owners = Owners::new(mini_fat.len());
    let mut count = 0;
    for e in dir_entries {
        if e.get(66) != Some(&STREAM) {
            continue;
        }
        let len = usize::from(u16_at(e, 64).ok_or("truncated directory entry")?).min(64);
        let units: Vec<u16> = e
            .get(..len)
            .unwrap_or(&[])
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        let name = String::from_utf16_lossy(&units);
        let (start, size) = (start_of(e)?, size_of(e)?);
        let bytes = if u64::try_from(size).unwrap_or(u64::MAX) < u64::from(cutoff) {
            read_mini(&mini_stream, &mini_fat, &mut mini_owners, start, size)
        } else {
            f.read(&fat, &mut owners, start, size)
        }
        .map_err(|why| format!("stream {name:?}: {why}"))?;
        count += 1;
        visit(Stream { name, bytes });
    }
    Ok(count)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Every stream of `bytes`, collected (the tests' view of [`for_each_stream`]).
    fn all(bytes: &[u8]) -> Result<Vec<Stream>, String> {
        let mut out = Vec::new();
        for_each_stream(bytes, |s| out.push(s))?;
        Ok(out)
    }

    /// Byte offset of directory entry `k` (0 is the root) in a file built by [`compound`].
    fn entry_at(k: usize) -> usize {
        2 * 512 + DIR_ENTRY * k
    }

    fn set_u32(file: &mut [u8], at: usize, value: u32) {
        file[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// A version 3 compound file (512-byte sectors) with the given streams: sector 0 the FAT, sector 1 the
    /// directory (four entries, so at most three streams), sector 2 the mini FAT, then the mini stream, then the
    /// streams of 4096 B or more, each in consecutive sectors.
    pub fn compound(streams: &[(&str, &[u8])]) -> Vec<u8> {
        assert!(streams.len() <= 3);
        let mut fat = vec![FREESECT; 128];
        fat[0] = 0xFFFF_FFFD; // FATSECT
        fat[1] = ENDOFCHAIN; // directory
        fat[2] = ENDOFCHAIN; // mini FAT
        let mut mini = Vec::new();
        let mut mini_fat = vec![FREESECT; 128];
        let mut body: Vec<u8> = Vec::new();
        let mut next = 3u32;
        let mut placed = Vec::new();
        // The mini stream first (its sectors start at 3).
        for (name, data) in streams {
            if data.len() < 4096 {
                let first = (mini.len() / 64) as u32;
                let count = data.len().div_ceil(64).max(1);
                for k in 0..count {
                    mini_fat[first as usize + k] = if k + 1 == count {
                        ENDOFCHAIN
                    } else {
                        first + k as u32 + 1
                    };
                }
                mini.extend_from_slice(data);
                mini.resize((first as usize + count) * 64, 0);
                placed.push((*name, first, data.len()));
            }
        }
        let mini_first = if mini.is_empty() { ENDOFCHAIN } else { next };
        let mini_sectors = mini.len().div_ceil(512);
        for k in 0..mini_sectors {
            fat[next as usize] = if k + 1 == mini_sectors {
                ENDOFCHAIN
            } else {
                next + 1
            };
            next += 1;
        }
        let mut mini_padded = mini.clone();
        mini_padded.resize(mini_sectors * 512, 0);
        body.extend_from_slice(&mini_padded);
        for (name, data) in streams {
            if data.len() >= 4096 {
                let first = next;
                let count = data.len().div_ceil(512);
                for k in 0..count {
                    fat[next as usize] = if k + 1 == count { ENDOFCHAIN } else { next + 1 };
                    next += 1;
                }
                let mut d = data.to_vec();
                d.resize(count * 512, 0);
                body.extend_from_slice(&d);
                placed.push((*name, first, data.len()));
            }
        }
        let entry = |name: &str, kind: u8, start: u32, size: usize| {
            let mut e = vec![0u8; DIR_ENTRY];
            let units: Vec<u16> = name.encode_utf16().chain([0]).collect();
            for (i, u) in units.iter().enumerate() {
                e[2 * i..2 * i + 2].copy_from_slice(&u.to_le_bytes());
            }
            e[64..66].copy_from_slice(&((units.len() * 2) as u16).to_le_bytes());
            e[66] = kind;
            e[116..120].copy_from_slice(&start.to_le_bytes());
            e[120..124].copy_from_slice(&(size as u32).to_le_bytes());
            e
        };
        let mut dir = entry("Root Entry", ROOT, mini_first, mini.len());
        for (name, start, size) in &placed {
            dir.extend(entry(name, STREAM, *start, *size));
        }
        dir.resize(512, 0);
        let mut header = vec![0u8; 512];
        header[..8].copy_from_slice(&SIGNATURE);
        header[0x18..0x1A].copy_from_slice(&0x3Eu16.to_le_bytes());
        header[0x1A..0x1C].copy_from_slice(&3u16.to_le_bytes());
        header[0x1C..0x1E].copy_from_slice(&0xFFFEu16.to_le_bytes());
        header[0x1E..0x20].copy_from_slice(&9u16.to_le_bytes());
        header[0x20..0x22].copy_from_slice(&6u16.to_le_bytes());
        header[0x2C..0x30].copy_from_slice(&1u32.to_le_bytes());
        header[0x30..0x34].copy_from_slice(&1u32.to_le_bytes());
        header[0x38..0x3C].copy_from_slice(&4096u32.to_le_bytes());
        header[0x3C..0x40].copy_from_slice(&2u32.to_le_bytes());
        header[0x40..0x44].copy_from_slice(&1u32.to_le_bytes());
        header[0x44..0x48].copy_from_slice(&ENDOFCHAIN.to_le_bytes());
        for i in 0..HEADER_DIFAT {
            header[0x4C + 4 * i..0x50 + 4 * i].copy_from_slice(&FREESECT.to_le_bytes());
        }
        header[0x4C..0x50].copy_from_slice(&0u32.to_le_bytes());
        let mut out = header;
        out.extend(fat.iter().flat_map(|v| v.to_le_bytes()));
        out.extend(dir);
        out.extend(mini_fat.iter().flat_map(|v| v.to_le_bytes()));
        out.extend(body);
        out
    }

    #[test]
    fn small_and_large_streams_are_read_whole() {
        let small: Vec<u8> = (0..150u32).map(|i| (i % 251) as u8).collect();
        let large: Vec<u8> = (0..5000u32).map(|i| (i % 253) as u8).collect();
        let file = compound(&[("small", &small), ("large", &large)]);
        let got = all(&file).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].name.as_str(), &got[0].bytes), ("small", &small));
        assert_eq!((got[1].name.as_str(), &got[1].bytes), ("large", &large));
    }

    #[test]
    fn other_files_and_broken_chains_are_refused() {
        assert!(all(b"MZ not a compound file").is_err());
        let mut file = compound(&[("large", &[7u8; 5000])]);
        // The large stream's first sector points to itself: a loop.
        let first = 3usize; // no mini stream: the large stream starts at sector 3
        file[512 + 4 * first..512 + 4 * first + 4].copy_from_slice(&(first as u32).to_le_bytes());
        assert!(all(&file).unwrap_err().contains("loops"));
        let truncated = &compound(&[("large", &[7u8; 5000])])[..2048];
        assert!(all(truncated).is_err());
    }

    /// N3-SG6R-03: a DIFAT sector whose entries are all free and whose next-pointer is itself, with a DIFAT count
    /// of 0xFFFFFFFF, is refused at once; it was followed 2^32 times (about 5 min) and the file then accepted.
    #[test]
    fn a_self_pointing_difat_sector_is_refused_quickly() {
        let mut file = compound(&[("a", &[1u8; 100])]);
        // Sectors 0 FAT, 1 directory, 2 mini FAT, 3 mini stream; the DIFAT sector is appended as sector 4.
        let difat = u32::try_from(file.len() / 512 - 1).unwrap();
        file.extend(
            std::iter::repeat_n(FREESECT, 127)
                .chain([difat])
                .flat_map(u32::to_le_bytes),
        );
        set_u32(&mut file, 512 + 4 * difat as usize, 0xFFFF_FFFC); // DIFSECT in the FAT
        set_u32(&mut file, 0x44, difat);
        set_u32(&mut file, 0x48, u32::MAX);
        let started = std::time::Instant::now();
        let refused = all(&file).unwrap_err();
        assert!(
            refused.contains("DIFAT chain loops")
                && started.elapsed() < std::time::Duration::from_secs(10),
            "{refused} after {:?}",
            started.elapsed()
        );
    }

    /// N3-SG6R-04: directory entries that share sectors (the same start, a start inside another stream's chain, or
    /// the same mini sector) are refused, so the bytes read stay bounded by the file; 200 entries naming one 1 MiB
    /// chain were read as 200 MiB.
    #[test]
    fn entries_that_share_sectors_are_refused() {
        let large = compound(&[("a", &[7u8; 5000]), ("b", &[8u8; 5000])]);
        // No mini stream: "a" holds sectors 3 to 12, "b" 13 to 22.
        for start in [3u32, 7] {
            let mut file = large.clone();
            set_u32(&mut file, entry_at(2) + 116, start);
            let refused = all(&file).unwrap_err();
            assert!(
                refused.contains("belongs to two chains"),
                "{start}: {refused}"
            );
        }
        let mut small = compound(&[("a", &[7u8; 100]), ("b", &[8u8; 100])]);
        // "a" holds mini sectors 0 and 1, "b" 2 and 3.
        set_u32(&mut small, entry_at(2) + 116, 1);
        let refused = all(&small).unwrap_err();
        assert!(refused.contains("belongs to two chains"), "mini: {refused}");
    }

    /// N3-SG6R-04: whatever the directory and FAT hold, the bytes handed over never exceed the file twice (its
    /// sectors once, the mini stream once), and the streams are handed over one by one.
    #[test]
    fn mutated_tables_never_read_more_than_the_file() {
        let base = compound(&[("a", &[1u8; 300]), ("b", &[2u8; 4200]), ("c", &[3u8; 6000])]);
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..2000 {
            let mut f = base.clone();
            for _ in 0..4 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                // The FAT (sector 0) and the directory (sector 1): chains and start sectors.
                let at = 512 + (state % 1024) as usize;
                f[at] = (state >> 32) as u8;
            }
            let mut total = 0usize;
            let _ = for_each_stream(&f, |s| total += s.bytes.len());
            assert!(total <= 2 * f.len(), "{total} B read from {} B", f.len());
        }
    }

    /// N3-SG6R-10: a stream of size 0 is empty whatever its start sector (some writers store 0, not ENDOFCHAIN).
    #[test]
    fn an_empty_stream_is_empty_whatever_its_start() {
        let large = [5u8; 5000];
        let mut file = compound(&[("empty", &[]), ("large", &large)]);
        set_u32(&mut file, entry_at(1) + 116, 0x0012_3456);
        let got = all(&file).unwrap();
        let shape: Vec<(&str, usize)> = got
            .iter()
            .map(|s| (s.name.as_str(), s.bytes.len()))
            .collect();
        assert_eq!(shape, [("empty", 0), ("large", large.len())]);
    }

    #[test]
    fn msi_stream_names_are_decoded() {
        // "Binary.Icon" as Windows Installer packs it: two letters per code point, one for an odd last letter.
        let pack = |a: u32, b: u32| char::from_u32(0x3800 + a + (b << 6)).unwrap();
        let idx = |c: char| {
            "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._"
                .find(c)
                .unwrap() as u32
        };
        let text = "Binary.Icon";
        let chars: Vec<char> = text.chars().collect();
        let mut packed: String = chars
            .chunks(2)
            .filter(|p| p.len() == 2)
            .map(|p| pack(idx(p[0]), idx(p[1])))
            .collect();
        packed.push(char::from_u32(0x4800 + idx('n')).unwrap());
        assert_eq!(msi_name(&packed), text);
        assert_eq!(
            msi_name("\u{4840}\u{5}SummaryInformation"),
            "!\u{5}SummaryInformation"
        );
    }
    /// Mutated files never panic (the reader runs on build artefacts of any origin).
    #[test]
    fn mutated_files_never_panic() {
        let base = compound(&[("a", &[1u8; 300]), ("b", &[2u8; 4200])]);
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..2000 {
            let mut f = base.clone();
            for _ in 0..4 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let at = (state % f.len() as u64) as usize;
                f[at] = (state >> 32) as u8;
            }
            let _ = for_each_stream(&f, drop);
        }
    }
}
