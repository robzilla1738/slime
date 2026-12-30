
use slime_mir::TrapCode;

use crate::trampoline::{
    with_bytes, with_host_mut, JitContext,
};

pub(crate) extern "C" fn rt_print_empty(ctx: *mut JitContext) -> u32 {
    with_host_mut(ctx, |host| {
        host.stdout.push('\n');
        0
    })
    .unwrap_or(1)
}
pub(crate) extern "C" fn rt_print_str(
    ctx: *mut JitContext,
    ptr: *const u8,
    len: i64,
    newline: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let count = len.max(0) as usize;
        let byte_len = count.saturating_mul(4);
        if count > 0 {
            if let Err(st) = host.shadow_check_read(ptr, byte_len) {
                return st;
            }
            let ok = with_bytes(ptr, byte_len, |raw| {
                let mut bytes = Vec::with_capacity(count);
                for &chunk in raw.as_chunks::<4>().0 {
                    bytes.push(u32::from_ne_bytes(chunk) as u8);
                }
                host.stdout.push_str(&String::from_utf8_lossy(&bytes));
            });
            if ok.is_none() {
                return TrapCode::Panic as u32;
            }
        }
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}
pub(crate) extern "C" fn rt_print_string(
    ctx: *mut JitContext,
    tbl_handle: u64,
    newline: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(buf) = host.read_buffer(tbl_handle) else {
            return TrapCode::WrongTable as u32;
        };
        let used = buf.len as usize * 4;
        let raw = &buf.data.as_bytes()[..used];
        let mut bytes = Vec::with_capacity(buf.len as usize);
        for &chunk in raw.as_chunks::<4>().0 {
            bytes.push(u32::from_ne_bytes(chunk) as u8);
        }
        host.stdout.push_str(&String::from_utf8_lossy(&bytes));
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}
pub(crate) extern "C" fn rt_print_bool(ctx: *mut JitContext, val: u32, newline: u32) -> u32 {
    with_host_mut(ctx, |host| {
        host.stdout.push_str(if val != 0 { "true" } else { "false" });
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}
pub(crate) extern "C" fn rt_print_signed(ctx: *mut JitContext, val: i64, newline: u32) -> u32 {
    use std::fmt::Write as _;
    with_host_mut(ctx, |host| {
        let _ = write!(host.stdout, "{val}");
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}
pub(crate) extern "C" fn rt_print_unsigned(ctx: *mut JitContext, val: u64, newline: u32) -> u32 {
    use std::fmt::Write as _;
    with_host_mut(ctx, |host| {
        let _ = write!(host.stdout, "{val}");
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}
