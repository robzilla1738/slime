//! On-disk section accounting for thin little-endian Mach-O 64-bit images.

use crate::{SectionEntry, SizeKind, SizeReport};

const MAGIC: [u8; 4] = 0xfeed_facfu32.to_le_bytes();
const LC_SEGMENT_64: u32 = 0x19;
const SEGMENT_SIZE: usize = 72;
const SECTION_SIZE: usize = 80;
const INSTRUCTIONS: u32 = 0x8000_0000 | 0x0000_0400;

/// Reads a thin Mach-O object, executable, dynamic library or bundle.
/// Headers, padding and link-editor metadata remain explicitly unattributed.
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
    let mut sections = Vec::new();
    let mut code_bytes = 0u64;
    let mut has_segment = false;

    for _ in 0..count {
        if commands.len() < 8 {
            return Err("truncated load command");
        }
        let size = word(commands, 4) as usize;
        if size < 8 || size % 8 != 0 || size > commands.len() {
            return Err("invalid load command size");
        }
        let (command, rest) = commands.split_at(size);
        commands = rest;
        if word(command, 0) != LC_SEGMENT_64 {
            continue;
        }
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
            .filter(|&end| end <= bytes.len() as u64)
            .ok_or("segment exceeds file")?;
        for section in table.chunks_exact(SECTION_SIZE) {
            let flags = word(section, 64);
            let size = quad(section, 40);
            // S_ZEROFILL, S_GB_ZEROFILL and S_THREAD_LOCAL_ZEROFILL occupy no file bytes.
            if size == 0 || matches!(flags & 0xff, 1 | 0xc | 0x12) {
                continue;
            }
            let offset = u64::from(word(section, 48));
            if offset < start.max(payload_start) || offset > end || size > end - offset {
                return Err("section exceeds segment or overlaps header");
            }
            let name = format!("{},{}", name(&section[16..32]), name(&section[..16]));
            if flags & INSTRUCTIONS != 0 || name == "__TEXT,__text" {
                code_bytes = code_bytes.checked_add(size).ok_or("code size overflow")?;
            }
            sections.push((offset, SectionEntry { name, bytes: size }));
        }
    }
    if !commands.is_empty() || !has_segment {
        return Err("inconsistent Mach-O load commands");
    }
    sections.sort_unstable_by_key(|(offset, _)| *offset);
    if sections
        .windows(2)
        .any(|pair| pair[0].0 + pair[0].1.bytes > pair[1].0)
    {
        return Err("overlapping Mach-O sections");
    }
    Ok(SizeReport {
        artifact: artifact.into(),
        kind: SizeKind::MachO,
        raw_bytes: bytes.len() as u64,
        gzip_bytes: None,
        code_bytes,
        sections: sections.into_iter().map(|(_, entry)| entry).collect(),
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
