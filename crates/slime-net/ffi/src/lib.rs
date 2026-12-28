//! Generic versioned C ABI boundary (`slime_http_v1_*` / `slime_ws_v1_*`) over
//! the pure safe Rust [`slime_net`] engine.
//!
//! Guarantees:
//! - Zero application-specific routing or business policy.
//! - Explicit caller-owned buffer lifetimes (parsed header/target/method fields
//!   are `(offset, len)` spans into the caller's `in_buf`; decoded bodies are copied
//!   into the caller's `out_body[..body_cap]`).
//! - Zero Rust panics/unwinding escape across `extern "C"` (`std::panic::catch_unwind`).
//! - Generational logical handles (`u64((gen << 32) | slot)`) for stateful parsers.

#![deny(unsafe_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::slice;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use slime_net::{
    ws_accept_key, ws_build_server_handshake_response, ws_parse_server_handshake,
    ws_verify_client_handshake_response, Http1Config, Http1Error, Http1Request, Http1Response,
    WsCloseCode, WsConfig, WsError, WsFrame, WsOpcode, WsSession,
};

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

fn guard(f: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(SLIME_HTTP_V1_ERR_PANIC)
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

fn ws_table() -> &'static Mutex<Vec<WsSlot>> {
    static TBL: OnceLock<Mutex<Vec<WsSlot>>> = OnceLock::new();
    TBL.get_or_init(|| Mutex::new(Vec::new()))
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
    guard(|| {
        if out_meta.is_null()
            || (in_len > 0 && in_buf.is_null())
            || (max_headers_out > 0 && out_headers.is_null())
            || (body_cap > 0 && out_body.is_null())
        {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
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
        let input = if in_len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(in_buf, in_len) }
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
    })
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
    guard(|| {
        if out_written.is_null()
            || (reason_len > 0 && reason_ptr.is_null())
            || (header_count > 0 && headers_ptr.is_null())
            || (body_len > 0 && body_ptr.is_null())
            || (out_cap > 0 && out_buf.is_null())
        {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        let reason_bytes = if reason_len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(reason_ptr, reason_len) }
        };
        let reason = match std::str::from_utf8(reason_bytes) {
            Ok(s) => s,
            Err(_) => return SLIME_HTTP_V1_ERR_INVALID_UTF8,
        };
        let body = if body_len == 0 {
            Vec::new()
        } else {
            unsafe { slice::from_raw_parts(body_ptr, body_len) }.to_vec()
        };
        let mut resp = Http1Response::new(status, reason, body);
        resp.keep_alive = (flags & SLIME_HTTP_FLAG_KEEP_ALIVE) != 0;
        resp.chunked = (flags & SLIME_HTTP_FLAG_CHUNKED) != 0;
        if header_count > 0 {
            let kvs = unsafe { slice::from_raw_parts(headers_ptr, header_count) };
            for kv in kvs {
                if (kv.name_len > 0 && kv.name_ptr.is_null())
                    || (kv.val_len > 0 && kv.val_ptr.is_null())
                {
                    return SLIME_HTTP_V1_ERR_INVALID_ARG;
                }
                let nb = unsafe { slice::from_raw_parts(kv.name_ptr, kv.name_len) };
                let vb = unsafe { slice::from_raw_parts(kv.val_ptr, kv.val_len) };
                let (Ok(k), Ok(v)) = (std::str::from_utf8(nb), std::str::from_utf8(vb)) else {
                    return SLIME_HTTP_V1_ERR_INVALID_UTF8;
                };
                resp.headers.push((k.to_owned(), v.to_owned()));
            }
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
    })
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
    guard(|| {
        if out_status.is_null()
            || out_flags.is_null()
            || out_consumed.is_null()
            || out_header_count.is_null()
            || out_body_len.is_null()
            || (in_len > 0 && in_buf.is_null())
            || (max_headers_out > 0 && out_headers.is_null())
            || (body_cap > 0 && out_body.is_null())
        {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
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
        let input = if in_len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(in_buf, in_len) }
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
            let first_crlf = input[..head_end].windows(2).position(|w| w == b"\r\n").unwrap_or(head_end);
            let mut pos = (first_crlf + 2).min(head_end);
            let hdr_out = unsafe { slice::from_raw_parts_mut(out_headers, resp.headers.len()) };
            for (slot, (k, v)) in hdr_out.iter_mut().zip(resp.headers.iter()) {
                let hay = &input[pos..head_end];
                let line_off = hay
                    .windows(k.len() + 1)
                    .position(|w| w[..k.len()] == *k.as_bytes() && w[k.len()] == b':')
                    .map_or(pos, |o| pos + o);
                let line_end = input[line_off..head_end]
                    .windows(2)
                    .position(|w| w == b"\r\n")
                    .map_or(head_end, |o| line_off + o);
                let val_start = (line_off + k.len() + 1).min(line_end);
                let trim_off = input[val_start..line_end]
                    .iter()
                    .position(|&b| b != b' ' && b != b'\t')
                    .map_or(line_end - val_start, |o| o);
                *slot = SlimeHttpHeaderSpanV1 {
                    name: SlimeSpanV1 { offset: line_off, len: k.len() },
                    value: SlimeSpanV1 { offset: val_start + trim_off, len: v.len() },
                };
                pos = (line_end + 2).min(head_end);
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
    })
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
    guard(|| {
        if key_ptr.is_null() || out_buf.is_null() || out_written.is_null() {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        let kb = unsafe { slice::from_raw_parts(key_ptr, key_len) };
        let Ok(key) = std::str::from_utf8(kb) else {
            return SLIME_HTTP_V1_ERR_INVALID_UTF8;
        };
        let accept = ws_accept_key(key);
        let ab = accept.as_bytes();
        if ab.len() > out_cap {
            unsafe { *out_written = ab.len() };
            return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
        }
        unsafe { slice::from_raw_parts_mut(out_buf, ab.len()) }.copy_from_slice(ab);
        unsafe { *out_written = ab.len() };
        SLIME_HTTP_V1_OK
    })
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
    guard(|| {
        if req_ptr.is_null() || out_resp.is_null() || out_written.is_null() || out_consumed.is_null() {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        let req = unsafe { slice::from_raw_parts(req_ptr, req_len) };
        let (key, consumed) = match ws_parse_server_handshake(req, max_header_bytes) {
            Ok(v) => v,
            Err(e) => return map_ws_err(e),
        };
        let resp = ws_build_server_handshake_response(&key);
        if resp.len() > out_cap {
            unsafe { *out_written = resp.len() };
            return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
        }
        unsafe { slice::from_raw_parts_mut(out_resp, resp.len()) }.copy_from_slice(&resp);
        unsafe {
            *out_written = resp.len();
            *out_consumed = consumed;
        }
        SLIME_HTTP_V1_OK
    })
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
    guard(|| {
        if resp_ptr.is_null() || key_ptr.is_null() || out_consumed.is_null() {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        let resp = unsafe { slice::from_raw_parts(resp_ptr, resp_len) };
        let kb = unsafe { slice::from_raw_parts(key_ptr, key_len) };
        let Ok(key) = std::str::from_utf8(kb) else {
            return SLIME_HTTP_V1_ERR_INVALID_UTF8;
        };
        match ws_verify_client_handshake_response(resp, key, max_header_bytes) {
            Ok(c) => {
                unsafe { *out_consumed = c };
                SLIME_HTTP_V1_OK
            }
            Err(e) => map_ws_err(e),
        }
    })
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
    guard(|| {
        if out_written.is_null()
            || (payload_len > 0 && payload_ptr.is_null())
            || (has_mask != 0 && mask_key.is_null())
            || (out_cap > 0 && out_buf.is_null())
        {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        let op = match WsOpcode::from_wire(opcode) {
            Ok(o) => o,
            Err(e) => return map_ws_err(e),
        };
        let payload = if payload_len == 0 {
            Vec::new()
        } else {
            unsafe { slice::from_raw_parts(payload_ptr, payload_len) }.to_vec()
        };
        let mk = if has_mask != 0 {
            let s = unsafe { slice::from_raw_parts(mask_key, 4) };
            Some([s[0], s[1], s[2], s[3]])
        } else {
            None
        };
        let wire = WsFrame {
            fin: fin != 0,
            opcode: op,
            payload,
        }
        .encode(mk);
        if wire.len() > out_cap {
            unsafe { *out_written = wire.len() };
            return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
        }
        unsafe { slice::from_raw_parts_mut(out_buf, wire.len()) }.copy_from_slice(&wire);
        unsafe { *out_written = wire.len() };
        SLIME_HTTP_V1_OK
    })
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
    guard(|| {
        if out_meta.is_null() || (in_len > 0 && in_buf.is_null()) || (payload_cap > 0 && out_payload.is_null()) {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        let input = if in_len == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(in_buf, in_len) }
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
    })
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
    guard(|| {
        if out_handle.is_null() {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        let Ok(mut tbl) = ws_table().lock() else {
            return SLIME_HTTP_V1_ERR_PANIC;
        };
        for (i, slot) in tbl.iter_mut().enumerate() {
            if slot.sess.is_none() && !slot.exhausted {
                slot.sess = Some(WsSession::new(max_msg_bytes, max_queued_bytes));
                unsafe { *out_handle = pack_handle((i + 1) as u32, slot.gen) };
                return SLIME_HTTP_V1_OK;
            }
        }
        if tbl.len() >= u32::MAX as usize {
            return SLIME_HTTP_V1_ERR_LIMIT;
        }
        tbl.push(WsSlot {
            gen: 1,
            exhausted: false,
            sess: Some(WsSession::new(max_msg_bytes, max_queued_bytes)),
        });
        unsafe { *out_handle = pack_handle(tbl.len() as u32, 1) };
        SLIME_HTTP_V1_OK
    })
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
    guard(|| {
        if out_buf.is_null() || out_written.is_null() {
            return SLIME_HTTP_V1_ERR_INVALID_ARG;
        }
        let slot_idx = (handle as u32).checked_sub(1);
        let gen = (handle >> 32) as u32;
        let Some(idx) = slot_idx else {
            return SLIME_HTTP_V1_ERR_STALE_HANDLE;
        };
        let Ok(mut tbl) = ws_table().lock() else {
            return SLIME_HTTP_V1_ERR_PANIC;
        };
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
        let wire = frame.encode(None);
        if wire.len() > out_cap {
            return SLIME_HTTP_V1_ERR_BUFFER_SMALL;
        }
        unsafe { slice::from_raw_parts_mut(out_buf, wire.len()) }.copy_from_slice(&wire);
        unsafe { *out_written = wire.len() };
        SLIME_HTTP_V1_OK
    })
}

#[no_mangle]
#[allow(unsafe_code)]
pub extern "C" fn slime_ws_v1_session_destroy(handle: u64) -> i32 {
    guard(|| {
        let Some(idx) = (handle as u32).checked_sub(1) else {
            return SLIME_HTTP_V1_ERR_STALE_HANDLE;
        };
        let gen = (handle >> 32) as u32;
        let Ok(mut tbl) = ws_table().lock() else {
            return SLIME_HTTP_V1_ERR_PANIC;
        };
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_contains_panics_without_unwinding() {
        assert_eq!(guard(|| panic!("boom")), SLIME_HTTP_V1_ERR_PANIC);
    }
}
