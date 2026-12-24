//! W5 comparator with the same wasm32 slice and output ABI as slime_importer.
#![no_std]

use core::{panic::PanicInfo, slice};

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

#[repr(C)]
pub struct Parsed {
    id: u64,
    cents: i64,
    start: u64,
    end: u64,
    field: u32,
    kind: u32,
    ok: u32,
    padding: u32,
}

#[repr(C)]
pub struct Summary {
    rows: u64,
    inserted: u64,
    unchanged: u64,
    rejected: u64,
    conflicts: u64,
    changes: u64,
    total: i64,
    delta: i64,
    last_delta: i64,
    overflow: u32,
    delta_overflow: u32,
}

fn number(digits: &[u32]) -> Option<u64> {
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0u64, |value, &ch| {
        let digit = ch.checked_sub(48)?;
        if digit > 9 {
            return None;
        }
        value.checked_mul(10)?.checked_add(u64::from(digit))
    })
}

fn parse(line: &[u32]) -> Option<(u64, i64)> {
    let line = line.strip_suffix(&[13]).unwrap_or(line);
    let comma = line.iter().position(|&ch| ch == 44)?;
    let id = number(&line[..comma])?;
    let cents = &line[comma + 1..];
    let signed = match cents.strip_prefix(&[45]) {
        Some(digits) => -i128::from(number(digits)?),
        None => i128::from(number(cents)?),
    };
    Some((id, i64::try_from(signed).ok()?))
}

/// # Safety
/// The host lends an aligned, initialized slice of `len` wasm32 words.
#[no_mangle]
pub unsafe extern "C" fn slime_importer_probe_u8_stride(ptr: *const u32, len: usize) -> u32 {
    if len < 2 {
        0
    } else {
        unsafe { *ptr.add(1) }
    }
}

/// # Safety
/// The host lends `len` aligned u32 values disjoint from the output record.
#[no_mangle]
pub unsafe extern "C" fn slime_importer_parse_line(
    ptr: *const u32,
    len: usize,
    _: u64,
    _: u64,
    out: &mut Parsed,
) -> u32 {
    if len == 0 {
        return 0;
    }
    let line = unsafe { slice::from_raw_parts(ptr, len) };
    let Some((id, cents)) = parse(line) else {
        return 0;
    };
    out.id = id;
    out.cents = cents;
    out.ok = 1;
    1
}

#[no_mangle]
pub extern "C" fn slime_importer_apply_row(
    summary: &mut Summary,
    _: u64,
    cents: i64,
    present: u32,
    previous: i64,
) -> u32 {
    summary.rows = summary.rows.saturating_add(1);
    summary.last_delta = 0;
    if cents < 0 {
        summary.rejected = summary.rejected.saturating_add(1);
        return 3;
    }
    if present == 0 {
        summary.inserted = summary.inserted.saturating_add(1);
        if summary.overflow == 0 {
            match summary.total.checked_add(cents) {
                Some(total) => summary.total = total,
                None => summary.overflow = 1,
            }
        }
        return 1;
    }
    if previous == cents {
        summary.unchanged = summary.unchanged.saturating_add(1);
        return 2;
    }
    summary.changes = summary.changes.saturating_add(1);
    summary.conflicts = summary.conflicts.saturating_add(1);
    summary.last_delta = previous - cents;
    if summary.delta_overflow == 0 {
        match summary.delta.checked_add(summary.last_delta) {
            Some(delta) => summary.delta = delta,
            None => summary.delta_overflow = 1,
        }
    }
    4
}
