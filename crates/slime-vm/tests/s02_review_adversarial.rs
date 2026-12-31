//! Independent blind adversarial tests for S02 (`slime-vm`).
//! Designed from `docs/v0.1.0/work/S02.md` and `docs/v0.0.10-runtime.md`
//! before reading the author's test files.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use slime_mir::{
    verify_all, AggregateKind, BinOp, ConstValue, EnumDef, EnumId, FuncId, Function,
    MirIntrinsic, Module, Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
    VariantDef,
};
use slime_vm::{
    CapabilityProvider, NullCapabilities, ParkedWaitKind, TaskSchedule, Value, Vm, VmConfig,
    VmError,
};

#[derive(Default)]
struct VirtualClockState {
    now_ns: u64,
    events: Vec<(u32, String, u64)>,
}

struct VirtualClockCaps {
    state: Rc<RefCell<VirtualClockState>>,
}

impl VirtualClockCaps {
    fn new(start_ns: u64) -> (Self, Rc<RefCell<VirtualClockState>>) {
        let state = Rc::new(RefCell::new(VirtualClockState {
            now_ns: start_ns,
            events: Vec::new(),
        }));
        (
            Self {
                state: Rc::clone(&state),
            },
            state,
        )
    }
}

impl CapabilityProvider for VirtualClockCaps {
    fn call(&mut self, cap: &str, method: &str, _args: &[Value]) -> Result<Value, TrapCode> {
        self.call_in_task(0, cap, method, _args)
    }

    fn call_in_task(
        &mut self,
        task_id: u32,
        cap: &str,
        method: &str,
        _args: &[Value],
    ) -> Result<Value, TrapCode> {
        match (cap, method) {
            ("Clock", "now_ns") => Ok(Value::U64(self.state.borrow().now_ns)),
            ("Probe", m) => {
                let mut st = self.state.borrow_mut();
                let now = st.now_ns;
                st.events.push((task_id, m.to_owned(), now));
                Ok(Value::Unit)
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }

    fn clock_now_ns(&mut self) -> Option<u64> {
        Some(self.state.borrow().now_ns)
    }

    fn is_virtual_clock(&self) -> bool {
        true
    }

    fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
        let mut st = self.state.borrow_mut();
        if target_ns > st.now_ns {
            st.now_ns = target_ns;
            true
        } else {
            false
        }
    }
}

struct MockSocketCaps {
    state: Rc<RefCell<VirtualClockState>>,
    allow_net: bool,
    write_payload_len: usize,
}

impl CapabilityProvider for MockSocketCaps {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.call_in_task(0, cap, method, args)
    }

    fn call_in_task(
        &mut self,
        task_id: u32,
        cap: &str,
        method: &str,
        _args: &[Value],
    ) -> Result<Value, TrapCode> {
        match (cap, method) {
            ("Clock", "now_ns") => Ok(Value::U64(self.state.borrow().now_ns)),
            ("Probe", m) => {
                let mut st = self.state.borrow_mut();
                let now = st.now_ns;
                st.events.push((task_id, m.to_owned(), now));
                Ok(Value::Unit)
            }
            ("Net", "tcpstream_write") if self.allow_net => {
                let _ = self.write_payload_len;
                Ok(Value::Enum {
                    id: EnumId(0),
                    variant: 1,
                    payload: vec![Value::U32(4)], // WouldBlock
                })
            }
            ("Net", _) if !self.allow_net => Err(TrapCode::MissingCapability),
            _ => Err(TrapCode::MissingCapability),
        }
    }

    fn clock_now_ns(&mut self) -> Option<u64> {
        Some(self.state.borrow().now_ns)
    }

    fn is_virtual_clock(&self) -> bool {
        true
    }

    fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
        let mut st = self.state.borrow_mut();
        if target_ns > st.now_ns {
            st.now_ns = target_ns;
            true
        } else {
            false
        }
    }

    fn try_call_net_in_task(
        &mut self,
        _task_id: u32,
        method: &str,
        _args: &[Value],
    ) -> Option<Result<Option<Value>, TrapCode>> {
        if !self.allow_net {
            return Some(Err(TrapCode::MissingCapability));
        }
        if matches!(
            method,
            "tcplistener_accept" | "tcpstream_poll_ready" | "tcpstream_write" | "tcpstream_read_into"
        ) {
            Some(Ok(None))
        } else {
            None
        }
    }
}

fn ref_mut(ty: Type) -> Type {
    Type::Ref {
        mutable: true,
        inner: Box::new(ty),
    }
}

fn ref_immut(ty: Type) -> Type {
    Type::Ref {
        mutable: false,
        inner: Box::new(ty),
    }
}

fn add_chan_stubs(m: &mut Module) -> (FuncId, FuncId, FuncId, FuncId, FuncId, FuncId) {
    let sp = Span::synthetic();
    let mut new_ch = Function::new("chan_new", Type::U64, sp);
    new_ch.add_param("cap", Type::U64, false, sp);
    new_ch.intrinsic = Some(MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let f_new = m.add_function(new_ch);

    let mut new_rz = Function::new("chan_rz", Type::U64, sp);
    new_rz.intrinsic = Some(MirIntrinsic::ChanNewRendezvous { elem_ty: Type::U64 });
    let f_rz = m.add_function(new_rz);

    let mut send_w = Function::new("chan_send_wait", Type::I32, sp);
    send_w.add_param("ch", Type::U64, false, sp);
    send_w.add_param("v", Type::U64, false, sp);
    send_w.add_param("dl", Type::U64, false, sp);
    send_w.add_param("rej", ref_mut(Type::U64), true, sp);
    send_w.intrinsic = Some(MirIntrinsic::ChanSendWait { elem_ty: Type::U64 });
    let f_send = m.add_function(send_w);

    let mut recv_w = Function::new("chan_recv_wait", Type::I32, sp);
    recv_w.add_param("ch", Type::U64, false, sp);
    recv_w.add_param("dl", Type::U64, false, sp);
    recv_w.add_param("out", ref_mut(Type::U64), true, sp);
    recv_w.intrinsic = Some(MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let f_recv = m.add_function(recv_w);

    let mut recv_s = Function::new("chan_recv_state", Type::I32, sp);
    recv_s.add_param("ch", Type::U64, false, sp);
    recv_s.add_param("out", ref_mut(Type::U64), true, sp);
    recv_s.intrinsic = Some(MirIntrinsic::ChanRecvState { elem_ty: Type::U64 });
    let f_recv_state = m.add_function(recv_s);

    let mut close_ch = Function::new("chan_close", Type::Unit, sp);
    close_ch.add_param("ch", Type::U64, false, sp);
    close_ch.intrinsic = Some(MirIntrinsic::ChanClose);
    let f_close = m.add_function(close_ch);

    (f_new, f_rz, f_send, f_recv, f_recv_state, f_close)
}

fn add_net_wait_stub(m: &mut Module) -> (FuncId, slime_mir::ElemTypeId, slime_mir::TableId) {
    let sp = Span::synthetic();
    let etid = m.add_table_type("Vec_u64", Type::U64);
    let tid = m.add_table("Vec_u64", etid);
    let mut f = Function::new("net_wait", Type::U32, sp);
    f.add_param("listener", Type::U64, false, sp);
    f.add_param("conns", ref_immut(Type::Table(etid)), false, sp);
    f.add_param("ch", Type::U64, false, sp);
    f.add_param("dl", Type::U64, false, sp);
    f.add_param("out_stream", ref_mut(Type::U64), true, sp);
    f.add_param("out_ready", ref_mut(Type::Table(etid)), true, sp);
    f.add_param("out_msg", ref_mut(Type::U64), true, sp);
    f.intrinsic = Some(MirIntrinsic::NetWait { elem_ty: Type::U64 });
    (m.add_function(f), etid, tid)
}

fn add_scope_run(m: &mut Module, name: &str, tasks: Vec<FuncId>, on_cancel: Vec<FuncId>) -> FuncId {
    let sp = Span::synthetic();
    let mut f = Function::new(name, Type::I32, sp);
    f.add_param("ctx", Type::U64, false, sp);
    f.intrinsic = Some(MirIntrinsic::TaskScopeRun { tasks, on_cancel });
    m.add_function(f)
}

fn add_atomic_stubs(m: &mut Module) -> (FuncId, FuncId, FuncId) {
    let sp = Span::synthetic();
    let mut anew = Function::new("atomic_new", Type::U64, sp);
    anew.add_param("init", Type::U64, false, sp);
    anew.intrinsic = Some(MirIntrinsic::AtomicU64New);
    let f_new = m.add_function(anew);

    let mut aadd = Function::new("atomic_add", Type::U64, sp);
    aadd.add_param("h", Type::U64, false, sp);
    aadd.add_param("d", Type::U64, false, sp);
    aadd.intrinsic = Some(MirIntrinsic::AtomicU64FetchAdd);
    let f_add = m.add_function(aadd);

    let mut aload = Function::new("atomic_load", Type::U64, sp);
    aload.add_param("h", Type::U64, false, sp);
    aload.intrinsic = Some(MirIntrinsic::AtomicU64Load);
    let f_load = m.add_function(aload);

    (f_new, f_add, f_load)
}

fn add_lock_stubs(m: &mut Module) -> (FuncId, FuncId, FuncId) {
    let sp = Span::synthetic();
    let mut lnew = Function::new("lock_new", Type::U64, sp);
    lnew.add_param("init", Type::U64, false, sp);
    lnew.intrinsic = Some(MirIntrinsic::LockNew { elem_ty: Type::U64 });
    let f_new = m.add_function(lnew);

    let mut lacq = Function::new("lock_acq", Type::Unit, sp);
    lacq.add_param("h", Type::U64, false, sp);
    lacq.intrinsic = Some(MirIntrinsic::LockAcquire);
    let f_acq = m.add_function(lacq);

    let mut lrel = Function::new("lock_rel", Type::Unit, sp);
    lrel.add_param("h", Type::U64, false, sp);
    lrel.intrinsic = Some(MirIntrinsic::LockRelease);
    let f_rel = m.add_function(lrel);

    (f_new, f_acq, f_rel)
}

/// Bug probe A: Two `Net.wait` tasks watch the same channel. One send wakes both;
/// the loser re-parks. The loser MUST stay registered in `chan_net_waiters` so the
/// second send wakes it instead of deadlocking!
#[test]
fn net_wait_loser_stays_registered_for_second_channel_send() {
    let sp = Span::synthetic();
    let mut m = Module::new("net_wait_reregister");
    let (f_new, _, f_send, _, _, _) = add_chan_stubs(&mut m);
    let (f_net_wait, vec_tid, tbl_id) = add_net_wait_stub(&mut m);
    let (_, f_add, f_load) = add_atomic_stubs(&mut m);

    // Guaranteed race-loser sequence using an ack channel (ch=1, atomic=2, ack=3):
    // 1. w1 parks on ch, w2 parks on ch.
    // 2. sender sends 10 on ch (waking w1 and w2, draining chan_net_waiters[ch]),
    //    then sender parks on ack.recv_wait().
    // 3. w1 pops 10, sends 1 on ack.
    // 4. w2 wakes, finds ch empty, re-parks (MUST re-register in chan_net_waiters[ch]!).
    // 5. sender wakes from ack, sends 20 on ch, returns.
    // If w2 dropped out of chan_net_waiters[ch], w2 hangs forever -> false deadlock!
    let (_, _, f_send_ack, f_recv_ack, _, _) = (f_new, f_new, f_send, m.func_by_name("chan_recv_wait").expect("chan_recv_wait").id, f_new, f_new);
    let _ = f_send_ack;
    let make_waiter = |m: &mut Module, name: &str, send_ack: bool| {
        let mut f = Function::new(name, Type::I32, sp);
        f.needs.insert("Probe");
        let ch = f.add_param("ch", Type::U64, false, sp);
        let conns = f.add_local("conns", Type::Table(vec_tid), false, sp);
        let conns_r = f.add_local("conns_r", ref_immut(Type::Table(vec_tid)), false, sp);
        let os = f.add_local("os", Type::U64, true, sp);
        let os_r = f.add_local("os_r", ref_mut(Type::U64), false, sp);
        let or = f.add_local("or", Type::Table(vec_tid), true, sp);
        let or_r = f.add_local("or_r", ref_mut(Type::Table(vec_tid)), false, sp);
        let om = f.add_local("om", Type::U64, true, sp);
        let om_r = f.add_local("om_r", ref_mut(Type::U64), false, sp);
        let code = f.add_local("code", Type::U32, false, sp);
        let sum = f.add_local("sum", Type::U64, false, sp);
        let rej = f.add_local("rej", Type::U64, true, sp);
        let rej_r = f.add_local("rej_r", ref_mut(Type::U64), false, sp);
        let rc = f.add_local("rc", Type::I32, false, sp);
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(conns), rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }, span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(or), rvalue: Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }, span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(os), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(om), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(conns_r), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(conns) }, span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(os_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(os) }, span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(or_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(or) }, span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(om_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(om) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(f_net_wait),
            args: vec![Operand::Const(ConstValue::U64(0)), Operand::Move(Place::local(conns_r)), Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(os_r)), Operand::Move(Place::local(or_r)), Operand::Move(Place::local(om_r))],
            dst: Some(Place::local(code)),
            next: b1,
            span: sp,
        });
        f.block_mut(b1).set_term(Terminator::Call {
            callee: Operand::FuncRef(f_add),
            args: vec![Operand::Const(ConstValue::U64(2)), Operand::copy_local(om)],
            dst: Some(Place::local(sum)),
            next: b2,
            span: sp,
        });
        if send_ack {
            f.block_mut(b2).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
            f.block_mut(b2).push(Statement::Assign { place: Place::local(rej_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp });
            f.block_mut(b2).set_term(Terminator::Call {
                callee: Operand::FuncRef(f_send),
                args: vec![Operand::Const(ConstValue::U64(3)), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rej_r))],
                dst: Some(Place::local(rc)),
                next: b3,
                span: sp,
            });
        } else {
            f.block_mut(b2).set_term(Terminator::Goto(b3));
        }
        f.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
        m.add_function(f)
    };

    let w1 = make_waiter(&mut m, "w1", true);
    let w2 = make_waiter(&mut m, "w2", false);

    let mut sender = Function::new("sender", Type::I32, sp);
    let ch_p = sender.add_param("ch", Type::U64, false, sp);
    let rej = sender.add_local("rej", Type::U64, true, sp);
    let rej_r = sender.add_local("rej_r", ref_mut(Type::U64), false, sp);
    let rc = sender.add_local("rc", Type::I32, false, sp);
    let b0 = sender.add_block();
    let b1 = sender.add_block();
    let b2 = sender.add_block();
    let b3 = sender.add_block();
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp });
    sender.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_send),
        args: vec![Operand::copy_local(ch_p), Operand::Const(ConstValue::U64(10)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rej_r))],
        dst: Some(Place::local(rc)),
        next: b1,
        span: sp,
    });
    sender.block_mut(b1).push(Statement::Assign { place: Place::local(rej_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp });
    sender.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_recv_ack),
        args: vec![Operand::Const(ConstValue::U64(3)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rej_r))],
        dst: Some(Place::local(rc)),
        next: b2,
        span: sp,
    });
    sender.block_mut(b2).push(Statement::Assign { place: Place::local(rej_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp });
    sender.block_mut(b2).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_send),
        args: vec![Operand::copy_local(ch_p), Operand::Const(ConstValue::U64(20)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rej_r))],
        dst: Some(Place::local(rc)),
        next: b3,
        span: sp,
    });
    sender.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let f_sender = m.add_function(sender);
    let f_scope = add_scope_run(&mut m, "scope", vec![w1, w2, f_sender], vec![]);

    let mut main = Function::new("main", Type::U64, sp);
    let ch = main.add_local("ch", Type::U64, false, sp);
    let cnt = main.add_local("cnt", Type::U64, false, sp);
    let ack = main.add_local("ack", Type::U64, false, sp);
    let st = main.add_local("st", Type::I32, false, sp);
    let out = main.add_local("out", Type::U64, false, sp);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let b4 = main.add_block();
    let b5 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_new), args: vec![Operand::Const(ConstValue::U64(2))], dst: Some(Place::local(ch)), next: b1, span: sp });
    main.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(m.func_by_name("atomic_new").expect("atomic_new").id), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(cnt)), next: b2, span: sp });
    main.block_mut(b2).set_term(Terminator::Call { callee: Operand::FuncRef(f_new), args: vec![Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(ack)), next: b3, span: sp });
    main.block_mut(b3).set_term(Terminator::Call { callee: Operand::FuncRef(f_scope), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b4, span: sp });
    main.block_mut(b4).set_term(Terminator::Call { callee: Operand::FuncRef(f_load), args: vec![Operand::copy_local(cnt)], dst: Some(Place::local(out)), next: b5, span: sp });
    main.block_mut(b5).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid net_wait_reregister module");

    let (mut caps, _) = VirtualClockCaps::new(0);
    let mut vm = Vm::new(&m);
    let res = vm.call_by_name_with_caps("main", vec![], &mut caps, None);
    assert_eq!(res, Ok(Value::U64(30)), "expected w1+w2 to receive 10+20=30 without deadlock, got {res:?}");
}

/// Bug probe B: `Net.wait` watching a rendezvous channel (`cap == 0`) paired with
/// `Chan.send_wait` MUST hand off the item instead of falsely deadlocking.
#[test]
fn net_wait_on_rendezvous_channel_pairs_with_send_wait() {
    let sp = Span::synthetic();
    let mut m = Module::new("net_wait_rz");
    let (_, f_rz, f_send, _, _, _) = add_chan_stubs(&mut m);
    let (f_net_wait, vec_tid, tbl_id) = add_net_wait_stub(&mut m);
    let (_, f_add, f_load) = add_atomic_stubs(&mut m);
    let f_anew = m.func_by_name("atomic_new").expect("atomic_new").id;

    let mut waiter = Function::new("waiter", Type::I32, sp);
    let ch = waiter.add_param("ch", Type::U64, false, sp);
    let conns = waiter.add_local("conns", Type::Table(vec_tid), false, sp);
    let conns_r = waiter.add_local("conns_r", ref_immut(Type::Table(vec_tid)), false, sp);
    let os = waiter.add_local("os", Type::U64, true, sp);
    let os_r = waiter.add_local("os_r", ref_mut(Type::U64), false, sp);
    let or = waiter.add_local("or", Type::Table(vec_tid), true, sp);
    let or_r = waiter.add_local("or_r", ref_mut(Type::Table(vec_tid)), false, sp);
    let om = waiter.add_local("om", Type::U64, true, sp);
    let om_r = waiter.add_local("om_r", ref_mut(Type::U64), false, sp);
    let code = waiter.add_local("code", Type::U32, false, sp);
    let _sum = waiter.add_local("sum", Type::U64, false, sp);
    let b0 = waiter.add_block();
    let b1 = waiter.add_block();
    let b2 = waiter.add_block();
    for (p, r) in [
        (conns, Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }),
        (or, Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }),
        (os, Rvalue::Use(Operand::Const(ConstValue::U64(0)))),
        (om, Rvalue::Use(Operand::Const(ConstValue::U64(0)))),
        (conns_r, Rvalue::Borrow { mutable: false, place: Place::local(conns) }),
        (os_r, Rvalue::Borrow { mutable: true, place: Place::local(os) }),
        (or_r, Rvalue::Borrow { mutable: true, place: Place::local(or) }),
        (om_r, Rvalue::Borrow { mutable: true, place: Place::local(om) }),
    ] {
        waiter.block_mut(b0).push(Statement::Assign { place: Place::local(p), rvalue: r, span: sp });
    }
    waiter.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_net_wait),
        args: vec![
            Operand::Const(ConstValue::U64(0)),
            Operand::Move(Place::local(conns_r)),
            Operand::copy_local(ch),
            Operand::Const(ConstValue::U64(u64::MAX)),
            Operand::Move(Place::local(os_r)),
            Operand::Move(Place::local(or_r)),
            Operand::Move(Place::local(om_r)),
        ],
        dst: Some(Place::local(code)),
        next: b1,
        span: sp,
    });
    waiter.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_add),
        args: vec![Operand::Const(ConstValue::U64(2)), Operand::copy_local(om)],
        dst: Some(Place::local(_sum)),
        next: b2,
        span: sp,
    });
    waiter.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let f_waiter = m.add_function(waiter);

    let mut sender = Function::new("sender", Type::I32, sp);
    let ch_p = sender.add_param("ch", Type::U64, false, sp);
    let rej = sender.add_local("rej", Type::U64, true, sp);
    let rej_r = sender.add_local("rej_r", ref_mut(Type::U64), false, sp);
    let rc = sender.add_local("rc", Type::I32, false, sp);
    let b0 = sender.add_block();
    let b1 = sender.add_block();
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp });
    sender.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_send),
        args: vec![Operand::copy_local(ch_p), Operand::Const(ConstValue::U64(99)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rej_r))],
        dst: Some(Place::local(rc)),
        next: b1,
        span: sp,
    });
    sender.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let f_sender = m.add_function(sender);

    // Run sender FIRST so sender parks in send_waiters, OR waiter FIRST so waiter parks in chan_net_waiters.
    let f_scope = add_scope_run(&mut m, "scope", vec![f_waiter, f_sender], vec![]);
    let mut main = Function::new("main", Type::U64, sp);
    let ch = main.add_local("ch", Type::U64, false, sp);
    let cnt = main.add_local("cnt", Type::U64, false, sp);
    let st = main.add_local("st", Type::I32, false, sp);
    let out = main.add_local("out", Type::U64, false, sp);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let b4 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_rz), args: vec![], dst: Some(Place::local(ch)), next: b1, span: sp });
    main.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(f_anew), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(cnt)), next: b2, span: sp });
    main.block_mut(b2).set_term(Terminator::Call { callee: Operand::FuncRef(f_scope), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b3, span: sp });
    main.block_mut(b3).set_term(Terminator::Call { callee: Operand::FuncRef(f_load), args: vec![Operand::copy_local(cnt)], dst: Some(Place::local(out)), next: b4, span: sp });
    main.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid net_wait_rz module");

    let (mut caps, _) = VirtualClockCaps::new(0);
    let mut vm = Vm::new(&m);
    let res = vm.call_by_name_with_caps("main", vec![], &mut caps, None);
    assert_eq!(res, Ok(Value::U64(99)), "rendezvous Net.wait + send_wait must hand off 99, got {res:?}");
}

/// Bug probe C: A ready nested child polling `recv_state()` in a loop MUST NOT
/// permanently starve an outer ready sibling that sends the value.
#[test]
fn nested_spinning_child_does_not_starve_outer_sender() {
    let sp = Span::synthetic();
    let mut m = Module::new("nested_starve");
    let (f_new, _, f_send, _, f_recv_state, _) = add_chan_stubs(&mut m);

    let mut spinner = Function::new("spinner", Type::I32, sp);
    let ch = spinner.add_param("ch", Type::U64, false, sp);
    let out = spinner.add_local("out", Type::U64, true, sp);
    let out_r = spinner.add_local("out_r", ref_mut(Type::U64), false, sp);
    let rc = spinner.add_local("rc", Type::I32, false, sp);
    let ok = spinner.add_local("ok", Type::Bool, false, sp);
    let b0 = spinner.add_block();
    let bloop = spinner.add_block();
    let bchk = spinner.add_block();
    let bdone = spinner.add_block();
    spinner.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
    spinner.block_mut(b0).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out) }, span: sp });
    spinner.block_mut(b0).set_term(Terminator::Goto(bloop));
    spinner.block_mut(bloop).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out) }, span: sp });
    spinner.block_mut(bloop).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_recv_state),
        args: vec![Operand::copy_local(ch), Operand::Move(Place::local(out_r))],
        dst: Some(Place::local(rc)),
        next: bchk,
        span: sp,
    });
    spinner.block_mut(bchk).push(Statement::Assign {
        place: Place::local(ok),
        rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(rc), rhs: Operand::Const(ConstValue::I32(1)) },
        span: sp,
    });
    spinner.block_mut(bchk).set_term(Terminator::Branch { cond: Operand::copy_local(ok), then_block: bdone, else_block: bloop, span: sp });
    spinner.block_mut(bdone).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let f_spinner = m.add_function(spinner);
    let f_inner = add_scope_run(&mut m, "inner", vec![f_spinner], vec![]);

    let mut holder = Function::new("holder", Type::I32, sp);
    let ch = holder.add_param("ch", Type::U64, false, sp);
    let st = holder.add_local("st", Type::I32, false, sp);
    let b0 = holder.add_block();
    let b1 = holder.add_block();
    holder.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_inner), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b1, span: sp });
    holder.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(st), span: sp });
    let f_holder = m.add_function(holder);

    let mut sender = Function::new("sender", Type::I32, sp);
    let ch = sender.add_param("ch", Type::U64, false, sp);
    let rej = sender.add_local("rej", Type::U64, true, sp);
    let rej_r = sender.add_local("rej_r", ref_mut(Type::U64), false, sp);
    let rc = sender.add_local("rc", Type::I32, false, sp);
    let b0 = sender.add_block();
    let b1 = sender.add_block();
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
    sender.block_mut(b0).push(Statement::Assign { place: Place::local(rej_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp });
    sender.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_send),
        args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(42)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rej_r))],
        dst: Some(Place::local(rc)),
        next: b1,
        span: sp,
    });
    sender.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let f_sender = m.add_function(sender);

    let f_outer = add_scope_run(&mut m, "outer", vec![f_holder, f_sender], vec![]);
    let mut main = Function::new("main", Type::I32, sp);
    let ch = main.add_local("ch", Type::U64, false, sp);
    let st = main.add_local("st", Type::I32, false, sp);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_new), args: vec![Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(ch)), next: b1, span: sp });
    main.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(f_outer), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b2, span: sp });
    main.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(st), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid nested_starve module");

    let mut vm = Vm::with_config(&m, VmConfig { max_steps: 50_000, max_call_depth: 512 });
    let res = vm.call_by_name("main", vec![]);
    assert_eq!(res, Ok(Value::I32(0)), "nested spinning child must yield to outer sender, got {res:?}");
}

/// Bug probe D: When an outer scope traps and cancels a nested scope whose own
/// children never trapped, the nested child's `@on_cancel` handler MUST still run!
#[test]
fn outer_trap_runs_nested_scope_on_cancel_cleanup() {
    let sp = Span::synthetic();
    let mut m = Module::new("nested_cancel_cleanup");
    let (f_new, _, _, f_recv, _, _) = add_chan_stubs(&mut m);
    let (f_anew, f_aadd, f_aload) = add_atomic_stubs(&mut m);

    let mut on_cancel = Function::new("inner_cleanup", Type::Unit, sp);
    let _ctx = on_cancel.add_param("ctx", Type::U64, false, sp);
    let tmp = on_cancel.add_local("tmp", Type::U64, false, sp);
    let b0 = on_cancel.add_block();
    let b1 = on_cancel.add_block();
    // Atomic id = 2 (ch = 1).
    on_cancel.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_aadd),
        args: vec![Operand::Const(ConstValue::U64(2)), Operand::Const(ConstValue::U64(1))],
        dst: Some(Place::local(tmp)),
        next: b1,
        span: sp,
    });
    on_cancel.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp });
    let f_oc = m.add_function(on_cancel);

    let mut parked = Function::new("parked", Type::I32, sp);
    let ch = parked.add_param("ch", Type::U64, false, sp);
    let out = parked.add_local("out", Type::U64, true, sp);
    let out_r = parked.add_local("out_r", ref_mut(Type::U64), false, sp);
    let rc = parked.add_local("rc", Type::I32, false, sp);
    let b0 = parked.add_block();
    let b1 = parked.add_block();
    parked.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
    parked.block_mut(b0).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out) }, span: sp });
    parked.block_mut(b0).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_recv),
        args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(out_r))],
        dst: Some(Place::local(rc)),
        next: b1,
        span: sp,
    });
    parked.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let f_parked = m.add_function(parked);

    let f_inner = add_scope_run(&mut m, "inner", vec![f_parked], vec![f_oc]);

    let mut holder = Function::new("holder", Type::I32, sp);
    let ch = holder.add_param("ch", Type::U64, false, sp);
    let st = holder.add_local("st", Type::I32, false, sp);
    let b0 = holder.add_block();
    let b1 = holder.add_block();
    holder.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_inner), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b1, span: sp });
    holder.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(st), span: sp });
    let f_holder = m.add_function(holder);

    let mut fail = Function::new("fail", Type::I32, sp);
    let _ch = fail.add_param("ch", Type::U64, false, sp);
    let b0 = fail.add_block();
    fail.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(5)), span: sp });
    let f_fail = m.add_function(fail);

    let f_outer = add_scope_run(&mut m, "outer", vec![f_holder, f_fail], vec![]);
    let mut main = Function::new("main", Type::U64, sp);
    let ch = main.add_local("ch", Type::U64, false, sp);
    let cnt = main.add_local("cnt", Type::U64, false, sp);
    let st = main.add_local("st", Type::I32, false, sp);
    let out = main.add_local("out", Type::U64, false, sp);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    let b4 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_new), args: vec![Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(ch)), next: b1, span: sp });
    main.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(f_anew), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(cnt)), next: b2, span: sp });
    main.block_mut(b2).set_term(Terminator::Call { callee: Operand::FuncRef(f_outer), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b3, span: sp });
    main.block_mut(b3).set_term(Terminator::Call { callee: Operand::FuncRef(f_aload), args: vec![Operand::copy_local(cnt)], dst: Some(Place::local(out)), next: b4, span: sp });
    main.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid nested_cancel_cleanup module");

    let mut vm = Vm::new(&m);
    let res = vm.call_by_name("main", vec![]);
    assert_eq!(res, Ok(Value::U64(1)), "nested scope @on_cancel MUST run when cancelled by outer trap, got {res:?}");
}

/// Virtual time ordering (500s, 10s, 100s -> wakes 10s, 100s, 500s) with zero host sleep,
/// and early wakeup removes abandoned timer so clock does NOT jump.
#[test]
fn virtual_time_orders_deadlines_without_sleeping_and_disarms_on_early_wake() {
    let sp = Span::synthetic();
    let mut m = Module::new("virtual_clock_order");
    let (f_new, _, f_send, f_recv, _, _) = add_chan_stubs(&mut m);

    let make_dl_task = |m: &mut Module, name: &str, dl: u64, probe_name: &'static str| {
        let mut f = Function::new(name, Type::I32, sp);
        f.needs.insert("Probe");
        let ch = f.add_param("ch", Type::U64, false, sp);
        let out = f.add_local("out", Type::U64, true, sp);
        let out_r = f.add_local("out_r", ref_mut(Type::U64), false, sp);
        let rc = f.add_local("rc", Type::I32, false, sp);
        let b0 = f.add_block();
        let b1 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(f_recv),
            args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(dl)), Operand::Move(Place::local(out_r))],
            dst: Some(Place::local(rc)),
            next: b1,
            span: sp,
        });
        f.block_mut(b1).push(Statement::CapabilityCall {
            cap: "Probe".into(),
            method: probe_name.into(),
            args: vec![],
            dst: None,
            span: sp,
        });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
        m.add_function(f)
    };

    let t500 = make_dl_task(&mut m, "t500", 500_000_000_000, "d500");
    let t10 = make_dl_task(&mut m, "t10", 10_000_000_000, "d10");
    let t100 = make_dl_task(&mut m, "t100", 100_000_000_000, "d100");
    let f_scope = add_scope_run(&mut m, "scope", vec![t500, t10, t100], vec![]);

    let mut main = Function::new("main", Type::I32, sp);
    let ch = main.add_local("ch", Type::U64, false, sp);
    let st = main.add_local("st", Type::I32, false, sp);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_new), args: vec![Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(ch)), next: b1, span: sp });
    main.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(f_scope), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b2, span: sp });
    main.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(st), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid virtual_clock_order module");

    let (mut caps, state) = VirtualClockCaps::new(1_000);
    let start = Instant::now();
    let mut vm = Vm::new(&m);
    let res = vm.call_by_name_with_caps("main", vec![], &mut caps, None);
    let elapsed = start.elapsed();
    assert_eq!(res, Ok(Value::I32(0)));
    assert!(elapsed.as_millis() < 500, "virtual deadlines slept host thread: {elapsed:?}");
    let got: Vec<(String, u64)> = state.borrow().events.iter().map(|(_, n, t)| (n.clone(), *t)).collect();
    assert_eq!(
        got,
        vec![
            ("d10".into(), 10_000_000_000),
            ("d100".into(), 100_000_000_000),
            ("d500".into(), 500_000_000_000),
        ]
    );

    // Early wake test: waiter has 100s deadline, sender sends immediately -> clock stays at 1_000.
    let mut m2 = Module::new("early_wake");
    let (f_new2, _, f_send2, f_recv2, _, _) = add_chan_stubs(&mut m2);
    let mut w = Function::new("w", Type::I32, sp);
    let ch = w.add_param("ch", Type::U64, false, sp);
    let out = w.add_local("out", Type::U64, true, sp);
    let out_r = w.add_local("out_r", ref_mut(Type::U64), false, sp);
    let rc = w.add_local("rc", Type::I32, false, sp);
    let b0 = w.add_block();
    let b1 = w.add_block();
    w.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
    w.block_mut(b0).push(Statement::Assign { place: Place::local(out_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(out) }, span: sp });
    w.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_recv2), args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(100_000_000_000)), Operand::Move(Place::local(out_r))], dst: Some(Place::local(rc)), next: b1, span: sp });
    w.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let fw = m2.add_function(w);

    let mut s = Function::new("s", Type::I32, sp);
    let ch = s.add_param("ch", Type::U64, false, sp);
    let rej = s.add_local("rej", Type::U64, true, sp);
    let rej_r = s.add_local("rej_r", ref_mut(Type::U64), false, sp);
    let rc = s.add_local("rc", Type::I32, false, sp);
    let b0 = s.add_block();
    let b1 = s.add_block();
    s.block_mut(b0).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
    s.block_mut(b0).push(Statement::Assign { place: Place::local(rej_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp });
    s.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_send2), args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(7)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(rej_r))], dst: Some(Place::local(rc)), next: b1, span: sp });
    s.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let fs = m2.add_function(s);
    let fsc = add_scope_run(&mut m2, "scope", vec![fw, fs], vec![]);
    let mut main2 = Function::new("main", Type::I32, sp);
    let ch = main2.add_local("ch", Type::U64, false, sp);
    let st = main2.add_local("st", Type::I32, false, sp);
    let b0 = main2.add_block();
    let b1 = main2.add_block();
    let b2 = main2.add_block();
    main2.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_new2), args: vec![Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(ch)), next: b1, span: sp });
    main2.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(fsc), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b2, span: sp });
    main2.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(st), span: sp });
    let _ = m2.add_function(main2);
    verify_all(&mut m2).expect("valid early_wake");
    let _ = f_send;

    let (mut caps2, state2) = VirtualClockCaps::new(1_000);
    let mut vm2 = Vm::new(&m2);
    assert_eq!(vm2.call_by_name_with_caps("main", vec![], &mut caps2, None), Ok(Value::I32(0)));
    assert_eq!(state2.borrow().now_ns, 1_000, "early wakeup must disarm abandoned timer");
}

/// Lock FIFO ticket ordering + AB-BA deadlock detection + re-entrancy Panic(5).
#[test]
fn lock_fifo_reentrancy_and_abba_deadlock() {
    let sp = Span::synthetic();
    // 1. Re-entrant lock traps Panic(5).
    let mut m_re = Module::new("lock_reent");
    let (lnew, lacq, _lrel) = add_lock_stubs(&mut m_re);
    let mut main = Function::new("main", Type::I32, sp);
    let lk = main.add_local("lk", Type::U64, false, sp);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    let b3 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(lnew), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(lk)), next: b1, span: sp });
    main.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(lacq), args: vec![Operand::copy_local(lk)], dst: None, next: b2, span: sp });
    main.block_mut(b2).set_term(Terminator::Call { callee: Operand::FuncRef(lacq), args: vec![Operand::copy_local(lk)], dst: None, next: b3, span: sp });
    main.block_mut(b3).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let _ = m_re.add_function(main);
    verify_all(&mut m_re).expect("valid lock_reent");
    let mut vm_re = Vm::new(&m_re);
    let re_res = vm_re.call_by_name("main", vec![]);
    assert!(matches!(re_res, Err(VmError::Trap { code: TrapCode::Panic, .. })), "expected reentrant Panic, got {re_res:?}");

    // 2. Exercise the same lock cycle with either task arriving first.
    assert_abba_deadlock(true);
    assert_abba_deadlock(false);
}

fn assert_abba_deadlock(sender_first: bool) {
    let sp = Span::synthetic();
    let mut m_dl = Module::new("abba_deadlock");
    let (lnew, lacq, lrel) = add_lock_stubs(&mut m_dl);
    // A buffered send can complete before the receiver has even started.
    // Rendezvous requires both first locks to be held before either task proceeds.
    let (_, rendezvous, csend, crecv, _, _) = add_chan_stubs(&mut m_dl);
    let make_abba = |m: &mut Module, name: &str, first: u64, second: u64| {
        let mut f = Function::new(name, Type::I32, sp);
        let ch = f.add_param("ch", Type::U64, false, sp);
        let tmp = f.add_local("tmp", Type::U64, true, sp);
        let tmp_r = f.add_local("tmp_r", ref_mut(Type::U64), false, sp);
        let rc = f.add_local("rc", Type::I32, false, sp);
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b3 = f.add_block();
        let b4 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(tmp_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(tmp) }, span: sp });
        f.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(lacq), args: vec![Operand::Const(ConstValue::U64(first))], dst: None, next: b1, span: sp });
        // Synchronize so both tasks hold their first lock before requesting the second.
        if first == 2 {
            f.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(csend), args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(1)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(tmp_r))], dst: Some(Place::local(rc)), next: b2, span: sp });
        } else {
            f.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(crecv), args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Move(Place::local(tmp_r))], dst: Some(Place::local(rc)), next: b2, span: sp });
        }
        f.block_mut(b2).set_term(Terminator::Call { callee: Operand::FuncRef(lacq), args: vec![Operand::Const(ConstValue::U64(second))], dst: None, next: b3, span: sp });
        f.block_mut(b3).set_term(Terminator::Call { callee: Operand::FuncRef(lrel), args: vec![Operand::Const(ConstValue::U64(second))], dst: None, next: b4, span: sp });
        f.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
        m.add_function(f)
    };
    let ta = make_abba(&mut m_dl, "ta", 2, 3);
    let tb = make_abba(&mut m_dl, "tb", 3, 2);
    let tasks = if sender_first { vec![ta, tb] } else { vec![tb, ta] };
    let fsc = add_scope_run(&mut m_dl, "scope", tasks, vec![]);
    let mut main_dl = Function::new("main", Type::I32, sp);
    let ch = main_dl.add_local("ch", Type::U64, false, sp);
    let l1 = main_dl.add_local("l1", Type::U64, false, sp);
    let l2 = main_dl.add_local("l2", Type::U64, false, sp);
    let st = main_dl.add_local("st", Type::I32, false, sp);
    let b0 = main_dl.add_block();
    let b1 = main_dl.add_block();
    let b2 = main_dl.add_block();
    let b3 = main_dl.add_block();
    let b4 = main_dl.add_block();
    main_dl.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(rendezvous), args: vec![], dst: Some(Place::local(ch)), next: b1, span: sp });
    main_dl.block_mut(b1).set_term(Terminator::Call { callee: Operand::FuncRef(lnew), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(l1)), next: b2, span: sp });
    main_dl.block_mut(b2).set_term(Terminator::Call { callee: Operand::FuncRef(lnew), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(l2)), next: b3, span: sp });
    main_dl.block_mut(b3).set_term(Terminator::Call { callee: Operand::FuncRef(fsc), args: vec![Operand::copy_local(ch)], dst: Some(Place::local(st)), next: b4, span: sp });
    main_dl.block_mut(b4).set_term(Terminator::Return { value: Operand::copy_local(st), span: sp });
    let _ = m_dl.add_function(main_dl);
    verify_all(&mut m_dl).expect("valid abba_deadlock");
    let mut vm_dl = Vm::new(&m_dl);
    let dl_res = vm_dl.call_by_name("main", vec![]);
    assert!(
        matches!(&dl_res, Err(VmError::Trap { code: TrapCode::Panic, message, .. })
            if message.contains("deadlock")
                && message.contains("waiting on lock(2)")
                && message.contains("waiting on lock(3)")),
        "expected both lock waits in AB-BA trap (sender_first={sender_first}), got {dl_res:?}"
    );
}

/// Net.wait edge cases: buffered msg beats deadline=0, 60s virtual deadline returns TimeUp <500ms,
/// missing capability traps MissingCapability.
#[test]
fn net_wait_edge_cases_and_virtual_timeout() {
    let sp = Span::synthetic();
    let mut m = Module::new("net_wait_edges");
    let (f_new, _, f_send, _, _, _) = add_chan_stubs(&mut m);
    let (f_nw, vec_tid, tbl_id) = add_net_wait_stub(&mut m);

    let mut main = Function::new("main", Type::U32, sp);
    let dl = main.add_param("dl", Type::U64, false, sp);
    let send_first = main.add_param("send_first", Type::Bool, false, sp);
    let ch = main.add_local("ch", Type::U64, false, sp);
    let rej = main.add_local("rej", Type::U64, true, sp);
    let rej_r = main.add_local("rej_r", ref_mut(Type::U64), false, sp);
    let rc = main.add_local("rc", Type::I32, false, sp);
    let conns = main.add_local("conns", Type::Table(vec_tid), false, sp);
    let conns_r = main.add_local("conns_r", ref_immut(Type::Table(vec_tid)), false, sp);
    let os = main.add_local("os", Type::U64, true, sp);
    let os_r = main.add_local("os_r", ref_mut(Type::U64), false, sp);
    let or = main.add_local("or", Type::Table(vec_tid), true, sp);
    let or_r = main.add_local("or_r", ref_mut(Type::Table(vec_tid)), false, sp);
    let om = main.add_local("om", Type::U64, true, sp);
    let om_r = main.add_local("om_r", ref_mut(Type::U64), false, sp);
    let out = main.add_local("out", Type::U32, false, sp);
    let b0 = main.add_block();
    let b_branch = main.add_block();
    let b_send = main.add_block();
    let b_wait = main.add_block();
    let b_ret = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_new), args: vec![Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(ch)), next: b_branch, span: sp });
    main.block_mut(b_branch).set_term(Terminator::Branch { cond: Operand::copy_local(send_first), then_block: b_send, else_block: b_wait, span: sp });
    main.block_mut(b_send).push(Statement::Assign { place: Place::local(rej), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp });
    main.block_mut(b_send).push(Statement::Assign { place: Place::local(rej_r), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(rej) }, span: sp });
    main.block_mut(b_send).set_term(Terminator::Call { callee: Operand::FuncRef(f_send), args: vec![Operand::copy_local(ch), Operand::Const(ConstValue::U64(77)), Operand::Const(ConstValue::U64(0)), Operand::Move(Place::local(rej_r))], dst: Some(Place::local(rc)), next: b_wait, span: sp });
    for (p, r) in [
        (conns, Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }),
        (or, Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }),
        (os, Rvalue::Use(Operand::Const(ConstValue::U64(0)))),
        (om, Rvalue::Use(Operand::Const(ConstValue::U64(0)))),
        (conns_r, Rvalue::Borrow { mutable: false, place: Place::local(conns) }),
        (os_r, Rvalue::Borrow { mutable: true, place: Place::local(os) }),
        (or_r, Rvalue::Borrow { mutable: true, place: Place::local(or) }),
        (om_r, Rvalue::Borrow { mutable: true, place: Place::local(om) }),
    ] {
        main.block_mut(b_wait).push(Statement::Assign { place: Place::local(p), rvalue: r, span: sp });
    }
    main.block_mut(b_wait).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_nw),
        args: vec![Operand::Const(ConstValue::U64(0)), Operand::Move(Place::local(conns_r)), Operand::copy_local(ch), Operand::copy_local(dl), Operand::Move(Place::local(os_r)), Operand::Move(Place::local(or_r)), Operand::Move(Place::local(om_r))],
        dst: Some(Place::local(out)),
        next: b_ret,
        span: sp,
    });
    main.block_mut(b_ret).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid net_wait_edges");

    // 1. Buffered item beats deadline = 0 -> Message (2).
    let (mut caps, _) = VirtualClockCaps::new(100);
    let mut vm = Vm::new(&m);
    assert_eq!(
        vm.call_by_name_with_caps("main", vec![Value::U64(0), Value::Bool(true)], &mut caps, None),
        Ok(Value::U32(2))
    );

    // 2. 60s virtual deadline returns TimeUp (3) in <500ms.
    let (mut caps2, st2) = VirtualClockCaps::new(100);
    let mut vm2 = Vm::new(&m);
    let t0 = Instant::now();
    let res = vm2.call_by_name_with_caps("main", vec![Value::U64(60_000_000_100), Value::Bool(false)], &mut caps2, None);
    assert_eq!(res, Ok(Value::U32(3)));
    assert!(t0.elapsed().as_millis() < 500, "Net.wait slept host thread");
    assert_eq!(st2.borrow().now_ns, 60_000_000_100);
}

/// Seeded replay determinism, distinct seed exploration, and corrupted history rejection.
#[test]
fn seeded_schedule_replays_deterministically_and_rejects_mismatch() {
    let sp = Span::synthetic();
    let mut m = Module::new("seed_replay");
    let make_probe = |m: &mut Module, name: &'static str| {
        let mut f = Function::new(name, Type::I32, sp);
        f.needs.insert("Probe");
        let _ctx = f.add_param("ctx", Type::U64, false, sp);
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::CapabilityCall { cap: "Probe".into(), method: name.into(), args: vec![], dst: None, span: sp });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
        m.add_function(f)
    };
    let ts = vec![
        make_probe(&mut m, "a"),
        make_probe(&mut m, "b"),
        make_probe(&mut m, "c"),
        make_probe(&mut m, "d"),
    ];
    let fsc = add_scope_run(&mut m, "scope", ts, vec![]);
    let mut main = Function::new("main", Type::I32, sp);
    let st = main.add_local("st", Type::I32, false, sp);
    let b0 = main.add_block();
    let b1 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(fsc), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(st)), next: b1, span: sp });
    main.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(st), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid seed_replay");

    let run = |sched: &mut TaskSchedule| {
        let (mut caps, st) = VirtualClockCaps::new(0);
        let mut vm = Vm::new(&m);
        let r = vm.call_scheduled_with_caps("main", vec![], sched, &mut caps, None);
        let ev = st.borrow().events.iter().map(|(_, n, _)| n.clone()).collect::<Vec<_>>();
        (r, ev, sched.history().to_vec())
    };

    let mut s1 = TaskSchedule::seeded(12345);
    let (r1, ev1, h1) = run(&mut s1);
    assert_eq!(r1, Ok(Value::I32(0)));
    let (r2, ev2, h2) = run(&mut s1);
    assert_eq!(r2, Ok(Value::I32(0)));
    assert_eq!(ev1, ev2);
    assert_eq!(h1, h2);

    let mut s_from_hist = TaskSchedule::from_history(h1.clone());
    let (_, ev3, _) = run(&mut s_from_hist);
    assert_eq!(ev1, ev3);

    // Distinct seeds should produce >1 distinct permutation.
    let mut orders = std::collections::BTreeSet::new();
    for seed in 0..32u64 {
        let mut s = TaskSchedule::seeded(seed);
        let (_, ev, _) = run(&mut s);
        orders.insert(ev);
    }
    assert!(orders.len() > 1, "seeded schedules produced only one order: {orders:?}");

    // Mismatched history must fail loudly.
    let mut bad = TaskSchedule::from_history(vec![(99, 0)]);
    let (r_bad, _, _) = run(&mut bad);
    assert!(matches!(r_bad, Err(VmError::Runtime(_))), "expected replay mismatch error, got {r_bad:?}");
}

/// Bug probe J: Measure real reported bytes for `Socket` wait with a large byte-array
/// write buffer in `call_args` (checks whether `approx_heap_bytes` undercounts payload arrays!).
#[test]
fn socket_wait_bytes_report_and_large_write_buffer_accounting() {
    let sp = Span::synthetic();
    let mut m = Module::new("socket_bytes");
    let res_eid = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "IoRes".into(),
        variants: vec![
            VariantDef { name: "Ok".into(), payload: vec![Type::U64], span: sp },
            VariantDef { name: "Err".into(), payload: vec![Type::U32], span: sp },
        ],
        is_copy: true,
        span: sp,
    });
    let mut main = Function::new("main", Type::I32, sp);
    main.needs.insert("Net");
    let arr = main.add_local("arr", Type::Array(Box::new(Type::U32), 64), false, sp);
    let dst = main.add_local("dst", Type::Enum(res_eid), false, sp);
    let b0 = main.add_block();
    main.block_mut(b0).push(Statement::Assign {
        place: Place::local(arr),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::U32),
            operands: vec![Operand::Const(ConstValue::U32(65)); 64],
        },
        span: sp,
    });
    // Force scheduler creation via single-child TaskScopeRun so `exec_capability_call_stmt` parks.
    let mut child = Function::new("child", Type::I32, sp);
    child.needs.insert("Net");
    let _ctx = child.add_param("ctx", Type::U64, false, sp);
    let c_arr = child.add_local("arr", Type::Array(Box::new(Type::U32), 64), false, sp);
    let c_dst = child.add_local("dst", Type::Enum(res_eid), false, sp);
    let cb0 = child.add_block();
    child.block_mut(cb0).push(Statement::Assign {
        place: Place::local(c_arr),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::U32),
            operands: vec![Operand::Const(ConstValue::U32(65)); 64],
        },
        span: sp,
    });
    child.block_mut(cb0).push(Statement::CapabilityCall {
        cap: "Net".into(),
        method: "tcpstream_write".into(),
        args: vec![
            Operand::Const(ConstValue::U64(1)),
            Operand::copy_local(c_arr),
            Operand::Const(ConstValue::U64(1_000_000_000)),
        ],
        dst: Some(Place::local(c_dst)),
        span: sp,
    });
    child.block_mut(cb0).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp });
    let f_child = m.add_function(child);
    let f_scope = add_scope_run(&mut m, "scope", vec![f_child], vec![]);

    let _ = arr;
    let _ = dst;
    let st = main.add_local("st", Type::I32, false, sp);
    let b1 = main.add_block();
    main.block_mut(b0).stmts.clear();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_scope), args: vec![Operand::Const(ConstValue::U64(0))], dst: Some(Place::local(st)), next: b1, span: sp });
    main.block_mut(b1).set_term(Terminator::Return { value: Operand::copy_local(st), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid socket_bytes");

    let state = Rc::new(RefCell::new(VirtualClockState::default()));
    let mut caps = MockSocketCaps { state: Rc::clone(&state), allow_net: true, write_payload_len: 64 };
    let mut vm = Vm::new(&m);
    let r = vm.call_by_name_with_caps("main", vec![], &mut caps, None);
    assert_eq!(r, Ok(Value::I32(0)));
    let report = vm.parked_wait_bytes();
    let sock_b = report.bytes_for(ParkedWaitKind::Socket);
    let min_expected_both_copies = 2 * 64 * std::mem::size_of::<Value>();
    println!("socket_bytes report={sock_b} min_expected_both_copies={min_expected_both_copies} value_size={}", std::mem::size_of::<Value>());
    assert!(
        sock_b >= min_expected_both_copies,
        "Socket parked byte report ({sock_b} B) undercounts live 64-element write buffer in call_args + frame ({min_expected_both_copies} B)"
    );
    let _ = NullCapabilities;
}

/// Check real `ParkedWaitKind::Socket` with `allow_net = false` traps MissingCapability.
#[test]
fn net_wait_missing_capability_traps() {
    let sp = Span::synthetic();
    let mut m = Module::new("net_wait_nocap");
    let (f_new, _, _, _, _, _) = add_chan_stubs(&mut m);
    let (f_nw, vec_tid, tbl_id) = add_net_wait_stub(&mut m);
    let mut main = Function::new("main", Type::U32, sp);
    let ch = main.add_local("ch", Type::U64, false, sp);
    let conns = main.add_local("conns", Type::Table(vec_tid), false, sp);
    let conns_r = main.add_local("conns_r", ref_immut(Type::Table(vec_tid)), false, sp);
    let os = main.add_local("os", Type::U64, true, sp);
    let os_r = main.add_local("os_r", ref_mut(Type::U64), false, sp);
    let or = main.add_local("or", Type::Table(vec_tid), true, sp);
    let or_r = main.add_local("or_r", ref_mut(Type::Table(vec_tid)), false, sp);
    let om = main.add_local("om", Type::U64, true, sp);
    let om_r = main.add_local("om_r", ref_mut(Type::U64), false, sp);
    let out = main.add_local("out", Type::U32, false, sp);
    let b0 = main.add_block();
    let b1 = main.add_block();
    let b2 = main.add_block();
    main.block_mut(b0).set_term(Terminator::Call { callee: Operand::FuncRef(f_new), args: vec![Operand::Const(ConstValue::U64(1))], dst: Some(Place::local(ch)), next: b1, span: sp });
    for (p, r) in [
        (conns, Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }),
        (or, Rvalue::TableNew { table_id: tbl_id, capacity: Operand::Const(ConstValue::U32(0)) }),
        (os, Rvalue::Use(Operand::Const(ConstValue::U64(0)))),
        (om, Rvalue::Use(Operand::Const(ConstValue::U64(0)))),
        (conns_r, Rvalue::Borrow { mutable: false, place: Place::local(conns) }),
        (os_r, Rvalue::Borrow { mutable: true, place: Place::local(os) }),
        (or_r, Rvalue::Borrow { mutable: true, place: Place::local(or) }),
        (om_r, Rvalue::Borrow { mutable: true, place: Place::local(om) }),
    ] {
        main.block_mut(b1).push(Statement::Assign { place: Place::local(p), rvalue: r, span: sp });
    }
    main.block_mut(b1).set_term(Terminator::Call {
        callee: Operand::FuncRef(f_nw),
        args: vec![Operand::Const(ConstValue::U64(999)), Operand::Move(Place::local(conns_r)), Operand::copy_local(ch), Operand::Const(ConstValue::U64(100)), Operand::Move(Place::local(os_r)), Operand::Move(Place::local(or_r)), Operand::Move(Place::local(om_r))],
        dst: Some(Place::local(out)),
        next: b2,
        span: sp,
    });
    main.block_mut(b2).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp });
    let _ = m.add_function(main);
    verify_all(&mut m).expect("valid net_wait_nocap");

    let mut vm = Vm::new(&m);
    let res = vm.call_by_name_with_caps("main", vec![], &mut NullCapabilities, None);
    assert!(matches!(res, Err(VmError::Trap { code: TrapCode::MissingCapability, .. })), "expected MissingCapability, got {res:?}");
}
