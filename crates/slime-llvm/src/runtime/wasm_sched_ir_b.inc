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
