//! Reuse only the Wasm backend. Every invocation still lowers the program,
//! generates LLVM IR, assembles the public files and checks current budgets.
use super::{BuildOutput, CodegenOptions, Json, Key};
use slime_llvm::driver::{compile_wasm_with_symbols, WasmLinkSymbol};
use std::fs::{self, File};
use std::hash::Hash;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(crate) struct WasmBackend {
    slot: Option<PathBuf>,
    pending: Option<PathBuf>,
    pub status: &'static str,
}

impl WasmBackend {
    pub fn new(output: Option<&BuildOutput>, stem: &str) -> Self {
        Self {
            slot: output.map(|o| {
                o.root()
                    .join(".slime-native")
                    .join(format!("{stem}.wasm-reuse"))
            }),
            pending: None,
            status: "bypass",
        }
    }

    pub fn compile(
        &mut self,
        ir: &str,
        path: &Path,
        opts: &CodegenOptions,
    ) -> Result<Vec<WasmLinkSymbol>, String> {
        let cache = self
            .slot
            .as_ref()
            .and_then(|slot| backend_key(ir, opts).ok().map(|key| (slot, key)));
        if let Some((slot, key)) = &cache {
            if let Some(symbols) = restore(slot, key, path).map_err(|e| e.to_string())? {
                self.status = "hit";
                return Ok(symbols);
            }
            self.status = "miss";
        }
        let mut symbols = Vec::new();
        compile_wasm_with_symbols(ir, path, opts, opts.simd128, Some(&mut symbols))
            .map_err(|e| e.to_string())?;
        if let Some((_, key)) = cache {
            // Capture unmodified debug data before web_map strips it.
            let temp = path.with_extension("wasm-reuse");
            match save(&temp, &key, path, &symbols) {
                Ok(()) => self.pending = Some(temp),
                Err(e) => eprintln!("warning: cannot stage Wasm reuse record: {e}"),
            }
        }
        Ok(symbols)
    }

    // Called after publication, while still holding the output writer lock.
    pub fn commit(&self) {
        if let (Some(temp), Some(slot)) = (&self.pending, &self.slot) {
            if let Err(e) = fs::rename(temp, slot) {
                eprintln!("warning: cannot save Wasm reuse record: {e}");
            }
        }
    }
}

fn backend_key(ir: &str, opts: &CodegenOptions) -> io::Result<blake3::Hash> {
    let mut key = Key::compiler("slime-wasm-v1")?;
    // A versioned driver may run wasm-ld-23 even when -print-prog-name
    // reports wasm-ld. Ask the actual driver to plan a link without running it.
    let mut driver = slime_llvm::compiler::command("clang").map_err(io::Error::other)?;
    driver.args([
        "--target=wasm32-unknown-unknown",
        "-mcpu=generic",
        "-nostdlib",
        "-Wl,--no-entry",
    ]);
    if opts.simd128 {
        driver.arg("-msimd128");
    }
    // Supply a linker-only argument so Clang plans one link without looking
    // for a host input file. In particular, Windows has no /dev/null.
    let plan = driver
        .args(["-###", "-Wl,slime-link-input.o", "-o", "check.wasm"])
        .output()?;
    let raw = std::str::from_utf8(&plan.stderr).map_err(io::Error::other)?;
    let selected = planned_linker(raw)?;
    if !plan.status.success() || !Path::new(&selected).is_absolute() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    raw.hash(&mut key);
    key.tool(&selected)?;
    format!("{opts:?}").hash(&mut key);
    ir.hash(&mut key);
    Ok(key.0.finalize())
}

fn planned_linker(raw: &str) -> io::Result<String> {
    let mut commands = raw.lines().filter(|l| l.starts_with(' '));
    let selected = commands
        .next()
        .and_then(|line| line.trim_start().strip_prefix('"'))
        .and_then(|line| line.split_once(r#"" "-m" "wasm32" "#))
        .map(|(path, _)| path)
        .ok_or(io::ErrorKind::Unsupported)?;
    if commands.next().is_some() || selected.contains('"') {
        return Err(io::ErrorKind::Unsupported.into());
    }
    // Clang doubles literal backslashes inside quoted arguments. Reject
    // unknown escapes so the key cannot hash a different linker.
    let mut path = String::with_capacity(selected.len());
    let mut chars = selected.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.next() != Some('\\') {
            return Err(io::ErrorKind::Unsupported.into());
        }
        path.push(ch);
    }
    Ok(path)
}

fn save(
    temp: &Path,
    key: &blake3::Hash,
    module: &Path,
    symbols: &[WasmLinkSymbol],
) -> io::Result<()> {
    let rows = symbols
        .iter()
        .map(|s| {
            Json::Array(vec![
                Json::Number(s.offset as f64),
                Json::Number(s.bytes as f64),
                Json::String(s.name.clone()),
            ])
        })
        .collect();
    let meta = Json::Array(rows).to_json_string();
    let mut payload = (meta.len() as u64).to_le_bytes().to_vec();
    payload.extend_from_slice(meta.as_bytes());
    io::Read::read_to_end(&mut File::open(module)?, &mut payload)?;
    let mut file = File::create_new(temp)?;
    file.write_all(blake3::keyed_hash(key.as_bytes(), &payload).as_bytes())?;
    file.write_all(&payload)
}

fn decode<'a>(record: &'a [u8], key: &blake3::Hash) -> Option<(&'a [u8], Vec<WasmLinkSymbol>)> {
    let (seal, payload) = record.split_at_checked(32)?;
    if seal != blake3::keyed_hash(key.as_bytes(), payload).as_bytes() {
        return None;
    }
    let (len, rest) = payload.split_at_checked(8)?;
    let len = usize::try_from(u64::from_le_bytes(len.try_into().ok()?)).ok()?;
    let (meta, module) = rest.split_at_checked(len)?;
    if !module.starts_with(b"\0asm") {
        return None;
    }
    let rows = slime_lsp::json::parse_json(std::str::from_utf8(meta).ok()?).ok()?;
    let symbols = rows
        .as_array()?
        .iter()
        .map(|row| {
            let [offset, bytes, name] = row.as_array()? else {
                return None;
            };
            Some(WasmLinkSymbol {
                offset: offset.as_u64()?,
                bytes: bytes.as_u64()?,
                name: name.as_str()?.to_owned(),
            })
        })
        .collect::<Option<_>>()?;
    Some((module, symbols))
}

fn restore(
    slot: &Path,
    key: &blake3::Hash,
    path: &Path,
) -> io::Result<Option<Vec<WasmLinkSymbol>>> {
    if !slot.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Ok(None);
    }
    let mut read_opts = File::options();
    read_opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        read_opts.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let mut record = Vec::new();
    let Ok(mut src) = read_opts.open(slot) else {
        return Ok(None);
    };
    if io::Read::read_to_end(&mut src, &mut record).is_err() {
        return Ok(None);
    }
    let Some((bytes, symbols)) = decode(&record, key) else {
        return Ok(None);
    };
    let tmp = super::units::unique_tmp_path(path);
    let mut file = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Match LLD's executable output and respect the current umask.
        file.mode(0o777);
    }
    let result = (|| {
        let mut out = file.write(true).create_new(true).open(&tmp)?;
        out.write_all(bytes)?;
        drop(out);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    Ok(Some(symbols))
}

#[cfg(test)]
mod tests {
    use super::planned_linker;

    #[test]
    fn clang_plan_preserves_windows_linker_path() {
        let plan =
            r#" "C:\\Program Files\\LLVM\\bin\\wasm-ld.exe" "-m" "wasm32" "-o" "check.wasm""#;
        assert_eq!(
            planned_linker(plan).expect("decode Windows Clang linker plan"),
            r"C:\Program Files\LLVM\bin\wasm-ld.exe"
        );
    }

    #[test]
    fn clang_plan_requires_one_unambiguous_wasm_link() {
        let plan = r#" "/llvm/bin/wasm-ld-23" "-m" "wasm32" "-o" "check.wasm""#;
        assert_eq!(
            planned_linker(plan).expect("read versioned Unix linker"),
            "/llvm/bin/wasm-ld-23"
        );
        assert!(planned_linker(&format!("{plan}\n{plan}")).is_err());
        assert!(planned_linker(&plan.replace("wasm32", "wasm64")).is_err());
        assert!(planned_linker(&plan.replace("/llvm", r"/a\b")).is_err());
        assert!(planned_linker(&plan.replace("/llvm", "/a\"b")).is_err());
    }
}
