//! `std.assets` compile-time embed table, traversal-safe streaming loader, and
//! pure safe-Rust WAV PCM, TGA (uncompressed/RLE), BMP, PNG-RGBA (full RFC 1951
//! inflate + scanline filters + CRC32/Adler-32), and OBJ mesh decoders (`T21`).

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use crate::render::{Aabb, Vec3};
use crate::{fnv1a64, AppError};

const MAX_IMAGE_DIM: u32 = 8192;
const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedAsset {
    pub name: &'static str,
    pub mime: &'static str,
    pub bytes: &'static [u8],
    pub digest: u64,
}

impl EmbeddedAsset {
    pub fn new(name: &'static str, mime: &'static str, bytes: &'static [u8]) -> Self {
        Self {
            name,
            mime,
            bytes,
            digest: fnv1a64(bytes),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct EmbeddedAssetTable {
    entries: Vec<EmbeddedAsset>,
}

impl EmbeddedAssetTable {
    pub fn register(&mut self, asset: EmbeddedAsset) {
        self.entries.push(asset);
    }

    pub fn lookup(&self, name: &str) -> Option<&EmbeddedAsset> {
        self.entries.iter().find(|e| e.name == name)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Traversal-safe asset reader confined to a base directory.
pub struct StreamingAssetLoader {
    root: PathBuf,
    max_bytes: usize,
}

impl StreamingAssetLoader {
    pub fn new(root: impl Into<PathBuf>, max_bytes: usize) -> Self {
        Self {
            root: root.into(),
            max_bytes: max_bytes.min(MAX_DECODED_BYTES),
        }
    }

    pub fn read_all(&self, rel_path: &str) -> Result<Vec<u8>, AppError> {
        let p = Path::new(rel_path);
        if p.is_absolute()
            || p.components()
                .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
        {
            return Err(AppError::new("assets", format!("unsafe asset path '{rel_path}'")));
        }
        let full = self.root.join(p);
        let root_canon = self
            .root
            .canonicalize()
            .map_err(|e| AppError::new("assets", format!("canonicalize root: {e}")))?;
        let full_canon = full
            .canonicalize()
            .map_err(|e| AppError::new("assets", format!("read '{rel_path}': {e}")))?;
        if !full_canon.starts_with(&root_canon) {
            return Err(AppError::new("assets", format!("asset path escapes root '{rel_path}'")));
        }
        let meta = std::fs::metadata(&full_canon)
            .map_err(|e| AppError::new("assets", format!("stat '{rel_path}': {e}")))?;
        if meta.len() > self.max_bytes as u64 {
            return Err(AppError::new("assets", format!("asset '{rel_path}' exceeds size cap")));
        }
        let file = std::fs::File::open(&full_canon)
            .map_err(|e| AppError::new("assets", format!("read '{rel_path}': {e}")))?;
        let mut bytes = Vec::with_capacity((meta.len() as usize).min(self.max_bytes));
        file.take(self.max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| AppError::new("assets", format!("read '{rel_path}': {e}")))?;
        if bytes.len() > self.max_bytes {
            return Err(AppError::new("assets", format!("asset '{rel_path}' exceeds size cap")));
        }
        Ok(bytes)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WavAudio {
    pub sample_rate: u32,
    pub channels: u16,
    /// Interleaved normalized `f32` PCM samples (`-1.0..=1.0`).
    pub samples: Vec<f32>,
}

/// Decodes RIFF/WAVE PCM (`16-bit int` or `32-bit float`), skipping auxiliary chunks.
pub fn decode_wav(bytes: &[u8]) -> Result<WavAudio, AppError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AppError::new("wav", "invalid RIFF/WAVE header"));
    }
    let mut pos = 12usize;
    let mut fmt_info: Option<(u16, u16, u32, u16)> = None;
    let mut data_slice: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        pos += 8;
        let end = pos
            .checked_add(size)
            .ok_or_else(|| AppError::new("wav", "chunk length overflow"))?;
        let chunk = bytes
            .get(pos..end)
            .ok_or_else(|| AppError::new("wav", "truncated chunk"))?;
        if id == b"fmt " {
            if chunk.len() < 16 {
                return Err(AppError::new("wav", "truncated fmt chunk"));
            }
            let audio_fmt = u16::from_le_bytes([chunk[0], chunk[1]]);
            let ch = u16::from_le_bytes([chunk[2], chunk[3]]);
            let sr = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            let bits = u16::from_le_bytes([chunk[14], chunk[15]]);
            fmt_info = Some((audio_fmt, ch, sr, bits));
        } else if id == b"data" {
            data_slice = Some(chunk);
        }
        pos = end + (size & 1);
    }
    let (audio_fmt, channels, sample_rate, bits) =
        fmt_info.ok_or_else(|| AppError::new("wav", "missing fmt chunk"))?;
    let data = data_slice.ok_or_else(|| AppError::new("wav", "missing data chunk"))?;
    if channels == 0 || sample_rate == 0 || data.len() > MAX_DECODED_BYTES {
        return Err(AppError::new("wav", "invalid channel count, sample rate, or size"));
    }
    let samples = match (audio_fmt, bits) {
        (1, 16) => {
            if (data.len() & 1) != 0 {
                return Err(AppError::new("wav", "odd 16-bit PCM byte length"));
            }
            data.as_chunks::<2>()
                .0
                .iter()
                .map(|&b| i16::from_le_bytes(b) as f32 / 32768.0)
                .collect()
        }
        (3, 32) => {
            if (data.len() & 3) != 0 {
                return Err(AppError::new("wav", "unaligned 32-bit float PCM byte length"));
            }
            data.as_chunks::<4>()
                .0
                .iter()
                .map(|&b| f32::from_le_bytes(b))
                .collect()
        }
        _ => {
            return Err(AppError::new(
                "wav",
                format!("unsupported WAV format={audio_fmt} bits={bits}"),
            ));
        }
    };
    Ok(WavAudio {
        sample_rate,
        channels,
        samples,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn checked_rgba_len(w: u32, h: u32, ctx: &'static str) -> Result<usize, AppError> {
    if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return Err(AppError::new(ctx, format!("invalid dimensions {w}x{h}")));
    }
    let len = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| AppError::new(ctx, "image byte length overflow"))?;
    if len > MAX_DECODED_BYTES {
        return Err(AppError::new(ctx, "image exceeds decoded byte cap"));
    }
    Ok(len)
}

/// Decodes TGA true-color images: type 2 (uncompressed) and type 10 (RLE), 24/32-bit.
pub fn decode_tga(bytes: &[u8]) -> Result<DecodedImage, AppError> {
    if bytes.len() < 18 {
        return Err(AppError::new("tga", "truncated header"));
    }
    let id_len = bytes[0] as usize;
    let img_type = bytes[2];
    let width = u16::from_le_bytes([bytes[12], bytes[13]]) as u32;
    let height = u16::from_le_bytes([bytes[14], bytes[15]]) as u32;
    let bpp = bytes[16];
    let desc = bytes[17];
    if img_type != 2 && img_type != 10 {
        return Err(AppError::new("tga", format!("unsupported TGA type {img_type}")));
    }
    if bpp != 24 && bpp != 32 {
        return Err(AppError::new("tga", format!("unsupported TGA bpp {bpp}")));
    }
    let rgba_len = checked_rgba_len(width, height, "tga")?;
    let px_bytes = (bpp / 8) as usize;
    let total_px = (width as usize) * (height as usize);
    let mut pos = 18 + id_len;
    if pos > bytes.len() {
        return Err(AppError::new("tga", "truncated image id"));
    }
    let mut raw = vec![0u8; rgba_len];
    let mut written = 0usize;
    let read_px = |pos: &mut usize| -> Result<[u8; 4], AppError> {
        let s = bytes
            .get(*pos..*pos + px_bytes)
            .ok_or_else(|| AppError::new("tga", "truncated pixel stream"))?;
        *pos += px_bytes;
        Ok([s[2], s[1], s[0], if px_bytes == 4 { s[3] } else { 255 }])
    };
    if img_type == 2 {
        for _ in 0..total_px {
            let p = read_px(&mut pos)?;
            raw[written..written + 4].copy_from_slice(&p);
            written += 4;
        }
    } else {
        while written < rgba_len {
            let hdr = *bytes
                .get(pos)
                .ok_or_else(|| AppError::new("tga", "truncated RLE packet"))?;
            pos += 1;
            let count = (hdr & 0x7f) as usize + 1;
            if written + count * 4 > rgba_len {
                return Err(AppError::new("tga", "RLE packet overflows image"));
            }
            if (hdr & 0x80) != 0 {
                let p = read_px(&mut pos)?;
                for _ in 0..count {
                    raw[written..written + 4].copy_from_slice(&p);
                    written += 4;
                }
            } else {
                for _ in 0..count {
                    let p = read_px(&mut pos)?;
                    raw[written..written + 4].copy_from_slice(&p);
                    written += 4;
                }
            }
        }
    }
    let top_origin = (desc & 0x20) != 0;
    let rgba = if top_origin {
        raw
    } else {
        let stride = (width as usize) * 4;
        let mut flipped = vec![0u8; rgba_len];
        for y in 0..height as usize {
            let src_y = height as usize - 1 - y;
            flipped[y * stride..(y + 1) * stride]
                .copy_from_slice(&raw[src_y * stride..(src_y + 1) * stride]);
        }
        flipped
    };
    Ok(DecodedImage { width, height, rgba })
}

/// Decodes uncompressed 24-bit and 32-bit BMP images (bottom-up and top-down).
pub fn decode_bmp(bytes: &[u8]) -> Result<DecodedImage, AppError> {
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return Err(AppError::new("bmp", "invalid BMP signature or header"));
    }
    let data_off = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    if dib_size < 40 {
        return Err(AppError::new("bmp", "unsupported DIB header"));
    }
    let w_i32 = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let h_i32 = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
    let comp = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);
    if w_i32 <= 0 || h_i32 == 0 || h_i32 == i32::MIN {
        return Err(AppError::new("bmp", "invalid BMP dimensions"));
    }
    if (bpp != 24 && bpp != 32) || (comp != 0 && comp != 3) {
        return Err(AppError::new("bmp", format!("unsupported BMP bpp={bpp} comp={comp}")));
    }
    let width = w_i32 as u32;
    let top_down = h_i32 < 0;
    let height = h_i32.unsigned_abs();
    let rgba_len = checked_rgba_len(width, height, "bmp")?;
    let px_bytes = (bpp / 8) as usize;
    let row_stride = ((width as usize) * px_bytes + 3) & !3usize;
    let total_src = row_stride
        .checked_mul(height as usize)
        .and_then(|n| data_off.checked_add(n))
        .ok_or_else(|| AppError::new("bmp", "pixel offset overflow"))?;
    if total_src > bytes.len() {
        return Err(AppError::new("bmp", "truncated BMP pixel data"));
    }
    let mut rgba = vec![0u8; rgba_len];
    for y in 0..height as usize {
        let src_y = if top_down { y } else { height as usize - 1 - y };
        let src_row = &bytes[data_off + src_y * row_stride..data_off + (src_y + 1) * row_stride];
        for x in 0..width as usize {
            let s = &src_row[x * px_bytes..];
            let dst = (y * width as usize + x) * 4;
            rgba[dst] = s[2];
            rgba[dst + 1] = s[1];
            rgba[dst + 2] = s[0];
            rgba[dst + 3] = if px_bytes == 4 { s[3] } else { 255 };
        }
    }
    Ok(DecodedImage { width, height, rgba })
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    (s2 << 16) | s1
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            buf: 0,
            bits: 0,
        }
    }

    fn fill(&mut self, n: u32) {
        while self.bits < n && self.pos < self.data.len() {
            self.buf |= u64::from(self.data[self.pos]) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
    }

    fn read(&mut self, n: u32) -> Result<u32, AppError> {
        self.fill(n);
        if self.bits < n {
            return Err(AppError::new("png", "unexpected EOF in deflate stream"));
        }
        let v = (self.buf & ((1u64 << n) - 1)) as u32;
        self.buf >>= n;
        self.bits -= n;
        Ok(v)
    }

    fn align_byte(&mut self) {
        let drop = self.bits & 7;
        self.buf >>= drop;
        self.bits -= drop;
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], AppError> {
        self.align_byte();
        let bytes_in_buf = (self.bits / 8) as usize;
        if bytes_in_buf > self.pos {
            return Err(AppError::new("png", "bit buffer underflow"));
        }
        self.pos -= bytes_in_buf;
        self.buf = 0;
        self.bits = 0;
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| AppError::new("png", "stored block overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| AppError::new("png", "truncated stored deflate block"))?;
        self.pos = end;
        Ok(slice)
    }
}

struct HuffTable {
    max_bits: usize,
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffTable {
    fn build(lengths: &[u8]) -> Result<Self, AppError> {
        let mut counts = [0u16; 16];
        let mut max_bits = 0usize;
        for &l in lengths {
            if l > 15 {
                return Err(AppError::new("png", "Huffman code length > 15"));
            }
            if l > 0 {
                counts[l as usize] += 1;
                max_bits = max_bits.max(l as usize);
            }
        }
        let mut offs = [0usize; 16];
        for i in 1..15 {
            offs[i + 1] = offs[i] + counts[i] as usize;
        }
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        let mut symbols = vec![0u16; total];
        for (sym, &l) in lengths.iter().enumerate() {
            if l > 0 {
                let idx = offs[l as usize];
                offs[l as usize] += 1;
                symbols[idx] = sym as u16;
            }
        }
        Ok(Self {
            max_bits,
            counts,
            symbols,
        })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> Result<u16, AppError> {
        let mut code = 0u32;
        let mut first = 0u32;
        let mut index = 0usize;
        for len in 1..=self.max_bits {
            code |= br.read(1)?;
            let count = u32::from(self.counts[len]);
            if code < first + count {
                return Ok(self.symbols[index + (code - first) as usize]);
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(AppError::new("png", "invalid Huffman code"))
    }
}

fn zlib_inflate(zdata: &[u8], expected_max: usize) -> Result<Vec<u8>, AppError> {
    if zdata.len() < 6 {
        return Err(AppError::new("png", "truncated zlib stream"));
    }
    let cmf = zdata[0];
    let flg = zdata[1];
    if (cmf & 0x0f) != 8 || ((u16::from(cmf) * 256 + u16::from(flg)) % 31) != 0 || (flg & 0x20) != 0 {
        return Err(AppError::new("png", "unsupported zlib header"));
    }
    let mut br = BitReader::new(&zdata[2..zdata.len() - 4]);
    let mut out = Vec::new();
    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [usize; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u32; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    loop {
        let bfinal = br.read(1)?;
        let btype = br.read(2)?;
        match btype {
            0 => {
                let hdr = br.read_bytes(4)?;
                let len = u16::from_le_bytes([hdr[0], hdr[1]]) as usize;
                let nlen = u16::from_le_bytes([hdr[2], hdr[3]]) as usize;
                if (len ^ nlen) != 0xffff {
                    return Err(AppError::new("png", "invalid stored block length"));
                }
                if out.len() + len > expected_max {
                    return Err(AppError::new("png", "decompressed data exceeds cap"));
                }
                out.extend_from_slice(br.read_bytes(len)?);
            }
            1 | 2 => {
                let (lit_tab, dist_tab) = if btype == 1 {
                    let mut ll = [0u8; 288];
                    ll[..144].fill(8);
                    ll[144..256].fill(9);
                    ll[256..280].fill(7);
                    ll[280..].fill(8);
                    (HuffTable::build(&ll)?, HuffTable::build(&[5u8; 32])?)
                } else {
                    let hlit = br.read(5)? as usize + 257;
                    let hdist = br.read(5)? as usize + 1;
                    let hclen = br.read(4)? as usize + 4;
                    if hlit > 286 || hdist > 30 {
                        return Err(AppError::new("png", "invalid dynamic Huffman table counts"));
                    }
                    const ORDER: [usize; 19] = [
                        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                    ];
                    let mut cl = [0u8; 19];
                    for &slot in &ORDER[..hclen] {
                        cl[slot] = br.read(3)? as u8;
                    }
                    let cl_tab = HuffTable::build(&cl)?;
                    let mut lens = Vec::with_capacity(hlit + hdist);
                    while lens.len() < hlit + hdist {
                        let sym = cl_tab.decode(&mut br)?;
                        match sym {
                            0..=15 => lens.push(sym as u8),
                            16 => {
                                let prev = *lens
                                    .last()
                                    .ok_or_else(|| AppError::new("png", "bad repeat code"))?;
                                let rep = br.read(2)? as usize + 3;
                                if lens.len() + rep > hlit + hdist {
                                    return Err(AppError::new("png", "code length repeat overflow"));
                                }
                                lens.resize(lens.len() + rep, prev);
                            }
                            17 => {
                                let rep = br.read(3)? as usize + 3;
                                if lens.len() + rep > hlit + hdist {
                                    return Err(AppError::new("png", "zero repeat overflow"));
                                }
                                lens.resize(lens.len() + rep, 0);
                            }
                            18 => {
                                let rep = br.read(7)? as usize + 11;
                                if lens.len() + rep > hlit + hdist {
                                    return Err(AppError::new("png", "long zero repeat overflow"));
                                }
                                lens.resize(lens.len() + rep, 0);
                            }
                            _ => return Err(AppError::new("png", "bad code length symbol")),
                        }
                    }
                    (
                        HuffTable::build(&lens[..hlit])?,
                        HuffTable::build(&lens[hlit..hlit + hdist])?,
                    )
                };
                loop {
                    let sym = lit_tab.decode(&mut br)?;
                    if sym < 256 {
                        if out.len() >= expected_max {
                            return Err(AppError::new("png", "decompressed data exceeds cap"));
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let li = (sym - 257) as usize;
                        if li >= LEN_BASE.len() {
                            return Err(AppError::new("png", "invalid length symbol"));
                        }
                        let len = LEN_BASE[li] + br.read(LEN_EXTRA[li])? as usize;
                        let di = dist_tab.decode(&mut br)? as usize;
                        if di >= DIST_BASE.len() {
                            return Err(AppError::new("png", "invalid distance symbol"));
                        }
                        let dist = DIST_BASE[di] + br.read(DIST_EXTRA[di])? as usize;
                        if dist == 0 || dist > out.len() || out.len() + len > expected_max {
                            return Err(AppError::new("png", "invalid LZ77 back-reference"));
                        }
                        for _ in 0..len {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return Err(AppError::new("png", "reserved deflate block type")),
        }
        if bfinal != 0 {
            break;
        }
    }
    let want_adler = u32::from_be_bytes([
        zdata[zdata.len() - 4],
        zdata[zdata.len() - 3],
        zdata[zdata.len() - 2],
        zdata[zdata.len() - 1],
    ]);
    if adler32(&out) != want_adler {
        return Err(AppError::new("png", "zlib Adler-32 checksum mismatch"));
    }
    Ok(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i32::from(a) + i32::from(b) - i32::from(c);
    let pa = (p - i32::from(a)).abs();
    let pb = (p - i32::from(b)).abs();
    let pc = (p - i32::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Decodes non-interlaced 8-bit PNG images (Gray, RGB, RGBA) with full zlib/DEFLATE and CRC32 checks.
pub fn decode_png(bytes: &[u8]) -> Result<DecodedImage, AppError> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 8 || &bytes[..8] != SIG {
        return Err(AppError::new("png", "invalid PNG signature"));
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut saw_ihdr = false;
    let mut saw_iend = false;
    let mut idat = Vec::new();
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_end = pos
            .checked_add(8)
            .and_then(|p| p.checked_add(len))
            .ok_or_else(|| AppError::new("png", "chunk length overflow"))?;
        let crc_end = data_end
            .checked_add(4)
            .ok_or_else(|| AppError::new("png", "chunk CRC overflow"))?;
        if crc_end > bytes.len() {
            return Err(AppError::new("png", "truncated PNG chunk"));
        }
        let want_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        if crc32(&bytes[pos + 4..data_end]) != want_crc {
            return Err(AppError::new("png", "PNG chunk CRC32 mismatch"));
        }
        let data = &bytes[pos + 8..data_end];
        if kind == b"IHDR" {
            if data.len() != 13 {
                return Err(AppError::new("png", "invalid IHDR length"));
            }
            width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
            let bit_depth = data[8];
            color_type = data[9];
            let interlace = data[12];
            if bit_depth != 8 || (color_type != 0 && color_type != 2 && color_type != 6) || interlace != 0 {
                return Err(AppError::new(
                    "png",
                    format!("unsupported PNG depth={bit_depth} color={color_type} interlace={interlace}"),
                ));
            }
            saw_ihdr = true;
        } else if kind == b"IDAT" {
            idat.extend_from_slice(data);
        } else if kind == b"IEND" {
            saw_iend = true;
            break;
        }
        pos = crc_end;
    }
    if !saw_ihdr || !saw_iend {
        return Err(AppError::new("png", "missing IHDR or IEND chunk"));
    }
    let rgba_len = checked_rgba_len(width, height, "png")?;
    let bpp = match color_type {
        0 => 1usize,
        2 => 3,
        6 => 4,
        _ => return Err(AppError::new("png", "unsupported color type")),
    };
    let stride = (width as usize) * bpp;
    let expected_raw = (height as usize) * (1 + stride);
    let raw = zlib_inflate(&idat, expected_raw)?;
    if raw.len() != expected_raw {
        return Err(AppError::new("png", "decoded PNG byte count mismatch"));
    }
    let mut recon = vec![0u8; (height as usize) * stride];
    for y in 0..height as usize {
        let filter = raw[y * (1 + stride)];
        let src = &raw[y * (1 + stride) + 1..(y + 1) * (1 + stride)];
        let row_off = y * stride;
        for x in 0..stride {
            let a = if x >= bpp { recon[row_off + x - bpp] } else { 0 };
            let b = if y > 0 { recon[row_off - stride + x] } else { 0 };
            let c = if y > 0 && x >= bpp {
                recon[row_off - stride + x - bpp]
            } else {
                0
            };
            recon[row_off + x] = match filter {
                0 => src[x],
                1 => src[x].wrapping_add(a),
                2 => src[x].wrapping_add(b),
                3 => src[x].wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => src[x].wrapping_add(paeth(a, b, c)),
                _ => return Err(AppError::new("png", format!("invalid scanline filter {filter}"))),
            };
        }
    }
    let mut rgba = vec![0u8; rgba_len];
    for i in 0..(width as usize * height as usize) {
        match bpp {
            1 => {
                let g = recon[i];
                rgba[i * 4..i * 4 + 4].copy_from_slice(&[g, g, g, 255]);
            }
            3 => {
                rgba[i * 4..i * 4 + 3].copy_from_slice(&recon[i * 3..i * 3 + 3]);
                rgba[i * 4 + 3] = 255;
            }
            _ => {
                rgba[i * 4..i * 4 + 4].copy_from_slice(&recon[i * 4..i * 4 + 4]);
            }
        }
    }
    Ok(DecodedImage { width, height, rgba })
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObjMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub bounds: Aabb,
}

fn resolve_obj_idx(raw: &str, len: usize) -> Result<usize, AppError> {
    let idx: isize = raw
        .parse()
        .map_err(|_| AppError::new("obj", format!("invalid index '{raw}'")))?;
    let resolved = if idx > 0 {
        idx as usize - 1
    } else if idx < 0 {
        let off = idx.unsigned_abs();
        len.checked_sub(off)
            .ok_or_else(|| AppError::new("obj", "negative index underflow"))?
    } else {
        return Err(AppError::new("obj", "OBJ indices are 1-based"));
    };
    if resolved >= len {
        return Err(AppError::new("obj", format!("index {idx} out of range {len}")));
    }
    Ok(resolved)
}

/// Parses Wavefront OBJ (`v`, `vt`, `vn`, `f` with fan triangulation and negative indices).
pub fn decode_obj(text: &str) -> Result<ObjMesh, AppError> {
    let mut raw_pos = Vec::new();
    let mut raw_uv = Vec::new();
    let mut raw_nrm = Vec::new();
    let mut positions = Vec::new();
    let mut uvs = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    let mut min_v = [f32::INFINITY; 3];
    let mut max_v = [f32::NEG_INFINITY; 3];

    let parse_f32 = |s: &str| {
        s.parse::<f32>()
            .map_err(|_| AppError::new("obj", format!("invalid float '{s}'")))
    };

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("v") => {
                let x = parse_f32(parts.next().ok_or_else(|| AppError::new("obj", "missing v.x"))?)?;
                let y = parse_f32(parts.next().ok_or_else(|| AppError::new("obj", "missing v.y"))?)?;
                let z = parse_f32(parts.next().ok_or_else(|| AppError::new("obj", "missing v.z"))?)?;
                for i in 0..3 {
                    let c = [x, y, z][i];
                    min_v[i] = min_v[i].min(c);
                    max_v[i] = max_v[i].max(c);
                }
                raw_pos.push([x, y, z]);
            }
            Some("vt") => {
                let u = parse_f32(parts.next().ok_or_else(|| AppError::new("obj", "missing vt.u"))?)?;
                let v = parse_f32(parts.next().unwrap_or("0"))?;
                raw_uv.push([u, v]);
            }
            Some("vn") => {
                let x = parse_f32(parts.next().ok_or_else(|| AppError::new("obj", "missing vn.x"))?)?;
                let y = parse_f32(parts.next().ok_or_else(|| AppError::new("obj", "missing vn.y"))?)?;
                let z = parse_f32(parts.next().ok_or_else(|| AppError::new("obj", "missing vn.z"))?)?;
                raw_nrm.push([x, y, z]);
            }
            Some("f") => {
                let mut face_verts = Vec::new();
                for tok in parts {
                    let mut comps = tok.split('/');
                    let pi = resolve_obj_idx(
                        comps.next().ok_or_else(|| AppError::new("obj", "empty face vertex"))?,
                        raw_pos.len(),
                    )?;
                    let uv = match comps.next() {
                        Some(s) if !s.is_empty() => raw_uv[resolve_obj_idx(s, raw_uv.len())?],
                        _ => [0.0, 0.0],
                    };
                    let nrm = match comps.next() {
                        Some(s) if !s.is_empty() => raw_nrm[resolve_obj_idx(s, raw_nrm.len())?],
                        _ => [0.0, 1.0, 0.0],
                    };
                    let vidx = positions.len() as u32;
                    positions.push(raw_pos[pi]);
                    uvs.push(uv);
                    normals.push(nrm);
                    face_verts.push(vidx);
                }
                if face_verts.len() < 3 {
                    return Err(AppError::new("obj", "face has fewer than 3 vertices"));
                }
                for i in 1..face_verts.len() - 1 {
                    indices.extend_from_slice(&[face_verts[0], face_verts[i], face_verts[i + 1]]);
                }
            }
            _ => {}
        }
    }
    if positions.is_empty() {
        return Err(AppError::new("obj", "OBJ mesh contains no faces"));
    }
    Ok(ObjMesh {
        positions,
        normals,
        uvs,
        indices,
        bounds: Aabb {
            min: Vec3::new(min_v[0], min_v[1], min_v[2]),
            max: Vec3::new(max_v[0], max_v[1], max_v[2]),
        },
    })
}
