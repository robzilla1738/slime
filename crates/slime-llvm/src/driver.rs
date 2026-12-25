use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::emit::{CodegenError, CodegenOptions, Target, TrapMode};

#[derive(Clone, Debug)]
pub struct CompileArtifact {
    pub path: PathBuf,
    pub bytes: usize,
    /// Source retained for debugger frames in the generated entry and trap functions.
    pub debug_harness: Option<PathBuf>,
}

static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{}_{}_{}_{}", prefix, std::process::id(), nanos, seq));
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Compiles emitted LLVM IR to a native executable linked against a minimal trap shim
/// and an optional C driver `harness_c` (which can define `main` and call exported Slime functions).
pub fn compile_native(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
) -> Result<CompileArtifact, CodegenError> {
    if options.target != Target::Native {
        return Err(CodegenError::new("compile_native requires Target::Native"));
    }
    let tmp = unique_temp_dir("slime_native");
    let ll_path = tmp.join("module.ll");
    let debug = llvm_ir.contains("!llvm.dbg.cu = ");
    let shim_path = if debug {
        out_path.with_extension("shim.c")
    } else {
        tmp.join("shim.c")
    };
    fs::write(&ll_path, llvm_ir)
        .map_err(|e| CodegenError::new(format!("failed to write {}: {}", ll_path.display(), e)))?;

    let mut shim = String::new();
    if options.trap_mode == TrapMode::TrapCode {
        shim.push_str(
            "#include <stdlib.h>\n\
             #include <stdint.h>\n\
             void __slime_trap(int32_t code) { _Exit(100 + code); }\n",
        );
    }
    if let Some(h) = harness_c {
        shim.push('\n');
        shim.push_str(h);
        shim.push('\n');
    }
    let has_shim = !shim.is_empty();
    if has_shim {
        fs::write(&shim_path, shim).map_err(|e| {
            CodegenError::new(format!("failed to write {}: {}", shim_path.display(), e))
        })?;
    }

    let mut cmd = Command::new("clang");
    if debug { cmd.arg("-g"); }
    cmd.arg(options.opt_level.as_flag())
        .arg("-x")
        .arg("ir")
        .arg(&ll_path);
    if has_shim {
        cmd.arg("-x").arg("c").arg(&shim_path);
    }
    cmd.arg("-o").arg(out_path).arg("-lm");

    let output = cmd
        .output()
        .map_err(|e| CodegenError::new(format!("failed to invoke clang: {}", e)))?;
    let _ = fs::remove_dir_all(&tmp);
    if !output.status.success() {
        return Err(CodegenError::new(format!(
            "clang native build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let bytes = fs::metadata(out_path).map(|m| m.len() as usize).unwrap_or(0);
    Ok(CompileArtifact {
        path: out_path.to_path_buf(),
        bytes,
        debug_harness: (debug && has_shim).then_some(shim_path),
    })
}

/// Compiles emitted LLVM IR to a freestanding `wasm32-unknown-unknown` module
/// with zero libc, stripped and garbage-collected sections.
pub fn compile_wasm(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
) -> Result<CompileArtifact, CodegenError> {
    compile_wasm_with_simd(llvm_ir, out_path, options, false)
}

/// Permit LLVM to emit standard wasm SIMD128 operations. Relaxed SIMD and
/// fast-math stay disabled so the normal arithmetic contract still applies.
pub fn compile_wasm_with_simd(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    simd128: bool,
) -> Result<CompileArtifact, CodegenError> {
    compile_wasm_with_map(llvm_ir, out_path, options, simd128, None)
}

/// Capture symbol sizes from the same link that produces the shipped module.
/// Requesting a map does not retain names or alter stripping or optimization.
pub fn compile_wasm_with_map(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    simd128: bool,
    symbols: Option<&mut std::collections::BTreeMap<String, u64>>,
) -> Result<CompileArtifact, CodegenError> {
    let mut entries = Vec::new();
    let artifact = compile_wasm_with_symbols(
        llvm_ir, out_path, options, simd128, symbols.as_ref().map(|_| &mut entries),
    )?;
    if let Some(symbols) = symbols {
        symbols.extend(entries.into_iter().map(|entry| (entry.name, entry.bytes)));
    }
    Ok(artifact)
}

/// A linked function extent measured from the start of the CODE payload.
#[derive(Debug, PartialEq, Eq)]
pub struct WasmLinkSymbol {
    pub offset: u64,
    pub bytes: u64,
    pub name: String,
}

/// Retain individual extents, including distinct bodies sharing a symbol name.
pub fn compile_wasm_with_symbols(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    simd128: bool,
    symbols: Option<&mut Vec<WasmLinkSymbol>>,
) -> Result<CompileArtifact, CodegenError> {
    if options.target != Target::Wasm32 {
        return Err(CodegenError::new("compile_wasm requires Target::Wasm32"));
    }
    let tmp = unique_temp_dir("slime_wasm");
    let ll_path = tmp.join("module.ll");
    fs::write(&ll_path, llvm_ir)
        .map_err(|e| CodegenError::new(format!("failed to write {}: {}", ll_path.display(), e)))?;

    let mut cmd = Command::new("clang");
    cmd.arg("--target=wasm32-unknown-unknown")
        .arg(options.opt_level.as_flag())
        .arg("-nostdlib")
        .arg("-Wl,--no-entry")
        .arg("-Wl,--gc-sections");

    if simd128 {
        cmd.arg("-msimd128");
    }
    if symbols.is_some() {
        cmd.arg("-Wl,--print-map");
    }
    if options.strip_wasm {
        cmd.arg("-Wl,--strip-all");
    }
    let mut explicit_exports: Vec<&str> = Vec::new();
    for exp in &options.wasm_exports {
        if !explicit_exports.contains(&exp.as_str()) {
            explicit_exports.push(exp.as_str());
        }
    }
    for (_, sym) in &options.export_aliases {
        if !explicit_exports.contains(&sym.as_str()) {
            explicit_exports.push(sym.as_str());
        }
    }
    let adapter_owned = options
        .app_adapter
        .as_ref()
        .map(|a| a.exported_symbols())
        .unwrap_or_default();
    for sym in &adapter_owned {
        if !explicit_exports.contains(&sym.as_str()) {
            explicit_exports.push(sym.as_str());
        }
    }
    if explicit_exports.is_empty() {
        cmd.arg("-Wl,--export-all");
    } else {
        // Custom hosts must reserve buffers from the module's heap cursor.
        // Modules without a heap must remain freestanding and allocator-free.
        cmd.arg("-Wl,--export-if-defined=__slime_bump_alloc");
        for exp in explicit_exports {
            cmd.arg(format!("-Wl,--export={}", exp));
        }
        if options.trap_mode == TrapMode::TrapCode {
            cmd.arg("-Wl,--export=__slime_trap_code");
        }
    }

    // Measure the final machine frames, including LLVM spills and byval
    // copies. The default linker stack can be smaller than a single frame.
    let obj = tmp.join("module.o");
    let mut compile = Command::new("clang");
    compile.arg("--target=wasm32-unknown-unknown").arg(options.opt_level.as_flag());
    if simd128 {
        compile.arg("-msimd128");
    }
    let output = compile.args(["-c", "-fstack-usage", "-x", "ir"]).arg(&ll_path)
        .arg("-o").arg(&obj).output()
        .map_err(|e| CodegenError::new(format!("failed to invoke clang wasm32: {e}")))?;
    if !output.status.success() {
        return Err(CodegenError::new(format!("clang wasm32 compilation failed:\n{}",
            String::from_utf8_lossy(&output.stderr))));
    }
    let usage = fs::read_to_string(obj.with_extension("su"))
        .map_err(|e| CodegenError::new(format!("cannot read wasm stack usage: {e}")))?;
    let stack = wasm_stack_size(&usage)?;
    cmd.arg(format!("-Wl,--stack-first,-z,stack-size={stack}"))
        .arg(&obj).arg("-o").arg(out_path);
    // LLVM can also recognize a checked multiply from a plain mul and
    // division guard, introducing __multi3 during optimization. The linker
    // garbage-collects the helper when the final code does not need it.
    if llvm_ir.contains(" mul i64 ")
        || ["smul", "umul"].iter().any(|op| {
            llvm_ir.contains(&format!("call {{ i64, i1 }} @llvm.{op}.with.overflow.i64("))
        })
    {
        let helper = tmp.join("wasm_multi3.c");
        fs::write(&helper, include_bytes!("wasm_multi3.c"))
            .map_err(|e| CodegenError::new(format!("cannot stage wasm multiply helper: {e}")))?;
        cmd.args(["-x", "c", "-ffreestanding"]).arg(helper);
    }
    let math = crate::wasm_math::prepare(&mut cmd, &tmp, llvm_ir)
        .map_err(|e| CodegenError::new(format!("cannot stage wasm math sources: {e}")))?;

    let output = cmd
        .output()
        .map_err(|e| CodegenError::new(format!("failed to invoke clang wasm32: {}", e)))?;
    let _ = fs::remove_dir_all(&tmp);
    if !output.status.success() {
        return Err(CodegenError::new(format!(
            "clang wasm32 build failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    if let Some(symbols) = symbols {
        read_wasm_map(&String::from_utf8_lossy(&output.stdout), symbols);
    }
    if math {
        crate::wasm_math::add_notice(out_path, llvm_ir)
            .map_err(|e| CodegenError::new(format!("cannot append wasm math notice: {e}")))?;
    }
    let bytes = fs::metadata(out_path).map(|m| m.len() as usize).unwrap_or(0);
    Ok(CompileArtifact {
        path: out_path.to_path_buf(),
        bytes,
        debug_harness: None,
    })
}

/// Sum one frame per emitted function to cover acyclic paths even through
/// indirect calls. Allow 16 KiB for runtime helpers and alignment. Recursion
/// is still bounded by the stack, placed below static data to grow toward 0.
fn wasm_stack_size(usage: &str) -> Result<u32, CodegenError> {
    let mut bytes = 16 * 1024u64;
    for row in usage.lines() {
        let frame = row.split('\t').nth(1).and_then(|n| n.parse::<u32>().ok())
            .ok_or_else(|| CodegenError::new(format!("invalid wasm stack usage: {row}")))?;
        bytes += u64::from(frame);
    }
    u32::try_from(bytes.next_multiple_of(65536))
        .map_err(|_| CodegenError::new("wasm stack exceeds the wasm32 address space"))
}

/// wasm-ld prints section offsets at the section header, but nested CODE
/// offsets exclude that header. Subtracting gives the offset in the payload.
fn read_wasm_map(map: &str, symbols: &mut Vec<WasmLinkSymbol>) {
    let mut code_base = None;
    let mut columns = None;
    for line in map.lines() {
        let mut fields = line.split_whitespace();
        let (Some(addr), Some(off), Some(size), Some(name)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else { continue };
        if addr == "Addr" && name == "Out" {
            columns = line.find("Out").zip(line.find("Symbol"));
            continue;
        }
        let Some((section_col, symbol_col)) = columns else { continue };
        let Ok(offset) = u64::from_str_radix(off, 16) else { continue };
        let starts_at = |col: usize| line.get(col..).is_some_and(|tail| tail.starts_with(name));
        if starts_at(section_col) {
            code_base = (name == "CODE").then_some(offset);
            continue;
        }
        if !starts_at(symbol_col) || addr != "-" || fields.next().is_some() {
            continue;
        }
        if let (Some(offset), Ok(bytes)) = (
            code_base.and_then(|base| offset.checked_sub(base)),
            u64::from_str_radix(size, 16),
        ) {
            symbols.push(WasmLinkSymbol { offset, bytes, name: name.to_owned() });
        }
    }
}

/// Compile C entry points and link their checked declarations with the
/// Slime bodies before optimizing. Both inputs use the same Clang version.
pub fn link_c_entries(ir: &str, source: &str) -> Result<String, CodegenError> {
    let tmp = unique_temp_dir("slime_c_abi");
    let ll = tmp.join("module.ll");
    let bc = tmp.join("module.bc");
    let c = tmp.join("exports.c");
    let run = |command: &mut Command| {
        let result = command.output().map_err(|e| CodegenError::new(format!("cannot execute clang: {e}")))?;
        if !result.status.success() {
            return Err(CodegenError::new(format!("C ABI compilation failed:\n{}", String::from_utf8_lossy(&result.stderr))));
        }
        Ok(result.stdout)
    };
    let result = (|| {
        fs::write(&ll, ir).and_then(|_| fs::write(&c, source))
            .map_err(|e| CodegenError::new(format!("cannot stage C exports: {e}")))?;
        run(Command::new("clang").args(["-x", "ir", "-fPIC", "-emit-llvm", "-c"])
            .arg(&ll).arg("-o").arg(&bc))?;
        let linked = run(Command::new("clang").current_dir(&tmp)
            .args(["-std=c11", "-fPIC", "-S", "-emit-llvm", "-O1", "-Xclang", "-disable-llvm-passes",
                   "-Xclang", "-mlink-bitcode-file", "-Xclang", "module.bc", "exports.c", "-o", "-"]))?;
        String::from_utf8(linked).map_err(|e| CodegenError::new(format!("invalid LLVM output: {e}")))
    })();
    let _ = fs::remove_dir_all(tmp);
    result
}

#[cfg(test)]
mod tests {
    use super::unique_temp_dir;
    use std::collections::HashSet;
    use std::fs;
    use std::thread;

    #[test]
    fn unique_temp_dir_never_collides_across_threads() {
        let handles: Vec<_> = (0..8)
            .map(|_| thread::spawn(|| (0..32).map(|_| unique_temp_dir("slime_drv_test")).collect::<Vec<_>>()))
            .collect();
        let mut seen = HashSet::new();
        for h in handles {
            for dir in h.join().expect("thread finished") {
                assert!(seen.insert(dir.clone()), "collision on {}", dir.display());
                let _ = fs::remove_dir_all(&dir);
            }
        }
        assert_eq!(seen.len(), 256);
    }
}
