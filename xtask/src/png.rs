//! Minimal, bounds-checked PNG reader (std only) for the icon rasters (M5.9): 8-bit RGBA, not interlaced,
//! with a zlib/DEFLATE decoder (RFC 1950, RFC 1951) after the canonical-Huffman design of zlib's `puff.c`.
//! Malformed input yields an error, never a panic; sizes are capped so that no input causes unbounded work.

/// The eight-byte PNG signature.
pub const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Largest width or height accepted (the icon rasters are at most 256 px).
const MAX_SIDE: u32 = 1024;

/// A decoded image: straight (not premultiplied) RGBA, rows top to bottom.
#[derive(Debug, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[cfg(test)]
impl Rgba {
    /// The four bytes of the pixel at column `x`, row `y`.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[at],
            self.pixels[at + 1],
            self.pixels[at + 2],
            self.pixels[at + 3],
        ]
    }
}

fn be_u32(b: &[u8], at: usize) -> Result<u32, String> {
    let s = b
        .get(at..at + 4)
        .ok_or_else(|| "truncated PNG".to_owned())?;
    Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

/// One PNG chunk: its type and its data.
pub type Chunk<'a> = ([u8; 4], &'a [u8]);

/// The chunks of a PNG file, up to and including IEND. Checks the signature and that every chunk lies inside the
/// file; CRCs are not checked (the files are pinned by SHA-256).
pub fn chunks(png: &[u8]) -> Result<Vec<Chunk<'_>>, String> {
    if png.get(..8) != Some(&SIGNATURE[..]) {
        return Err("not a PNG file (signature)".to_owned());
    }
    let mut out = Vec::new();
    let mut at = 8usize;
    loop {
        let len = be_u32(png, at)? as usize;
        let kind: [u8; 4] = png
            .get(at + 4..at + 8)
            .ok_or("truncated PNG chunk header")?
            .try_into()
            .map_err(|_| "truncated PNG chunk header")?;
        let data_end = (at + 8)
            .checked_add(len)
            .ok_or("PNG chunk length overflow")?;
        let data = png
            .get(at + 8..data_end)
            .ok_or_else(|| format!("truncated PNG chunk {}", String::from_utf8_lossy(&kind)))?;
        if data_end + 4 > png.len() {
            return Err("truncated PNG chunk CRC".to_owned());
        }
        out.push((kind, data));
        at = data_end + 4;
        if &kind == b"IEND" {
            return Ok(out);
        }
    }
}

/// Width and height from the IHDR of an 8-bit RGBA, non-interlaced PNG; any other format is an error.
pub fn rgba8_size(png: &[u8]) -> Result<(u32, u32), String> {
    let list = chunks(png)?;
    let (kind, ihdr) = list.first().ok_or("PNG without chunks")?;
    if kind != b"IHDR" || ihdr.len() != 13 {
        return Err("the first PNG chunk is not a valid IHDR".to_owned());
    }
    let (width, height) = (be_u32(ihdr, 0)?, be_u32(ihdr, 4)?);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!("unsupported PNG size {width} x {height}"));
    }
    // Bit depth 8, colour type 6 (RGBA), compression 0, filter 0, no interlacing.
    if ihdr[8..13] != [8, 6, 0, 0, 0] {
        return Err("the PNG is not 8-bit RGBA without interlacing".to_owned());
    }
    Ok((width, height))
}

/// Decodes an 8-bit RGBA, non-interlaced PNG.
pub fn decode_rgba(png: &[u8]) -> Result<Rgba, String> {
    let (width, height) = rgba8_size(png)?;
    let mut compressed = Vec::new();
    for (kind, data) in chunks(png)? {
        if &kind == b"IDAT" {
            compressed.extend_from_slice(data);
        }
    }
    let stride = width as usize * 4;
    let expected = (stride + 1) * height as usize;
    let raw = zlib_decompress(&compressed, expected)?;
    if raw.len() != expected {
        return Err(format!(
            "the image data has {} bytes, expected {expected}",
            raw.len()
        ));
    }
    let mut pixels = vec![0u8; stride * height as usize];
    for y in 0..height as usize {
        let filter = raw[y * (stride + 1)];
        let line = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        for x in 0..stride {
            let a = if x >= 4 {
                pixels[y * stride + x - 4]
            } else {
                0
            };
            let b = if y > 0 {
                pixels[(y - 1) * stride + x]
            } else {
                0
            };
            let c = if x >= 4 && y > 0 {
                pixels[(y - 1) * stride + x - 4]
            } else {
                0
            };
            let predictor = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                4 => paeth(a, b, c),
                other => return Err(format!("unknown PNG filter type {other}")),
            };
            pixels[y * stride + x] = line[x].wrapping_add(predictor);
        }
    }
    Ok(Rgba {
        width,
        height,
        pixels,
    })
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Decompresses a zlib stream (no preset dictionary) whose output must not exceed `limit` bytes. The Adler-32
/// trailer is checked.
pub fn zlib_decompress(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    let (&cmf, &flg) = match data {
        [cmf, flg, ..] => (cmf, flg),
        _ => return Err("truncated zlib header".to_owned()),
    };
    if cmf & 0x0f != 8 || cmf >> 4 > 7 || (u16::from(cmf) * 256 + u16::from(flg)) % 31 != 0 {
        return Err("invalid zlib header".to_owned());
    }
    if flg & 0x20 != 0 {
        return Err("zlib preset dictionaries are not supported".to_owned());
    }
    let mut bits = Bits {
        data,
        pos: 2,
        buf: 0,
        count: 0,
    };
    let out = inflate(&mut bits, limit)?;
    // The Adler-32 trailer starts at the next byte boundary.
    let at = bits.pos;
    let want = be_u32(data, at).map_err(|_| "missing zlib Adler-32 trailer".to_owned())?;
    if adler32(&out) != want {
        return Err("zlib Adler-32 mismatch".to_owned());
    }
    Ok(out)
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    count: u32,
}

impl Bits<'_> {
    /// The next `need` bits (at most 16), least significant first.
    fn bits(&mut self, need: u32) -> Result<u32, String> {
        while self.count < need {
            let byte = *self.data.get(self.pos).ok_or("truncated DEFLATE stream")?;
            self.pos += 1;
            self.buf |= u32::from(byte) << self.count;
            self.count += 8;
        }
        let value = self.buf & ((1u32 << need) - 1);
        self.buf >>= need;
        self.count -= need;
        Ok(value)
    }

    /// Drops the bits left in the current byte (before a stored block).
    fn align(&mut self) {
        self.buf = 0;
        self.count = 0;
    }
}

const MAX_BITS: usize = 15;

/// A canonical Huffman code: the number of codes of each length and the symbols ordered by code.
struct Huffman {
    count: [u16; MAX_BITS + 1],
    symbol: Vec<u16>,
}

impl Huffman {
    /// Builds the code from code lengths. An over-subscribed code is an error. An incomplete code is accepted
    /// when `fixed` (the fixed distance code uses 30 of its 32 codes) or when it has at most one code (RFC 1951
    /// allows a single distance code).
    fn new(lengths: &[u8], fixed: bool) -> Result<Self, String> {
        let mut count = [0u16; MAX_BITS + 1];
        for &l in lengths {
            count[usize::from(l)] += 1;
        }
        let mut left: i32 = 1;
        for &c in &count[1..] {
            left = left * 2 - i32::from(c);
            if left < 0 {
                return Err("over-subscribed Huffman code".to_owned());
            }
        }
        let used: u16 = count[1..].iter().sum();
        if left > 0 && used > 1 && !fixed {
            return Err("incomplete Huffman code".to_owned());
        }
        let mut offsets = [0u16; MAX_BITS + 1];
        for len in 1..MAX_BITS {
            offsets[len + 1] = offsets[len] + count[len];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[usize::from(offsets[usize::from(l)])] = s as u16;
                offsets[usize::from(l)] += 1;
            }
        }
        Ok(Huffman { count, symbol })
    }

    fn decode(&self, bits: &mut Bits) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..=MAX_BITS {
            code |= bits.bits(1)? as i32;
            let count = i32::from(self.count[len]);
            if code - count < first {
                return self
                    .symbol
                    .get((index + code - first) as usize)
                    .copied()
                    .ok_or_else(|| "invalid Huffman code".to_owned());
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid Huffman code".to_owned())
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn inflate(bits: &mut Bits, limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let last = bits.bits(1)? == 1;
        match bits.bits(2)? {
            0 => stored(bits, &mut out, limit)?,
            1 => {
                let (lit, dist) = fixed_codes()?;
                codes(bits, &mut out, limit, &lit, &dist)?;
            }
            2 => {
                let (lit, dist) = dynamic_codes(bits)?;
                codes(bits, &mut out, limit, &lit, &dist)?;
            }
            _ => return Err("invalid DEFLATE block type".to_owned()),
        }
        if last {
            bits.align();
            return Ok(out);
        }
    }
}

fn stored(bits: &mut Bits, out: &mut Vec<u8>, limit: usize) -> Result<(), String> {
    bits.align();
    let at = bits.pos;
    let header = bits.data.get(at..at + 4).ok_or("truncated stored block")?;
    let len = usize::from(u16::from_le_bytes([header[0], header[1]]));
    let nlen = u16::from_le_bytes([header[2], header[3]]);
    if nlen != !(len as u16) {
        return Err("stored block length check failed".to_owned());
    }
    let data = bits
        .data
        .get(at + 4..at + 4 + len)
        .ok_or("truncated stored block")?;
    if out.len() + len > limit {
        return Err("DEFLATE output exceeds the expected size".to_owned());
    }
    out.extend_from_slice(data);
    bits.pos = at + 4 + len;
    Ok(())
}

fn fixed_codes() -> Result<(Huffman, Huffman), String> {
    let mut lengths = [0u8; 288];
    for (i, l) in lengths.iter_mut().enumerate() {
        *l = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    Ok((
        Huffman::new(&lengths, true)?,
        Huffman::new(&[5u8; 30], true)?,
    ))
}

fn dynamic_codes(bits: &mut Bits) -> Result<(Huffman, Huffman), String> {
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let nlen = bits.bits(5)? as usize + 257;
    let ndist = bits.bits(5)? as usize + 1;
    let ncode = bits.bits(4)? as usize + 4;
    if nlen > 286 || ndist > 30 {
        return Err("bad DEFLATE code counts".to_owned());
    }
    let mut code_lengths = [0u8; 19];
    for &index in ORDER.iter().take(ncode) {
        code_lengths[index] = bits.bits(3)? as u8;
    }
    let lencode = Huffman::new(&code_lengths, false)?;
    let mut lengths = vec![0u8; nlen + ndist];
    let mut i = 0;
    while i < nlen + ndist {
        let symbol = lencode.decode(bits)?;
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 => {
                let previous = *lengths
                    .get(i.wrapping_sub(1))
                    .filter(|_| i > 0)
                    .ok_or("DEFLATE repeat with no previous length")?;
                (previous, 3 + bits.bits(2)? as usize)
            }
            17 => (0, 3 + bits.bits(3)? as usize),
            _ => (0, 11 + bits.bits(7)? as usize),
        };
        if i + repeat > nlen + ndist {
            return Err("too many DEFLATE code lengths".to_owned());
        }
        lengths[i..i + repeat].fill(value);
        i += repeat;
    }
    if lengths[256] == 0 {
        return Err("DEFLATE code without an end-of-block code".to_owned());
    }
    Ok((
        Huffman::new(&lengths[..nlen], false)?,
        Huffman::new(&lengths[nlen..], false)?,
    ))
}

fn codes(
    bits: &mut Bits,
    out: &mut Vec<u8>,
    limit: usize,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), String> {
    loop {
        let symbol = usize::from(lit.decode(bits)?);
        if symbol < 256 {
            if out.len() >= limit {
                return Err("DEFLATE output exceeds the expected size".to_owned());
            }
            out.push(symbol as u8);
        } else if symbol == 256 {
            return Ok(());
        } else {
            let index = symbol - 257;
            if index >= LENGTH_BASE.len() {
                return Err("invalid DEFLATE length code".to_owned());
            }
            let len = usize::from(LENGTH_BASE[index])
                + bits.bits(u32::from(LENGTH_EXTRA[index]))? as usize;
            let dsym = usize::from(dist.decode(bits)?);
            if dsym >= DIST_BASE.len() {
                return Err("invalid DEFLATE distance code".to_owned());
            }
            let distance =
                usize::from(DIST_BASE[dsym]) + bits.bits(u32::from(DIST_EXTRA[dsym]))? as usize;
            if distance > out.len() {
                return Err("DEFLATE distance before the start of the output".to_owned());
            }
            if out.len() + len > limit {
                return Err("DEFLATE output exceeds the expected size".to_owned());
            }
            let start = out.len() - distance;
            for k in 0..len {
                let byte = out[start + k];
                out.push(byte);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_block_is_copied() {
        // zlib.compress(b"abc", 0)
        let stream = [
            0x78, 0x01, 0x01, 0x03, 0x00, 0xfc, 0xff, 0x61, 0x62, 0x63, 0x02, 0x4d, 0x01, 0x27,
        ];
        assert_eq!(zlib_decompress(&stream, 16).unwrap(), b"abc");
    }

    #[test]
    fn a_fixed_huffman_block_with_a_back_reference_is_decoded() {
        // zlib.compress(b"abcabcabcabc", 9): literals then a length/distance pair.
        let stream = [
            0x78, 0xda, 0x4b, 0x4c, 0x4a, 0x4e, 0x84, 0x21, 0x00, 0x1d, 0xe0, 0x04, 0x99,
        ];
        assert_eq!(zlib_decompress(&stream, 64).unwrap(), b"abcabcabcabc");
    }

    #[test]
    fn a_wrong_adler_checksum_is_refused() {
        let stream = [
            0x78, 0x01, 0x01, 0x03, 0x00, 0xfc, 0xff, 0x61, 0x62, 0x63, 0x02, 0x4d, 0x01, 0x28,
        ];
        assert!(zlib_decompress(&stream, 16).is_err());
    }

    #[test]
    fn output_beyond_the_limit_is_refused() {
        let stream = [
            0x78, 0x01, 0x01, 0x03, 0x00, 0xfc, 0xff, 0x61, 0x62, 0x63, 0x02, 0x4d, 0x01, 0x27,
        ];
        assert!(zlib_decompress(&stream, 2).is_err());
    }

    #[test]
    fn truncated_input_fails_without_panicking() {
        let png = std::fs::read(crate::repo_root().join("assets/icon/png/perfy-16.png"))
            .expect("read the 16 px PNG");
        for cut in 0..png.len() {
            let _ = decode_rgba(&png[..cut]);
        }
        assert!(decode_rgba(&png[..png.len() - 1]).is_err());
    }

    #[test]
    fn non_rgba_pngs_are_refused() {
        let mut png = std::fs::read(crate::repo_root().join("assets/icon/png/perfy-16.png"))
            .expect("read the 16 px PNG");
        png[8 + 8 + 9] = 2; // IHDR colour type: RGB
        assert!(rgba8_size(&png).is_err());
    }

    #[test]
    fn the_16_px_raster_has_transparent_corners_and_an_opaque_tile() {
        let png = std::fs::read(crate::repo_root().join("assets/icon/png/perfy-16.png"))
            .expect("read the 16 px PNG");
        let image = decode_rgba(&png).expect("decode");
        assert_eq!((image.width, image.height), (16, 16));
        // The small tile fills the square with 3.5 px corner radii: the corner pixels keep a trace of coverage
        // (System.Drawing decodes the same alpha values).
        for (x, y) in [(0, 0), (15, 0), (0, 15), (15, 15)] {
            assert!(image.pixel(x, y)[3] < 32, "corner {x},{y}");
        }
        assert_eq!(image.pixel(8, 1)[3], 255);
    }
}
