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

/// A Mach-O object has no final addresses or executable UUID. Keep a
/// linkable copy with DWARF so the client's linker can produce a debug map.
/// Stripping happens before archiving, just as for the ELF object path.
pub fn split_object_symbols(
    output: &BuildOutput,
    path: &Path,
    artifacts: &mut Vec<String>,
) -> Result<u64, String> {
    if !cfg!(target_os = "macos") {
        return split_symbols(output, path, artifacts);
    }
    let symbols = path.with_extension("o.debug");
    let bytes = fs::copy(path, &symbols)
        .map_err(|e| format!("cannot preserve {}: {e}", symbols.display()))?;
    run(Command::new("/usr/bin/strip").arg("-S").arg(path))?;
    artifacts.push(symbols.display().to_string());
    Ok(bytes)
}

pub fn split_symbols(
    output: &BuildOutput,
    path: &Path,
    artifacts: &mut Vec<String>,
) -> Result<u64, String> {
    let sidecar = if cfg!(target_os = "macos") {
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
