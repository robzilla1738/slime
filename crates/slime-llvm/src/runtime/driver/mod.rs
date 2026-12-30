mod runtime_objects;

use std::collections::BTreeMap;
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

pub fn find_openssl_prefix() -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(dir) = std::env::var_os("OPENSSL_DIR") {
        candidates.push(PathBuf::from(dir).display().to_string());
    }
    if cfg!(target_os = "windows") {
        for candidate in [r"C:\Program Files\OpenSSL", r"C:\OpenSSL-Win64", r"C:\OpenSSL"] {
            candidates.push(candidate.to_owned());
        }
    }
    for candidate in [
        "/opt/homebrew/opt/openssl@4",
        "/opt/homebrew/opt/openssl",
        "/usr/local/opt/openssl@4",
        "/opt/homebrew/opt/openssl@3",
        "/usr/local/opt/openssl@3",
        "/usr",
    ] {
        candidates.push(candidate.to_owned());
    }
    for candidate in candidates {
        let hdr = Path::new(&candidate).join("include/openssl/ssl.h");
        if hdr.exists() {
            return Some(candidate);
        }
    }
    None
}

fn find_lib_recursive(dir: &Path, names: &[&str], depth: usize) -> Option<PathBuf> {
    if depth == 0 || !dir.is_dir() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let file = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if names.iter().any(|name| file == *name) {
                return Some(path);
            }
        } else if path.is_dir() {
            subdirs.push(path);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_lib_recursive(&sub, names, depth - 1) {
            return Some(found);
        }
    }
    None
}

pub fn find_openssl_libs(prefix: &str) -> Option<(PathBuf, PathBuf)> {
    let root = Path::new(prefix);
    let direct = [
        root.join("lib/VC/x64/MD"),
        root.join("lib/VC/x64/MDd"),
        root.join("lib/VC/x64"),
        root.join("lib"),
        root.join("lib64"),
    ];
    for dir in &direct {
        for (ssl_name, crypto_name) in [
            ("libssl.lib", "libcrypto.lib"),
            ("ssl.lib", "crypto.lib"),
        ] {
            let ssl = dir.join(ssl_name);
            let crypto = dir.join(crypto_name);
            if ssl.is_file() && crypto.is_file() {
                return Some((ssl, crypto));
            }
        }
    }
    for libdir in [root.join("lib"), root.join("lib64")] {
        if let Some(ssl) = find_lib_recursive(&libdir, &["libssl.lib"], 4) {
            if let Some(crypto) = find_lib_recursive(&libdir, &["libcrypto.lib"], 4) {
                return Some((ssl, crypto));
            }
        }
    }
    None
}

pub fn find_sqlite_dir() -> Option<PathBuf> {
    let raw = std::env::var_os("SLIME_SQLITE_DIR")?;
    let dir = PathBuf::from(raw);
    dir.join("sqlite3.h").is_file().then_some(dir)
}

fn source_net_ffi_root(exe: &Path, build_root: &Path) -> Option<PathBuf> {
    // A compiler built in a temporary worktree can outlive that worktree.
    // Prefer the checkout that contains the executable before the path baked
    // into the build, so shared target directories remain usable after a move.
    exe.ancestors()
        .map(|ancestor| ancestor.join("crates/slime-net/ffi"))
        .chain(std::iter::once(build_root.join("../slime-net/ffi")))
        .find(|root| root.join("Cargo.toml").is_file())
}

fn ensure_net_ffi_staticlib(staging: &Path) -> Result<PathBuf, CodegenError> {
    let lib_name = if cfg!(target_os = "windows") {
        "slime_net_ffi.lib"
    } else {
        "libslime_net_ffi.a"
    };
    let exe = std::env::current_exe().map_err(|e| {
        CodegenError::new(format!("cannot locate the running Slime compiler: {e}"))
    })?;
    let data = exe.parent().and_then(Path::parent).map(|prefix| prefix.join("share/slime"));
    if option_env!("SLIME_PACKAGED").is_some() || data.as_ref().is_some_and(|path| path.is_dir()) {
        return data.map(|dir| dir.join("lib").join(lib_name)).filter(|path| path.is_file()).ok_or_else(|| {
            CodegenError::new("installed Slime HTTP library is missing, reinstall the matching SDK")
        });
    }
    // Only source builds use Cargo. Let it validate fingerprints instead of
    // accepting any preexisting archive from a previous checkout.
    let root = source_net_ffi_root(&exe, Path::new(env!("CARGO_MANIFEST_DIR"))).ok_or_else(|| {
        CodegenError::new("Slime HTTP source library is missing from this checkout")
    })?;
    let target = root.join("target");
    // Cargo may unlink its top-level archive alias even on a warm build.
    // Its own lock ends when Cargo exits, before clang opens that alias.
    // Serialize validation and snapshotting only. Concurrent linkers consume
    // private archives and installed SDKs never need a writable library dir.
    let staging_error = |e| CodegenError::new(format!("cannot stage slime-net-ffi: {e}"));
    fs::create_dir_all(&target).map_err(staging_error)?;
    let guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(target.join(".slime-ffi.lock"))
        .map_err(staging_error)?;
    guard.lock().map_err(staging_error)?;
    let lib = target.join("release").join(lib_name);
    let out = Command::new("cargo")
        .current_dir(&root)
        .args(["build", "--offline", "--locked", "--release", "--target-dir"])
        .arg(target)
        .output()
        .map_err(|e| CodegenError::new(format!("failed to invoke cargo for slime-net-ffi: {e}")))?;
    if !out.status.success() {
        return Err(CodegenError::new(format!(
            "slime-net-ffi build failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    let private = staging.join(lib_name);
    fs::copy(lib, &private).map_err(staging_error)?;
    Ok(private)
}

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

/// Returns `true` when `triple` targets Windows (falling back to the host OS when empty).
pub fn is_windows_triple(triple: &str) -> bool {
    triple.contains("windows") || (triple.is_empty() && cfg!(target_os = "windows"))
}

/// AccessKit include and library directories used when linking a native Desktop app.
pub fn find_native_accesskit(is_apple: bool) -> Option<(PathBuf, PathBuf)> {
    let mut ak_candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Some(dir) = std::env::var_os("SLIME_ACCESSKIT_DIR") {
        let root = PathBuf::from(dir);
        ak_candidates.push((root.join("include"), root.join("lib")));
        if is_apple && cfg!(target_arch = "aarch64") {
            ak_candidates.push((root.join("include"), root.join("lib/macos/arm64/static")));
        }
    }
    if is_apple && cfg!(target_arch = "aarch64") {
        if let Some(home) = std::env::var_os("HOME") {
            let root = PathBuf::from(home).join(".cache/slime-desktop/accesskit-c-0.24.0");
            ak_candidates.push((root.join("include"), root.join("lib/macos/arm64/static")));
        }
    }
    ak_candidates.push((
        PathBuf::from("/opt/slime-desktop/prefix/include"),
        PathBuf::from("/opt/slime-desktop/prefix/lib"),
    ));
    ak_candidates.into_iter().find(|(inc, lib)| {
        inc.join("accesskit.h").is_file()
            && (lib.join("libaccesskit.a").is_file() || lib.join("libaccesskit.so").is_file())
    })
}

fn find_windows_accesskit(triple: &str, roots: &[PathBuf]) -> Option<(PathBuf, PathBuf)> {
    let arch_sub = triple
        .starts_with("x86_64-")
        .then_some("lib/windows/x86_64/mingw/shared");
    for root in roots {
        let inc = root.join("include");
        if !inc.join("accesskit.h").is_file() {
            continue;
        }
        let flat_lib = root.join("lib");
        if flat_lib.join("libaccesskit.a").is_file() {
            return Some((inc, flat_lib));
        }
        if let Some(sub) = arch_sub {
            let sub_lib = root.join(sub);
            if sub_lib.join("libaccesskit.a").is_file() {
                return Some((inc, sub_lib));
            }
        }
    }
    None
}

fn triple_arch_os(triple: &str) -> (&str, &str) {
    let arch = match triple.split('-').next().unwrap_or("") {
        "arm64" | "aarch64" => "aarch64",
        "amd64" | "x86_64" => "x86_64",
        other => other,
    };
    let os = if triple.contains("windows") {
        "windows"
    } else if triple.contains("apple") || triple.contains("darwin") {
        "darwin"
    } else if triple.contains("linux") {
        "linux"
    } else {
        ""
    };
    (arch, os)
}

/// Returns `true` when `triple` targets a different CPU architecture or OS than the host.
/// Ignores vendor differences (such as `unknown` vs `pc`) on matching arch/OS triples.
pub fn is_cross_triple(triple: &str) -> bool {
    if triple.is_empty() {
        return false;
    }
    triple_arch_os(triple) != triple_arch_os(crate::emit::host_triple())
}

fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|dirs| {
        std::env::split_paths(&dirs).any(|dir| {
            let candidate = dir.join(name);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                candidate.is_file()
                    && candidate.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                candidate.is_file()
            }
        })
    })
}

fn find_cross_gcc(triple: &str, needs_threads: bool) -> Option<(&'static str, bool)> {
    let (arch, os) = triple_arch_os(triple);
    match (arch, os) {
        ("aarch64", "linux") if command_exists("aarch64-linux-gnu-gcc") => {
            Some(("aarch64-linux-gnu-gcc", true))
        }
        ("x86_64", "linux") if command_exists("x86_64-linux-gnu-gcc") => {
            Some(("x86_64-linux-gnu-gcc", true))
        }
        ("x86_64", "windows") if triple.contains("gnu") => {
            if needs_threads && command_exists("x86_64-w64-mingw32-gcc-posix") {
                Some(("x86_64-w64-mingw32-gcc-posix", true))
            } else if command_exists("x86_64-w64-mingw32-gcc") {
                Some(("x86_64-w64-mingw32-gcc", false))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Compile only the correctly-rounded C math objects needed by `llvm_ir`.
/// Returns an empty list when `llvm_ir` references no `__slime_cr_*` symbols (0 B overhead).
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
    let debug = llvm_ir.contains("!llvm.dbg.cu = ");
    let shim_path = if debug {
        out_path.with_extension("shim.c")
    } else {
        tmp.join("shim.c")
    };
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
        stage("slime_win32.h", include_str!("../../../../../runtime/win32-compat/slime_win32.h"))?;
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
    let uses_trap_site = options.trap_mode == TrapMode::TrapSite
        || llvm_ir.contains("@__slime_trap_site(");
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
                include_str!("../../../../../runtime/slime-rt-c/slime_rt.h"),
            )
            .map_err(|e| CodegenError::new(format!("failed to stage slime_rt.h: {e}")))?;
            fs::write(
                &rt_c_path,
                include_str!("../../../../../runtime/slime-rt-c/slime_rt.c"),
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
    let uses_tasks = llvm_ir.contains("@slime_task_")
        || llvm_ir.contains("@slime_chan_")
        || llvm_ir.contains("@slime_lock_")
        || llvm_ir.contains("@slime_par_for_reduce(");
    let uses_cap_clock = llvm_ir.contains("@slime_cap_clock_");
    let uses_cap_fs = llvm_ir.contains("@slime_cap_fs_");
    let uses_cap_db = llvm_ir.contains("@slime_cap_db_");
    let uses_cap_process = llvm_ir.contains("@slime_cap_process_");
    let uses_cap_http = llvm_ir.contains("@slime_cap_http_");
    let uses_cap_ws = llvm_ir.contains("@slime_cap_ws_");
    let uses_cap_tls = llvm_ir.contains("@slime_cap_tls_") || llvm_ir.contains("@slime_tls_");
    let uses_cap_net = llvm_ir.contains("@slime_cap_net_") || uses_cap_tls;
    let uses_cap_desktop = llvm_ir.contains("@slime_cap_desktop_");
    let uses_http_ffi =
        uses_cap_http || uses_cap_ws || llvm_ir.contains("@slime_http_v1_") || llvm_ir.contains("@slime_ws_v1_");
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
            include_str!("../../../../../runtime/slime-rt-io/slime_cap_clock.c"),
        )?;
    }
    if uses_cap_process {
        if ["read_bytes", "write_bytes", "flush"].iter().any(|name| llvm_ir.contains(&format!("@slime_cap_process_{name}("))) {
            cap_cflags.push("-DSLIME_BINARY_STDIO".to_owned());
        }
        stage_c(
            "slime_cap_process.c",
            include_str!("../../../../../runtime/slime-rt-io/slime_cap_process.c"),
        )?;
        if record_enabled {
            cap_cflags.push("-DSLIME_STORE_RECORDING".to_owned());
        }
    }
    if uses_cap_fs {
        stage_c("slime_io.h", include_str!("../../../../../runtime/slime-rt-io/slime_io.h"))?;
        stage_c("slime_io.c", include_str!("../../../../../runtime/slime-rt-io/slime_io.c"))?;
        stage_c("slime_io_v1.h", include_str!("../../../../../runtime/slime-rt-io/slime_io_v1.h"))?;
        stage_c("slime_io_v1.c", include_str!("../../../../../runtime/slime-rt-io/slime_io_v1.c"))?;
        stage_c("slime_cap_fs.c", include_str!("../../../../../runtime/slime-rt-io/slime_cap_fs.c"))?;
        if !record_enabled {
            cap_cflags.push("-DSLIME_IO_NO_RECORD".to_owned());
        }
    }
    if uses_cap_net {
        if !uses_cap_fs {
            stage_c("slime_io.h", include_str!("../../../../../runtime/slime-rt-io/slime_io.h"))?;
            stage_c("slime_io_v1.h", include_str!("../../../../../runtime/slime-rt-io/slime_io_v1.h"))?;
            if !record_enabled {
                cap_cflags.push("-DSLIME_IO_NO_RECORD".to_owned());
            }
        }
        stage_c("slime_net_v1.c", include_str!("../../../../../runtime/slime-rt-io/slime_net_v1.c"))?;
        stage_c("slime_cap_net.c", include_str!("../../../../../runtime/slime-rt-io/slime_cap_net.c"))?;
        if uses_tasks {
            cap_cflags.push("-DSLIME_HAS_TASKS".to_owned());
        }
        if record_enabled {
            cap_cflags.push("-DSLIME_STORE_RECORDING".to_owned());
        }
    }
    if uses_cap_http || uses_cap_ws {
        stage_c("slime_http_v1.h", include_str!("../../../../../runtime/slime-rt-io/slime_http_v1.h"))?;
        if uses_cap_http {
            stage_c("slime_cap_http.c", include_str!("../../../../../runtime/slime-rt-io/slime_cap_http.c"))?;
        }
        if uses_cap_ws {
            stage_c("slime_cap_ws.c", include_str!("../../../../../runtime/slime-rt-io/slime_cap_ws.c"))?;
        }
    }
    if uses_cap_db {
        stage_c("slime_store.h", include_str!("../../../../../runtime/slime-rt-store/slime_store.h"))?;
        stage_c("slime_store.c", include_str!("../../../../../runtime/slime-rt-store/slime_store.c"))?;
        stage_c("slime_cap_db.c", include_str!("../../../../../runtime/slime-rt-store/slime_cap_db.c"))?;
        if record_enabled {
            cap_cflags.push("-DSLIME_STORE_RECORDING".to_owned());
            cap_cflags.push("-DSLIME_CAP_DB_ACTIVE".to_owned());
        }
        if llvm_ir.contains("@slime_cap_db_barrier(") {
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
        stage_c("slime_tls.h", include_str!("../../../../../runtime/slime-rt-tls/slime_tls.h"))?;
        stage_c("slime_tls.c", include_str!("../../../../../runtime/slime-rt-tls/slime_tls.c"))?;
        if llvm_ir.contains("@slime_cap_tls_") {
            stage_c("slime_cap_tls.c", include_str!("../../../../../runtime/slime-rt-tls/slime_cap_tls.c"))?;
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
            include_str!("../../../../../runtime/slime-rt-io/slime_io.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_io.h: {e}")))?;
        fs::write(
            desk_dir.join("slime_desktop_v1.h"),
            include_str!("../../../../../runtime/slime-rt-desktop/slime_desktop_v1.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_desktop_v1.h: {e}")))?;
        fs::write(
            desk_dir.join("slime_a11y_v1.h"),
            include_str!("../../../../../runtime/slime-rt-desktop/slime_a11y_v1.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_a11y_v1.h: {e}")))?;
        let d_v1 = desk_dir.join("slime_desktop_v1.c");
        fs::write(
            &d_v1,
            include_str!("../../../../../runtime/slime-rt-desktop/slime_desktop_v1.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_desktop_v1.c: {e}")))?;
        let d_a11y = desk_dir.join("slime_a11y_v1.c");
        fs::write(
            &d_a11y,
            include_str!("../../../../../runtime/slime-rt-desktop/slime_a11y_v1.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_a11y_v1.c: {e}")))?;
        let d_cap = desk_dir.join("slime_cap_desktop.c");
        fs::write(
            &d_cap,
            include_str!("../../../../../runtime/slime-rt-desktop/slime_cap_desktop.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_cap_desktop.c: {e}")))?;
        cap_c_srcs.push(d_v1);
        cap_c_srcs.push(d_a11y);
        cap_c_srcs.push(d_cap);
        cap_cflags.push(format!("-I{}", desk_dir.display()));
        cap_cflags.push("-DSLIME_HAS_A11Y".to_owned());
        if is_apple && !is_cross {
            fs::write(
                desk_dir.join("slime_menu_macos.h"),
                include_str!("../../../../../runtime/slime-rt-desktop/slime_menu_macos.h"),
            )
            .map_err(|e| CodegenError::new(format!("failed to stage slime_menu_macos.h: {e}")))?;
            let d_menu = desk_dir.join("slime_menu_macos.m");
            fs::write(
                &d_menu,
                include_str!("../../../../../runtime/slime-rt-desktop/slime_menu_macos.m"),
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
            include_str!("../../../../../runtime/slime-rt-record/slime_record.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_record.h: {e}")))?;
        fs::write(
            &rec_c_path,
            include_str!("../../../../../runtime/slime-rt-record/slime_record.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_record.c: {e}")))?;
        fs::write(
            &rt_rec_c_path,
            include_str!("../../../../../runtime/slime-rt-record/slime_runtime_record.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_runtime_record.c: {e}")))?;
        fs::write(
            tmp.join("slime_checkpoint.h"),
            include_str!("../../../../../runtime/slime-rt-checkpoint/slime_checkpoint.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_checkpoint.h: {e}")))?;
        fs::write(
            &ckpt_c_path,
            include_str!("../../../../../runtime/slime-rt-checkpoint/slime_checkpoint.c"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_checkpoint.c: {e}")))?;
    }
    if uses_tasks {
        fs::write(
            tmp.join("slime_tasks.h"),
            include_str!("../../../../../runtime/slime-rt-tasks/slime_tasks.h"),
        )
        .map_err(|e| CodegenError::new(format!("failed to stage slime_tasks.h: {e}")))?;
        fs::write(
            &tasks_c_path,
            include_str!("../../../../../runtime/slime-rt-tasks/slime_tasks.c"),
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
    cmd.arg("--target=wasm32-unknown-unknown")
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
        }
    }

    // Measure the final machine frames, including LLVM spills and byval
    // copies. The default linker stack can be smaller than a single frame.
    let obj = tmp.join("module.o");
    let mut compile = Command::new("clang");
    compile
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
    let stack = wasm_stack_size(&usage)?;
    cmd.arg(format!("-Wl,--stack-first,-z,stack-size={stack}"))
        .arg(&obj).arg("-o").arg(out_path);
    let prefix_map = format!("-ffile-prefix-map={}=/slime-build", tmp.display());
    let compile_c = |src: &Path, extra: &[String]| -> Result<PathBuf, CodegenError> {
        let obj = src.with_extension("o");
        let mut cc = Command::new("clang");
        cc.arg("--target=wasm32-unknown-unknown")
            .arg("-mcpu=generic")
            .arg("-fno-ident")
            .arg("-ffp-contract=off")
            .arg(&prefix_map)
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
    // LLVM can also recognize a checked multiply from a plain mul and
    // division guard, introducing __multi3 during optimization. The linker
    // garbage-collects the helper when the final code does not need it.
    if llvm_ir.contains(" mul i64 ")
        || ["smul", "umul"].iter().any(|op| {
            llvm_ir.contains(&format!("call {{ i64, i1 }} @llvm.{op}.with.overflow.i64("))
        })
    {
        let helper = tmp.join("wasm_multi3.c");
        fs::write(&helper, include_bytes!("../../wasm_multi3.c"))
            .map_err(|e| CodegenError::new(format!("cannot stage wasm multiply helper: {e}")))?;
        cmd.arg(compile_c(&helper, &[])?);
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

fn parse_and_maybe_strip_wasm(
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

/// Compile C entry points and link their checked declarations with the
/// Slime bodies before optimizing. Both inputs use the same Clang version.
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

#[cfg(all(test, unix))]
#[path = "../../profile/recorded_heap_test.rs"]
mod recorded_heap_test;

#[cfg(test)]
mod tests {
    use super::{parse_and_maybe_strip_wasm, unique_temp_dir, WasmLinkSymbol};
    use std::collections::HashSet;
    use std::fs;
    use std::thread;

    fn push_leb(out: &mut Vec<u8>, mut n: usize) {
        while n >= 0x80 {
            out.push((n as u8) | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }

    fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
        out.push(id);
        push_leb(out, payload.len());
        out.extend_from_slice(payload);
    }

    fn push_name(out: &mut Vec<u8>, name: &str) {
        push_leb(out, name.len());
        out.extend_from_slice(name.as_bytes());
    }

    #[test]
    fn finalized_wasm_symbols_match_code_offsets_and_strip_custom_sections() {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        // Import section (id 2): 1 imported function ("env"."imp") -> defined funcs start at index 1.
        let mut imp = vec![1];
        push_name(&mut imp, "env");
        push_name(&mut imp, "imp");
        imp.push(0);
        imp.push(0);
        push_section(&mut wasm, 2, &imp);
        // Export section (id 7): export func 2 as "entry_alias" (overridden by `name` section) and func 1 as "helper_exp".
        let mut exp = vec![2];
        push_name(&mut exp, "helper_exp");
        exp.extend_from_slice(&[0, 1]);
        push_name(&mut exp, "entry_alias");
        exp.extend_from_slice(&[0, 2]);
        push_section(&mut wasm, 7, &exp);
        // Code section (id 10): 2 defined bodies (4 B total at offset 1, 5 B total at offset 5).
        let code = [2, 3, 0, 0x41, 0x0b, 4, 0, 0x41, 0x07, 0x0b];
        push_section(&mut wasm, 10, &code);
        let core_len = wasm.len();
        // Custom `name` section (id 0): subsection 1 names func 2 as "entry" (leaving func 1 to export fallback).
        let mut sub = vec![1, 2];
        push_name(&mut sub, "entry");
        let mut name_sec = Vec::new();
        push_name(&mut name_sec, "name");
        name_sec.push(1);
        push_leb(&mut name_sec, sub.len());
        name_sec.extend_from_slice(&sub);
        push_section(&mut wasm, 0, &name_sec);
        // Extra custom section that must also be stripped.
        let mut prod = Vec::new();
        push_name(&mut prod, "producers");
        prod.push(0);
        push_section(&mut wasm, 0, &prod);

        let mut syms = Vec::new();
        let stripped = parse_and_maybe_strip_wasm(&wasm, true, Some(&mut syms))
            .expect("valid finalized wasm")
            .expect("stripped bytes");
        assert_eq!(stripped, &wasm[..core_len]);
        assert_eq!(
            syms,
            vec![
                WasmLinkSymbol { offset: 1, bytes: 4, name: "helper_exp".to_owned() },
                WasmLinkSymbol { offset: 5, bytes: 5, name: "entry".to_owned() },
            ]
        );
        // Unstripped debug path leaves module untouched.
        let mut dbg_syms = Vec::new();
        assert!(parse_and_maybe_strip_wasm(&wasm, false, Some(&mut dbg_syms))
            .expect("debug parse")
            .is_none());
        assert_eq!(dbg_syms, syms);
        // Truncated section fails explicitly.
        assert!(parse_and_maybe_strip_wasm(&wasm[..wasm.len() - 1], true, Some(&mut Vec::new())).is_err());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn http_source_follows_the_running_checkout() {
        let temp = unique_temp_dir("slime_ffi_source");
        let old = temp.join("old");
        let current = temp.join("current");
        for root in [&old, &current] {
            let ffi = root.join("crates/slime-net/ffi");
            fs::create_dir_all(&ffi).expect("create source fixture");
            fs::create_dir_all(root.join("crates/slime-llvm"))
                .expect("create compiler fixture");
            fs::write(ffi.join("Cargo.toml"), "[package]\nname = \"fixture\"\n")
                .expect("write source fixture");
        }
        let exe = current.join("target/release/slime");
        let build = old.join("crates/slime-llvm");
        assert_eq!(
            super::source_net_ffi_root(&exe, &build),
            Some(current.join("crates/slime-net/ffi"))
        );
        fs::remove_file(current.join("crates/slime-net/ffi/Cargo.toml"))
            .expect("remove current fixture");
        assert_eq!(
            super::source_net_ffi_root(&exe, &build),
            Some(build.join("../slime-net/ffi"))
        );
        fs::remove_dir_all(temp).expect("remove source fixtures");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn concurrent_http_links_have_private_archives() {
        let build = || {
            let staging = unique_temp_dir("slime_ffi_link");
            let lib = super::ensure_net_ffi_staticlib(&staging).expect("build the HTTP library");
            assert_eq!(lib.parent(), Some(staging.as_path()));
            (staging, lib)
        };
        let other = thread::spawn(build);
        let (first, a) = build();
        let (second, b) = other.join().expect("concurrent build");
        assert_ne!(a, b);
        let bytes = fs::read(a).expect("read first archive after both builds");
        assert!(bytes.starts_with(b"!<arch>\n"));
        assert_eq!(bytes.len(), fs::metadata(b).expect("second archive").len() as usize);
        let _ = fs::remove_dir_all(first);
        let _ = fs::remove_dir_all(second);
    }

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

    #[test]
    fn cross_triple_helpers_ignore_vendor_and_detect_windows() {
        let host = crate::emit::host_triple();
        assert!(!super::is_cross_triple(""));
        assert!(!super::is_cross_triple(host));
        if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
            assert!(!super::is_cross_triple("x86_64-unknown-linux-gnu"));
            assert!(!super::is_cross_triple("x86_64-pc-linux-gnu"));
            assert!(super::is_cross_triple("aarch64-unknown-linux-gnu"));
            assert!(super::is_cross_triple("x86_64-pc-windows-gnu"));
            assert!(super::is_cross_triple("x86_64-pc-windows-msvc"));
        } else if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
            assert!(!super::is_cross_triple("aarch64-apple-darwin"));
            assert!(super::is_cross_triple("x86_64-unknown-linux-gnu"));
            assert!(super::is_cross_triple("aarch64-unknown-linux-gnu"));
            assert!(super::is_cross_triple("x86_64-pc-windows-gnu"));
        }
        assert!(super::is_windows_triple("x86_64-pc-windows-gnu"));
        assert!(super::is_windows_triple("x86_64-pc-windows-msvc"));
        assert!(!super::is_windows_triple("aarch64-unknown-linux-gnu"));
    }

    #[test]
    fn find_windows_accesskit_prefers_flat_prefix_and_handles_release_layout() -> std::io::Result<()> {
        let base = unique_temp_dir("slime_ak_win_test");
        let flat = base.join("flat");
        fs::create_dir_all(flat.join("include"))?;
        fs::create_dir_all(flat.join("lib"))?;
        fs::write(flat.join("include/accesskit.h"), "")?;
        fs::write(flat.join("lib/libaccesskit.a"), "")?;

        let rel = base.join("release");
        fs::create_dir_all(rel.join("include"))?;
        fs::create_dir_all(rel.join("lib/windows/x86_64/mingw/shared"))?;
        fs::write(rel.join("include/accesskit.h"), "")?;
        fs::write(rel.join("lib/windows/x86_64/mingw/shared/libaccesskit.a"), "")?;

        assert_eq!(
            super::find_windows_accesskit("x86_64-pc-windows-gnu", &[flat.clone(), rel.clone()]),
            Some((flat.join("include"), flat.join("lib")))
        );
        assert_eq!(
            super::find_windows_accesskit("x86_64-pc-windows-gnu", std::slice::from_ref(&rel)),
            Some((rel.join("include"), rel.join("lib/windows/x86_64/mingw/shared")))
        );
        assert_eq!(
            super::find_windows_accesskit("aarch64-pc-windows-gnu", &[rel]),
            None
        );
        fs::remove_dir_all(&base)
    }
}
