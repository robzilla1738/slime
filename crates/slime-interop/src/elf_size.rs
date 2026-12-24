//! Pure-Rust ELF32 / ELF64 section header size analyzer (zero external subprocesses).

use std::fmt;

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
}

impl fmt::Display for ElfSizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElfSizeError::InvalidHeader => write!(f, "invalid ELF magic header"),
            ElfSizeError::UnsupportedFormat => write!(f, "unsupported ELF class or endianness"),
            ElfSizeError::OutOfBounds => write!(f, "ELF section table exceeds file bounds"),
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

    let min_ent = if class_bits == 64 { 64 } else { 40 };
    if e_shnum == 0 || e_shoff == 0 {
        return Ok(ElfSizeReport {
            file_bytes: bytes.len(),
            class_bits,
            text_bytes: 0,
            rodata_bytes: 0,
            data_bytes: 0,
            bss_bytes: 0,
            debug_bytes: 0,
            sections: Vec::new(),
        });
    }
    if e_shentsize < min_ent {
        return Err(ElfSizeError::OutOfBounds);
    }

    let sh_start = usize::try_from(e_shoff).map_err(|_| ElfSizeError::OutOfBounds)?;
    let total_sh = e_shentsize
        .checked_mul(e_shnum)
        .ok_or(ElfSizeError::OutOfBounds)?;
    let sh_end = sh_start
        .checked_add(total_sh)
        .ok_or(ElfSizeError::OutOfBounds)?;
    if sh_end > bytes.len() {
        return Err(ElfSizeError::OutOfBounds);
    }

    let read_sh = |idx: usize| -> Result<(u32, u32, u64, u64, u64), ElfSizeError> {
        let base = sh_start
            .checked_add(idx.checked_mul(e_shentsize).ok_or(ElfSizeError::OutOfBounds)?)
            .ok_or(ElfSizeError::OutOfBounds)?;
        if class_bits == 64 {
            let name_off = read_u32(bytes, base, little)?;
            let sh_type = read_u32(bytes, base + 4, little)?;
            let flags = read_u64(bytes, base + 8, little)?;
            let offset = read_u64(bytes, base + 24, little)?;
            let size = read_u64(bytes, base + 32, little)?;
            Ok((name_off, sh_type, flags, offset, size))
        } else {
            let name_off = read_u32(bytes, base, little)?;
            let sh_type = read_u32(bytes, base + 4, little)?;
            let flags = read_u32(bytes, base + 8, little)? as u64;
            let offset = read_u32(bytes, base + 16, little)? as u64;
            let size = read_u32(bytes, base + 20, little)? as u64;
            Ok((name_off, sh_type, flags, offset, size))
        }
    };

    let shstrtab: &[u8] = if e_shstrndx < e_shnum {
        let (_, _, _, str_off, str_size) = read_sh(e_shstrndx)?;
        let s = usize::try_from(str_off).map_err(|_| ElfSizeError::OutOfBounds)?;
        let l = usize::try_from(str_size).map_err(|_| ElfSizeError::OutOfBounds)?;
        let e = s.checked_add(l).ok_or(ElfSizeError::OutOfBounds)?;
        bytes.get(s..e).ok_or(ElfSizeError::OutOfBounds)?
    } else {
        &[]
    };

    let mut sections = Vec::with_capacity(e_shnum);
    let mut text_bytes = 0u64;
    let mut rodata_bytes = 0u64;
    let mut data_bytes = 0u64;
    let mut bss_bytes = 0u64;
    let mut debug_bytes = 0u64;

    for idx in 1..e_shnum {
        let (name_off, sh_type, flags, _offset, size) = read_sh(idx)?;
        if sh_type == 0 {
            continue;
        }
        let name = read_cstr(shstrtab, name_off as usize);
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

fn read_cstr(strtab: &[u8], off: usize) -> String {
    let Some(tail) = strtab.get(off..) else {
        return String::new();
    };
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    String::from_utf8_lossy(&tail[..end]).into_owned()
}
