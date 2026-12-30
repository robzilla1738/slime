//! Structured cross-target diagnostics for unsupported link modes, missing
//! SDKs/linkers, planned backends, and capability mismatches.

use std::fmt;

use crate::emit::CodegenError;
use super::{LinkMode, SupportTier, TargetDescriptor, XTENSA_BACKEND_PLAN_DOC};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrossTargetDiagnostic {
    pub code: &'static str,
    pub target: String,
    pub reason: String,
    pub hint: String,
}

impl fmt::Display for CrossTargetDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] target `{}`: {}\nhint: {}",
            self.code, self.target, self.reason, self.hint
        )
    }
}

impl CrossTargetDiagnostic {
    pub fn to_codegen_error(self) -> CodegenError {
        CodegenError::new(self.to_string())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestedCapabilities {
    pub threads: bool,
    pub fs: bool,
    pub net: bool,
    pub tls: bool,
    pub db: bool,
    pub process: bool,
    pub clock: bool,
    pub desktop: bool,
    pub http_ffi: bool,
    pub is_cross: bool,
}

pub fn validate_link_mode(desc: &TargetDescriptor, mode: LinkMode) -> Result<(), CodegenError> {
    if desc.tier == SupportTier::Planned {
        let plan = desc.backend_plan_doc.unwrap_or(XTENSA_BACKEND_PLAN_DOC);
        return Err(CrossTargetDiagnostic {
            code: "P08_PLANNED_TARGET",
            target: desc.triple.to_owned(),
            reason: "cannot link a planned target whose backend is not enabled".to_owned(),
            hint: format!("review {plan}"),
        }
        .to_codegen_error());
    }
    match mode {
        LinkMode::Static if !desc.supports_static_exe => Err(CrossTargetDiagnostic {
            code: "P08_STATIC_LINK_UNSUPPORTED",
            target: desc.triple.to_owned(),
            reason: "platform does not support fully static libc executables".to_owned(),
            hint: "use `--link dynamic`, or build a static archive with `--lib`".to_owned(),
        }
        .to_codegen_error()),
        LinkMode::Dynamic if !desc.supports_dynamic_exe => Err(CrossTargetDiagnostic {
            code: "P08_DYNAMIC_LINK_UNSUPPORTED",
            target: desc.triple.to_owned(),
            reason: "target has no dynamic loader for dynamically linked executables".to_owned(),
            hint: "use `--link static`".to_owned(),
        }
        .to_codegen_error()),
        _ => Ok(()),
    }
}

pub fn validate_capabilities(
    desc: &TargetDescriptor,
    req: &RequestedCapabilities,
) -> Result<(), CodegenError> {
    let c = desc.capabilities;
    let check = |needed: bool, supported: bool, cap: &'static str, hint: &'static str| {
        if needed && !supported {
            Err(CrossTargetDiagnostic {
                code: "P08_CAPABILITY_UNSUPPORTED",
                target: desc.triple.to_owned(),
                reason: format!("capability `{cap}` is not supported on this target"),
                hint: hint.to_owned(),
            }
            .to_codegen_error())
        } else {
            Ok(())
        }
    };
    if req.http_ffi && req.is_cross {
        return Err(CrossTargetDiagnostic {
            code: "P08_CROSS_HTTP_FFI_UNSUPPORTED",
            target: desc.triple.to_owned(),
            reason: "cross-compiling HTTP/WebSocket runtime is not supported without a target-matched slime-net-ffi archive".to_owned(),
            hint: "build on the target host or omit HTTP/WebSocket imports for cross builds".to_owned(),
        }
        .to_codegen_error());
    }
    check(
        req.threads,
        c.threads,
        "threads",
        "remove task/channel/lock imports or target an OS with pthread/winpthread support",
    )?;
    check(
        req.fs,
        c.fs,
        "fs",
        "target an OS runtime or WASI (`wasm32-wasip1`/`wasm32-wasip2`)",
    )?;
    check(req.net, c.net, "net", "target an OS runtime with BSD/Winsock sockets")?;
    check(req.tls, c.tls, "tls", "target an OS runtime with OpenSSL or Schannel")?;
    check(req.db, c.db, "db", "target an OS runtime with SQLite support")?;
    check(
        req.process,
        c.process,
        "process",
        "target an OS runtime or WASI with process support",
    )?;
    check(
        req.clock,
        c.clock,
        "clock",
        "target an OS runtime or WASI with monotonic/wall clocks",
    )?;
    check(
        req.desktop,
        c.desktop,
        "desktop",
        "desktop windowing requires a Tier 1 host target with SDL3",
    )?;
    check(
        req.http_ffi,
        c.http_ffi,
        "http_ffi",
        "HTTP/WebSocket runtime is only enabled on Tier 1 host targets",
    )?;
    Ok(())
}

pub fn format_missing_toolchain_error(
    desc: &TargetDescriptor,
    missing_tool: &str,
    details: &str,
) -> CodegenError {
    let reason = if details.is_empty() {
        format!("missing required cross-target tool or sysroot (`{missing_tool}`)")
    } else {
        format!("missing required cross-target tool or sysroot (`{missing_tool}`): {details}")
    };
    CrossTargetDiagnostic {
        code: "P08_MISSING_TOOLCHAIN",
        target: desc.triple.to_owned(),
        reason,
        hint: format!(
            "runtime={}, linker={}, sdk={}",
            desc.runtime_id, desc.linker, desc.sdk_hint
        ),
    }
    .to_codegen_error()
}
