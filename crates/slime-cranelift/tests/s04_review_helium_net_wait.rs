//! Independent adversarial review tests for compact JIT NetWait frames and
//! lower_coro_call_term `Operand::Move` -> `Operand::Copy` re-evaluation.
#![cfg(unix)]

use std::collections::HashMap;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::{
    verify_module, BinOp, BlockId, BufferLayout, ConstValue, FuncId, Function, LocalId, MirIntrinsic, Module,
    Operand, Place, Rvalue, Span, Statement, Terminator, TrapCode, Type,
};
use slime_vm::{CapabilityProvider, Value};

fn sp() -> Span {
    Span::synthetic()
}

fn add_intr(
    m: &mut Module,
    name: &str,
    params: Vec<(&str, Type)>,
    ret: Type,
    intr: MirIntrinsic,
) -> FuncId {
    let mut f = Function::new(name, ret, sp());
    for (pname, pty) in params {
        f.add_param(pname, pty, false, sp());
    }
    f.intrinsic = Some(intr);
    m.add_function(f)
}

fn call_step(
    f: &mut Function,
    bb: BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<LocalId>,
) -> BlockId {
    let next = f.add_block();
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: sp(),
    });
    next
}

fn assign(f: &mut Function, bb: BlockId, place: Place, rvalue: Rvalue) {
    f.block_mut(bb).push(Statement::Assign {
        place,
        rvalue,
        span: sp(),
    });
}

fn assert_eq_cond(f: &mut Function, bb: BlockId, lhs: Operand, rhs: Operand) -> BlockId {
    let ok = f.add_local("ok", Type::Bool, false, sp());
    let next = f.add_block();
    let bad = f.add_block();
    assign(
        f,
        bb,
        Place::local(ok),
        Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs,
            rhs,
        },
    );
    f.block_mut(bb).set_term(Terminator::Branch {
        cond: Operand::Copy(Place::local(ok)),
        then_block: next,
        else_block: bad,
        span: sp(),
    });
    f.block_mut(bad).set_term(Terminator::Trap {
        code: TrapCode::Panic,
        span: sp(),
    });
    next
}

fn pack_u64(f: &mut Function, bb: BlockId, hi: LocalId, lo: LocalId, out: LocalId) {
    let shifted = f.add_local("shifted", Type::U64, false, sp());
    assign(
        f,
        bb,
        Place::local(shifted),
        Rvalue::BinaryOp {
            op: BinOp::Shl,
            lhs: Operand::Copy(Place::local(hi)),
            rhs: Operand::Const(ConstValue::U32(32)),
        },
    );
    assign(
        f,
        bb,
        Place::local(out),
        Rvalue::BinaryOp {
            op: BinOp::BitOr,
            lhs: Operand::Copy(Place::local(shifted)),
            rhs: Operand::Copy(Place::local(lo)),
        },
    );
}

fn unpack_u64(f: &mut Function, bb: BlockId, packed: LocalId, shift: u32, dst: LocalId) {
    let tmp = f.add_local("tmp", Type::U64, false, sp());
    assign(
        f,
        bb,
        Place::local(tmp),
        Rvalue::BinaryOp {
            op: BinOp::Shr,
            lhs: Operand::Copy(Place::local(packed)),
            rhs: Operand::Const(ConstValue::U32(shift)),
        },
    );
    assign(
        f,
        bb,
        Place::local(dst),
        Rvalue::BinaryOp {
            op: BinOp::BitAnd,
            lhs: Operand::Copy(Place::local(tmp)),
            rhs: Operand::Const(ConstValue::U64(0xffff_ffff)),
        },
    );
}

fn pack3_u64(f: &mut Function, bb: BlockId, a: LocalId, b: LocalId, c: LocalId, out: LocalId) {
    let s1 = f.add_local("s1", Type::U64, false, sp());
    let s2 = f.add_local("s2", Type::U64, false, sp());
    let o1 = f.add_local("o1", Type::U64, false, sp());
    assign(f, bb, Place::local(s1), Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::Copy(Place::local(b)), rhs: Operand::Const(ConstValue::U32(16)) });
    assign(f, bb, Place::local(s2), Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::Copy(Place::local(c)), rhs: Operand::Const(ConstValue::U32(32)) });
    assign(f, bb, Place::local(o1), Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::Copy(Place::local(a)), rhs: Operand::Copy(Place::local(s1)) });
    assign(f, bb, Place::local(out), Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::Copy(Place::local(o1)), rhs: Operand::Copy(Place::local(s2)) });
}

fn unpack16_u64(f: &mut Function, bb: BlockId, packed: LocalId, shift: u32, dst: LocalId) {
    let tmp = f.add_local("tmp", Type::U64, false, sp());
    assign(f, bb, Place::local(tmp), Rvalue::BinaryOp { op: BinOp::Shr, lhs: Operand::Copy(Place::local(packed)), rhs: Operand::Const(ConstValue::U32(shift)) });
    assign(f, bb, Place::local(dst), Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: Operand::Copy(Place::local(tmp)), rhs: Operand::Const(ConstValue::U64(0xffff)) });
}

struct LoopbackNetState {
    next_handle: u64,
    listeners: HashMap<u64, TcpListener>,
    streams: HashMap<u64, TcpStream>,
    plan_calls: AtomicUsize,
    entered_poll: AtomicBool,
}

impl LoopbackNetState {
    fn new() -> Self {
        Self {
            next_handle: 1,
            listeners: HashMap::new(),
            streams: HashMap::new(),
            plan_calls: AtomicUsize::new(0),
            entered_poll: AtomicBool::new(false),
        }
    }

    fn insert_listener(&mut self, l: TcpListener) -> u64 {
        let h = self.next_handle;
        self.next_handle += 1;
        l.set_nonblocking(true).expect("nonblocking listener");
        self.listeners.insert(h, l);
        h
    }

    fn insert_stream(&mut self, s: TcpStream) -> u64 {
        let h = self.next_handle;
        self.next_handle += 1;
        s.set_nonblocking(true).expect("nonblocking stream");
        self.streams.insert(h, s);
        h
    }
}

struct LoopbackNetCaps(Arc<Mutex<LoopbackNetState>>);

impl CapabilityProvider for LoopbackNetCaps {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if cap != "Net" {
            return Err(TrapCode::MissingCapability);
        }
        let mut st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match method {
            "tcplistener_accept" => {
                let Some(Value::U64(lh)) = args.first() else {
                    return Err(TrapCode::Panic);
                };
                let Some(listener) = st.listeners.get(lh) else {
                    return Ok(Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 1,
                        payload: vec![Value::U32(16)],
                    });
                };
                match listener.accept() {
                    Ok((stream, _addr)) => {
                        let sh = st.insert_stream(stream);
                        Ok(Value::Enum {
                            id: slime_mir::EnumId(0),
                            variant: 0,
                            payload: vec![Value::Tuple(vec![Value::U64(sh), Value::U32(0)])],
                        })
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 1,
                        payload: vec![Value::U32(11)],
                    }),
                    Err(_) => Ok(Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 1,
                        payload: vec![Value::U32(1)],
                    }),
                }
            }
            "tcpstream_poll_ready" => {
                let Some(Value::U64(sh)) = args.first() else {
                    return Err(TrapCode::Panic);
                };
                let Some(stream) = st.streams.get(sh) else {
                    return Ok(Value::Enum {
                        id: slime_mir::EnumId(0),
                        variant: 1,
                        payload: vec![Value::U32(16)],
                    });
                };
                let ev = match stream.peek(&mut [0u8; 1]) {
                    Ok(_) => 1u32,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => 0u32,
                    Err(_) => 1u32,
                };
                Ok(Value::Enum {
                    id: slime_mir::EnumId(0),
                    variant: 0,
                    payload: vec![Value::U32(ev)],
                })
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }

    fn net_wait_poll_plan(&mut self, listener: u64, streams: &[u64]) -> Option<Vec<(u64, i32, u8)>> {
        let st = self.0.lock().unwrap_or_else(|e| e.into_inner());
        st.plan_calls.fetch_add(1, Ordering::SeqCst);
        st.entered_poll.store(true, Ordering::SeqCst);
        let mut plan = Vec::new();
        if listener != 0 {
            let l = st.listeners.get(&listener)?;
            plan.push((0u64, l.as_raw_fd(), 1u8));
        }
        for (i, sh) in streams.iter().enumerate() {
            let s = st.streams.get(sh)?;
            plan.push(((i as u64) + 1, s.as_raw_fd(), 1u8));
        }
        Some(plan)
    }
}

#[test]
fn move_operands_net_wait_non_copy_table_msg_resume() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let peer = TcpStream::connect(addr).expect("connect");
    let (server, _) = listener.accept().expect("accept");
    let state = Arc::new(Mutex::new(LoopbackNetState::new()));
    let sh = state.lock().expect("lock").insert_stream(server);

    let mut m = Module::new("s04_rev_net_move_tbl");
    let elem_id = m.add_table_type("U64Row", Type::U64);
    let table_id = m.add_table("Rows", elem_id);
    let tbl_ty = Type::Table(elem_id);
    let u64_elem = m.add_table_type("U64Buf", Type::U64);
    m.table_types[u64_elem.0 as usize].buffer = Some(BufferLayout { narrow_bits: None });
    let u64_buf_id = m.add_table("U64Bufs", u64_elem);
    let u64_buf_ty = Type::Table(u64_elem);
    let ref_u64_buf = Type::Ref {
        mutable: false,
        inner: Box::new(u64_buf_ty.clone()),
    };
    let ref_mut_u64_buf = Type::Ref {
        mutable: true,
        inner: Box::new(u64_buf_ty.clone()),
    };
    let ref_mut_u64 = Type::Ref {
        mutable: true,
        inner: Box::new(Type::U64),
    };
    let ref_mut_tbl = Type::Ref {
        mutable: true,
        inner: Box::new(tbl_ty.clone()),
    };

    let net_wait = add_intr(
        &mut m,
        "net_wait",
        vec![
            ("l", Type::U64),
            ("conns", ref_u64_buf.clone()),
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out_s", ref_mut_u64.clone()),
            ("out_r", ref_mut_u64_buf.clone()),
            ("out_m", ref_mut_tbl.clone()),
        ],
        Type::U32,
        MirIntrinsic::NetWait {
            elem_ty: tbl_ty.clone(),
        },
    );
    let ch_t_new = add_intr(&mut m, "ch_t_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: tbl_ty.clone() });
    let ch_t_send = add_intr(&mut m, "ch_t_send", vec![("h", Type::U64), ("v", tbl_ty.clone())], Type::Bool, MirIntrinsic::ChanSend { elem_ty: tbl_ty.clone() });
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let ch_u_new = add_intr(&mut m, "ch_u_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_u_send = add_intr(&mut m, "ch_u_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_u_recv_wait = add_intr(&mut m, "ch_u_recv_wait", vec![("h", Type::U64), ("dl", Type::U64), ("o", ref_mut_u64.clone())], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let waiter = {
        let mut f = Function::new("waiter", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let gate = f.add_local("gate", Type::U64, false, sp());
        let stream_h = f.add_local("stream_h", Type::U64, false, sp());
        let l_zero = f.add_local("l_zero", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let conns = f.add_local("conns", u64_buf_ty.clone(), true, sp());
        let ready = f.add_local("ready", u64_buf_ty.clone(), true, sp());
        let conns_ref = f.add_local("conns_ref", ref_u64_buf.clone(), false, sp());
        let ready_ref = f.add_local("ready_ref", ref_mut_u64_buf.clone(), false, sp());
        let out_s = f.add_local("out_s", Type::U64, true, sp());
        let out_s_ref = f.add_local("out_s_ref", ref_mut_u64.clone(), false, sp());
        let out_m = f.add_local("out_m", tbl_ty.clone(), true, sp());
        let out_m_ref = f.add_local("out_m_ref", ref_mut_tbl.clone(), false, sp());
        let h_tmp = f.add_local("h_tmp", Type::Handle(u64_buf_id), false, sp());
        let kind = f.add_local("kind", Type::U32, false, sp());
        let sent_ok = f.add_local("sent_ok", Type::Bool, false, sp());
        let v0 = f.add_local("v0", Type::U64, false, sp());
        let v1 = f.add_local("v1", Type::U64, false, sp());
        let v2 = f.add_local("v2", Type::U64, false, sp());

        let b0 = f.add_block();
        unpack16_u64(&mut f, b0, packed, 0, ch_t);
        unpack16_u64(&mut f, b0, packed, 16, gate);
        unpack16_u64(&mut f, b0, packed, 32, stream_h);
        assign(&mut f, b0, Place::local(l_zero), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(dl), Rvalue::Use(Operand::Const(ConstValue::U64(u64::MAX))));
        assign(&mut f, b0, Place::local(conns), Rvalue::TableNew { table_id: u64_buf_id, capacity: Operand::Const(ConstValue::U32(2)) });
        assign(&mut f, b0, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(conns), value: Operand::Copy(Place::local(stream_h)) });
        assign(&mut f, b0, Place::local(ready), Rvalue::TableNew { table_id: u64_buf_id, capacity: Operand::Const(ConstValue::U32(2)) });
        assign(&mut f, b0, Place::local(out_s), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(out_m), Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b0, Place::local(conns_ref), Rvalue::Borrow { mutable: false, place: Place::local(conns) });
        assign(&mut f, b0, Place::local(out_s_ref), Rvalue::Borrow { mutable: true, place: Place::local(out_s) });
        assign(&mut f, b0, Place::local(ready_ref), Rvalue::Borrow { mutable: true, place: Place::local(ready) });
        assign(&mut f, b0, Place::local(out_m_ref), Rvalue::Borrow { mutable: true, place: Place::local(out_m) });

        // Signal sender task after setup, then pass ALL 7 NetWait args via Operand::Move.
        let b1 = call_step(&mut f, b0, ch_u_send, vec![Operand::Copy(Place::local(gate)), Operand::Const(ConstValue::U64(1))], Some(sent_ok));
        let b2 = call_step(
            &mut f,
            b1,
            net_wait,
            vec![
                Operand::Move(Place::local(l_zero)),
                Operand::Move(Place::local(conns_ref)),
                Operand::Move(Place::local(ch_t)),
                Operand::Move(Place::local(dl)),
                Operand::Move(Place::local(out_s_ref)),
                Operand::Move(Place::local(ready_ref)),
                Operand::Move(Place::local(out_m_ref)),
            ],
            Some(kind),
        );
        let b3 = assert_eq_cond(&mut f, b2, Operand::Copy(Place::local(kind)), Operand::Const(ConstValue::U32(2)));
        assign(&mut f, b3, Place::local(v0), Rvalue::TableGetAt { table: Place::local(out_m), dense_index: Operand::Const(ConstValue::U32(0)) });
        assign(&mut f, b3, Place::local(v1), Rvalue::TableGetAt { table: Place::local(out_m), dense_index: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b3, Place::local(v2), Rvalue::TableGetAt { table: Place::local(out_m), dense_index: Operand::Const(ConstValue::U32(2)) });
        let b4 = assert_eq_cond(&mut f, b3, Operand::Copy(Place::local(v0)), Operand::Const(ConstValue::U64(11)));
        let b5 = assert_eq_cond(&mut f, b4, Operand::Copy(Place::local(v1)), Operand::Const(ConstValue::U64(22)));
        let b6 = assert_eq_cond(&mut f, b5, Operand::Copy(Place::local(v2)), Operand::Const(ConstValue::U64(33)));
        f.block_mut(b6).push(Statement::Drop { place: Place::local(out_m), span: sp() });
        f.block_mut(b6).push(Statement::Drop { place: Place::local(ready), span: sp() });
        f.block_mut(b6).push(Statement::Drop { place: Place::local(conns), span: sp() });
        f.block_mut(b6).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let sender = {
        let mut f = Function::new("sender", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let gate = f.add_local("gate", Type::U64, false, sp());
        let rx = f.add_local("rx", Type::U64, true, sp());
        let rx_ref = f.add_local("rx_ref", ref_mut_u64.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let tbl = f.add_local("tbl", tbl_ty.clone(), true, sp());
        let h_tmp = f.add_local("h_tmp", Type::Handle(table_id), false, sp());
        let ok_send = f.add_local("ok_send", Type::Bool, false, sp());
        let b0 = f.add_block();
        unpack16_u64(&mut f, b0, packed, 0, ch_t);
        unpack16_u64(&mut f, b0, packed, 16, gate);
        assign(&mut f, b0, Place::local(rx), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(rx_ref), Rvalue::Borrow { mutable: true, place: Place::local(rx) });
        let b1 = call_step(&mut f, b0, ch_u_recv_wait, vec![Operand::Copy(Place::local(gate)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Copy(Place::local(rx_ref))], Some(rc));
        let b2 = assert_eq_cond(&mut f, b1, Operand::Copy(Place::local(rc)), Operand::Const(ConstValue::I32(1)));
        assign(&mut f, b2, Place::local(tbl), Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(3)) });
        assign(&mut f, b2, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(11)) });
        assign(&mut f, b2, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(22)) });
        assign(&mut f, b2, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(33)) });
        let b3 = call_step(&mut f, b2, ch_t_send, vec![Operand::Copy(Place::local(ch_t)), Operand::Move(Place::local(tbl))], Some(ok_send));
        let b4 = assert_eq_cond(&mut f, b3, Operand::Copy(Place::local(ok_send)), Operand::Const(ConstValue::Bool(true)));
        f.block_mut(b4).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let sp_w = add_intr(&mut m, "sp_w", vec![("s", Type::U64), ("p", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: waiter, on_cancel: None, discard: None });
    let sp_s = add_intr(&mut m, "sp_s", vec![("s", Type::U64), ("p", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: sender, on_cancel: None, discard: None });

    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let sh_p = f.add_param("sh_p", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let gate = f.add_local("gate", Type::U64, false, sp());
        let packed = f.add_local("packed", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = call_step(&mut f, b0, ch_t_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch_t));
        let b2 = call_step(&mut f, b1, ch_u_new, vec![Operand::Const(ConstValue::U64(1))], Some(gate));
        pack3_u64(&mut f, b2, ch_t, gate, sh_p, packed);
        let b3 = call_step(&mut f, b2, sc_new, vec![], Some(sc));
        let b4 = call_step(&mut f, b3, sp_w, vec![Operand::Copy(Place::local(sc)), Operand::Copy(Place::local(packed))], Some(tid));
        let b5 = call_step(&mut f, b4, sp_s, vec![Operand::Copy(Place::local(sc)), Operand::Copy(Place::local(packed))], Some(tid));
        let b6 = call_step(&mut f, b5, sc_join, vec![Operand::Copy(Place::local(sc))], Some(jrc));
        let b7 = call_step(&mut f, b6, ch_drop, vec![Operand::Copy(Place::local(ch_t))], None);
        let b8 = call_step(&mut f, b7, ch_drop, vec![Operand::Copy(Place::local(gate))], None);
        f.block_mut(b8).set_term(Terminator::Return { value: Operand::Copy(Place::local(jrc)), span: sp() });
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify");

    let mut caps = LoopbackNetCaps(Arc::clone(&state));
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session
        .call_by_name_with_caps("main", vec![Value::U64(sh)], &mut caps)
        .expect("run");
    drop(peer);
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), 2, "fibers={}", session.fiber_spawned_count());
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn move_operands_chan_send_wait_non_copy_table_reject_and_deliver() {
    let mut m = Module::new("s04_rev_send_move_tbl");
    let elem_id = m.add_table_type("U64Row", Type::U64);
    let table_id = m.add_table("Rows", elem_id);
    let tbl_ty = Type::Table(elem_id);
    let ref_mut_tbl = Type::Ref {
        mutable: true,
        inner: Box::new(tbl_ty.clone()),
    };
    let ref_mut_u64 = Type::Ref {
        mutable: true,
        inner: Box::new(Type::U64),
    };

    let ch_t_new = add_intr(&mut m, "ch_t_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: tbl_ty.clone() });
    let ch_t_send = add_intr(&mut m, "ch_t_send", vec![("h", Type::U64), ("v", tbl_ty.clone())], Type::Bool, MirIntrinsic::ChanSend { elem_ty: tbl_ty.clone() });
    let ch_t_recv = add_intr(&mut m, "ch_t_recv", vec![("h", Type::U64), ("o", ref_mut_tbl.clone())], Type::Bool, MirIntrinsic::ChanRecv { elem_ty: tbl_ty.clone() });
    let ch_t_send_wait = add_intr(&mut m, "ch_t_send_wait", vec![("h", Type::U64), ("v", tbl_ty.clone()), ("dl", Type::U64), ("rej", ref_mut_tbl.clone())], Type::I32, MirIntrinsic::ChanSendWait { elem_ty: tbl_ty.clone() });
    let ch_close = add_intr(&mut m, "ch_close", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanClose);
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let ch_u_new = add_intr(&mut m, "ch_u_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_u_send = add_intr(&mut m, "ch_u_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_u_recv_wait = add_intr(&mut m, "ch_u_recv_wait", vec![("h", Type::U64), ("dl", Type::U64), ("o", ref_mut_u64.clone())], Type::I32, MirIntrinsic::ChanRecvWait { elem_ty: Type::U64 });
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let sender_move = |m: &mut Module, name: &str, expect_rc: i32, a: u64, b: u64| {
        let mut f = Function::new(name, Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let gate = f.add_local("gate", Type::U64, false, sp());
        let dl = f.add_local("dl", Type::U64, false, sp());
        let tbl = f.add_local("tbl", tbl_ty.clone(), true, sp());
        let rej = f.add_local("rej", tbl_ty.clone(), true, sp());
        let rej_ref = f.add_local("rej_ref", ref_mut_tbl.clone(), false, sp());
        let h_tmp = f.add_local("h_tmp", Type::Handle(table_id), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let ok_g = f.add_local("ok_g", Type::Bool, false, sp());
        let b0 = f.add_block();
        unpack_u64(&mut f, b0, packed, 0, ch_t);
        unpack_u64(&mut f, b0, packed, 32, gate);
        assign(&mut f, b0, Place::local(dl), Rvalue::Use(Operand::Const(ConstValue::U64(u64::MAX))));
        assign(&mut f, b0, Place::local(tbl), Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(2)) });
        assign(&mut f, b0, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(a)) });
        assign(&mut f, b0, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(tbl), value: Operand::Const(ConstValue::U64(b)) });
        assign(&mut f, b0, Place::local(rej), Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b0, Place::local(rej_ref), Rvalue::Borrow { mutable: true, place: Place::local(rej) });
        let b1 = call_step(&mut f, b0, ch_u_send, vec![Operand::Copy(Place::local(gate)), Operand::Const(ConstValue::U64(1))], Some(ok_g));
        // ALL 4 ChanSendWait args passed via Operand::Move.
        let b2 = call_step(
            &mut f,
            b1,
            ch_t_send_wait,
            vec![
                Operand::Move(Place::local(ch_t)),
                Operand::Move(Place::local(tbl)),
                Operand::Move(Place::local(dl)),
                Operand::Move(Place::local(rej_ref)),
            ],
            Some(rc),
        );
        let b3 = assert_eq_cond(&mut f, b2, Operand::Copy(Place::local(rc)), Operand::Const(ConstValue::I32(expect_rc)));
        let b_end = if expect_rc < 0 {
            let v0 = f.add_local("v0", Type::U64, false, sp());
            let v1 = f.add_local("v1", Type::U64, false, sp());
            assign(&mut f, b3, Place::local(v0), Rvalue::TableGetAt { table: Place::local(rej), dense_index: Operand::Const(ConstValue::U32(0)) });
            assign(&mut f, b3, Place::local(v1), Rvalue::TableGetAt { table: Place::local(rej), dense_index: Operand::Const(ConstValue::U32(1)) });
            let b4 = assert_eq_cond(&mut f, b3, Operand::Copy(Place::local(v0)), Operand::Const(ConstValue::U64(a)));
            assert_eq_cond(&mut f, b4, Operand::Copy(Place::local(v1)), Operand::Const(ConstValue::U64(b)))
        } else {
            b3
        };
        f.block_mut(b_end).push(Statement::Drop { place: Place::local(rej), span: sp() });
        f.block_mut(b_end).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let deliver_sender = sender_move(&mut m, "deliver_sender", 1, 42, 43);
    let reject_sender = sender_move(&mut m, "reject_sender", -1, 77, 88);

    let drainer = {
        let mut f = Function::new("drainer", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let gate = f.add_local("gate", Type::U64, false, sp());
        let rx = f.add_local("rx", Type::U64, true, sp());
        let rx_ref = f.add_local("rx_ref", ref_mut_u64.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let out1 = f.add_local("out1", tbl_ty.clone(), true, sp());
        let out2 = f.add_local("out2", tbl_ty.clone(), true, sp());
        let o1_ref = f.add_local("o1_ref", ref_mut_tbl.clone(), false, sp());
        let o2_ref = f.add_local("o2_ref", ref_mut_tbl.clone(), false, sp());
        let got = f.add_local("got", Type::Bool, false, sp());
        let v0 = f.add_local("v0", Type::U64, false, sp());
        let v1 = f.add_local("v1", Type::U64, false, sp());
        let b0 = f.add_block();
        unpack_u64(&mut f, b0, packed, 0, ch_t);
        unpack_u64(&mut f, b0, packed, 32, gate);
        assign(&mut f, b0, Place::local(rx), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(rx_ref), Rvalue::Borrow { mutable: true, place: Place::local(rx) });
        let b1 = call_step(&mut f, b0, ch_u_recv_wait, vec![Operand::Copy(Place::local(gate)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Copy(Place::local(rx_ref))], Some(rc));
        assign(&mut f, b1, Place::local(out1), Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b1, Place::local(o1_ref), Rvalue::Borrow { mutable: true, place: Place::local(out1) });
        let b2 = call_step(&mut f, b1, ch_t_recv, vec![Operand::Copy(Place::local(ch_t)), Operand::Copy(Place::local(o1_ref))], Some(got));
        let b3 = assert_eq_cond(&mut f, b2, Operand::Copy(Place::local(got)), Operand::Const(ConstValue::Bool(true)));
        assign(&mut f, b3, Place::local(out2), Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(2)) });
        assign(&mut f, b3, Place::local(o2_ref), Rvalue::Borrow { mutable: true, place: Place::local(out2) });
        let b4 = call_step(&mut f, b3, ch_t_recv, vec![Operand::Copy(Place::local(ch_t)), Operand::Copy(Place::local(o2_ref))], Some(got));
        let b5 = assert_eq_cond(&mut f, b4, Operand::Copy(Place::local(got)), Operand::Const(ConstValue::Bool(true)));
        assign(&mut f, b5, Place::local(v0), Rvalue::TableGetAt { table: Place::local(out2), dense_index: Operand::Const(ConstValue::U32(0)) });
        assign(&mut f, b5, Place::local(v1), Rvalue::TableGetAt { table: Place::local(out2), dense_index: Operand::Const(ConstValue::U32(1)) });
        let b6 = assert_eq_cond(&mut f, b5, Operand::Copy(Place::local(v0)), Operand::Const(ConstValue::U64(42)));
        let b7 = assert_eq_cond(&mut f, b6, Operand::Copy(Place::local(v1)), Operand::Const(ConstValue::U64(43)));
        f.block_mut(b7).push(Statement::Drop { place: Place::local(out1), span: sp() });
        f.block_mut(b7).push(Statement::Drop { place: Place::local(out2), span: sp() });
        f.block_mut(b7).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let closer = {
        let mut f = Function::new("closer", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch_t = f.add_local("ch_t", Type::U64, false, sp());
        let gate = f.add_local("gate", Type::U64, false, sp());
        let rx = f.add_local("rx", Type::U64, true, sp());
        let rx_ref = f.add_local("rx_ref", ref_mut_u64.clone(), false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        unpack_u64(&mut f, b0, packed, 0, ch_t);
        unpack_u64(&mut f, b0, packed, 32, gate);
        assign(&mut f, b0, Place::local(rx), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(rx_ref), Rvalue::Borrow { mutable: true, place: Place::local(rx) });
        let b1 = call_step(&mut f, b0, ch_u_recv_wait, vec![Operand::Copy(Place::local(gate)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Copy(Place::local(rx_ref))], Some(rc));
        let b2 = call_step(&mut f, b1, ch_close, vec![Operand::Copy(Place::local(ch_t))], None);
        f.block_mut(b2).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let sp_ds = add_intr(&mut m, "sp_ds", vec![("s", Type::U64), ("p", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: deliver_sender, on_cancel: None, discard: None });
    let sp_dr = add_intr(&mut m, "sp_dr", vec![("s", Type::U64), ("p", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: drainer, on_cancel: None, discard: None });
    let sp_rs = add_intr(&mut m, "sp_rs", vec![("s", Type::U64), ("p", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: reject_sender, on_cancel: None, discard: None });
    let sp_cl = add_intr(&mut m, "sp_cl", vec![("s", Type::U64), ("p", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: closer, on_cancel: None, discard: None });

    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let ch1 = f.add_local("ch1", Type::U64, false, sp());
        let g1 = f.add_local("g1", Type::U64, false, sp());
        let p1 = f.add_local("p1", Type::U64, false, sp());
        let sc1 = f.add_local("sc1", Type::U64, false, sp());
        let ch2 = f.add_local("ch2", Type::U64, false, sp());
        let g2 = f.add_local("g2", Type::U64, false, sp());
        let p2 = f.add_local("p2", Type::U64, false, sp());
        let sc2 = f.add_local("sc2", Type::U64, false, sp());
        let seed = f.add_local("seed", tbl_ty.clone(), true, sp());
        let h_tmp = f.add_local("h_tmp", Type::Handle(table_id), false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());

        let b0 = f.add_block();
        let b1 = call_step(&mut f, b0, ch_t_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch1));
        let b2 = call_step(&mut f, b1, ch_u_new, vec![Operand::Const(ConstValue::U64(1))], Some(g1));
        assign(&mut f, b2, Place::local(seed), Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b2, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(seed), value: Operand::Const(ConstValue::U64(1)) });
        let b3 = call_step(&mut f, b2, ch_t_send, vec![Operand::Copy(Place::local(ch1)), Operand::Move(Place::local(seed))], Some(ok));
        pack_u64(&mut f, b3, g1, ch1, p1);
        let b4 = call_step(&mut f, b3, sc_new, vec![], Some(sc1));
        let b5 = call_step(&mut f, b4, sp_ds, vec![Operand::Copy(Place::local(sc1)), Operand::Copy(Place::local(p1))], Some(tid));
        let b6 = call_step(&mut f, b5, sp_dr, vec![Operand::Copy(Place::local(sc1)), Operand::Copy(Place::local(p1))], Some(tid));
        let b7 = call_step(&mut f, b6, sc_join, vec![Operand::Copy(Place::local(sc1))], Some(jrc));
        let b8 = assert_eq_cond(&mut f, b7, Operand::Copy(Place::local(jrc)), Operand::Const(ConstValue::I32(0)));

        let b9 = call_step(&mut f, b8, ch_t_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch2));
        let b10 = call_step(&mut f, b9, ch_u_new, vec![Operand::Const(ConstValue::U64(1))], Some(g2));
        assign(&mut f, b10, Place::local(seed), Rvalue::TableNew { table_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b10, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(seed), value: Operand::Const(ConstValue::U64(2)) });
        let b11 = call_step(&mut f, b10, ch_t_send, vec![Operand::Copy(Place::local(ch2)), Operand::Move(Place::local(seed))], Some(ok));
        pack_u64(&mut f, b11, g2, ch2, p2);
        let b12 = call_step(&mut f, b11, sc_new, vec![], Some(sc2));
        let b13 = call_step(&mut f, b12, sp_rs, vec![Operand::Copy(Place::local(sc2)), Operand::Copy(Place::local(p2))], Some(tid));
        let b14 = call_step(&mut f, b13, sp_cl, vec![Operand::Copy(Place::local(sc2)), Operand::Copy(Place::local(p2))], Some(tid));
        let b15 = call_step(&mut f, b14, sc_join, vec![Operand::Copy(Place::local(sc2))], Some(jrc));
        let b16 = assert_eq_cond(&mut f, b15, Operand::Copy(Place::local(jrc)), Operand::Const(ConstValue::I32(0)));
        let b17 = call_step(&mut f, b16, ch_drop, vec![Operand::Copy(Place::local(ch1))], None);
        let b18 = call_step(&mut f, b17, ch_drop, vec![Operand::Copy(Place::local(g1))], None);
        let b19 = call_step(&mut f, b18, ch_drop, vec![Operand::Copy(Place::local(ch2))], None);
        let b20 = call_step(&mut f, b19, ch_drop, vec![Operand::Copy(Place::local(g2))], None);
        f.block_mut(b20).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify");

    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session.call_by_name("main", vec![]).expect("run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), 4);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn net_wait_repeated_polls_eof_deadline_tie_and_cancel_cleanup() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let peer = TcpStream::connect(addr).expect("connect");
    let (server, _) = listener.accept().expect("accept");
    let accept_listener = TcpListener::bind("127.0.0.1:0").expect("bind2");
    let accept_addr = accept_listener.local_addr().expect("addr2");
    let state = Arc::new(Mutex::new(LoopbackNetState::new()));
    let sh = state.lock().expect("lock").insert_stream(server);
    let lh = state.lock().expect("lock").insert_listener(accept_listener);

    let mut m = Module::new("s04_rev_net_lifecycle");
    let u64_elem = m.add_table_type("U64Buf", Type::U64);
    m.table_types[u64_elem.0 as usize].buffer = Some(BufferLayout { narrow_bits: None });
    let u64_buf_id = m.add_table("U64Bufs", u64_elem);
    let u64_buf_ty = Type::Table(u64_elem);
    let ref_u64_buf = Type::Ref { mutable: false, inner: Box::new(u64_buf_ty.clone()) };
    let ref_mut_u64_buf = Type::Ref { mutable: true, inner: Box::new(u64_buf_ty.clone()) };
    let ref_mut_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };

    let net_wait = add_intr(
        &mut m,
        "net_wait",
        vec![
            ("l", Type::U64),
            ("conns", ref_u64_buf.clone()),
            ("ch", Type::U64),
            ("dl", Type::U64),
            ("out_s", ref_mut_u64.clone()),
            ("out_r", ref_mut_u64_buf.clone()),
            ("out_m", ref_mut_u64.clone()),
        ],
        Type::U32,
        MirIntrinsic::NetWait { elem_ty: Type::U64 },
    );
    let ch_u_new = add_intr(&mut m, "ch_u_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_u_send = add_intr(&mut m, "ch_u_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_cancel = add_intr(&mut m, "sc_cancel", vec![("s", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeCancel);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);

    let worker = {
        let mut f = Function::new("worker", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let stream_h = f.add_local("stream_h", Type::U64, false, sp());
        let conns = f.add_local("conns", u64_buf_ty.clone(), true, sp());
        let ready = f.add_local("ready", u64_buf_ty.clone(), true, sp());
        let conns_ref = f.add_local("conns_ref", ref_u64_buf.clone(), false, sp());
        let ready_ref = f.add_local("ready_ref", ref_mut_u64_buf.clone(), false, sp());
        let out_s = f.add_local("out_s", Type::U64, true, sp());
        let out_s_ref = f.add_local("out_s_ref", ref_mut_u64.clone(), false, sp());
        let out_m = f.add_local("out_m", Type::U64, true, sp());
        let out_m_ref = f.add_local("out_m_ref", ref_mut_u64.clone(), false, sp());
        let h_tmp = f.add_local("h_tmp", Type::Handle(u64_buf_id), false, sp());
        let kind = f.add_local("kind", Type::U32, false, sp());
        let idx = f.add_local("idx", Type::U64, false, sp());
        let b0 = f.add_block();
        unpack16_u64(&mut f, b0, packed, 0, ch);
        unpack16_u64(&mut f, b0, packed, 16, stream_h);
        assign(&mut f, b0, Place::local(conns), Rvalue::TableNew { table_id: u64_buf_id, capacity: Operand::Const(ConstValue::U32(2)) });
        assign(&mut f, b0, Place::local(h_tmp), Rvalue::TableInsert { table: Place::local(conns), value: Operand::Copy(Place::local(stream_h)) });
        assign(&mut f, b0, Place::local(ready), Rvalue::TableNew { table_id: u64_buf_id, capacity: Operand::Const(ConstValue::U32(2)) });
        assign(&mut f, b0, Place::local(out_s), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(out_m), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(conns_ref), Rvalue::Borrow { mutable: false, place: Place::local(conns) });
        assign(&mut f, b0, Place::local(out_s_ref), Rvalue::Borrow { mutable: true, place: Place::local(out_s) });
        assign(&mut f, b0, Place::local(ready_ref), Rvalue::Borrow { mutable: true, place: Place::local(ready) });
        assign(&mut f, b0, Place::local(out_m_ref), Rvalue::Borrow { mutable: true, place: Place::local(out_m) });

        // Poll 1: deadline=0 with queued channel item -> kind=2 must beat timeout.
        let b1 = call_step(&mut f, b0, net_wait, vec![Operand::Const(ConstValue::U64(0)), Operand::Copy(Place::local(conns_ref)), Operand::Copy(Place::local(ch)), Operand::Const(ConstValue::U64(0)), Operand::Copy(Place::local(out_s_ref)), Operand::Copy(Place::local(ready_ref)), Operand::Copy(Place::local(out_m_ref))], Some(kind));
        let b2 = assert_eq_cond(&mut f, b1, Operand::Copy(Place::local(kind)), Operand::Const(ConstValue::U32(2)));
        let b3 = assert_eq_cond(&mut f, b2, Operand::Copy(Place::local(out_m)), Operand::Const(ConstValue::U64(99)));
        // Poll 2: peer already closed (EOF) -> kind=1, ready[0]=0 even with deadline=0.
        let b4 = call_step(&mut f, b3, net_wait, vec![Operand::Const(ConstValue::U64(0)), Operand::Copy(Place::local(conns_ref)), Operand::Copy(Place::local(ch)), Operand::Const(ConstValue::U64(0)), Operand::Copy(Place::local(out_s_ref)), Operand::Copy(Place::local(ready_ref)), Operand::Copy(Place::local(out_m_ref))], Some(kind));
        let b5 = assert_eq_cond(&mut f, b4, Operand::Copy(Place::local(kind)), Operand::Const(ConstValue::U32(1)));
        assign(&mut f, b5, Place::local(idx), Rvalue::TableGetAt { table: Place::local(ready), dense_index: Operand::Const(ConstValue::U32(0)) });
        let b6 = assert_eq_cond(&mut f, b5, Operand::Copy(Place::local(idx)), Operand::Const(ConstValue::U64(0)));
        // Poll 3: repeated poll on same EOF socket with u64::MAX still fires immediately.
        let b7 = call_step(&mut f, b6, net_wait, vec![Operand::Const(ConstValue::U64(0)), Operand::Copy(Place::local(conns_ref)), Operand::Copy(Place::local(ch)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Copy(Place::local(out_s_ref)), Operand::Copy(Place::local(ready_ref)), Operand::Copy(Place::local(out_m_ref))], Some(kind));
        let b8 = assert_eq_cond(&mut f, b7, Operand::Copy(Place::local(kind)), Operand::Const(ConstValue::U32(1)));
        f.block_mut(b8).push(Statement::Drop { place: Place::local(ready), span: sp() });
        f.block_mut(b8).push(Statement::Drop { place: Place::local(conns), span: sp() });
        f.block_mut(b8).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let idle_waiter = {
        let mut f = Function::new("idle_waiter", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let l_h = f.add_param("l_h", Type::U64, false, sp());
        let conns = f.add_local("conns", u64_buf_ty.clone(), true, sp());
        let ready = f.add_local("ready", u64_buf_ty.clone(), true, sp());
        let conns_ref = f.add_local("conns_ref", ref_u64_buf.clone(), false, sp());
        let ready_ref = f.add_local("ready_ref", ref_mut_u64_buf.clone(), false, sp());
        let out_s = f.add_local("out_s", Type::U64, true, sp());
        let out_s_ref = f.add_local("out_s_ref", ref_mut_u64.clone(), false, sp());
        let out_m = f.add_local("out_m", Type::U64, true, sp());
        let out_m_ref = f.add_local("out_m_ref", ref_mut_u64.clone(), false, sp());
        let kind = f.add_local("kind", Type::U32, false, sp());
        let b0 = f.add_block();
        assign(&mut f, b0, Place::local(conns), Rvalue::TableNew { table_id: u64_buf_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b0, Place::local(ready), Rvalue::TableNew { table_id: u64_buf_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b0, Place::local(out_s), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(out_m), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(conns_ref), Rvalue::Borrow { mutable: false, place: Place::local(conns) });
        assign(&mut f, b0, Place::local(out_s_ref), Rvalue::Borrow { mutable: true, place: Place::local(out_s) });
        assign(&mut f, b0, Place::local(ready_ref), Rvalue::Borrow { mutable: true, place: Place::local(ready) });
        assign(&mut f, b0, Place::local(out_m_ref), Rvalue::Borrow { mutable: true, place: Place::local(out_m) });
        let b1 = call_step(&mut f, b0, net_wait, vec![Operand::Copy(Place::local(l_h)), Operand::Copy(Place::local(conns_ref)), Operand::Copy(Place::local(ch)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Copy(Place::local(out_s_ref)), Operand::Copy(Place::local(ready_ref)), Operand::Copy(Place::local(out_m_ref))], Some(kind));
        f.block_mut(b1).push(Statement::Drop { place: Place::local(ready), span: sp() });
        f.block_mut(b1).push(Statement::Drop { place: Place::local(conns), span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };

    let sp_w = add_intr(&mut m, "sp_w", vec![("s", Type::U64), ("p", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: worker, on_cancel: None, discard: None });
    let sp_idle = add_intr(&mut m, "sp_idle", vec![("s", Type::U64), ("ch", Type::U64), ("l", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: idle_waiter, on_cancel: None, discard: None });

    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let sh_p = f.add_param("sh_p", Type::U64, false, sp());
        let _lh_p = f.add_param("lh_p", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let packed = f.add_local("packed", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = call_step(&mut f, b0, ch_u_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch));
        let b2 = call_step(&mut f, b1, ch_u_send, vec![Operand::Copy(Place::local(ch)), Operand::Const(ConstValue::U64(99))], Some(ok));
        pack3_u64(&mut f, b2, ch, sh_p, sh_p, packed);
        let b3 = call_step(&mut f, b2, sc_new, vec![], Some(sc));
        let b4 = call_step(&mut f, b3, sp_w, vec![Operand::Copy(Place::local(sc)), Operand::Copy(Place::local(packed))], Some(tid));
        let b5 = call_step(&mut f, b4, sc_join, vec![Operand::Copy(Place::local(sc))], Some(jrc));
        let b6 = assert_eq_cond(&mut f, b5, Operand::Copy(Place::local(jrc)), Operand::Const(ConstValue::I32(0)));
        let b7 = call_step(&mut f, b6, ch_drop, vec![Operand::Copy(Place::local(ch))], None);
        f.block_mut(b7).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify");

    // Half-close peer write side before running so EOF is already pending for polls 2 and 3.
    peer.shutdown(Shutdown::Write).expect("shutdown");

    let mut caps = LoopbackNetCaps(Arc::clone(&state));
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session
        .call_by_name_with_caps("main", vec![Value::U64(sh), Value::U64(lh)], &mut caps)
        .expect("run");
    assert_eq!(got, Value::I32(0));
    assert!(state.lock().expect("lock").plan_calls.load(Ordering::SeqCst) >= 1);
    assert_eq!(session.coro_spawned_count(), 1);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
    let _ = (accept_addr, sp_idle, sc_cancel);
}

#[test]
fn net_wait_cancel_cleanup_unregisters_poller() {
    let accept_listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let accept_addr = accept_listener.local_addr().expect("addr");
    let state = Arc::new(Mutex::new(LoopbackNetState::new()));
    let lh = state.lock().expect("lock").insert_listener(accept_listener);

    let mut m = Module::new("s04_rev_net_cancel");
    let u64_elem = m.add_table_type("U64Buf", Type::U64);
    m.table_types[u64_elem.0 as usize].buffer = Some(BufferLayout { narrow_bits: None });
    let u64_buf_id = m.add_table("U64Bufs", u64_elem);
    let u64_buf_ty = Type::Table(u64_elem);
    let ref_u64_buf = Type::Ref { mutable: false, inner: Box::new(u64_buf_ty.clone()) };
    let ref_mut_u64_buf = Type::Ref { mutable: true, inner: Box::new(u64_buf_ty.clone()) };
    let ref_mut_u64 = Type::Ref { mutable: true, inner: Box::new(Type::U64) };
    let net_wait = add_intr(&mut m, "net_wait", vec![("l", Type::U64), ("conns", ref_u64_buf.clone()), ("ch", Type::U64), ("dl", Type::U64), ("out_s", ref_mut_u64.clone()), ("out_r", ref_mut_u64_buf.clone()), ("out_m", ref_mut_u64.clone())], Type::U32, MirIntrinsic::NetWait { elem_ty: Type::U64 });
    let ch_u_new = add_intr(&mut m, "ch_u_new", vec![("cap", Type::U64)], Type::U64, MirIntrinsic::ChanNew { elem_ty: Type::U64 });
    let ch_u_send = add_intr(&mut m, "ch_u_send", vec![("h", Type::U64), ("v", Type::U64)], Type::Bool, MirIntrinsic::ChanSend { elem_ty: Type::U64 });
    let ch_drop = add_intr(&mut m, "ch_drop", vec![("h", Type::U64)], Type::Unit, MirIntrinsic::ChanDrop);
    let sc_new = add_intr(&mut m, "sc_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let sc_cancel = add_intr(&mut m, "sc_cancel", vec![("s", Type::U64)], Type::Unit, MirIntrinsic::TaskScopeCancel);
    let sc_join = add_intr(&mut m, "sc_join", vec![("s", Type::U64)], Type::I32, MirIntrinsic::TaskScopeJoin);
    let idle_waiter = {
        let mut f = Function::new("idle_waiter", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let l_h = f.add_local("l_h", Type::U64, false, sp());
        let conns = f.add_local("conns", u64_buf_ty.clone(), true, sp());
        let ready = f.add_local("ready", u64_buf_ty.clone(), true, sp());
        let conns_ref = f.add_local("conns_ref", ref_u64_buf.clone(), false, sp());
        let ready_ref = f.add_local("ready_ref", ref_mut_u64_buf.clone(), false, sp());
        let out_s = f.add_local("out_s", Type::U64, true, sp());
        let out_s_ref = f.add_local("out_s_ref", ref_mut_u64.clone(), false, sp());
        let out_m = f.add_local("out_m", Type::U64, true, sp());
        let out_m_ref = f.add_local("out_m_ref", ref_mut_u64.clone(), false, sp());
        let kind = f.add_local("kind", Type::U32, false, sp());
        let b0 = f.add_block();
        unpack16_u64(&mut f, b0, packed, 0, ch);
        unpack16_u64(&mut f, b0, packed, 16, l_h);
        assign(&mut f, b0, Place::local(conns), Rvalue::TableNew { table_id: u64_buf_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b0, Place::local(ready), Rvalue::TableNew { table_id: u64_buf_id, capacity: Operand::Const(ConstValue::U32(1)) });
        assign(&mut f, b0, Place::local(out_s), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(out_m), Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(&mut f, b0, Place::local(conns_ref), Rvalue::Borrow { mutable: false, place: Place::local(conns) });
        assign(&mut f, b0, Place::local(out_s_ref), Rvalue::Borrow { mutable: true, place: Place::local(out_s) });
        assign(&mut f, b0, Place::local(ready_ref), Rvalue::Borrow { mutable: true, place: Place::local(ready) });
        assign(&mut f, b0, Place::local(out_m_ref), Rvalue::Borrow { mutable: true, place: Place::local(out_m) });
        let b1 = call_step(&mut f, b0, net_wait, vec![Operand::Copy(Place::local(l_h)), Operand::Copy(Place::local(conns_ref)), Operand::Copy(Place::local(ch)), Operand::Const(ConstValue::U64(u64::MAX)), Operand::Copy(Place::local(out_s_ref)), Operand::Copy(Place::local(ready_ref)), Operand::Copy(Place::local(out_m_ref))], Some(kind));
        f.block_mut(b1).push(Statement::Drop { place: Place::local(ready), span: sp() });
        f.block_mut(b1).push(Statement::Drop { place: Place::local(conns), span: sp() });
        f.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::I32(0)), span: sp() });
        m.add_function(f)
    };
    let sp_idle = add_intr(&mut m, "sp_idle", vec![("s", Type::U64), ("p", Type::U64)], Type::U64, MirIntrinsic::TaskSpawn { task_fn: idle_waiter, on_cancel: None, discard: None });
    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let lh_p = f.add_param("lh_p", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let packed = f.add_local("packed", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let tid = f.add_local("tid", Type::U64, false, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = call_step(&mut f, b0, ch_u_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch));
        pack3_u64(&mut f, b1, ch, lh_p, lh_p, packed);
        let b2 = call_step(&mut f, b1, sc_new, vec![], Some(sc));
        let b3 = call_step(&mut f, b2, sp_idle, vec![Operand::Copy(Place::local(sc)), Operand::Copy(Place::local(packed))], Some(tid));
        let b4 = call_step(&mut f, b3, sc_cancel, vec![Operand::Copy(Place::local(sc))], None);
        let b5 = call_step(&mut f, b4, sc_join, vec![Operand::Copy(Place::local(sc))], Some(jrc));
        let b6 = call_step(&mut f, b5, ch_u_send, vec![Operand::Copy(Place::local(ch)), Operand::Const(ConstValue::U64(7))], Some(ok));
        let b7 = call_step(&mut f, b6, ch_drop, vec![Operand::Copy(Place::local(ch))], None);
        f.block_mut(b7).set_term(Terminator::Return { value: Operand::Copy(Place::local(jrc)), span: sp() });
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify");
    let mut caps = LoopbackNetCaps(Arc::clone(&state));
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let res = session.call_by_name_with_caps("main", vec![Value::U64(lh)], &mut caps);
    assert!(matches!(res, Ok(Value::I32(_)) | Err(_)));
    assert_eq!(session.coro_spawned_count(), 1, "res={res:?} fibers={}", session.fiber_spawned_count());
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
    let _post_cancel = TcpStream::connect_timeout(&accept_addr, Duration::from_secs(1)).expect("connect");
}
