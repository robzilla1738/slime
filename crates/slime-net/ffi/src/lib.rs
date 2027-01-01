//! Generic versioned C ABI boundary (`slime_http_v1_*` / `slime_ws_v1_*`) over
//! the pure safe Rust [`slime_net`] engine.
//!
//! Guarantees:
//! - Zero application-specific routing or business policy.
//! - Explicit caller-owned buffer lifetimes (parsed header/target/method fields
//!   are `(offset, len)` spans into the caller's `in_buf`; decoded bodies are copied
//!   into the caller's `out_body[..body_cap]`).
//! - Default parser archive uses a panic-free `no_std` + `alloc` boundary (`panic = "abort"`, fallible allocations,
//!   checked lengths/arithmetic; zero `std`/DWARF/backtrace unwind machinery linked).
//! - Generational logical handles (`u64((gen << 32) | slot)`) for stateful parsers.

#![deny(unsafe_code)]
#![cfg_attr(not(any(test, feature = "secure-h3")), no_std)]

extern crate alloc;

// The optional HTTP/3 archive also includes the parser surface, so programs
// using both protocols link one allocator and one panic runtime.
#[cfg(feature = "secure-h3")]
mod h3;

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::mem::size_of;
use core::ops::{Deref, DerefMut};
use core::slice;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;

#[cfg(not(any(test, feature = "secure-h3")))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(not(any(test, feature = "secure-h3")))]
use core::panic::PanicInfo;
#[cfg(not(any(test, feature = "secure-h3")))]
use core::ptr;

use slime_net::{
    ws_accept_key_bytes, ws_parse_server_handshake_borrowed, ws_verify_client_handshake_response,
    Http1Config, Http1Error, Http1Request, Http1Response, WsCloseCode, WsConfig, WsError, WsFrame,
    WsOpcode, WsSession,
};

const MAX_SLICE_LEN: usize = isize::MAX as usize;
const WS_UPGRADE_RESP_PREFIX: &[u8] =
    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ";
const WS_UPGRADE_RESP_SUFFIX: &[u8] = b"\r\n\r\n";

#[cfg(all(not(any(test, feature = "secure-h3")), unix))]
#[link(name = "c")]
extern "C" {}

#[cfg(not(any(test, feature = "secure-h3")))]
extern "C" {
    fn malloc(size: usize) -> *mut u8;
    fn realloc(ptr: *mut u8, size: usize) -> *mut u8;
    fn free(ptr: *mut u8);
    fn abort() -> !;
}

/// Portable libc-backed allocator supporting arbitrary alignments without `std`.
///
/// `malloc`/`realloc` on supported 32- and 64-bit platforms align to `2 * size_of::<usize>()`.
/// Larger alignments store the original `malloc` pointer in the word immediately preceding the
/// returned address so `dealloc` can always release the exact base allocation.
#[cfg(not(any(test, feature = "secure-h3")))]
struct LibcAlloc;

#[cfg(not(any(test, feature = "secure-h3")))]
const MALLOC_ALIGN: usize = 2 * size_of::<usize>();

#[cfg(not(any(test, feature = "secure-h3")))]
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for LibcAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return ptr::null_mut();
        }
        if layout.align() <= MALLOC_ALIGN {
            return unsafe { malloc(layout.size()) };
        }
        let Some(total) = layout
            .size()
            .checked_add(layout.align())
            .and_then(|n| n.checked_add(size_of::<usize>()))
        else {
            return ptr::null_mut();
        };
        let raw = unsafe { malloc(total) };
        if raw.is_null() {
            return ptr::null_mut();
        }
        let start = (raw as usize).saturating_add(size_of::<usize>());
        let mask = layout.align() - 1;
        let aligned = (start + mask) & !mask;
        let slot = (aligned - size_of::<usize>()) as *mut usize;
        unsafe { slot.write(raw as usize) };
        aligned as *mut u8
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ptr.is_null() {
            return match Layout::from_size_align(new_size, layout.align()) {
                Ok(next) => unsafe { self.alloc(next) },
                Err(_) => ptr::null_mut(),
            };
        }
        if layout.align() <= MALLOC_ALIGN && new_size > 0 {
            return unsafe { realloc(ptr, new_size) };
        }
        let Ok(next_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return ptr::null_mut();
        };
        let next = unsafe { self.alloc(next_layout) };
        if !next.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(ptr, next, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
        }
        next
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr.is_null() {
            return;
        }
        if layout.align() <= MALLOC_ALIGN {
            unsafe { free(ptr) };
            return;
        }
        let slot = ((ptr as usize) - size_of::<usize>()) as *const usize;
        let raw = unsafe { slot.read() } as *mut u8;
        unsafe { free(raw) };
    }
}

#[cfg(not(any(test, feature = "secure-h3")))]
#[global_allocator]
static ALLOC: LibcAlloc = LibcAlloc;

#[cfg(not(any(test, feature = "secure-h3")))]
#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    #[allow(unsafe_code)]
    unsafe {
        abort();
    }
}

/// Current C ABI version (`1`).
pub const SLIME_HTTP_V1_ABI_VERSION: u32 = 1;

/// C ABI status codes (0 = OK, negative = error).
pub const SLIME_HTTP_V1_OK: i32 = 0;
pub const SLIME_HTTP_V1_ERR_INCOMPLETE: i32 = -1;
pub const SLIME_HTTP_V1_ERR_MALFORMED: i32 = -2;
pub const SLIME_HTTP_V1_ERR_HEADER_LIMIT: i32 = -3;
pub const SLIME_HTTP_V1_ERR_BODY_LIMIT: i32 = -4;
pub const SLIME_HTTP_V1_ERR_DEADLINE: i32 = -5;
pub const SLIME_HTTP_V1_ERR_BUFFER_SMALL: i32 = -6;
pub const SLIME_HTTP_V1_ERR_INVALID_ARG: i32 = -7;
pub const SLIME_HTTP_V1_ERR_STALE_HANDLE: i32 = -8;
pub const SLIME_HTTP_V1_ERR_PROTOCOL: i32 = -9;
pub const SLIME_HTTP_V1_ERR_INVALID_UTF8: i32 = -10;
pub const SLIME_HTTP_V1_ERR_LIMIT: i32 = -11;
pub const SLIME_HTTP_V1_ERR_PANIC: i32 = -255;

/// Flags for `slime_http_v1_req_meta_t.flags`.
pub const SLIME_HTTP_FLAG_KEEP_ALIVE: u32 = 1 << 0;
pub const SLIME_HTTP_FLAG_EXPECT_CONTINUE: u32 = 1 << 1;
pub const SLIME_HTTP_FLAG_CHUNKED: u32 = 1 << 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SlimeSpanV1 {
    pub offset: usize,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SlimeHttpHeaderSpanV1 {
    pub name: SlimeSpanV1,
    pub value: SlimeSpanV1,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SlimeHttpConfigV1 {
    pub max_headers: usize,
    pub max_header_bytes: usize,
    pub max_body_bytes: usize,
    pub deadline_ns: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SlimeHttpReqMetaV1 {
    pub method: SlimeSpanV1,
    pub target: SlimeSpanV1,
    pub version: SlimeSpanV1,
    pub header_count: usize,
    pub body_len: usize,
    pub consumed: usize,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SlimeHttpHeaderKV {
    pub name_ptr: *const u8,
    pub name_len: usize,
    pub val_ptr: *const u8,
    pub val_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SlimeWsFrameMetaV1 {
    pub fin: u8,
    pub opcode: u8,
    pub close_code: u16,
    pub payload_len: usize,
    pub consumed: usize,
}

fn try_bytes_to_vec(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(bytes.len()).ok()?;
    out.extend_from_slice(bytes);
    Some(out)
}

fn try_str_to_string(s: &str) -> Option<String> {
    let mut out = String::new();
    out.try_reserve_exact(s.len()).ok()?;
    out.push_str(s);
    Some(out)
}

fn len_in_bounds(len: usize, elem_size: usize) -> bool {
    len.checked_mul(elem_size)
        .is_some_and(|bytes| bytes <= MAX_SLICE_LEN)
}

#[allow(unsafe_code)]
unsafe fn slice_from_raw_checked<'a, T>(ptr: *const T, len: usize) -> Option<&'a [T]> {
    if !len_in_bounds(len, size_of::<T>()) {
        return None;
    }
    if len == 0 {
        return Some(&[]);
    }
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { slice::from_raw_parts(ptr, len) })
}

fn map_h1_err(e: Http1Error) -> i32 {
    match e {
        Http1Error::Incomplete => SLIME_HTTP_V1_ERR_INCOMPLETE,
        Http1Error::Malformed(_) => SLIME_HTTP_V1_ERR_MALFORMED,
        Http1Error::HeaderLimit => SLIME_HTTP_V1_ERR_HEADER_LIMIT,
        Http1Error::BodyLimit => SLIME_HTTP_V1_ERR_BODY_LIMIT,
        Http1Error::DeadlineExceeded => SLIME_HTTP_V1_ERR_DEADLINE,
    }
}

fn map_ws_err(e: WsError) -> i32 {
    match e {
        WsError::Incomplete => SLIME_HTTP_V1_ERR_INCOMPLETE,
        WsError::MessageTooBig => SLIME_HTTP_V1_ERR_BODY_LIMIT,
        WsError::InvalidUtf8 => SLIME_HTTP_V1_ERR_INVALID_UTF8,
        WsError::Protocol(_) | WsError::InvalidCloseCode(_) => SLIME_HTTP_V1_ERR_PROTOCOL,
    }
}

fn span_in(base: &[u8], sub: &str) -> SlimeSpanV1 {
    let base_addr = base.as_ptr() as usize;
    let sub_addr = sub.as_ptr() as usize;
    SlimeSpanV1 {
        offset: sub_addr.saturating_sub(base_addr),
        len: sub.len(),
    }
}

struct WsSlot {
    gen: u32,
    exhausted: bool,
    sess: Option<WsSession>,
}

struct SpinTable {
    locked: AtomicBool,
    inner: UnsafeCell<Vec<WsSlot>>,
}

#[allow(unsafe_code)]
unsafe impl Sync for SpinTable {}

static WS_TABLE: SpinTable = SpinTable {
    locked: AtomicBool::new(false),
    inner: UnsafeCell::new(Vec::new()),
};

struct TableGuard<'a>(&'a SpinTable);

impl Drop for TableGuard<'_> {
    fn drop(&mut self) {
        self.0.locked.store(false, Ordering::Release);
    }
}

impl Deref for TableGuard<'_> {
    type Target = Vec<WsSlot>;

    fn deref(&self) -> &Self::Target {
        #[allow(unsafe_code)]
        unsafe {
            &*self.0.inner.get()
        }
    }
}

impl DerefMut for TableGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        #[allow(unsafe_code)]
        unsafe {
            &mut *self.0.inner.get()
        }
    }
}

impl SpinTable {
    fn lock(&self) -> TableGuard<'_> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        TableGuard(self)
    }
}

fn ws_table() -> &'static SpinTable {
    &WS_TABLE
}

fn pack_handle(slot: u32, gen: u32) -> u64 {
    ((gen as u64) << 32) | (slot as u64)
}

#[no_mangle]
#[allow(unsafe_code)]
pub extern "C" fn slime_http_v1_abi_version() -> u32 {
    SLIME_HTTP_V1_ABI_VERSION
}

#[no_mangle]
#[allow(unsafe_code)]
pub extern "C" fn slime_http_v1_config_default() -> SlimeHttpConfigV1 {
    let d = Http1Config::default();
    SlimeHttpConfigV1 {
        max_headers: d.max_headers,
        max_header_bytes: d.max_header_bytes,
        max_body_bytes: d.max_body_bytes,
        deadline_ns: d.deadline.as_nanos().min(u64::MAX as u128) as u64,
    }
}

/// Parses one HTTP/1.1 request from caller-owned `in_buf` without heap-owned returns.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_http_v1_parse_request(
    cfg: *const SlimeHttpConfigV1,
    in_buf: *const u8,
    in_len: usize,
    elapsed_ns: u64,
    out_meta: *mut SlimeHttpReqMetaV1,
    out_headers: *mut SlimeHttpHeaderSpanV1,
    max_headers_out: usize,
    out_body: *mut u8,
    body_cap: usize,
) -> i32 {
    if out_meta.is_null()
        || !len_in_bounds(max_headers_out, size_of::<SlimeHttpHeaderSpanV1>())
        || !len_in_bounds(body_cap, size_of::<u8>())
        || (max_headers_out > 0 && out_headers.is_null())
        || (body_cap > 0 && out_body.is_null())
    {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(input) = (unsafe { slice_from_raw_checked(in_buf, in_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let parsed_cfg = if cfg.is_null() {
        Http1Config::default()
    } else {
        let c = unsafe { &*cfg };
        Http1Config {
            max_headers: c.max_headers,
            max_header_bytes: c.max_header_bytes,
            max_body_bytes: c.max_body_bytes,
            deadline: Duration::from_nanos(c.deadline_ns),
            max_pool_idle: 0,
        }
    };
    let req = match Http1Request::parse_with_elapsed_ns(input, &parsed_cfg, elapsed_ns) {
        Ok(r) => r,
        Err(e) => return map_h1_err(e),
    };
    if req.headers.len() > max_headers_out {
        return SLIME_HTTP_V1_ERR_HEADER_LIMIT;
    }
    if req.body.len() > body_cap {
        return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
    }
    if !req.headers.is_empty() {
        let hdr_out = unsafe { slice::from_raw_parts_mut(out_headers, req.headers.len()) };
        for (slot, (k, v)) in hdr_out.iter_mut().zip(req.headers.iter()) {
            *slot = SlimeHttpHeaderSpanV1 {
                name: span_in(input, k),
                value: span_in(input, v),
            };
        }
    }
    if !req.body.is_empty() {
        let body_out = unsafe { slice::from_raw_parts_mut(out_body, req.body.len()) };
        body_out.copy_from_slice(&req.body);
    }
    let mut flags = 0u32;
    if req.keep_alive {
        flags |= SLIME_HTTP_FLAG_KEEP_ALIVE;
    }
    if req.expects_continue() {
        flags |= SLIME_HTTP_FLAG_EXPECT_CONTINUE;
    }
    if req.chunked {
        flags |= SLIME_HTTP_FLAG_CHUNKED;
    }
    unsafe {
        *out_meta = SlimeHttpReqMetaV1 {
            method: span_in(input, req.method),
            target: span_in(input, req.target),
            version: span_in(input, req.version),
            header_count: req.headers.len(),
            body_len: req.body.len(),
            consumed: req.consumed,
            flags,
        };
    }
    SLIME_HTTP_V1_OK
}

/// Encodes an HTTP/1.1 response directly into caller-owned `out_buf`.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_http_v1_encode_response(
    status: u16,
    reason_ptr: *const u8,
    reason_len: usize,
    headers_ptr: *const SlimeHttpHeaderKV,
    header_count: usize,
    body_ptr: *const u8,
    body_len: usize,
    flags: u32,
    out_buf: *mut u8,
    out_cap: usize,
    out_written: *mut usize,
) -> i32 {
    if out_written.is_null()
        || !len_in_bounds(out_cap, size_of::<u8>())
        || (out_cap > 0 && out_buf.is_null())
    {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(reason_bytes) = (unsafe { slice_from_raw_checked(reason_ptr, reason_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let Some(kvs) = (unsafe { slice_from_raw_checked(headers_ptr, header_count) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let Some(body_bytes) = (unsafe { slice_from_raw_checked(body_ptr, body_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let Ok(reason) = core::str::from_utf8(reason_bytes) else {
        return SLIME_HTTP_V1_ERR_INVALID_UTF8;
    };
    let Some(reason_owned) = try_str_to_string(reason) else {
        return SLIME_HTTP_V1_ERR_LIMIT;
    };
    let Some(body) = try_bytes_to_vec(body_bytes) else {
        return SLIME_HTTP_V1_ERR_LIMIT;
    };
    let mut resp = Http1Response::new(status, reason_owned, body);
    resp.keep_alive = (flags & SLIME_HTTP_FLAG_KEEP_ALIVE) != 0;
    resp.chunked = (flags & SLIME_HTTP_FLAG_CHUNKED) != 0;
    for kv in kvs {
        let Some(nb) = (unsafe { slice_from_raw_checked(kv.name_ptr, kv.name_len) }) else {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        };
        let Some(vb) = (unsafe { slice_from_raw_checked(kv.val_ptr, kv.val_len) }) else {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        };
        let (Ok(k), Ok(v)) = (core::str::from_utf8(nb), core::str::from_utf8(vb)) else {
            return SLIME_HTTP_V1_ERR_INVALID_UTF8;
        };
        let (Some(k_owned), Some(v_owned)) = (try_str_to_string(k), try_str_to_string(v)) else {
            return SLIME_HTTP_V1_ERR_LIMIT;
        };
        if resp.headers.try_reserve(1).is_err() {
            return SLIME_HTTP_V1_ERR_LIMIT;
        }
        resp.headers.push((k_owned, v_owned));
    }
    let wire = match resp.encode_checked() {
        Ok(w) => w,
        Err(e) => return map_h1_err(e),
    };
    if wire.len() > out_cap {
        unsafe { *out_written = wire.len() };
        return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
    }
    if !wire.is_empty() {
        unsafe { slice::from_raw_parts_mut(out_buf, wire.len()) }.copy_from_slice(&wire);
    }
    unsafe { *out_written = wire.len() };
    SLIME_HTTP_V1_OK
}

#[allow(unsafe_code, clippy::too_many_arguments)]
fn parse_response_impl(
    cfg: *const SlimeHttpConfigV1,
    in_buf: *const u8,
    in_len: usize,
    out_status: *mut u16,
    out_flags: *mut u32,
    out_consumed: *mut usize,
    out_headers: *mut SlimeHttpHeaderSpanV1,
    max_headers_out: usize,
    out_header_count: *mut usize,
    out_body: *mut u8,
    body_cap: usize,
    out_body_len: *mut usize,
    eof: bool,
) -> i32 {
    if out_status.is_null()
        || out_flags.is_null()
        || out_consumed.is_null()
        || out_header_count.is_null()
        || out_body_len.is_null()
        || !len_in_bounds(max_headers_out, size_of::<SlimeHttpHeaderSpanV1>())
        || !len_in_bounds(body_cap, size_of::<u8>())
        || (max_headers_out > 0 && out_headers.is_null())
        || (body_cap > 0 && out_body.is_null())
    {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(input) = (unsafe { slice_from_raw_checked(in_buf, in_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let parsed_cfg = if cfg.is_null() {
        Http1Config::default()
    } else {
        let c = unsafe { &*cfg };
        Http1Config {
            max_headers: c.max_headers,
            max_header_bytes: c.max_header_bytes,
            max_body_bytes: c.max_body_bytes,
            deadline: Duration::from_nanos(c.deadline_ns),
            max_pool_idle: 0,
        }
    };
    let (resp, consumed) = match Http1Response::parse_with_eof(input, &parsed_cfg, eof) {
        Ok(v) => v,
        Err(e) => return map_h1_err(e),
    };
    if resp.headers.len() > max_headers_out {
        return SLIME_HTTP_V1_ERR_HEADER_LIMIT;
    }
    if resp.body.len() > body_cap {
        return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
    }
    if !resp.headers.is_empty() {
        let head_end = input.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(0);
        let head = input.get(..head_end).unwrap_or(&[]);
        let first_crlf = head.windows(2).position(|w| w == b"\r\n").unwrap_or(head_end);
        let mut pos = first_crlf.saturating_add(2).min(head_end);
        let hdr_out = unsafe { slice::from_raw_parts_mut(out_headers, resp.headers.len()) };
        for (slot, (k, v)) in hdr_out.iter_mut().zip(resp.headers.iter()) {
            let kb = k.as_bytes();
            let (mut line_off, mut line_end) = (pos, head_end);
            let mut search = pos;
            while let Some(hay) = input.get(search..head_end) {
                let end = hay.windows(2).position(|w| w == b"\r\n").unwrap_or(hay.len());
                let line = hay.get(..end).unwrap_or(&[]);
                if line.strip_prefix(kb).is_some_and(|rest| rest.starts_with(b":")) {
                    line_off = search;
                    line_end = search.saturating_add(end);
                    break;
                }
                if end == hay.len() {
                    break;
                }
                search = search.saturating_add(end).saturating_add(2);
            }
            let val_start = line_off
                .saturating_add(k.len())
                .saturating_add(1)
                .min(line_end);
            let trim_off = input
                .get(val_start..line_end)
                .and_then(|s| s.iter().position(|&b| b != b' ' && b != b'\t'))
                .unwrap_or_else(|| line_end.saturating_sub(val_start));
            *slot = SlimeHttpHeaderSpanV1 {
                name: SlimeSpanV1 {
                    offset: line_off,
                    len: k.len(),
                },
                value: SlimeSpanV1 {
                    offset: val_start.saturating_add(trim_off),
                    len: v.len(),
                },
            };
            pos = line_end.saturating_add(2).min(head_end);
        }
    }
    if !resp.body.is_empty() {
        let body_out = unsafe { slice::from_raw_parts_mut(out_body, resp.body.len()) };
        body_out.copy_from_slice(&resp.body);
    }
    let mut flags = 0u32;
    if resp.keep_alive {
        flags |= SLIME_HTTP_FLAG_KEEP_ALIVE;
    }
    if resp.chunked {
        flags |= SLIME_HTTP_FLAG_CHUNKED;
    }
    unsafe {
        *out_status = resp.status;
        *out_flags = flags;
        *out_consumed = consumed;
        *out_header_count = resp.headers.len();
        *out_body_len = resp.body.len();
    }
    SLIME_HTTP_V1_OK
}

/// Parses one HTTP/1.1 response from caller-owned `in_buf`.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_http_v1_parse_response(
    cfg: *const SlimeHttpConfigV1,
    in_buf: *const u8,
    in_len: usize,
    out_status: *mut u16,
    out_flags: *mut u32,
    out_consumed: *mut usize,
    out_headers: *mut SlimeHttpHeaderSpanV1,
    max_headers_out: usize,
    out_header_count: *mut usize,
    out_body: *mut u8,
    body_cap: usize,
    out_body_len: *mut usize,
) -> i32 {
    parse_response_impl(
        cfg, in_buf, in_len, out_status, out_flags, out_consumed, out_headers, max_headers_out,
        out_header_count, out_body, body_cap, out_body_len, false,
    )
}

/// Parses one HTTP/1.1 response at connection EOF (accepting close-delimited bodies while
/// still rejecting truncated `Content-Length` or `chunked` bodies).
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_http_v1_parse_response_eof(
    cfg: *const SlimeHttpConfigV1,
    in_buf: *const u8,
    in_len: usize,
    out_status: *mut u16,
    out_flags: *mut u32,
    out_consumed: *mut usize,
    out_headers: *mut SlimeHttpHeaderSpanV1,
    max_headers_out: usize,
    out_header_count: *mut usize,
    out_body: *mut u8,
    body_cap: usize,
    out_body_len: *mut usize,
) -> i32 {
    parse_response_impl(
        cfg, in_buf, in_len, out_status, out_flags, out_consumed, out_headers, max_headers_out,
        out_header_count, out_body, body_cap, out_body_len, true,
    )
}

/// Computes RFC 6455 `Sec-WebSocket-Accept` into caller-owned `out_buf`.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_ws_v1_accept_key(
    key_ptr: *const u8,
    key_len: usize,
    out_buf: *mut u8,
    out_cap: usize,
    out_written: *mut usize,
) -> i32 {
    if key_ptr.is_null()
        || out_buf.is_null()
        || out_written.is_null()
        || !len_in_bounds(out_cap, size_of::<u8>())
    {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(kb) = (unsafe { slice_from_raw_checked(key_ptr, key_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let Ok(key) = core::str::from_utf8(kb) else {
        return SLIME_HTTP_V1_ERR_INVALID_UTF8;
    };
    let accept = ws_accept_key_bytes(key);
    if accept.len() > out_cap {
        unsafe { *out_written = accept.len() };
        return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
    }
    unsafe { slice::from_raw_parts_mut(out_buf, accept.len()) }.copy_from_slice(&accept);
    unsafe { *out_written = accept.len() };
    SLIME_HTTP_V1_OK
}

/// Validates a server WebSocket upgrade request and writes the `101` response to `out_resp`.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_ws_v1_server_upgrade(
    req_ptr: *const u8,
    req_len: usize,
    max_header_bytes: usize,
    out_resp: *mut u8,
    out_cap: usize,
    out_written: *mut usize,
    out_consumed: *mut usize,
) -> i32 {
    if req_ptr.is_null()
        || out_resp.is_null()
        || out_written.is_null()
        || out_consumed.is_null()
        || !len_in_bounds(out_cap, size_of::<u8>())
    {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(req) = (unsafe { slice_from_raw_checked(req_ptr, req_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let (key, consumed) = match ws_parse_server_handshake_borrowed(req, max_header_bytes) {
        Ok(v) => v,
        Err(e) => return map_ws_err(e),
    };
    let accept = ws_accept_key_bytes(key);
    let total = WS_UPGRADE_RESP_PREFIX.len() + accept.len() + WS_UPGRADE_RESP_SUFFIX.len();
    if total > out_cap {
        unsafe { *out_written = total };
        return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
    }
    let out = unsafe { slice::from_raw_parts_mut(out_resp, total) };
    let p = WS_UPGRADE_RESP_PREFIX.len();
    let a = p + accept.len();
    out[..p].copy_from_slice(WS_UPGRADE_RESP_PREFIX);
    out[p..a].copy_from_slice(&accept);
    out[a..total].copy_from_slice(WS_UPGRADE_RESP_SUFFIX);
    unsafe {
        *out_written = total;
        *out_consumed = consumed;
    }
    SLIME_HTTP_V1_OK
}

/// Verifies a server `101 Switching Protocols` response against `key_ptr`.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_ws_v1_verify_client_upgrade(
    resp_ptr: *const u8,
    resp_len: usize,
    key_ptr: *const u8,
    key_len: usize,
    max_header_bytes: usize,
    out_consumed: *mut usize,
) -> i32 {
    if resp_ptr.is_null() || key_ptr.is_null() || out_consumed.is_null() {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(resp) = (unsafe { slice_from_raw_checked(resp_ptr, resp_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let Some(kb) = (unsafe { slice_from_raw_checked(key_ptr, key_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let Ok(key) = core::str::from_utf8(kb) else {
        return SLIME_HTTP_V1_ERR_INVALID_UTF8;
    };
    match ws_verify_client_handshake_response(resp, key, max_header_bytes) {
        Ok(c) => {
            unsafe { *out_consumed = c };
            SLIME_HTTP_V1_OK
        }
        Err(e) => map_ws_err(e),
    }
}

/// Encodes one RFC 6455 WebSocket frame into caller-owned `out_buf`.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_ws_v1_encode_frame(
    fin: u8,
    opcode: u8,
    payload_ptr: *const u8,
    payload_len: usize,
    has_mask: u8,
    mask_key: *const u8,
    out_buf: *mut u8,
    out_cap: usize,
    out_written: *mut usize,
) -> i32 {
    if out_written.is_null()
        || !len_in_bounds(out_cap, size_of::<u8>())
        || (has_mask != 0 && mask_key.is_null())
        || (out_cap > 0 && out_buf.is_null())
    {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(payload_bytes) = (unsafe { slice_from_raw_checked(payload_ptr, payload_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let op = match WsOpcode::from_wire(opcode) {
        Ok(o) => o,
        Err(e) => return map_ws_err(e),
    };
    let Some(payload) = try_bytes_to_vec(payload_bytes) else {
        return SLIME_HTTP_V1_ERR_LIMIT;
    };
    let mk = if has_mask != 0 {
        let s = unsafe { slice::from_raw_parts(mask_key, 4) };
        Some([s[0], s[1], s[2], s[3]])
    } else {
        None
    };
    let wire = match (WsFrame {
        fin: fin != 0,
        opcode: op,
        payload,
    }
    .try_encode(mk))
    {
        Ok(w) => w,
        Err(e) => return map_ws_err(e),
    };
    if wire.len() > out_cap {
        unsafe { *out_written = wire.len() };
        return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
    }
    if !wire.is_empty() {
        unsafe { slice::from_raw_parts_mut(out_buf, wire.len()) }.copy_from_slice(&wire);
    }
    unsafe { *out_written = wire.len() };
    SLIME_HTTP_V1_OK
}

/// Decodes one RFC 6455 WebSocket frame from `in_buf` into caller-owned `out_payload`.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_ws_v1_decode_frame(
    in_buf: *const u8,
    in_len: usize,
    is_server: u8,
    max_msg_bytes: usize,
    out_meta: *mut SlimeWsFrameMetaV1,
    out_payload: *mut u8,
    payload_cap: usize,
) -> i32 {
    if out_meta.is_null()
        || !len_in_bounds(payload_cap, size_of::<u8>())
        || (payload_cap > 0 && out_payload.is_null())
    {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(input) = (unsafe { slice_from_raw_checked(in_buf, in_len) }) else {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    };
    let cfg = if is_server != 0 {
        WsConfig::server(max_msg_bytes)
    } else {
        WsConfig::client(max_msg_bytes)
    };
    let (frame, consumed) = match WsFrame::decode(input, &cfg) {
        Ok(v) => v,
        Err(e) => return map_ws_err(e),
    };
    if frame.payload.len() > payload_cap {
        return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
    }
    if !frame.payload.is_empty() {
        unsafe { slice::from_raw_parts_mut(out_payload, frame.payload.len()) }
            .copy_from_slice(&frame.payload);
    }
    let close_code = if frame.opcode == WsOpcode::Close && frame.payload.len() >= 2 {
        u16::from_be_bytes([frame.payload[0], frame.payload[1]])
    } else {
        0
    };
    unsafe {
        *out_meta = SlimeWsFrameMetaV1 {
            fin: u8::from(frame.fin),
            opcode: frame.opcode.to_wire(),
            close_code,
            payload_len: frame.payload.len(),
            consumed,
        };
    }
    SLIME_HTTP_V1_OK
}

/// Opens a generational logical WebSocket session handle.
///
/// # Safety
/// `out_handle` must be a valid writable pointer if non-null.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_ws_v1_session_open(
    max_msg_bytes: usize,
    max_queued_bytes: usize,
    out_handle: *mut u64,
) -> i32 {
    if out_handle.is_null() {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let mut tbl = ws_table().lock();
    for (i, slot) in tbl.iter_mut().enumerate() {
        if slot.sess.is_none() && !slot.exhausted {
            slot.sess = Some(WsSession::new(max_msg_bytes, max_queued_bytes));
            unsafe { *out_handle = pack_handle((i + 1) as u32, slot.gen) };
            return SLIME_HTTP_V1_OK;
        }
    }
    if tbl.len() >= u32::MAX as usize || tbl.try_reserve(1).is_err() {
        return SLIME_HTTP_V1_ERR_LIMIT;
    }
    tbl.push(WsSlot {
        gen: 1,
        exhausted: false,
        sess: Some(WsSession::new(max_msg_bytes, max_queued_bytes)),
    });
    unsafe { *out_handle = pack_handle(tbl.len() as u32, 1) };
    SLIME_HTTP_V1_OK
}

/// Transitions a WebSocket session to `ClosingSent` and writes its Close frame to `out_buf`.
///
/// # Safety
/// Non-null pointers must reference valid readable/writable buffers of the stated lengths.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn slime_ws_v1_session_close_frame(
    handle: u64,
    code: u16,
    out_buf: *mut u8,
    out_cap: usize,
    out_written: *mut usize,
) -> i32 {
    if out_buf.is_null()
        || out_written.is_null()
        || !len_in_bounds(out_cap, size_of::<u8>())
    {
        return SLIME_HTTP_V1_ERR_INVALID_ARG;
    }
    let Some(idx) = (handle as u32).checked_sub(1) else {
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    };
    let gen = (handle >> 32) as u32;
    let mut tbl = ws_table().lock();
    let Some(slot) = tbl.get_mut(idx as usize) else {
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    };
    if slot.gen != gen || slot.exhausted {
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    }
    let Some(sess) = slot.sess.as_mut() else {
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    };
    let frame = match sess.initiate_close(WsCloseCode(code), "") {
        Ok(f) => f,
        Err(e) => return map_ws_err(e),
    };
    let wire = match frame.try_encode(None) {
        Ok(w) => w,
        Err(e) => return map_ws_err(e),
    };
    if wire.len() > out_cap {
        unsafe { *out_written = wire.len() };
        return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
    }
    unsafe { slice::from_raw_parts_mut(out_buf, wire.len()) }.copy_from_slice(&wire);
    unsafe { *out_written = wire.len() };
    SLIME_HTTP_V1_OK
}

#[no_mangle]
#[allow(unsafe_code)]
pub extern "C" fn slime_ws_v1_session_destroy(handle: u64) -> i32 {
    let Some(idx) = (handle as u32).checked_sub(1) else {
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    };
    let gen = (handle >> 32) as u32;
    let mut tbl = ws_table().lock();
    let Some(slot) = tbl.get_mut(idx as usize) else {
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    };
    if slot.gen != gen || slot.sess.is_none() {
        return SLIME_HTTP_V1_ERR_STALE_HANDLE;
    }
    slot.sess = None;
    if slot.gen == u32::MAX {
        slot.exhausted = true;
    } else {
        slot.gen += 1;
    }
    SLIME_HTTP_V1_OK
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;

    #[test]
    fn null_zero_len_header_kv_and_oversized_lengths_return_errors() {
        let mut out = [0u8; 256];
        let mut written = 0usize;
        let kv = SlimeHttpHeaderKV {
            name_ptr: core::ptr::null(),
            name_len: 0,
            val_ptr: core::ptr::null(),
            val_len: 0,
        };
        let rc = unsafe {
            slime_http_v1_encode_response(
                200,
                core::ptr::null(),
                0,
                &kv,
                1,
                core::ptr::null(),
                0,
                0,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            )
        };
        assert_eq!(rc, SLIME_HTTP_V1_ERR_MALFORMED);

        let mut meta = SlimeHttpReqMetaV1::default();
        let rc = unsafe {
            slime_http_v1_parse_request(
                core::ptr::null(),
                b"x".as_ptr(),
                usize::MAX,
                0,
                &mut meta,
                core::ptr::null_mut(),
                0,
                core::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(rc, SLIME_HTTP_V1_ERR_INVALID_ARG);

        let rc = unsafe {
            slime_http_v1_encode_response(
                200,
                b"OK".as_ptr(),
                2,
                &kv,
                usize::MAX,
                core::ptr::null(),
                0,
                0,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            )
        };
        assert_eq!(rc, SLIME_HTTP_V1_ERR_INVALID_ARG);

        let mut fm = SlimeWsFrameMetaV1::default();
        let rc = unsafe {
            slime_ws_v1_decode_frame(
                b"x".as_ptr(),
                (isize::MAX as usize) + 1,
                1,
                128,
                &mut fm,
                core::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(rc, SLIME_HTTP_V1_ERR_INVALID_ARG);

        let rc = unsafe {
            slime_ws_v1_encode_frame(
                1,
                1,
                b"x".as_ptr(),
                usize::MAX,
                0,
                core::ptr::null(),
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            )
        };
        assert_eq!(rc, SLIME_HTTP_V1_ERR_INVALID_ARG);
    }

    #[test]
    fn adversarial_http_and_ws_fuzz_never_panics() {
        let cfg = SlimeHttpConfigV1 {
            max_headers: 8,
            max_header_bytes: 256,
            max_body_bytes: 256,
            deadline_ns: 1_000_000_000,
        };
        let alphabet = b"GETPOSTHTTP/1.1 200\r\n:0123456789abcdef;chunkedContent-LengthTransfer-Encoding\x00\x01\x7f\x80\xfe\xff";
        let mut seed: u64 = 0x517c_c1b7_2722_0a95;
        let mut next = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut input = Vec::with_capacity(300);
        let mut hdrs = [SlimeHttpHeaderSpanV1::default(); 8];
        let mut body = [0u8; 256];
        let mut req_meta = SlimeHttpReqMetaV1::default();
        let mut ws_meta = SlimeWsFrameMetaV1::default();
        let mut status = 0u16;
        let mut flags = 0u32;
        let mut consumed = 0usize;
        let mut hcount = 0usize;
        let mut body_len = 0usize;
        let mut resp_buf = [0u8; 256];
        let mut written = 0usize;

        for _ in 0..50_000 {
            input.clear();
            let len = (next() % 140) as usize;
            for _ in 0..len {
                let idx = (next() as usize) % alphabet.len();
                input.push(alphabet[idx]);
            }
            let r1 = unsafe {
                slime_http_v1_parse_request(
                    &cfg,
                    input.as_ptr(),
                    input.len(),
                    next() % 2_000_000_000,
                    &mut req_meta,
                    hdrs.as_mut_ptr(),
                    hdrs.len(),
                    body.as_mut_ptr(),
                    body.len(),
                )
            };
            assert!(r1 <= 0 && r1 != SLIME_HTTP_V1_ERR_PANIC);

            let r2 = unsafe {
                slime_http_v1_parse_response(
                    &cfg,
                    input.as_ptr(),
                    input.len(),
                    &mut status,
                    &mut flags,
                    &mut consumed,
                    hdrs.as_mut_ptr(),
                    hdrs.len(),
                    &mut hcount,
                    body.as_mut_ptr(),
                    body.len(),
                    &mut body_len,
                )
            };
            assert!(r2 <= 0 && r2 != SLIME_HTTP_V1_ERR_PANIC);

            let r3 = unsafe {
                slime_http_v1_parse_response_eof(
                    &cfg,
                    input.as_ptr(),
                    input.len(),
                    &mut status,
                    &mut flags,
                    &mut consumed,
                    hdrs.as_mut_ptr(),
                    hdrs.len(),
                    &mut hcount,
                    body.as_mut_ptr(),
                    body.len(),
                    &mut body_len,
                )
            };
            assert!(r3 <= 0 && r3 != SLIME_HTTP_V1_ERR_PANIC);

            let r4 = unsafe {
                slime_ws_v1_decode_frame(
                    input.as_ptr(),
                    input.len(),
                    (next() & 1) as u8,
                    256,
                    &mut ws_meta,
                    body.as_mut_ptr(),
                    body.len(),
                )
            };
            assert!(r4 <= 0 && r4 != SLIME_HTTP_V1_ERR_PANIC);

            let r5 = unsafe {
                slime_ws_v1_server_upgrade(
                    input.as_ptr(),
                    input.len(),
                    256,
                    resp_buf.as_mut_ptr(),
                    resp_buf.len(),
                    &mut written,
                    &mut consumed,
                )
            };
            assert!(r5 <= 0 && r5 != SLIME_HTTP_V1_ERR_PANIC);

            let r6 = unsafe {
                slime_ws_v1_verify_client_upgrade(
                    input.as_ptr(),
                    input.len(),
                    b"dGhlIHNhbXBsZSBub25jZQ==".as_ptr(),
                    24,
                    256,
                    &mut consumed,
                )
            };
            assert!(r6 <= 0 && r6 != SLIME_HTTP_V1_ERR_PANIC);
        }
    }

    #[test]
    fn ws_accept_and_session_lifecycle_edge_cases() {
        let mut out = [0u8; 64];
        let mut written = 0usize;
        let key = b"dGhlIHNhbXBsZSBub25jZQ==";
        assert_eq!(
            unsafe {
                slime_ws_v1_accept_key(key.as_ptr(), key.len(), out.as_mut_ptr(), 10, &mut written)
            },
            SLIME_HTTP_V1_ERR_BUFFER_SMALL
        );
        assert_eq!(written, 28);
        assert_eq!(
            unsafe {
                slime_ws_v1_accept_key(key.as_ptr(), key.len(), out.as_mut_ptr(), out.len(), &mut written)
            },
            SLIME_HTTP_V1_OK
        );
        assert_eq!(&out[..written], b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

        let mut h = 0u64;
        assert_eq!(unsafe { slime_ws_v1_session_open(1024, 4096, &mut h) }, SLIME_HTTP_V1_OK);
        assert_eq!(
            unsafe { slime_ws_v1_session_close_frame(h, 1006, out.as_mut_ptr(), out.len(), &mut written) },
            SLIME_HTTP_V1_ERR_PROTOCOL
        );
        assert_eq!(
            unsafe { slime_ws_v1_session_close_frame(h, 1000, out.as_mut_ptr(), 2, &mut written) },
            SLIME_HTTP_V1_ERR_BUFFER_SMALL
        );
        assert_eq!(written, 4);
        assert_eq!(
            unsafe { slime_ws_v1_session_close_frame(h, 1000, out.as_mut_ptr(), out.len(), &mut written) },
            SLIME_HTTP_V1_OK
        );
        assert_eq!(written, 4);
        assert_eq!(slime_ws_v1_session_destroy(h), SLIME_HTTP_V1_OK);
        assert_eq!(slime_ws_v1_session_destroy(h), SLIME_HTTP_V1_ERR_STALE_HANDLE);
        assert_eq!(slime_ws_v1_session_destroy(0), SLIME_HTTP_V1_ERR_STALE_HANDLE);
        assert_eq!(slime_ws_v1_session_destroy(u64::MAX), SLIME_HTTP_V1_ERR_STALE_HANDLE);
    }

    #[test]
    fn concurrent_ws_sessions_preserve_uniqueness_and_generation() {
        let handles: Vec<u64> = std::thread::scope(|scope| {
            let mut joins = Vec::new();
            for _ in 0..8 {
                joins.push(scope.spawn(|| {
                    let mut local = Vec::new();
                    for _ in 0..64 {
                        let mut h = 0u64;
                        assert_eq!(
                            unsafe { slime_ws_v1_session_open(1024, 1024, &mut h) },
                            SLIME_HTTP_V1_OK
                        );
                        local.push(h);
                    }
                    local
                }));
            }
            joins
                .into_iter()
                .flat_map(|j| j.join().expect("worker thread"))
                .collect()
        });
        let mut sorted = handles.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), handles.len());
        for h in handles {
            assert_eq!(slime_ws_v1_session_destroy(h), SLIME_HTTP_V1_OK);
            assert_eq!(slime_ws_v1_session_destroy(h), SLIME_HTTP_V1_ERR_STALE_HANDLE);
        }
    }

    #[test]
    fn parse_response_matches_header_names_at_line_start() {
        let raw = concat!(
            "HTTP/1.1 200 OK\r\n",
            "X-Not-Content-Length: 99\r\n",
            "X-Note: content-length: 12\r\n",
            "content-length: 5\r\n",
            "X-Foo-Bar: baz: 1\r\n",
            "Bar: 2\r\n",
            "\r\n",
            "hello"
        )
        .as_bytes();
        let expected = [
            ("X-Not-Content-Length", "99"),
            ("X-Note", "content-length: 12"),
            ("content-length", "5"),
            ("X-Foo-Bar", "baz: 1"),
            ("Bar", "2"),
        ];
        for eof in [false, true] {
            let mut status = 0u16;
            let mut flags = 0u32;
            let mut consumed = 0usize;
            let mut hdrs = [SlimeHttpHeaderSpanV1 {
                name: SlimeSpanV1 { offset: 0, len: 0 },
                value: SlimeSpanV1 { offset: 0, len: 0 },
            }; 8];
            let mut hcount = 0usize;
            let mut body = [0u8; 16];
            let mut body_len = 0usize;
            let rc = unsafe {
                if eof {
                    slime_http_v1_parse_response_eof(
                        core::ptr::null(),
                        raw.as_ptr(),
                        raw.len(),
                        &mut status,
                        &mut flags,
                        &mut consumed,
                        hdrs.as_mut_ptr(),
                        hdrs.len(),
                        &mut hcount,
                        body.as_mut_ptr(),
                        body.len(),
                        &mut body_len,
                    )
                } else {
                    slime_http_v1_parse_response(
                        core::ptr::null(),
                        raw.as_ptr(),
                        raw.len(),
                        &mut status,
                        &mut flags,
                        &mut consumed,
                        hdrs.as_mut_ptr(),
                        hdrs.len(),
                        &mut hcount,
                        body.as_mut_ptr(),
                        body.len(),
                        &mut body_len,
                    )
                }
            };
            assert_eq!(rc, SLIME_HTTP_V1_OK);
            assert_eq!(status, 200);
            assert_eq!(consumed, raw.len());
            assert_eq!(&body[..body_len], b"hello");
            assert_eq!(hcount, expected.len());
            for (span, (want_name, want_val)) in hdrs[..hcount].iter().zip(expected.iter()) {
                let got_name = &raw[span.name.offset..span.name.offset + span.name.len];
                let got_val = &raw[span.value.offset..span.value.offset + span.value.len];
                assert_eq!(got_name, want_name.as_bytes());
                assert_eq!(got_val, want_val.as_bytes());
            }
        }
    }
}
