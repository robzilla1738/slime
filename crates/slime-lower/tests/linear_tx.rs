//! End-to-end compile-time transaction safety and independent MIR linearity tests.

use slime_lower::{compile_to_mir, verify_mir};
use slime_mir::{
    verify_all, AggregateKind, ConstValue, EnumDef, EnumId, FieldDef, Function, LocalId, Module,
    Operand, Place, Rvalue, Span, Statement, StructDef, StructId, Terminator, Type, VariantDef,
};

fn compile_and_verify(name: &str, src: &str) -> Result<Module, Vec<String>> {
    let mut mir = compile_to_mir(name, src)
        .map_err(|ds| ds.into_iter().filter_map(|d| d.code.map(|c| c.as_str().to_owned())).collect::<Vec<_>>())?;
    verify_mir(&mut mir)
        .map_err(|ds| ds.into_iter().filter_map(|d| d.code.map(|c| c.as_str().to_owned())).collect::<Vec<_>>())?;
    Ok(mir)
}

const ORDER_AND_STREAM_MODEL: &str = r#"
@linear
pub struct Tx {
    pub tx_id: i64,
    pub order_rows: i32,
    pub balance_delta: i64,
    pub committed: bool,
}

impl Tx {
    pub fn begin(tx_id: i64) -> Tx {
        Tx {
            tx_id: tx_id,
            order_rows: 0,
            balance_delta: 0,
            committed: false,
        }
    }

    pub fn write_order(mut self, amount_cents: i64) {
        self.order_rows = self.order_rows + 1
        self.balance_delta = self.balance_delta + amount_cents
    }

    pub fn commit(take self) -> Result<i64, i32> {
        let Tx { tx_id, order_rows, balance_delta, committed: _ } = self
        if order_rows > 0 && balance_delta >= 0 {
            Ok(tx_id + balance_delta)
        } else {
            Err(-1)
        }
    }

    pub fn rollback(take self) -> i32 {
        let Tx { tx_id: _, order_rows, balance_delta: _, committed: _ } = self
        order_rows
    }
}

@linear
pub struct StreamCommit {
    pub fd: i32,
    pub bytes_written: i64,
    pub last_errno: i32,
}

impl StreamCommit {
    pub fn open(fd: i32) -> StreamCommit {
        StreamCommit {
            fd: fd,
            bytes_written: 0,
            last_errno: 0,
        }
    }

    pub fn write_chunk(mut self, len: i64) {
        self.bytes_written = self.bytes_written + len
    }

    pub fn commit_and_close(take self, do_fsync: bool) -> Result<i64, i32> {
        let StreamCommit { fd: _, bytes_written, last_errno } = self
        if last_errno != 0 {
            Err(last_errno)
        } else if do_fsync && bytes_written >= 0 {
            Ok(bytes_written)
        } else {
            Ok(bytes_written)
        }
    }

    pub fn cancel_and_close(take self) -> i32 {
        let StreamCommit { fd, bytes_written: _, last_errno: _ } = self
        fd
    }
}
"#;

#[test]
fn atomic_order_tx_and_stream_commit_verify_cleanly() {
    let src = format!(
        r#"{ORDER_AND_STREAM_MODEL}
pub fn apply_order_atomic(tx_id: i64, amount_cents: i64, allow: bool) -> Result<i64, i32> {{
    let mut tx = Tx.begin(tx_id)
    tx.write_order(amount_cents)
    if allow {{
        let receipt = tx.commit()?
        Ok(receipt)
    }} else {{
        let _ = tx.rollback()
        Err(-2)
    }}
}}

pub fn write_stream_atomic(fd: i32, n: i64, ok: bool) -> Result<i64, i32> {{
    let mut stream = StreamCommit.open(fd)
    stream.write_chunk(n)
    if ok {{
        let total = stream.commit_and_close(true)?
        Ok(total)
    }} else {{
        let _ = stream.cancel_and_close()
        Err(-3)
    }}
}}

pub fn commit_opt_guarded(take opt: Option<Tx>) -> i64 {{
    match opt {{
        Some(tx) if tx.order_rows > 0 => match tx.commit() {{
            Ok(v) => v,
            Err(_) => -1,
        }},
        Some(tx) => {{ let _ = tx.rollback(); 0 }},
        None => 0,
    }}
}}
"#
    );
    let mir = compile_and_verify("linear_tx_ok", &src).expect("valid atomic tx/stream must verify");
    assert!(mir.has_linear_types());
    assert_eq!(mir.linear_structs.len(), 2);
}

#[test]
fn split_transaction_mutation_caught_at_compile_time() {
    let split_tx = format!(
        r#"{ORDER_AND_STREAM_MODEL}
fn inject_fault(fail: bool) -> Result<i32, i32> {{
    if fail {{ Err(5) }} else {{ Ok(0) }}
}}

pub fn split_order_tx(tx_id: i64, amount_cents: i64, fail: bool) -> Result<i64, i32> {{
    let mut tx = Tx.begin(tx_id)
    tx.write_order(amount_cents)
    // Fault path returns early without rollback() or commit()!
    let _ = inject_fault(fail)?
    tx.commit()
}}
"#
    );
    let errs = compile_and_verify("split_tx", &split_tx).expect_err("split-transaction must fail at compile time");
    assert!(
        errs.contains(&"E_LINEAR_UNCONSUMED".to_owned()),
        "expected E_LINEAR_UNCONSUMED, got {errs:?}"
    );

    let dropped_stream = format!(
        r#"{ORDER_AND_STREAM_MODEL}
pub fn leaked_stream_handle(fd: i32, len: i64, abort_early: bool) -> i64 {{
    let mut stream = StreamCommit.open(fd)
    stream.write_chunk(len)
    if abort_early {{
        return -1
    }}
    match stream.commit_and_close(true) {{
        Ok(v) => v,
        Err(_) => -2,
    }}
}}
"#
    );
    let errs = compile_and_verify("leaked_stream", &dropped_stream)
        .expect_err("leaked StreamCommit handle must fail at compile time");
    assert!(
        errs.contains(&"E_LINEAR_UNCONSUMED".to_owned()),
        "expected E_LINEAR_UNCONSUMED, got {errs:?}"
    );
}

fn make_linear_mir_module() -> (Module, StructId) {
    let mut m = Module::new("mir_linear_test");
    let tx = m.add_struct(StructDef {
        id: StructId(0),
        name: "Tx".to_owned(),
        fields: vec![FieldDef {
            name: "id".to_owned(),
            ty: Type::I64,
            span: Span::synthetic(),
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: Span::synthetic(),
    });
    m.linear_structs.insert(tx);
    (m, tx)
}

#[test]
fn mir_verifier_independently_rejects_unconsumed_and_conflicting_linear() {
    // 1. Return without consuming linear param.
    let (mut m, tx) = make_linear_mir_module();
    let mut f = Function::new("leak_return", Type::I64, Span::synthetic());
    let p = f.add_param("tx", Type::Struct(tx), false, Span::synthetic());
    let b = f.add_block();
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Copy(Place::local(p).field(0)),
        span: Span::synthetic(),
    });
    m.add_function(f);
    let errs = verify_all(&mut m).expect_err("MIR must reject unconsumed linear param");
    assert!(errs.iter().any(|e| e.code == "E_LINEAR_UNCONSUMED"), "{errs:?}");

    // 2. Overwrite live linear local.
    let (mut m, tx) = make_linear_mir_module();
    let mut f = Function::new("leak_overwrite", Type::Unit, Span::synthetic());
    let l = f.add_local("tx", Type::Struct(tx), true, Span::synthetic());
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(l),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(tx),
            operands: vec![Operand::Const(ConstValue::I64(1))],
        },
        span: Span::synthetic(),
    });
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(l),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(tx),
            operands: vec![Operand::Const(ConstValue::I64(2))],
        },
        span: Span::synthetic(),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: Span::synthetic(),
    });
    m.add_function(f);
    let errs = verify_all(&mut m).expect_err("MIR must reject overwritten linear local");
    assert!(errs.iter().any(|e| e.code == "E_LINEAR_UNCONSUMED"), "{errs:?}");

    // 3. Implicit Drop on linear local.
    let (mut m, tx) = make_linear_mir_module();
    let mut f = Function::new("leak_drop", Type::Unit, Span::synthetic());
    let p = f.add_param("tx", Type::Struct(tx), false, Span::synthetic());
    let b = f.add_block();
    f.block_mut(b).push(Statement::Drop {
        place: Place::local(p),
        span: Span::synthetic(),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: Span::synthetic(),
    });
    m.add_function(f);
    let errs = verify_all(&mut m).expect_err("MIR must reject Drop on linear local");
    assert!(errs.iter().any(|e| e.code == "E_LINEAR_UNCONSUMED"), "{errs:?}");

    // 4. Forged unpacked_linear_temps containing an unmoved linear field.
    let (mut m, tx) = make_linear_mir_module();
    let wrap = m.add_struct(StructDef {
        id: StructId(0),
        name: "Wrap".to_owned(),
        fields: vec![FieldDef {
            name: "inner".to_owned(),
            ty: Type::Struct(tx),
            span: Span::synthetic(),
            default_value: None,
        }],
        is_copy: false,
        is_world: false,
        span: Span::synthetic(),
    });
    let mut f = Function::new("forged_unpack", Type::Unit, Span::synthetic());
    let p = f.add_param("tx", Type::Struct(tx), false, Span::synthetic());
    let w = f.add_local("w", Type::Struct(wrap), false, Span::synthetic());
    let b = f.add_block();
    f.block_mut(b).push(Statement::Assign {
        place: Place::local(w),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(wrap),
            operands: vec![Operand::Move(Place::local(p))],
        },
        span: Span::synthetic(),
    });
    f.block_mut(b).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: Span::synthetic(),
    });
    let fid = m.add_function(f);
    m.unpacked_linear_temps.entry(fid).or_default().insert(w);
    let errs = verify_all(&mut m).expect_err("MIR must reject forged unpacked temp");
    assert!(errs.iter().any(|e| e.code == "E_LINEAR_UNCONSUMED"), "{errs:?}");

    // 5. Conflicting @copy + @linear on enum.
    let mut m = Module::new("mir_linear_copy");
    let e = m.add_enum(EnumDef {
        id: EnumId(0),
        name: "Bad".to_owned(),
        variants: vec![VariantDef {
            name: "A".to_owned(),
            payload: vec![],
            span: Span::synthetic(),
        }],
        is_copy: true,
        span: Span::synthetic(),
    });
    m.linear_enums.insert(e);
    let errs = verify_all(&mut m).expect_err("MIR must reject @copy + @linear");
    assert!(errs.iter().any(|e| e.code == "E_LINEAR_COPY"), "{errs:?}");
    let _ = LocalId(0);
}
