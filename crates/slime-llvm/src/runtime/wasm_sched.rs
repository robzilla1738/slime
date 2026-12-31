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

const SCHEDULER_IR: &str = r#"
@__slime_ws_now_ns = internal global i64 0, align 8
@__slime_ws_cur_task = internal global ptr null, align 4
@__slime_ws_ready_head = internal global ptr null, align 4
@__slime_ws_ready_tail = internal global ptr null, align 4
@__slime_ws_park_head = internal global ptr null, align 4
@__slime_ws_park_tail = internal global ptr null, align 4
@__slime_ws_dl_head = internal global ptr null, align 4
@__slime_ws_dl_tail = internal global ptr null, align 4

define internal void @__slime_ws_ready_push(ptr %t) nounwind #0 {
entry:
  %np = getelementptr i8, ptr %t, i32 32
  store ptr null, ptr %np, align 4
  %pp = getelementptr i8, ptr %t, i32 36
  store ptr null, ptr %pp, align 4
  %sp = getelementptr i8, ptr %t, i32 72
  store i32 0, ptr %sp, align 4
  %tail = load ptr, ptr @__slime_ws_ready_tail, align 4
  %empty = icmp eq ptr %tail, null
  br i1 %empty, label %set_both, label %append
set_both:
  store ptr %t, ptr @__slime_ws_ready_head, align 4
  store ptr %t, ptr @__slime_ws_ready_tail, align 4
  ret void
append:
  %tn = getelementptr i8, ptr %tail, i32 32
  store ptr %t, ptr %tn, align 4
  store ptr %t, ptr @__slime_ws_ready_tail, align 4
  ret void
}

define internal ptr @__slime_ws_ready_pop() nounwind #0 {
entry:
  %h = load ptr, ptr @__slime_ws_ready_head, align 4
  %empty = icmp eq ptr %h, null
  br i1 %empty, label %none, label %take
none:
  ret ptr null
take:
  %np = getelementptr i8, ptr %h, i32 32
  %nx = load ptr, ptr %np, align 4
  store ptr null, ptr %np, align 4
  store ptr %nx, ptr @__slime_ws_ready_head, align 4
  %last = icmp eq ptr %nx, null
  br i1 %last, label %clr_tail, label %done
clr_tail:
  store ptr null, ptr @__slime_ws_ready_tail, align 4
  br label %done
done:
  ret ptr %h
}

define internal void @__slime_ws_park_add(ptr %t) nounwind #0 {
entry:
  %fp = getelementptr i8, ptr %t, i32 76
  %fl = load i32, ptr %fp, align 4
  %nfl = or i32 %fl, 8
  store i32 %nfl, ptr %fp, align 4
  %tail = load ptr, ptr @__slime_ws_park_tail, align 4
  %np = getelementptr i8, ptr %t, i32 32
  %pp = getelementptr i8, ptr %t, i32 36
  store ptr null, ptr %np, align 4
  store ptr %tail, ptr %pp, align 4
  %empty = icmp eq ptr %tail, null
  br i1 %empty, label %first, label %append
first:
  store ptr %t, ptr @__slime_ws_park_head, align 4
  store ptr %t, ptr @__slime_ws_park_tail, align 4
  ret void
append:
  %tn = getelementptr i8, ptr %tail, i32 32
  store ptr %t, ptr %tn, align 4
  store ptr %t, ptr @__slime_ws_park_tail, align 4
  ret void
}

define internal void @__slime_ws_park_unlink(ptr %t) nounwind #0 {
entry:
  %fp = getelementptr i8, ptr %t, i32 76
  %fl = load i32, ptr %fp, align 4
  %in_b = and i32 %fl, 8
  %not_in = icmp eq i32 %in_b, 0
  br i1 %not_in, label %done, label %unlink
unlink:
  %nfl = and i32 %fl, -9
  store i32 %nfl, ptr %fp, align 4
  %np = getelementptr i8, ptr %t, i32 32
  %pp = getelementptr i8, ptr %t, i32 36
  %nx = load ptr, ptr %np, align 4
  %pv = load ptr, ptr %pp, align 4
  %no_pv = icmp eq ptr %pv, null
  br i1 %no_pv, label %upd_head, label %upd_prev
upd_head:
  store ptr %nx, ptr @__slime_ws_park_head, align 4
  br label %chk_nx
upd_prev:
  %pvn = getelementptr i8, ptr %pv, i32 32
  store ptr %nx, ptr %pvn, align 4
  br label %chk_nx
chk_nx:
  %no_nx = icmp eq ptr %nx, null
  br i1 %no_nx, label %upd_tail, label %upd_next
upd_tail:
  store ptr %pv, ptr @__slime_ws_park_tail, align 4
  br label %clr
upd_next:
  %nxp = getelementptr i8, ptr %nx, i32 36
  store ptr %pv, ptr %nxp, align 4
  br label %clr
clr:
  store ptr null, ptr %np, align 4
  store ptr null, ptr %pp, align 4
  br label %done
done:
  ret void
}

define internal void @__slime_ws_dl_add(ptr %s) nounwind #0 {
entry:
  %fp = getelementptr i8, ptr %s, i32 32
  %fl = load i32, ptr %fp, align 4
  %in_b = and i32 %fl, 8
  %already = icmp ne i32 %in_b, 0
  br i1 %already, label %done, label %add
add:
  %nfl = or i32 %fl, 8
  store i32 %nfl, ptr %fp, align 4
  %tail = load ptr, ptr @__slime_ws_dl_tail, align 4
  %np = getelementptr i8, ptr %s, i32 16
  %pp = getelementptr i8, ptr %s, i32 20
  store ptr null, ptr %np, align 4
  store ptr %tail, ptr %pp, align 4
  %empty = icmp eq ptr %tail, null
  br i1 %empty, label %first, label %append
first:
  store ptr %s, ptr @__slime_ws_dl_head, align 4
  store ptr %s, ptr @__slime_ws_dl_tail, align 4
  ret void
append:
  %tn = getelementptr i8, ptr %tail, i32 16
  store ptr %s, ptr %tn, align 4
  store ptr %s, ptr @__slime_ws_dl_tail, align 4
  ret void
done:
  ret void
}

define internal void @__slime_ws_dl_unlink(ptr %s) nounwind #0 {
entry:
  %fp = getelementptr i8, ptr %s, i32 32
  %fl = load i32, ptr %fp, align 4
  %in_b = and i32 %fl, 8
  %not_in = icmp eq i32 %in_b, 0
  br i1 %not_in, label %done, label %unlink
unlink:
  %nfl = and i32 %fl, -9
  store i32 %nfl, ptr %fp, align 4
  %np = getelementptr i8, ptr %s, i32 16
  %pp = getelementptr i8, ptr %s, i32 20
  %nx = load ptr, ptr %np, align 4
  %pv = load ptr, ptr %pp, align 4
  %no_pv = icmp eq ptr %pv, null
  br i1 %no_pv, label %upd_head, label %upd_prev
upd_head:
  store ptr %nx, ptr @__slime_ws_dl_head, align 4
  br label %chk_nx
upd_prev:
  %pvn = getelementptr i8, ptr %pv, i32 16
  store ptr %nx, ptr %pvn, align 4
  br label %chk_nx
chk_nx:
  %no_nx = icmp eq ptr %nx, null
  br i1 %no_nx, label %upd_tail, label %upd_next
upd_tail:
  store ptr %pv, ptr @__slime_ws_dl_tail, align 4
  br label %clr
upd_next:
  %nxp = getelementptr i8, ptr %nx, i32 20
  store ptr %pv, ptr %nxp, align 4
  br label %clr
clr:
  store ptr null, ptr %np, align 4
  store ptr null, ptr %pp, align 4
  br label %done
done:
  ret void
}

define internal void @__slime_ws_wq_push(ptr %head_p, ptr %tail_p, ptr %t) nounwind #0 {
entry:
  %tail = load ptr, ptr %tail_p, align 4
  %np = getelementptr i8, ptr %t, i32 40
  %pp = getelementptr i8, ptr %t, i32 44
  store ptr null, ptr %np, align 4
  store ptr %tail, ptr %pp, align 4
  %empty = icmp eq ptr %tail, null
  br i1 %empty, label %first, label %append
first:
  store ptr %t, ptr %head_p, align 4
  store ptr %t, ptr %tail_p, align 4
  ret void
append:
  %tn = getelementptr i8, ptr %tail, i32 40
  store ptr %t, ptr %tn, align 4
  store ptr %t, ptr %tail_p, align 4
  ret void
}

define internal ptr @__slime_ws_wq_pop(ptr %head_p, ptr %tail_p) nounwind #0 {
entry:
  %h = load ptr, ptr %head_p, align 4
  %empty = icmp eq ptr %h, null
  br i1 %empty, label %none, label %take
none:
  ret ptr null
take:
  %np = getelementptr i8, ptr %h, i32 40
  %pp = getelementptr i8, ptr %h, i32 44
  %nx = load ptr, ptr %np, align 4
  store ptr null, ptr %np, align 4
  store ptr null, ptr %pp, align 4
  store ptr %nx, ptr %head_p, align 4
  %last = icmp eq ptr %nx, null
  br i1 %last, label %clr_tail, label %clr_nx
clr_tail:
  store ptr null, ptr %tail_p, align 4
  ret ptr %h
clr_nx:
  %nxp = getelementptr i8, ptr %nx, i32 44
  store ptr null, ptr %nxp, align 4
  ret ptr %h
}

define internal void @__slime_ws_wq_unlink(ptr %head_p, ptr %tail_p, ptr %t) nounwind #0 {
entry:
  %np = getelementptr i8, ptr %t, i32 40
  %pp = getelementptr i8, ptr %t, i32 44
  %nx = load ptr, ptr %np, align 4
  %pv = load ptr, ptr %pp, align 4
  %no_pv = icmp eq ptr %pv, null
  br i1 %no_pv, label %upd_head, label %upd_prev
upd_head:
  store ptr %nx, ptr %head_p, align 4
  br label %chk_nx
upd_prev:
  %pvn = getelementptr i8, ptr %pv, i32 40
  store ptr %nx, ptr %pvn, align 4
  br label %chk_nx
chk_nx:
  %no_nx = icmp eq ptr %nx, null
  br i1 %no_nx, label %upd_tail, label %upd_next
upd_tail:
  store ptr %pv, ptr %tail_p, align 4
  br label %clr
upd_next:
  %nxp = getelementptr i8, ptr %nx, i32 44
  store ptr %pv, ptr %nxp, align 4
  br label %clr
clr:
  store ptr null, ptr %np, align 4
  store ptr null, ptr %pp, align 4
  ret void
}

define internal ptr @__slime_ws_task_new(ptr %frame, ptr %poll_fn, ptr %scope, ptr %on_cancel, i64 %cancel_ctx) nounwind #0 {
entry:
  %t = call ptr @__slime_alloc(i64 96)
  call void @llvm.memset.p0.p0.i64(ptr %t, i8 0, i64 96, i1 false)
  store i64 -1, ptr %t, align 8
  %ccp = getelementptr i8, ptr %t, i32 8
  store i64 %cancel_ctx, ptr %ccp, align 8
  %scp = getelementptr i8, ptr %t, i32 52
  store ptr %scope, ptr %scp, align 4
  %fp = getelementptr i8, ptr %t, i32 56
  store ptr %frame, ptr %fp, align 4
  %pfp = getelementptr i8, ptr %t, i32 60
  store ptr %poll_fn, ptr %pfp, align 4
  %ocp = getelementptr i8, ptr %t, i32 64
  store ptr %on_cancel, ptr %ocp, align 4
  %has_sc = icmp ne ptr %scope, null
  br i1 %has_sc, label %attach, label %done
attach:
  %hp = getelementptr i8, ptr %scope, i32 8
  %old_h = load ptr, ptr %hp, align 4
  %snp = getelementptr i8, ptr %t, i32 68
  %spp = getelementptr i8, ptr %t, i32 92
  store ptr %old_h, ptr %snp, align 4
  store ptr null, ptr %spp, align 4
  %has_old = icmp ne ptr %old_h, null
  br i1 %has_old, label %link_old, label %set_head
link_old:
  %old_pp = getelementptr i8, ptr %old_h, i32 92
  store ptr %t, ptr %old_pp, align 4
  br label %set_head
set_head:
  store ptr %t, ptr %hp, align 4
  %lcp = getelementptr i8, ptr %scope, i32 24
  %lc = load i32, ptr %lcp, align 4
  %lc1 = add i32 %lc, 1
  store i32 %lc1, ptr %lcp, align 4
  br label %done
done:
  ret ptr %t
}

define internal void @__slime_ws_scope_unlink_task(ptr %s, ptr %t) nounwind #0 {
entry:
  %snp = getelementptr i8, ptr %t, i32 68
  %spp = getelementptr i8, ptr %t, i32 92
  %nx = load ptr, ptr %snp, align 4
  %pv = load ptr, ptr %spp, align 4
  %no_pv = icmp eq ptr %pv, null
  br i1 %no_pv, label %upd_h, label %upd_p
upd_h:
  %hp = getelementptr i8, ptr %s, i32 8
  store ptr %nx, ptr %hp, align 4
  br label %chk_n
upd_p:
  %pvn = getelementptr i8, ptr %pv, i32 68
  store ptr %nx, ptr %pvn, align 4
  br label %chk_n
chk_n:
  %no_nx = icmp eq ptr %nx, null
  br i1 %no_nx, label %done, label %upd_n
upd_n:
  %nxp = getelementptr i8, ptr %nx, i32 92
  store ptr %pv, ptr %nxp, align 4
  br label %done
done:
  store ptr null, ptr %snp, align 4
  store ptr null, ptr %spp, align 4
  ret void
}

define internal void @__slime_ws_wake_task(ptr %t, i32 %rc) nounwind #0 {
entry:
  call void @__slime_ws_park_unlink(ptr %t)
  %wop = getelementptr i8, ptr %t, i32 48
  store ptr null, ptr %wop, align 4
  %rcp = getelementptr i8, ptr %t, i32 80
  store i32 %rc, ptr %rcp, align 4
  %fp = getelementptr i8, ptr %t, i32 76
  %fl = load i32, ptr %fp, align 4
  %nfl = or i32 %fl, 2
  store i32 %nfl, ptr %fp, align 4
  call void @__slime_ws_ready_push(ptr %t)
  ret void
}

define internal void @__slime_ws_copy_rej(ptr %t, i64 %esz) nounwind #0 {
entry:
  %op_p = getelementptr i8, ptr %t, i32 16
  %sp_p = getelementptr i8, ptr %t, i32 24
  %oi = load i64, ptr %op_p, align 8
  %si = load i64, ptr %sp_p, align 8
  %o_nz = icmp ne i64 %oi, 0
  %s_nz = icmp ne i64 %si, 0
  %e_nz = icmp ne i64 %esz, 0
  %ok1 = and i1 %o_nz, %s_nz
  %ok2 = and i1 %ok1, %e_nz
  br i1 %ok2, label %do_copy, label %done
do_copy:
  %op = inttoptr i64 %oi to ptr
  %sp = inttoptr i64 %si to ptr
  call void @llvm.memcpy.p0.p0.i64(ptr %op, ptr %sp, i64 %esz, i1 false)
  br label %done
done:
  ret void
}

define internal void @__slime_ws_unlink_waiter(ptr %t) nounwind #0 {
entry:
  %sp = getelementptr i8, ptr %t, i32 72
  %st = load i32, ptr %sp, align 4
  %wop = getelementptr i8, ptr %t, i32 48
  %obj = load ptr, ptr %wop, align 4
  %is_null = icmp eq ptr %obj, null
  br i1 %is_null, label %done, label %dispatch
dispatch:
  %is_recv = icmp eq i32 %st, 1
  br i1 %is_recv, label %u_recv, label %chk_send
u_recv:
  %rh = getelementptr i8, ptr %obj, i32 48
  %rt = getelementptr i8, ptr %obj, i32 52
  call void @__slime_ws_wq_unlink(ptr %rh, ptr %rt, ptr %t)
  %rcp = getelementptr i8, ptr %obj, i32 64
  %rc = load i64, ptr %rcp, align 8
  %rc1 = sub i64 %rc, 1
  store i64 %rc1, ptr %rcp, align 8
  br label %done
chk_send:
  %is_send = icmp eq i32 %st, 2
  br i1 %is_send, label %u_send, label %chk_lock
u_send:
  %sh = getelementptr i8, ptr %obj, i32 56
  %stail = getelementptr i8, ptr %obj, i32 60
  call void @__slime_ws_wq_unlink(ptr %sh, ptr %stail, ptr %t)
  %scp = getelementptr i8, ptr %obj, i32 72
  %sc = load i64, ptr %scp, align 8
  %sc1 = sub i64 %sc, 1
  store i64 %sc1, ptr %scp, align 8
  %eszp = getelementptr i8, ptr %obj, i32 40
  %esz = load i64, ptr %eszp, align 8
  call void @__slime_ws_copy_rej(ptr %t, i64 %esz)
  br label %done
chk_lock:
  %is_lock = icmp eq i32 %st, 3
  br i1 %is_lock, label %u_lock, label %done
u_lock:
  %lh = getelementptr i8, ptr %obj, i32 32
  %lt = getelementptr i8, ptr %obj, i32 36
  call void @__slime_ws_wq_unlink(ptr %lh, ptr %lt, ptr %t)
  br label %done
done:
  ret void
}

define internal ptr @__slime_ws_scope_new() nounwind #0 {
entry:
  %s = call ptr @__slime_alloc(i64 48)
  call void @llvm.memset.p0.p0.i64(ptr %s, i8 0, i64 48, i1 false)
  store i64 -1, ptr %s, align 8
  ret ptr %s
}

define internal void @__slime_ws_scope_cancel(ptr %s) nounwind #0 {
entry:
  %is_null = icmp eq ptr %s, null
  br i1 %is_null, label %trap_stale, label %chk
trap_stale:
  call void @__slime_trap(i32 4)
  unreachable
chk:
  %fp = getelementptr i8, ptr %s, i32 32
  %fl = load i32, ptr %fp, align 4
  %already = and i32 %fl, 1
  %is_c = icmp ne i32 %already, 0
  br i1 %is_c, label %done, label %mark
mark:
  %nfl = or i32 %fl, 1
  store i32 %nfl, ptr %fp, align 4
  call void @__slime_ws_dl_unlink(ptr %s)
  %hp = getelementptr i8, ptr %s, i32 8
  %first = load ptr, ptr %hp, align 4
  br label %loop
loop:
  %cur = phi ptr [ %first, %mark ], [ %nx, %next ]
  %stop = icmp eq ptr %cur, null
  br i1 %stop, label %done, label %body
body:
  %snp = getelementptr i8, ptr %cur, i32 68
  %nx = load ptr, ptr %snp, align 4
  %tfp = getelementptr i8, ptr %cur, i32 76
  %tfl = load i32, ptr %tfp, align 4
  %tnfl = or i32 %tfl, 1
  store i32 %tnfl, ptr %tfp, align 4
  %tsp = getelementptr i8, ptr %cur, i32 72
  %tst = load i32, ptr %tsp, align 4
  %is_rs = icmp eq i32 %tst, 1
  %is_ss = icmp eq i32 %tst, 2
  %is_lk = icmp eq i32 %tst, 3
  %is_sel = icmp eq i32 %tst, 7
  %is_ch = or i1 %is_rs, %is_ss
  %is_wl = or i1 %is_ch, %is_lk
  %is_wait = or i1 %is_wl, %is_sel
  br i1 %is_wait, label %wake, label %chk_join
wake:
  call void @__slime_ws_unlink_waiter(ptr %cur)
  call void @__slime_ws_wake_task(ptr %cur, i32 -3)
  br label %next
chk_join:
  %is_jn = icmp eq i32 %tst, 4
  br i1 %is_jn, label %sub_cancel, label %next
sub_cancel:
  %wop = getelementptr i8, ptr %cur, i32 48
  %sub = load ptr, ptr %wop, align 4
  %sub_nz = icmp ne ptr %sub, null
  br i1 %sub_nz, label %do_sub, label %next
do_sub:
  call void @__slime_ws_scope_cancel(ptr %sub)
  br label %next
next:
  br label %loop
done:
  ret void
}

define internal void @__slime_ws_scope_set_deadline(ptr %s, i64 %dl) nounwind #0 {
entry:
  %is_null = icmp eq ptr %s, null
  br i1 %is_null, label %trap_stale, label %chk_dup
trap_stale:
  call void @__slime_trap(i32 4)
  unreachable
chk_dup:
  %fp = getelementptr i8, ptr %s, i32 32
  %fl = load i32, ptr %fp, align 4
  %dup_b = and i32 %fl, 2
  %is_dup = icmp ne i32 %dup_b, 0
  br i1 %is_dup, label %trap_dup, label %arm
trap_dup:
  call void @__slime_trap(i32 5)
  unreachable
arm:
  %nfl = or i32 %fl, 2
  store i32 %nfl, ptr %fp, align 4
  store i64 %dl, ptr %s, align 8
  %c_b = and i32 %fl, 1
  %is_cancelled = icmp ne i32 %c_b, 0
  br i1 %is_cancelled, label %done, label %chk_exp
chk_exp:
  %now = load i64, ptr @__slime_ws_now_ns, align 8
  %expired = icmp ule i64 %dl, %now
  br i1 %expired, label %fire, label %enqueue
fire:
  %tfl = or i32 %nfl, 4
  store i32 %tfl, ptr %fp, align 4
  call void @__slime_ws_scope_cancel(ptr %s)
  ret void
enqueue:
  call void @__slime_ws_dl_add(ptr %s)
  ret void
done:
  ret void
}

define internal i1 @__slime_ws_scope_can_spawn(ptr %s) nounwind #0 {
entry:
  %fp = getelementptr i8, ptr %s, i32 32
  %fl = load i32, ptr %fp, align 4
  %bad_fl = and i32 %fl, 5
  %has_bad_fl = icmp ne i32 %bad_fl, 0
  %ep = getelementptr i8, ptr %s, i32 28
  %err = load i32, ptr %ep, align 4
  %has_err = icmp ne i32 %err, 0
  %reject = or i1 %has_bad_fl, %has_err
  %ok = xor i1 %reject, true
  ret i1 %ok
}

define internal void @__slime_ws_scope_teardown(ptr %s, i32 %final_rc) nounwind #0 {
entry:
  call void @__slime_ws_dl_unlink(ptr %s)
  %is_bad = icmp ne i32 %final_rc, 0
  br i1 %is_bad, label %run_cancels, label %free_nodes
run_cancels:
  %hp0 = getelementptr i8, ptr %s, i32 8
  %c0 = load ptr, ptr %hp0, align 4
  br label %cloop
cloop:
  %cur = phi ptr [ %c0, %run_cancels ], [ %nx, %cnext ]
  %stop = icmp eq ptr %cur, null
  br i1 %stop, label %free_nodes, label %cbody
cbody:
  %snp = getelementptr i8, ptr %cur, i32 68
  %nx = load ptr, ptr %snp, align 4
  %ocp = getelementptr i8, ptr %cur, i32 64
  %oc = load ptr, ptr %ocp, align 4
  %fp = getelementptr i8, ptr %cur, i32 76
  %fl = load i32, ptr %fp, align 4
  %ran = and i32 %fl, 4
  %has_oc = icmp ne ptr %oc, null
  %not_ran = icmp eq i32 %ran, 0
  %do_it = and i1 %has_oc, %not_ran
  br i1 %do_it, label %invoke_oc, label %cnext
invoke_oc:
  %nfl = or i32 %fl, 4
  store i32 %nfl, ptr %fp, align 4
  %ccp = getelementptr i8, ptr %cur, i32 8
  %cctx = load i64, ptr %ccp, align 8
  call void %oc(i64 %cctx)
  br label %cnext
cnext:
  br label %cloop
free_nodes:
  %hp1 = getelementptr i8, ptr %s, i32 8
  %n0 = load ptr, ptr %hp1, align 4
  store ptr null, ptr %hp1, align 4
  br label %floop
floop:
  %fc = phi ptr [ %n0, %free_nodes ], [ %fnx, %fbody ]
  %fstop = icmp eq ptr %fc, null
  br i1 %fstop, label %free_scope, label %fbody
fbody:
  %fsnp = getelementptr i8, ptr %fc, i32 68
  %fnx = load ptr, ptr %fsnp, align 4
  call void @__slime_free(ptr %fc)
  br label %floop
free_scope:
  call void @__slime_free(ptr %s)
  ret void
}

define internal i32 @__slime_ws_scope_final_rc(ptr %s) nounwind #0 {
entry:
  %ep = getelementptr i8, ptr %s, i32 28
  %err = load i32, ptr %ep, align 4
  %has_err = icmp ne i32 %err, 0
  %fp = getelementptr i8, ptr %s, i32 32
  %fl = load i32, ptr %fp, align 4
  %to_b = and i32 %fl, 4
  %is_to = icmp ne i32 %to_b, 0
  %to_rc = select i1 %is_to, i32 3, i32 0
  %res = select i1 %has_err, i32 %err, i32 %to_rc
  ret i32 %res
}

define internal void @__slime_ws_scope_finish_task(ptr %t) nounwind #0 {
entry:
  %scp = getelementptr i8, ptr %t, i32 52
  %s = load ptr, ptr %scp, align 4
  %is_null = icmp eq ptr %s, null
  br i1 %is_null, label %done, label %run
run:
  %tcp = getelementptr i8, ptr %t, i32 88
  %tc = load i32, ptr %tcp, align 4
  %ecp = getelementptr i8, ptr %t, i32 84
  %ec = load i32, ptr %ecp, align 4
  %has_tc = icmp ne i32 %tc, 0
  %err = select i1 %has_tc, i32 %tc, i32 %ec
  %is_err = icmp ne i32 %err, 0
  %tfp = getelementptr i8, ptr %t, i32 76
  %tfl = load i32, ptr %tfp, align 4
  %tc_b = and i32 %tfl, 1
  %was_c = icmp ne i32 %tc_b, 0
  br i1 %is_err, label %rec_err, label %maybe_free_early
rec_err:
  %ep = getelementptr i8, ptr %s, i32 28
  %prev_e = load i32, ptr %ep, align 4
  %no_prev = icmp eq i32 %prev_e, 0
  br i1 %no_prev, label %store_e, label %do_cancel
store_e:
  store i32 %err, ptr %ep, align 4
  br label %do_cancel
do_cancel:
  call void @__slime_ws_scope_cancel(ptr %s)
  br label %dec
maybe_free_early:
  %ocp = getelementptr i8, ptr %t, i32 64
  %oc = load ptr, ptr %ocp, align 4
  %no_oc = icmp eq ptr %oc, null
  br i1 %no_oc, label %free_early, label %dec
free_early:
  call void @__slime_ws_scope_unlink_task(ptr %s, ptr %t)
  call void @__slime_free(ptr %t)
  br label %dec
dec:
  br i1 %was_c, label %inc_canc, label %chk_ok
inc_canc:
  %cnp = getelementptr i8, ptr %s, i32 44
  %cn = load i32, ptr %cnp, align 4
  %cn1 = add i32 %cn, 1
  store i32 %cn1, ptr %cnp, align 4
  br label %dec_live
chk_ok:
  br i1 %is_err, label %dec_live, label %inc_ok
inc_ok:
  %okp = getelementptr i8, ptr %s, i32 40
  %okn = load i32, ptr %okp, align 4
  %okn1 = add i32 %okn, 1
  store i32 %okn1, ptr %okp, align 4
  br label %dec_live
dec_live:
  %lcp = getelementptr i8, ptr %s, i32 24
  %lc = load i32, ptr %lcp, align 4
  %lc1 = sub i32 %lc, 1
  store i32 %lc1, ptr %lcp, align 4
  %zero = icmp eq i32 %lc1, 0
  br i1 %zero, label %chk_waiter, label %done
chk_waiter:
  %wp = getelementptr i8, ptr %s, i32 12
  %w = load ptr, ptr %wp, align 4
  %has_w = icmp ne ptr %w, null
  br i1 %has_w, label %wake_parent, label %done
wake_parent:
  store ptr null, ptr %wp, align 4
  %final = call i32 @__slime_ws_scope_final_rc(ptr %s)
  call void @__slime_ws_scope_teardown(ptr %s, i32 %final)
  call void @__slime_ws_wake_task(ptr %w, i32 %final)
  br label %done
done:
  ret void
}

define internal i32 @__slime_ws_scope_join(ptr %s, ptr %task) nounwind #0 {
entry:
  %lcp = getelementptr i8, ptr %s, i32 24
  %lc = load i32, ptr %lcp, align 4
  %zero = icmp eq i32 %lc, 0
  br i1 %zero, label %ready, label %park
ready:
  %final = call i32 @__slime_ws_scope_final_rc(ptr %s)
  call void @__slime_ws_scope_teardown(ptr %s, i32 %final)
  %rcp = getelementptr i8, ptr %task, i32 80
  store i32 %final, ptr %rcp, align 4
  %fp = getelementptr i8, ptr %task, i32 76
  %fl = load i32, ptr %fp, align 4
  %nfl = or i32 %fl, 2
  store i32 %nfl, ptr %fp, align 4
  ret i32 0
park:
  %wp = getelementptr i8, ptr %s, i32 12
  store ptr %task, ptr %wp, align 4
  %wop = getelementptr i8, ptr %task, i32 48
  store ptr %s, ptr %wop, align 4
  %tsp = getelementptr i8, ptr %task, i32 72
  store i32 4, ptr %tsp, align 4
  %pfp = getelementptr i8, ptr %task, i32 76
  %pfl = load i32, ptr %pfp, align 4
  %pnfl = and i32 %pfl, -3
  store i32 %pnfl, ptr %pfp, align 4
  ret i32 1
}

define internal i32 @__slime_ws_chan_send_fast(ptr %ch, ptr %src_ptr, i64 %esz) nounwind #0 {
entry:
  %clp = getelementptr i8, ptr %ch, i32 32
  %cl = load i64, ptr %clp, align 8
  %is_cl = icmp ne i64 %cl, 0
  br i1 %is_cl, label %ret_closed, label %chk_recv
ret_closed:
  ret i32 -1
chk_recv:
  %rh = getelementptr i8, ptr %ch, i32 48
  %rt = getelementptr i8, ptr %ch, i32 52
  %r = call ptr @__slime_ws_wq_pop(ptr %rh, ptr %rt)
  %has_r = icmp ne ptr %r, null
  br i1 %has_r, label %handoff, label %chk_buf
handoff:
  %rcp = getelementptr i8, ptr %ch, i32 64
  %rcnt = load i64, ptr %rcp, align 8
  %rcnt1 = sub i64 %rcnt, 1
  store i64 %rcnt1, ptr %rcp, align 8
  %rop_p = getelementptr i8, ptr %r, i32 16
  %roi = load i64, ptr %rop_p, align 8
  %o_nz = icmp ne i64 %roi, 0
  %e_nz = icmp ne i64 %esz, 0
  %do_c = and i1 %o_nz, %e_nz
  br i1 %do_c, label %hcopy, label %hwake
hcopy:
  %rop = inttoptr i64 %roi to ptr
  call void @llvm.memcpy.p0.p0.i64(ptr %rop, ptr %src_ptr, i64 %esz, i1 false)
  br label %hwake
hwake:
  call void @__slime_ws_wake_task(ptr %r, i32 1)
  ret i32 1
chk_buf:
  %cap = load i64, ptr %ch, align 8
  %lenp = getelementptr i8, ptr %ch, i32 24
  %len = load i64, ptr %lenp, align 8
  %has_room = icmp ult i64 %len, %cap
  br i1 %has_room, label %push_buf, label %full
push_buf:
  %tailp = getelementptr i8, ptr %ch, i32 16
  %tail = load i64, ptr %tailp, align 8
  %step = mul i64 %tail, %esz
  %boff = add i64 80, %step
  %slot = getelementptr i8, ptr %ch, i64 %boff
  %be_nz = icmp ne i64 %esz, 0
  br i1 %be_nz, label %bcopy, label %badv
bcopy:
  call void @llvm.memcpy.p0.p0.i64(ptr %slot, ptr %src_ptr, i64 %esz, i1 false)
  br label %badv
badv:
  %t1 = add i64 %tail, 1
  %t2 = urem i64 %t1, %cap
  store i64 %t2, ptr %tailp, align 8
  %l1 = add i64 %len, 1
  store i64 %l1, ptr %lenp, align 8
  call void @__slime_ws_wake_select_waiters(ptr %ch)
  ret i32 1
full:
  ret i32 0
}

define internal i32 @__slime_ws_chan_recv_fast(ptr %ch, ptr %out_ptr, i64 %esz) nounwind #0 {
entry:
  %cap = load i64, ptr %ch, align 8
  %lenp = getelementptr i8, ptr %ch, i32 24
  %len = load i64, ptr %lenp, align 8
  %has_item = icmp ne i64 %len, 0
  br i1 %has_item, label %pop_buf, label %chk_send_direct
pop_buf:
  %headp = getelementptr i8, ptr %ch, i32 8
  %head = load i64, ptr %headp, align 8
  %step = mul i64 %head, %esz
  %boff = add i64 80, %step
  %slot = getelementptr i8, ptr %ch, i64 %boff
  %o_nz = icmp ne ptr %out_ptr, null
  %e_nz = icmp ne i64 %esz, 0
  %do_c = and i1 %o_nz, %e_nz
  br i1 %do_c, label %rcopy, label %radv
rcopy:
  call void @llvm.memcpy.p0.p0.i64(ptr %out_ptr, ptr %slot, i64 %esz, i1 false)
  br label %radv
radv:
  %h1 = add i64 %head, 1
  %h2 = urem i64 %h1, %cap
  store i64 %h2, ptr %headp, align 8
  %l1 = sub i64 %len, 1
  store i64 %l1, ptr %lenp, align 8
  %sh = getelementptr i8, ptr %ch, i32 56
  %stail = getelementptr i8, ptr %ch, i32 60
  %s = call ptr @__slime_ws_wq_pop(ptr %sh, ptr %stail)
  %has_s = icmp ne ptr %s, null
  br i1 %has_s, label %refill, label %ok
refill:
  %scp = getelementptr i8, ptr %ch, i32 72
  %scnt = load i64, ptr %scp, align 8
  %scnt1 = sub i64 %scnt, 1
  store i64 %scnt1, ptr %scp, align 8
  %btailp = getelementptr i8, ptr %ch, i32 16
  %btail = load i64, ptr %btailp, align 8
  %bstep = mul i64 %btail, %esz
  %bboff = add i64 80, %bstep
  %bslot = getelementptr i8, ptr %ch, i64 %bboff
  %ssp_p = getelementptr i8, ptr %s, i32 24
  %ssi = load i64, ptr %ssp_p, align 8
  %s_nz = icmp ne i64 %ssi, 0
  %do_rf = and i1 %s_nz, %e_nz
  br i1 %do_rf, label %rfcopy, label %rfadv
rfcopy:
  %ssp = inttoptr i64 %ssi to ptr
  call void @llvm.memcpy.p0.p0.i64(ptr %bslot, ptr %ssp, i64 %esz, i1 false)
  br label %rfadv
rfadv:
  %bt1 = add i64 %btail, 1
  %bt2 = urem i64 %bt1, %cap
  store i64 %bt2, ptr %btailp, align 8
  store i64 %len, ptr %lenp, align 8
  call void @__slime_ws_wake_task(ptr %s, i32 1)
  br label %ok
chk_send_direct:
  %sh2 = getelementptr i8, ptr %ch, i32 56
  %stail2 = getelementptr i8, ptr %ch, i32 60
  %s2 = call ptr @__slime_ws_wq_pop(ptr %sh2, ptr %stail2)
  %has_s2 = icmp ne ptr %s2, null
  br i1 %has_s2, label %direct, label %chk_closed
direct:
  %scp2 = getelementptr i8, ptr %ch, i32 72
  %scnt2 = load i64, ptr %scp2, align 8
  %scnt2_1 = sub i64 %scnt2, 1
  store i64 %scnt2_1, ptr %scp2, align 8
  %ssp2_p = getelementptr i8, ptr %s2, i32 24
  %ssi2 = load i64, ptr %ssp2_p, align 8
  %do_o2 = icmp ne ptr %out_ptr, null
  %do_s2 = icmp ne i64 %ssi2, 0
  %do_e2 = icmp ne i64 %esz, 0
  %d1 = and i1 %do_o2, %do_s2
  %d2 = and i1 %d1, %do_e2
  br i1 %d2, label %dcopy, label %dwake
dcopy:
  %ssp2 = inttoptr i64 %ssi2 to ptr
  call void @llvm.memcpy.p0.p0.i64(ptr %out_ptr, ptr %ssp2, i64 %esz, i1 false)
  br label %dwake
dwake:
  call void @__slime_ws_wake_task(ptr %s2, i32 1)
  br label %ok
chk_closed:
  %clp = getelementptr i8, ptr %ch, i32 32
  %cl = load i64, ptr %clp, align 8
  %is_cl = icmp ne i64 %cl, 0
  %rv = select i1 %is_cl, i32 -1, i32 0
  ret i32 %rv
ok:
  ret i32 1
}

define internal i32 @__slime_ws_chan_recv_wait(ptr %ch, i64 %dl, ptr %out_ptr, ptr %task) nounwind #0 {
entry:
  %is_null = icmp eq ptr %ch, null
  br i1 %is_null, label %trap_stale, label %chk_cancel
trap_stale:
  call void @__slime_trap(i32 4)
  unreachable
chk_cancel:
  %fp = getelementptr i8, ptr %task, i32 76
  %fl = load i32, ptr %fp, align 4
  %cb = and i32 %fl, 1
  %is_c = icmp ne i32 %cb, 0
  br i1 %is_c, label %ret_cancel, label %try_fast
ret_cancel:
  %rcp_c = getelementptr i8, ptr %task, i32 80
  store i32 -3, ptr %rcp_c, align 4
  %nfl_c = or i32 %fl, 2
  store i32 %nfl_c, ptr %fp, align 4
  ret i32 0
try_fast:
  %eszp = getelementptr i8, ptr %ch, i32 40
  %esz = load i64, ptr %eszp, align 8
  %rc = call i32 @__slime_ws_chan_recv_fast(ptr %ch, ptr %out_ptr, i64 %esz)
  %done_fast = icmp ne i32 %rc, 0
  br i1 %done_fast, label %ret_fast, label %chk_dl
ret_fast:
  %rcp_f = getelementptr i8, ptr %task, i32 80
  store i32 %rc, ptr %rcp_f, align 4
  %nfl_f = or i32 %fl, 2
  store i32 %nfl_f, ptr %fp, align 4
  ret i32 0
chk_dl:
  %now = load i64, ptr @__slime_ws_now_ns, align 8
  %expired = icmp ule i64 %dl, %now
  br i1 %expired, label %ret_to, label %park
ret_to:
  %rcp_t = getelementptr i8, ptr %task, i32 80
  store i32 -2, ptr %rcp_t, align 4
  %nfl_t = or i32 %fl, 2
  store i32 %nfl_t, ptr %fp, align 4
  ret i32 0
park:
  store i64 %dl, ptr %task, align 8
  %oi = ptrtoint ptr %out_ptr to i32
  %oi64 = zext i32 %oi to i64
  %opp = getelementptr i8, ptr %task, i32 16
  store i64 %oi64, ptr %opp, align 8
  %spp = getelementptr i8, ptr %task, i32 24
  store i64 0, ptr %spp, align 8
  %wop = getelementptr i8, ptr %task, i32 48
  store ptr %ch, ptr %wop, align 4
  %stp = getelementptr i8, ptr %task, i32 72
  store i32 1, ptr %stp, align 4
  %nfl_p = and i32 %fl, -3
  store i32 %nfl_p, ptr %fp, align 4
  %rh = getelementptr i8, ptr %ch, i32 48
  %rt = getelementptr i8, ptr %ch, i32 52
  call void @__slime_ws_wq_push(ptr %rh, ptr %rt, ptr %task)
  %rcp = getelementptr i8, ptr %ch, i32 64
  %rcnt = load i64, ptr %rcp, align 8
  %rcnt1 = add i64 %rcnt, 1
  store i64 %rcnt1, ptr %rcp, align 8
  call void @__slime_ws_park_add(ptr %task)
  ret i32 1
}

define internal i32 @__slime_ws_chan_send_wait(ptr %ch, ptr %src_ptr, i64 %dl, ptr %out_ptr, ptr %task) nounwind #0 {
entry:
  %is_null = icmp eq ptr %ch, null
  br i1 %is_null, label %trap_stale, label %chk_closed
trap_stale:
  call void @__slime_trap(i32 4)
  unreachable
chk_closed:
  %eszp = getelementptr i8, ptr %ch, i32 40
  %esz = load i64, ptr %eszp, align 8
  %fp = getelementptr i8, ptr %task, i32 76
  %fl = load i32, ptr %fp, align 4
  %clp = getelementptr i8, ptr %ch, i32 32
  %cl = load i64, ptr %clp, align 8
  %is_cl = icmp ne i64 %cl, 0
  br i1 %is_cl, label %ret_closed, label %chk_cancel
ret_closed:
  %do_c1 = icmp ne ptr %out_ptr, null
  %do_c2 = icmp ne i64 %esz, 0
  %do_c = and i1 %do_c1, %do_c2
  br i1 %do_c, label %cl_copy, label %cl_done
cl_copy:
  call void @llvm.memcpy.p0.p0.i64(ptr %out_ptr, ptr %src_ptr, i64 %esz, i1 false)
  br label %cl_done
cl_done:
  %rcp_cl = getelementptr i8, ptr %task, i32 80
  store i32 -1, ptr %rcp_cl, align 4
  %nfl_cl = or i32 %fl, 2
  store i32 %nfl_cl, ptr %fp, align 4
  ret i32 0
chk_cancel:
  %cb = and i32 %fl, 1
  %is_c = icmp ne i32 %cb, 0
  br i1 %is_c, label %ret_cancel, label %try_fast
ret_cancel:
  %dc1 = icmp ne ptr %out_ptr, null
  %dc2 = icmp ne i64 %esz, 0
  %dc = and i1 %dc1, %dc2
  br i1 %dc, label %cn_copy, label %cn_done
cn_copy:
  call void @llvm.memcpy.p0.p0.i64(ptr %out_ptr, ptr %src_ptr, i64 %esz, i1 false)
  br label %cn_done
cn_done:
  %rcp_c = getelementptr i8, ptr %task, i32 80
  store i32 -3, ptr %rcp_c, align 4
  %nfl_c = or i32 %fl, 2
  store i32 %nfl_c, ptr %fp, align 4
  ret i32 0
try_fast:
  %rc = call i32 @__slime_ws_chan_send_fast(ptr %ch, ptr %src_ptr, i64 %esz)
  %done_fast = icmp ne i32 %rc, 0
  br i1 %done_fast, label %ret_fast, label %chk_dl
ret_fast:
  %rcp_f = getelementptr i8, ptr %task, i32 80
  store i32 %rc, ptr %rcp_f, align 4
  %nfl_f = or i32 %fl, 2
  store i32 %nfl_f, ptr %fp, align 4
  ret i32 0
chk_dl:
  %now = load i64, ptr @__slime_ws_now_ns, align 8
  %expired = icmp ule i64 %dl, %now
  br i1 %expired, label %ret_to, label %park
ret_to:
  %dt1 = icmp ne ptr %out_ptr, null
  %dt2 = icmp ne i64 %esz, 0
  %dt = and i1 %dt1, %dt2
  br i1 %dt, label %to_copy, label %to_done
to_copy:
  call void @llvm.memcpy.p0.p0.i64(ptr %out_ptr, ptr %src_ptr, i64 %esz, i1 false)
  br label %to_done
to_done:
  %rcp_t = getelementptr i8, ptr %task, i32 80
  store i32 -2, ptr %rcp_t, align 4
  %nfl_t = or i32 %fl, 2
  store i32 %nfl_t, ptr %fp, align 4
  ret i32 0
park:
  store i64 %dl, ptr %task, align 8
  %oi = ptrtoint ptr %out_ptr to i32
  %oi64 = zext i32 %oi to i64
  %opp = getelementptr i8, ptr %task, i32 16
  store i64 %oi64, ptr %opp, align 8
  %si = ptrtoint ptr %src_ptr to i32
  %si64 = zext i32 %si to i64
  %spp = getelementptr i8, ptr %task, i32 24
  store i64 %si64, ptr %spp, align 8
  %wop = getelementptr i8, ptr %task, i32 48
  store ptr %ch, ptr %wop, align 4
  %stp = getelementptr i8, ptr %task, i32 72
  store i32 2, ptr %stp, align 4
  %nfl_p = and i32 %fl, -3
  store i32 %nfl_p, ptr %fp, align 4
  %sh = getelementptr i8, ptr %ch, i32 56
  %stail = getelementptr i8, ptr %ch, i32 60
  call void @__slime_ws_wq_push(ptr %sh, ptr %stail, ptr %task)
  %scp = getelementptr i8, ptr %ch, i32 72
  %scnt = load i64, ptr %scp, align 8
  %scnt1 = add i64 %scnt, 1
  store i64 %scnt1, ptr %scp, align 8
  call void @__slime_ws_park_add(ptr %task)
  call void @__slime_ws_wake_select_waiters(ptr %ch)
  ret i32 1
}

define internal void @__slime_ws_chan_close(ptr %ch) nounwind #0 {
entry:
  %clp = getelementptr i8, ptr %ch, i32 32
  store i64 1, ptr %clp, align 8
  %eszp = getelementptr i8, ptr %ch, i32 40
  %esz = load i64, ptr %eszp, align 8
  %rh = getelementptr i8, ptr %ch, i32 48
  %rt = getelementptr i8, ptr %ch, i32 52
  %sh = getelementptr i8, ptr %ch, i32 56
  %stail = getelementptr i8, ptr %ch, i32 60
  %rcp = getelementptr i8, ptr %ch, i32 64
  %scp = getelementptr i8, ptr %ch, i32 72
  store i64 0, ptr %rcp, align 8
  store i64 0, ptr %scp, align 8
  br label %rloop
rloop:
  %r = call ptr @__slime_ws_wq_pop(ptr %rh, ptr %rt)
  %r_empty = icmp eq ptr %r, null
  br i1 %r_empty, label %sloop, label %rwake
rwake:
  call void @__slime_ws_wake_task(ptr %r, i32 -1)
  br label %rloop
sloop:
  %s = call ptr @__slime_ws_wq_pop(ptr %sh, ptr %stail)
  %s_empty = icmp eq ptr %s, null
  br i1 %s_empty, label %done, label %swake
swake:
  call void @__slime_ws_copy_rej(ptr %s, i64 %esz)
  call void @__slime_ws_wake_task(ptr %s, i32 -1)
  br label %sloop
done:
  call void @__slime_ws_wake_select_waiters(ptr %ch)
  ret void
}

define internal i64 @__slime_ws_scope_stat(ptr %s, i64 %field) nounwind #0 {
entry:
  %s_null = icmp eq ptr %s, null
  br i1 %s_null, label %cur, label %have
cur:
  %t = load ptr, ptr @__slime_ws_cur_task, align 4
  %t_null = icmp eq ptr %t, null
  br i1 %t_null, label %ret0, label %from_t
from_t:
  %sp = getelementptr i8, ptr %t, i32 52
  %ts = load ptr, ptr %sp, align 4
  %ts_null = icmp eq ptr %ts, null
  br i1 %ts_null, label %ret0, label %have
have:
  %sc = phi ptr [ %s, %entry ], [ %ts, %from_t ]
  switch i64 %field, label %ret0 [
    i64 0, label %f0
    i64 1, label %f1_init
    i64 2, label %f2
    i64 3, label %f3
    i64 4, label %f4
    i64 5, label %f5
    i64 6, label %f6
    i64 7, label %f7
  ]
f0:
  %lcp = getelementptr i8, ptr %sc, i32 24
  %lc = load i32, ptr %lcp, align 4
  %lc64 = zext i32 %lc to i64
  ret i64 %lc64
f1_init:
  %hp = getelementptr i8, ptr %sc, i32 8
  %h = load ptr, ptr %hp, align 4
  br label %f1_loop
f1_loop:
  %c = phi ptr [ %h, %f1_init ], [ %cnx, %f1_next ]
  %acc = phi i64 [ 0, %f1_init ], [ %nacc, %f1_next ]
  %end = icmp eq ptr %c, null
  br i1 %end, label %f1_done, label %f1_body
f1_body:
  %cnp = getelementptr i8, ptr %c, i32 68
  %cnx = load ptr, ptr %cnp, align 4
  %cstp = getelementptr i8, ptr %c, i32 72
  %cst = load i32, ptr %cstp, align 4
  %p1 = icmp eq i32 %cst, 1
  %p2 = icmp eq i32 %cst, 2
  %p3 = icmp eq i32 %cst, 3
  %p4 = icmp eq i32 %cst, 4
  %p7 = icmp eq i32 %cst, 7
  %pa = or i1 %p1, %p2
  %pb = or i1 %p3, %p4
  %pc = or i1 %pa, %pb
  %is_p = or i1 %pc, %p7
  %add = zext i1 %is_p to i64
  %nacc = add i64 %acc, %add
  br label %f1_next
f1_next:
  br label %f1_loop
f1_done:
  ret i64 %acc
f2:
  %okp = getelementptr i8, ptr %sc, i32 40
  %okc = load i32, ptr %okp, align 4
  %ok64 = zext i32 %okc to i64
  ret i64 %ok64
f3:
  %cnp3 = getelementptr i8, ptr %sc, i32 44
  %cnc = load i32, ptr %cnp3, align 4
  %cn64 = zext i32 %cnc to i64
  ret i64 %cn64
f4:
  %fp4 = getelementptr i8, ptr %sc, i32 32
  %fl4 = load i32, ptr %fp4, align 4
  %b4 = and i32 %fl4, 1
  %is4 = icmp ne i32 %b4, 0
  %r4 = zext i1 %is4 to i64
  ret i64 %r4
f5:
  %fp5 = getelementptr i8, ptr %sc, i32 32
  %fl5 = load i32, ptr %fp5, align 4
  %b5 = and i32 %fl5, 4
  %is5 = icmp ne i32 %b5, 0
  %r5 = zext i1 %is5 to i64
  ret i64 %r5
f6:
  %limp = getelementptr i8, ptr %sc, i32 36
  %lim = load i32, ptr %limp, align 4
  %lim64 = zext i32 %lim to i64
  ret i64 %lim64
f7:
  %fp7 = getelementptr i8, ptr %sc, i32 32
  %fl7 = load i32, ptr %fp7, align 4
  %b7 = and i32 %fl7, 2
  %has7 = icmp ne i32 %b7, 0
  br i1 %has7, label %f7_load, label %ret0
f7_load:
  %dl = load i64, ptr %sc, align 8
  ret i64 %dl
ret0:
  ret i64 0
}

define internal void @__slime_ws_wake_select_waiters(ptr %ch) nounwind #0 {
entry:
  %ch_i32 = ptrtoint ptr %ch to i32
  %ch_i64 = zext i32 %ch_i32 to i64
  %p0 = load ptr, ptr @__slime_ws_park_head, align 4
  br label %outer
outer:
  %cur = phi ptr [ %p0, %entry ], [ %nx, %next ]
  %done = icmp eq ptr %cur, null
  br i1 %done, label %ret, label %check_task
check_task:
  %np = getelementptr i8, ptr %cur, i32 32
  %nx = load ptr, ptr %np, align 4
  %stp = getelementptr i8, ptr %cur, i32 72
  %st = load i32, ptr %stp, align 4
  %is_sel = icmp eq i32 %st, 7
  br i1 %is_sel, label %scan_init, label %next
scan_init:
  %opp = getelementptr i8, ptr %cur, i32 16
  %arr_i64 = load i64, ptr %opp, align 8
  %arr_i32 = trunc i64 %arr_i64 to i32
  %arr = inttoptr i32 %arr_i32 to ptr
  %spp = getelementptr i8, ptr %cur, i32 24
  %cnt = load i64, ptr %spp, align 8
  br label %inner
inner:
  %i = phi i64 [ 0, %scan_init ], [ %ni, %inext ]
  %more = icmp ult i64 %i, %cnt
  br i1 %more, label %ibody, label %next
ibody:
  %ep = getelementptr i64, ptr %arr, i64 %i
  %cv = load i64, ptr %ep, align 8
  %hit = icmp eq i64 %cv, %ch_i64
  br i1 %hit, label %wake, label %inext
wake:
  %idx = trunc i64 %i to i32
  call void @__slime_ws_wake_task(ptr %cur, i32 %idx)
  br label %next
inext:
  %ni = add i64 %i, 1
  br label %inner
next:
  br label %outer
ret:
  ret void
}

define internal i32 @__slime_ws_chan_select_wait(ptr %chans, i64 %count, i64 %dl, ptr %task) nounwind #0 {
entry:
  %fp = getelementptr i8, ptr %task, i32 76
  %fl = load i32, ptr %fp, align 4
  %cb = and i32 %fl, 1
  %is_c = icmp ne i32 %cb, 0
  br i1 %is_c, label %ret_cancel, label %chk_empty
ret_cancel:
  %rcp_c = getelementptr i8, ptr %task, i32 80
  store i32 -3, ptr %rcp_c, align 4
  %nfl_c = or i32 %fl, 2
  store i32 %nfl_c, ptr %fp, align 4
  ret i32 0
chk_empty:
  %empty = icmp eq i64 %count, 0
  br i1 %empty, label %ret_closed, label %probe
probe:
  %i = phi i64 [ 0, %chk_empty ], [ %ni, %pnext ]
  %open = phi i64 [ 0, %chk_empty ], [ %nopen, %pnext ]
  %cp = getelementptr i64, ptr %chans, i64 %i
  %chv = load i64, ptr %cp, align 8
  %skip = icmp eq i64 %chv, 0
  br i1 %skip, label %pnext, label %chk
chk:
  %chv32 = trunc i64 %chv to i32
  %ch = inttoptr i32 %chv32 to ptr
  %lp = getelementptr i8, ptr %ch, i32 24
  %len = load i64, ptr %lp, align 8
  %clp = getelementptr i8, ptr %ch, i32 32
  %cl = load i64, ptr %clp, align 8
  %shp = getelementptr i8, ptr %ch, i32 56
  %sh = load ptr, ptr %shp, align 4
  %r1 = icmp ne i64 %len, 0
  %r2 = icmp ne i64 %cl, 0
  %r3 = icmp ne ptr %sh, null
  %r12 = or i1 %r1, %r2
  %rdy = or i1 %r12, %r3
  br i1 %rdy, label %ret_hit, label %inc_open
inc_open:
  %op1 = add i64 %open, 1
  br label %pnext
pnext:
  %nopen = phi i64 [ %open, %probe ], [ %op1, %inc_open ]
  %ni = add i64 %i, 1
  %more = icmp ult i64 %ni, %count
  br i1 %more, label %probe, label %fin
ret_hit:
  %idx = trunc i64 %i to i32
  %rcp_h = getelementptr i8, ptr %task, i32 80
  store i32 %idx, ptr %rcp_h, align 4
  %nfl_h = or i32 %fl, 2
  store i32 %nfl_h, ptr %fp, align 4
  ret i32 0
fin:
  %none = icmp eq i64 %nopen, 0
  br i1 %none, label %ret_closed, label %chk_dl
ret_closed:
  %rcp_a = getelementptr i8, ptr %task, i32 80
  store i32 -1, ptr %rcp_a, align 4
  %nfl_a = or i32 %fl, 2
  store i32 %nfl_a, ptr %fp, align 4
  ret i32 0
chk_dl:
  %now = load i64, ptr @__slime_ws_now_ns, align 8
  %expired = icmp ule i64 %dl, %now
  br i1 %expired, label %ret_to, label %park
ret_to:
  %rcp_t = getelementptr i8, ptr %task, i32 80
  store i32 -2, ptr %rcp_t, align 4
  %nfl_t = or i32 %fl, 2
  store i32 %nfl_t, ptr %fp, align 4
  ret i32 0
park:
  store i64 %dl, ptr %task, align 8
  %ai = ptrtoint ptr %chans to i32
  %ai64 = zext i32 %ai to i64
  %opp = getelementptr i8, ptr %task, i32 16
  store i64 %ai64, ptr %opp, align 8
  %spp = getelementptr i8, ptr %task, i32 24
  store i64 %count, ptr %spp, align 8
  %wop = getelementptr i8, ptr %task, i32 48
  store ptr null, ptr %wop, align 4
  %stp = getelementptr i8, ptr %task, i32 72
  store i32 7, ptr %stp, align 4
  %nfl_p = and i32 %fl, -3
  store i32 %nfl_p, ptr %fp, align 4
  call void @__slime_ws_park_add(ptr %task)
  ret i32 1
}

define internal i32 @__slime_ws_lock_acquire(ptr %blk, ptr %task) nounwind #0 {
entry:
  %pp = getelementptr i8, ptr %blk, i32 16
  %pcode = load i64, ptr %pp, align 8
  %poisoned = icmp ne i64 %pcode, 0
  br i1 %poisoned, label %fail_trap, label %chk_owner
fail_trap:
  %tcp = getelementptr i8, ptr %task, i32 88
  store i32 5, ptr %tcp, align 4
  %rcp_f = getelementptr i8, ptr %task, i32 80
  store i32 -3, ptr %rcp_f, align 4
  ret i32 0
chk_owner:
  %tp = getelementptr i8, ptr %blk, i32 8
  %owner = load i64, ptr %tp, align 8
  %cur32 = ptrtoint ptr %task to i32
  %self_id = zext i32 %cur32 to i64
  %free = icmp eq i64 %owner, 0
  br i1 %free, label %acquire, label %chk_self
acquire:
  store i64 %self_id, ptr %tp, align 8
  %rcp_a = getelementptr i8, ptr %task, i32 80
  store i32 1, ptr %rcp_a, align 4
  ret i32 0
chk_self:
  %reent = icmp eq i64 %owner, %self_id
  br i1 %reent, label %fail_trap, label %park
park:
  store i64 -1, ptr %task, align 8
  %wop = getelementptr i8, ptr %task, i32 48
  store ptr %blk, ptr %wop, align 4
  %stp = getelementptr i8, ptr %task, i32 72
  store i32 3, ptr %stp, align 4
  %fp = getelementptr i8, ptr %task, i32 76
  %fl = load i32, ptr %fp, align 4
  %nfl = and i32 %fl, -3
  store i32 %nfl, ptr %fp, align 4
  %lh = getelementptr i8, ptr %blk, i32 32
  %lt = getelementptr i8, ptr %blk, i32 36
  call void @__slime_ws_wq_push(ptr %lh, ptr %lt, ptr %task)
  call void @__slime_ws_park_add(ptr %task)
  ret i32 1
}

define internal void @__slime_ws_lock_release(ptr %blk) nounwind #0 {
entry:
  %tp = getelementptr i8, ptr %blk, i32 8
  %lh = getelementptr i8, ptr %blk, i32 32
  %lt = getelementptr i8, ptr %blk, i32 36
  %pp = getelementptr i8, ptr %blk, i32 16
  %pcode = load i64, ptr %pp, align 8
  %poisoned = icmp ne i64 %pcode, 0
  br i1 %poisoned, label %poison_all, label %pop_one
poison_all:
  store i64 0, ptr %tp, align 8
  br label %ploop
ploop:
  %pw = call ptr @__slime_ws_wq_pop(ptr %lh, ptr %lt)
  %p_empty = icmp eq ptr %pw, null
  br i1 %p_empty, label %done, label %pwake
pwake:
  %ptcp = getelementptr i8, ptr %pw, i32 88
  store i32 5, ptr %ptcp, align 4
  call void @__slime_ws_wake_task(ptr %pw, i32 -3)
  br label %ploop
pop_one:
  %w = call ptr @__slime_ws_wq_pop(ptr %lh, ptr %lt)
  %has_w = icmp ne ptr %w, null
  br i1 %has_w, label %handoff, label %unlock
handoff:
  %w32 = ptrtoint ptr %w to i32
  %w64 = zext i32 %w32 to i64
  store i64 %w64, ptr %tp, align 8
  call void @__slime_ws_wake_task(ptr %w, i32 1)
  ret void
unlock:
  store i64 0, ptr %tp, align 8
  ret void
done:
  ret void
}

define internal i1 @__slime_ws_advance_clock() nounwind #0 {
entry:
  %p0 = load ptr, ptr @__slime_ws_park_head, align 4
  br label %scan_park
scan_park:
  %pc = phi ptr [ %p0, %entry ], [ %pnx, %pnext ]
  %pmin = phi i64 [ -1, %entry ], [ %pmin1, %pnext ]
  %pdone = icmp eq ptr %pc, null
  br i1 %pdone, label %scan_dl_init, label %pbody
pbody:
  %pnp = getelementptr i8, ptr %pc, i32 32
  %pnx = load ptr, ptr %pnp, align 4
  %pdl = load i64, ptr %pc, align 8
  %plt = icmp ult i64 %pdl, %pmin
  %pmin1 = select i1 %plt, i64 %pdl, i64 %pmin
  br label %pnext
pnext:
  br label %scan_park
scan_dl_init:
  %s0 = load ptr, ptr @__slime_ws_dl_head, align 4
  br label %scan_dl
scan_dl:
  %sc = phi ptr [ %s0, %scan_dl_init ], [ %snx, %snext ]
  %smin = phi i64 [ %pmin, %scan_dl_init ], [ %smin1, %snext ]
  %sdone = icmp eq ptr %sc, null
  br i1 %sdone, label %decide, label %sbody
sbody:
  %snp = getelementptr i8, ptr %sc, i32 16
  %snx = load ptr, ptr %snp, align 4
  %sdl = load i64, ptr %sc, align 8
  %slt = icmp ult i64 %sdl, %smin
  %smin1 = select i1 %slt, i64 %sdl, i64 %smin
  br label %snext
snext:
  br label %scan_dl
decide:
  %none = icmp eq i64 %smin, -1
  br i1 %none, label %deadlock, label %advance
deadlock:
  ret i1 false
advance:
  %cur_now = load i64, ptr @__slime_ws_now_ns, align 8
  %gt = icmp ugt i64 %smin, %cur_now
  %new_now = select i1 %gt, i64 %smin, i64 %cur_now
  store i64 %new_now, ptr @__slime_ws_now_ns, align 8
  br label %exp_dl
exp_dl:
  %d0 = load ptr, ptr @__slime_ws_dl_head, align 4
  br label %find_dl
find_dl:
  %dc = phi ptr [ %d0, %exp_dl ], [ %dnx, %dnext ]
  %ddone = icmp eq ptr %dc, null
  br i1 %ddone, label %exp_park_init, label %dbody
dbody:
  %dnp = getelementptr i8, ptr %dc, i32 16
  %dnx = load ptr, ptr %dnp, align 4
  %ddl = load i64, ptr %dc, align 8
  %dexp = icmp ule i64 %ddl, %new_now
  br i1 %dexp, label %dfire, label %dnext
dfire:
  %dfp = getelementptr i8, ptr %dc, i32 32
  %dfl = load i32, ptr %dfp, align 4
  %dnfl = or i32 %dfl, 4
  store i32 %dnfl, ptr %dfp, align 4
  call void @__slime_ws_dl_unlink(ptr %dc)
  call void @__slime_ws_scope_cancel(ptr %dc)
  br label %exp_dl
dnext:
  br label %find_dl
exp_park_init:
  %p1 = load ptr, ptr @__slime_ws_park_head, align 4
  br label %exp_park
exp_park:
  %ec = phi ptr [ %p1, %exp_park_init ], [ %enx, %enext ]
  %edone = icmp eq ptr %ec, null
  br i1 %edone, label %ok, label %ebody
ebody:
  %enp = getelementptr i8, ptr %ec, i32 32
  %enx = load ptr, ptr %enp, align 4
  %edl = load i64, ptr %ec, align 8
  %eexp = icmp ule i64 %edl, %new_now
  br i1 %eexp, label %efire, label %enext
efire:
  call void @__slime_ws_unlink_waiter(ptr %ec)
  call void @__slime_ws_wake_task(ptr %ec, i32 -2)
  br label %enext
enext:
  br label %exp_park
ok:
  ret i1 true
}

define internal void @__slime_ws_run_root(ptr %root, ptr %ret_out) nounwind #0 {
entry:
  %prev_cur = load ptr, ptr @__slime_ws_cur_task, align 4
  store ptr %root, ptr @__slime_ws_cur_task, align 4
  %rsp = getelementptr i8, ptr %root, i32 72
  store i32 6, ptr %rsp, align 4
  %rfp = getelementptr i8, ptr %root, i32 56
  %rframe = load ptr, ptr %rfp, align 4
  %rpfp = getelementptr i8, ptr %root, i32 60
  %rpoll = load ptr, ptr %rpfp, align 4
  %rst = call i32 %rpoll(ptr %rframe, ptr %root, ptr %ret_out)
  %rdone = icmp eq i32 %rst, 0
  br i1 %rdone, label %finish_root, label %sched_loop
finish_root:
  store i32 5, ptr %rsp, align 4
  %rhas_f = icmp ne ptr %rframe, null
  br i1 %rhas_f, label %free_rf, label %restore
free_rf:
  call void @__slime_free(ptr %rframe)
  store ptr null, ptr %rfp, align 4
  br label %restore
sched_loop:
  %t = call ptr @__slime_ws_ready_pop()
  %has_t = icmp ne ptr %t, null
  br i1 %has_t, label %run_t, label %idle
run_t:
  store ptr %t, ptr @__slime_ws_cur_task, align 4
  %tsp = getelementptr i8, ptr %t, i32 72
  store i32 6, ptr %tsp, align 4
  %tfp = getelementptr i8, ptr %t, i32 56
  %tframe = load ptr, ptr %tfp, align 4
  %tpfp = getelementptr i8, ptr %t, i32 60
  %tpoll = load ptr, ptr %tpfp, align 4
  %is_root = icmp eq ptr %t, %root
  %ecp = getelementptr i8, ptr %t, i32 84
  %tret = select i1 %is_root, ptr %ret_out, ptr %ecp
  %tst = call i32 %tpoll(ptr %tframe, ptr %t, ptr %tret)
  %tdone = icmp eq i32 %tst, 0
  br i1 %tdone, label %finish_t, label %sched_loop
finish_t:
  store i32 5, ptr %tsp, align 4
  %thas_f = icmp ne ptr %tframe, null
  br i1 %thas_f, label %free_tf, label %after_tf
free_tf:
  call void @__slime_free(ptr %tframe)
  store ptr null, ptr %tfp, align 4
  br label %after_tf
after_tf:
  call void @__slime_ws_scope_finish_task(ptr %t)
  br i1 %is_root, label %restore, label %sched_loop
idle:
  %root_st = load i32, ptr %rsp, align 4
  %root_fin = icmp eq i32 %root_st, 5
  br i1 %root_fin, label %restore, label %tick
tick:
  %woke = call i1 @__slime_ws_advance_clock()
  br i1 %woke, label %sched_loop, label %deadlock
deadlock:
  store ptr %prev_cur, ptr @__slime_ws_cur_task, align 4
  call void @__slime_trap(i32 5)
  unreachable
restore:
  store ptr %prev_cur, ptr @__slime_ws_cur_task, align 4
  ret void
}
"#;
