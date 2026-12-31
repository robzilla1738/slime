//! Select task entry points in the private header staged for a closed CLI run.
//! C linkage propagates from the prototype to its definition. Clang therefore
//! keeps every internal callee and can omit unreachable API bodies before codegen.
use super::{CodegenOptions, LinkMode};
use std::collections::BTreeSet;

pub(super) fn closed_run(
    options: &CodegenOptions,
    link_mode: LinkMode,
    ir: &str,
    shim: &str,
) -> bool {
    // Only optimize ordinary temporary host programs. Keep the public ABI
    // intact for adapters, export aliases, instrumentation, and dynamic code.
    cfg!(any(target_os = "linux", target_os = "macos"))
        && options.native_triple == crate::emit::host_triple()
        && options.profile == slime_mir::BuildProfile::Dev
        && link_mode == LinkMode::Dynamic
        && matches!(options.pgo, crate::profile::PgoMode::Off)
        && options.pgo_c_profile.is_none()
        && options.app_adapter.is_none()
        && options.export_aliases.is_empty()
        && !ir.contains("@\"")
        && !ir.contains(" asm ")
        // Preserve link diagnostics for user-defined symbols in the runtime namespace.
        && !ir.lines().map(str::trim_start).any(|line| {
            line.starts_with("@slime_")
                || (line.starts_with("define ") && line.contains("@slime_"))
        })
        && !shim.contains("slime_tasks.h")
        && !["dlopen", "dlsym", "dlvsym", "dlmopen"]
            .iter()
            .any(|sym| ir.contains(sym) || shim.contains(sym))
        && !["LD_PRELOAD", "LD_AUDIT", "DYLD_INSERT_LIBRARIES"]
            .iter()
            .any(|var| std::env::var_os(var).is_some())
}

pub(super) fn for_run(header: Vec<u8>, ir_refs: &BTreeSet<&str>, shim: &str) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(&header) else {
        return header;
    };
    let mut result = String::with_capacity(header.len());
    for line in text.split_inclusive('\n') {
        if let Some(name) = prototype(line) {
            if !ir_refs.contains(name) && !shim.contains(name) {
                result.push_str("static ");
            }
        }
        result.push_str(line);
    }
    result.into_bytes()
}

// Only the embedded header's simple "type [*]slime_name(" prototypes.
// Leave macros, function pointers and unfamiliar declarations untouched.
fn prototype(line: &str) -> Option<&str> {
    let (ty, rest) = line.split_once(' ')?;
    let (name, _) = rest.split_once('(')?;
    let name = name.strip_prefix('*').unwrap_or(name);
    let ident =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let known_type = matches!(ty, "bool" | "int" | "size_t" | "uint64_t" | "void")
        || (ty.starts_with("slime_") && ty.ends_with("_t") && ident(ty));
    (known_type && name.starts_with("slime_") && ident(name)).then_some(name)
}
