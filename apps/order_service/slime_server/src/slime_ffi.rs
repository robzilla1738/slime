//! Safe wrappers around the LLVM-compiled pure-Slime `liborder_service.a` C ABI.

#[allow(unsafe_code)]
mod raw {
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct SlimeSliceU8 {
        pub ptr: *const u8,
        pub len: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CheckedAddOut {
        pub total_cents: i64,
        pub ok: u32,
        pub _pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct ApplySummary {
        pub inserted: u64,
        pub unchanged: u64,
        pub rejected_negative: u64,
        pub review_conflicts: u64,
        pub total_cents: i64,
        pub total_overflowed: u32,
        pub _pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct ParsedLineOut {
        pub id: u64,
        pub cents: i64,
        pub err_start: u64,
        pub err_end: u64,
        pub err_field: u32,
        pub err_kind: u32,
        pub ok: u32,
        pub _pad: u32,
    }

    extern "C" {
        pub fn order_service_decide_code(
            id: u64,
            cents: i64,
            has_existing: u8,
            existing_cents: i64,
        ) -> u32;
        pub fn order_service_checked_add(total: i64, delta: i64) -> CheckedAddOut;
        pub fn order_service_within_deadline(now_ms: u64, deadline_ms: u64) -> u32;
        pub fn order_service_valid_req_id(bytes: SlimeSliceU8) -> u32;
        pub fn order_service_check_idempotency(
            has_existing: u32,
            existing_digest: SlimeSliceU8,
            incoming_digest: SlimeSliceU8,
        ) -> u32;
        pub fn order_service_apply_row(
            summary: *mut ApplySummary,
            id: u64,
            cents: i64,
            has_existing: u32,
            existing_cents: i64,
        ) -> u32;
        pub fn order_service_parse_line(
            bytes: SlimeSliceU8,
            record_num: u64,
            line_byte_offset: u64,
            out: *mut ParsedLineOut,
        ) -> u32;
        pub fn order_service_finalize_import(
            summary: *mut ApplySummary,
            now_ms: u64,
            deadline_ms: u64,
            ledger_total: i64,
        ) -> u32;
        pub fn order_service_tx_commit_status(
            seq: u64,
            pending_cents: i64,
            now_ms: u64,
            deadline_ms: u64,
            ledger_total: i64,
        ) -> u32;
    }
}

pub use raw::ApplySummary;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Idempotency {
    Fresh,
    Replay,
    Conflict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseLineError {
    pub byte_start: u64,
    pub byte_end: u64,
    pub field: u32,
    pub kind: u32,
}

#[inline]
#[allow(unsafe_code)]
fn slice(bytes: &[u8]) -> raw::SlimeSliceU8 {
    raw::SlimeSliceU8 {
        ptr: bytes.as_ptr(),
        len: bytes.len(),
    }
}

/// Calls Slime `order_service_decide_code` (`1=Insert, 2=Unchanged, 3=RejectNegative, 4=ReviewConflict`).
#[allow(unsafe_code)]
pub fn decide_code(id: u64, cents: i64, existing_cents: Option<i64>) -> u32 {
    let (has, old) = match existing_cents {
        Some(v) => (1u8, v),
        None => (0u8, 0i64),
    };
    unsafe { raw::order_service_decide_code(id, cents, has, old) }
}

/// Calls Slime `order_service_checked_add`.
#[allow(unsafe_code)]
pub fn checked_add(total: i64, delta: i64) -> Option<i64> {
    let out = unsafe { raw::order_service_checked_add(total, delta) };
    (out.ok != 0).then_some(out.total_cents)
}

/// Calls Slime `order_service_within_deadline`.
#[allow(unsafe_code)]
pub fn within_deadline(now_ms: u64, deadline_ms: u64) -> bool {
    unsafe { raw::order_service_within_deadline(now_ms, deadline_ms) != 0 }
}

/// Calls Slime `order_service_valid_req_id`.
#[allow(unsafe_code)]
pub fn is_valid_req_id(bytes: &[u8]) -> bool {
    unsafe { raw::order_service_valid_req_id(slice(bytes)) != 0 }
}

/// Calls Slime `order_service_check_idempotency` (constant-time SHA-256 comparison).
#[allow(unsafe_code)]
pub fn check_idempotency(existing: Option<&[u8]>, incoming: &[u8]) -> Idempotency {
    let (has, prev) = match existing {
        Some(bytes) => (1u32, bytes),
        None => (0u32, &[][..]),
    };
    match unsafe { raw::order_service_check_idempotency(has, slice(prev), slice(incoming)) } {
        0 => Idempotency::Fresh,
        1 => Idempotency::Replay,
        _ => Idempotency::Conflict,
    }
}

/// Calls Slime `order_service_apply_row`.
#[allow(unsafe_code)]
pub fn apply_row(
    summary: &mut ApplySummary,
    id: u64,
    cents: i64,
    existing_cents: Option<i64>,
) -> u32 {
    let (has, old) = match existing_cents {
        Some(v) => (1u32, v),
        None => (0u32, 0i64),
    };
    unsafe { raw::order_service_apply_row(summary, id, cents, has, old) }
}

/// Calls Slime `order_service_parse_line`.
#[allow(unsafe_code)]
pub fn parse_order_line(
    bytes: &[u8],
    record_num: u64,
    line_byte_offset: u64,
) -> Result<(u64, i64), ParseLineError> {
    let mut out = raw::ParsedLineOut::default();
    let ok =
        unsafe { raw::order_service_parse_line(slice(bytes), record_num, line_byte_offset, &mut out) };
    if ok != 0 {
        Ok((out.id, out.cents))
    } else {
        Err(ParseLineError {
            byte_start: out.err_start,
            byte_end: out.err_end,
            field: out.err_field,
            kind: out.err_kind,
        })
    }
}

/// Replace the pending insert subtotal with the committed balance on success.
#[allow(unsafe_code)]
pub fn finalize_import(
    summary: &mut ApplySummary,
    now_ms: u64,
    deadline_ms: u64,
    ledger_total: i64,
) -> u32 {
    unsafe { raw::order_service_finalize_import(summary, now_ms, deadline_ms, ledger_total) }
}

/// Calls Slime `order_service_tx_commit_status` exercising `@linear Tx` semantics.
#[allow(unsafe_code)]
pub fn tx_commit_status(
    seq: u64,
    pending_cents: i64,
    now_ms: u64,
    deadline_ms: u64,
    ledger_total: i64,
) -> u32 {
    unsafe { raw::order_service_tx_commit_status(seq, pending_cents, now_ms, deadline_ms, ledger_total) }
}
