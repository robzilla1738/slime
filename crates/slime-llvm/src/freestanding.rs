//! The freestanding ABI leaves panic handling to a device provider.
//! Its exports must run without a host, allocator or scheduler.

use crate::{CodegenError, CodegenOptions, Target};
use slime_mir::{no_alloc::check_real_time_roots, Module};

pub fn is_device(options: &CodegenOptions) -> bool {
    options.target == Target::Native
        && crate::lookup_target(&options.native_triple)
            .is_some_and(|desc| desc.runtime_id == "slime-rt-freestanding")
}

/// Run after tree shaking, before codegen optimizations. Use the same ownership,
/// recursion and suspension checks for interrupt code and foreground code.
pub(crate) fn validate(module: &Module) -> Result<(), CodegenError> {
    let roots = if module.entry_points.is_empty() {
        module.functions.iter().map(|f| f.id).collect::<Vec<_>>()
    } else {
        module.entry_points.clone()
    };
    check_real_time_roots(module, &roots).map_err(|errors| {
        let reasons = errors
            .iter()
            .map(|e| format!("[{}] {}", e.code, e.message))
            .collect::<Vec<_>>()
            .join("\n");
        CodegenError::new(format!(
            "freestanding core requires real-time-safe exports:\n{reasons}"
        ))
    })?;
    for f in &module.functions {
        if !f.needs.caps.is_empty() {
            return Err(CodegenError::new(format!(
                "freestanding core has no host provider for `{}` requiring {:?}",
                f.name, f.needs.caps
            )));
        }
    }
    Ok(())
}
