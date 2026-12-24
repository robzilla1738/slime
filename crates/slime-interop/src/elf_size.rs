//! Pure-Rust ELF32 / ELF64 section header size analyzer (zero external subprocesses).

use crate::size_report::SymbolSize;
use std::{cmp::Reverse, collections::BTreeMap, fmt};

/// Parsed ELF section entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfSection {
    /// Section name resolved from `.shstrtab`.
    pub name: String,
    /// Numeric `sh_type` (`1` = `PROGBITS`, `8` = `NOBITS`, etc.).
    pub sh_type: u32,
    /// `sh_flags` bitmask (`SHF_ALLOC = 0x2`, `SHF_EXECINSTR = 0x4`, `SHF_WRITE = 0x1`).
    pub flags: u64,
    /// Virtual memory size (`sh_size`).
    pub size: u64,
    /// Bytes occupied on disk (`0` for `SHT_NOBITS` such as `.bss`).
    pub file_bytes: u64,
}

impl ElfSection {
    /// Returns true if the section is loaded into memory (`SHF_ALLOC`).
    pub fn is_alloc(&self) -> bool {
        (self.flags & 0x2) != 0
    }

    /// Returns true if the section holds executable instructions (`SHF_EXECINSTR`).
    pub fn is_exec(&self) -> bool {
        (self.flags & 0x4) != 0
    }

    /// Returns true if the section is `SHT_NOBITS` (zero-initialized runtime space).
    pub fn is_nobits(&self) -> bool {
        self.sh_type == 8
    }
}

/// Complete size report parsed from an ELF32 or ELF64 binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfSizeReport {
    /// Total file size on disk in bytes.
    pub file_bytes: usize,
    /// ELF class (`32` or `64`).
    pub class_bits: u8,
    /// Sum of executable `SHF_ALLOC | SHF_EXECINSTR` sections (`.text`, `.plt`, etc.).
    pub text_bytes: u64,
    /// Sum of allocated read-only non-exec non-nobits sections (`.rodata`, `.eh_frame`, etc.).
    pub rodata_bytes: u64,
    /// Sum of allocated writable non-nobits sections (`.data`, `.got`, etc.).
    pub data_bytes: u64,
    /// Sum of allocated `SHT_NOBITS` sections (`.bss`, etc.).
    pub bss_bytes: u64,
    /// Sum of debug sections (`.debug_*`).
    pub debug_bytes: u64,
    /// All non-null sections sorted descending by size.
    pub sections: Vec<ElfSection>,
    /// Defined, sized functions with each executable file byte attributed once.
    pub functions: Vec<SymbolSize>,
}

/// Errors produced by [`parse_elf_size`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElfSizeError {
    /// Missing `\x7fELF` magic bytes or truncated header.
    InvalidHeader,
    /// Unsupported ELF class (not ELF32 or ELF64) or endianness encoding.
    UnsupportedFormat,
    /// Section header table or string table lies out of bounds.
    OutOfBounds,
    /// Inconsistent symbol metadata or a function outside its executable section.
    InvalidSymbolTable,
}

impl fmt::Display for ElfSizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElfSizeError::InvalidHeader => write!(f, "invalid ELF magic header"),
            ElfSizeError::UnsupportedFormat => write!(f, "unsupported ELF class or endianness"),
            ElfSizeError::OutOfBounds => write!(f, "invalid ELF section range"),
            ElfSizeError::InvalidSymbolTable => write!(f, "invalid ELF symbol table"),
        }
    }
}

impl std::error::Error for ElfSizeError {}

/// Parses section size totals from an ELF32 or ELF64 binary buffer.
pub fn parse_elf_size(bytes: &[u8]) -> Result<ElfSizeReport, ElfSizeError> {
    if bytes.len() < 52 || &bytes[0..4] != b"\x7fELF" {
        return Err(ElfSizeError::InvalidHeader);
    }
    let class = bytes[4];
    let endian = bytes[5];
    let little = match endian {
        1 => true,
        2 => false,
        _ => return Err(ElfSizeError::UnsupportedFormat),
    };

    let (class_bits, e_shoff, e_shentsize, e_shnum, e_shstrndx) = match class {
        1 => {
            if bytes.len() < 52 {
                return Err(ElfSizeError::InvalidHeader);
            }
            (
                32u8,
                read_u32(bytes, 32, little)? as u64,
                read_u16(bytes, 46, little)? as usize,
                read_u16(bytes, 48, little)? as usize,
                read_u16(bytes, 50, little)? as usize,
            )
        }
        2 => {
            if bytes.len() < 64 {
                return Err(ElfSizeError::InvalidHeader);
            }
            (
                64u8,
                read_u64(bytes, 40, little)?,
                read_u16(bytes, 58, little)? as usize,
                read_u16(bytes, 60, little)? as usize,
                read_u16(bytes, 62, little)? as usize,
            )
        }
        _ => return Err(ElfSizeError::UnsupportedFormat),
    };

    if e_shoff == 0 {
        if e_shnum != 0 || e_shstrndx != 0 {
            return Err(ElfSizeError::OutOfBounds);
        }
        return Ok(ElfSizeReport {
            file_bytes: bytes.len(),
            class_bits,
            text_bytes: 0,
            rodata_bytes: 0,
            data_bytes: 0,
            bss_bytes: 0,
            debug_bytes: 0,
            sections: Vec::new(),
            functions: Vec::new(),
        });
    }
    if e_shentsize < if class_bits == 64 { 64 } else { 40 } {
        return Err(ElfSizeError::OutOfBounds);
    }
    let format = Format {
        little,
        wide: class_bits == 64,
    };
    let start = usize::try_from(e_shoff).map_err(|_| ElfSizeError::OutOfBounds)?;
    let table = bytes.get(start..).ok_or(ElfSizeError::OutOfBounds)?;
    // Large section counts and string table indices live in section zero.
    let null = format.header(table.get(..e_shentsize).ok_or(ElfSizeError::OutOfBounds)?)?;
    if null.kind != 0 {
        return Err(ElfSizeError::InvalidHeader);
    }
    let count = if e_shnum == 0 {
        usize::try_from(null.size).map_err(|_| ElfSizeError::OutOfBounds)?
    } else {
        e_shnum
    };
    let names = if e_shstrndx == 0xffff {
        null.link
    } else {
        e_shstrndx
    };
    if count == 0 || count > table.len() / e_shentsize || names >= count {
        return Err(ElfSizeError::OutOfBounds);
    }
    let headers = table
        .chunks_exact(e_shentsize)
        .take(count)
        .map(|entry| format.header(entry))
        .collect::<Result<Vec<_>, _>>()?;
    let shstrtab = if names == 0 {
        &[][..]
    } else {
        headers[names].strings(bytes)?
    };
    let mut ranges = Vec::new();
    let mut section_names = Vec::with_capacity(count);
    for h in &headers {
        if h.kind != 0 && h.kind != 8 && h.size != 0 {
            let data = h.data(bytes)?;
            ranges.push((h.offset, h.offset + data.len() as u64));
        }
        section_names.push(String::from_utf8_lossy(read_cstr(shstrtab, h.name)?).into_owned());
    }
    ranges.sort_unstable();
    if ranges.windows(2).any(|w| w[0].1 > w[1].0) {
        return Err(ElfSizeError::OutOfBounds);
    }
    let functions = format.functions(bytes, &headers, &section_names)?;
    let mut sections = Vec::with_capacity(count);
    let mut text_bytes = 0u64;
    let mut rodata_bytes = 0u64;
    let mut data_bytes = 0u64;
    let mut bss_bytes = 0u64;
    let mut debug_bytes = 0u64;

    for (h, name) in headers.iter().zip(section_names).skip(1) {
        let (sh_type, flags, size) = (h.kind, h.flags, h.size);
        if sh_type == 0 {
            continue;
        }
        let file_bytes = if sh_type == 8 { 0 } else { size };

        if name.starts_with(".debug_") {
            debug_bytes = debug_bytes.saturating_add(size);
        } else if (flags & 0x2) != 0 {
            if sh_type == 8 {
                bss_bytes = bss_bytes.saturating_add(size);
            } else if (flags & 0x4) != 0 {
                text_bytes = text_bytes.saturating_add(size);
            } else if (flags & 0x1) != 0 {
                data_bytes = data_bytes.saturating_add(size);
            } else {
                rodata_bytes = rodata_bytes.saturating_add(size);
            }
        }

        sections.push(ElfSection {
            name,
            sh_type,
            flags,
            size,
            file_bytes,
        });
    }

    sections.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));

    Ok(ElfSizeReport {
        file_bytes: bytes.len(),
        class_bits,
        text_bytes,
        rodata_bytes,
        data_bytes,
        bss_bytes,
        debug_bytes,
        sections,
        functions,
    })
}

fn read_u16(bytes: &[u8], off: usize, little: bool) -> Result<u16, ElfSizeError> {
    let s = bytes.get(off..off + 2).ok_or(ElfSizeError::OutOfBounds)?;
    let arr = [s[0], s[1]];
    Ok(if little {
        u16::from_le_bytes(arr)
    } else {
        u16::from_be_bytes(arr)
    })
}

fn read_u32(bytes: &[u8], off: usize, little: bool) -> Result<u32, ElfSizeError> {
    let s = bytes.get(off..off + 4).ok_or(ElfSizeError::OutOfBounds)?;
    let arr = [s[0], s[1], s[2], s[3]];
    Ok(if little {
        u32::from_le_bytes(arr)
    } else {
        u32::from_be_bytes(arr)
    })
}

fn read_u64(bytes: &[u8], off: usize, little: bool) -> Result<u64, ElfSizeError> {
    let s = bytes.get(off..off + 8).ok_or(ElfSizeError::OutOfBounds)?;
    let arr = [s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]];
    Ok(if little {
        u64::from_le_bytes(arr)
    } else {
        u64::from_be_bytes(arr)
    })
}

fn read_cstr(strtab: &[u8], off: usize) -> Result<&[u8], ElfSizeError> {
    if off == 0 {
        return Ok(&[]);
    }
    let tail = strtab.get(off..).ok_or(ElfSizeError::OutOfBounds)?;
    let end = tail
        .iter()
        .position(|&b| b == 0)
        .ok_or(ElfSizeError::OutOfBounds)?;
    Ok(&tail[..end])
}

struct Header {
    name: usize,
    kind: u32,
    flags: u64,
    address: u64,
    offset: u64,
    size: u64,
    link: usize,
    entry_size: u64,
}

impl Header {
    fn data<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], ElfSizeError> {
        let start = usize::try_from(self.offset).map_err(|_| ElfSizeError::OutOfBounds)?;
        let len = usize::try_from(self.size).map_err(|_| ElfSizeError::OutOfBounds)?;
        bytes
            .get(start..)
            .and_then(|tail| tail.get(..len))
            .ok_or(ElfSizeError::OutOfBounds)
    }

    fn strings<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], ElfSizeError> {
        if self.kind != 3 {
            return Err(ElfSizeError::OutOfBounds);
        }
        self.data(bytes)
    }
}

struct Format {
    little: bool,
    wide: bool,
}

impl Format {
    fn word(&self, bytes: &[u8], offset32: usize, offset64: usize) -> Result<u64, ElfSizeError> {
        if self.wide {
            read_u64(bytes, offset64, self.little)
        } else {
            read_u32(bytes, offset32, self.little).map(u64::from)
        }
    }

    fn header(&self, entry: &[u8]) -> Result<Header, ElfSizeError> {
        Ok(Header {
            name: read_u32(entry, 0, self.little)? as usize,
            kind: read_u32(entry, 4, self.little)?,
            flags: self.word(entry, 8, 8)?,
            address: self.word(entry, 12, 16)?,
            offset: self.word(entry, 16, 24)?,
            size: self.word(entry, 20, 32)?,
            link: read_u32(entry, if self.wide { 40 } else { 24 }, self.little)? as usize,
            entry_size: self.word(entry, 36, 56)?,
        })
    }

    fn functions(
        &self,
        bytes: &[u8],
        headers: &[Header],
        names: &[String],
    ) -> Result<Vec<SymbolSize>, ElfSizeError> {
        use ElfSizeError::InvalidSymbolTable;
        let relocatable = read_u16(bytes, 16, self.little)? == 1;
        let arm = read_u16(bytes, 18, self.little)? == 40;
        let stride = if self.wide { 24 } else { 16 };
        let mut ranges = Vec::new();
        // SHT_SYMTAB_SHNDX stores full section indices for large objects.
        let mut extended = BTreeMap::new();
        for h in headers.iter().filter(|h| h.kind == 18) {
            let symbols = headers.get(h.link).ok_or(InvalidSymbolTable)?;
            if !matches!(symbols.kind, 2 | 11)
                || h.entry_size != 4
                || h.size != symbols.size / stride * 4
                || extended.insert(h.link, h.data(bytes)?).is_some()
            {
                return Err(InvalidSymbolTable);
            }
        }
        // SHT_SYMTAB and SHT_DYNSYM may both describe the same definition.
        for (index, table) in headers
            .iter()
            .enumerate()
            .filter(|(_, h)| matches!(h.kind, 2 | 11))
        {
            if table.entry_size != stride || table.size % stride != 0 {
                return Err(InvalidSymbolTable);
            }
            let strings = headers
                .get(table.link)
                .ok_or(InvalidSymbolTable)?
                .strings(bytes)?;
            for (ordinal, entry) in table.data(bytes)?.chunks_exact(stride as usize).enumerate() {
                let info = entry[if self.wide { 4 } else { 12 }];
                if info & 15 != 2 {
                    // STT_FUNC
                    continue;
                }
                let section = match read_u16(entry, if self.wide { 6 } else { 14 }, self.little)? {
                    0xffff => {
                        let indices = extended.get(&index).ok_or(InvalidSymbolTable)?;
                        read_u32(indices, ordinal * 4, self.little)? as usize
                    }
                    0 | 0xff00..=0xfffe => continue,
                    id => id as usize,
                };
                let size = self.word(entry, 8, 16)?;
                if size == 0 {
                    continue;
                }
                let h = headers.get(section).ok_or(InvalidSymbolTable)?;
                if h.flags & 6 != 6 || matches!(h.kind, 0 | 8) {
                    continue;
                }
                let mut value = self.word(entry, 4, 8)?;
                if arm {
                    value &= !1; // The low bit identifies Thumb code.
                }
                let base = if relocatable { 0 } else { h.address };
                let offset = value.checked_sub(base).ok_or(InvalidSymbolTable)?;
                let end = offset
                    .checked_add(size)
                    .filter(|&end| end <= h.size)
                    .ok_or(InvalidSymbolTable)?;
                let name = read_cstr(strings, read_u32(entry, 0, self.little)? as usize)?;
                if !name.is_empty() {
                    let weak = info >> 4 == 2;
                    ranges.push((section, offset, Reverse(end), weak, name));
                }
            }
        }

        // Earlier starts own their bytes. At a shared start prefer the longest
        // range, then a strong definition, then the lexically first alias.
        ranges.sort_unstable();
        let mut functions = Vec::new();
        let mut previous = 0;
        let mut covered = 0;
        for (section, start, Reverse(end), _, name) in ranges {
            if section != previous {
                previous = section;
                covered = 0;
            }
            let first = start.max(covered);
            if first < end {
                functions.push(SymbolSize {
                    name: String::from_utf8_lossy(name).into_owned(),
                    section: names[section].clone(),
                    bytes: end - first,
                });
                covered = end;
            }
        }
        functions.sort_unstable_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.section.cmp(&b.section))
        });
        Ok(functions)
    }
}
