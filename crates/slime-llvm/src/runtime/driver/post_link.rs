use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::discovery::{command_exists, is_cross_triple, is_windows_triple, unique_temp_dir};
use crate::emit::{CodegenError, CodegenOptions};
use crate::targets::{repro_c_flags, sanitize_env_for_repro};

/// Returns true when the native `clang` driver can link `-fprofile-instr-generate`.
pub(super) fn clang_supports_instr_profile(clang: &Command, tmp: &Path) -> bool {
    let probe_c = tmp.join("_pgo_rt_probe.c");
    let probe_bin = tmp.join("_pgo_rt_probe");
    if fs::write(&probe_c, b"int main(void){return 0;}\n").is_err() {
        return false;
    }
    let ok = Command::new(clang.get_program())
        .envs(sanitize_env_for_repro())
        .args(["-fprofile-instr-generate", "-x", "c"])
        .arg(&probe_c)
        .arg("-o")
        .arg(&probe_bin)
        .output()
        .is_ok_and(|o| o.status.success());
    let _ = fs::remove_file(&probe_c);
    let _ = fs::remove_file(&probe_bin);
    ok
}

/// Strip symbol tables from a release native executable, reporting any failure.
pub fn strip_native_binary(path: &Path, triple: &str) -> Result<(), CodegenError> {
    if is_windows_triple(triple) {
        return Ok(());
    }
    let is_apple = triple.contains("apple") || (triple.is_empty() && cfg!(target_os = "macos"));
    let tool = if is_cross_triple(triple) {
        let (arch, os, env) = crate::targets::canonical_arch_os_env(triple);
        match (arch, os, env) {
            ("aarch64", "linux", "musl") if command_exists("aarch64-linux-musl-strip") => "aarch64-linux-musl-strip",
            ("aarch64", "linux", _) if command_exists("aarch64-linux-gnu-strip") => "aarch64-linux-gnu-strip",
            ("aarch64", "linux", _) if command_exists("aarch64-linux-musl-strip") => "aarch64-linux-musl-strip",
            ("x86_64", "linux", "musl") if command_exists("x86_64-linux-musl-strip") => "x86_64-linux-musl-strip",
            ("x86_64", "linux", _) if command_exists("x86_64-linux-gnu-strip") => "x86_64-linux-gnu-strip",
            ("x86_64", "linux", _) if command_exists("x86_64-linux-musl-strip") => "x86_64-linux-musl-strip",
            ("riscv64", "linux", "musl") if command_exists("riscv64-linux-musl-strip") => "riscv64-linux-musl-strip",
            ("riscv64", "linux", _) if command_exists("riscv64-linux-gnu-strip") => "riscv64-linux-gnu-strip",
            ("riscv64", "linux", _) if command_exists("riscv64-linux-musl-strip") => "riscv64-linux-musl-strip",
            ("riscv32", "linux", _) if command_exists("riscv32-linux-gnu-strip") => "riscv32-linux-gnu-strip",
            ("arm32", "linux", "musl") if command_exists("arm-linux-musleabihf-strip") => "arm-linux-musleabihf-strip",
            ("arm32", "linux", _) if command_exists("arm-linux-gnueabihf-strip") => "arm-linux-gnueabihf-strip",
            ("arm32", "linux", _) if command_exists("arm-linux-musleabihf-strip") => "arm-linux-musleabihf-strip",
            _ if command_exists("llvm-strip") => "llvm-strip",
            _ => return Ok(()),
        }
    } else if is_apple && Path::new("/usr/bin/strip").is_file() {
        // Prefer Xcode's system strip on macOS so unrelated user tools on PATH cannot shadow it.
        "/usr/bin/strip"
    } else {
        "strip"
    };
    let output = Command::new(tool)
        .envs(sanitize_env_for_repro())
        .arg(path)
        .output()
        .map_err(|e| CodegenError::new(format!("failed to invoke `{tool}` on `{}`: {e}", path.display())))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CodegenError::new(format!(
            "`{tool}` failed on `{}` ({}): {}",
            path.display(),
            output.status,
            stderr.trim()
        )));
    }
    if cfg!(target_os = "macos") && !is_cross_triple(triple) && is_apple {
        crate::targets::repro::strip_unused_macos_rpaths(path).map_err(CodegenError::new)?;
    }
    Ok(())
}

/// Write a `TrapTable` sidecar file (`<artifact>.traps.json`) next to a compiled
/// `.wasm` or native binary so release artifacts incur 0 bytes of embedded metadata.
pub fn write_trap_sidecar(
    artifact_path: &Path,
    table: &slime_mir::TrapTable,
) -> Result<PathBuf, CodegenError> {
    let mut name = artifact_path.as_os_str().to_os_string();
    name.push(".traps.json");
    let sidecar = PathBuf::from(name);
    fs::write(&sidecar, table.to_json())
        .map_err(|e| CodegenError::new(format!("failed to write {}: {e}", sidecar.display())))?;
    Ok(sidecar)
}

pub fn link_c_entries(ir: &str, source: &str) -> Result<String, CodegenError> {
    link_c_entries_for_cpu(ir, source, crate::target::TargetCpu::Generic, &CodegenOptions::default().native_triple)
}

/// Same as [`link_c_entries`], applying matching `-march=`/`-mcpu=` flags so
/// wrapper entry points and Slime bodies share identical target attributes.
pub fn link_c_entries_for_cpu(
    ir: &str,
    source: &str,
    target_cpu: crate::target::TargetCpu,
    triple: &str,
) -> Result<String, CodegenError> {
    target_cpu.validate_for_triple(triple)?;
    let cpu_flag = target_cpu.clang_flag(triple);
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
        // Clang chooses the aggregate calling convention when it lowers the C
        // wrapper. Changing only the final object's target is already too late.
        let compiler = || -> Result<Command, CodegenError> {
            let mut cmd = crate::compiler::command("clang").map_err(CodegenError::new)?;
            cmd.envs(sanitize_env_for_repro())
                .args(repro_c_flags(&tmp, false));
            if is_cross_triple(triple) {
                cmd.args(["-target", triple]);
            }
            if let Some(flag) = &cpu_flag {
                cmd.arg(flag);
            }
            if !is_windows_triple(triple) {
                cmd.arg("-fPIC");
            }
            Ok(cmd)
        };
        run(compiler()?.args(["-x", "ir", "-emit-llvm", "-c"]).arg(&ll).arg("-o").arg(&bc))?;
        let mut c_cmd = compiler()?;
        c_cmd.current_dir(&tmp);
        let linked = run(c_cmd.args([
            "-std=c11", "-S", "-emit-llvm", "-O1", "-Xclang", "-disable-llvm-passes",
            "-Xclang", "-mlink-bitcode-file", "-Xclang", "module.bc", "exports.c", "-o", "-",
        ]))?;
        String::from_utf8(linked).map_err(|e| CodegenError::new(format!("invalid LLVM output: {e}")))
    })();
    let _ = fs::remove_dir_all(tmp);
    result
}
