//! Turn linked debug data into sidecars without counting it as shipping code.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::commands::json_escape;
use crate::native_output::BuildOutput;
use gimli::{
    AttributeValue, ColumnType, DebugLine, DebugLineOffset, EndianSlice, LittleEndian, Reader,
};

fn file_bytes(path: &Path) -> std::io::Result<u64> {
    if path.is_file() {
        return Ok(path.metadata()?.len());
    }
    fs::read_dir(path)?.try_fold(0u64, |total, entry| Ok(total + file_bytes(&entry?.path())?))
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let result = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if result.status.success() {
        return Ok(());
    }
    Err(format!(
        "{cmd:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    ))
}

// dsymutil records the link destination independently of Clang's DWARF
// prefix map. Remove only the generated directory component so quoted
// filenames, escaped user paths and all relocation entries stay intact.
fn relocate_bundle(symbols: &Path, output: &BuildOutput) -> std::io::Result<()> {
    let dirs = symbols.join("Contents/Resources/Relocations");
    let arches = match fs::read_dir(dirs) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let stage = output
        .path()
        .strip_prefix(output.root())
        .map_err(std::io::Error::other)?;
    let component = format!("{}/", stage.display());
    for arch in arches {
        for file in fs::read_dir(arch?.path())? {
            let path = file?.path();
            if path.extension().is_some_and(|ext| ext == "yml") {
                let text = fs::read_to_string(&path)?;
                if text.contains(&component) {
                    fs::write(path, text.replace(&component, ""))?;
                }
            }
        }
    }
    Ok(())
}

fn is_pe_coff(path: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 2];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && magic == *b"MZ"
}

/// A Mach-O object has no final addresses or executable UUID. Keep a
/// linkable copy with DWARF so the client's linker can produce a debug map.
/// Stripping happens before archiving, just as for the ELF object path.
pub fn split_object_symbols(
    output: &BuildOutput,
    path: &Path,
    artifacts: &mut Vec<String>,
) -> Result<u64, String> {
    if cfg!(target_os = "macos") {
        let symbols = path.with_extension("o.debug");
        let bytes = fs::copy(path, &symbols)
            .map_err(|e| format!("cannot preserve {}: {e}", symbols.display()))?;
        run(Command::new("/usr/bin/strip").arg("-S").arg(path))?;
        artifacts.push(symbols.display().to_string());
        return Ok(bytes);
    }
    if cfg!(target_os = "windows") {
        // COFF objects carry embedded debug sections until linked; keep an
        // unstripped copy and strip debug info without ELF `--add-gnu-debuglink`.
        let symbols = path.with_extension("o.debug");
        let bytes = fs::copy(path, &symbols)
            .map_err(|e| format!("cannot preserve {}: {e}", symbols.display()))?;
        run(Command::new("llvm-strip").arg("--strip-debug").arg(path))?;
        artifacts.push(symbols.display().to_string());
        return Ok(bytes);
    }
    split_symbols(output, path, artifacts)
}

pub fn split_symbols(
    output: &BuildOutput,
    path: &Path,
    artifacts: &mut Vec<String>,
) -> Result<u64, String> {
    let sidecar = if cfg!(target_os = "windows") || is_pe_coff(path) {
        // PE/COFF executables emit a sibling `.pdb` sidecar when linked with `/DEBUG`.
        // Check before host-OS branches because neither macOS dsymutil nor ELF objcopy applies.
        let symbols = path.with_extension("pdb");
        if !symbols.is_file() {
            return Err(format!(
                "missing {}. On Windows PE/COFF use --debug with a linked CodeView/PDB executable",
                symbols.display()
            ));
        }
        symbols
    } else if cfg!(target_os = "macos") {
        // Clang invokes dsymutil while its temporary object files still exist.
        let symbols = PathBuf::from(format!("{}.dSYM", path.display()));
        if !symbols.is_dir() {
            return Err(format!(
                "missing {}. On macOS use --debug with a linked executable and dsymutil",
                symbols.display()
            ));
        }
        relocate_bundle(&symbols, output)
            .map_err(|e| format!("cannot relocate {}: {e}", symbols.display()))?;
        run(Command::new("/usr/bin/strip").arg("-S").arg(path))?;
        symbols
    } else {
        let symbols = PathBuf::from(format!("{}.debug", path.display()));
        let tool = if Command::new("llvm-objcopy")
            .arg("--version")
            .output()
            .is_ok()
        {
            "llvm-objcopy"
        } else {
            "objcopy"
        };
        run(Command::new(tool)
            .arg("--only-keep-debug")
            .arg(path)
            .arg(&symbols))?;
        run(Command::new(tool)
            .arg("--strip-debug")
            .arg(format!("--add-gnu-debuglink={}", symbols.display()))
            .arg(path))?;
        symbols
    };
    let bytes = file_bytes(&sidecar).map_err(|e| e.to_string())?;
    artifacts.push(sidecar.display().to_string());
    Ok(bytes)
}

type Slice<'a> = EndianSlice<'a, LittleEndian>;

/// Code offsets in linked DWARF are relative to the code section payload.
/// Browser trap frames use absolute offsets in the final stripped file.
fn extract(wasm: &[u8]) -> gimli::Result<(Vec<u8>, &[u8], usize)> {
    let mut reader = Slice::new(wasm, LittleEndian);
    let mut stripped = reader.split(8)?.slice().to_vec();
    let mut lines = &[][..];
    let mut code_offset = 0;
    while !reader.is_empty() {
        let start = wasm.len() - reader.len();
        let id = reader.read_u8()?;
        let len = reader.read_uleb128_u32()? as usize;
        let mut body = reader.split(len)?;
        if id == 0 {
            let n = body.read_uleb128_u32()? as usize;
            let name = body.split(n)?.slice();
            if name == b".debug_line" {
                lines = body.slice();
            }
            if name.starts_with(b".debug_")
                || matches!(name, b"name" | b"producers" | b"target_features")
            {
                continue;
            }
        }
        let end = wasm.len() - reader.len();
        if id == 10 {
            code_offset = stripped.len() + end - start - len;
        }
        stripped.extend_from_slice(&wasm[start..end]);
    }
    Ok((stripped, lines, code_offset))
}

fn text(value: AttributeValue<Slice<'_>>) -> Option<String> {
    if let AttributeValue::String(s) = value {
        Some(String::from_utf8_lossy(s.slice()).into_owned())
    } else {
        None
    }
}

fn vlq(out: &mut String, delta: i64) {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut value = (delta.unsigned_abs() << 1) | u64::from(delta < 0);
    loop {
        let digit = (value & 31) as usize;
        value >>= 5;
        out.push(ALPHABET[if value == 0 { digit } else { digit | 32 }] as char);
        if value == 0 {
            break;
        }
    }
}

fn mappings(lines: &[u8], base: usize) -> Result<(Vec<String>, String), String> {
    let debug = DebugLine::new(lines, LittleEndian);
    let mut sources = Vec::new();
    let mut points = BTreeMap::new();
    let mut offset = 0;
    while offset < lines.len() {
        let program = debug
            .program(DebugLineOffset(offset), 4, None, None)
            .map_err(|e| e.to_string())?;
        let header = program.header();
        offset += header.unit_length() + usize::from(header.format().initial_length_size());
        let mut rows = program.rows();
        while let Some((header, row)) = rows.next_row().map_err(|e| e.to_string())? {
            let address = base as i64 + row.address() as i64;
            let Some(line) = row.line().filter(|_| !row.end_sequence()) else {
                points.entry(address).or_insert(None);
                continue;
            };
            let file = row.file(header).ok_or("missing DWARF file")?;
            let name = text(file.path_name()).ok_or("unsupported DWARF path encoding")?;
            let dir = file.directory(header).and_then(text).unwrap_or_default();
            let source = Path::new(&dir).join(name).to_string_lossy().into_owned();
            let index = sources
                .iter()
                .position(|s| s == &source)
                .unwrap_or_else(|| {
                    sources.push(source);
                    sources.len() - 1
                });
            let column = match row.column() {
                ColumnType::Column(n) => n.get() - 1,
                ColumnType::LeftEdge => 0,
            };
            points.insert(
                address,
                Some([index as i64, line.get() as i64 - 1, column as i64]),
            );
        }
    }
    if sources.is_empty() {
        return Err("no linked Slime source locations".into());
    }
    let mut out = String::new();
    let mut previous = [0i64; 3];
    let mut last = 0;
    for (address, point) in points {
        if !out.is_empty() {
            out.push(',');
        }
        vlq(&mut out, address - last);
        last = address;
        if let Some(position) = point {
            for (n, prev) in position.into_iter().zip(&mut previous) {
                vlq(&mut out, n - *prev);
                *prev = n;
            }
        }
    }
    Ok((sources, out))
}

fn write_length(out: &mut Vec<u8>, mut n: usize) {
    while n >= 128 {
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn link_source_map(wasm: &mut Vec<u8>, url: &str) {
    let mut section = Vec::new();
    for text in ["sourceMappingURL", url] {
        write_length(&mut section, text.len());
        section.extend_from_slice(text.as_bytes());
    }
    wasm.push(0);
    write_length(wasm, section.len());
    wasm.extend(section);
}

pub fn web_map(
    path: &Path,
    artifacts: &mut Vec<String>,
    dev_sources: Option<&slime_diagnostics::SourceMap>,
) -> Result<u64, String> {
    let wasm = fs::read(path).map_err(|e| e.to_string())?;
    let (mut stripped, lines, base) =
        extract(&wasm).map_err(|e| format!("invalid linked WebAssembly: {e}"))?;
    let (sources, data) = mappings(lines, base)?;
    let list = sources
        .iter()
        .map(|name| format!("\"{}\"", json_escape(name)))
        .collect::<Vec<_>>()
        .join(",");
    let file = json_escape(
        &path
            .file_name()
            .ok_or("missing wasm name")?
            .to_string_lossy(),
    );
    let mut embedded_sources = String::new();
    if let Some(files) = dev_sources {
        let text_by_path: BTreeMap<_, _> = files
            .files()
            .map(|source| {
                let path = Path::new(source.name());
                (
                    path.canonicalize().unwrap_or_else(|_| path.to_owned()),
                    source.source(),
                )
            })
            .collect();
        let contents = sources
            .iter()
            .map(|source| {
                text_by_path.get(Path::new(source)).map_or_else(
                    || "null".into(),
                    |text| format!("\"{}\"", json_escape(text)),
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        embedded_sources = format!(",\"sourcesContent\":[{contents}]");
        link_source_map(&mut stripped, &format!("{file}.map"));
    }
    let hash = slime_pkg::sha256_hex(&stripped);
    let map = format!("{{\"version\":3,\"file\":\"{file}\",\"sources\":[{list}]{embedded_sources},\"names\":[],\"mappings\":\"{data}\",\"x_slime_sha256\":\"{hash}\"}}\n");
    let sidecar = path.with_extension("wasm.map");
    fs::write(&sidecar, &map).map_err(|e| e.to_string())?;
    fs::write(path, stripped).map_err(|e| e.to_string())?;
    artifacts.push(sidecar.display().to_string());
    Ok(map.len() as u64)
}

/// Preserve file IDs while resolving package-relative diagnostic names to
/// the original source paths required by a debugger.
pub fn package_sources(
    sources: &slime_diagnostics::SourceMap,
    graph: &slime_pkg::PackageGraph,
) -> slime_diagnostics::SourceMap {
    let mut mapped = slime_diagnostics::SourceMap::new();
    for source in sources.files() {
        let path = source
            .name()
            .split_once('/')
            .and_then(|(package, relative)| {
                graph
                    .packages
                    .get(package)
                    .map(|pkg| pkg.root.join(relative))
            })
            .unwrap_or_else(|| source.name().into());
        mapped.add_file_with_id(source.id(), path.display().to_string(), source.source());
    }
    mapped
}

/// Extract an honest variable visibility report from an ELF64, Mach-O 64-bit
/// DWARF debug image/sidecar (via `gimli`), MSF v7 `.pdb`, or COFF `.o.debug`
/// CodeView object (zero extra dependencies).
pub fn inspect_dwarf_variables(
    binary_or_sidecar: &Path,
    profile: &str,
    is_optimized: bool,
) -> Result<slime_debug::VisibilityReport, String> {
    let target = resolve_dwarf_object(binary_or_sidecar);
    let data = fs::read(&target).map_err(|e| format!("read {}: {e}", target.display()))?;
    if crate::codeview::is_msf7_pdb(&data) || crate::codeview::is_coff_object(&data) {
        return crate::codeview::inspect_codeview_bytes(&data, profile, is_optimized);
    }
    let sections = extract_dwarf_sections(&data)?;
    let get = |name: &str| sections.get(name).map(Vec::as_slice).unwrap_or(&[]);

    let dwarf = gimli::Dwarf::load(|id| -> Result<EndianSlice<'_, LittleEndian>, gimli::Error> {
        let slice = match id {
            gimli::SectionId::DebugAbbrev => get(".debug_abbrev"),
            gimli::SectionId::DebugAddr => get(".debug_addr"),
            gimli::SectionId::DebugAranges => get(".debug_aranges"),
            gimli::SectionId::DebugInfo => get(".debug_info"),
            gimli::SectionId::DebugLine => get(".debug_line"),
            gimli::SectionId::DebugLineStr => get(".debug_line_str"),
            gimli::SectionId::DebugLoc => get(".debug_loc"),
            gimli::SectionId::DebugLocLists => get(".debug_loclists"),
            gimli::SectionId::DebugRanges => get(".debug_ranges"),
            gimli::SectionId::DebugRngLists => get(".debug_rnglists"),
            gimli::SectionId::DebugStr => get(".debug_str"),
            gimli::SectionId::DebugStrOffsets => get(".debug_str_offsets"),
            gimli::SectionId::DebugTypes => get(".debug_types"),
            _ => &[],
        };
        Ok(EndianSlice::new(slice, LittleEndian))
    })
    .map_err(|e| format!("load DWARF {}: {e}", target.display()))?;

    let mut records = Vec::new();
    let mut units = dwarf.units();
    while let Some(header) = units.next().map_err(|e| format!("DWARF unit: {e}"))? {
        let unit = dwarf.unit(header).map_err(|e| format!("DWARF unit body: {e}"))?;
        let mut tree = unit.entries_tree(None).map_err(|e| format!("DWARF tree: {e}"))?;
        if let Ok(root) = tree.root() {
            // Skip foreign C shim / runtime compile units (e.g., clang-compiled `nt.shim.c`).
            let producer = dwarf_entry_string(&dwarf, &unit, root.entry(), gimli::DW_AT_producer);
            if matches!(producer.as_deref(), Some(p) if !p.starts_with("Slime")) {
                continue;
            }
            walk_dwarf_tree(&dwarf, &unit, root, None, false, &mut records);
        }
    }
    Ok(slime_debug::report_from_dwarf(profile, is_optimized, &records))
}

fn dwarf_entry_string(
    dwarf: &gimli::Dwarf<EndianSlice<'_, LittleEndian>>,
    unit: &gimli::Unit<EndianSlice<'_, LittleEndian>>,
    entry: &gimli::DebuggingInformationEntry<EndianSlice<'_, LittleEndian>>,
    attr: gimli::DwAt,
) -> Option<String> {
    if let Some(val) = entry.attr_value(attr) {
        if let Ok(s) = dwarf.attr_string(unit, val) {
            return Some(s.to_string_lossy().into_owned());
        }
    }
    if let Some(AttributeValue::UnitRef(off)) = entry.attr_value(gimli::DW_AT_abstract_origin) {
        if let Ok(origin) = unit.entry(off) {
            if let Some(val) = origin.attr_value(attr) {
                if let Ok(s) = dwarf.attr_string(unit, val) {
                    return Some(s.to_string_lossy().into_owned());
                }
            }
        }
    }
    None
}

fn dwarf_entry_decl_line(
    unit: &gimli::Unit<EndianSlice<'_, LittleEndian>>,
    entry: &gimli::DebuggingInformationEntry<EndianSlice<'_, LittleEndian>>,
) -> u32 {
    if let Some(v) = entry.attr_value(gimli::DW_AT_decl_line).and_then(|v| v.udata_value()) {
        return v as u32;
    }
    if let Some(AttributeValue::UnitRef(off)) = entry.attr_value(gimli::DW_AT_abstract_origin) {
        if let Ok(origin) = unit.entry(off) {
            if let Some(v) = origin.attr_value(gimli::DW_AT_decl_line).and_then(|v| v.udata_value()) {
                return v as u32;
            }
        }
    }
    0
}

fn is_runtime_helper_name(name: &str) -> bool {
    name.starts_with("__slime_")
}

fn walk_dwarf_tree(
    dwarf: &gimli::Dwarf<EndianSlice<'_, LittleEndian>>,
    unit: &gimli::Unit<EndianSlice<'_, LittleEndian>>,
    node: gimli::EntriesTreeNode<'_, '_, EndianSlice<'_, LittleEndian>>,
    current_fn: Option<&str>,
    skip_runtime: bool,
    records: &mut Vec<slime_debug::DwarfVarRecord>,
) {
    let entry = node.entry();
    let tag = entry.tag();
    let next_fn_owned: Option<String>;
    let mut next_fn = current_fn;
    let mut next_skip = skip_runtime;

    match tag {
        gimli::DW_TAG_subprogram | gimli::DW_TAG_inlined_subroutine => {
            let linkage = dwarf_entry_string(dwarf, unit, entry, gimli::DW_AT_linkage_name);
            let name = dwarf_entry_string(dwarf, unit, entry, gimli::DW_AT_name);
            let is_rt = linkage.as_deref().is_some_and(is_runtime_helper_name)
                || name.as_deref().is_some_and(is_runtime_helper_name);
            let preferred = linkage
                .as_deref()
                .filter(|l| l.starts_with("__pkg_"))
                .map(str::to_owned)
                .or(name.clone())
                .or(linkage.clone());
            // Abstract inline subprograms carry no runtime locations; their variables
            // appear under concrete DW_TAG_inlined_subroutine DIEs via DW_AT_abstract_origin.
            let is_abstract_inline = tag == gimli::DW_TAG_subprogram
                && entry.attr_value(gimli::DW_AT_inline).is_some()
                && entry.attr_value(gimli::DW_AT_low_pc).is_none()
                && entry.attr_value(gimli::DW_AT_ranges).is_none();
            if is_rt || is_abstract_inline {
                next_skip = true;
                next_fn_owned = preferred;
                next_fn = next_fn_owned.as_deref();
            } else if tag == gimli::DW_TAG_subprogram {
                next_skip = false;
                next_fn_owned = preferred;
                next_fn = next_fn_owned.as_deref();
            } else {
                // Inlined subroutine: attribute child vars to the inlined callee when named.
                next_skip = false;
                if let Some(n) = preferred {
                    next_fn_owned = Some(n);
                    next_fn = next_fn_owned.as_deref();
                }
            }
        }
        gimli::DW_TAG_variable | gimli::DW_TAG_formal_parameter if !skip_runtime => {
            if let Some(var_name) = dwarf_entry_string(dwarf, unit, entry, gimli::DW_AT_name) {
                let is_param = tag == gimli::DW_TAG_formal_parameter;
                let decl_line = dwarf_entry_decl_line(unit, entry);
                let location_kind = classify_dwarf_location(dwarf, unit, entry);
                let func_name = current_fn.unwrap_or("").to_owned();
                if !is_runtime_helper_name(&func_name) && !is_runtime_helper_name(&var_name) {
                    records.push(slime_debug::DwarfVarRecord {
                        func_name,
                        var_name,
                        decl_line,
                        is_param,
                        location_kind,
                    });
                }
            }
        }
        _ => {}
    }

    let mut children = node.children();
    while let Ok(Some(child)) = children.next() {
        walk_dwarf_tree(dwarf, unit, child, next_fn, next_skip, records);
    }
}

fn classify_dwarf_expr(bytes: &[u8], tag: &str) -> slime_debug::DwarfLocationKind {
    if bytes.is_empty() {
        return slime_debug::DwarfLocationKind::Missing;
    }
    let op = bytes[0];
    if (0x50..=0x6f).contains(&op) {
        return slime_debug::DwarfLocationKind::Register(format!("reg{}", op - 0x50));
    }
    if op == 0x91 {
        return slime_debug::DwarfLocationKind::StackSlot(format!("fbreg({tag})"));
    }
    slime_debug::DwarfLocationKind::LiveExpr(format!("{tag}({}B)", bytes.len()))
}

fn classify_dwarf_location(
    dwarf: &gimli::Dwarf<EndianSlice<'_, LittleEndian>>,
    unit: &gimli::Unit<EndianSlice<'_, LittleEndian>>,
    entry: &gimli::DebuggingInformationEntry<EndianSlice<'_, LittleEndian>>,
) -> slime_debug::DwarfLocationKind {
    if let Some(cv) = entry.attr_value(gimli::DW_AT_const_value) {
        let s = match cv {
            AttributeValue::Data1(v) => v.to_string(),
            AttributeValue::Data2(v) => v.to_string(),
            AttributeValue::Data4(v) => v.to_string(),
            AttributeValue::Data8(v) => v.to_string(),
            AttributeValue::Sdata(v) => v.to_string(),
            AttributeValue::Udata(v) => v.to_string(),
            other => format!("{other:?}"),
        };
        return slime_debug::DwarfLocationKind::ConstValue(s);
    }
    if let Some(loc) = entry.attr_value(gimli::DW_AT_location) {
        match loc {
            AttributeValue::Exprloc(expr) => {
                return classify_dwarf_expr(expr.0.slice(), "exprloc");
            }
            AttributeValue::LocationListsRef(offset) => {
                if let Ok(mut iter) = dwarf.locations(unit, offset) {
                    while let Ok(Some(item)) = iter.next() {
                        let k = classify_dwarf_expr(item.data.0.slice(), "loclist");
                        if k != slime_debug::DwarfLocationKind::Missing {
                            return k;
                        }
                    }
                }
                return slime_debug::DwarfLocationKind::Missing;
            }
            AttributeValue::DebugLocListsIndex(idx) => {
                if let Ok(offset) = dwarf.locations_offset(unit, idx) {
                    if let Ok(mut iter) = dwarf.locations(unit, offset) {
                        while let Ok(Some(item)) = iter.next() {
                            let k = classify_dwarf_expr(item.data.0.slice(), "loclistx");
                            if k != slime_debug::DwarfLocationKind::Missing {
                                return k;
                            }
                        }
                    }
                }
                return slime_debug::DwarfLocationKind::Missing;
            }
            _ => return slime_debug::DwarfLocationKind::LiveExpr("dwarf-loc".to_owned()),
        }
    }
    slime_debug::DwarfLocationKind::Missing
}

fn resolve_dwarf_object(path: &Path) -> PathBuf {
    if path.is_dir() {
        let dwarf_dir = path.join("Contents/Resources/DWARF");
        if let Ok(mut entries) = fs::read_dir(dwarf_dir) {
            if let Some(Ok(first)) = entries.next() {
                return first.path();
            }
        }
    }
    path.to_owned()
}

fn extract_dwarf_sections(data: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    if data.starts_with(b"\x7fELF") {
        return parse_elf64_dwarf_sections(data);
    }
    if data.len() >= 4 && &data[..4] == b"\xcf\xfa\xed\xfe" {
        return parse_macho64_dwarf_sections(data);
    }
    Err("unsupported debug format (expected ELF64, Mach-O 64-bit LE, MSF v7 PDB, or COFF object)".to_owned())
}

fn rd_u16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn rd_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd_u64(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn parse_elf64_dwarf_sections(data: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    if data.len() < 64 || data[4] != 2 || data[5] != 1 {
        return Err("expected little-endian ELF64".to_owned());
    }
    let e_shoff = rd_u64(data, 40).ok_or("short ELF header")? as usize;
    let e_shentsize = rd_u16(data, 58).ok_or("short ELF header")? as usize;
    let e_shnum = rd_u16(data, 60).ok_or("short ELF header")? as usize;
    let e_shstrndx = rd_u16(data, 62).ok_or("short ELF header")? as usize;
    if e_shentsize < 64 || e_shstrndx >= e_shnum {
        return Err("invalid ELF section header table".to_owned());
    }
    let shstr_hdr = e_shoff
        .checked_add(e_shstrndx * e_shentsize)
        .ok_or("ELF section offset overflow")?;
    let shstr_off = rd_u64(data, shstr_hdr + 24).ok_or("bad shstrtab offset")? as usize;
    let shstr_sz = rd_u64(data, shstr_hdr + 32).ok_or("bad shstrtab size")? as usize;
    let shstr = data
        .get(shstr_off..shstr_off.saturating_add(shstr_sz))
        .ok_or("truncated ELF shstrtab")?;
    let mut out = BTreeMap::new();
    let mut section_names = Vec::with_capacity(e_shnum);
    for i in 0..e_shnum {
        let hdr = e_shoff.checked_add(i * e_shentsize).ok_or("ELF overflow")?;
        let sh_name = rd_u32(data, hdr).ok_or("bad sh_name")? as usize;
        let sh_type = rd_u32(data, hdr + 4).ok_or("bad sh_type")?;
        let sh_offset = rd_u64(data, hdr + 24).ok_or("bad sh_offset")? as usize;
        let sh_size = rd_u64(data, hdr + 32).ok_or("bad sh_size")? as usize;
        let name = shstr.get(sh_name..).map(|s| {
            let nul = s.iter().position(|&c| c == 0).unwrap_or(s.len());
            String::from_utf8_lossy(&s[..nul]).into_owned()
        });
        if let Some(ref n) = name {
            if sh_type != 8 && n.starts_with(".debug_") {
                if let Some(body) = data.get(sh_offset..sh_offset.saturating_add(sh_size)) {
                    out.insert(n.clone(), body.to_vec());
                }
            }
        }
        section_names.push(name);
    }
    apply_elf64_debug_relas(data, e_shoff, e_shentsize, e_shnum, &section_names, &mut out);
    Ok(out)
}

/// Applies section-relative `.rela.debug_*` addends targeting other `.debug_*`
/// sections so relocatable ELF64 `.o` / `.o.debug` sidecars resolve `DW_FORM_strp`
/// and `DW_FORM_sec_offset` entries instead of reading offset `0`.
fn apply_elf64_debug_relas(
    data: &[u8],
    e_shoff: usize,
    e_shentsize: usize,
    e_shnum: usize,
    section_names: &[Option<String>],
    out: &mut BTreeMap<String, Vec<u8>>,
) {
    let Some(e_machine) = rd_u16(data, 18) else {
        return;
    };
    let (r32_a, r32_b, r64) = match e_machine {
        62 => (10u32, 11u32, 1u32),    // x86_64: R_X86_64_32, 32S, 64
        183 => (258u32, 258u32, 257u32), // aarch64: R_AARCH64_ABS32, ABS64
        _ => return,
    };
    for i in 0..e_shnum {
        let Some(hdr) = e_shoff.checked_add(i.saturating_mul(e_shentsize)) else {
            continue;
        };
        let (Some(sh_type), Some(sh_off), Some(sh_sz), Some(sh_link), Some(sh_info), Some(sh_ent)) = (
            rd_u32(data, hdr + 4),
            rd_u64(data, hdr + 24).and_then(|v| usize::try_from(v).ok()),
            rd_u64(data, hdr + 32).and_then(|v| usize::try_from(v).ok()),
            rd_u32(data, hdr + 40).and_then(|v| usize::try_from(v).ok()),
            rd_u32(data, hdr + 44).and_then(|v| usize::try_from(v).ok()),
            rd_u64(data, hdr + 56).and_then(|v| usize::try_from(v).ok()),
        ) else {
            continue;
        };
        // SHT_RELA == 4
        if sh_type != 4 || sh_ent < 24 || sh_link >= e_shnum {
            continue;
        }
        let Some(Some(target_name)) = section_names.get(sh_info) else {
            continue;
        };
        if !target_name.starts_with(".debug_") {
            continue;
        }
        let Some(target_buf) = out.get_mut(target_name) else {
            continue;
        };
        let Some(sym_hdr) = e_shoff.checked_add(sh_link.saturating_mul(e_shentsize)) else {
            continue;
        };
        let (Some(sym_type), Some(sym_off), Some(sym_sz), Some(sym_ent)) = (
            rd_u32(data, sym_hdr + 4),
            rd_u64(data, sym_hdr + 24).and_then(|v| usize::try_from(v).ok()),
            rd_u64(data, sym_hdr + 32).and_then(|v| usize::try_from(v).ok()),
            rd_u64(data, sym_hdr + 56).and_then(|v| usize::try_from(v).ok()),
        ) else {
            continue;
        };
        if sym_type != 2 || sym_ent < 24 || sym_off.checked_add(sym_sz).is_none() {
            continue;
        }
        let mut roff = sh_off;
        let Some(rend) = sh_off.checked_add(sh_sz) else {
            continue;
        };
        while roff.checked_add(24).is_some_and(|end| end <= rend) {
            let (Some(raw_offset), Some(r_info), Some(r_addend)) = (
                rd_u64(data, roff),
                rd_u64(data, roff + 8),
                rd_u64(data, roff + 16).map(|v| v as i64),
            ) else {
                break;
            };
            let Some(next_roff) = roff.checked_add(sh_ent) else {
                break;
            };
            roff = next_roff;
            let Ok(r_offset) = usize::try_from(raw_offset) else {
                continue;
            };
            let r_type = (r_info & 0xffff_ffff) as u32;
            let Ok(sym_idx) = usize::try_from(r_info >> 32) else {
                continue;
            };
            let width = if r_type == r32_a || r_type == r32_b {
                4usize
            } else if r_type == r64 {
                8usize
            } else {
                continue;
            };
            let Some(s_pos) = sym_idx
                .checked_mul(sym_ent)
                .filter(|&p| p.checked_add(24).is_some_and(|end| end <= sym_sz))
            else {
                continue;
            };
            let Some(s_off) = sym_off.checked_add(s_pos) else {
                continue;
            };
            let (Some(&st_info), Some(st_shndx), Some(st_value)) = (
                data.get(s_off + 4),
                rd_u16(data, s_off + 6).map(usize::from),
                rd_u64(data, s_off + 8),
            ) else {
                continue;
            };
            // STT_SECTION == 3; patch only references into another `.debug_*` section.
            if (st_info & 0x0f) != 3 {
                continue;
            }
            let Some(Some(sym_sec_name)) = section_names.get(st_shndx) else {
                continue;
            };
            if !sym_sec_name.starts_with(".debug_") {
                continue;
            }
            let val = (st_value as i128).saturating_add(i128::from(r_addend));
            let Some(r_end) = r_offset.checked_add(width) else {
                continue;
            };
            let Some(dst) = target_buf.get_mut(r_offset..r_end) else {
                continue;
            };
            if width == 4 {
                let Ok(v32) = u32::try_from(val) else {
                    continue;
                };
                dst.copy_from_slice(&v32.to_le_bytes());
            } else {
                let Ok(v64) = u64::try_from(val) else {
                    continue;
                };
                dst.copy_from_slice(&v64.to_le_bytes());
            }
        }
    }
}

fn parse_macho64_dwarf_sections(data: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let ncmds = rd_u32(data, 16).ok_or("short Mach-O header")? as usize;
    let mut off = 32usize;
    let mut out = BTreeMap::new();
    for _ in 0..ncmds {
        let cmd = rd_u32(data, off).ok_or("truncated Mach-O load command")?;
        let cmdsize = rd_u32(data, off + 4).ok_or("truncated Mach-O cmdsize")? as usize;
        if cmdsize < 8 {
            return Err("invalid Mach-O cmdsize".to_owned());
        }
        if cmd == 0x19 && cmdsize >= 72 {
            let nsects = rd_u32(data, off + 64).ok_or("bad Mach-O nsects")? as usize;
            let mut s_off = off + 72;
            for _ in 0..nsects {
                let sect_bytes = data.get(s_off..s_off + 16).ok_or("bad Mach-O sectname")?;
                let seg_bytes = data.get(s_off + 16..s_off + 32).ok_or("bad Mach-O segname")?;
                let sect_end = sect_bytes.iter().position(|&c| c == 0).unwrap_or(16);
                let seg_end = seg_bytes.iter().position(|&c| c == 0).unwrap_or(16);
                let sect = String::from_utf8_lossy(&sect_bytes[..sect_end]);
                let seg = String::from_utf8_lossy(&seg_bytes[..seg_end]);
                let size = rd_u64(data, s_off + 40).ok_or("bad Mach-O sect size")? as usize;
                let file_off = rd_u32(data, s_off + 48).ok_or("bad Mach-O sect offset")? as usize;
                if seg == "__DWARF" && sect.starts_with("__debug_") {
                    let dot_name = format!(".{}", sect.trim_start_matches("__"));
                    if let Some(body) = data.get(file_off..file_off.saturating_add(size)) {
                        out.insert(dot_name, body.to_vec());
                    }
                }
                s_off += 80;
            }
        }
        off = off.checked_add(cmdsize).ok_or("Mach-O offset overflow")?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_output::{BuildOutput, Product};

    #[test]
    fn pe_coff_split_symbols_uses_real_pdb_and_never_runs_elf_objcopy() {
        let root = std::env::temp_dir().join(format!("slime_dbg_pe_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("mkdir");
        let output = BuildOutput::new(&root, Product::Executable).expect("output");
        let exe = output.path().join("app.exe");
        let pe_bytes = b"MZ\x90\x00fake-pe-image";
        fs::write(&exe, pe_bytes).expect("write exe");

        let mut artifacts = Vec::new();
        let err = split_symbols(&output, &exe, &mut artifacts)
            .expect_err("PE/COFF without .pdb must fail honestly");
        assert!(err.contains("app.pdb"), "unexpected error: {err}");
        assert!(artifacts.is_empty(), "must not record fake artifact: {artifacts:?}");
        assert!(!output.path().join("app.exe.debug").exists());
        assert!(!output.path().join("app.exe.dSYM").exists());
        assert_eq!(fs::read(&exe).expect("read exe"), pe_bytes);

        let pdb = output.path().join("app.pdb");
        let pdb_bytes = b"Microsoft C/C++ MSF 7.00\r\n";
        fs::write(&pdb, pdb_bytes).expect("write pdb");
        let bytes = split_symbols(&output, &exe, &mut artifacts).expect("existing .pdb");
        assert_eq!(bytes, pdb_bytes.len() as u64);
        assert_eq!(artifacts, vec![pdb.display().to_string()]);
        assert_eq!(fs::read(&exe).expect("exe untouched"), pe_bytes);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn elf64_debug_relas_patch_valid_offsets_and_reject_overflows() {
        fn build_elf(debug_info: &[u8], relas: &[(u64, u64, i64)], rela_ent: u64, sym_ent: u64) -> Vec<u8> {
            let shstr = b"\0.shstrtab\0.debug_str\0.debug_info\0.symtab\0.rela.debug_info\0";
            let mut img = vec![0u8; 64 + 6 * 64];
            img[0..4].copy_from_slice(b"\x7fELF");
            img[4] = 2; // ELFCLASS64
            img[5] = 1; // ELFDATA2LSB
            img[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
            img[40..48].copy_from_slice(&64u64.to_le_bytes()); // e_shoff
            img[58..60].copy_from_slice(&64u16.to_le_bytes()); // e_shentsize
            img[60..62].copy_from_slice(&6u16.to_le_bytes()); // e_shnum
            img[62..64].copy_from_slice(&1u16.to_le_bytes()); // e_shstrndx

            let shstr_off = img.len() as u64;
            img.extend_from_slice(shstr);
            let dbg_str_off = img.len() as u64;
            img.extend_from_slice(b"\0hello\0");
            let dbg_info_off = img.len() as u64;
            img.extend_from_slice(debug_info);
            let sym_off = img.len() as u64;
            img.extend_from_slice(&[0u8; 24]); // sym 0: null
            let mut sym1 = [0u8; 24]; // sym 1: STT_SECTION for .debug_str (sec 2)
            sym1[4] = 3;
            sym1[6..8].copy_from_slice(&2u16.to_le_bytes());
            img.extend_from_slice(&sym1);
            let sym_sz = img.len() as u64 - sym_off;
            let rela_off = img.len() as u64;
            for &(r_offset, r_info, r_addend) in relas {
                img.extend_from_slice(&r_offset.to_le_bytes());
                img.extend_from_slice(&r_info.to_le_bytes());
                img.extend_from_slice(&r_addend.to_le_bytes());
            }
            let rela_sz = img.len() as u64 - rela_off;

            let write_shdr = |buf: &mut [u8], idx: usize, name: u32, ty: u32, off: u64, sz: u64, link: u32, info: u32, ent: u64| {
                let b = 64 + idx * 64;
                buf[b..b + 4].copy_from_slice(&name.to_le_bytes());
                buf[b + 4..b + 8].copy_from_slice(&ty.to_le_bytes());
                buf[b + 24..b + 32].copy_from_slice(&off.to_le_bytes());
                buf[b + 32..b + 40].copy_from_slice(&sz.to_le_bytes());
                buf[b + 40..b + 44].copy_from_slice(&link.to_le_bytes());
                buf[b + 44..b + 48].copy_from_slice(&info.to_le_bytes());
                buf[b + 56..b + 64].copy_from_slice(&ent.to_le_bytes());
            };
            write_shdr(&mut img, 1, 1, 3, shstr_off, shstr.len() as u64, 0, 0, 0);
            write_shdr(&mut img, 2, 11, 1, dbg_str_off, 7, 0, 0, 0);
            write_shdr(&mut img, 3, 22, 1, dbg_info_off, debug_info.len() as u64, 0, 0, 0);
            write_shdr(&mut img, 4, 34, 2, sym_off, sym_sz, 0, 1, sym_ent);
            write_shdr(&mut img, 5, 42, 4, rela_off, rela_sz, 4, 3, rela_ent);
            img
        }

        let mut init = Vec::new();
        init.extend_from_slice(&0u32.to_le_bytes());
        init.extend_from_slice(&0xaabb_ccddu32.to_le_bytes());
        init.extend_from_slice(&0x1122_3344u32.to_le_bytes());
        let r_x86_64_32 = (1u64 << 32) | 10u64;

        // Valid R_X86_64_32 patches offset 0; negative and >u32::MAX addends are skipped.
        let valid = build_elf(
            &init,
            &[
                (0, r_x86_64_32, 0x1234),
                (4, r_x86_64_32, -1),
                (8, r_x86_64_32, i64::from(u32::MAX) + 1),
            ],
            24,
            24,
        );
        let parsed = parse_elf64_dwarf_sections(&valid).expect("valid ELF");
        let info = parsed.get(".debug_info").expect(".debug_info");
        assert_eq!(&info[0..4], &0x1234u32.to_le_bytes());
        assert_eq!(&info[4..8], &0xaabb_ccddu32.to_le_bytes());
        assert_eq!(&info[8..12], &0x1122_3344u32.to_le_bytes());

        // Crafted sh_ent = u64::MAX must break without panic or infinite loop.
        let huge_rela_ent = build_elf(&init, &[(0, r_x86_64_32, 0x55)], u64::MAX, 24);
        let parsed_rela = parse_elf64_dwarf_sections(&huge_rela_ent).expect("huge sh_ent");
        assert_eq!(parsed_rela.get(".debug_info").expect(".debug_info").len(), 12);

        // Crafted sym_ent = u64::MAX - 10 with sym_idx = 1 must not wrap past sym_sz = 48 (or 24).
        let huge_sym_ent = build_elf(&init, &[(0, r_x86_64_32, 0x77)], 24, u64::MAX - 10);
        let parsed_sym = parse_elf64_dwarf_sections(&huge_sym_ent).expect("huge sym_ent");
        assert_eq!(
            &parsed_sym.get(".debug_info").expect(".debug_info")[0..4],
            &0u32.to_le_bytes()
        );
    }
}
