//! Tiny audited C-ABI FFI surface for `wasm32-unknown-unknown` (zero `wasm-bindgen`).

#![deny(unsafe_op_in_unsafe_fn)]

use std::alloc::{alloc, dealloc, Layout};
use std::cell::RefCell;
use std::slice;

use crate::engine;

thread_local! {
    static RESULT_BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn store_result(json: String) {
    RESULT_BUF.with(|cell| {
        *cell.borrow_mut() = json.into_bytes();
    });
}

/// # Safety
/// `ptr` must be valid for `len` readable bytes allocated by `slime_wasm_alloc` (or `len == 0`).
unsafe fn read_utf8<'a>(ptr: *const u8, len: usize) -> &'a str {
    if len == 0 {
        return "";
    }
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).unwrap_or("")
}

/// # Safety
/// `ptr` must be valid for `len` readable bytes (or `len == 0`).
unsafe fn read_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    unsafe { slice::from_raw_parts(ptr, len) }
}

/// Allocates `len` bytes aligned to 1 byte in linear memory for host-to-guest input buffers.
#[no_mangle]
pub extern "C" fn slime_wasm_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(len, 1) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `layout` has non-zero size (`len > 0`) and power-of-two alignment 1.
    unsafe { alloc(layout) }
}

/// Frees a buffer previously returned by `slime_wasm_alloc(len)`.
///
/// # Safety
/// `ptr` must have been returned by `slime_wasm_alloc(len)` and not already freed.
#[no_mangle]
pub unsafe extern "C" fn slime_wasm_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let Ok(layout) = Layout::from_size_align(len, 1) else {
        return;
    };
    // SAFETY: caller guarantees `(ptr, len)` came from `slime_wasm_alloc`.
    unsafe { dealloc(ptr, layout) };
}

/// Pointer to the UTF-8 JSON bytes produced by the most recent `slime_wasm_*` call.
#[no_mangle]
pub extern "C" fn slime_wasm_result_ptr() -> *const u8 {
    RESULT_BUF.with(|cell| cell.borrow().as_ptr())
}

/// Byte length of the UTF-8 JSON bytes produced by the most recent `slime_wasm_*` call.
#[no_mangle]
pub extern "C" fn slime_wasm_result_len() -> usize {
    RESULT_BUF.with(|cell| cell.borrow().len())
}

#[no_mangle]
pub extern "C" fn slime_wasm_check(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = engine::check_json(req);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_run(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = engine::run_json(req);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_inspect_mir(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = engine::inspect_mir_json(req);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_emit_shaders(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = engine::emit_shaders_json(req);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_run_tests(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = engine::run_tests_json(req);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_format(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = engine::format_json(req);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_list_std() -> i32 {
    store_result(engine::list_std_json());
    1
}

#[no_mangle]
pub extern "C" fn slime_wasm_read_std(ptr: *const u8, len: usize) -> i32 {
    let name = unsafe { read_utf8(ptr, len) };
    let (ok, json) = engine::read_std_json(name);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_inspect_wasm(ptr: *const u8, len: usize) -> i32 {
    let bytes = unsafe { read_bytes(ptr, len) };
    let (ok, json) = engine::inspect_wasm_bytes_json(bytes);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_record_trace(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = crate::rewind::record_trace_json(req);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_prove_edit(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = crate::rewind::prove_edit_json(req);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_explain(ptr: *const u8, len: usize) -> i32 {
    let query = unsafe { read_utf8(ptr, len) };
    let (ok, json) = engine::explain_json(query);
    store_result(json);
    i32::from(ok)
}

#[no_mangle]
pub extern "C" fn slime_wasm_export_project(ptr: *const u8, len: usize) -> i32 {
    let req = unsafe { read_utf8(ptr, len) };
    let (ok, json) = crate::export::export_project_json(req);
    store_result(json);
    i32::from(ok)
}
