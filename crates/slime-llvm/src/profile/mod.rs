use super::*;

pub(crate) mod apply;
pub(crate) mod instrument;
pub(crate) mod mcr;
pub mod pgo;
pub mod recording;
pub(crate) mod record_sites;
pub(crate) mod specialize;

pub use pgo::{merge_profiles, validate_profile_for_target, FnTemp, PgoMode};
pub use recording::{parse_profile_or_recording, summarize_slmrun02};

// Recording is selected at native link time, after the caller has obtained
// the ordinary IR. Substitute only our own complete allocator definition.
// Never instrument unrelated user/FFI malloc calls or report partial counts.
pub(crate) fn recording_ir(ir: &str) -> Result<std::borrow::Cow<'_, str>, CodegenError> {
    let has_allocator = ir.lines().any(|line| {
        let line = line.trim_start();
        (line.starts_with("define ") || line.starts_with("declare "))
            && (line.contains("@__slime_alloc(") || line.contains("@__slime_free("))
    });
    if !has_allocator {
        return Ok(ir.into());
    }
    let mut ordinary = String::new();
    let observers = HeapObservers {
        events: ir.lines().any(|line| line.starts_with("@__slime_heap_events = internal global")),
        bytes: ir.lines().any(|line| line.starts_with("@__slime_heap_bytes = internal thread_local global")),
    };
    emit_native_allocator(&mut ordinary, false, observers);
    let (before, after) = ir.split_once(&ordinary).ok_or_else(|| {
        CodegenError::new("cannot instrument an unrecognized native Slime allocator")
    })?;
    let mut result = String::with_capacity(ir.len() + 256);
    result.push_str(before);
    emit_native_allocator(&mut result, true, observers);
    result.push_str(after);
    Ok(result.into())
}
