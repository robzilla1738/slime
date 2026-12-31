//! Pure-Rust CodeView/PDB variable visibility reader for Windows MSVC COFF
//! objects (`.o.debug`) and linked MSF v7 `.pdb` files.

use std::collections::{BTreeMap, BTreeSet};

use slime_debug::{DwarfLocationKind, DwarfVarRecord, VisibilityReport};

const MSF_MAGIC: &[u8; 32] = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0";
const CV_SIGNATURE_C13: u32 = 4;
const DEBUG_S_SYMBOLS: u32 = 0xF1;

const COFF_MACHINE_I386: u16 = 0x014C;
const COFF_MACHINE_AMD64: u16 = 0x8664;
const COFF_MACHINE_ARM64: u16 = 0xAA64;

const DBI_STREAM_INDEX: usize = 3;
const IPI_STREAM_INDEX: usize = 4;

const LF_FUNC_ID: u16 = 0x1601;
const LF_MFUNC_ID: u16 = 0x1602;

const S_END: u16 = 0x0006;
const S_THUNK32: u16 = 0x1102;
const S_BLOCK32: u16 = 0x1103;
const S_WITH32: u16 = 0x1104;
const S_REGISTER: u16 = 0x1106;
const S_CONSTANT: u16 = 0x1107;
const S_BPREL32: u16 = 0x110B;
const S_LPROC32: u16 = 0x110F;
const S_GPROC32: u16 = 0x1110;
const S_REGREL32: u16 = 0x1111;
const S_SEPCODE: u16 = 0x1132;
const S_COMPILE3: u16 = 0x113C;
const S_LOCAL: u16 = 0x113E;
const S_DEFRANGE: u16 = 0x113F;
const S_DEFRANGE_SUBFIELD: u16 = 0x1140;
const S_DEFRANGE_REGISTER: u16 = 0x1141;
const S_DEFRANGE_FRAMEPOINTER_REL: u16 = 0x1142;
const S_DEFRANGE_SUBFIELD_REGISTER: u16 = 0x1143;
const S_DEFRANGE_FRAMEPOINTER_REL_FULL_SCOPE: u16 = 0x1144;
const S_DEFRANGE_REGISTER_REL: u16 = 0x1145;
const S_LPROC32_ID: u16 = 0x1146;
const S_GPROC32_ID: u16 = 0x1147;
const S_INLINESITE: u16 = 0x114D;
const S_INLINESITE_END: u16 = 0x114E;
const S_PROC_ID_END: u16 = 0x114F;

const LOCAL_FLAG_IS_PARAM: u16 = 0x0001;
const LOCAL_FLAG_IS_OPTIMIZED_OUT: u16 = 0x0100;
const NIL_STREAM_SIZE: u32 = u32::MAX;
const NIL_STREAM_INDEX: u16 = u16::MAX;

/// Returns `true` when `data` begins with the MSF v7 PDB superblock magic.
pub(crate) fn is_msf7_pdb(data: &[u8]) -> bool {
    data.starts_with(MSF_MAGIC)
}

/// Returns `true` when `data` looks like a Windows COFF object header.
pub(crate) fn is_coff_object(data: &[u8]) -> bool {
    let Some(machine) = rd_u16(data, 0) else {
        return false;
    };
    if !matches!(
        machine,
        COFF_MACHINE_I386 | COFF_MACHINE_AMD64 | COFF_MACHINE_ARM64
    ) {
        return false;
    }
    let (Some(num_sections), Some(opt_sz)) = (rd_u16(data, 2), rd_u16(data, 16)) else {
        return false;
    };
    let Some(table_start) = 20usize.checked_add(usize::from(opt_sz)) else {
        return false;
    };
    let Some(table_bytes) = usize::from(num_sections).checked_mul(40) else {
        return false;
    };
    table_start
        .checked_add(table_bytes)
        .is_some_and(|end| end <= data.len())
}

/// Extracts an honest variable visibility report from an MSF v7 `.pdb` or a
/// COFF `.o.debug` object containing CodeView `.debug$S`/`.debug$T` sections.
pub(crate) fn inspect_codeview_bytes(
    data: &[u8],
    profile: &str,
    is_optimized: bool,
) -> Result<VisibilityReport, String> {
    let records = if is_msf7_pdb(data) {
        parse_pdb_records(data)?
    } else if is_coff_object(data) {
        parse_coff_records(data)?
    } else {
        return Err("unsupported CodeView container (expected MSF v7 PDB or COFF object)".to_owned());
    };
    Ok(slime_debug::report_from_dwarf(profile, is_optimized, &records))
}

fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let s = b.get(off..end)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let s = b.get(off..end)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd_i32(b: &[u8], off: usize) -> Option<i32> {
    rd_u32(b, off).map(|v| v as i32)
}

fn rd_u64(b: &[u8], off: usize) -> Option<u64> {
    let end = off.checked_add(8)?;
    let s = b.get(off..end)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn read_cstr(b: &[u8], off: usize) -> Option<(&str, usize)> {
    let tail = b.get(off..)?;
    let nul = tail.iter().position(|&c| c == 0)?;
    let text = std::str::from_utf8(&tail[..nul]).ok()?;
    let next = off.checked_add(nul)?.checked_add(1)?;
    Some((text, next))
}

fn align4(n: usize) -> Option<usize> {
    n.checked_add(3).map(|v| v & !3)
}

fn is_runtime_helper_name(name: &str) -> bool {
    name.starts_with("__slime_")
}

struct MsfStreamSpec {
    size: usize,
    blocks: Vec<u32>,
}

struct MsfFile<'a> {
    data: &'a [u8],
    block_size: usize,
    streams: Vec<MsfStreamSpec>,
}

impl<'a> MsfFile<'a> {
    fn parse(data: &'a [u8]) -> Result<Self, String> {
        if !is_msf7_pdb(data) || data.len() < 56 {
            return Err("truncated or invalid MSF v7 PDB superblock".to_owned());
        }
        let raw_block_size = rd_u32(data, 32).ok_or("missing PDB block_size")?;
        let block_size = usize::try_from(raw_block_size).map_err(|_| "PDB block_size overflow")?;
        if !(512..=65_536).contains(&block_size) || !block_size.is_power_of_two() {
            return Err(format!("invalid PDB block_size: {raw_block_size}"));
        }
        let num_blocks = rd_u32(data, 40).ok_or("missing PDB num_blocks")?;
        let num_dir_bytes = usize::try_from(rd_u32(data, 44).ok_or("missing PDB num_dir_bytes")?)
            .map_err(|_| "PDB num_dir_bytes overflow")?;
        if num_dir_bytes < 4 || num_dir_bytes > data.len() {
            return Err("invalid PDB stream directory size".to_owned());
        }
        let block_map_addr = rd_u32(data, 52).ok_or("missing PDB block_map_addr")?;
        let block_map = read_msf_block(data, block_size, num_blocks, block_map_addr)?;
        let dir_block_count = num_dir_bytes.div_ceil(block_size);
        let dir_map_bytes = dir_block_count
            .checked_mul(4)
            .ok_or("PDB directory block map overflow")?;
        if dir_map_bytes > block_map.len() {
            return Err("PDB stream directory block map exceeds block size".to_owned());
        }
        let mut dir_blocks = Vec::with_capacity(dir_block_count);
        for i in 0..dir_block_count {
            let off = i.checked_mul(4).ok_or("PDB dir block index overflow")?;
            dir_blocks.push(rd_u32(block_map, off).ok_or("truncated PDB dir block map")?);
        }
        let dir = read_msf_stream_bytes(data, block_size, num_blocks, &dir_blocks, num_dir_bytes)?;
        let num_streams = usize::try_from(rd_u32(&dir, 0).ok_or("truncated PDB stream count")?)
            .map_err(|_| "PDB stream count overflow")?;
        let sizes_bytes = num_streams
            .checked_mul(4)
            .and_then(|n| n.checked_add(4))
            .ok_or("PDB stream size table overflow")?;
        if sizes_bytes > dir.len() {
            return Err("truncated PDB stream size table".to_owned());
        }
        let mut sizes = Vec::with_capacity(num_streams);
        for i in 0..num_streams {
            let off = 4usize
                .checked_add(i.checked_mul(4).ok_or("PDB stream table overflow")?)
                .ok_or("PDB stream table overflow")?;
            let raw = rd_u32(&dir, off).ok_or("truncated PDB stream size")?;
            if raw == 0 || raw == NIL_STREAM_SIZE {
                sizes.push(0usize);
            } else {
                let sz = usize::try_from(raw).map_err(|_| "PDB stream size overflow")?;
                if sz > data.len() {
                    return Err("PDB stream size exceeds file length".to_owned());
                }
                sizes.push(sz);
            }
        }
        let mut cur = sizes_bytes;
        let mut streams = Vec::with_capacity(num_streams);
        for size in sizes {
            let block_count = if size == 0 {
                0
            } else {
                size.div_ceil(block_size)
            };
            let need = block_count
                .checked_mul(4)
                .ok_or("PDB stream block list overflow")?;
            let end = cur.checked_add(need).ok_or("PDB stream block list overflow")?;
            if end > dir.len() {
                return Err("truncated PDB stream block list".to_owned());
            }
            let mut blocks = Vec::with_capacity(block_count);
            for i in 0..block_count {
                let off = cur
                    .checked_add(i.checked_mul(4).ok_or("PDB block index overflow")?)
                    .ok_or("PDB block index overflow")?;
                blocks.push(rd_u32(&dir, off).ok_or("truncated PDB block index")?);
            }
            cur = end;
            streams.push(MsfStreamSpec { size, blocks });
        }
        Ok(Self {
            data,
            block_size,
            streams,
        })
    }

    fn read_stream_capped(&self, idx: usize, budget: &mut usize) -> Result<Vec<u8>, String> {
        let spec = self
            .streams
            .get(idx)
            .ok_or_else(|| format!("PDB stream index out of bounds: {idx}"))?;
        if spec.size > *budget {
            return Err("PDB cumulative stream read exceeds budget".to_owned());
        }
        *budget -= spec.size;
        let num_blocks = rd_u32(self.data, 40).ok_or("missing PDB num_blocks")?;
        read_msf_stream_bytes(
            self.data,
            self.block_size,
            num_blocks,
            &spec.blocks,
            spec.size,
        )
    }
}

fn read_msf_block(
    data: &[u8],
    block_size: usize,
    num_blocks: u32,
    block_idx: u32,
) -> Result<&[u8], String> {
    if block_idx >= num_blocks {
        return Err(format!("PDB block index {block_idx} out of range ({num_blocks})"));
    }
    let idx = usize::try_from(block_idx).map_err(|_| "PDB block index overflow")?;
    let start = idx
        .checked_mul(block_size)
        .ok_or("PDB block offset overflow")?;
    let end = start
        .checked_add(block_size)
        .ok_or("PDB block end overflow")?;
    data.get(start..end)
        .ok_or_else(|| format!("truncated PDB block {block_idx}"))
}

fn read_msf_stream_bytes(
    data: &[u8],
    block_size: usize,
    num_blocks: u32,
    blocks: &[u32],
    size: usize,
) -> Result<Vec<u8>, String> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(size);
    let mut remaining = size;
    for &b in blocks {
        if remaining == 0 {
            break;
        }
        let page = read_msf_block(data, block_size, num_blocks, b)?;
        let take = remaining.min(page.len());
        out.extend_from_slice(&page[..take]);
        remaining -= take;
    }
    if remaining != 0 {
        return Err("PDB stream shorter than declared size".to_owned());
    }
    Ok(out)
}

fn parse_pdb_records(data: &[u8]) -> Result<Vec<DwarfVarRecord>, String> {
    let msf = MsfFile::parse(data)?;
    let mut read_budget = data.len().saturating_mul(4);
    let func_ids = if msf.streams.len() > IPI_STREAM_INDEX {
        let ipi = msf.read_stream_capped(IPI_STREAM_INDEX, &mut read_budget)?;
        parse_tpi_or_ipi_func_ids(&ipi)?
    } else {
        BTreeMap::new()
    };
    let dbi = msf.read_stream_capped(DBI_STREAM_INDEX, &mut read_budget)?;
    let modules = parse_dbi_modules(&dbi)?;
    let mut seen_streams = BTreeSet::new();
    let mut records = Vec::new();
    for (mod_stream, sym_byte_size) in modules {
        if !seen_streams.insert(mod_stream) {
            continue;
        }
        let idx = usize::from(mod_stream);
        if idx >= msf.streams.len() {
            return Err(format!("PDB module symbol stream {idx} out of bounds"));
        }
        let sym_stream = msf.read_stream_capped(idx, &mut read_budget)?;
        let sym_limit = sym_byte_size.min(sym_stream.len());
        if sym_limit < 4 {
            continue;
        }
        if rd_u32(&sym_stream, 0) != Some(CV_SIGNATURE_C13) {
            continue;
        }
        let mut state = ModuleCvState::default();
        parse_cv_symbol_records(&sym_stream[4..sym_limit], &func_ids, &mut state, &mut records)?;
        state.finish(&mut records);
    }
    Ok(records)
}

fn parse_tpi_or_ipi_func_ids(stream: &[u8]) -> Result<BTreeMap<u32, String>, String> {
    if stream.is_empty() {
        return Ok(BTreeMap::new());
    }
    if stream.len() < 56 {
        return Err("truncated PDB IPI header".to_owned());
    }
    let header_size = usize::try_from(rd_u32(stream, 4).ok_or("missing IPI header_size")?)
        .map_err(|_| "IPI header_size overflow")?;
    let type_index_begin = rd_u32(stream, 8).ok_or("missing IPI type_index_begin")?;
    let record_bytes = usize::try_from(rd_u32(stream, 16).ok_or("missing IPI type_record_bytes")?)
        .map_err(|_| "IPI type_record_bytes overflow")?;
    let end = header_size
        .checked_add(record_bytes)
        .ok_or("IPI record range overflow")?;
    if header_size < 56 || end > stream.len() {
        return Err("invalid PDB IPI record range".to_owned());
    }
    parse_cv_func_ids(&stream[header_size..end], type_index_begin)
}

fn parse_cv_func_ids(bytes: &[u8], start_type_index: u32) -> Result<BTreeMap<u32, String>, String> {
    let mut out = BTreeMap::new();
    let mut off = 0usize;
    let mut type_idx = start_type_index;
    while off < bytes.len() {
        let rem = bytes.len() - off;
        if rem < 4 {
            break;
        }
        let rec_len = usize::from(rd_u16(bytes, off).ok_or("truncated CV type len")?);
        if rec_len < 2 {
            return Err("invalid CV type record length (< 2)".to_owned());
        }
        let rec_end = off
            .checked_add(2)
            .and_then(|v| v.checked_add(rec_len))
            .ok_or("CV type record overflow")?;
        if rec_end > bytes.len() {
            return Err("truncated CV type record".to_owned());
        }
        let leaf_kind = rd_u16(bytes, off + 2).ok_or("truncated CV leaf kind")?;
        if leaf_kind == LF_FUNC_ID || leaf_kind == LF_MFUNC_ID {
            let payload_start = off + 4;
            let name_off = payload_start
                .checked_add(8)
                .ok_or("CV LF_FUNC_ID overflow")?;
            if name_off < rec_end {
                if let Some((name, _)) = read_cstr(&bytes[..rec_end], name_off) {
                    out.insert(type_idx, name.to_owned());
                }
            }
        }
        off = rec_end;
        let Some(next_idx) = type_idx.checked_add(1) else {
            break;
        };
        type_idx = next_idx;
    }
    Ok(out)
}

fn parse_dbi_modules(dbi: &[u8]) -> Result<Vec<(u16, usize)>, String> {
    if dbi.len() < 64 {
        return Err("truncated PDB DBI header".to_owned());
    }
    let raw_mod_info_size = rd_i32(dbi, 24).ok_or("missing DBI mod_info_size")?;
    if raw_mod_info_size < 0 {
        return Err("negative PDB DBI mod_info_size".to_owned());
    }
    let mod_info_size =
        usize::try_from(raw_mod_info_size).map_err(|_| "DBI mod_info_size overflow")?;
    let end = 64usize
        .checked_add(mod_info_size)
        .ok_or("DBI module list overflow")?;
    if end > dbi.len() {
        return Err("truncated PDB DBI module list".to_owned());
    }
    let mut modules = Vec::new();
    let mut off = 64usize;
    while off < end {
        let info_end = off
            .checked_add(64)
            .ok_or("DBI ModInfo offset overflow")?;
        if info_end > end {
            return Err("truncated PDB DBI ModInfo entry".to_owned());
        }
        let mod_stream = rd_u16(dbi, off + 34).ok_or("missing ModInfo sym stream")?;
        let sym_byte_size = usize::try_from(
            rd_u32(dbi, off + 36).ok_or("missing ModInfo sym_byte_size")?,
        )
        .map_err(|_| "ModInfo sym_byte_size overflow")?;
        let (_, after_mod_name) =
            read_cstr(&dbi[..end], info_end).ok_or("unterminated ModInfo module name")?;
        let (_, after_obj_name) =
            read_cstr(&dbi[..end], after_mod_name).ok_or("unterminated ModInfo obj name")?;
        let next = align4(after_obj_name - off)
            .and_then(|rel| rel.checked_add(off))
            .ok_or("DBI ModInfo alignment overflow")?;
        if next <= off || next > end {
            return Err("invalid PDB DBI ModInfo alignment".to_owned());
        }
        off = next;
        if mod_stream != NIL_STREAM_INDEX && sym_byte_size >= 4 {
            modules.push((mod_stream, sym_byte_size));
        }
    }
    Ok(modules)
}

fn parse_coff_records(data: &[u8]) -> Result<Vec<DwarfVarRecord>, String> {
    let num_sections = usize::from(rd_u16(data, 2).ok_or("short COFF header")?);
    let opt_sz = usize::from(rd_u16(data, 16).ok_or("short COFF header")?);
    let table_start = 20usize
        .checked_add(opt_sz)
        .ok_or("COFF section table overflow")?;
    let mut debug_s_sections = Vec::new();
    let mut debug_t_sections = Vec::new();
    for i in 0..num_sections {
        let hdr = table_start
            .checked_add(i.checked_mul(40).ok_or("COFF section offset overflow")?)
            .ok_or("COFF section offset overflow")?;
        let name_bytes = data.get(hdr..hdr + 8).ok_or("truncated COFF section header")?;
        let raw_size = usize::try_from(rd_u32(data, hdr + 16).ok_or("bad COFF section size")?)
            .map_err(|_| "COFF section size overflow")?;
        let raw_ptr = usize::try_from(rd_u32(data, hdr + 20).ok_or("bad COFF section ptr")?)
            .map_err(|_| "COFF section ptr overflow")?;
        let name_end = name_bytes.iter().position(|&c| c == 0).unwrap_or(8);
        let name = &name_bytes[..name_end];
        if raw_size == 0 || (name != b".debug$S" && name != b".debug$T") {
            continue;
        }
        let body_end = raw_ptr
            .checked_add(raw_size)
            .ok_or("COFF debug section overflow")?;
        let body = data
            .get(raw_ptr..body_end)
            .ok_or("truncated COFF debug section")?;
        if name == b".debug$S" {
            debug_s_sections.push(body);
        } else {
            debug_t_sections.push(body);
        }
    }
    let mut func_ids = BTreeMap::new();
    for body in debug_t_sections {
        if body.len() >= 4 && rd_u32(body, 0) == Some(CV_SIGNATURE_C13) {
            for (k, v) in parse_cv_func_ids(&body[4..], 0x1000)? {
                func_ids.entry(k).or_insert(v);
            }
        }
    }
    let mut state = ModuleCvState::default();
    let mut records = Vec::new();
    for body in debug_s_sections {
        parse_coff_debug_s(body, &func_ids, &mut state, &mut records)?;
    }
    state.finish(&mut records);
    Ok(records)
}

fn parse_coff_debug_s(
    body: &[u8],
    func_ids: &BTreeMap<u32, String>,
    state: &mut ModuleCvState,
    records: &mut Vec<DwarfVarRecord>,
) -> Result<(), String> {
    if body.len() < 4 || rd_u32(body, 0) != Some(CV_SIGNATURE_C13) {
        return Err("invalid COFF .debug$S signature".to_owned());
    }
    let mut off = 4usize;
    while off < body.len() {
        let header_end = off.checked_add(8).ok_or("COFF subsection header overflow")?;
        if header_end > body.len() {
            return Err("truncated COFF .debug$S subsection header".to_owned());
        }
        let subsec_type = rd_u32(body, off).ok_or("truncated subsection type")?;
        let subsec_size = usize::try_from(rd_u32(body, off + 4).ok_or("truncated subsection size")?)
            .map_err(|_| "COFF subsection size overflow")?;
        let payload_end = header_end
            .checked_add(subsec_size)
            .ok_or("COFF subsection payload overflow")?;
        if payload_end > body.len() {
            return Err("truncated COFF .debug$S subsection payload".to_owned());
        }
        if subsec_type == DEBUG_S_SYMBOLS {
            parse_cv_symbol_records(&body[header_end..payload_end], func_ids, state, records)?;
        }
        let next = align4(payload_end).ok_or("COFF subsection alignment overflow")?;
        off = next.min(body.len());
        if next > body.len() && payload_end < body.len() {
            return Err("truncated COFF .debug$S alignment padding".to_owned());
        }
    }
    Ok(())
}

enum FrameScope {
    Proc { name: String, skip_runtime: bool },
    Inline { name: String, skip_runtime: bool },
    Block,
}

struct PendingLocal {
    func_name: String,
    var_name: String,
    is_param: bool,
    is_optimized_out: bool,
    location_kind: DwarfLocationKind,
}

#[derive(Default)]
struct ModuleCvState {
    is_slime_cu: Option<bool>,
    scopes: Vec<FrameScope>,
    active_frame_indices: Vec<usize>,
    pending_local: Option<PendingLocal>,
}

impl ModuleCvState {
    fn push_scope(&mut self, scope: FrameScope) {
        let idx = self.scopes.len();
        if !matches!(scope, FrameScope::Block) {
            self.active_frame_indices.push(idx);
        }
        self.scopes.push(scope);
    }

    fn pop_scope(&mut self) {
        let popped_idx = self.scopes.len().checked_sub(1);
        let _ = self.scopes.pop();
        if popped_idx.is_some() && self.active_frame_indices.last().copied() == popped_idx {
            let _ = self.active_frame_indices.pop();
        }
    }

    fn active_frame(&self) -> Option<(&str, bool)> {
        let idx = *self.active_frame_indices.last()?;
        match self.scopes.get(idx)? {
            FrameScope::Proc { name, skip_runtime }
            | FrameScope::Inline { name, skip_runtime } => {
                Some((name.as_str(), *skip_runtime))
            }
            FrameScope::Block => None,
        }
    }

    fn flush_pending(&mut self, records: &mut Vec<DwarfVarRecord>) {
        if let Some(local) = self.pending_local.take() {
            if !is_runtime_helper_name(&local.func_name)
                && !is_runtime_helper_name(&local.var_name)
            {
                records.push(DwarfVarRecord {
                    func_name: local.func_name,
                    var_name: local.var_name,
                    decl_line: 0,
                    is_param: local.is_param,
                    location_kind: local.location_kind,
                });
            }
        }
    }

    fn attach_location(&mut self, kind: DwarfLocationKind) {
        if let Some(local) = self.pending_local.as_mut() {
            if !local.is_optimized_out && local.location_kind == DwarfLocationKind::Missing {
                local.location_kind = kind;
            }
        }
    }

    fn finish(&mut self, records: &mut Vec<DwarfVarRecord>) {
        self.flush_pending(records);
    }
}

fn has_nonempty_range(payload: &[u8], range_off: usize) -> bool {
    rd_u16(payload, range_off).is_some_and(|n| n > 0)
}

fn parse_cv_symbol_records(
    bytes: &[u8],
    func_ids: &BTreeMap<u32, String>,
    state: &mut ModuleCvState,
    records: &mut Vec<DwarfVarRecord>,
) -> Result<(), String> {
    let mut off = 0usize;
    while off < bytes.len() {
        let rem = bytes.len() - off;
        if rem < 4 {
            break;
        }
        let rec_len = usize::from(rd_u16(bytes, off).ok_or("truncated CV symbol len")?);
        if rec_len < 2 {
            return Err("invalid CV symbol record length (< 2)".to_owned());
        }
        let rec_end = off
            .checked_add(2)
            .and_then(|v| v.checked_add(rec_len))
            .ok_or("CV symbol record overflow")?;
        if rec_end > bytes.len() {
            return Err("truncated CV symbol record".to_owned());
        }
        let kind = rd_u16(bytes, off + 2).ok_or("truncated CV symbol kind")?;
        let payload = &bytes[off + 4..rec_end];
        off = rec_end;

        match kind {
            S_COMPILE3 => {
                state.flush_pending(records);
                state.is_slime_cu =
                    Some(read_cstr(payload, 22).is_some_and(|(version, _)| version.starts_with("Slime")));
            }
            S_GPROC32 | S_LPROC32 | S_GPROC32_ID | S_LPROC32_ID => {
                state.flush_pending(records);
                if let Some((name, _)) = read_cstr(payload, 35) {
                    let skip_runtime = is_runtime_helper_name(name);
                    state.push_scope(FrameScope::Proc {
                        name: name.to_owned(),
                        skip_runtime,
                    });
                } else {
                    state.push_scope(FrameScope::Block);
                }
            }
            S_INLINESITE => {
                state.flush_pending(records);
                let inlinee = rd_u32(payload, 8);
                if let Some(name) = inlinee.and_then(|id| func_ids.get(&id)) {
                    state.push_scope(FrameScope::Inline {
                        name: name.clone(),
                        skip_runtime: is_runtime_helper_name(name),
                    });
                } else {
                    state.push_scope(FrameScope::Block);
                }
            }
            S_BLOCK32 | S_THUNK32 | S_WITH32 | S_SEPCODE => {
                state.flush_pending(records);
                state.push_scope(FrameScope::Block);
            }
            S_END | S_PROC_ID_END | S_INLINESITE_END => {
                state.flush_pending(records);
                state.pop_scope();
            }
            S_LOCAL => {
                state.flush_pending(records);
                if state.is_slime_cu != Some(true) {
                    continue;
                }
                let Some((func_name, skip_runtime)) = state.active_frame() else {
                    continue;
                };
                if skip_runtime {
                    continue;
                }
                let Some(flags) = rd_u16(payload, 4) else {
                    continue;
                };
                let Some((var_name, _)) = read_cstr(payload, 6) else {
                    continue;
                };
                state.pending_local = Some(PendingLocal {
                    func_name: func_name.to_owned(),
                    var_name: var_name.to_owned(),
                    is_param: (flags & LOCAL_FLAG_IS_PARAM) != 0,
                    is_optimized_out: (flags & LOCAL_FLAG_IS_OPTIMIZED_OUT) != 0,
                    location_kind: DwarfLocationKind::Missing,
                });
            }
            S_DEFRANGE_REGISTER => {
                if has_nonempty_range(payload, 10) {
                    if let Some(reg) = rd_u16(payload, 0) {
                        state.attach_location(DwarfLocationKind::Register(cv_reg_name(reg)));
                    }
                }
            }
            S_DEFRANGE_SUBFIELD_REGISTER => {
                if has_nonempty_range(payload, 14) {
                    if let Some(reg) = rd_u16(payload, 0) {
                        state.attach_location(DwarfLocationKind::Register(cv_reg_name(reg)));
                    }
                }
            }
            S_DEFRANGE_FRAMEPOINTER_REL => {
                if has_nonempty_range(payload, 10) {
                    if let Some(offset) = rd_i32(payload, 0) {
                        state.attach_location(DwarfLocationKind::StackSlot(format!("fp{offset:+}")));
                    }
                }
            }
            S_DEFRANGE_FRAMEPOINTER_REL_FULL_SCOPE => {
                if let Some(offset) = rd_i32(payload, 0) {
                    state.attach_location(DwarfLocationKind::StackSlot(format!("fp{offset:+}")));
                }
            }
            S_DEFRANGE_REGISTER_REL => {
                if has_nonempty_range(payload, 14) {
                    if let (Some(base_reg), Some(offset)) = (rd_u16(payload, 0), rd_i32(payload, 4)) {
                        state.attach_location(DwarfLocationKind::StackSlot(format!(
                            "{}{offset:+}",
                            cv_reg_name(base_reg)
                        )));
                    }
                }
            }
            S_DEFRANGE => {
                if has_nonempty_range(payload, 10) {
                    state.attach_location(DwarfLocationKind::LiveExpr("codeview".to_owned()));
                }
            }
            S_DEFRANGE_SUBFIELD => {
                if has_nonempty_range(payload, 14) {
                    state.attach_location(DwarfLocationKind::LiveExpr("codeview".to_owned()));
                }
            }
            S_CONSTANT => {
                state.flush_pending(records);
                if state.is_slime_cu != Some(true) {
                    continue;
                }
                let Some((func_name, skip_runtime)) = state.active_frame() else {
                    continue;
                };
                if skip_runtime {
                    continue;
                }
                let Some((val_str, name_off)) = decode_cv_numeric(payload, 4) else {
                    continue;
                };
                let Some((var_name, _)) = read_cstr(payload, name_off) else {
                    continue;
                };
                if !is_runtime_helper_name(func_name) && !is_runtime_helper_name(var_name) {
                    records.push(DwarfVarRecord {
                        func_name: func_name.to_owned(),
                        var_name: var_name.to_owned(),
                        decl_line: 0,
                        is_param: false,
                        location_kind: DwarfLocationKind::ConstValue(val_str),
                    });
                }
            }
            S_REGREL32 => {
                state.flush_pending(records);
                if let (Some(offset), Some(reg), Some((name, _))) = (
                    rd_i32(payload, 0),
                    rd_u16(payload, 8),
                    read_cstr(payload, 10),
                ) {
                    push_standalone_local(
                        state,
                        records,
                        name,
                        DwarfLocationKind::StackSlot(format!("{}{offset:+}", cv_reg_name(reg))),
                    );
                }
            }
            S_BPREL32 => {
                state.flush_pending(records);
                if let (Some(offset), Some((name, _))) = (rd_i32(payload, 0), read_cstr(payload, 8))
                {
                    push_standalone_local(
                        state,
                        records,
                        name,
                        DwarfLocationKind::StackSlot(format!("bp{offset:+}")),
                    );
                }
            }
            S_REGISTER => {
                state.flush_pending(records);
                if let (Some(reg), Some((name, _))) = (rd_u16(payload, 4), read_cstr(payload, 6)) {
                    push_standalone_local(
                        state,
                        records,
                        name,
                        DwarfLocationKind::Register(cv_reg_name(reg)),
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn push_standalone_local(
    state: &ModuleCvState,
    records: &mut Vec<DwarfVarRecord>,
    var_name: &str,
    location_kind: DwarfLocationKind,
) {
    if state.is_slime_cu != Some(true) {
        return;
    }
    let Some((func_name, skip_runtime)) = state.active_frame() else {
        return;
    };
    if skip_runtime || is_runtime_helper_name(func_name) || is_runtime_helper_name(var_name) {
        return;
    }
    records.push(DwarfVarRecord {
        func_name: func_name.to_owned(),
        var_name: var_name.to_owned(),
        decl_line: 0,
        is_param: false,
        location_kind,
    });
}

fn decode_cv_numeric(b: &[u8], off: usize) -> Option<(String, usize)> {
    let tag = rd_u16(b, off)?;
    let body = off.checked_add(2)?;
    if tag < 0x8000 {
        return Some((tag.to_string(), body));
    }
    match tag {
        0x8000 => Some(((*b.get(body)? as i8).to_string(), body.checked_add(1)?)), // LF_CHAR
        0x8001 => Some(((rd_u16(b, body)? as i16).to_string(), body.checked_add(2)?)), // LF_SHORT
        0x8002 => Some((rd_u16(b, body)?.to_string(), body.checked_add(2)?)), // LF_USHORT
        0x8003 => Some((rd_i32(b, body)?.to_string(), body.checked_add(4)?)), // LF_LONG
        0x8004 => Some((rd_u32(b, body)?.to_string(), body.checked_add(4)?)), // LF_ULONG
        0x8005 => Some((
            format!("{}", f32::from_bits(rd_u32(b, body)?)),
            body.checked_add(4)?,
        )), // LF_REAL32
        0x8006 => Some((
            format!("{}", f64::from_bits(rd_u64(b, body)?)),
            body.checked_add(8)?,
        )), // LF_REAL64
        0x8009 => Some(((rd_u64(b, body)? as i64).to_string(), body.checked_add(8)?)), // LF_QUADWORD
        0x800A => Some((rd_u64(b, body)?.to_string(), body.checked_add(8)?)), // LF_UQUADWORD
        _ => None,
    }
}

fn cv_reg_name(reg: u16) -> String {
    match reg {
        0x148 => "rax".to_owned(),
        0x149 => "rbx".to_owned(),
        0x14A => "rcx".to_owned(),
        0x14B => "rdx".to_owned(),
        0x14C => "rsi".to_owned(),
        0x14D => "rdi".to_owned(),
        0x14E => "rbp".to_owned(),
        0x14F => "rsp".to_owned(),
        0x150..=0x157 => format!("r{}", reg - 0x150 + 8),
        0x09A..=0x0A9 => format!("xmm{}", reg - 0x09A),
        other => format!("cvreg{other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_rec(buf: &mut Vec<u8>, kind: u16, payload: &[u8]) {
        let len = u16::try_from(payload.len() + 2).expect("rec len");
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(payload);
    }

    fn make_compile3(version: &str) -> Vec<u8> {
        let mut p = vec![0u8; 22];
        p.extend_from_slice(version.as_bytes());
        p.push(0);
        p
    }

    fn make_proc(name: &str) -> Vec<u8> {
        let mut p = vec![0u8; 35];
        p.extend_from_slice(name.as_bytes());
        p.push(0);
        p
    }

    fn make_local(name: &str, flags: u16) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&0x13u32.to_le_bytes());
        p.extend_from_slice(&flags.to_le_bytes());
        p.extend_from_slice(name.as_bytes());
        p.push(0);
        p
    }

    fn make_coff_with_symbols(type_recs: &[u8], sym_recs: &[u8]) -> Vec<u8> {
        let mut debug_t = Vec::new();
        debug_t.extend_from_slice(&CV_SIGNATURE_C13.to_le_bytes());
        debug_t.extend_from_slice(type_recs);

        let mut debug_s = Vec::new();
        debug_s.extend_from_slice(&CV_SIGNATURE_C13.to_le_bytes());
        debug_s.extend_from_slice(&DEBUG_S_SYMBOLS.to_le_bytes());
        debug_s.extend_from_slice(&u32::try_from(sym_recs.len()).expect("len").to_le_bytes());
        debug_s.extend_from_slice(sym_recs);
        while debug_s.len() % 4 != 0 {
            debug_s.push(0);
        }

        let hdr_len = 20 + 2 * 40;
        let t_ptr = hdr_len;
        let s_ptr = t_ptr + debug_t.len();
        let mut out = vec![0u8; hdr_len];
        out[0..2].copy_from_slice(&COFF_MACHINE_AMD64.to_le_bytes());
        out[2..4].copy_from_slice(&2u16.to_le_bytes());

        let write_sec = |buf: &mut [u8], idx: usize, name: &[u8; 8], size: usize, ptr: usize| {
            let b = 20 + idx * 40;
            buf[b..b + 8].copy_from_slice(name);
            buf[b + 16..b + 20].copy_from_slice(&u32::try_from(size).expect("sz").to_le_bytes());
            buf[b + 20..b + 24].copy_from_slice(&u32::try_from(ptr).expect("ptr").to_le_bytes());
        };
        write_sec(&mut out, 0, b".debug$T", debug_t.len(), t_ptr);
        write_sec(&mut out, 1, b".debug$S", debug_s.len(), s_ptr);
        out.extend_from_slice(&debug_t);
        out.extend_from_slice(&debug_s);
        out
    }

    fn make_msf7_pdb(streams: &[Vec<u8>]) -> Vec<u8> {
        let block_size = 512usize;
        let mut next_block = 2u32; // 0 = superblock, 1 = block map
        let mut stream_blocks: Vec<Vec<u32>> = Vec::with_capacity(streams.len());
        let mut block_data: Vec<Vec<u8>> = Vec::new();
        for s in streams {
            let count = if s.is_empty() {
                0
            } else {
                s.len().div_ceil(block_size)
            };
            let mut blks = Vec::with_capacity(count);
            for chunk in s.chunks(block_size) {
                let mut page = vec![0u8; block_size];
                page[..chunk.len()].copy_from_slice(chunk);
                blks.push(next_block);
                next_block += 1;
                block_data.push(page);
            }
            stream_blocks.push(blks);
        }
        let mut dir = Vec::new();
        dir.extend_from_slice(&u32::try_from(streams.len()).expect("ns").to_le_bytes());
        for s in streams {
            dir.extend_from_slice(&u32::try_from(s.len()).expect("sl").to_le_bytes());
        }
        for blks in &stream_blocks {
            for &b in blks {
                dir.extend_from_slice(&b.to_le_bytes());
            }
        }
        let mut dir_blocks = Vec::new();
        for chunk in dir.chunks(block_size) {
            let mut page = vec![0u8; block_size];
            page[..chunk.len()].copy_from_slice(chunk);
            dir_blocks.push(next_block);
            next_block += 1;
            block_data.push(page);
        }
        let mut superblock = vec![0u8; block_size];
        superblock[0..32].copy_from_slice(MSF_MAGIC);
        superblock[32..36].copy_from_slice(&(block_size as u32).to_le_bytes());
        superblock[36..40].copy_from_slice(&1u32.to_le_bytes());
        superblock[40..44].copy_from_slice(&next_block.to_le_bytes());
        superblock[44..48].copy_from_slice(&(dir.len() as u32).to_le_bytes());
        superblock[52..56].copy_from_slice(&1u32.to_le_bytes());

        let mut block_map = vec![0u8; block_size];
        for (i, &b) in dir_blocks.iter().enumerate() {
            block_map[i * 4..(i + 1) * 4].copy_from_slice(&b.to_le_bytes());
        }

        let mut out = Vec::with_capacity(next_block as usize * block_size);
        out.extend_from_slice(&superblock);
        out.extend_from_slice(&block_map);
        for page in block_data {
            out.extend_from_slice(&page);
        }
        out
    }

    #[test]
    fn coff_codeview_tracks_producer_inline_sites_locations_constants_and_missing() {
        let mut types = Vec::new();
        let mut func_id = Vec::new();
        func_id.extend_from_slice(&0u32.to_le_bytes());
        func_id.extend_from_slice(&0x1001u32.to_le_bytes());
        func_id.extend_from_slice(b"calc\0");
        push_rec(&mut types, LF_FUNC_ID, &func_id);

        fn defrange_reg(reg: u16, range_len: u16) -> Vec<u8> {
            let mut p = vec![0u8; 12];
            p[0..2].copy_from_slice(&reg.to_le_bytes());
            p[10..12].copy_from_slice(&range_len.to_le_bytes());
            p
        }

        fn defrange_fp_rel(offset: i32, range_len: u16) -> Vec<u8> {
            let mut p = vec![0u8; 12];
            p[0..4].copy_from_slice(&offset.to_le_bytes());
            p[10..12].copy_from_slice(&range_len.to_le_bytes());
            p
        }

        fn defrange_reg_rel(base_reg: u16, offset: i32, range_len: u16) -> Vec<u8> {
            let mut p = vec![0u8; 16];
            p[0..2].copy_from_slice(&base_reg.to_le_bytes());
            p[4..8].copy_from_slice(&offset.to_le_bytes());
            p[14..16].copy_from_slice(&range_len.to_le_bytes());
            p
        }

        let mut syms = Vec::new();
        push_rec(&mut syms, S_COMPILE3, &make_compile3("Slime"));
        push_rec(&mut syms, S_GPROC32_ID, &make_proc("eval_prog"));
        push_rec(&mut syms, S_LOCAL, &make_local("seed", LOCAL_FLAG_IS_PARAM));
        push_rec(&mut syms, S_DEFRANGE_REGISTER, &defrange_reg(0x14A, 4)); // rcx
        push_rec(&mut syms, S_LOCAL, &make_local("spilled", 0));
        push_rec(&mut syms, S_DEFRANGE_FRAMEPOINTER_REL, &defrange_fp_rel(-16, 4));
        push_rec(&mut syms, S_LOCAL, &make_local("lost", 0));
        let mut inline_p = vec![0u8; 8];
        inline_p.extend_from_slice(&0x1000u32.to_le_bytes());
        push_rec(&mut syms, S_INLINESITE, &inline_p);
        push_rec(&mut syms, S_LOCAL, &make_local("n", LOCAL_FLAG_IS_PARAM));
        push_rec(&mut syms, S_DEFRANGE_REGISTER_REL, &defrange_reg_rel(0x14F, 32, 4)); // rsp+32
        let mut c = Vec::new();
        c.extend_from_slice(&0x13u32.to_le_bytes());
        c.extend_from_slice(&42u16.to_le_bytes());
        c.extend_from_slice(b"k\0");
        push_rec(&mut syms, S_CONSTANT, &c);
        push_rec(&mut syms, S_INLINESITE_END, &[]);
        push_rec(&mut syms, S_PROC_ID_END, &[]);
        push_rec(&mut syms, S_GPROC32_ID, &make_proc("__slime_trap"));
        push_rec(&mut syms, S_LOCAL, &make_local("code", LOCAL_FLAG_IS_PARAM));
        push_rec(&mut syms, S_DEFRANGE_REGISTER, &defrange_reg(0x14A, 4));
        push_rec(&mut syms, S_PROC_ID_END, &[]);

        let coff = make_coff_with_symbols(&types, &syms);
        let rep = inspect_codeview_bytes(&coff, "release", true).expect("parse coff");
        assert_eq!(rep.entries.len(), 5);
        assert_eq!(rep.recoverable_count(), 4);
        assert_eq!(rep.explained_optimized_out_count(), 1);
        assert_eq!(rep.entries[0].func_name, "eval_prog");
        assert_eq!(rep.entries[0].var_name, "seed");
        assert!(rep.entries[0].is_param);
        assert_eq!(rep.entries[0].visibility.kind_str(), "in_register");
        assert_eq!(rep.entries[1].var_name, "spilled");
        assert_eq!(rep.entries[1].visibility.kind_str(), "spilled");
        assert_eq!(rep.entries[2].var_name, "lost");
        assert_eq!(rep.entries[2].visibility.kind_str(), "optimized_out");
        assert_eq!(rep.entries[3].func_name, "calc");
        assert_eq!(rep.entries[3].var_name, "n");
        assert_eq!(rep.entries[3].visibility.kind_str(), "spilled");
        assert_eq!(rep.entries[4].func_name, "calc");
        assert_eq!(rep.entries[4].var_name, "k");
        assert_eq!(rep.entries[4].visibility.kind_str(), "constant_folded");
    }

    #[test]
    fn pdb_filters_foreign_cu_and_resolves_ipi_inline_names() {
        let mut ipi = vec![0u8; 56];
        let mut ipi_recs = Vec::new();
        let mut fid = Vec::new();
        fid.extend_from_slice(&0u32.to_le_bytes());
        fid.extend_from_slice(&0x1001u32.to_le_bytes());
        fid.extend_from_slice(b"inner_fn\0");
        push_rec(&mut ipi_recs, LF_FUNC_ID, &fid);
        ipi[4..8].copy_from_slice(&56u32.to_le_bytes());
        ipi[8..12].copy_from_slice(&0x1000u32.to_le_bytes());
        ipi[16..20].copy_from_slice(&(ipi_recs.len() as u32).to_le_bytes());
        ipi.extend_from_slice(&ipi_recs);

        let mut slime_mod = CV_SIGNATURE_C13.to_le_bytes().to_vec();
        push_rec(&mut slime_mod, S_COMPILE3, &make_compile3("Slime"));
        push_rec(&mut slime_mod, S_GPROC32, &make_proc("main"));
        let mut inl = vec![0u8; 8];
        inl.extend_from_slice(&0x1000u32.to_le_bytes());
        push_rec(&mut slime_mod, S_INLINESITE, &inl);
        push_rec(&mut slime_mod, S_LOCAL, &make_local("v", 0));
        let mut def_rax = vec![0u8; 12];
        def_rax[0..2].copy_from_slice(&0x148u16.to_le_bytes()); // rax
        def_rax[10..12].copy_from_slice(&4u16.to_le_bytes());
        push_rec(&mut slime_mod, S_DEFRANGE_REGISTER, &def_rax);
        push_rec(&mut slime_mod, S_INLINESITE_END, &[]);
        push_rec(&mut slime_mod, S_END, &[]);

        let mut c_mod = CV_SIGNATURE_C13.to_le_bytes().to_vec();
        push_rec(&mut c_mod, S_COMPILE3, &make_compile3("clang 23"));
        push_rec(&mut c_mod, S_GPROC32, &make_proc("shim"));
        push_rec(&mut c_mod, S_LOCAL, &make_local("ignored", LOCAL_FLAG_IS_PARAM));
        let mut def_rcx = vec![0u8; 12];
        def_rcx[0..2].copy_from_slice(&0x14Au16.to_le_bytes());
        def_rcx[10..12].copy_from_slice(&4u16.to_le_bytes());
        push_rec(&mut c_mod, S_DEFRANGE_REGISTER, &def_rcx);
        push_rec(&mut c_mod, S_END, &[]);

        let mut mod_info = Vec::new();
        for (stream_idx, bytes, name) in [
            (5u16, slime_mod.len(), "slime.obj"),
            (6u16, c_mod.len(), "shim.obj"),
        ] {
            let start = mod_info.len();
            mod_info.extend_from_slice(&[0u8; 64]);
            mod_info[start + 34..start + 36].copy_from_slice(&stream_idx.to_le_bytes());
            mod_info[start + 36..start + 40]
                .copy_from_slice(&(bytes as u32).to_le_bytes());
            mod_info.extend_from_slice(name.as_bytes());
            mod_info.push(0);
            mod_info.extend_from_slice(name.as_bytes());
            mod_info.push(0);
            while (mod_info.len() - start) % 4 != 0 {
                mod_info.push(0);
            }
        }
        let mut dbi = vec![0u8; 64];
        dbi[24..28].copy_from_slice(&(mod_info.len() as i32).to_le_bytes());
        dbi.extend_from_slice(&mod_info);

        let pdb = make_msf7_pdb(&[Vec::new(), Vec::new(), Vec::new(), dbi, ipi, slime_mod, c_mod]);
        let rep = inspect_codeview_bytes(&pdb, "dev", false).expect("parse pdb");
        assert_eq!(rep.entries.len(), 1);
        assert_eq!(rep.entries[0].func_name, "inner_fn");
        assert_eq!(rep.entries[0].var_name, "v");
        assert_eq!(rep.entries[0].visibility.kind_str(), "in_register");
    }

    #[test]
    fn malformed_and_truncated_pdb_and_coff_fail_without_panic() {
        let mut bad_dir = vec![0u8; 512];
        bad_dir[0..32].copy_from_slice(MSF_MAGIC);
        bad_dir[32..36].copy_from_slice(&512u32.to_le_bytes());
        bad_dir[40..44].copy_from_slice(&1u32.to_le_bytes());
        bad_dir[44..48].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(inspect_codeview_bytes(&bad_dir, "release", true).is_err());

        let mut bad_block = vec![0u8; 512];
        bad_block[0..32].copy_from_slice(MSF_MAGIC);
        bad_block[32..36].copy_from_slice(&123u32.to_le_bytes());
        assert!(inspect_codeview_bytes(&bad_block, "release", true).is_err());

        // Stream claiming size > file len must be rejected (amplification guard).
        let mut dir = Vec::new();
        dir.extend_from_slice(&1u32.to_le_bytes());
        dir.extend_from_slice(&((512 * 100) as u32).to_le_bytes());
        let mut amp_pdb = vec![0u8; 512 * 3];
        amp_pdb[0..32].copy_from_slice(MSF_MAGIC);
        amp_pdb[32..36].copy_from_slice(&512u32.to_le_bytes());
        amp_pdb[40..44].copy_from_slice(&3u32.to_le_bytes());
        amp_pdb[44..48].copy_from_slice(&(dir.len() as u32).to_le_bytes());
        amp_pdb[52..56].copy_from_slice(&1u32.to_le_bytes());
        amp_pdb[512..516].copy_from_slice(&2u32.to_le_bytes());
        amp_pdb[1024..1024 + dir.len()].copy_from_slice(&dir);
        assert!(inspect_codeview_bytes(&amp_pdb, "release", true).is_err());

        // Record len < 2 and truncated subsection must return Err cleanly.
        let bad_sym = [1u8, 0, 0, 0];
        let bad_coff = make_coff_with_symbols(&[], &bad_sym);
        assert!(inspect_codeview_bytes(&bad_coff, "release", true).is_err());

        // `type_idx = u32::MAX` wrap guard in `parse_cv_func_ids`.
        let mut fid_rec = Vec::new();
        let mut p = vec![0u8; 8];
        p.extend_from_slice(b"edge\0");
        push_rec(&mut fid_rec, LF_FUNC_ID, &p);
        let fids = parse_cv_func_ids(&fid_rec, u32::MAX).expect("no overflow");
        assert_eq!(fids.get(&u32::MAX).map(String::as_str), Some("edge"));
    }

    #[test]
    fn r2_fixes_dedup_budget_o1_scopes_fail_closed_compile3_and_empty_ranges() {
        // 1. Duplicate ModInfo targeting the same stream is parsed once, and cumulative
        // reads across distinct streams aliasing one block fail past 4x file size.
        let mut mod_sym = CV_SIGNATURE_C13.to_le_bytes().to_vec();
        push_rec(&mut mod_sym, S_COMPILE3, &make_compile3("Slime"));
        push_rec(&mut mod_sym, S_GPROC32, &make_proc("f"));
        push_rec(&mut mod_sym, S_LOCAL, &make_local("x", LOCAL_FLAG_IS_PARAM));
        let mut reg_ok = vec![0u8; 12];
        reg_ok[0..2].copy_from_slice(&0x14Au16.to_le_bytes());
        reg_ok[10..12].copy_from_slice(&4u16.to_le_bytes());
        push_rec(&mut mod_sym, S_DEFRANGE_REGISTER, &reg_ok);
        push_rec(&mut mod_sym, S_END, &[]);
        let mut dup_mi = Vec::new();
        for _ in 0..2 {
            let start = dup_mi.len();
            dup_mi.extend_from_slice(&[0u8; 64]);
            dup_mi[start + 34..start + 36].copy_from_slice(&5u16.to_le_bytes());
            dup_mi[start + 36..start + 40].copy_from_slice(&(mod_sym.len() as u32).to_le_bytes());
            dup_mi.extend_from_slice(b"a.obj\0a.obj\0");
        }
        let mut dbi = vec![0u8; 64];
        dbi[24..28].copy_from_slice(&(dup_mi.len() as i32).to_le_bytes());
        dbi.extend_from_slice(&dup_mi);
        let dup_pdb = make_msf7_pdb(&[Vec::new(), Vec::new(), Vec::new(), dbi, Vec::new(), mod_sym]);
        let dup_rep = inspect_codeview_bytes(&dup_pdb, "release", true).expect("dup mod_stream");
        assert_eq!(dup_rep.entries.len(), 1);

        // 11 distinct streams each claiming file-sized length aliasing block 0 must trip budget.
        let file_bytes = 512usize * 6;
        let mut budget_mi = Vec::new();
        for idx in 5u16..16u16 {
            let start = budget_mi.len();
            budget_mi.extend_from_slice(&[0u8; 64]);
            budget_mi[start + 34..start + 36].copy_from_slice(&idx.to_le_bytes());
            budget_mi[start + 36..start + 40].copy_from_slice(&(file_bytes as u32).to_le_bytes());
            budget_mi.extend_from_slice(b"x\0x\0");
        }
        let mut b_dbi = vec![0u8; 64];
        b_dbi[24..28].copy_from_slice(&(budget_mi.len() as i32).to_le_bytes());
        b_dbi.extend_from_slice(&budget_mi);
        let dbi_blocks = b_dbi.len().div_ceil(512);
        let stream_blocks = file_bytes.div_ceil(512);
        let mut real_dir = Vec::new();
        let n_streams = 16u32;
        real_dir.extend_from_slice(&n_streams.to_le_bytes());
        for i in 0..n_streams {
            let sz = match i {
                3 => b_dbi.len() as u32,
                5..=15 => file_bytes as u32,
                _ => 0,
            };
            real_dir.extend_from_slice(&sz.to_le_bytes());
        }
        for i in 0..n_streams {
            match i {
                3 => {
                    for b in 0..dbi_blocks {
                        real_dir.extend_from_slice(&(3u32 + b as u32).to_le_bytes());
                    }
                }
                5..=15 => {
                    for _ in 0..stream_blocks {
                        real_dir.extend_from_slice(&0u32.to_le_bytes());
                    }
                }
                _ => {}
            }
        }
        let mut amp = vec![0u8; file_bytes];
        amp[0..32].copy_from_slice(MSF_MAGIC);
        amp[32..36].copy_from_slice(&512u32.to_le_bytes());
        amp[40..44].copy_from_slice(&((file_bytes / 512) as u32).to_le_bytes());
        amp[44..48].copy_from_slice(&(real_dir.len() as u32).to_le_bytes());
        amp[52..56].copy_from_slice(&1u32.to_le_bytes());
        amp[512..516].copy_from_slice(&2u32.to_le_bytes());
        amp[1024..1024 + real_dir.len()].copy_from_slice(&real_dir);
        amp[1536..1536 + b_dbi.len()].copy_from_slice(&b_dbi);
        let amp_err = inspect_codeview_bytes(&amp, "release", true)
            .expect_err("aliased streams must trip cumulative budget");
        assert!(amp_err.contains("budget"), "unexpected error: {amp_err}");

        // 2. Deep S_BLOCK32 nesting must stay O(1) per S_LOCAL.
        let mut deep = Vec::new();
        push_rec(&mut deep, S_COMPILE3, &make_compile3("Slime"));
        push_rec(&mut deep, S_GPROC32_ID, &make_proc("deep"));
        for _ in 0..40_000 {
            push_rec(&mut deep, S_BLOCK32, &[]);
        }
        for _ in 0..5_000 {
            push_rec(&mut deep, S_LOCAL, &make_local("v", 0));
        }
        for _ in 0..40_000 {
            push_rec(&mut deep, S_END, &[]);
        }
        push_rec(&mut deep, S_PROC_ID_END, &[]);
        let deep_rep = inspect_codeview_bytes(&make_coff_with_symbols(&[], &deep), "release", true)
            .expect("deep blocks");
        assert_eq!(deep_rep.entries.len(), 5_000);

        // 3. Non-UTF8 S_COMPILE3 after Slime must fail closed.
        let mut bad_c3 = vec![0u8; 22];
        bad_c3.extend_from_slice(b"clang\xff\0");
        let mut fc = Vec::new();
        push_rec(&mut fc, S_COMPILE3, &make_compile3("Slime"));
        push_rec(&mut fc, S_COMPILE3, &bad_c3);
        push_rec(&mut fc, S_GPROC32_ID, &make_proc("shim"));
        push_rec(&mut fc, S_LOCAL, &make_local("secret", 0));
        push_rec(&mut fc, S_DEFRANGE_REGISTER, &reg_ok);
        push_rec(&mut fc, S_PROC_ID_END, &[]);
        let fc_rep = inspect_codeview_bytes(&make_coff_with_symbols(&[], &fc), "release", true)
            .expect("non-utf8 compile3");
        assert_eq!(fc_rep.entries.len(), 0);

        // 4. cbRange == 0 defranges and LOCAL_FLAG_IS_OPTIMIZED_OUT stay optimized_out.
        let mut er = Vec::new();
        push_rec(&mut er, S_COMPILE3, &make_compile3("Slime"));
        push_rec(&mut er, S_GPROC32_ID, &make_proc("ranges"));
        push_rec(&mut er, S_LOCAL, &make_local("r0", 0));
        let mut z_reg = vec![0u8; 12];
        z_reg[0..2].copy_from_slice(&0x14Au16.to_le_bytes());
        push_rec(&mut er, S_DEFRANGE_REGISTER, &z_reg);
        push_rec(&mut er, S_LOCAL, &make_local("sf0", 0));
        let mut z_sf = vec![0u8; 16];
        z_sf[0..2].copy_from_slice(&0x14Au16.to_le_bytes());
        push_rec(&mut er, S_DEFRANGE_SUBFIELD_REGISTER, &z_sf);
        push_rec(&mut er, S_LOCAL, &make_local("fp0", 0));
        let mut z_fp = vec![0u8; 12];
        z_fp[0..4].copy_from_slice(&(-8i32).to_le_bytes());
        push_rec(&mut er, S_DEFRANGE_FRAMEPOINTER_REL, &z_fp);
        push_rec(&mut er, S_LOCAL, &make_local("rr0", 0));
        let mut z_rr = vec![0u8; 16];
        z_rr[0..2].copy_from_slice(&0x14Fu16.to_le_bytes());
        z_rr[4..8].copy_from_slice(&16i32.to_le_bytes());
        push_rec(&mut er, S_DEFRANGE_REGISTER_REL, &z_rr);
        push_rec(&mut er, S_LOCAL, &make_local("opt_flag", LOCAL_FLAG_IS_OPTIMIZED_OUT));
        push_rec(&mut er, S_DEFRANGE_REGISTER, &reg_ok);
        push_rec(&mut er, S_PROC_ID_END, &[]);
        let er_rep = inspect_codeview_bytes(&make_coff_with_symbols(&[], &er), "release", true)
            .expect("empty ranges");
        assert_eq!(er_rep.entries.len(), 5);
        assert_eq!(er_rep.recoverable_count(), 0);
        assert_eq!(er_rep.explained_optimized_out_count(), 5);
    }
}
