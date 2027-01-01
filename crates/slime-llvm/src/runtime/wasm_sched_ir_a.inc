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

