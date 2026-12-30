//! Sandboxed C library isolation configuration and RPC dispatch shim generator
//! backed by `runtime/slime-rt-abi/slime_sandbox.{h,c}`.

use std::fmt::Write as _;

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
    for (idx, f) in module.functions.iter().enumerate() {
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
