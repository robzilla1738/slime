//! Safe Rust binding over the Slime-compiled `libz05_policy.a` cartridge
//! (matching `z05_policy.h` emitted by `slime build --lib --target c --release`).
//!
//! Runtime cutover & instant rollback knob: `Z05_POLICY=rust|shadow|slime` (default `slime`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

#[repr(C)]
struct SlimeSliceU8 {
    ptr: *const u8,
    len: usize,
}

#[repr(C)]
struct SlimeMutSliceU64 {
    ptr: *mut u64,
    len: usize,
}

#[repr(C)]
struct SlimeMutSliceI64 {
    ptr: *mut i64,
    len: usize,
}

#[link(name = "z05_policy", kind = "static")]
extern "C" {
    fn z05_policy_version() -> u32;
    fn z05_is_valid_req_id(bytes: SlimeSliceU8) -> u32;
    fn z05_parse_csv_line(
        bytes: SlimeSliceU8,
        out_id: SlimeMutSliceU64,
        out_cents: SlimeMutSliceI64,
    ) -> u32;
    fn z05_decide_row(
        cents: i64,
        present: u32,
        existing_cents: i64,
        total: i64,
        out_next_total: SlimeMutSliceI64,
    ) -> u32;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PolicyMode {
    Rust,
    Shadow,
    Slime,
}

static POLICY_MODE: OnceLock<PolicyMode> = OnceLock::new();
static SHADOW_MISMATCHES: AtomicU64 = AtomicU64::new(0);
static SHADOW_CHECKS: AtomicU64 = AtomicU64::new(0);

fn parse_mode(val: Result<String, std::env::VarError>) -> Result<PolicyMode, String> {
    match val {
        Err(std::env::VarError::NotPresent) => Ok(PolicyMode::Slime),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err("invalid Z05_POLICY: value is not valid UTF-8".to_string())
        }
        Ok(s) => match s.as_str() {
            "" | "slime" => Ok(PolicyMode::Slime),
            "rust" => Ok(PolicyMode::Rust),
            "shadow" => Ok(PolicyMode::Shadow),
            other => Err(format!(
                "invalid Z05_POLICY={other:?}: expected rust, shadow, or slime"
            )),
        },
    }
}

pub fn init() -> Result<(), String> {
    let parsed = parse_mode(std::env::var("Z05_POLICY"))?;
    let _ = POLICY_MODE.set(parsed);
    Ok(())
}

pub fn mode() -> PolicyMode {
    *POLICY_MODE.get().expect("slime_policy::init must run at startup")
}

pub fn mode_name() -> &'static str {
    match mode() {
        PolicyMode::Rust => "rust",
        PolicyMode::Shadow => "shadow",
        PolicyMode::Slime => "slime",
    }
}

pub fn policy_version() -> u32 {
    unsafe { z05_policy_version() }
}

pub fn log_summary() {
    eprintln!(
        "z05_policy_version={} z05_mode={} z05_shadow_checks={} z05_shadow_mismatches={}",
        policy_version(),
        mode_name(),
        SHADOW_CHECKS.load(Ordering::Relaxed),
        SHADOW_MISMATCHES.load(Ordering::Relaxed),
    );
}

fn slime_valid_req_id(s: &str) -> bool {
    let b = s.as_bytes();
    unsafe {
        z05_is_valid_req_id(SlimeSliceU8 {
            ptr: b.as_ptr(),
            len: b.len(),
        }) == 1
    }
}

fn slime_parse_csv_line(s: &str) -> Option<(u64, i64)> {
    let b = s.as_bytes();
    let mut id = 0u64;
    let mut cents = 0i64;
    let rc = unsafe {
        z05_parse_csv_line(
            SlimeSliceU8 {
                ptr: b.as_ptr(),
                len: b.len(),
            },
            SlimeMutSliceU64 {
                ptr: &mut id,
                len: 1,
            },
            SlimeMutSliceI64 {
                ptr: &mut cents,
                len: 1,
            },
        )
    };
    if rc == 1 {
        Some((id, cents))
    } else {
        None
    }
}

fn slime_decide_row(cents: i64, existing: Option<i64>, total: i64) -> (u8, i64) {
    let (present, ex_cents) = match existing {
        Some(v) => (1u32, v),
        None => (0u32, 0i64),
    };
    let mut next_total = total;
    let rc = unsafe {
        z05_decide_row(
            cents,
            present,
            ex_cents,
            total,
            SlimeMutSliceI64 {
                ptr: &mut next_total,
                len: 1,
            },
        )
    };
    (rc as u8, next_total)
}

fn rust_valid_req_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn rust_parse_csv_line(raw_line: &str) -> Option<(u64, i64)> {
    let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let (id_str, cents_str) = line.split_once(',')?;
    if cents_str.contains(',') {
        return None;
    }
    if id_str.is_empty() || !id_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = id_str.parse::<u64>().ok()?;
    let digits = cents_str.strip_prefix('-').unwrap_or(cents_str);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cents = cents_str.parse::<i64>().ok()?;
    Some((id, cents))
}

fn rust_decide_row(cents: i64, existing: Option<i64>, total: i64) -> (u8, i64) {
    if cents < 0 {
        return (3, total);
    }
    match existing {
        None => match total.checked_add(cents) {
            Some(nxt) => (1, nxt),
            None => (5, total),
        },
        Some(ex) if ex == cents => (2, total),
        Some(_) => (4, total),
    }
}

pub fn is_valid_req_id(s: &str) -> bool {
    match mode() {
        PolicyMode::Rust => rust_valid_req_id(s),
        PolicyMode::Shadow => {
            let r = rust_valid_req_id(s);
            let sl = slime_valid_req_id(s);
            SHADOW_CHECKS.fetch_add(1, Ordering::Relaxed);
            if r != sl {
                SHADOW_MISMATCHES.fetch_add(1, Ordering::Relaxed);
            }
            r
        }
        PolicyMode::Slime => slime_valid_req_id(s),
    }
}

pub fn parse_csv_line(raw_line: &str) -> Option<(u64, i64)> {
    match mode() {
        PolicyMode::Rust => rust_parse_csv_line(raw_line),
        PolicyMode::Shadow => {
            let r = rust_parse_csv_line(raw_line);
            let sl = slime_parse_csv_line(raw_line);
            SHADOW_CHECKS.fetch_add(1, Ordering::Relaxed);
            if r != sl {
                SHADOW_MISMATCHES.fetch_add(1, Ordering::Relaxed);
            }
            r
        }
        PolicyMode::Slime => slime_parse_csv_line(raw_line),
    }
}

pub fn decide_row(cents: i64, existing: Option<i64>, total: i64) -> (u8, i64) {
    match mode() {
        PolicyMode::Rust => rust_decide_row(cents, existing, total),
        PolicyMode::Shadow => {
            let r = rust_decide_row(cents, existing, total);
            let sl = slime_decide_row(cents, existing, total);
            SHADOW_CHECKS.fetch_add(1, Ordering::Relaxed);
            if r != sl {
                SHADOW_MISMATCHES.fetch_add(1, Ordering::Relaxed);
            }
            r
        }
        PolicyMode::Slime => slime_decide_row(cents, existing, total),
    }
}
