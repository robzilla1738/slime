#[path = "runtime/driver/discovery.rs"]
mod discovery;
#[path = "runtime/driver/runtime_objects.rs"]
mod runtime_objects;
#[path = "runtime/driver/wasm.rs"]
mod wasm;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::emit::{CodegenError, CodegenOptions, Target, TrapMode};

use discovery::{
    command_exists, ensure_net_ffi_staticlib, find_cross_gcc, find_windows_accesskit,
    triple_arch_os, unique_temp_dir,
};
#[cfg(test)]
use discovery::source_net_ffi_root;
#[cfg(test)]
use wasm::parse_and_maybe_strip_wasm;

pub use discovery::{
    find_native_accesskit, find_openssl_libs, find_openssl_prefix, find_sqlite_dir,
    is_cross_triple, is_windows_triple,
};
pub use wasm::{
    compile_wasm, compile_wasm_for_inspection, compile_wasm_with_map, compile_wasm_with_simd,
    compile_wasm_with_symbols, WasmLinkSymbol,
};

#[derive(Clone, Debug)]
pub struct CompileArtifact {
    pub path: PathBuf,
    pub bytes: usize,
    /// Source retained for debugger frames in the generated entry and trap functions.
    pub debug_harness: Option<PathBuf>,
}

#[cfg(all(test, unix))]
#[path = "profile/recorded_heap_test.rs"]
mod recorded_heap_test;

#[cfg(test)]
#[path = "runtime/driver/tests.rs"]
mod tests;

pub fn compile_cr_math_objects(
    dir: &Path,
    llvm_ir: &str,
    target_triple: Option<&str>,
    extra_flags: &[&str],
) -> Result<Vec<PathBuf>, CodegenError> {
    compile_cr_math_objects_with_cc(dir, llvm_ir, "clang", target_triple, extra_flags)
}

fn compile_cr_math_objects_with_cc(
    dir: &Path,
    llvm_ir: &str,
    cc_program: &str,
    target_triple: Option<&str>,
    extra_flags: &[&str],
) -> Result<Vec<PathBuf>, CodegenError> {
    let (cr_sources, cr_flags) = crate::wasm_math::prepare_cr(dir, llvm_ir)
        .map_err(|e| CodegenError::new(format!("cannot stage math sources: {e}")))?;
    let mut cr_objs = Vec::with_capacity(cr_sources.len());
    for src in &cr_sources {
        let obj = src.with_extension("o");
        let mut cc = Command::new(cc_program);
        if cc_program == "clang" {
            if let Some(triple) = target_triple {
                cc.arg("-target").arg(triple);
            }
        }
        cc.arg("-c")
            .arg("-O3")
            .arg("-I")
            .arg(dir)
            .args(&cr_flags)
            .args(extra_flags)
            .arg(src)
            .arg("-o")
            .arg(&obj);
        let out = cc
            .output()
            .map_err(|e| CodegenError::new(format!("failed to invoke {cc_program}: {e}")))?;
        if !out.status.success() {
            return Err(CodegenError::new(format!(
                "{cc_program} math compilation failed for {}:\n{}",
                src.display(),
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        cr_objs.push(obj);
    }
    Ok(cr_objs)
}

/// Compiles emitted LLVM IR to a native executable linked against a minimal trap shim
/// and an optional C driver `harness_c` (which can define `main` and call exported Slime functions).
///
/// Leaves flight-recorder and checkpoint runtimes unlinked (`0 B` overhead).
pub fn compile_native(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
) -> Result<CompileArtifact, CodegenError> {
    compile_native_with_record(llvm_ir, out_path, options, harness_c, false)
}

/// Like [`compile_native`], optionally compiling and linking the C11 `.slimerun` flight recorder
/// (`slime_record.c`) and CoW dirty-page checkpoint runtime (`slime_checkpoint.c`) when
/// `record_enabled` is `true`. When `false`, zero recorder/checkpoint bytes are staged or linked.
pub fn compile_native_with_record(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
) -> Result<CompileArtifact, CodegenError> {
    compile_native_with_links(llvm_ir, out_path, options, harness_c, record_enabled, &[])
}

/// Like [`compile_native_with_record`], additionally forwarding `-l<lib>` flags for
/// `extra_link_libs` while reusing the embedded C runtime shims staged from `include_str!`.
pub fn compile_native_with_links(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
    extra_link_libs: &[String],
) -> Result<CompileArtifact, CodegenError> {
    compile_native_staged(
        llvm_ir, out_path, options, harness_c, record_enabled, extra_link_libs, out_path,
    )
}

/// Link privately while retaining the published shim path in debug information.
pub fn compile_native_staged(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
    extra_link_libs: &[String],
    published_path: &Path,
) -> Result<CompileArtifact, CodegenError> {
    compile_native_with_units(
        llvm_ir, out_path, options, harness_c, record_enabled, extra_link_libs, published_path, None,
    )
}

/// Compile the staged native IR into private objects, preserving the driver's
/// full set of target, debug and floating-point options.
pub trait NativeUnits {
    fn compile(&self, clang: &Command, ir: &Path, dir: &Path) -> Result<Vec<PathBuf>, CodegenError>;
}

/// Collects external `@symbol` identifiers referenced in LLVM IR bodies,
/// skipping comments, quoted string literals, `declare` lines, and symbols
/// defined within the module itself.
pub fn ir_referenced_symbols(llvm_ir: &str) -> BTreeSet<&str> {
    let mut defined = BTreeSet::new();
    let mut refs = BTreeSet::new();
    let is_sym = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$');
    for line in llvm_ir.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with("declare ") {
            continue;
        }
        let is_define = trimmed.starts_with("define ");
        let is_global_def = trimmed.starts_with('@');
        let bytes = trimmed.as_bytes();
        let mut i = 0;
        let mut in_str = false;
        let mut first_sym = true;
        while i < bytes.len() {
            let b = bytes[i];
            if in_str {
                if b == b'\\' {
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    in_str = false;
                }
                i += 1;
                continue;
            }
            if b == b';' {
                break;
            }
            if b == b'"' {
                in_str = true;
                i += 1;
                continue;
            }
            if b == b'@' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && is_sym(bytes[end]) {
                    end += 1;
                }
                if end > start {
                    let sym = &trimmed[start..end];
                    if (is_define || is_global_def) && first_sym {
                        defined.insert(sym);
                    } else {
                        refs.insert(sym);
                    }
                    first_sym = false;
                    i = end;
                    continue;
                }
            }
            i += 1;
        }
    }
    for sym in defined {
        refs.remove(sym);
    }
    refs
}

/// Returns `true` iff `llvm_ir` references a recordable effect capability,
/// task/sync primitive, or recorder hook.
pub fn ir_uses_recordable_effect(llvm_ir: &str) -> bool {
    let syms = ir_referenced_symbols(llvm_ir);
    const PREFIXES: &[&str] = &[
        "slime_cap_net_",
        "slime_cap_tls_",
        "slime_tls_",
        "slime_cap_db_",
        "slime_cap_fs_",
        "slime_cap_http_",
        "slime_cap_ws_",
        "slime_http_v1_",
        "slime_ws_v1_",
        "slime_cap_process_",
        "slime_cap_clock_",
        "slime_cap_desktop_",
        "slime_task_",
        "slime_chan_",
        "slime_lock_",
        "slime_par_for_reduce",
        "slime_record_",
        "slime_runtime_record_",
        "slime_ckpt_",
    ];
    PREFIXES.iter().any(|p| {
        syms.range(*p..)
            .next()
            .is_some_and(|sym| sym.starts_with(p))
    })
}

/// Returns `true` iff `llvm_ir` or `harness_c` requires the recording runtime.
pub fn should_enable_recording(llvm_ir: &str, harness_c: Option<&str>) -> bool {
    ir_uses_recordable_effect(llvm_ir)
        || harness_c.is_some_and(|h| {
            h.contains("slime_record_")
                || h.contains("slime_runtime_record_")
                || h.contains("slime_ckpt_")
                || h.contains("slime_cap_")
        })
}

/// Like [`compile_native_staged`], with optional parallel LLVM code generation.
#[allow(clippy::too_many_arguments)]
pub fn compile_native_with_units(
    llvm_ir: &str,
    out_path: &Path,
    options: &CodegenOptions,
    harness_c: Option<&str>,
    record_enabled: bool,
    extra_link_libs: &[String],
    published_path: &Path,
    units: Option<&dyn NativeUnits>,
) -> Result<CompileArtifact, CodegenError> {
    if options.target != Target::Native {
        return Err(CodegenError::new("compile_native requires Target::Native"));
    }
    options.target_cpu.validate_for_triple(&options.native_triple)?;
    let tmp = unique_temp_dir("slime_native");
    let ll_path = tmp.join("module.ll");
    let debug = llvm_ir
        .lines()
        .any(|line| line.trim_start().starts_with("!llvm.dbg.cu = "));
    let shim_path = if debug {
        out_path.with_extension("shim.c")
    } else {
        tmp.join("shim.c")
    };
    let ir_syms = ir_referenced_symbols(llvm_ir);
    let has_sym = |sym: &str| ir_syms.contains(sym);
    let has_prefix = |prefix: &str| {
        ir_syms
            .range(prefix..)
            .next()
            .is_some_and(|sym| sym.starts_with(prefix))
    };
    let uses_tasks = has_prefix("slime_task_")
        || has_prefix("slime_chan_")
        || has_prefix("slime_lock_")
        || has_sym("slime_par_for_reduce");
    let uses_cap_clock = has_prefix("slime_cap_clock_");
    let uses_cap_fs = has_prefix("slime_cap_fs_");
    let uses_cap_db = has_prefix("slime_cap_db_");
    let uses_cap_process = has_prefix("slime_cap_process_");
    let uses_cap_http = has_prefix("slime_cap_http_");
    let uses_cap_ws = has_prefix("slime_cap_ws_");
    let uses_cap_tls = has_prefix("slime_cap_tls_") || has_prefix("slime_tls_");
    let uses_cap_net = has_prefix("slime_cap_net_") || uses_cap_tls;
    let uses_cap_desktop = has_prefix("slime_cap_desktop_");
    let uses_desktop_a11y = has_prefix("slime_cap_desktop_a11y_");
    let uses_desktop_menu = has_prefix("slime_cap_desktop_menu_");
    let uses_http_ffi =
        uses_cap_http || uses_cap_ws || has_prefix("slime_http_v1_") || has_prefix("slime_ws_v1_");
    // Erase unreachable recording/checkpoint machinery in pure programs that
    // use no recordable effect, task sync primitive, or harness recorder hook.
    let uses_recordable_effect = uses_cap_net
        || uses_cap_db
        || uses_cap_fs
        || uses_cap_tls
        || uses_http_ffi
        || uses_cap_process
        || uses_cap_clock
        || uses_cap_desktop
        || uses_tasks
        || has_prefix("slime_record_")
        || has_prefix("slime_runtime_record_")
        || has_prefix("slime_ckpt_")
        || harness_c.is_some_and(|h| {
            h.contains("slime_record_")
                || h.contains("slime_runtime_record_")
                || h.contains("slime_ckpt_")
                || h.contains("slime_cap_")
        });
    let record_enabled = record_enabled && uses_recordable_effect;
    let staged_ir = if record_enabled {
        crate::emit::recording_ir(llvm_ir)?
    } else {
        llvm_ir.into()
    };
    fs::write(&ll_path, staged_ir.as_bytes())
        .map_err(|e| CodegenError::new(format!("failed to write {}: {}", ll_path.display(), e)))?;

    let windows_target = is_windows_triple(&options.native_triple);
    let windows_msvc = windows_target && options.native_triple.contains("msvc");
    let mut compat_include: Option<PathBuf> = None;
    if windows_msvc {
        let compat_dir = tmp.join("win32-compat");
        fs::create_dir_all(compat_dir.join("sys"))
            .and_then(|_| fs::create_dir_all(compat_dir.join("netinet")))
            .and_then(|_| fs::create_dir_all(compat_dir.join("arpa")))
            .map_err(|e| CodegenError::new(format!("failed to create win32-compat dir: {e}")))?;
        let stage = |name: &str, content: &str| -> Result<(), CodegenError> {
            fs::write(compat_dir.join(name), content)
                .map_err(|e| CodegenError::new(format!("failed to stage win32-compat/{name}: {e}")))
        };
        stage("slime_win32.h", include_str!("../../../runtime/win32-compat/slime_win32.h"))?;
        let shadow = "#include \"slime_win32.h\"\n";
        for name in [
            "pthread.h", "unistd.h", "dirent.h", "poll.h", "netdb.h", "strings.h", "spawn.h",
            "arpa/inet.h", "netinet/in.h", "netinet/tcp.h", "sys/socket.h", "sys/file.h",
            "sys/time.h", "sys/wait.h", "sys/resource.h",
        ] {
            stage(name, shadow)?;
        }
        compat_include = Some(compat_dir);
    }
    let mut shim = String::new();
    if windows_target {
        // Windows C runtime stdio defaults to text mode and rewrites newlines.
        // Set the standard streams to binary before any generated or harness
        // code runs so native output stays byte-identical to VM/JIT/Wasm.
        shim.push_str(
            "#if defined(_WIN32)\n\
             #include <stdio.h>\n\
             #include <io.h>\n\
             #include <fcntl.h>\n\
             static void __attribute__((constructor)) __slime_binary_stdio_ctor(void) {\n\
               (void)_setmode(_fileno(stdin), _O_BINARY);\n\
               (void)_setmode(_fileno(stdout), _O_BINARY);\n\
               (void)_setmode(_fileno(stderr), _O_BINARY);\n\
             }\n\
             #endif\n",
        );
    }
    let uses_trap_site = options.trap_mode == TrapMode::TrapSite || has_sym("__slime_trap_site");
    if uses_trap_site {
        shim.push_str(
            "#include <stdint.h>\n\
             #include \"slime_rt.h\"\n\
             void __slime_trap_site(int32_t code, uint32_t site_id, uint64_t v0, uint64_t v1) { slime_trap_site(code, site_id, v0, v1); }\n\
             void __slime_trap(int32_t code) { slime_trap_site(code, 0xffffffffu, 0, 0); }\n\
             void __slime_set_trap_site_id(uint32_t site_id) { slime_set_trap_site_id(site_id); }\n\
             uint32_t __slime_frame_push(uint32_t func_id) { return slime_frame_push(func_id); }\n\
             void __slime_frame_set_site(uint32_t depth, uint32_t site_id) { slime_frame_set_site(depth, site_id); }\n\
             void __slime_frame_restore(uint32_t depth) { slime_frame_restore(depth); }\n",
        );
    } else if options.trap_mode == TrapMode::TrapCode {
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
    let rt_c_path = tmp.join("slime_rt.c");
    if has_shim {
        if uses_trap_site {
            fs::write(
                tmp.join("slime_rt.h"),
                include_str!("../../../runtime/slime-rt-c/slime_rt.h"),
            )
            .map_err(|e| CodegenError::new(format!("failed to stage slime_rt.h: {e}")))?;
            fs::write(
                &rt_c_path,
                include_str!("../../../runtime/slime-rt-c/slime_rt.c"),
            )
            .map_err(|e| CodegenError::new(format!("failed to stage slime_rt.c: {e}")))?;
        }
        fs::write(&shim_path, shim).map_err(|e| {
            CodegenError::new(format!("failed to write {}: {}", shim_path.display(), e))
        })?;
    }

    let rec_c_path = tmp.join("slime_record.c");
    let ckpt_c_path = tmp.join("slime_checkpoint.c");
    let tasks_c_path = tmp.join("slime_tasks.c");
    let mut cap_c_srcs: Vec<PathBuf> = Vec::new();
    let mut cap_objc_srcs: Vec<PathBuf> = Vec::new();
    let mut cap_cflags: Vec<String> = Vec::new();
    if record_enabled || uses_cap_desktop {
        cap_cflags.push(concat!("-DSLIME_COMPILER_VERSION=\"", env!("CARGO_PKG_VERSION"), "\"").to_owned());
    }
    let mut cap_link_args: Vec<String> = Vec::new();
    let mut stage_c = |name: &str, content: &str| -> Result<PathBuf, CodegenError> {
        let p = tmp.join(name);
        fs::write(&p, content)
            .map_err(|e| CodegenError::new(format!("failed to stage {name}: {e}")))?;
        if name.ends_with(".c") {
            cap_c_srcs.push(p.clone());
        }
        Ok(p)
    };
    if uses_cap_clock {
        stage_c(
            "slime_cap_clock.c",
            include_str!("../../../runtime/slime-rt-io/slime_cap_clock.c"),
        )?;
    }
    if uses_cap_process {
        let lc_dir = tmp.join("lifecycle");
        fs::create_dir_all(&lc_dir).map_err(|e| {
            CodegenError::new(format!("failed to create {}: {e}", lc_dir.display()))
        })?;
        if ["slime_cap_process_read_bytes", "slime_cap_process_write_bytes", "slime_cap_process_flush"]
            .iter()
            .any(|sym| has_sym(sym))
        {
            cap_cflags.push("-DSLIME_BINARY_STDIO".to_owned());
        }
        if uses_cap_net {
            cap_cflags.push("-DSLIME_HAS_NET".to_owned());
        }
        stage_c(
            "lifecycle/slime_lifecycle.h",
            include_str!("../../../runtime/slime-rt-io/lifecycle/slime_lifecycle.h"),
        )?;
        stage_c(
            "lifecycle/slime_lifecycle.c",
            include_str!("../../../runtime/slime-rt-io/lifecycle/slime_lifecycle.c"),
        )?;
        if has_prefix("slime_cap_process_child_") {
            cap_cflags.push("-DSLIME_HAS_CHILD_SCOPE".to_owned());
            stage_c(
                "lifecycle/slime_child_scope.h",
                include_str!("../../../runtime/slime-rt-io/lifecycle/slime_child_scope.h"),
            )?;
            stage_c(
                "lifecycle/slime_child_scope.c",
                include_str!("../../../runtime/slime-rt-io/lifecycle/slime_child_scope.c"),
            )?;
        }
        stage_c(
            "slime_cap_process.c",
            include_str!("../../../runtime/slime-rt-io/slime_cap_process.c"),
        )?;
        if record_enabled {
            cap_cflags.push("-DSLIME_STORE_RECORDING".to_owned());
        }
    }
    if uses_cap_fs {
        stage_c("slime_io.h", include_str!("../../../runtime/slime-rt-io/slime_io.h"))?;
        stage_c("slime_io.c", include_str!("../../../runtime/slime-rt-io/slime_io.c"))?;
        stage_c("slime_io_v1.h", include_str!("../../../runtime/slime-rt-io/slime_io_v1.h"))?;
        stage_c("slime_io_v1.c", include_str!("../../../runtime/slime-rt-io/slime_io_v1.c"))?;
        stage_c("slime_cap_fs.c", include_str!("../../../runtime/slime-rt-io/slime_cap_fs.c"))?;
        if !record_enabled {
            cap_cflags.push("-DSLIME_IO_NO_RECORD".to_owned());
        }
    }
    if uses_cap_net {
        if !uses_cap_fs {
            stage_c("slime_io.h", include_str!("../../../runtime/slime-rt-io/slime_io.h"))?;
            stage_c("slime_io_v1.h", include_str!("../../../runtime/slime-rt-io/slime_io_v1.h"))?;
            if !record_enabled {
                cap_cflags.push("-DSLIME_IO_NO_RECORD".to_owned());
            }
        }
        stage_c("slime_net_v1.c", include_str!("../../../runtime/slime-rt-io/slime_net_v1.c"))?;
        stage_c("slime_cap_net.c", include_str!("../../../runtime/slime-rt-io/slime_cap_net.c"))?;
        if record_enabled {
            cap_cflags.push("-DSLIME_STORE_RECORDING".to_owned());
        }
    }
    if uses_tasks && (uses_cap_fs || uses_cap_net || uses_cap_db || uses_cap_tls) {
        cap_cflags.push("-DSLIME_HAS_TASKS".to_owned());
    }
    if uses_cap_http || uses_cap_ws {
        stage_c("slime_http_v1.h", include_str!("../../../runtime/slime-rt-io/slime_http_v1.h"))?;
        if uses_cap_http {
            stage_c("slime_cap_http.c", include_str!("../../../runtime/slime-rt-io/slime_cap_http.c"))?;
        }
        if uses_cap_ws {
            stage_c("slime_cap_ws.c", include_str!("../../../runtime/slime-rt-io/slime_cap_ws.c"))?;
        }
    }
    if uses_cap_db {
        stage_c("slime_store.h", include_str!("../../../runtime/slime-rt-store/slime_store.h"))?;
        stage_c("slime_store.c", include_str!("../../../runtime/slime-rt-store/slime_store.c"))?;
        stage_c("slime_cap_db.c", include_str!("../../../runtime/slime-rt-store/slime_cap_db.c"))?;
        if record_enabled {
            cap_cflags.push("-DSLIME_STORE_RECORDING".to_owned());
            cap_cflags.push("-DSLIME_CAP_DB_ACTIVE".to_owned());
        }
        if has_sym("slime_cap_db_barrier") {
            cap_cflags.push("-DSLIME_STORE_FAULT_INJECT".to_owned());
        }
        // An explicit archive makes Linux distribution size include SQLite
        // even when clang finds the host shared library first.
        if let Some(dir) = find_sqlite_dir() {
            cap_cflags.push(format!("-I{}", dir.display()));
            let lib = dir.join(if cfg!(target_os = "windows") { "lib/sqlite3.lib" } else { "lib/libsqlite3.a" });
            if lib.is_file() {
                cap_link_args.push(lib.display().to_string());
            } else if cfg!(target_os = "windows") {
                return Err(CodegenError::new(format!(
                    "SLIME_SQLITE_DIR has no lib/sqlite3.lib at {}",
                    dir.display()
                )));
            } else {
                cap_link_args.push("-lsqlite3".to_owned());
            }
        } else if let Some(archive) = std::env::var_os("SLIME_SQLITE_ARCHIVE") {
            let path = Path::new(&archive);
            let is_lib = path
                .extension()
                .is_some_and(|e| e == "a" || e == "lib");
            if !path.is_absolute() || !path.is_file() || !is_lib {
                return Err(CodegenError::new(
                    "SLIME_SQLITE_ARCHIVE must be an absolute path to a SQLite .a/.lib file",
                ));
            }
            cap_link_args.push(archive.into_string().map_err(|_| {
                CodegenError::new("SLIME_SQLITE_ARCHIVE must be a UTF-8 path")
            })?);
        } else {
            cap_link_args.push("-lsqlite3".to_owned());
        }
    }
    if uses_cap_tls {
        stage_c("slime_tls.h", include_str!("../../../runtime/slime-rt-tls/slime_tls.h"))?;
        stage_c("slime_tls.c", include_str!("../../../runtime/slime-rt-tls/slime_tls.c"))?;
        if has_prefix("slime_cap_tls_") {
            stage_c("slime_cap_tls.c", include_str!("../../../runtime/slime-rt-tls/slime_cap_tls.c"))?;
        }
    }
    let triple = options.native_triple.as_str();
    let is_cross = is_cross_triple(triple);
    let is_apple = triple.contains("apple") || (triple.is_empty() && cfg!(target_os = "macos"));
    if uses_cap_desktop {
        let io_dir = tmp.join("slime-rt-io");
        let desk_dir = tmp.join("slime-rt-desktop");
        fs::create_dir_all(&io_dir)
            .map_err(|e| CodegenError::new(format!("failed to create slime-rt-io staging dir: {e}")))?;
        fs::create_dir_all(&desk_dir)
            .map_err(|e| CodegenError::new(format!("failed to create slime-rt-desktop staging dir: {e}")))?;
        fs::write(
            io_dir.join("slime_io.h"),
            include_str!("../../../runtime/slime-rt-io/slime_io.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_io.h: {e}")))?;
        fs::write(
            desk_dir.join("slime_desktop_v1.h"),
            include_str!("../../../runtime/slime-rt-desktop/slime_desktop_v1.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_desktop_v1.h: {e}")))?;
        let d_v1 = desk_dir.join("slime_desktop_v1.c");
        fs::write(
            &d_v1,
            include_str!("../../../runtime/slime-rt-desktop/slime_desktop_v1.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_desktop_v1.c: {e}")))?;
        let d_cap = desk_dir.join("slime_cap_desktop.c");
        fs::write(
            &d_cap,
            include_str!("../../../runtime/slime-rt-desktop/slime_cap_desktop.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_cap_desktop.c: {e}")))?;
        cap_c_srcs.push(d_v1);
        cap_c_srcs.push(d_cap);
        cap_cflags.push(format!("-I{}", desk_dir.display()));
        if uses_desktop_a11y {
            fs::write(
                desk_dir.join("slime_a11y_v1.h"),
                include_str!("../../../runtime/slime-rt-desktop/slime_a11y_v1.h"),
            )
            .map_err(|e| CodegenError::new(format!("failed to stage slime_a11y_v1.h: {e}")))?;
            let d_a11y = desk_dir.join("slime_a11y_v1.c");
            fs::write(
                &d_a11y,
                include_str!("../../../runtime/slime-rt-desktop/slime_a11y_v1.c"),
            )
            .map_err(|e| CodegenError::new(format!("failed to stage slime_a11y_v1.c: {e}")))?;
            cap_c_srcs.push(d_a11y);
            cap_cflags.push("-DSLIME_HAS_A11Y".to_owned());
        }
        if is_apple && !is_cross && (uses_desktop_menu || uses_desktop_a11y) {
            fs::write(
                desk_dir.join("slime_menu_macos.h"),
                include_str!("../../../runtime/slime-rt-desktop/slime_menu_macos.h"),
            )
            .map_err(|e| CodegenError::new(format!("failed to stage slime_menu_macos.h: {e}")))?;
            let d_menu = desk_dir.join("slime_menu_macos.m");
            fs::write(
                &d_menu,
                include_str!("../../../runtime/slime-rt-desktop/slime_menu_macos.m"),
            )
            .map_err(|e| CodegenError::new(format!("failed to stage slime_menu_macos.m: {e}")))?;
            cap_objc_srcs.push(d_menu);
            cap_cflags.push("-DSLIME_HAS_MACOS_MENU".to_owned());
        }
    }
    let is_win = is_windows_triple(triple);
    let is_msvc = is_win && triple.contains("msvc");
    if is_win {
        if is_msvc {
            cap_cflags.push("-D_CRT_SECURE_NO_WARNINGS".to_owned());
            if let Some(dir) = &compat_include {
                cap_cflags.push(format!("-I{}", dir.display()));
            }
        }
        if uses_cap_tls && find_openssl_prefix().is_none() {
            cap_cflags.push("-DSLIME_USE_SCHANNEL".to_owned());
            cap_link_args.push("-lsecur32".to_owned());
            cap_link_args.push("-lcrypt32".to_owned());
        }
    }
    let uses_threads = uses_tasks
        || uses_cap_db
        || uses_cap_tls
        || uses_cap_desktop
        || uses_cap_clock
        || uses_cap_fs
        || uses_cap_net
        || uses_cap_http
        || uses_cap_ws
        || record_enabled;
    let cross_gcc = is_cross.then(|| find_cross_gcc(triple, uses_threads)).flatten();
    if uses_cap_tls && !is_cross {
        if let Some(prefix) = find_openssl_prefix() {
            cap_cflags.push("-DSLIME_USE_OPENSSL".to_owned());
            cap_cflags.push(format!("-I{prefix}/include"));
            if is_win {
                if let Some((ssl, crypto)) = find_openssl_libs(&prefix) {
                    cap_link_args.push(ssl.display().to_string());
                    cap_link_args.push(crypto.display().to_string());
                } else {
                    cap_cflags.retain(|flag| flag != "-DSLIME_USE_OPENSSL");
                }
                for lib in ["ws2_32", "crypt32", "advapi32", "user32", "bcrypt"] {
                    cap_link_args.push(format!("-l{lib}"));
                }
            } else {
                cap_link_args.push(format!("-L{prefix}/lib"));
                cap_link_args.push("-lssl".to_owned());
                cap_link_args.push("-lcrypto".to_owned());
            }
        }
    }
    if uses_cap_desktop && !is_cross {
        let pc_args = |pkgs: &[&str], flag: &str| {
            let mut p = Command::new("pkg-config");
            if std::env::var_os("PKG_CONFIG_PATH").is_none() {
                let extra = if is_apple {
                    let found: Vec<&str> = [
                        "/opt/homebrew/lib/pkgconfig",
                        "/opt/homebrew/opt/sdl3/lib/pkgconfig",
                        "/opt/homebrew/opt/sdl3_ttf/lib/pkgconfig",
                    ]
                    .into_iter()
                    .filter(|d| Path::new(d).is_dir())
                    .collect();
                    if found.is_empty() { None } else { Some(found.join(":")) }
                } else if Path::new("/opt/slime-desktop/prefix/lib/pkgconfig").is_dir() {
                    Some("/opt/slime-desktop/prefix/lib/pkgconfig".to_owned())
                } else {
                    None
                };
                if let Some(val) = extra {
                    p.env("PKG_CONFIG_PATH", val);
                }
            }
            p.arg(flag).args(pkgs).output()
        };
        let pc_flags = |pkgs: &[&str]| {
            let cflags = pc_args(pkgs, "--cflags").ok()?;
            let libs = pc_args(pkgs, "--libs").ok()?;
            if !cflags.status.success() || !libs.status.success() {
                return None;
            }
            let cflags = shlex::split(&String::from_utf8(cflags.stdout).ok()?)?;
            let libs = shlex::split(&String::from_utf8(libs.stdout).ok()?)?;
            Some((cflags, libs))
        };
        let (pc_flags, has_ttf) = match pc_flags(&["sdl3", "sdl3-ttf"]) {
            Some(flags) => (Some(flags), true),
            None => (pc_flags(&["sdl3"]), false),
        };
        if let Some((cflags, libs)) = pc_flags {
            cap_cflags.push("-DSLIME_HAS_SDL3".to_owned());
            if has_ttf {
                cap_cflags.push("-DSLIME_HAS_SDL3_TTF".to_owned());
            }
            cap_cflags.extend(cflags);
            cap_link_args.extend(libs);
            if is_apple {
                if Path::new("/opt/homebrew/lib").is_dir()
                    && !cap_link_args.iter().any(|arg| arg.contains("/opt/homebrew/lib"))
                {
                    cap_link_args.push("-Wl,-rpath,/opt/homebrew/lib".to_owned());
                }
            } else if Path::new("/opt/slime-desktop/prefix/lib").is_dir()
                && !cap_link_args.iter().any(|arg| arg.contains("/opt/slime-desktop/prefix/lib"))
            {
                cap_link_args.push("-Wl,-rpath,/opt/slime-desktop/prefix/lib".to_owned());
            }
        }
        if uses_desktop_a11y {
            if let Some((ak_inc, ak_lib)) = find_native_accesskit(is_apple) {
                cap_cflags.push("-DSLIME_HAS_ACCESSKIT".to_owned());
                cap_cflags.push(format!("-I{}", ak_inc.display()));
                if is_apple && ak_lib.join("libaccesskit.a").is_file() {
                    cap_link_args.push(ak_lib.join("libaccesskit.a").display().to_string());
                } else {
                    cap_link_args.push(format!("-L{}", ak_lib.display()));
                    cap_link_args.push(format!("-Wl,-rpath,{}", ak_lib.display()));
                    cap_link_args.push("-laccesskit".to_owned());
                }
            }
        }
        if is_apple {
            for fw in ["AppKit", "Foundation", "CoreGraphics"] {
                cap_link_args.push("-framework".to_owned());
                cap_link_args.push(fw.to_owned());
            }
        }
    } else if uses_cap_desktop && is_win && is_cross {
        let win_prefix = std::env::var_os("SLIME_WINDOWS_SDL3_DIR")
            .map(PathBuf::from)
            .filter(|p| p.join("include/SDL3/SDL.h").is_file())
            .or_else(|| {
                let p = PathBuf::from("/opt/slime-desktop/win-prefix");
                p.join("include/SDL3/SDL.h").is_file().then_some(p)
            });
        if let Some(ref prefix) = win_prefix {
            cap_cflags.push("-DSLIME_HAS_SDL3".to_owned());
            cap_cflags.push(format!("-I{}", prefix.join("include").display()));
            cap_link_args.push(format!("-L{}", prefix.join("lib").display()));
            cap_link_args.push("-lSDL3".to_owned());
            if prefix.join("include/SDL3_ttf/SDL_ttf.h").is_file() {
                cap_cflags.push("-DSLIME_HAS_SDL3_TTF".to_owned());
                cap_link_args.push("-lSDL3_ttf".to_owned());
            }
        }
        if uses_desktop_a11y {
            let mut ak_roots = Vec::new();
            for var in ["SLIME_WINDOWS_ACCESSKIT_DIR", "SLIME_ACCESSKIT_DIR"] {
                if let Some(dir) = std::env::var_os(var) {
                    ak_roots.push(PathBuf::from(dir));
                }
            }
            if let Some(ref prefix) = win_prefix {
                ak_roots.push(prefix.clone());
            }
            ak_roots.push(PathBuf::from("/opt/slime-desktop/win-prefix"));
            ak_roots.push(PathBuf::from(
                "/opt/slime-desktop/src/accesskit-c/accesskit-c-0.24.0",
            ));
            if let Some((ak_inc, ak_lib)) = find_windows_accesskit(triple, &ak_roots) {
                cap_cflags.push("-DSLIME_HAS_ACCESSKIT".to_owned());
                cap_cflags.push(format!("-I{}", ak_inc.display()));
                cap_link_args.push(format!("-L{}", ak_lib.display()));
                cap_link_args.push("-laccesskit".to_owned());
            }
        }
    }
    if is_win && !cap_link_args.iter().any(|arg| arg == "-lws2_32") {
        cap_link_args.push("-lws2_32".to_owned());
    }
    if is_win && !cap_link_args.iter().any(|arg| arg == "-lshell32") {
        cap_link_args.push("-lshell32".to_owned());
    }
    if uses_http_ffi {
        if is_cross {
            let _ = fs::remove_dir_all(&tmp);
            return Err(CodegenError::new(format!(
                "cross-compiling HTTP/WebSocket runtime is not supported for `{triple}`"
            )));
        }
        let lib_path = ensure_net_ffi_staticlib(&tmp)?;
        cap_link_args.push(lib_path.display().to_string());
        if is_win {
            for lib in ["ntdll", "userenv", "ws2_32", "dbghelp", "synchronization"] {
                cap_link_args.push(format!("-l{lib}"));
            }
        }
    }
    let rt_rec_c_path = tmp.join("slime_runtime_record.c");
    if record_enabled {
        fs::write(
            tmp.join("slime_record.h"),
            include_str!("../../../runtime/slime-rt-record/slime_record.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_record.h: {e}")))?;
        fs::write(
            &rec_c_path,
            include_str!("../../../runtime/slime-rt-record/slime_record.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_record.c: {e}")))?;
        fs::write(
            &rt_rec_c_path,
            include_str!("../../../runtime/slime-rt-record/slime_runtime_record.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_runtime_record.c: {e}")))?;
        fs::write(
            tmp.join("slime_checkpoint.h"),
            include_str!("../../../runtime/slime-rt-checkpoint/slime_checkpoint.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_checkpoint.h: {e}")))?;
        fs::write(
            &ckpt_c_path,
            include_str!("../../../runtime/slime-rt-checkpoint/slime_checkpoint.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_checkpoint.c: {e}")))?;
    }
    if uses_tasks {
        fs::write(
            tmp.join("slime_tasks.h"),
            include_str!("../../../runtime/slime-rt-tasks/slime_tasks.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_tasks.h: {e}")))?;
        fs::write(
            &tasks_c_path,
            include_str!("../../../runtime/slime-rt-tasks/slime_tasks.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_tasks.c: {e}")))?;
    }

    let cr_cc = cross_gcc.map_or("clang", |(gcc, _)| gcc);
    let cr_objs = match compile_cr_math_objects_with_cc(
        &tmp,
        llvm_ir,
        cr_cc,
        is_cross.then_some(triple),
        &[],
    ) {
        Ok(objs) => objs,
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };

    let mut clang_cmd = Command::new("clang");
    if is_cross {
        clang_cmd.args(["-target", triple]);
    }
    if debug {
        clang_cmd.arg("-g");
        if out_path != published_path {
            clang_cmd.arg(format!(
                "-fdebug-prefix-map={}={}",
                shim_path.display(),
                published_path.with_extension("shim.c").display()
            ));
        }
    }
    if let Some(cpu_flag) = options.target_cpu.clang_flag(triple) {
        clang_cmd.arg(cpu_flag);
    }
    clang_cmd.arg("-ffp-contract=off").arg(options.opt_level.as_flag());
    let release = options.profile == slime_mir::BuildProfile::Release;
    let linux = triple.contains("linux") || (triple.is_empty() && cfg!(target_os = "linux"));
    // --gc-sections can only discard an unused function or constant if it
    // occupies its own section. Include these flags in each unit's cache key.
    if release && linux {
        clang_cmd.args(["-ffunction-sections", "-fdata-sections"]);
    }
    let has_cap_c = !cap_c_srcs.is_empty();
    let output = if let Some((gcc, gcc_has_pthread)) = cross_gcc {
        if !is_win {
            clang_cmd.arg("-fPIC");
        }
        let mut ir_objs = if let Some(units) = units {
            units.compile(&clang_cmd, &ll_path, &tmp).inspect_err(|_| {
                let _ = fs::remove_dir_all(&tmp);
            })?
        } else {
            Vec::new()
        };
        if ir_objs.is_empty() {
            let obj_path = tmp.join("module.o");
            let obj_out = clang_cmd
                .args(["-c", "-x", "ir"])
                .arg(&ll_path)
                .arg("-o")
                .arg(&obj_path)
                .output()
                .map_err(|e| CodegenError::new(format!("failed to invoke clang: {e}")))?;
            if !obj_out.status.success() {
                let _ = fs::remove_dir_all(&tmp);
                return Err(CodegenError::new(format!(
                    "clang cross object build failed for `{triple}`:\n{}",
                    String::from_utf8_lossy(&obj_out.stderr)
                )));
            }
            ir_objs.push(obj_path);
        }
        let mut cmd = Command::new(gcc);
        if debug {
            cmd.arg("-g");
        }
        cmd.arg("-ffp-contract=off").arg(options.opt_level.as_flag());
        if options.profile == slime_mir::BuildProfile::Release {
            cmd.args(["-ffunction-sections", "-fdata-sections"]);
        }
        cmd.args(&ir_objs).args(&cr_objs);
        if has_shim || record_enabled || uses_tasks || has_cap_c {
            cmd.arg("-I").arg(&tmp);
            if has_shim && uses_trap_site {
                cmd.arg(&rt_c_path);
            }
            if record_enabled || uses_tasks || has_cap_c {
                cmd.arg("-std=c11");
            }
            for flag in &cap_cflags {
                cmd.arg(flag);
            }
            if record_enabled {
                cmd.arg("-DSLIME_RECORD_HEAP=1")
                    .arg(&rec_c_path).arg(&rt_rec_c_path).arg(&ckpt_c_path);
            }
            if uses_tasks {
                cmd.arg(&tasks_c_path);
            }
            for src in &cap_c_srcs {
                cmd.arg(src);
            }
            if has_shim {
                cmd.arg(&shim_path);
            }
        }
        cmd.arg("-o").arg(out_path);
        if !is_win {
            cmd.arg("-lm");
        }
        if options.profile == slime_mir::BuildProfile::Release {
            cmd.arg("-Wl,--gc-sections");
            if record_enabled {
                cmd.args(["-Wl,-u,slime_record_cap", "-Wl,-u,slime_ckpt_snapshot"]);
            }
        }
        if uses_threads && gcc_has_pthread {
            if is_win {
                cmd.args(["-Wl,-Bstatic", "-lwinpthread", "-Wl,-Bdynamic"]);
            } else {
                cmd.arg("-pthread");
            }
        }
        for arg in &cap_link_args {
            cmd.arg(arg);
        }
        for lib in extra_link_libs {
            cmd.arg(format!("-l{lib}"));
        }
        cmd.output()
            .map_err(|e| CodegenError::new(format!("failed to invoke {gcc}: {e}")))?
    } else {
        let bridges = if release && !is_cross && (linux || is_apple) && cap_c_srcs.len() > 1 {
            Some(runtime_objects::compile(
                &clang_cmd, &tmp, &cap_c_srcs, &cap_cflags, uses_threads, record_enabled,
            ).inspect_err(|_| {
                let _ = fs::remove_dir_all(&tmp);
            })?)
        } else {
            None
        };
        let mut cmd = clang_cmd;
        if (is_cross && command_exists(if is_msvc { "lld-link" } else { "lld" }))
            || (!is_cross && release && linux && command_exists("ld.lld"))
        {
            cmd.arg("-fuse-ld=lld");
        }
        if let Some(units) = units {
            let objects = units.compile(&cmd, &ll_path, &tmp).inspect_err(|_| {
                let _ = fs::remove_dir_all(&tmp);
            })?;
            if objects.is_empty() {
                cmd.args(["-x", "ir"]).arg(&ll_path);
            } else {
                cmd.args(["-x", "none"]).args(objects);
            }
        } else {
            cmd.args(["-x", "ir"]).arg(&ll_path);
        }
        if !cr_objs.is_empty() {
            cmd.arg("-x").arg("none");
            for obj in &cr_objs {
                cmd.arg(obj);
            }
        }
        if has_shim || record_enabled || uses_tasks || has_cap_c {
            cmd.arg("-x").arg("c").arg("-I").arg(&tmp);
            if has_shim && uses_trap_site {
                cmd.arg(&rt_c_path);
            }
            if record_enabled || uses_tasks || has_cap_c {
                cmd.arg("-std=c11");
            }
            for flag in &cap_cflags {
                cmd.arg(flag);
            }
            if record_enabled {
                cmd.arg("-DSLIME_RECORD_HEAP=1")
                    .arg(&rec_c_path).arg(&rt_rec_c_path).arg(&ckpt_c_path);
            }
            if uses_tasks {
                cmd.arg(&tasks_c_path);
            }
            if let Some(objects) = bridges {
                cmd.args(["-x", "none"]).args(objects).args(["-x", "c"]);
            } else {
                cmd.args(&cap_c_srcs);
            }
            if has_shim {
                cmd.arg(&shim_path);
            }
            if !cap_objc_srcs.is_empty() {
                cmd.args(["-x", "objective-c", "-fobjc-arc"]);
                for src in &cap_objc_srcs {
                    cmd.arg(src);
                }
            }
            cmd.arg("-x").arg("none");
        }
        cmd.arg("-o").arg(out_path);
        if !is_msvc {
            cmd.arg("-lm");
        }
        if options.profile == slime_mir::BuildProfile::Release {
            if is_apple {
                cmd.arg("-Wl,-dead_strip");
                if record_enabled {
                    cmd.args(["-Wl,-u,_slime_record_cap", "-Wl,-u,_slime_ckpt_snapshot"]);
                }
                // ld64 emits N_OSO records for archive members with debug info.
                // Their paths contain the per-link private staging directory,
                // changing even a locked rebuild and disclosing the build path.
                // Preserve the complete symbol table for explicit debug builds.
                if !debug {
                    cmd.arg("-Wl,-S");
                }
            } else if is_win {
                if record_enabled {
                    cmd.args([
                        "-Wl,/include:slime_record_cap",
                        "-Wl,/include:slime_ckpt_snapshot",
                    ]);
                }
            } else {
                cmd.arg("-Wl,--gc-sections");
                if record_enabled {
                    cmd.args(["-Wl,-u,slime_record_cap", "-Wl,-u,slime_ckpt_snapshot"]);
                }
            }
        }
        if uses_threads && !is_msvc {
            cmd.arg("-pthread");
        }
        for arg in &cap_link_args {
            cmd.arg(arg);
        }
        for lib in extra_link_libs {
            cmd.arg(format!("-l{lib}"));
        }
        cmd.output()
            .map_err(|e| CodegenError::new(format!("failed to invoke clang: {}", e)))?
    };
    let _ = fs::remove_dir_all(&tmp);
    if !output.status.success() {
        let hint = if is_msvc && is_cross {
            "\nhint: linking a Windows MSVC `.exe` requires MSVC CRT/SDK libraries; use `--target native --target-triple x86_64-pc-windows-gnu` for a MinGW `.exe`, or `--lib --target windows-x86_64-msvc` for a COFF `.obj`/`.lib`"
        } else {
            ""
        };
        return Err(CodegenError::new(format!(
            "clang native build failed:\n{}{hint}",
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

/// Strip symbol tables from a release native executable, reporting any failure.
pub fn strip_native_binary(path: &Path, triple: &str) -> Result<(), CodegenError> {
    if is_windows_triple(triple) {
        return Ok(());
    }
    let is_apple = triple.contains("apple") || (triple.is_empty() && cfg!(target_os = "macos"));
    let tool = if is_cross_triple(triple) {
        let (arch, os) = triple_arch_os(triple);
        match (arch, os) {
            ("aarch64", "linux") if command_exists("aarch64-linux-gnu-strip") => "aarch64-linux-gnu-strip",
            ("x86_64", "linux") if command_exists("x86_64-linux-gnu-strip") => "x86_64-linux-gnu-strip",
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
        let mut bc_cmd = Command::new("clang");
        if let Some(flag) = &cpu_flag {
            bc_cmd.arg(flag);
        }
        if !is_windows_triple(triple) {
            bc_cmd.arg("-fPIC");
        }
        run(bc_cmd.args(["-x", "ir", "-emit-llvm", "-c"]).arg(&ll).arg("-o").arg(&bc))?;
        let mut c_cmd = Command::new("clang");
        c_cmd.current_dir(&tmp);
        if let Some(flag) = &cpu_flag {
            c_cmd.arg(flag);
        }
        if !is_windows_triple(triple) {
            c_cmd.arg("-fPIC");
        }
        let linked = run(c_cmd.args([
            "-std=c11", "-S", "-emit-llvm", "-O1", "-Xclang", "-disable-llvm-passes",
            "-Xclang", "-mlink-bitcode-file", "-Xclang", "module.bc", "exports.c", "-o", "-",
        ]))?;
        String::from_utf8(linked).map_err(|e| CodegenError::new(format!("invalid LLVM output: {e}")))
    })();
    let _ = fs::remove_dir_all(tmp);
    result
}
