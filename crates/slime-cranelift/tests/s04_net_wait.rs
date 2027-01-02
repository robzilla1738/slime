//! Compact JIT continuation frames for `MirIntrinsic::NetWait` (`S04`).
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use slime_cranelift::{JitOptions, LiveSession};
use slime_mir::{
    verify_module, BinOp, BufferLayout, ConstValue, ElemTypeId, EnumId, FuncId, Function,
    MirIntrinsic, Module, Operand, Place, PrintFormat, Rvalue, Span, Statement, TableDef, TableId,
    TableTypeDef, Terminator, TrapCode, Type,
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

fn call_ret(
    f: &mut Function,
    bb: slime_mir::BlockId,
    callee: FuncId,
    args: Vec<Operand>,
    dst: Option<slime_mir::LocalId>,
    next: slime_mir::BlockId,
) {
    f.block_mut(bb).set_term(Terminator::Call {
        callee: Operand::FuncRef(callee),
        args,
        dst: dst.map(Place::local),
        next,
        span: sp(),
    });
}

fn assign(f: &mut Function, bb: slime_mir::BlockId, local: slime_mir::LocalId, rvalue: Rvalue) {
    f.block_mut(bb).push(Statement::Assign {
        place: Place::local(local),
        rvalue,
        span: sp(),
    });
}

fn ret_val(f: &mut Function, bb: slime_mir::BlockId, value: Operand) {
    f.block_mut(bb)
        .set_term(Terminator::Return { value, span: sp() });
}

fn add_net_wait_intrinsics(
    m: &mut Module,
    elem_ty: Type,
) -> (FuncId, FuncId, FuncId, TableId, Type, TableId, Type) {
    let stream_tt = ElemTypeId(m.table_types.len() as u32);
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: None }),
        id: stream_tt,
        name: "vec_stream".into(),
        elem_ty: Type::U64,
    });
    let stream_tid = TableId(m.tables.len() as u32);
    m.tables.push(TableDef {
        id: stream_tid,
        name: "vec_stream".into(),
        elem_type: stream_tt,
    });
    let stream_vec_ty = Type::Table(stream_tt);

    let ready_tt = ElemTypeId(m.table_types.len() as u32);
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: None }),
        id: ready_tt,
        name: "vec_usize".into(),
        elem_ty: Type::U64,
    });
    let ready_tid = TableId(m.tables.len() as u32);
    m.tables.push(TableDef {
        id: ready_tid,
        name: "vec_usize".into(),
        elem_type: ready_tt,
    });
    let ready_vec_ty = Type::Table(ready_tt);

    let conns_ref = Type::Ref {
        mutable: false,
        inner: Box::new(stream_vec_ty.clone()),
    };
    let stream_ref = Type::Ref {
        mutable: true,
        inner: Box::new(Type::U64),
    };
    let ready_ref = Type::Ref {
        mutable: true,
        inner: Box::new(ready_vec_ty.clone()),
    };
    let msg_ref = Type::Ref {
        mutable: true,
        inner: Box::new(elem_ty.clone()),
    };

    let net_wait = add_intr(
        m,
        "net_wait",
        vec![
            ("listener", Type::U64),
            ("conns", conns_ref),
            ("chan", Type::U64),
            ("dl", Type::U64),
            ("out_stream", stream_ref),
            ("out_ready", ready_ref),
            ("out_msg", msg_ref),
        ],
        Type::U32,
        MirIntrinsic::NetWait { elem_ty },
    );
    let chan_new = add_intr(
        m,
        "chan_new",
        vec![("cap", Type::U64)],
        Type::U64,
        MirIntrinsic::ChanNew { elem_ty: Type::U64 },
    );
    let chan_send_wait = add_intr(
        m,
        "chan_send_wait",
        vec![
            ("ch", Type::U64),
            ("v", Type::U64),
            ("dl", Type::U64),
            (
                "rej",
                Type::Ref {
                    mutable: true,
                    inner: Box::new(Type::U64),
                },
            ),
        ],
        Type::I32,
        MirIntrinsic::ChanSendWait { elem_ty: Type::U64 },
    );
    (
        net_wait,
        chan_new,
        chan_send_wait,
        stream_tid,
        stream_vec_ty,
        ready_tid,
        ready_vec_ty,
    )
}

fn net_err(kind: u32) -> Value {
    Value::Enum {
        id: EnumId(0),
        variant: 1,
        payload: vec![Value::U32(kind)],
    }
}

/// Scripted provider returning `None` from `net_wait_poll_plan` to cover the timer fallback.
struct ScriptedNetCaps {
    accepts_left_would_block: u32,
    accepted_handle: u64,
    accept_calls: u32,
}

impl CapabilityProvider for ScriptedNetCaps {
    fn call(&mut self, cap: &str, method: &str, _args: &[Value]) -> Result<Value, TrapCode> {
        if cap == "Net" && method == "tcplistener_accept" {
            self.accept_calls += 1;
            if self.accepts_left_would_block > 0 {
                self.accepts_left_would_block -= 1;
                return Ok(net_err(4)); // WouldBlock
            }
            return Ok(Value::Enum {
                id: EnumId(0),
                variant: 0,
                payload: vec![Value::Tuple(vec![Value::U64(self.accepted_handle)])],
            });
        }
        Err(TrapCode::MissingCapability)
    }
}

#[cfg(unix)]
struct RealTcpCaps {
    listeners: HashMap<u64, std::net::TcpListener>,
    streams: HashMap<u64, std::net::TcpStream>,
    accepted: Arc<Mutex<Vec<std::net::TcpStream>>>,
    next_id: u64,
}

#[cfg(unix)]
impl RealTcpCaps {
    fn new() -> Self {
        Self {
            listeners: HashMap::new(),
            streams: HashMap::new(),
            accepted: Arc::new(Mutex::new(Vec::new())),
            next_id: 1,
        }
    }

    fn insert_listener(&mut self, l: std::net::TcpListener) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.listeners.insert(id, l);
        id
    }

    fn insert_stream(&mut self, s: std::net::TcpStream) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.streams.insert(id, s);
        id
    }
}

#[cfg(unix)]
impl CapabilityProvider for RealTcpCaps {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if cap != "Net" {
            return Err(TrapCode::MissingCapability);
        }
        match method {
            "tcplistener_accept" => {
                let Some(Value::U64(lh)) = args.first() else {
                    return Err(TrapCode::Panic);
                };
                let Some(listener) = self.listeners.get(lh) else {
                    return Ok(net_err(16)); // StaleHandle
                };
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(true);
                        let sid = self.next_id;
                        self.next_id += 1;
                        self.accepted
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(stream);
                        Ok(Value::Enum {
                            id: EnumId(0),
                            variant: 0,
                            payload: vec![Value::Tuple(vec![Value::U64(sid)])],
                        })
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(net_err(4)),
                    Err(_) => Ok(net_err(1)),
                }
            }
            "tcpstream_poll_ready" => {
                let Some(Value::U64(sh)) = args.first() else {
                    return Err(TrapCode::Panic);
                };
                let Some(stream) = self.streams.get(sh) else {
                    return Ok(net_err(16));
                };
                let mut byte = [0u8; 1];
                let ready = match stream.peek(&mut byte) {
                    Ok(_) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
                    Err(_) => true,
                };
                Ok(Value::Enum {
                    id: EnumId(0),
                    variant: 0,
                    payload: vec![Value::U32(u32::from(ready))],
                })
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }

    fn net_wait_poll_plan(
        &mut self,
        listener: u64,
        streams: &[u64],
    ) -> Option<Vec<(u64, i32, u8)>> {
        use std::os::unix::io::AsRawFd;
        let mut plan = Vec::new();
        if listener != 0 {
            if let Some(l) = self.listeners.get(&listener) {
                plan.push((0, l.as_raw_fd(), 1));
            }
        }
        for (i, &sh) in streams.iter().enumerate() {
            if let Some(s) = self.streams.get(&sh) {
                plan.push(((i as u64) + 1, s.as_raw_fd(), 1));
            }
        }
        (!plan.is_empty()).then_some(plan)
    }
}

fn build_channel_net_wait_module(nested: bool) -> Module {
    let mut m = Module::new(if nested {
        "s04_net_wait_nested"
    } else {
        "s04_net_wait_chan"
    });
    let (net_wait, chan_new, chan_send_wait, stream_tid, stream_vec_ty, ready_tid, ready_vec_ty) =
        add_net_wait_intrinsics(&mut m, Type::U64);
    let chan_drop = add_intr(
        &mut m,
        "chan_drop",
        vec![("ch", Type::U64)],
        Type::Unit,
        MirIntrinsic::ChanDrop,
    );
    let scope_new = add_intr(
        &mut m,
        "scope_new",
        vec![],
        Type::U64,
        MirIntrinsic::TaskScopeNew,
    );
    let scope_join = add_intr(
        &mut m,
        "scope_join",
        vec![("s", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeJoin,
    );

    let emit_wait_fn = |m: &mut Module, name: &str, expect_msg: u64| -> FuncId {
        let mut f = Function::new(name, Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let conns = f.add_local("conns", stream_vec_ty.clone(), true, sp());
        let conns_ref = f.add_local(
            "conns_ref",
            Type::Ref {
                mutable: false,
                inner: Box::new(stream_vec_ty.clone()),
            },
            false,
            sp(),
        );
        let out_stream = f.add_local("out_stream", Type::U64, true, sp());
        let stream_ref = f.add_local(
            "stream_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let out_ready = f.add_local("out_ready", ready_vec_ty.clone(), true, sp());
        let ready_ref = f.add_local(
            "ready_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(ready_vec_ty.clone()),
            },
            false,
            sp(),
        );
        let out_msg = f.add_local("out_msg", Type::U64, true, sp());
        let msg_ref = f.add_local(
            "msg_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let kind = f.add_local("kind", Type::U32, false, sp());
        let k_ok = f.add_local("k_ok", Type::Bool, false, sp());
        let m_ok = f.add_local("m_ok", Type::Bool, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b_ok = f.add_block();
        let b_bad = f.add_block();

        assign(
            &mut f,
            b0,
            conns,
            Rvalue::TableNew {
                table_id: stream_tid,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
        );
        assign(
            &mut f,
            b0,
            conns_ref,
            Rvalue::Borrow {
                mutable: false,
                place: Place::local(conns),
            },
        );
        assign(&mut f, b0, out_stream, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b0,
            stream_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_stream),
            },
        );
        assign(
            &mut f,
            b0,
            out_ready,
            Rvalue::TableNew {
                table_id: ready_tid,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
        );
        assign(
            &mut f,
            b0,
            ready_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_ready),
            },
        );
        assign(&mut f, b0, out_msg, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b0,
            msg_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_msg),
            },
        );
        call_ret(
            &mut f,
            b0,
            net_wait,
            vec![
                Operand::Const(ConstValue::U64(0)),
                Operand::Move(Place::local(conns_ref)),
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Move(Place::local(stream_ref)),
                Operand::Move(Place::local(ready_ref)),
                Operand::Move(Place::local(msg_ref)),
            ],
            Some(kind),
            b1,
        );
        f.block_mut(b1).push(Statement::Drop {
            place: Place::local(conns),
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Drop {
            place: Place::local(out_ready),
            span: sp(),
        });
        assign(
            &mut f,
            b1,
            k_ok,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(kind),
                rhs: Operand::Const(ConstValue::U32(2)),
            },
        );
        f.block_mut(b1).set_term(Terminator::Branch {
            cond: Operand::copy_local(k_ok),
            then_block: b2,
            else_block: b_bad,
            span: sp(),
        });
        assign(
            &mut f,
            b2,
            m_ok,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(out_msg),
                rhs: Operand::Const(ConstValue::U64(expect_msg)),
            },
        );
        f.block_mut(b2).set_term(Terminator::Branch {
            cond: Operand::copy_local(m_ok),
            then_block: b_ok,
            else_block: b_bad,
            span: sp(),
        });
        ret_val(&mut f, b_ok, Operand::Const(ConstValue::I32(0)));
        f.block_mut(b_bad).set_term(Terminator::Trap {
            code: TrapCode::Panic,
            span: sp(),
        });
        m.add_function(f)
    };

    let expect_msg = if nested { 91 } else { 77 };
    let worker_fn = if nested {
        let helper = emit_wait_fn(&mut m, "wait_helper", expect_msg);
        let mut f = Function::new("outer_worker", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        call_ret(&mut f, b0, helper, vec![Operand::copy_local(ch)], Some(rc), b1);
        ret_val(&mut f, b1, Operand::copy_local(rc));
        m.add_function(f)
    } else {
        emit_wait_fn(&mut m, "wait_worker", expect_msg)
    };

    let sender_fn = {
        let mut f = Function::new("sender_worker", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rej = f.add_local("rej", Type::U64, true, sp());
        let rej_ref = f.add_local(
            "rej_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        assign(&mut f, b0, rej, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b0,
            rej_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(rej),
            },
        );
        call_ret(
            &mut f,
            b0,
            chan_send_wait,
            vec![
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(expect_msg)),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Move(Place::local(rej_ref)),
            ],
            Some(rc),
            b1,
        );
        ret_val(&mut f, b1, Operand::Const(ConstValue::I32(0)));
        m.add_function(f)
    };

    let spawn_wait = add_intr(
        &mut m,
        "spawn_wait",
        vec![("s", Type::U64), ("ch", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: worker_fn,
            on_cancel: None,
            discard: None,
        },
    );
    let spawn_send = add_intr(
        &mut m,
        "spawn_send",
        vec![("s", Type::U64), ("ch", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: sender_fn,
            on_cancel: None,
            discard: None,
        },
    );
    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let t1 = f.add_local("t1", Type::U64, true, sp());
        let t2 = f.add_local("t2", Type::U64, true, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let b = (0..7).map(|_| f.add_block()).collect::<Vec<_>>();
        call_ret(
            &mut f,
            b[0],
            chan_new,
            vec![Operand::Const(ConstValue::U64(1))],
            Some(ch),
            b[1],
        );
        call_ret(&mut f, b[1], scope_new, vec![], Some(sc), b[2]);
        call_ret(
            &mut f,
            b[2],
            spawn_wait,
            vec![Operand::copy_local(sc), Operand::copy_local(ch)],
            Some(t1),
            b[3],
        );
        call_ret(
            &mut f,
            b[3],
            spawn_send,
            vec![Operand::copy_local(sc), Operand::copy_local(ch)],
            Some(t2),
            b[4],
        );
        call_ret(&mut f, b[4], scope_join, vec![Operand::copy_local(sc)], Some(jrc), b[5]);
        call_ret(&mut f, b[5], chan_drop, vec![Operand::copy_local(ch)], None, b[6]);
        ret_val(&mut f, b[6], Operand::copy_local(jrc));
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify net_wait channel module");
    m
}

/// Builds a single-worker `NetWait` module parameterized by `(listener, stream, deadline_ns, expect_kind, expect_stream_or_ready)`.
fn build_single_net_wait_module(
    name: &str,
    expect_kind: u32,
    expect_val: u64,
    deadline_ns: u64,
    push_stream: bool,
) -> Module {
    let mut m = Module::new(name);
    let (net_wait, chan_new, _, stream_tid, stream_vec_ty, ready_tid, ready_vec_ty) =
        add_net_wait_intrinsics(&mut m, Type::U64);
    let chan_drop = add_intr(
        &mut m,
        "chan_drop",
        vec![("ch", Type::U64)],
        Type::Unit,
        MirIntrinsic::ChanDrop,
    );
    let scope_new = add_intr(
        &mut m,
        "scope_new",
        vec![],
        Type::U64,
        MirIntrinsic::TaskScopeNew,
    );
    let scope_join = add_intr(
        &mut m,
        "scope_join",
        vec![("s", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeJoin,
    );

    let worker = {
        let mut f = Function::new("net_worker", Type::I32, sp());
        let arg = f.add_param("arg", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let conns = f.add_local("conns", stream_vec_ty.clone(), true, sp());
        let conns_ref = f.add_local(
            "conns_ref",
            Type::Ref {
                mutable: false,
                inner: Box::new(stream_vec_ty),
            },
            false,
            sp(),
        );
        let out_stream = f.add_local("out_stream", Type::U64, true, sp());
        let stream_ref = f.add_local(
            "stream_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let out_ready = f.add_local("out_ready", ready_vec_ty.clone(), true, sp());
        let ready_ref = f.add_local(
            "ready_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(ready_vec_ty),
            },
            false,
            sp(),
        );
        let out_msg = f.add_local("out_msg", Type::U64, true, sp());
        let msg_ref = f.add_local(
            "msg_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let kind = f.add_local("kind", Type::U32, false, sp());
        let rlen = f.add_local("rlen", Type::U32, false, sp());
        let r0 = f.add_local("r0", Type::U64, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let ok2 = f.add_local("ok2", Type::Bool, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b2 = f.add_block();
        let b_check = f.add_block();
        let b_ok = f.add_block();
        let b_bad = f.add_block();

        call_ret(
            &mut f,
            b0,
            chan_new,
            vec![Operand::Const(ConstValue::U64(1))],
            Some(ch),
            b1,
        );
        assign(
            &mut f,
            b1,
            conns,
            Rvalue::TableNew {
                table_id: stream_tid,
                capacity: Operand::Const(ConstValue::U32(if push_stream { 1 } else { 0 })),
            },
        );
        let listener_op = if push_stream {
            let dummy = f.add_local("ins_h", Type::Handle(stream_tid), false, sp());
            assign(
                &mut f,
                b1,
                dummy,
                Rvalue::TableInsert {
                    table: Place::local(conns),
                    value: Operand::copy_local(arg),
                },
            );
            Operand::Const(ConstValue::U64(0))
        } else {
            Operand::copy_local(arg)
        };
        assign(
            &mut f,
            b1,
            conns_ref,
            Rvalue::Borrow {
                mutable: false,
                place: Place::local(conns),
            },
        );
        assign(&mut f, b1, out_stream, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b1,
            stream_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_stream),
            },
        );
        assign(
            &mut f,
            b1,
            out_ready,
            Rvalue::TableNew {
                table_id: ready_tid,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
        );
        assign(
            &mut f,
            b1,
            ready_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_ready),
            },
        );
        assign(&mut f, b1, out_msg, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b1,
            msg_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_msg),
            },
        );
        call_ret(
            &mut f,
            b1,
            net_wait,
            vec![
                listener_op,
                Operand::Move(Place::local(conns_ref)),
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(deadline_ns)),
                Operand::Move(Place::local(stream_ref)),
                Operand::Move(Place::local(ready_ref)),
                Operand::Move(Place::local(msg_ref)),
            ],
            Some(kind),
            b2,
        );
        assign(
            &mut f,
            b2,
            ok,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(kind),
                rhs: Operand::Const(ConstValue::U32(expect_kind)),
            },
        );
        f.block_mut(b2).set_term(Terminator::Branch {
            cond: Operand::copy_local(ok),
            then_block: b_check,
            else_block: b_bad,
            span: sp(),
        });
        match expect_kind {
            0 => {
                assign(
                    &mut f,
                    b_check,
                    ok2,
                    Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::copy_local(out_stream),
                        rhs: Operand::Const(ConstValue::U64(expect_val)),
                    },
                );
                f.block_mut(b_check).set_term(Terminator::Branch {
                    cond: Operand::copy_local(ok2),
                    then_block: b_ok,
                    else_block: b_bad,
                    span: sp(),
                });
            }
            1 => {
                assign(&mut f, b_check, rlen, Rvalue::TableLen { table: Place::local(out_ready) });
                let len_ok = f.add_local("len_ok", Type::Bool, false, sp());
                assign(
                    &mut f,
                    b_check,
                    len_ok,
                    Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::copy_local(rlen),
                        rhs: Operand::Const(ConstValue::U32(1)),
                    },
                );
                let b_idx = f.add_block();
                f.block_mut(b_check).set_term(Terminator::Branch {
                    cond: Operand::copy_local(len_ok),
                    then_block: b_idx,
                    else_block: b_bad,
                    span: sp(),
                });
                assign(
                    &mut f,
                    b_idx,
                    r0,
                    Rvalue::TableGetAt {
                        table: Place::local(out_ready),
                        dense_index: Operand::Const(ConstValue::U32(0)),
                    },
                );
                assign(
                    &mut f,
                    b_idx,
                    ok2,
                    Rvalue::BinaryOp {
                        op: BinOp::Eq,
                        lhs: Operand::copy_local(r0),
                        rhs: Operand::Const(ConstValue::U64(expect_val)),
                    },
                );
                f.block_mut(b_idx).set_term(Terminator::Branch {
                    cond: Operand::copy_local(ok2),
                    then_block: b_ok,
                    else_block: b_bad,
                    span: sp(),
                });
            }
            _ => {
                f.block_mut(b_check).set_term(Terminator::Goto(b_ok));
            }
        }
        f.block_mut(b_ok).push(Statement::Drop {
            place: Place::local(conns),
            span: sp(),
        });
        f.block_mut(b_ok).push(Statement::Drop {
            place: Place::local(out_ready),
            span: sp(),
        });
        let b_end = f.add_block();
        call_ret(&mut f, b_ok, chan_drop, vec![Operand::copy_local(ch)], None, b_end);
        ret_val(&mut f, b_end, Operand::Const(ConstValue::I32(0)));
        f.block_mut(b_bad).set_term(Terminator::Trap {
            code: TrapCode::Panic,
            span: sp(),
        });
        m.add_function(f)
    };

    let spawn_w = add_intr(
        &mut m,
        "spawn_w",
        vec![("s", Type::U64), ("arg", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: worker,
            on_cancel: None,
            discard: None,
        },
    );
    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let arg = f.add_param("arg", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, true, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let b = (0..4).map(|_| f.add_block()).collect::<Vec<_>>();
        call_ret(&mut f, b[0], scope_new, vec![], Some(sc), b[1]);
        call_ret(
            &mut f,
            b[1],
            spawn_w,
            vec![Operand::copy_local(sc), Operand::copy_local(arg)],
            Some(tid),
            b[2],
        );
        call_ret(&mut f, b[2], scope_join, vec![Operand::copy_local(sc)], Some(jrc), b[3]);
        ret_val(&mut f, b[3], Operand::copy_local(jrc));
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify single net_wait module");
    m
}

#[test]
fn net_wait_verify_mode_control_uses_fiber() {
    let m = build_channel_net_wait_module(false);
    let mut session = LiveSession::new(m, JitOptions::default().with_verify(true)).expect("session");
    let got = session.call_by_name("main", vec![]).expect("run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), 0);
    assert_eq!(session.fiber_spawned_count(), 2);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn net_wait_channel_wake_uses_compact_frame() {
    let m = build_channel_net_wait_module(false);
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session.call_by_name("main", vec![]).expect("run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), 2);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn net_wait_nested_helper_uses_compact_frame() {
    let m = build_channel_net_wait_module(true);
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session.call_by_name("main", vec![]).expect("run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), 2);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn net_wait_scripted_fallback_timer_wakes_without_poller() {
    let m = build_single_net_wait_module("s04_net_wait_timer_fb", 0, 55, u64::MAX, false);
    let mut caps = ScriptedNetCaps {
        accepts_left_would_block: 2,
        accepted_handle: 55,
        accept_calls: 0,
    };
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session
        .call_by_name_with_caps("main", vec![Value::U64(1)], &mut caps)
        .expect("run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(caps.accept_calls, 3);
    assert_eq!(session.coro_spawned_count(), 1);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[cfg(unix)]
#[test]
fn net_wait_real_tcp_listener_accept_via_poller() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let mut caps = RealTcpCaps::new();
    let lh = caps.insert_listener(listener);
    let accepted = Arc::clone(&caps.accepted);

    let m = build_single_net_wait_module("s04_net_wait_accept", 0, 2, u64::MAX, false);
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let client = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(15));
        let _s = std::net::TcpStream::connect(addr).expect("connect");
        std::thread::sleep(std::time::Duration::from_millis(15));
    });
    let got = session
        .call_by_name_with_caps("main", vec![Value::U64(lh)], &mut caps)
        .expect("run");
    client.join().expect("client join");
    assert_eq!(got, Value::I32(0));
    assert_eq!(accepted.lock().unwrap_or_else(|e| e.into_inner()).len(), 1);
    assert_eq!(session.coro_spawned_count(), 1);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[cfg(unix)]
#[test]
fn net_wait_real_tcp_stream_ready_via_poller() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut client = std::net::TcpStream::connect(addr).expect("connect");
    let (server, _) = listener.accept().expect("accept");
    server.set_nonblocking(true).expect("nonblocking");
    let mut caps = RealTcpCaps::new();
    let sh = caps.insert_stream(server);

    let m = build_single_net_wait_module("s04_net_wait_ready", 1, 0, u64::MAX, true);
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        std::thread::sleep(std::time::Duration::from_millis(15));
        client.write_all(b"ok").expect("write");
    });
    let got = session
        .call_by_name_with_caps("main", vec![Value::U64(sh)], &mut caps)
        .expect("run");
    writer.join().expect("writer join");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), 1);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[cfg(unix)]
#[test]
fn net_wait_real_tcp_deadline_times_out_cleanly() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let mut caps = RealTcpCaps::new();
    let lh = caps.insert_listener(listener);

    let dl = slime_tasks::monotonic_now_ns() + 30_000_000;
    let m = build_single_net_wait_module("s04_net_wait_timeout", 3, 0, dl, false);
    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session
        .call_by_name_with_caps("main", vec![Value::U64(lh)], &mut caps)
        .expect("run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), 1);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[cfg(unix)]
#[test]
fn net_wait_channel_wins_over_real_sockets_and_cleans_up_many() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let mut caps = RealTcpCaps::new();
    let lh = caps.insert_listener(listener);
    let n = 16usize;

    let mut m = Module::new("s04_net_wait_many_chan");
    let (net_wait, chan_new, chan_send_wait, stream_tid, stream_vec_ty, ready_tid, ready_vec_ty) =
        add_net_wait_intrinsics(&mut m, Type::U64);
    let chan_drop = add_intr(
        &mut m,
        "chan_drop",
        vec![("ch", Type::U64)],
        Type::Unit,
        MirIntrinsic::ChanDrop,
    );
    let scope_new = add_intr(&mut m, "scope_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let scope_join = add_intr(
        &mut m,
        "scope_join",
        vec![("s", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeJoin,
    );
    let worker = {
        let mut f = Function::new("wait_one", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let lval = f.add_local("lval", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let conns = f.add_local("conns", stream_vec_ty.clone(), true, sp());
        let conns_ref = f.add_local(
            "conns_ref",
            Type::Ref {
                mutable: false,
                inner: Box::new(stream_vec_ty),
            },
            false,
            sp(),
        );
        let out_stream = f.add_local("out_stream", Type::U64, true, sp());
        let stream_ref = f.add_local(
            "stream_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let out_ready = f.add_local("out_ready", ready_vec_ty.clone(), true, sp());
        let ready_ref = f.add_local(
            "ready_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(ready_vec_ty),
            },
            false,
            sp(),
        );
        let out_msg = f.add_local("out_msg", Type::U64, true, sp());
        let msg_ref = f.add_local(
            "msg_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let kind = f.add_local("kind", Type::U32, false, sp());
        let ok = f.add_local("ok", Type::Bool, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b_ok = f.add_block();
        let b_bad = f.add_block();
        assign(
            &mut f,
            b0,
            lval,
            Rvalue::BinaryOp {
                op: BinOp::Shr,
                lhs: Operand::copy_local(packed),
                rhs: Operand::Const(ConstValue::U32(32)),
            },
        );
        assign(
            &mut f,
            b0,
            ch,
            Rvalue::BinaryOp {
                op: BinOp::BitAnd,
                lhs: Operand::copy_local(packed),
                rhs: Operand::Const(ConstValue::U64(0xFFFF_FFFF)),
            },
        );
        assign(
            &mut f,
            b0,
            conns,
            Rvalue::TableNew {
                table_id: stream_tid,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
        );
        assign(
            &mut f,
            b0,
            conns_ref,
            Rvalue::Borrow {
                mutable: false,
                place: Place::local(conns),
            },
        );
        assign(&mut f, b0, out_stream, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b0,
            stream_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_stream),
            },
        );
        assign(
            &mut f,
            b0,
            out_ready,
            Rvalue::TableNew {
                table_id: ready_tid,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
        );
        assign(
            &mut f,
            b0,
            ready_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_ready),
            },
        );
        assign(&mut f, b0, out_msg, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b0,
            msg_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_msg),
            },
        );
        call_ret(
            &mut f,
            b0,
            net_wait,
            vec![
                Operand::copy_local(lval),
                Operand::Move(Place::local(conns_ref)),
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Move(Place::local(stream_ref)),
                Operand::Move(Place::local(ready_ref)),
                Operand::Move(Place::local(msg_ref)),
            ],
            Some(kind),
            b1,
        );
        f.block_mut(b1).push(Statement::Drop {
            place: Place::local(conns),
            span: sp(),
        });
        f.block_mut(b1).push(Statement::Drop {
            place: Place::local(out_ready),
            span: sp(),
        });
        assign(
            &mut f,
            b1,
            ok,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(kind),
                rhs: Operand::Const(ConstValue::U32(2)),
            },
        );
        f.block_mut(b1).set_term(Terminator::Branch {
            cond: Operand::copy_local(ok),
            then_block: b_ok,
            else_block: b_bad,
            span: sp(),
        });
        ret_val(&mut f, b_ok, Operand::Const(ConstValue::I32(0)));
        f.block_mut(b_bad).set_term(Terminator::Trap {
            code: TrapCode::Panic,
            span: sp(),
        });
        m.add_function(f)
    };
    let sender = {
        let mut f = Function::new("send_one", Type::I32, sp());
        let ch = f.add_param("ch", Type::U64, false, sp());
        let rej = f.add_local("rej", Type::U64, true, sp());
        let rej_ref = f.add_local(
            "rej_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let rc = f.add_local("rc", Type::I32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        assign(&mut f, b0, rej, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b0,
            rej_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(rej),
            },
        );
        call_ret(
            &mut f,
            b0,
            chan_send_wait,
            vec![
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(42)),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Move(Place::local(rej_ref)),
            ],
            Some(rc),
            b1,
        );
        ret_val(&mut f, b1, Operand::Const(ConstValue::I32(0)));
        m.add_function(f)
    };
    let spawn_w = add_intr(
        &mut m,
        "spawn_w",
        vec![("s", Type::U64), ("ch", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: worker,
            on_cancel: None,
            discard: None,
        },
    );
    let spawn_s = add_intr(
        &mut m,
        "spawn_s",
        vec![("s", Type::U64), ("ch", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: sender,
            on_cancel: None,
            discard: None,
        },
    );
    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let lval = f.add_param("lval", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, true, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let lhi = f.add_local("lhi", Type::U64, false, sp());
        let b_start = f.add_block();
        let b_end = f.add_block();
        assign(
            &mut f,
            b_start,
            lhi,
            Rvalue::BinaryOp {
                op: BinOp::Shl,
                lhs: Operand::copy_local(lval),
                rhs: Operand::Const(ConstValue::U32(32)),
            },
        );
        let b_s = f.add_block();
        call_ret(&mut f, b_start, scope_new, vec![], Some(sc), b_s);
        let mut cur = b_s;
        let mut chans = Vec::new();
        for i in 0..n {
            let c_loc = f.add_local(format!("c{i}"), Type::U64, false, sp());
            let p_loc = f.add_local(format!("p{i}"), Type::U64, false, sp());
            let b_next = f.add_block();
            call_ret(&mut f, cur, chan_new, vec![Operand::Const(ConstValue::U64(1))], Some(c_loc), b_next);
            cur = b_next;
            assign(
                &mut f,
                cur,
                p_loc,
                Rvalue::BinaryOp {
                    op: BinOp::BitOr,
                    lhs: Operand::copy_local(lhi),
                    rhs: Operand::copy_local(c_loc),
                },
            );
            let b_next2 = f.add_block();
            call_ret(&mut f, cur, spawn_w, vec![Operand::copy_local(sc), Operand::copy_local(p_loc)], Some(tid), b_next2);
            cur = b_next2;
            chans.push(c_loc);
        }
        for c_loc in &chans {
            let b_next = f.add_block();
            call_ret(&mut f, cur, spawn_s, vec![Operand::copy_local(sc), Operand::copy_local(*c_loc)], Some(tid), b_next);
            cur = b_next;
        }
        let b_j = f.add_block();
        call_ret(&mut f, cur, scope_join, vec![Operand::copy_local(sc)], Some(jrc), b_j);
        cur = b_j;
        for c_loc in chans {
            let b_next = f.add_block();
            call_ret(&mut f, cur, chan_drop, vec![Operand::copy_local(c_loc)], None, b_next);
            cur = b_next;
        }
        f.block_mut(cur).set_term(Terminator::Goto(b_end));
        ret_val(&mut f, b_end, Operand::copy_local(jrc));
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify many net_wait");

    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session
        .call_by_name_with_caps("main", vec![Value::U64(lh)], &mut caps)
        .expect("run");
    assert_eq!(got, Value::I32(0));
    assert_eq!(session.coro_spawned_count(), (n * 2) as u64);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}

#[test]
fn net_wait_cancel_and_discard_reclaim_frames() {
    let mut m = Module::new("s04_net_wait_cancel_discard");
    let (net_wait, chan_new, _, stream_tid, stream_vec_ty, ready_tid, ready_vec_ty) =
        add_net_wait_intrinsics(&mut m, Type::U64);
    let chan_drop = add_intr(
        &mut m,
        "chan_drop",
        vec![("ch", Type::U64)],
        Type::Unit,
        MirIntrinsic::ChanDrop,
    );
    let atomic_new = add_intr(
        &mut m,
        "atomic_new",
        vec![("v", Type::U64)],
        Type::U64,
        MirIntrinsic::AtomicU64New,
    );
    let atomic_add = add_intr(
        &mut m,
        "atomic_add",
        vec![("a", Type::U64), ("v", Type::U64)],
        Type::U64,
        MirIntrinsic::AtomicU64FetchAdd,
    );
    let atomic_drop = add_intr(
        &mut m,
        "atomic_drop",
        vec![("a", Type::U64)],
        Type::Unit,
        MirIntrinsic::AtomicU64Drop,
    );
    let scope_new = add_intr(&mut m, "scope_new", vec![], Type::U64, MirIntrinsic::TaskScopeNew);
    let scope_limit = add_intr(
        &mut m,
        "scope_limit",
        vec![("s", Type::U64), ("n", Type::U64), ("running", Type::Bool)],
        Type::Unit,
        MirIntrinsic::TaskScopeSetLimit,
    );
    let scope_join = add_intr(
        &mut m,
        "scope_join",
        vec![("s", Type::U64)],
        Type::I32,
        MirIntrinsic::TaskScopeJoin,
    );
    let on_cancel = {
        let mut f = Function::new("on_cancel", Type::Unit, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Print {
            format: PrintFormat::Signed,
            value: Some(Operand::Const(ConstValue::I32(2))),
            newline: true,
            span: sp(),
        });
        ret_val(&mut f, bb, Operand::Const(ConstValue::Unit));
        m.add_function(f)
    };
    let discard = {
        let mut f = Function::new("discard", Type::Unit, sp());
        f.add_param("ctx", Type::U64, false, sp());
        let bb = f.add_block();
        f.block_mut(bb).push(Statement::Print {
            format: PrintFormat::Signed,
            value: Some(Operand::Const(ConstValue::I32(1))),
            newline: true,
            span: sp(),
        });
        ret_val(&mut f, bb, Operand::Const(ConstValue::Unit));
        m.add_function(f)
    };
    let worker = {
        let mut f = Function::new("cancel_worker", Type::I32, sp());
        let packed = f.add_param("packed", Type::U64, false, sp());
        let ah = f.add_local("ah", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let idx = f.add_local("idx", Type::U64, false, sp());
        let is_fail = f.add_local("is_fail", Type::Bool, false, sp());
        let conns = f.add_local("conns", stream_vec_ty.clone(), true, sp());
        let conns_ref = f.add_local(
            "conns_ref",
            Type::Ref {
                mutable: false,
                inner: Box::new(stream_vec_ty),
            },
            false,
            sp(),
        );
        let out_stream = f.add_local("out_stream", Type::U64, true, sp());
        let stream_ref = f.add_local(
            "stream_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let out_ready = f.add_local("out_ready", ready_vec_ty.clone(), true, sp());
        let ready_ref = f.add_local(
            "ready_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(ready_vec_ty),
            },
            false,
            sp(),
        );
        let out_msg = f.add_local("out_msg", Type::U64, true, sp());
        let msg_ref = f.add_local(
            "msg_ref",
            Type::Ref {
                mutable: true,
                inner: Box::new(Type::U64),
            },
            false,
            sp(),
        );
        let kind = f.add_local("kind", Type::U32, false, sp());
        let b0 = f.add_block();
        let b1 = f.add_block();
        let b_wait = f.add_block();
        let b_after = f.add_block();
        let b_fail = f.add_block();
        assign(
            &mut f,
            b0,
            ah,
            Rvalue::BinaryOp {
                op: BinOp::Shr,
                lhs: Operand::copy_local(packed),
                rhs: Operand::Const(ConstValue::U32(32)),
            },
        );
        assign(
            &mut f,
            b0,
            ch,
            Rvalue::BinaryOp {
                op: BinOp::BitAnd,
                lhs: Operand::copy_local(packed),
                rhs: Operand::Const(ConstValue::U64(0xFFFF_FFFF)),
            },
        );
        call_ret(
            &mut f,
            b0,
            atomic_add,
            vec![Operand::copy_local(ah), Operand::Const(ConstValue::U64(1))],
            Some(idx),
            b1,
        );
        assign(
            &mut f,
            b1,
            is_fail,
            Rvalue::BinaryOp {
                op: BinOp::Eq,
                lhs: Operand::copy_local(idx),
                rhs: Operand::Const(ConstValue::U64(1)),
            },
        );
        f.block_mut(b1).set_term(Terminator::Branch {
            cond: Operand::copy_local(is_fail),
            then_block: b_fail,
            else_block: b_wait,
            span: sp(),
        });
        assign(
            &mut f,
            b_wait,
            conns,
            Rvalue::TableNew {
                table_id: stream_tid,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
        );
        assign(
            &mut f,
            b_wait,
            conns_ref,
            Rvalue::Borrow {
                mutable: false,
                place: Place::local(conns),
            },
        );
        assign(&mut f, b_wait, out_stream, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b_wait,
            stream_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_stream),
            },
        );
        assign(
            &mut f,
            b_wait,
            out_ready,
            Rvalue::TableNew {
                table_id: ready_tid,
                capacity: Operand::Const(ConstValue::U32(0)),
            },
        );
        assign(
            &mut f,
            b_wait,
            ready_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_ready),
            },
        );
        assign(&mut f, b_wait, out_msg, Rvalue::Use(Operand::Const(ConstValue::U64(0))));
        assign(
            &mut f,
            b_wait,
            msg_ref,
            Rvalue::Borrow {
                mutable: true,
                place: Place::local(out_msg),
            },
        );
        call_ret(
            &mut f,
            b_wait,
            net_wait,
            vec![
                Operand::Const(ConstValue::U64(0)),
                Operand::Move(Place::local(conns_ref)),
                Operand::copy_local(ch),
                Operand::Const(ConstValue::U64(u64::MAX)),
                Operand::Move(Place::local(stream_ref)),
                Operand::Move(Place::local(ready_ref)),
                Operand::Move(Place::local(msg_ref)),
            ],
            Some(kind),
            b_after,
        );
        f.block_mut(b_after).push(Statement::Drop {
            place: Place::local(conns),
            span: sp(),
        });
        f.block_mut(b_after).push(Statement::Drop {
            place: Place::local(out_ready),
            span: sp(),
        });
        ret_val(&mut f, b_after, Operand::Const(ConstValue::I32(0)));
        ret_val(&mut f, b_fail, Operand::Const(ConstValue::I32(17)));
        m.add_function(f)
    };
    let spawn = add_intr(
        &mut m,
        "spawn",
        vec![("s", Type::U64), ("ch", Type::U64)],
        Type::U64,
        MirIntrinsic::TaskSpawn {
            task_fn: worker,
            on_cancel: Some(on_cancel),
            discard: Some(discard),
        },
    );
    let entry = {
        let mut f = Function::new("main", Type::I32, sp());
        let ah = f.add_local("ah", Type::U64, false, sp());
        let ch = f.add_local("ch", Type::U64, false, sp());
        let sc = f.add_local("sc", Type::U64, false, sp());
        let tid = f.add_local("tid", Type::U64, true, sp());
        let jrc = f.add_local("jrc", Type::I32, false, sp());
        let ahi = f.add_local("ahi", Type::U64, false, sp());
        let packed = f.add_local("packed", Type::U64, false, sp());
        let b = (0..10).map(|_| f.add_block()).collect::<Vec<_>>();
        call_ret(&mut f, b[0], atomic_new, vec![Operand::Const(ConstValue::U64(0))], Some(ah), b[1]);
        call_ret(&mut f, b[1], chan_new, vec![Operand::Const(ConstValue::U64(1))], Some(ch), b[2]);
        assign(
            &mut f,
            b[2],
            ahi,
            Rvalue::BinaryOp {
                op: BinOp::Shl,
                lhs: Operand::copy_local(ah),
                rhs: Operand::Const(ConstValue::U32(32)),
            },
        );
        assign(
            &mut f,
            b[2],
            packed,
            Rvalue::BinaryOp {
                op: BinOp::BitOr,
                lhs: Operand::copy_local(ahi),
                rhs: Operand::copy_local(ch),
            },
        );
        call_ret(&mut f, b[2], scope_new, vec![], Some(sc), b[3]);
        call_ret(
            &mut f,
            b[3],
            scope_limit,
            vec![
                Operand::copy_local(sc),
                Operand::Const(ConstValue::U64(1)),
                Operand::Const(ConstValue::Bool(true)),
            ],
            None,
            b[4],
        );
        for i in 0..3 {
            call_ret(
                &mut f,
                b[4 + i],
                spawn,
                vec![Operand::copy_local(sc), Operand::copy_local(packed)],
                Some(tid),
                b[5 + i],
            );
        }
        call_ret(&mut f, b[7], scope_join, vec![Operand::copy_local(sc)], Some(jrc), b[8]);
        call_ret(&mut f, b[8], chan_drop, vec![Operand::copy_local(ch)], None, b[9]);
        let b_end = f.add_block();
        call_ret(&mut f, b[9], atomic_drop, vec![Operand::copy_local(ah)], None, b_end);
        ret_val(&mut f, b_end, Operand::copy_local(jrc));
        m.add_function(f)
    };
    m.entry_points.push(entry);
    verify_module(&m).expect("verify cancel_discard net_wait");

    let mut session = LiveSession::new(m, JitOptions::default()).expect("session");
    let got = session.call_by_name("main", vec![]).expect("run");
    assert_eq!(got, Value::I32(17));
    let stdout = session.take_stdout();
    let mut lines: Vec<&str> = stdout.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, vec!["1", "2", "2"]);
    assert_eq!(session.coro_spawned_count(), 3);
    assert_eq!(session.fiber_spawned_count(), 0);
    assert_eq!(session.coro_live_frame_bytes(), 0);
}
