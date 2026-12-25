//! On-disk section and container accounting for thin little-endian Mach-O 64-bit images.

use std::collections::BTreeMap;

use crate::{SectionEntry, SizeKind, SizeReport};

const MAGIC: [u8; 4] = 0xfeed_facfu32.to_le_bytes();
const LC_SYMTAB: u32 = 0x02;
const LC_DYSYMTAB: u32 = 0x0b;
const LC_SEGMENT_64: u32 = 0x19;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const LC_SEGMENT_SPLIT_INFO: u32 = 0x1e;
const LC_DYLD_INFO: u32 = 0x22;
const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
const LC_FUNCTION_STARTS: u32 = 0x26;
const LC_DATA_IN_CODE: u32 = 0x29;
const LC_DYLIB_CODE_SIGN_DRS: u32 = 0x2b;
const LC_LINKER_OPTIMIZATION_HINT: u32 = 0x2e;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;
const LC_DYLD_CHAINED_FIXUPS: u32 = 0x8000_0034;
const SEGMENT_SIZE: usize = 72;
const SECTION_SIZE: usize = 80;
const RELOC_ENTRY_SIZE: u64 = 8;
const NLIST_64_SIZE: u64 = 16;
const INSTRUCTIONS: u32 = 0x8000_0000 | 0x0000_0400;

/// Reads a thin Mach-O object, executable, dynamic library or bundle.
/// Headers, relocations, symbol/string tables, linkedit metadata, and verified
/// all-zero alignment gaps are attributed to container sections; non-zero
/// unexplained bytes remain explicitly unassigned.
pub fn parse_macho_size(
    artifact: impl Into<String>,
    bytes: &[u8],
) -> Result<SizeReport, &'static str> {
    if !bytes.starts_with(&MAGIC) || bytes.len() < 32 {
        return Err("expected a thin little-endian 64-bit Mach-O header");
    }
    if !matches!(word(bytes, 12), 1 | 2 | 6 | 8) {
        return Err("unsupported Mach-O file type");
    }
    let count = word(bytes, 16);
    let command_size = word(bytes, 20) as usize;
    let mut commands = bytes[32..]
        .get(..command_size)
        .ok_or("truncated load commands")?;
    let payload_start = (32 + command_size) as u64;
    let file_len = bytes.len() as u64;
    let mut sections = Vec::new();
    let mut ranges: Vec<(u64, u64, &str)> = Vec::new();
    let mut code_bytes = 0u64;
    let mut has_segment = false;

    ranges.push((0, payload_start, "__macho_header"));

    let mut push_meta = |off: u64, len: u64, label: &'static str| -> Result<(), &'static str> {
        if len == 0 {
            return Ok(());
        }
        let end = off
            .checked_add(len)
            .filter(|&e| off >= payload_start && e <= file_len)
            .ok_or("Mach-O metadata exceeds file or overlaps header")?;
        ranges.push((off, end, label));
        Ok(())
    };

    for _ in 0..count {
        if commands.len() < 8 {
            return Err("truncated load command");
        }
        let cmd = word(commands, 0);
        let size = word(commands, 4) as usize;
        if size < 8 || size % 8 != 0 || size > commands.len() {
            return Err("invalid load command size");
        }
        let (command, rest) = commands.split_at(size);
        commands = rest;
        match cmd {
            LC_SEGMENT_64 => {
                has_segment = true;
                let table = command.get(SEGMENT_SIZE..).ok_or("truncated segment")?;
                if table.len() % SECTION_SIZE != 0
                    || table.len() / SECTION_SIZE != word(command, 64) as usize
                {
                    return Err("invalid section count");
                }
                let start = quad(command, 40);
                let end = start
                    .checked_add(quad(command, 48))
                    .filter(|&end| end <= file_len)
                    .ok_or("segment exceeds file")?;
                for section in table.chunks_exact(SECTION_SIZE) {
                    let flags = word(section, 64);
                    let sec_size = quad(section, 40);
                    let reloff = u64::from(word(section, 56));
                    let nreloc = u64::from(word(section, 60));
                    if nreloc > 0 {
                        let rel_len = nreloc
                            .checked_mul(RELOC_ENTRY_SIZE)
                            .ok_or("relocation size overflow")?;
                        push_meta(reloff, rel_len, "__macho_relocs")?;
                    }
                    // S_ZEROFILL, S_GB_ZEROFILL and S_THREAD_LOCAL_ZEROFILL occupy no file bytes.
                    if sec_size == 0 || matches!(flags & 0xff, 1 | 0xc | 0x12) {
                        continue;
                    }
                    let offset = u64::from(word(section, 48));
                    if offset < start.max(payload_start) || offset > end || sec_size > end - offset {
                        return Err("section exceeds segment or overlaps header");
                    }
                    let sec_name = format!("{},{}", name(&section[16..32]), name(&section[..16]));
                    if flags & INSTRUCTIONS != 0 || sec_name == "__TEXT,__text" {
                        code_bytes = code_bytes.checked_add(sec_size).ok_or("code size overflow")?;
                    }
                    sections.push((offset, offset + sec_size, sec_name));
                }
            }
            LC_SYMTAB => {
                if command.len() < 24 {
                    return Err("truncated LC_SYMTAB");
                }
                let symoff = u64::from(word(command, 8));
                let nsyms = u64::from(word(command, 12));
                let stroff = u64::from(word(command, 16));
                let strsize = u64::from(word(command, 20));
                let sym_len = nsyms.checked_mul(NLIST_64_SIZE).ok_or("symtab overflow")?;
                push_meta(symoff, sym_len, "__macho_symtab")?;
                push_meta(stroff, strsize, "__macho_strtab")?;
            }
            LC_DYSYMTAB => {
                if command.len() < 80 {
                    return Err("truncated LC_DYSYMTAB");
                }
                // (offset field, count field, entry byte width)
                for (off_at, cnt_at, width) in [
                    (32, 36, 8u64), // tocoff/ntoc
                    (40, 44, 52),   // modtaboff/nmodtab (dylib_module_64)
                    (48, 52, 4),    // extrefsymoff/nextrefsyms
                    (56, 60, 4),    // indirectsymoff/nindirectsyms
                    (64, 68, 8),    // extreloff/nextrel
                    (72, 76, 8),    // locreloff/nlocrel
                ] {
                    let off = u64::from(word(command, off_at));
                    let cnt = u64::from(word(command, cnt_at));
                    let len = cnt.checked_mul(width).ok_or("dysymtab overflow")?;
                    push_meta(off, len, "__macho_linkedit")?;
                }
            }
            LC_CODE_SIGNATURE
            | LC_SEGMENT_SPLIT_INFO
            | LC_FUNCTION_STARTS
            | LC_DATA_IN_CODE
            | LC_DYLIB_CODE_SIGN_DRS
            | LC_LINKER_OPTIMIZATION_HINT
            | LC_DYLD_EXPORTS_TRIE
            | LC_DYLD_CHAINED_FIXUPS => {
                if command.len() < 16 {
                    return Err("truncated linkedit command");
                }
                push_meta(
                    u64::from(word(command, 8)),
                    u64::from(word(command, 12)),
                    "__macho_linkedit",
                )?;
            }
            LC_DYLD_INFO | LC_DYLD_INFO_ONLY => {
                if command.len() < 48 {
                    return Err("truncated LC_DYLD_INFO");
                }
                for (off_at, size_at) in [(8, 12), (16, 20), (24, 28), (32, 36), (40, 44)] {
                    push_meta(
                        u64::from(word(command, off_at)),
                        u64::from(word(command, size_at)),
                        "__macho_linkedit",
                    )?;
                }
            }
            _ => {}
        }
    }
    if !commands.is_empty() || !has_segment {
        return Err("inconsistent Mach-O load commands");
    }
    sections.sort_unstable_by_key(|(offset, _, _)| *offset);
    if sections.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err("overlapping Mach-O sections");
    }

    // Merge real sections with parsed metadata ranges and check for overlap.
    let mut all_ranges: Vec<(u64, u64, String)> = Vec::with_capacity(sections.len() + ranges.len());
    for (s, e, name) in sections {
        all_ranges.push((s, e, name));
    }
    for (s, e, label) in ranges {
        all_ranges.push((s, e, label.to_owned()));
    }
    all_ranges.sort_unstable_by_key(|(s, e, _)| (*s, *e));

    // Only coalesce non-overlapping intervals; leave any non-zero unknown gaps unassigned.
    let mut totals: BTreeMap<String, u64> = BTreeMap::new();
    let mut ordered: Vec<SectionEntry> = Vec::new();
    let mut prev_end = 0u64;
    for (s, e, name) in all_ranges {
        if s < prev_end {
            // Overlapping metadata table (never expected in valid Mach-O).
            return Err("overlapping Mach-O sections or metadata");
        }
        if s > prev_end && bytes[prev_end as usize..s as usize].iter().all(|&b| b == 0) {
            *totals.entry("__macho_align_pad".to_owned()).or_default() += s - prev_end;
        }
        if name.starts_with("__macho_") {
            *totals.entry(name).or_default() += e - s;
        } else {
            ordered.push(SectionEntry {
                name,
                bytes: e - s,
            });
        }
        prev_end = e;
    }
    if prev_end < file_len && bytes[prev_end as usize..].iter().all(|&b| b == 0) {
        *totals.entry("__macho_align_pad".to_owned()).or_default() += file_len - prev_end;
    }
    for (name, len) in totals {
        if len > 0 {
            ordered.push(SectionEntry { name, bytes: len });
        }
    }

    Ok(SizeReport {
        artifact: artifact.into(),
        kind: SizeKind::MachO,
        raw_bytes: file_len,
        gzip_bytes: None,
        code_bytes,
        sections: ordered,
        functions: Vec::new(),
    })
}

// Only called on fixed-size records after validating the complete record.
fn word(record: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(record[offset..offset + 4].try_into().expect("32-bit field"))
}

fn quad(record: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(record[offset..offset + 8].try_into().expect("64-bit field"))
}

fn name(bytes: &[u8]) -> String {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..len]).into_owned()
}
