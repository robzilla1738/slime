//! Cooperative heap-frame scheduler for freestanding `wasm32`.
//!
//! Emits **0 bytes** unless a module uses `ChanRecvWait`, `ChanSendWait`,
//! `ChanSelectWait`, `TaskScopeSetDeadline`, or `TaskScopeStat`. Uses a deterministic monotonic virtual clock
//! (`@__slime_ws_now_ns`) so freestanding `WebAssembly.instantiate(buf, {})`
//! needs zero host imports and expires timeouts without sleeping.
//!
//! Struct layouts on `wasm32` (`sizeof(ptr) == 4`):
//! - `TaskNode` (96 B, align 8):
//!   `0`: i64 deadline_ns, `8`: i64 cancel_ctx, `16`: i64 out_ptr, `24`: i64 src_ptr,
//!   `32`: ptr next, `36`: ptr prev, `40`: ptr wait_next, `44`: ptr wait_prev,
//!   `48`: ptr wait_obj, `52`: ptr scope, `56`: ptr frame, `60`: ptr poll_fn,
//!   `64`: ptr on_cancel, `68`: ptr scope_next,
//!   `72`: i32 state (0=READY,1=PARK_RECV,2=PARK_SEND,3=PARK_LOCK,4=PARK_JOIN,5=DONE,6=RUN,7=PARK_SELECT),
//!   `76`: i32 flags (1=CANCELLED,2=WAIT_RESOLVED,4=CANCEL_RAN,8=IN_PARK_LIST),
//!   `80`: i32 wait_rc, `84`: i32 exit_code, `88`: i32 trap_code, `92`: ptr scope_prev.
//! - `ScopeNode` (48 B, align 8):
//!   `0`: i64 deadline_ns, `8`: ptr tasks_head, `12`: ptr waiter,
//!   `16`: ptr dl_next, `20`: ptr dl_prev, `24`: i32 live_count, `28`: i32 first_err,
//!   `32`: i32 flags (1=CANCELLED,2=DEADLINE_SET,4=TIMED_OUT,8=IN_DL_LIST), `36`: i32 limit,
//!   `40`: i32 completed_count, `44`: i32 cancelled_count.
//! - `Chan` header (80 B, align 8; ring buffer follows at offset 80):
//!   `0`: i64 cap, `8`: i64 head, `16`: i64 tail, `24`: i64 len, `32`: i64 closed,
//!   `40`: i64 elem_sz, `48`: ptr recv_head, `52`: ptr recv_tail, `56`: ptr send_head,
//!   `60`: ptr send_tail, `64`: i64 recv_count, `72`: i64 send_count.
//! - `Lock` header (48 B, align 8; payload follows at `align_up(48, al)`):
//!   `0`: ptr raw_lock, `8`: i64 holder_tid, `16`: i64 poison_code, `24`: i64 poison_meta,
//!   `32`: ptr wait_head, `36`: ptr wait_tail.

use slime_mir::{MirIntrinsic, Module};

use crate::emit::Target;

pub(crate) const FRAME_HDR_BYTES: u32 = 16;
pub(crate) const TASK_NODE_BYTES: u32 = 96;
pub(crate) const SCOPE_NODE_BYTES: u32 = 48;
pub(crate) const CHAN_HDR_BYTES: u32 = 80;
pub(crate) const LOCK_HDR_BYTES: u32 = 48;

pub(crate) const TASK_STATE_READY: i32 = 0;
pub(crate) const TASK_STATE_PARK_RECV: i32 = 1;
pub(crate) const TASK_STATE_PARK_SEND: i32 = 2;
pub(crate) const TASK_STATE_PARK_LOCK: i32 = 3;
pub(crate) const TASK_STATE_PARK_JOIN: i32 = 4;
pub(crate) const TASK_STATE_DONE: i32 = 5;
pub(crate) const TASK_STATE_RUN: i32 = 6;
pub(crate) const TASK_STATE_PARK_SELECT: i32 = 7;

pub(crate) const TASK_FLAG_CANCELLED: i32 = 1;
pub(crate) const TASK_FLAG_WAIT_RESOLVED: i32 = 2;
pub(crate) const TASK_FLAG_CANCEL_RAN: i32 = 4;
pub(crate) const TASK_FLAG_IN_PARK_LIST: i32 = 8;

pub(crate) const TASK_OFF_DEADLINE: u32 = 0;
pub(crate) const TASK_OFF_CANCEL_CTX: u32 = 8;
pub(crate) const TASK_OFF_OUT_PTR: u32 = 16;
pub(crate) const TASK_OFF_SRC_PTR: u32 = 24;
pub(crate) const TASK_OFF_NEXT: u32 = 32;
pub(crate) const TASK_OFF_PREV: u32 = 36;
pub(crate) const TASK_OFF_WAIT_NEXT: u32 = 40;
pub(crate) const TASK_OFF_WAIT_PREV: u32 = 44;
pub(crate) const TASK_OFF_WAIT_OBJ: u32 = 48;
pub(crate) const TASK_OFF_SCOPE: u32 = 52;
pub(crate) const TASK_OFF_FRAME: u32 = 56;
pub(crate) const TASK_OFF_POLL_FN: u32 = 60;
pub(crate) const TASK_OFF_ON_CANCEL: u32 = 64;
pub(crate) const TASK_OFF_SCOPE_NEXT: u32 = 68;
pub(crate) const TASK_OFF_STATE: u32 = 72;
pub(crate) const TASK_OFF_FLAGS: u32 = 76;
pub(crate) const TASK_OFF_WAIT_RC: u32 = 80;
pub(crate) const TASK_OFF_EXIT_CODE: u32 = 84;
pub(crate) const TASK_OFF_TRAP_CODE: u32 = 88;

pub(crate) fn module_uses_wasm_parked_waits(m: &Module) -> bool {
    m.functions.iter().any(|f| {
        matches!(
            f.intrinsic,
            Some(
                MirIntrinsic::ChanRecvWait { .. }
                    | MirIntrinsic::ChanSendWait { .. }
                    | MirIntrinsic::ChanSelectWait
                    | MirIntrinsic::TaskScopeSetDeadline
                    | MirIntrinsic::TaskScopeStat
            )
        )
    })
}

pub(crate) fn lock_hdr_bytes(m: &Module, target: Target) -> u32 {
    if target == Target::Wasm32 && module_uses_wasm_parked_waits(m) {
        LOCK_HDR_BYTES
    } else {
        32
    }
}

pub(crate) fn emit_scheduler_ir(out: &mut String, m: &Module, target: Target) {
    if target != Target::Wasm32 || !module_uses_wasm_parked_waits(m) {
        return;
    }
    let _ = (
        TASK_STATE_READY,
        TASK_STATE_PARK_RECV,
        TASK_STATE_PARK_SEND,
        TASK_STATE_PARK_LOCK,
        TASK_STATE_PARK_JOIN,
        TASK_STATE_DONE,
        TASK_STATE_RUN,
        TASK_STATE_PARK_SELECT,
        TASK_FLAG_CANCELLED,
        TASK_FLAG_WAIT_RESOLVED,
        TASK_FLAG_CANCEL_RAN,
        TASK_FLAG_IN_PARK_LIST,
        TASK_OFF_DEADLINE,
        TASK_OFF_CANCEL_CTX,
        TASK_OFF_OUT_PTR,
        TASK_OFF_SRC_PTR,
        TASK_OFF_NEXT,
        TASK_OFF_PREV,
        TASK_OFF_WAIT_NEXT,
        TASK_OFF_WAIT_PREV,
        TASK_OFF_WAIT_OBJ,
        TASK_OFF_SCOPE,
        TASK_OFF_FRAME,
        TASK_OFF_POLL_FN,
        TASK_OFF_ON_CANCEL,
        TASK_OFF_SCOPE_NEXT,
        TASK_OFF_STATE,
        TASK_OFF_FLAGS,
        TASK_OFF_WAIT_RC,
        TASK_OFF_EXIT_CODE,
        TASK_OFF_TRAP_CODE,
        FRAME_HDR_BYTES,
        TASK_NODE_BYTES,
        SCOPE_NODE_BYTES,
        CHAN_HDR_BYTES,
    );
    out.push_str(SCHEDULER_IR);
}

const SCHEDULER_IR: &str = concat!(
    include_str!("wasm_sched_ir_a.inc"),
    include_str!("wasm_sched_ir_b.inc"),
);
