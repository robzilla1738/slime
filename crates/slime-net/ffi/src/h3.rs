//! Native HTTP/3. The no_std parser archive stays independent of this feature.
//! Each process has one immutable grant, runtime and registry. Operations
//! reserve their own resources without holding a global lock across I/O.
use super::slice_from_raw_checked;
use slime_io::{IoErrorKind, NetGrant};
use slime_net::secure_h3::{Limits, Provider, DEFAULT_TIMEOUT};
use std::{io, ptr, sync::OnceLock, time::Duration};

fn parse_deadline_ms(raw: &str) -> io::Result<Duration> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let ms = raw.parse::<u64>().map_err(|_| invalid())?;
    let duration = Duration::from_millis(ms);
    let _ = Limits::new(duration, 1, 1)?;
    Ok(duration)
}

fn configured_deadline() -> io::Result<Duration> {
    match std::env::var("SLIME_H3_DEADLINE_MS") {
        Ok(raw) => parse_deadline_ms(&raw),
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_TIMEOUT),
        Err(_) => Err(invalid()),
    }
}

fn stream_timeout(timeout_ms: u64) -> io::Result<Duration> {
    let duration = Duration::from_millis(timeout_ms);
    let _ = Limits::new(duration, 1, 1)?;
    Ok(duration)
}

fn host() -> io::Result<Provider> {
    static HOST: OnceLock<io::Result<Provider>> = OnceLock::new();
    HOST.get_or_init(|| {
        let grant = match std::env::var("SLIME_GRANT_NET") {
            Ok(raw) => NetGrant::parse(&raw, 256)
                .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))?,
            Err(std::env::VarError::NotPresent) => NetGrant::denied(),
            Err(_) => return Err(io::ErrorKind::PermissionDenied.into()),
        };
        Provider::new(grant, configured_deadline()?)
    })
    .as_ref()
    .cloned()
    .map_err(|e| e.kind().into())
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidInput.into()
}

fn finish_result(result: io::Result<()>) -> u32 {
    result
        .err()
        .map_or(0, |e| Provider::error_kind(e.kind()) as u32)
}

#[allow(unsafe_code)]
unsafe fn bytes<'a>(data: *const u8, len: u64) -> io::Result<&'a [u8]> {
    let size = usize::try_from(len).map_err(|_| invalid())?;
    if size > 16 * 1024 * 1024 {
        return Err(invalid());
    }
    // SAFETY: caller provides a live byte slice for this call. The helper
    // checks null, zero-length and representable pointer offsets.
    unsafe { slice_from_raw_checked(data, size) }.ok_or_else(invalid)
}

#[allow(unsafe_code)]
unsafe fn text<'a>(data: *const u8, len: u64) -> io::Result<&'a str> {
    std::str::from_utf8(unsafe { bytes(data, len)? }).map_err(|_| invalid())
}

// Result bytes are copied into caller-owned Slime storage before this
// allocation is returned to the same C allocator by slime_cap_net_h3_free.
extern "C" {
    fn malloc(len: usize) -> *mut std::ffi::c_void;
    fn free(p: *mut std::ffi::c_void);
}

/// # Safety
/// Pass null or a live allocation returned by a byte-producing H3 call, once.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_free(buf: *mut u8) {
    unsafe { free(buf.cast()) }
}

#[allow(unsafe_code)]
unsafe fn output_handle(out: *mut u64, f: impl FnOnce() -> io::Result<u64>) -> u32 {
    if out.is_null() || !out.is_aligned() {
        return IoErrorKind::InvalidInput as u32;
    }
    // SAFETY: only exported ABI wrappers invoke this helper. They require
    // exclusive, aligned, writable slots. No slot is read before initialization.
    #[allow(unsafe_code)]
    unsafe {
        out.write(0);
    }
    finish_result(f().map(|id| {
        #[allow(unsafe_code)]
        unsafe {
            out.write(id);
        }
    }))
}

#[allow(unsafe_code)]
unsafe fn output_bytes(
    data: *mut *mut u8,
    len: *mut u64,
    f: impl FnOnce() -> io::Result<Vec<u8>>,
) -> u32 {
    if data.is_null() || !data.is_aligned() || len.is_null() || !len.is_aligned() {
        return IoErrorKind::InvalidInput as u32;
    }
    unsafe {
        data.write(ptr::null_mut());
        len.write(0);
    }
    finish_result(f().and_then(|buf| {
        if buf.is_empty() {
            return Ok(());
        }
        // SAFETY: the caller owns both output slots and the new allocation
        // cannot overlap the live Vec. Both lengths use byte units.
        unsafe {
            let dst = malloc(buf.len()).cast::<u8>();
            if dst.is_null() {
                return Err(io::ErrorKind::OutOfMemory.into());
            }
            ptr::copy_nonoverlapping(buf.as_ptr(), dst, buf.len());
            data.write(dst);
            len.write(buf.len() as u64);
        }
        Ok(())
    }))
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_listen(
    addr: *const u8,
    addr_len: u64,
    cert: *const u8,
    cert_len: u64,
    key: *const u8,
    key_len: u64,
    out: *mut u64,
) -> u32 {
    unsafe {
        output_handle(out, || {
            host()?.listen(
                text(addr, addr_len)?,
                bytes(cert, cert_len)?.to_vec(),
                bytes(key, key_len)?.to_vec(),
            )
        })
    }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_address(
    listener: u64,
    out: *mut *mut u8,
    out_len: *mut u64,
) -> u32 {
    unsafe {
        output_bytes(out, out_len, || {
            host()?.address(listener).map(String::into_bytes)
        })
    }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_accept(listener: u64, out: *mut u64) -> u32 {
    unsafe { output_handle(out, || host()?.accept(listener)) }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_connect(
    authority: *const u8,
    authority_len: u64,
    anchor: *const u8,
    anchor_len: u64,
    out: *mut u64,
) -> u32 {
    unsafe {
        output_handle(out, || {
            host()?.connect(
                text(authority, authority_len)?,
                bytes(anchor, anchor_len)?.to_vec(),
            )
        })
    }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_open(
    connection: u64,
    method: *const u8,
    method_len: u64,
    path: *const u8,
    path_len: u64,
    fields: *const u8,
    fields_len: u64,
    out: *mut u64,
) -> u32 {
    unsafe {
        output_handle(out, || {
            host()?.open(
                connection,
                text(method, method_len)?,
                text(path, path_len)?,
                bytes(fields, fields_len)?,
            )
        })
    }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_open_deadline(
    connection: u64,
    method: *const u8,
    method_len: u64,
    path: *const u8,
    path_len: u64,
    fields: *const u8,
    fields_len: u64,
    timeout_ms: u64,
    out: *mut u64,
) -> u32 {
    unsafe {
        output_handle(out, || {
            let timeout = stream_timeout(timeout_ms)?;
            host()?.open_with_deadline(
                connection,
                text(method, method_len)?,
                text(path, path_len)?,
                bytes(fields, fields_len)?,
                timeout,
            )
        })
    }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_receive(connection: u64, out: *mut u64) -> u32 {
    unsafe { output_handle(out, || host()?.receive(connection)) }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_receive_deadline(
    connection: u64,
    timeout_ms: u64,
    out: *mut u64,
) -> u32 {
    unsafe {
        output_handle(out, || {
            let timeout = stream_timeout(timeout_ms)?;
            host()?.receive_with_deadline(connection, timeout)
        })
    }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_respond(
    exchange: u64,
    status: u32,
    fields: *const u8,
    fields_len: u64,
) -> u32 {
    unsafe {
        finish_result((|| {
            host()?.respond(
                exchange,
                u16::try_from(status).map_err(|_| invalid())?,
                bytes(fields, fields_len)?,
            )
        })())
    }
}

#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn slime_cap_net_h3_response(exchange: u64) -> u32 {
    finish_result((|| host()?.response(exchange))())
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_head(
    exchange: u64,
    out: *mut *mut u8,
    out_len: *mut u64,
) -> u32 {
    unsafe { output_bytes(out, out_len, || host()?.head(exchange)) }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_read(
    exchange: u64,
    out: *mut *mut u8,
    out_len: *mut u64,
) -> u32 {
    unsafe {
        output_bytes(out, out_len, || {
            host()?.read(exchange).map(Option::unwrap_or_default)
        })
    }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_trailers(
    exchange: u64,
    out: *mut *mut u8,
    out_len: *mut u64,
) -> u32 {
    unsafe { output_bytes(out, out_len, || host()?.trailers(exchange)) }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_write(
    exchange: u64,
    data: *const u8,
    data_len: u64,
) -> u32 {
    unsafe {
        finish_result((|| {
            host()?.write(exchange, bytes(data, data_len)?.to_vec())
        })())
    }
}

/// # Safety
/// Each input slice is readable for the call. Output pointers must be
/// aligned, writable and disjoint from all other inputs and outputs.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn slime_cap_net_h3_finish(
    exchange: u64,
    trailers: *const u8,
    trailers_len: u64,
) -> u32 {
    unsafe {
        finish_result((|| {
            host()?.finish(exchange, bytes(trailers, trailers_len)?)
        })())
    }
}

#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn slime_cap_net_h3_close(handle: u64) -> u32 {
    finish_result((|| host()?.close(handle))())
}
