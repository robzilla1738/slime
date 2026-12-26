//! Pure-Rust WebAssembly binary section and per-function code size analyzer.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write as _;

use flate2::write::GzEncoder;
use flate2::Compression;

/// Standard WebAssembly section breakdown entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmSection {
    /// Numeric WebAssembly section ID (`0` = Custom, `10` = Code, etc.).
    pub id: u8,
    /// Human-readable section name (custom section name when `id == 0`).
    pub name: String,
    /// Byte offset of section payload start in the binary.
    pub payload_offset: usize,
    /// Section payload size in bytes (excluding section ID + size varint header).
    pub payload_bytes: usize,
    /// Total section size in bytes (including section ID + size varint header).
    pub total_bytes: usize,
}

/// Code-section body size for a single defined WebAssembly function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmFunctionSize {
    /// Unified WebAssembly function index (offset past imported functions).
    pub func_index: u32,
    /// Resolved symbol name from the `export` section or `name` custom section, if present.
    pub name: Option<String>,
    /// Offset of the body-size prefix relative to the CODE section payload.
    pub code_offset: usize,
    /// Function body size in bytes (including its body-size varint prefix).
    pub total_bytes: usize,
    /// Function body payload size in bytes (locals + bytecode).
    pub body_bytes: usize,
}

/// Complete parsed size report for a `.wasm` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmSizeReport {
    /// Total raw `.wasm` file size in bytes.
    pub raw_bytes: usize,
    /// Gzip-compressed size (level 9) in bytes.
    pub gzip_bytes: usize,
    /// Number of imported functions (used to offset defined function indices).
    pub imported_funcs: u32,
    /// Number of defined functions in the `Code` section.
    pub defined_funcs: u32,
    /// Total bytes occupied by the `Code` section payload.
    pub code_bytes: usize,
    /// Total bytes occupied by the `Data` section payload.
    pub data_bytes: usize,
    /// Total bytes occupied by all `Custom` sections.
    pub custom_bytes: usize,
    /// Ordered sections present in the binary.
    pub sections: Vec<WasmSection>,
    /// Per-function code sizes sorted descending by size, then ascending by index.
    pub functions: Vec<WasmFunctionSize>,
}

/// Errors produced by [`parse_wasm_size`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WasmSizeError {
    /// Missing or invalid `\0asm` magic bytes or unsupported version.
    InvalidHeader,
    /// Unexpected end of file while reading a section or body.
    UnexpectedEof,
    /// Invalid or overflowing LEB128 integer.
    InvalidLeb128,
    /// Section payload length exceeds remaining file bytes.
    SectionOutOfBounds {
        /// Section ID.
        id: u8,
        /// Declared payload size.
        size: usize,
        /// Remaining bytes available.
        remaining: usize,
    },
    /// Invalid UTF-8 inside a custom section name, export name, or `name` subsection.
    InvalidUtf8,
    /// Compression error while computing gzip byte length.
    GzipError(String),
}

impl fmt::Display for WasmSizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WasmSizeError::InvalidHeader => {
                write!(f, "invalid WebAssembly magic header or version (expected \\0asm v1)")
            }
            WasmSizeError::UnexpectedEof => write!(f, "unexpected end of WebAssembly binary"),
            WasmSizeError::InvalidLeb128 => write!(f, "invalid LEB128 integer in WebAssembly binary"),
            WasmSizeError::SectionOutOfBounds {
                id,
                size,
                remaining,
            } => write!(
                f,
                "WebAssembly section {id} declares {size} bytes but only {remaining} remain"
            ),
            WasmSizeError::InvalidUtf8 => write!(f, "invalid UTF-8 string in WebAssembly binary"),
            WasmSizeError::GzipError(msg) => write!(f, "gzip compression failed: {msg}"),
        }
    }
}

impl std::error::Error for WasmSizeError {}

/// Measure a stream without retaining its contents or compressed output.
/// The tuple holds uncompressed bytes and portable level-9 gzip bytes.
pub fn measure_asset(mut input: impl std::io::Read) -> std::io::Result<(u64, u64)> {
    struct Count(u64);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len() as u64;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut encoder = GzEncoder::new(Count(0), Compression::best());
    let raw = std::io::copy(&mut input, &mut encoder)?;
    Ok((raw, encoder.finish()?.0))
}

/// Computes the exact level-9 gzip byte length of `bytes` using pure Rust (`miniz_oxide`).
pub fn gzip_len(bytes: &[u8]) -> Result<usize, WasmSizeError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    encoder
        .write_all(bytes)
        .map_err(|e| WasmSizeError::GzipError(e.to_string()))?;
    let out = encoder
        .finish()
        .map_err(|e| WasmSizeError::GzipError(e.to_string()))?;
    Ok(out.len())
}

/// Parses a WebAssembly binary into section and per-function code breakdowns plus gzip size.
pub fn parse_wasm_size(bytes: &[u8]) -> Result<WasmSizeReport, WasmSizeError> {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" || bytes[4..8] != [1, 0, 0, 0] {
        return Err(WasmSizeError::InvalidHeader);
    }

    let mut pos = 8usize;
    let mut sections = Vec::new();
    let mut imported_funcs = 0u32;
    let mut func_names: BTreeMap<u32, String> = BTreeMap::new();
    let mut raw_bodies = Vec::new();
    let mut code_bytes = 0usize;
    let mut data_bytes = 0usize;
    let mut custom_bytes = 0usize;

    while pos < bytes.len() {
        let sec_start = pos;
        let id = bytes[pos];
        pos += 1;
        let (sec_len_u32, next) = read_leb_u32(bytes, pos)?;
        pos = next;
        let sec_len = sec_len_u32 as usize;
        let remaining = bytes.len().saturating_sub(pos);
        if sec_len > remaining {
            return Err(WasmSizeError::SectionOutOfBounds {
                id,
                size: sec_len,
                remaining,
            });
        }
        let payload_start = pos;
        let payload = &bytes[payload_start..payload_start + sec_len];
        pos += sec_len;

        let name = match id {
            0 => {
                custom_bytes += sec_len;
                let (cname, after_name) = read_name(payload, 0)?;
                if cname == "name" {
                    parse_name_section_funcs(&payload[after_name..], &mut func_names);
                }
                format!("custom:{cname}")
            }
            1 => "type".to_string(),
            2 => {
                imported_funcs = count_imported_funcs(payload)?;
                "import".to_string()
            }
            3 => "function".to_string(),
            4 => "table".to_string(),
            5 => "memory".to_string(),
            6 => "global".to_string(),
            7 => {
                parse_export_func_names(payload, &mut func_names)?;
                "export".to_string()
            }
            8 => "start".to_string(),
            9 => "element".to_string(),
            10 => {
                code_bytes += sec_len;
                raw_bodies = parse_code_bodies(payload)?;
                "code".to_string()
            }
            11 => {
                data_bytes += sec_len;
                "data".to_string()
            }
            12 => "datacount".to_string(),
            13 => "tag".to_string(),
            other => format!("section_{other}"),
        };

        sections.push(WasmSection {
            id,
            name,
            payload_offset: payload_start,
            payload_bytes: sec_len,
            total_bytes: pos - sec_start,
        });
    }

    let defined_funcs = raw_bodies.len() as u32;
    let mut functions = Vec::with_capacity(raw_bodies.len());
    for (i, (code_offset, total_bytes, body_bytes)) in raw_bodies.into_iter().enumerate() {
        let func_index = imported_funcs.saturating_add(i as u32);
        functions.push(WasmFunctionSize {
            func_index,
            name: func_names.get(&func_index).cloned(),
            code_offset,
            total_bytes,
            body_bytes,
        });
    }
    functions.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| a.func_index.cmp(&b.func_index))
    });

    let gzip_bytes = gzip_len(bytes)?;

    Ok(WasmSizeReport {
        raw_bytes: bytes.len(),
        gzip_bytes,
        imported_funcs,
        defined_funcs,
        code_bytes,
        data_bytes,
        custom_bytes,
        sections,
        functions,
    })
}

fn read_leb_u32(bytes: &[u8], mut pos: usize) -> Result<(u32, usize), WasmSizeError> {
    let mut result = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let Some(&byte) = bytes.get(pos) else {
            return Err(WasmSizeError::UnexpectedEof);
        };
        pos += 1;
        let low = (byte & 0x7F) as u32;
        if shift == 28 && low > 0x0F {
            return Err(WasmSizeError::InvalidLeb128);
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Ok((result, pos));
        }
        shift += 7;
    }
    Err(WasmSizeError::InvalidLeb128)
}

fn read_name(bytes: &[u8], pos: usize) -> Result<(String, usize), WasmSizeError> {
    let (len, start) = read_leb_u32(bytes, pos)?;
    let end = start
        .checked_add(len as usize)
        .ok_or(WasmSizeError::UnexpectedEof)?;
    let slice = bytes.get(start..end).ok_or(WasmSizeError::UnexpectedEof)?;
    let s = std::str::from_utf8(slice).map_err(|_| WasmSizeError::InvalidUtf8)?;
    Ok((s.to_string(), end))
}

fn count_imported_funcs(payload: &[u8]) -> Result<u32, WasmSizeError> {
    let (count, mut pos) = read_leb_u32(payload, 0)?;
    let mut funcs = 0u32;
    for _ in 0..count {
        let (_, p1) = read_name(payload, pos)?;
        let (_, p2) = read_name(payload, p1)?;
        let Some(&kind) = payload.get(p2) else {
            return Err(WasmSizeError::UnexpectedEof);
        };
        pos = p2 + 1;
        match kind {
            // func: type index
            0 => {
                let (_, p3) = read_leb_u32(payload, pos)?;
                pos = p3;
                funcs = funcs.saturating_add(1);
            }
            // table: reftype(1) + limits
            1 => {
                pos = pos.checked_add(1).ok_or(WasmSizeError::UnexpectedEof)?;
                pos = skip_limits(payload, pos)?;
            }
            // memory: limits
            2 => {
                pos = skip_limits(payload, pos)?;
            }
            // global: valtype(1) + mut(1)
            3 => {
                pos = pos.checked_add(2).ok_or(WasmSizeError::UnexpectedEof)?;
                if pos > payload.len() {
                    return Err(WasmSizeError::UnexpectedEof);
                }
            }
            // tag: attribute(1) + typeidx
            4 => {
                pos = pos.checked_add(1).ok_or(WasmSizeError::UnexpectedEof)?;
                let (_, p3) = read_leb_u32(payload, pos)?;
                pos = p3;
            }
            _ => return Err(WasmSizeError::InvalidLeb128),
        }
    }
    Ok(funcs)
}

fn skip_limits(bytes: &[u8], mut pos: usize) -> Result<usize, WasmSizeError> {
    let Some(&flags) = bytes.get(pos) else {
        return Err(WasmSizeError::UnexpectedEof);
    };
    pos += 1;
    let (_, p1) = read_leb_u32(bytes, pos)?;
    pos = p1;
    if (flags & 0x01) != 0 {
        let (_, p2) = read_leb_u32(bytes, pos)?;
        pos = p2;
    }
    Ok(pos)
}

fn parse_export_func_names(
    payload: &[u8],
    names: &mut BTreeMap<u32, String>,
) -> Result<(), WasmSizeError> {
    let (count, mut pos) = read_leb_u32(payload, 0)?;
    for _ in 0..count {
        let (ename, p1) = read_name(payload, pos)?;
        let Some(&kind) = payload.get(p1) else {
            return Err(WasmSizeError::UnexpectedEof);
        };
        let (idx, p2) = read_leb_u32(payload, p1 + 1)?;
        pos = p2;
        if kind == 0 {
            names.entry(idx).or_insert(ename);
        }
    }
    Ok(())
}

fn parse_name_section_funcs(payload: &[u8], names: &mut BTreeMap<u32, String>) {
    let mut pos = 0usize;
    while pos < payload.len() {
        let sub_id = payload[pos];
        pos += 1;
        let Ok((sub_len, sub_start)) = read_leb_u32(payload, pos) else {
            return;
        };
        let Some(sub_end) = sub_start.checked_add(sub_len as usize) else {
            return;
        };
        let Some(sub) = payload.get(sub_start..sub_end) else {
            return;
        };
        pos = sub_end;
        // Subsection 1 = function names.
        if sub_id == 1 {
            let Ok((count, mut sp)) = read_leb_u32(sub, 0) else {
                return;
            };
            for _ in 0..count {
                let Ok((idx, p1)) = read_leb_u32(sub, sp) else {
                    return;
                };
                let Ok((fname, p2)) = read_name(sub, p1) else {
                    return;
                };
                sp = p2;
                names.insert(idx, fname);
            }
        }
    }
}

fn parse_code_bodies(payload: &[u8]) -> Result<Vec<(usize, usize, usize)>, WasmSizeError> {
    let (count, mut pos) = read_leb_u32(payload, 0)?;
    let mut bodies = Vec::with_capacity((count as usize).min(payload.len()));
    for _ in 0..count {
        let start = pos;
        let (body_len_u32, body_start) = read_leb_u32(payload, pos)?;
        let body_len = body_len_u32 as usize;
        let end = body_start
            .checked_add(body_len)
            .ok_or(WasmSizeError::UnexpectedEof)?;
        if end > payload.len() {
            return Err(WasmSizeError::UnexpectedEof);
        }
        bodies.push((start, end - start, body_len));
        pos = end;
    }
    Ok(bodies)
}
