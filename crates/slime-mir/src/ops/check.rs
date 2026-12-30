//! Check-time backend operation-support verifier driven by the single MIR operation table.

use crate::ir::{Module, Rvalue, Statement};
use crate::ops::table::{
    binop_spec, cast_spec, intrinsic_spec, rvalue_spec, statement_spec, terminator_spec, unop_spec,
    BackendSupport, OpSpec,
};
use crate::release::{check_release_invariants, release_roots};
use crate::semantics::BackendKind;
use crate::shake::tree_shake;
use crate::span::{MirDiagnostic, Span};
use crate::types::BuildProfile;

fn check_spec(
    spec: &OpSpec,
    backend: BackendKind,
    func_name: &str,
    span: Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    if let BackendSupport::Unsupported { code, reason } = spec.backends.get(backend) {
        diags.push(MirDiagnostic::error(code, reason, span).with_func(func_name));
    }
}

/// Checks every operation currently present in `module` against the single operation
/// table for `backend`.
///
/// Emits `MirDiagnostic` errors carrying the exact diagnostic code declared in
/// `table.rs` (for example `E0426` for `ChanRecvWait` / `ChanSendWait` on `LlvmWasm32`).
pub fn check_module_backend_ops(
    module: &Module,
    backend: BackendKind,
) -> Result<(), Vec<MirDiagnostic>> {
    let mut diags = Vec::new();
    for func in &module.functions {
        if let Some(intr) = &func.intrinsic {
            check_spec(intrinsic_spec(intr), backend, &func.name, func.span, &mut diags);
        }
        for block in &func.blocks {
            for stmt in &block.stmts {
                let span = stmt.span();
                check_spec(statement_spec(stmt), backend, &func.name, span, &mut diags);
                if let Statement::Assign { rvalue, .. } = stmt {
                    check_spec(rvalue_spec(rvalue), backend, &func.name, span, &mut diags);
                    match rvalue {
                        Rvalue::BinaryOp { op, .. } => {
                            check_spec(binop_spec(*op), backend, &func.name, span, &mut diags);
                        }
                        Rvalue::UnaryOp { op, .. } => {
                            check_spec(unop_spec(*op), backend, &func.name, span, &mut diags);
                        }
                        Rvalue::Cast { kind, .. } => {
                            check_spec(cast_spec(*kind), backend, &func.name, span, &mut diags);
                        }
                        _ => {}
                    }
                }
            }
            check_spec(
                terminator_spec(&block.terminator),
                backend,
                &func.name,
                block.terminator.span(),
                &mut diags,
            );
        }
    }
    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

/// Checks both release invariants (when `profile == BuildProfile::Release`) and
/// reachable-operation backend support for `backend`.
pub fn check_backend_support(
    module: &Module,
    backend: BackendKind,
    profile: BuildProfile,
) -> Result<(), Vec<MirDiagnostic>> {
    if profile == BuildProfile::Release {
        let roots = release_roots(module, &[]);
        check_release_invariants(module, &roots)?;
        let (shaken, _) = tree_shake(module, &roots);
        return check_module_backend_ops(&shaken, backend);
    }
    check_module_backend_ops(module, backend)
}
