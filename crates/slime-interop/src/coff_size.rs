//! On-disk section and container accounting for COFF objects (`.obj`) and
//! COFF static archives (`.lib`).

use std::collections::BTreeMap;

use crate::{SectionEntry, SizeKind, SizeReport, SymbolSize};

const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;
const COFF_HEADER_SIZE: usize = 20;
const SECTION_HEADER_SIZE: usize = 40;
const SYMBOL_SIZE: usize = 18;
const RELOC_SIZE: usize = 10;
const IMAGE_SCN_CNT_CODE: u32 = 0x0000_0020;
const IMAGE_SCN_CNT_UNINITIALIZED_DATA: u32 = 0x0000_0080;
const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const AR_MAGIC: &[u8; 8] = b"!<arch>\n";
const AR_MEMBER_HEADER_SIZE: usize = 60;

/// Returns `true` when `bytes` begins with a supported COFF machine header
/// (`i386`, `x86_64`, or `arm64`) and fits its section table.
pub fn is_coff_object(bytes: &[u8]) -> bool {
    if bytes.len() < COFF_HEADER_SIZE {
        return false;
    }
    let machine = u16le(bytes, 0);
    if !matches!(
        machine,
        IMAGE_FILE_MACHINE_I386 | IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_ARM64
    ) {
        return false;
    }
    let num_sections = usize::from(u16le(bytes, 2));
    let opt_size = usize::from(u16le(bytes, 16));
    let table_end = COFF_HEADER_SIZE
        .checked_add(opt_size)
        .and_then(|o| num_sections.checked_mul(SECTION_HEADER_SIZE).and_then(|t| o.checked_add(t)));
    matches!(table_end, Some(end) if end <= bytes.len())
}

/// Returns `true` when `bytes` begins with the Unix/COFF `!<arch>\n` archive magic.
pub fn is_coff_archive(bytes: &[u8]) -> bool {
    bytes.starts_with(AR_MAGIC)
}

const PE_SIG: &[u8; 4] = b"PE\0\0";

/// Returns `true` when `bytes` begins with a Windows PE/PE32+ image (`MZ` + `PE\0\0` + COFF header).
pub fn is_pe_executable(bytes: &[u8]) -> bool {
    pe_coff_offset(bytes).is_some()
}

fn pe_coff_offset(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32le(bytes, 0x3c) as usize;
    let sig_end = pe_off.checked_add(4)?;
    if bytes.get(pe_off..sig_end)? != PE_SIG {
        return None;
    }
    let coff_off = sig_end;
    let hdr = bytes.get(coff_off..coff_off.checked_add(COFF_HEADER_SIZE)?)?;
    let machine = u16le(hdr, 0);
    if !matches!(
        machine,
        IMAGE_FILE_MACHINE_I386 | IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_ARM64
    ) {
        return None;
    }
    let num_sections = usize::from(u16le(hdr, 2));
    let opt_size = usize::from(u16le(hdr, 16));
    let table_end = coff_off
        .checked_add(COFF_HEADER_SIZE)?
        .checked_add(opt_size)?
        .checked_add(num_sections.checked_mul(SECTION_HEADER_SIZE)?)?;
    (table_end <= bytes.len()).then_some(coff_off)
}

/// Parses a PE/PE32+ executable (`.exe`/`.dll`) into section and header entries.
pub fn parse_pe_size(
    artifact: impl Into<String>,
    bytes: &[u8],
) -> Result<SizeReport, &'static str> {
    let coff_off = pe_coff_offset(bytes).ok_or("expected a valid PE/PE32+ executable")?;
    let (sections, code_bytes) = parse_coff_ranges_at(bytes, coff_off)?;
    Ok(SizeReport {
        artifact: artifact.into(),
        kind: SizeKind::Coff,
        raw_bytes: bytes.len() as u64,
        gzip_bytes: None,
        code_bytes,
        sections,
        functions: Vec::new(),
    })
}

/// Parses a COFF object file (`.obj`) into exact non-overlapping section and
/// container-overhead entries. Verified all-zero alignment gaps are attributed
/// to `__coff_align_pad`; non-zero unexplained gaps remain unassigned.
pub fn parse_coff_size(
    artifact: impl Into<String>,
    bytes: &[u8],
) -> Result<SizeReport, &'static str> {
    let (sections, code_bytes) = parse_coff_ranges(bytes)?;
    let functions = parse_coff_function_symbols(bytes)?
        .into_iter()
        .map(|sym| SymbolSize { section: sym.section, name: sym.name, bytes: sym.bytes })
        .collect();
    Ok(SizeReport {
        artifact: artifact.into(),
        kind: SizeKind::Coff,
        raw_bytes: bytes.len() as u64,
        gzip_bytes: None,
        code_bytes,
        sections,
        functions,
    })
}

/// A resolved COFF function symbol: section name, section-relative address, and byte extent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoffFunctionSymbol {
    /// Symbol name.
    pub name: String,
    /// Section name (for example `.text`).
    pub section: String,
    /// Section-relative address.
    pub address: u64,
    /// Extent to the next function symbol or section end.
    pub bytes: u64,
}

/// Parses sized function symbols from a COFF object file.
pub fn parse_coff_function_symbols(bytes: &[u8]) -> Result<Vec<CoffFunctionSymbol>, &'static str> {
    parse_coff_function_symbols_at(bytes, 0)
}

fn parse_coff_function_symbols_at(
    bytes: &[u8],
    base: usize,
) -> Result<Vec<CoffFunctionSymbol>, &'static str> {
    if bytes.len() < base + COFF_HEADER_SIZE {
        return Err("truncated COFF header");
    }
    let hdr = &bytes[base..base + COFF_HEADER_SIZE];
    let num_sections = usize::from(u16le(hdr, 2));
    let symtab_off = u32le(hdr, 8) as usize;
    let num_symbols = u32le(hdr, 12) as usize;
    let opt_size = usize::from(u16le(hdr, 16));
    let sec_table_start = base + COFF_HEADER_SIZE + opt_size;
    let header_end = sec_table_start
        .checked_add(num_sections.checked_mul(SECTION_HEADER_SIZE).ok_or("COFF section overflow")?)
        .ok_or("COFF section overflow")?;
    if header_end > bytes.len() {
        return Err("COFF section table exceeds file");
    }
    let sym_bytes = num_symbols.checked_mul(SYMBOL_SIZE).ok_or("COFF symbol table overflow")?;
    let sym_end = if symtab_off == 0 {
        if num_symbols != 0 {
            return Err("COFF symbol count without symbol table offset");
        }
        0
    } else {
        symtab_off
            .checked_add(sym_bytes)
            .filter(|&end| end <= bytes.len())
            .ok_or("COFF symbol table exceeds file")?
    };
    let strtab = if symtab_off != 0 && sym_bytes > 0 && sym_end + 4 <= bytes.len() {
        let str_size = u32le(bytes, sym_end) as usize;
        if str_size < 4 {
            return Err("invalid COFF string table length");
        }
        let str_end = sym_end
            .checked_add(str_size)
            .filter(|&end| end <= bytes.len())
            .ok_or("COFF string table exceeds file")?;
        Some(&bytes[sym_end..str_end])
    } else if symtab_off != 0 && sym_bytes > 0 && sym_end < bytes.len() {
        return Err("truncated COFF string table");
    } else {
        None
    };
    let mut section_names = Vec::with_capacity(num_sections);
    let mut section_sizes = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let off = sec_table_start + i * SECTION_HEADER_SIZE;
        let sec = &bytes[off..off + SECTION_HEADER_SIZE];
        section_names.push(resolve_section_name(&sec[0..8], strtab)?);
        let raw_size = u32le(sec, 16);
        let uninit = (u32le(sec, 36) & IMAGE_SCN_CNT_UNINITIALIZED_DATA) != 0;
        section_sizes.push(if uninit { 0 } else { raw_size });
    }
    let mut per_section: Vec<Vec<(u64, String)>> = vec![Vec::new(); num_sections];
    if symtab_off != 0 {
        let mut idx = 0usize;
        while idx < num_symbols {
            let off = symtab_off + idx * SYMBOL_SIZE;
            let sym = &bytes[off..off + SYMBOL_SIZE];
            let value = u32le(sym, 8) as u64;
            let sec_num = i16::from_le_bytes([sym[12], sym[13]]);
            let sym_type = u16le(sym, 14);
            let num_aux = usize::from(sym[17]);
            if sec_num > 0 && (sym_type & 0x20) != 0 {
                let section_index = usize::from(sec_num as u16 - 1);
                if section_index < num_sections {
                    let name = resolve_symbol_name(&sym[0..8], strtab)?;
                    if !name.is_empty() {
                        per_section[section_index].push((value, name));
                    }
                }
            }
            idx += 1 + num_aux;
        }
        if idx > num_symbols {
            return Err("COFF auxiliary symbol overruns table");
        }
    }
    let mut out = Vec::new();
    for (sec_idx, mut syms) in per_section.into_iter().enumerate() {
        syms.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        syms.dedup_by(|a, b| a.0 == b.0);
        let sec_len = u64::from(section_sizes[sec_idx]);
        for i in 0..syms.len() {
            let (addr, ref name) = syms[i];
            if addr >= sec_len {
                continue;
            }
            let end = syms.get(i + 1).map_or(sec_len, |next| next.0.min(sec_len));
            let len = end.saturating_sub(addr);
            if len > 0 {
                out.push(CoffFunctionSymbol {
                    name: name.clone(),
                    section: section_names[sec_idx].clone(),
                    address: addr,
                    bytes: len,
                });
            }
        }
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

fn resolve_symbol_name(raw: &[u8], strtab: Option<&[u8]>) -> Result<String, &'static str> {
    if raw.len() < 8 {
        return Err("truncated COFF symbol name");
    }
    if u32le(raw, 0) == 0 {
        let off = u32le(raw, 4) as usize;
        let table = strtab.ok_or("COFF symbol name requires string table")?;
        if off < 4 || off >= table.len() {
            return Err("COFF symbol name offset out of range");
        }
        let end = table[off..]
            .iter()
            .position(|&b| b == 0)
            .map(|n| off + n)
            .ok_or("unterminated COFF symbol name")?;
        std::str::from_utf8(&table[off..end])
            .map(|s| s.to_owned())
            .map_err(|_| "invalid UTF-8 COFF symbol name")
    } else {
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        std::str::from_utf8(&raw[..end])
            .map(|s| s.to_owned())
            .map_err(|_| "invalid UTF-8 COFF symbol name")
    }
}

/// Parses a COFF static archive (`.lib`) composed of COFF `.obj` members.
/// Archive headers, linker member indices (`/`), longname tables (`//`), and
/// alignment pad bytes are attributed to container sections.
pub fn parse_coff_archive_size(
    artifact: impl Into<String>,
    bytes: &[u8],
) -> Result<SizeReport, &'static str> {
    if !is_coff_archive(bytes) {
        return Err("expected COFF archive magic !<arch>\\n");
    }
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    let mut code_bytes = 0u64;
    let mut add = |name: String, len: u64| {
        if len > 0 {
            *totals.entry(name).or_default() += len;
        }
    };
    add("__ar_header".to_owned(), AR_MAGIC.len() as u64);

    let mut pos = AR_MAGIC.len();
    let mut saw_coff_member = false;
    while pos < bytes.len() {
        let hdr = bytes
            .get(pos..pos.checked_add(AR_MEMBER_HEADER_SIZE).ok_or("archive offset overflow")?)
            .ok_or("truncated archive member header")?;
        if &hdr[58..60] != b"`\n" {
            return Err("invalid archive member terminator");
        }
        let name = std::str::from_utf8(&hdr[0..16])
            .map_err(|_| "invalid archive member name")?
            .trim_end();
        let size_str = std::str::from_utf8(&hdr[48..58])
            .map_err(|_| "invalid archive member size")?
            .trim();
        let size: usize = size_str
            .parse()
            .map_err(|_| "non-numeric archive member size")?;
        add("__ar_header".to_owned(), AR_MEMBER_HEADER_SIZE as u64);
        let data_start = pos + AR_MEMBER_HEADER_SIZE;
        let data_end = data_start
            .checked_add(size)
            .filter(|&end| end <= bytes.len())
            .ok_or("archive member exceeds file")?;
        let payload = &bytes[data_start..data_end];
        if name == "/" {
            add("__ar_symtab".to_owned(), size as u64);
        } else if name == "//" {
            add("__ar_strtab".to_owned(), size as u64);
        } else if is_coff_object(payload) {
            saw_coff_member = true;
            let (member_sections, member_code) = parse_coff_ranges(payload)?;
            code_bytes = code_bytes
                .checked_add(member_code)
                .ok_or("COFF code size overflow")?;
            for entry in member_sections {
                add(entry.name, entry.bytes);
            }
        } else {
            return Err("unsupported non-COFF member in archive");
        }
        pos = data_end;
        if pos % 2 == 1 {
            if pos >= bytes.len() {
                return Err("truncated archive alignment byte");
            }
            if bytes[pos] == b'\n' || bytes[pos] == 0 {
                add("__ar_pad".to_owned(), 1);
            }
            pos += 1;
        }
    }
    if !saw_coff_member {
        return Err("COFF archive contains no object members");
    }
    let sections = totals
        .into_iter()
        .map(|(name, bytes)| SectionEntry { name, bytes })
        .collect();
    Ok(SizeReport {
        artifact: artifact.into(),
        kind: SizeKind::Coff,
        raw_bytes: bytes.len() as u64,
        gzip_bytes: None,
        code_bytes,
        sections,
        functions: Vec::new(),
    })
}

fn parse_coff_ranges(bytes: &[u8]) -> Result<(Vec<SectionEntry>, u64), &'static str> {
    if !is_coff_object(bytes) {
        return Err("expected a valid COFF object (i386, x86_64, or arm64)");
    }
    parse_coff_ranges_at(bytes, 0)
}

fn parse_coff_ranges_at(
    bytes: &[u8],
    base: usize,
) -> Result<(Vec<SectionEntry>, u64), &'static str> {
    let hdr_bytes = &bytes[base..base + COFF_HEADER_SIZE];
    let num_sections = usize::from(u16le(hdr_bytes, 2));
    let symtab_off = u32le(hdr_bytes, 8) as usize;
    let num_symbols = u32le(hdr_bytes, 12) as usize;
    let opt_size = usize::from(u16le(hdr_bytes, 16));
    let sec_table_start = base + COFF_HEADER_SIZE + opt_size;
    let header_end = sec_table_start + num_sections * SECTION_HEADER_SIZE;

    let mut ranges: Vec<(usize, usize, String)> = Vec::new();
    ranges.push((0, header_end, "__coff_header".to_owned()));

    // Locate optional string table right after symbol table.
    let strtab = if symtab_off != 0 {
        let sym_bytes = num_symbols
            .checked_mul(SYMBOL_SIZE)
            .ok_or("COFF symbol table overflow")?;
        let sym_end = symtab_off
            .checked_add(sym_bytes)
            .filter(|&end| end <= bytes.len())
            .ok_or("COFF symbol table exceeds file")?;
        if sym_bytes > 0 {
            ranges.push((symtab_off, sym_end, "__coff_symtab".to_owned()));
        }
        if sym_end + 4 <= bytes.len() {
            let str_size = u32le(bytes, sym_end) as usize;
            if str_size >= 4 {
                let str_end = sym_end
                    .checked_add(str_size)
                    .filter(|&end| end <= bytes.len())
                    .ok_or("COFF string table exceeds file")?;
                ranges.push((sym_end, str_end, "__coff_strtab".to_owned()));
                Some(&bytes[sym_end..str_end])
            } else {
                return Err("invalid COFF string table length");
            }
        } else {
            None
        }
    } else if num_symbols != 0 {
        return Err("COFF symbol count without symbol table offset");
    } else {
        None
    };

    let mut code_bytes = 0u64;
    for i in 0..num_sections {
        let off = sec_table_start + i * SECTION_HEADER_SIZE;
        let hdr = &bytes[off..off + SECTION_HEADER_SIZE];
        let raw_size = u32le(hdr, 16) as usize;
        let raw_ptr = u32le(hdr, 20) as usize;
        let reloc_ptr = u32le(hdr, 24) as usize;
        let num_relocs = usize::from(u16le(hdr, 32));
        let characteristics = u32le(hdr, 36);
        let name = resolve_section_name(&hdr[0..8], strtab)?;

        let is_uninit = (characteristics & IMAGE_SCN_CNT_UNINITIALIZED_DATA) != 0;
        if raw_size > 0 && raw_ptr != 0 && !is_uninit {
            let end = raw_ptr
                .checked_add(raw_size)
                .filter(|&end| end <= bytes.len())
                .ok_or("COFF section data exceeds file")?;
            if raw_ptr < header_end {
                return Err("COFF section overlaps header");
            }
            if (characteristics & (IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE)) != 0
                || name == ".text"
                || name.starts_with(".text$")
            {
                code_bytes = code_bytes
                    .checked_add(raw_size as u64)
                    .ok_or("COFF code size overflow")?;
            }
            ranges.push((raw_ptr, end, name));
        }

        if num_relocs > 0 {
            let rel_bytes = num_relocs
                .checked_mul(RELOC_SIZE)
                .ok_or("COFF relocation table overflow")?;
            let rel_end = reloc_ptr
                .checked_add(rel_bytes)
                .filter(|&end| end <= bytes.len())
                .ok_or("COFF relocation table exceeds file")?;
            if reloc_ptr < header_end {
                return Err("COFF relocation table overlaps header");
            }
            ranges.push((reloc_ptr, rel_end, "__coff_relocs".to_owned()));
        }
    }

    ranges.sort_unstable_by_key(|(start, end, _)| (*start, *end));
    if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
        return Err("overlapping COFF file ranges");
    }

    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    let mut prev_end = 0usize;
    for (start, end, name) in ranges {
        if start > prev_end && bytes[prev_end..start].iter().all(|&b| b == 0) {
            *totals.entry("__coff_align_pad".to_owned()).or_default() += (start - prev_end) as u64;
        }
        *totals.entry(name).or_default() += (end - start) as u64;
        prev_end = end;
    }
    if prev_end < bytes.len() && bytes[prev_end..].iter().all(|&b| b == 0) {
        *totals.entry("__coff_align_pad".to_owned()).or_default() += (bytes.len() - prev_end) as u64;
    }

    let sections = totals
        .into_iter()
        .filter(|(_, len)| *len > 0)
        .map(|(name, bytes)| SectionEntry { name, bytes })
        .collect();
    Ok((sections, code_bytes))
}

fn resolve_section_name(raw: &[u8], strtab: Option<&[u8]>) -> Result<String, &'static str> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let s = std::str::from_utf8(&raw[..end]).map_err(|_| "invalid COFF section name")?;
    if let Some(rest) = s.strip_prefix('/') {
        let off: usize = rest.parse().map_err(|_| "invalid COFF long section offset")?;
        let tab = strtab.ok_or("COFF long section name missing string table")?;
        let tail = tab.get(off..).ok_or("COFF long section offset out of bounds")?;
        let nul = tail.iter().position(|&b| b == 0).ok_or("unterminated COFF section name")?;
        Ok(String::from_utf8_lossy(&tail[..nul]).into_owned())
    } else {
        Ok(s.to_owned())
    }
}

fn u16le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}
