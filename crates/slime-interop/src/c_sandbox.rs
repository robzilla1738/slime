//! Sandboxed C library isolation configuration and RPC dispatch shim generator
//! backed by `runtime/slime-rt-abi/slime_sandbox.{h,c}`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::abi::{AbiError, ExportModule};
use crate::c_emit::validate_c_names;

/// Hard upper bound for a single IPC sandbox frame (16 MiB, matching `slime_sandbox.h`).
pub const SANDBOX_MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;

/// Resource limits applied to an isolated C library worker process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Virtual memory limit (`RLIMIT_AS`), `0` to inherit.
    pub max_memory_bytes: u64,
    /// CPU time limit in seconds (`RLIMIT_CPU`), `0` to inherit.
    pub max_cpu_secs: u32,
    /// Open file descriptor limit (`RLIMIT_NOFILE`), `0` to inherit.
    pub max_open_files: u32,
    /// Per-call wall-clock timeout in milliseconds (`1..=600_000`).
    pub call_timeout_ms: u32,
    /// Max IPC frame length in bytes (`1..=SANDBOX_MAX_FRAME_BYTES`).
    pub max_frame_bytes: u32,
    /// Enforce OS filesystem confinement (`SLIME_SANDBOX_CONFINE_FS`).
    pub confine_fs: bool,
    /// Enforce OS network confinement (`SLIME_SANDBOX_CONFINE_NET`).
    pub confine_net: bool,
    /// Fail `slime_sandbox_spawn` if requested OS confinement cannot be enforced.
    pub strict_confinement: bool,
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self {
            max_memory_bytes: 256 * 1024 * 1024,
            max_cpu_secs: 30,
            max_open_files: 32,
            call_timeout_ms: 5_000,
            max_frame_bytes: 1024 * 1024,
            confine_fs: true,
            confine_net: true,
            strict_confinement: true,
        }
    }
}

impl SandboxPolicy {
    /// Validates sandbox limits before generating or spawning a worker.
    pub fn validate(&self) -> Result<(), AbiError> {
        if self.call_timeout_ms == 0 || self.call_timeout_ms > 600_000 {
            return Err(AbiError::InvalidIdent {
                kind: "sandbox call_timeout_ms out of range (1..=600000)",
                name: self.call_timeout_ms.to_string(),
            });
        }
        if self.max_frame_bytes == 0 || self.max_frame_bytes > SANDBOX_MAX_FRAME_BYTES {
            return Err(AbiError::InvalidIdent {
                kind: "sandbox max_frame_bytes out of range (1..=16MiB)",
                name: self.max_frame_bytes.to_string(),
            });
        }
        Ok(())
    }
}

/// Emits a C11 out-of-process RPC dispatch table wired to `slime_sandbox.h`
/// for `module`, enforcing `policy` and returning structured ABI errors on crash or timeout.
pub fn emit_sandbox_shim(
    module: &ExportModule,
    policy: &SandboxPolicy,
) -> Result<String, AbiError> {
    module.validate()?;
    validate_c_names(module)?;
    policy.validate()?;

    let mut out = String::new();
    let mod_upper = module.name.to_ascii_uppercase();
    let _ = writeln!(out, "/* Generated sandbox RPC shim for `{}`. */", module.name);
    out.push_str("#include \"slime_sandbox.h\"\n#include <stddef.h>\n#include <stdint.h>\n\n");
    let _ = writeln!(out, "static inline SlimeSandboxLimits slime_{}_sandbox_limits(void) {{", module.name);
    out.push_str("    SlimeSandboxLimits lim;\n");
    let _ = writeln!(out, "    lim.max_memory_bytes = {}ULL;", policy.max_memory_bytes);
    let _ = writeln!(out, "    lim.max_cpu_secs = {}u;", policy.max_cpu_secs);
    let _ = writeln!(out, "    lim.max_open_files = {}u;", policy.max_open_files);
    let _ = writeln!(out, "    lim.call_timeout_ms = {}u;", policy.call_timeout_ms);
    let _ = writeln!(out, "    lim.max_frame_bytes = {}u;", policy.max_frame_bytes);
    let mut cflags = Vec::new();
    if policy.confine_fs {
        cflags.push("SLIME_SANDBOX_CONFINE_FS");
    }
    if policy.confine_net {
        cflags.push("SLIME_SANDBOX_CONFINE_NET");
    }
    if policy.strict_confinement {
        cflags.push("SLIME_SANDBOX_CONFINE_STRICT");
    }
    let cflags_expr = if cflags.is_empty() {
        "0u".to_owned()
    } else {
        cflags.join(" | ")
    };
    let _ = writeln!(out, "    lim.confine_flags = {cflags_expr};");
    out.push_str("    return lim;\n}\n\n");
    let mut seen_ops = BTreeSet::new();
    for (idx, f) in module.functions.iter().enumerate() {
        let upper = f.name.to_ascii_uppercase();
        if !seen_ops.insert(upper) {
            return Err(AbiError::InvalidIdent {
                kind: "duplicate sandbox op macro (case-insensitive)",
                name: f.name.clone(),
            });
        }
        let _ = writeln!(
            out,
            "#define SLIME_{mod_upper}_OP_{} {}u",
            f.name.to_ascii_uppercase(),
            idx + 1
        );
    }
    out.push('\n');
    let _ = writeln!(
        out,
        "typedef int32_t (*Slime{}OpFn)(void *ctx, const uint8_t *req_ptr, size_t req_len, uint8_t *resp_buf, size_t resp_cap, size_t *out_resp_len);",
        module.name
    );
    let _ = writeln!(out, "typedef struct Slime{}DispatchTable {{", module.name);
    let _ = writeln!(out, "    void *ctx;");
    for f in &module.functions {
        let _ = writeln!(out, "    Slime{}OpFn op_{};", module.name, f.name);
    }
    let _ = writeln!(out, "}} Slime{}DispatchTable;\n", module.name);
    let _ = writeln!(
        out,
        "static inline int32_t slime_{}_sandbox_dispatch(\n\
         \x20   void *raw_ctx, uint32_t op, const uint8_t *req_ptr, size_t req_len,\n\
         \x20   uint8_t *resp_buf, size_t resp_cap, size_t *out_resp_len) {{",
        module.name
    );
    let _ = writeln!(out, "    Slime{}DispatchTable *tbl = (Slime{}DispatchTable *)raw_ctx;", module.name, module.name);
    out.push_str("    if (!tbl) return SLIME_ABI_ERR_NULL_PTR;\n");
    out.push_str("    switch (op) {\n");
    for f in &module.functions {
        let op_macro = format!("SLIME_{mod_upper}_OP_{}", f.name.to_ascii_uppercase());
        let _ = writeln!(out, "    case {op_macro}:");
        let _ = writeln!(
            out,
            "        return tbl->op_{} ? tbl->op_{}(tbl->ctx, req_ptr, req_len, resp_buf, resp_cap, out_resp_len) : SLIME_ABI_ERR_INVALID_ARG;",
            f.name, f.name
        );
    }
    out.push_str("    default: return SLIME_ABI_ERR_INVALID_ARG;\n    }\n}\n");
    Ok(out)
}

/// Explicit filesystem roots exposed to a confined bindgen preprocessor command.
#[derive(Debug, Clone, Default)]
pub(crate) struct BindgenSandboxPaths {
    #[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
    pub(crate) ro: Vec<PathBuf>,
    #[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
    pub(crate) rw: Vec<PathBuf>,
}

impl BindgenSandboxPaths {
    pub(crate) fn for_header(
        header: &Path,
        include_dirs: &[PathBuf],
        sysroot: Option<&Path>,
        out_dir: Option<&Path>,
    ) -> Self {
        let mut ro = Vec::new();
        push_header_dir(&mut ro, header);
        for dir in include_dirs {
            push_abs_if_present(&mut ro, dir);
        }
        if let Some(root) = sysroot {
            push_abs_if_present(&mut ro, root);
        }
        let mut rw = Vec::new();
        if let Some(dir) = out_dir {
            push_abs_if_present(&mut rw, dir);
        }
        Self { ro, rw }
    }
}

fn push_abs_if_present(dst: &mut Vec<PathBuf>, path: &Path) {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if !abs.as_os_str().is_empty() && abs != Path::new("/") && abs.exists() {
        dst.push(abs);
    }
}

fn push_header_dir(dst: &mut Vec<PathBuf>, header: &Path) {
    let abs = std::path::absolute(header).unwrap_or_else(|_| header.to_path_buf());
    let mut push_one = |p: &Path| {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() && parent != Path::new("/") && parent.exists() {
                dst.push(parent.to_path_buf());
                return;
            }
        }
        if !p.as_os_str().is_empty() && p != Path::new("/") && p.exists() {
            dst.push(p.to_path_buf());
        }
    };
    push_one(&abs);
    if let Ok(canon) = std::fs::canonicalize(&abs) {
        if canon != abs {
            push_one(&canon);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn copy_cmd_context(src: &Command, dst: &mut Command) {
    if let Some(dir) = src.get_current_dir() {
        dst.current_dir(dir);
    }
    for (k, v) in src.get_envs() {
        match v {
            Some(val) => {
                dst.env(k, val);
            }
            None => {
                dst.env_remove(k);
            }
        }
    }
}

#[cfg(any(target_os = "linux", test))]
const LINUX_BINDGEN_SYSTEM_RO: &[&str] = &[
    "/usr",
    "/lib",
    "/lib64",
    "/etc/ld.so.cache",
    "/etc/alternatives",
    "/proc/self",
];

#[cfg(any(target_os = "linux", test))]
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(any(target_os = "linux", test))]
fn resolve_linux_sandbox_helper(
    override_val: Option<&std::ffi::OsStr>,
    current_exe: Option<&Path>,
    bundled_root: Result<Option<PathBuf>, String>,
) -> Result<PathBuf, String> {
    if let Some(raw) = override_val {
        let path = PathBuf::from(raw);
        if raw.is_empty() || !path.is_absolute() {
            return Err(
                "SLIME_BINDGEN_SANDBOX must be an absolute path to slime-bindgen-sandbox"
                    .to_owned(),
            );
        }
        if !is_executable_file(&path) {
            return Err(format!(
                "SLIME_BINDGEN_SANDBOX target is not an executable file: {}",
                path.display()
            ));
        }
        return Ok(path);
    }
    if let Some(candidate) = current_exe
        .and_then(|p| p.canonicalize().ok())
        .and_then(|p| p.parent().map(|dir| dir.join("slime-bindgen-sandbox")))
    {
        if is_executable_file(&candidate) {
            return Ok(candidate);
        }
    }
    if let Some(root) = bundled_root? {
        if let Some(candidate) = root
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .map(|prefix| prefix.join("bin/slime-bindgen-sandbox"))
        {
            if is_executable_file(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(
        "OS bindgen sandbox confinement on Linux requires slime-bindgen-sandbox (set SLIME_BINDGEN_SANDBOX or install sibling bin/slime-bindgen-sandbox)"
            .to_owned(),
    )
}

#[cfg(any(target_os = "linux", test))]
fn wrap_linux_sandbox_command(
    helper: &Path,
    cmd: &Command,
    paths: &BindgenSandboxPaths,
    bundled_root: Option<&Path>,
) -> Command {
    let mut rw = BTreeSet::new();
    for path in paths.rw.iter().map(PathBuf::as_path).chain([Path::new("/dev/null")]) {
        if !path.as_os_str().is_empty() && path != Path::new("/") && path.exists() {
            rw.insert(path.to_path_buf());
        }
    }

    let mut ro = BTreeSet::new();
    let mut add_ro = |path: &Path| {
        if !path.as_os_str().is_empty()
            && path != Path::new("/")
            && path.exists()
            && !rw.contains(path)
        {
            ro.insert(path.to_path_buf());
        }
    };
    for sys in LINUX_BINDGEN_SYSTEM_RO {
        add_ro(Path::new(sys));
    }
    if let Some(root) = bundled_root {
        add_ro(root);
    }
    let program = Path::new(cmd.get_program());
    if program.is_absolute() {
        if let Some(dir) = program.parent() {
            add_ro(dir);
        }
    }
    for path in &paths.ro {
        add_ro(path);
    }

    let mut wrapped = Command::new(helper);
    for path in ro {
        wrapped.arg("--ro").arg(path);
    }
    for path in rw {
        wrapped.arg("--rw").arg(path);
    }
    wrapped.arg("--").arg(cmd.get_program()).args(cmd.get_args());
    copy_cmd_context(cmd, &mut wrapped);
    wrapped
}

#[cfg(target_os = "macos")]
const MACOS_BINDGEN_SEATBELT_PROFILE: &str =
    "(version 1)(allow default)(deny network*)(deny file-write* (subpath \"/\"))(allow file-write* (literal \"/dev/null\"))";

/// Runs a bindgen/preprocessor subprocess, optionally confined by the OS sandbox.
///
/// On macOS, `confine = true` wraps execution in `/usr/bin/sandbox-exec` denying
/// all network access and all filesystem writes outside `/dev/null`.
/// On Linux, `confine = true` locates `slime-bindgen-sandbox` via
/// `SLIME_BINDGEN_SANDBOX` or sibling `bin/slime-bindgen-sandbox` and applies
/// strict Landlock `--ro`/`--rw` paths plus seccomp confinement, failing closed
/// if the helper is missing or invalid.
/// On other platforms, `confine = true` fails closed rather than running unconfined.
pub(crate) fn run_confined_command(
    cmd: &mut Command,
    confine: bool,
    paths: &BindgenSandboxPaths,
) -> Result<Output, String> {
    if !confine {
        return cmd.output().map_err(|e| e.to_string());
    }
    #[cfg(target_os = "macos")]
    {
        let _ = paths;
        let mut wrapped = Command::new("/usr/bin/sandbox-exec");
        wrapped
            .arg("-p")
            .arg(MACOS_BINDGEN_SEATBELT_PROFILE)
            .arg(cmd.get_program())
            .args(cmd.get_args());
        copy_cmd_context(cmd, &mut wrapped);
        wrapped.output().map_err(|e| e.to_string())
    }
    #[cfg(target_os = "linux")]
    {
        let override_val = std::env::var_os("SLIME_BINDGEN_SANDBOX");
        let current_exe = std::env::current_exe().ok();
        let bundled = crate::compiler::bundled_root();
        let bundled_ref = bundled.as_ref().ok().and_then(Option::as_deref);
        let helper = resolve_linux_sandbox_helper(
            override_val.as_deref(),
            current_exe.as_deref(),
            bundled.clone(),
        )?;
        let mut wrapped = wrap_linux_sandbox_command(&helper, cmd, paths, bundled_ref);
        wrapped.output().map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (cmd, paths);
        Err("OS bindgen sandbox confinement requires macOS sandbox-exec or Linux slime-bindgen-sandbox".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "slime_c_sandbox_unit_{tag}_{}_{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_exec(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, "#!/bin/sh\nexit 0\n").expect("write exec");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).expect("chmod 755");
        }
    }

    #[test]
    fn linux_helper_discovery_and_fail_closed_rules() {
        let dir = TempDir::new("resolve");
        let override_bin = dir.0.join("override/slime-bindgen-sandbox");
        let exe_bin = dir.0.join("exe_prefix/bin/slime");
        let exe_helper = dir.0.join("exe_prefix/bin/slime-bindgen-sandbox");
        let bundle_root = dir.0.join("bundle/libexec/slime/llvm");
        let bundle_helper = dir.0.join("bundle/bin/slime-bindgen-sandbox");
        let non_exec = dir.0.join("not_exec");
        write_exec(&override_bin);
        write_exec(&exe_bin);
        write_exec(&exe_helper);
        write_exec(&bundle_helper);
        fs::create_dir_all(&bundle_root).expect("mkdir bundle_root");
        fs::write(&non_exec, "#!/bin/sh\nexit 0\n").expect("write non_exec");

        // Explicit valid override wins over sibling.
        let found = resolve_linux_sandbox_helper(
            Some(override_bin.as_os_str()),
            Some(&exe_bin),
            Ok(Some(bundle_root.clone())),
        )
        .expect("valid override");
        assert_eq!(found, override_bin);

        // Invalid explicit overrides never fall back to a valid sibling.
        for bad in [
            OsStr::new(""),
            OsStr::new("relative/slime-bindgen-sandbox"),
            OsStr::new("/nonexistent/slime-bindgen-sandbox"),
            non_exec.as_os_str(),
        ] {
            let err = resolve_linux_sandbox_helper(
                Some(bad),
                Some(&exe_bin),
                Ok(Some(bundle_root.clone())),
            )
            .expect_err("invalid override must fail closed");
            assert!(err.contains("SLIME_BINDGEN_SANDBOX"), "unexpected err: {err}");
        }

        // Sibling next to current_exe wins when override is absent.
        let found_exe = resolve_linux_sandbox_helper(
            None,
            Some(&exe_bin),
            Ok(Some(bundle_root.clone())),
        )
        .expect("sibling helper");
        assert_eq!(found_exe, exe_helper.canonicalize().expect("canon"));

        // Companion bundle prefix helper works when current_exe has no sibling.
        let other_exe = dir.0.join("other/bin/test_bin");
        write_exec(&other_exe);
        let found_bundle = resolve_linux_sandbox_helper(
            None,
            Some(&other_exe),
            Ok(Some(bundle_root)),
        )
        .expect("bundle helper");
        assert_eq!(found_bundle, bundle_helper);

        // Missing helper fails closed with clear message.
        let err = resolve_linux_sandbox_helper(None, Some(&other_exe), Ok(None))
            .expect_err("missing helper must fail closed");
        assert!(err.contains("slime-bindgen-sandbox"), "unexpected err: {err}");

        // Invalid bundled_root error propagates fail-closed.
        let err = resolve_linux_sandbox_helper(
            None,
            Some(&other_exe),
            Err("bad SLIME_CLANG_ROOT".to_owned()),
        )
        .expect_err("bundled_root error must propagate");
        assert_eq!(err, "bad SLIME_CLANG_ROOT");
    }

    #[test]
    fn linux_wrapper_builds_strict_ro_rw_and_preserves_context() {
        let dir = TempDir::new("wrap");
        let hdr_dir = dir.0.join("hdr");
        let inc_dir = dir.0.join("inc");
        let out_dir = dir.0.join("out");
        let bundle_root = dir.0.join("bundle/libexec/slime/llvm");
        let prog_dir = dir.0.join("custom_cc/bin");
        fs::create_dir_all(&hdr_dir).expect("mkdir hdr");
        fs::create_dir_all(&inc_dir).expect("mkdir inc");
        fs::create_dir_all(&out_dir).expect("mkdir out");
        fs::create_dir_all(&bundle_root).expect("mkdir bundle");
        fs::create_dir_all(&prog_dir).expect("mkdir prog_dir");
        let hdr = hdr_dir.join("api.h");
        fs::write(&hdr, "int f(void);\n").expect("write hdr");
        let missing_dir = dir.0.join("missing");

        let paths = BindgenSandboxPaths::for_header(
            &hdr,
            &[inc_dir.clone(), missing_dir.clone(), out_dir.clone()],
            Some(Path::new("/")),
            Some(&out_dir),
        );
        let prog = prog_dir.join("clang");
        let mut cmd = Command::new(&prog);
        cmd.args(["-std=c11", "-fsyntax-only"])
            .arg(&hdr)
            .current_dir(&hdr_dir)
            .env("SLIME_KEEP", "yes")
            .env_remove("SLIME_DROP");

        let wrapped = wrap_linux_sandbox_command(
            Path::new("/opt/slime/bin/slime-bindgen-sandbox"),
            &cmd,
            &paths,
            Some(&bundle_root),
        );
        assert_eq!(
            wrapped.get_program(),
            OsStr::new("/opt/slime/bin/slime-bindgen-sandbox")
        );
        assert_eq!(wrapped.get_current_dir(), Some(hdr_dir.as_path()));
        let envs: Vec<_> = wrapped.get_envs().collect();
        assert!(envs.contains(&(OsStr::new("SLIME_KEEP"), Some(OsStr::new("yes")))));
        assert!(envs.contains(&(OsStr::new("SLIME_DROP"), None)));

        let args: Vec<_> = wrapped.get_args().collect();
        let mut ro = Vec::new();
        let mut rw = Vec::new();
        let mut i = 0;
        while i < args.len() && args[i] != OsStr::new("--") {
            match args[i].to_str() {
                Some("--ro") => {
                    ro.push(PathBuf::from(args[i + 1]));
                    i += 2;
                }
                Some("--rw") => {
                    rw.push(PathBuf::from(args[i + 1]));
                    i += 2;
                }
                other => panic!("unexpected flag: {other:?}"),
            }
        }
        assert_eq!(args[i], OsStr::new("--"));
        assert_eq!(args[i + 1], prog.as_os_str());
        assert_eq!(args[i + 2], OsStr::new("-std=c11"));
        assert!(ro.contains(&hdr_dir));
        assert!(ro.contains(&inc_dir));
        assert!(ro.contains(&bundle_root));
        assert!(ro.contains(&prog_dir));
        assert!(!ro.contains(&out_dir));
        assert!(!ro.contains(&missing_dir));
        assert!(!ro.contains(&PathBuf::from("/")));
        assert!(rw.contains(&out_dir));
        assert!(!rw.contains(&hdr_dir));
        assert!(!rw.contains(&inc_dir));
        assert!(!rw.contains(&PathBuf::from("/")));
    }
}
