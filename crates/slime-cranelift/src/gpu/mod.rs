//! GPU subset validation invoked by the Cranelift JIT verifier.

use slime_mir::Module;

use crate::CraneliftError;

/// Validate the `@gpu` subset and static layouts of a module before JIT compilation.
pub(crate) fn verify_gpu(module: &mut Module) -> Result<(), CraneliftError> {
    slime_mir::check_gpu(module)
        .map(|_| ())
        .map_err(CraneliftError::Verify)
}
