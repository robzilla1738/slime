use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::emit::{CodegenError, CodegenOptions, Target, TrapMode};
use super::discovery::unique_temp_dir;
use super::CompileArtifact;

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
    link_wasm(llvm_ir, out_path, options, simd128, symbols, options.strip_wasm)
}

/// Use the production link settings but retain the linker's name section
/// for disassembly. Only post-link custom section removal is deferred.
pub fn compile_wasm_for_inspection(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    simd128: bool,
    symbols: &mut Vec<WasmLinkSymbol>,
) -> Result<CompileArtifact, CodegenError> {
    link_wasm(llvm_ir, out_path, options, simd128, Some(symbols), false)
}

fn link_wasm(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    simd128: bool,
    symbols: Option<&mut Vec<WasmLinkSymbol>>,
    strip_custom_sections: bool,
) -> Result<CompileArtifact, CodegenError> {
    if options.target != Target::Wasm32 {
        return Err(CodegenError::new("compile_wasm requires Target::Wasm32"));
    }
    let tmp = unique_temp_dir("slime_wasm");
    let ll_path = tmp.join("module.ll");
    fs::write(&ll_path, llvm_ir)
        .map_err(|e| CodegenError::new(format!("failed to write {}: {}", ll_path.display(), e)))?;

    // Omit `-O*` from the link command: Clang 18 auto-invokes `wasm-opt` when
    // `binaryen` is on PATH and `-O1..Oz` is passed at link time, stripping the
    // `name` section and breaking deterministic outputs. Every `.o` is compiled
    // with `options.opt_level.as_flag()` before linking.
    let mut cmd = Command::new("clang");
    cmd.envs(crate::targets::sanitize_env_for_repro())
        .arg("--target=wasm32-unknown-unknown")
        .arg("-mcpu=generic")
        .arg("-nostdlib")
        .arg("-Wl,--no-entry")
        .arg("-Wl,--gc-sections");
    if options.strip_wasm {
        // LLD reserves five bytes per relocatable LEB operand. Once debug
        // offsets are discarded, encode those operands at their final width.
        cmd.arg("-Wl,--strip-debug,--compress-relocations");
    }

    if simd128 {
        cmd.arg("-msimd128");
    }
    // Keep the linker's `name` section through linking so exact function extents
    // are read from the finalized CODE + name sections (avoiding pre-finalized
    // `--print-map` offsets on LLD 18). Stripping happens in Rust afterward so
    // `compile_wasm` and `compile_wasm_with_symbols` emit byte-identical output.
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
        } else if options.trap_mode == TrapMode::TrapSite {
            for sym in [
                "__slime_trap_code",
                "__slime_trap_site_id",
                "__slime_trap_val0",
                "__slime_trap_val1",
                "__slime_frame_depth",
                "__slime_frame_funcs",
                "__slime_frame_sites",
            ] {
                cmd.arg(format!("-Wl,--export={sym}"));
            }
            cmd.arg("-Wl,--export-if-defined=__stack_pointer");
        }
    }

    // Measure the final machine frames, including LLVM spills and byval
    // copies. The default linker stack can be smaller than a single frame.
    let obj = tmp.join("module.o");
    let mut compile = Command::new("clang");
    compile
        .envs(crate::targets::sanitize_env_for_repro())
        .arg("--target=wasm32-unknown-unknown")
        .arg("-mcpu=generic")
        .arg("-fno-ident")
        .arg(options.opt_level.as_flag());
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
    let has_stack_guard = llvm_ir.contains("@__slime_max_stack_bytes");
    let (sum_ir_frame, max_ir_frame) = if has_stack_guard {
        guarded_ir_frames(llvm_ir)
    } else {
        (0, 0)
    };
    let (stack, max_guarded_stack) =
        wasm_stack_size(&usage, has_stack_guard, sum_ir_frame, max_ir_frame)?;
    cmd.arg(format!("-Wl,--stack-first,-z,stack-size={stack}"))
        .arg(&obj).arg("-o").arg(out_path);
    let prefix_map = format!("-ffile-prefix-map={}=/slime-build", tmp.display());
    let debug_prefix_map = format!("-fdebug-prefix-map={}=/slime-build", tmp.display());
    let compile_c = |src: &Path, extra: &[String]| -> Result<PathBuf, CodegenError> {
        let obj = src.with_extension("o");
        let mut cc = Command::new("clang");
        cc.envs(crate::targets::sanitize_env_for_repro())
            .arg("--target=wasm32-unknown-unknown")
            .arg("-mcpu=generic")
            .arg("-fno-ident")
            .arg("-ffp-contract=off")
            .arg(&prefix_map)
            .arg(&debug_prefix_map)
            .arg(options.opt_level.as_flag());
        if simd128 {
            cc.arg("-msimd128");
        }
        cc.args(["-c", "-ffreestanding", "-I"]).arg(&tmp).args(extra).arg(src).arg("-o").arg(&obj);
        let out = cc
            .output()
            .map_err(|e| CodegenError::new(format!("failed to invoke clang wasm32: {e}")))?;
        if !out.status.success() {
            return Err(CodegenError::new(format!(
                "clang wasm32 helper compilation failed for {}:\n{}",
                src.display(),
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(obj)
    };
    // Always stage wasm_multi3.c: LLVM can introduce __multi3 from mul nuw/nsw,
    // i128 arithmetic, or optimizer-recognized checked multiplies (e.g. par for
    // over u64). wasm-ld --gc-sections drops the helper when unused.
    let helper = tmp.join("wasm_multi3.c");
    fs::write(&helper, include_bytes!("../../wasm_multi3.c"))
        .map_err(|e| CodegenError::new(format!("cannot stage wasm multiply helper: {e}")))?;
    cmd.arg(compile_c(&helper, &[])?);
    if has_stack_guard {
        let limit_c = tmp.join("wasm_stack_limit.c");
        fs::write(
            &limit_c,
            format!("unsigned long long __slime_max_stack_bytes = {max_guarded_stack}ULL;\n"),
        )
        .map_err(|e| CodegenError::new(format!("cannot stage wasm stack limit: {e}")))?;
        cmd.arg(compile_c(&limit_c, &[])?);
    }
    let (cr_sources, cr_flags) = crate::wasm_math::prepare_cr(&tmp, llvm_ir)
        .map_err(|e| CodegenError::new(format!("cannot stage wasm math sources: {e}")))?;
    for src in cr_sources {
        cmd.arg(compile_c(&src, &cr_flags)?);
    }
    let (math_sources, math_flags) = crate::wasm_math::prepare(&tmp, llvm_ir)
        .map_err(|e| CodegenError::new(format!("cannot stage wasm round sources: {e}")))?;
    let math = !math_sources.is_empty();
    for src in math_sources {
        cmd.arg(compile_c(&src, &math_flags)?);
    }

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
    if strip_custom_sections || symbols.is_some() {
        finalize_wasm_symbols(out_path, strip_custom_sections, symbols)?;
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

fn guarded_ir_frames(llvm_ir: &str) -> (u64, u64) {
    const MARKER: &str = "@llvm.uadd.with.overflow.i64(i64 %__slime_saved_stack, i64 ";
    llvm_ir
        .lines()
        .filter_map(|line| line.split_once(MARKER))
        .filter_map(|(_, rest)| rest.strip_suffix(')')?.parse::<u64>().ok())
        .fold((0u64, 0u64), |(sum, max), frame| {
            (sum.saturating_add(frame), max.max(frame))
        })
}

/// Sum one frame per emitted function to cover acyclic paths even through
/// indirect calls. Allow reserve headroom for runtime helpers and alignment.
/// Recursion is still bounded by the stack, placed below static data to grow toward 0.
fn wasm_stack_size(
    usage: &str,
    has_stack_guard: bool,
    sum_ir_frame: u64,
    max_ir_frame: u64,
) -> Result<(u32, u64), CodegenError> {
    let mut sum = 0u64;
    let mut max_frame = 0u64;
    for row in usage.lines() {
        let frame = row.split('\t').nth(1).and_then(|n| n.parse::<u32>().ok())
            .ok_or_else(|| CodegenError::new(format!("invalid wasm stack usage: {row}")))?;
        let f = u64::from(frame);
        sum = sum.saturating_add(f);
        max_frame = max_frame.max(f);
    }
    // Size the linear-memory stack to cover both post-LLVM machine frames (`.su`)
    // and pre-LLVM MIR guarded increments (capped at DEFAULT_MAX_STACK_BYTES), so
    // acyclic chains whose allocas LLVM eliminates do not false-trap OutOfMemory
    // and `max_guarded <= total - reserve` always holds before real frames run.
    let max_stack = slime_mir::limits::DEFAULT_MAX_STACK_BYTES;
    let (effective_sum, effective_max) = if has_stack_guard {
        (
            sum.max(sum_ir_frame.min(max_stack)),
            max_frame.max(max_ir_frame.min(max_stack)),
        )
    } else {
        (sum, max_frame)
    };
    // Wasm prologues decrement $__stack_pointer before IR entry guards run, so
    // reserve one extra max_frame landing pad beyond the guarded ceiling.
    let reserve = if has_stack_guard {
        (effective_sum / 32).max(32 * 1024).saturating_add(effective_max)
    } else {
        16 * 1024
    };
    let total = effective_sum.saturating_add(reserve).next_multiple_of(65536);
    let stack = u32::try_from(total)
        .map_err(|_| CodegenError::new("wasm stack exceeds the wasm32 address space"))?;
    let max_guarded = total.saturating_sub(reserve).min(max_stack);
    Ok((stack, max_guarded))
}

/// Read finalized `(code_offset, total_bytes, name)` extents directly from the
/// linked WebAssembly binary (`import`, `export`, `code`, and `name` sections)
/// and, when `strip` is true, remove all custom sections (`id == 0`) afterward.
fn finalize_wasm_symbols(
    path: &Path,
    strip: bool,
    symbols: Option<&mut Vec<WasmLinkSymbol>>,
) -> Result<(), CodegenError> {
    let bytes = fs::read(path)
        .map_err(|e| CodegenError::new(format!("failed to read {}: {e}", path.display())))?;
    let stripped = parse_and_maybe_strip_wasm(&bytes, strip, symbols)?;
    if let Some(out) = stripped {
        fs::write(path, out)
            .map_err(|e| CodegenError::new(format!("failed to write {}: {e}", path.display())))?;
    }
    Ok(())
}

pub(super) fn parse_and_maybe_strip_wasm(
    bytes: &[u8],
    strip: bool,
    symbols: Option<&mut Vec<WasmLinkSymbol>>,
) -> Result<Option<Vec<u8>>, CodegenError> {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" || bytes[4..8] != [1, 0, 0, 0] {
        return Err(CodegenError::new("invalid WebAssembly header or version"));
    }
    let mut pos = 8usize;
    let mut imported_funcs = 0u32;
    let mut func_names: BTreeMap<u32, String> = BTreeMap::new();
    let mut raw_bodies: Vec<(usize, usize)> = Vec::new();
    let mut out = strip.then(|| {
        let mut buf = Vec::with_capacity(bytes.len());
        buf.extend_from_slice(&bytes[0..8]);
        buf
    });
    while pos < bytes.len() {
        let sec_start = pos;
        let id = bytes[pos];
        pos += 1;
        let (sec_len_u32, next) = read_leb_u32(bytes, pos)?;
        pos = next;
        let sec_len = sec_len_u32 as usize;
        let sec_end = pos
            .checked_add(sec_len)
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| CodegenError::new(format!("truncated WebAssembly section {id}")))?;
        let payload = &bytes[pos..sec_end];
        pos = sec_end;

        if symbols.is_some() {
            match id {
                0 => {
                    let (cname, after_name) = read_wasm_name(payload, 0)?;
                    if cname == "name" {
                        parse_name_section_funcs(&payload[after_name..], &mut func_names)?;
                    }
                }
                2 => imported_funcs = count_imported_funcs(payload)?,
                7 => parse_export_func_names(payload, &mut func_names)?,
                10 => raw_bodies = parse_code_bodies(payload)?,
                _ => {}
            }
        }
        if let Some(buf) = out.as_mut() {
            if id != 0 {
                buf.extend_from_slice(&bytes[sec_start..sec_end]);
            }
        }
    }
    if let Some(entries) = symbols {
        for (i, (code_offset, total_bytes)) in raw_bodies.into_iter().enumerate() {
            let func_index = imported_funcs.saturating_add(i as u32);
            if let Some(name) = func_names.get(&func_index) {
                if !name.is_empty() && !name.chars().any(char::is_control) {
                    entries.push(WasmLinkSymbol {
                        offset: code_offset as u64,
                        bytes: total_bytes as u64,
                        name: name.clone(),
                    });
                }
            }
        }
    }
    Ok(out)
}

fn read_leb_u32(bytes: &[u8], mut pos: usize) -> Result<(u32, usize), CodegenError> {
    let mut result = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let &byte = bytes
            .get(pos)
            .ok_or_else(|| CodegenError::new("unexpected EOF reading LEB128"))?;
        pos += 1;
        let low = u32::from(byte & 0x7f);
        if shift == 28 && low > 0x0f {
            return Err(CodegenError::new("overflowing LEB128 u32"));
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Ok((result, pos));
        }
        shift += 7;
    }
    Err(CodegenError::new("invalid LEB128 u32"))
}

fn read_wasm_name(bytes: &[u8], pos: usize) -> Result<(String, usize), CodegenError> {
    let (len, start) = read_leb_u32(bytes, pos)?;
    let end = start
        .checked_add(len as usize)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| CodegenError::new("unexpected EOF reading WebAssembly name"))?;
    let name = std::str::from_utf8(&bytes[start..end])
        .map_err(|_| CodegenError::new("invalid UTF-8 in WebAssembly name"))?;
    Ok((name.to_owned(), end))
}

fn skip_limits(bytes: &[u8], mut pos: usize) -> Result<usize, CodegenError> {
    let &flags = bytes
        .get(pos)
        .ok_or_else(|| CodegenError::new("unexpected EOF reading WebAssembly limits"))?;
    pos += 1;
    let (_, next) = read_leb_u32(bytes, pos)?;
    pos = next;
    if (flags & 0x01) != 0 {
        let (_, max_next) = read_leb_u32(bytes, pos)?;
        pos = max_next;
    }
    Ok(pos)
}

fn count_imported_funcs(payload: &[u8]) -> Result<u32, CodegenError> {
    let (count, mut pos) = read_leb_u32(payload, 0)?;
    let mut funcs = 0u32;
    for _ in 0..count {
        let (_, p1) = read_wasm_name(payload, pos)?;
        let (_, p2) = read_wasm_name(payload, p1)?;
        let &kind = payload
            .get(p2)
            .ok_or_else(|| CodegenError::new("unexpected EOF reading WebAssembly import"))?;
        pos = p2 + 1;
        match kind {
            0 => {
                let (_, p3) = read_leb_u32(payload, pos)?;
                pos = p3;
                funcs = funcs.saturating_add(1);
            }
            1 => {
                pos = pos
                    .checked_add(1)
                    .ok_or_else(|| CodegenError::new("overflow reading table import"))?;
                pos = skip_limits(payload, pos)?;
            }
            2 => pos = skip_limits(payload, pos)?,
            3 => {
                pos = pos
                    .checked_add(2)
                    .filter(|&e| e <= payload.len())
                    .ok_or_else(|| CodegenError::new("unexpected EOF reading global import"))?;
            }
            4 => {
                pos = pos
                    .checked_add(1)
                    .ok_or_else(|| CodegenError::new("overflow reading tag import"))?;
                let (_, p3) = read_leb_u32(payload, pos)?;
                pos = p3;
            }
            _ => return Err(CodegenError::new(format!("unknown WebAssembly import kind {kind}"))),
        }
    }
    Ok(funcs)
}

fn parse_export_func_names(
    payload: &[u8],
    names: &mut BTreeMap<u32, String>,
) -> Result<(), CodegenError> {
    let (count, mut pos) = read_leb_u32(payload, 0)?;
    for _ in 0..count {
        let (ename, p1) = read_wasm_name(payload, pos)?;
        let &kind = payload
            .get(p1)
            .ok_or_else(|| CodegenError::new("unexpected EOF reading WebAssembly export"))?;
        let (idx, p2) = read_leb_u32(payload, p1 + 1)?;
        pos = p2;
        if kind == 0 {
            names.entry(idx).or_insert(ename);
        }
    }
    Ok(())
}

fn parse_name_section_funcs(
    payload: &[u8],
    names: &mut BTreeMap<u32, String>,
) -> Result<(), CodegenError> {
    let mut pos = 0usize;
    while pos < payload.len() {
        let sub_id = payload[pos];
        pos += 1;
        let (sub_len, sub_start) = read_leb_u32(payload, pos)?;
        let sub_end = sub_start
            .checked_add(sub_len as usize)
            .filter(|&e| e <= payload.len())
            .ok_or_else(|| CodegenError::new("truncated WebAssembly name subsection"))?;
        let sub = &payload[sub_start..sub_end];
        pos = sub_end;
        if sub_id == 1 {
            let (count, mut sp) = read_leb_u32(sub, 0)?;
            for _ in 0..count {
                let (idx, p1) = read_leb_u32(sub, sp)?;
                let (fname, p2) = read_wasm_name(sub, p1)?;
                sp = p2;
                names.insert(idx, fname);
            }
        }
    }
    Ok(())
}

fn parse_code_bodies(payload: &[u8]) -> Result<Vec<(usize, usize)>, CodegenError> {
    let (count, mut pos) = read_leb_u32(payload, 0)?;
    let mut bodies = Vec::with_capacity((count as usize).min(payload.len()));
    for _ in 0..count {
        let start = pos;
        let (body_len, body_start) = read_leb_u32(payload, pos)?;
        let end = body_start
            .checked_add(body_len as usize)
            .filter(|&e| e <= payload.len())
            .ok_or_else(|| CodegenError::new("truncated WebAssembly function body"))?;
        bodies.push((start, end - start));
        pos = end;
    }
    Ok(bodies)
}

#[cfg(test)]
mod tests {
    use super::{guarded_ir_frames, wasm_stack_size};

    #[test]
    fn wasm_stack_size_reserves_headroom_below_guarded_limit() {
        let usage = "f\t131120\tstatic\n";
        let (stack, cap) = wasm_stack_size(usage, true, 131_072, 131_072).expect("guarded");
        assert_eq!(stack, 327_680);
        assert_eq!(cap, 163_792);
        let (o2_stack, o2_cap) =
            wasm_stack_size("f\t16\tstatic\n", true, 131_072, 131_072).expect("o2");
        assert_eq!(o2_stack, 327_680);
        assert_eq!(o2_cap, 163_840);
        assert!(o2_cap <= u64::from(o2_stack) - (32 * 1024 + 131_072));
        // Acyclic chain mirroring slime_audio_fx (#1169): 68,006 B IR vs 2,224 B .su.
        let fx_su = "dsp_init\t0\tstatic\nrec_init\t1520\tstatic\nrec_proc\t672\tstatic\ndsp_proc\t32\tstatic\n";
        let (fx_stack, fx_cap) = wasm_stack_size(fx_su, true, 68_006, 34_535).expect("fx");
        assert_eq!(fx_stack, 196_608);
        assert_eq!(fx_cap, 129_305);
        assert!(fx_cap >= 68_006);
        // Mixed dead big frame + live recursive frame keeps usable ceiling sound.
        let (mix_stack, mix_cap) =
            wasm_stack_size("dead\t0\tstatic\nlive\t40000\tstatic\n", true, 171_072, 131_072)
                .expect("mixed");
        assert_eq!(mix_stack, 393_216);
        assert_eq!(mix_cap, 229_376);
        // Giant dead IR sum does not reserve past DEFAULT_MAX_STACK_BYTES + reserve.
        let (big_stack, big_cap) =
            wasm_stack_size("a\t2048\tstatic\n", true, 10 * 1024 * 1024, 40_000).expect("capped");
        let max_stack = slime_mir::limits::DEFAULT_MAX_STACK_BYTES;
        assert_eq!(big_cap, max_stack);
        assert!(u64::from(big_stack) >= max_stack + (max_stack / 32) + 40_000);
        let (un_stack, _) = wasm_stack_size(usage, false, 0, 0).expect("unguarded");
        assert_eq!(un_stack, 196_608);
        let ir = "  %a = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %__slime_saved_stack, i64 34535)\n  %b = call { i64, i1 } @llvm.uadd.with.overflow.i64(i64 %__slime_saved_stack, i64 33471)\n";
        assert_eq!(guarded_ir_frames(ir), (68_006, 34_535));
    }
}
