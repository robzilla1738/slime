//! Offline symbol information for stripped Wasm. Never part of the module.
use slime_interop::WasmSizeReport;
use slime_pkg::sha256_hex;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{fs, io};

const MAGIC: &str = "slime-wasm-symbols-v1";

fn sidecar(module: &Path) -> PathBuf {
    let mut path = module.as_os_str().to_owned();
    path.push(".sym");
    PathBuf::from(path)
}

/// Store CODE-relative offsets, lengths including the prefix, and linker names.
/// An ambiguous alias cannot establish unique ownership of a shared body.
pub fn write_wasm_symbols<'a>(
    path: &Path,
    symbols: impl Iterator<Item = (u64, u64, &'a str)>,
) -> io::Result<PathBuf> {
    let mut unique = BTreeMap::new();
    for (offset, bytes, name) in symbols {
        let row = Some((bytes, name));
        let previous = unique.entry(offset).or_insert(row);
        if *previous != row {
            *previous = None;
        }
    }
    let mut rows = String::new();
    for (offset, row) in unique {
        if let Some((bytes, name)) = row {
            writeln!(rows, "{offset}\t{bytes}\t{name}").expect("write into string");
        }
    }
    let artifact = sha256_hex(&fs::read(path)?);
    let checksum = sha256_hex(rows.as_bytes());
    let output = sidecar(path);
    fs::write(&output, format!("{MAGIC}\t{artifact}\t{checksum}\n{rows}"))?;
    Ok(output)
}

pub(super) fn resolve(
    path: &Path,
    bytes: &[u8],
    report: &mut WasmSizeReport,
) -> Result<(), String> {
    let input = sidecar(path);
    let data = match fs::read_to_string(&input) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {e}", input.display())),
    };
    apply(&data, bytes, report).map_err(|e| format!("{}: {e}", input.display()))
}

fn apply(data: &str, bytes: &[u8], report: &mut WasmSizeReport) -> Result<(), &'static str> {
    let invalid = "invalid Wasm symbol map";
    let (header, rows) = data.split_once('\n').ok_or(invalid)?;
    let mut fields = header.split('\t');
    if fields.next() != Some(MAGIC) {
        return Err(invalid);
    }
    if fields.next() != Some(&sha256_hex(bytes)) {
        return Err("stale Wasm symbol map: module digest mismatch");
    }
    if fields.next() != Some(&sha256_hex(rows.as_bytes())) || fields.next().is_some() {
        return Err("Wasm symbol map checksum mismatch");
    }

    // The binary, never the map, defines body boundaries, lengths and indices.
    let mut bodies: BTreeMap<_, _> = report
        .functions
        .iter_mut()
        .map(|f| (f.code_offset, f))
        .collect();
    for line in rows.lines() {
        let mut fields = line.split('\t');
        let offset: usize = fields.next().ok_or(invalid)?.parse().map_err(|_| invalid)?;
        let bytes: usize = fields.next().ok_or(invalid)?.parse().map_err(|_| invalid)?;
        let name = fields.next().ok_or(invalid)?;
        let body = bodies
            .remove(&offset)
            .ok_or("unknown or duplicate Wasm body offset")?;
        if bytes != body.total_bytes
            || fields.next().is_some()
            || name.is_empty()
            || name.contains(char::is_control)
        {
            return Err(invalid);
        }
        body.name.get_or_insert_with(|| name.to_owned());
    }
    Ok(())
}
