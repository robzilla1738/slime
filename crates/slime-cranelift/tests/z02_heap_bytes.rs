//! Allocation requests remain observable after drops, capacity reuse, and warm calls.
use slime_cranelift::{CraneliftError, JitOptions, LiveSession, TieredOptions, TieredSession};
use slime_mir::*;
use slime_vm::Value;

fn workload(intrinsic: MirIntrinsic) -> (Module, FuncId) {
    let mut m = Module::new("heap_requests");
    let span = Span::synthetic();
    let mut counter = Function::new("counter", Type::U64, span);
    counter.intrinsic = Some(intrinsic);
    let query = m.add_function(counter);
    let bytes = m.add_table_type("bytes", Type::U32);
    m.table_types[bytes.index()].buffer = Some(BufferLayout {
        narrow_bits: Some(8),
    });
    let packed = m.add_table("packed", bytes);
    let words = m.add_table_type("words", Type::U64);
    let table = m.add_table("table", words);
    let fields = m.add_table_type("fields", Type::U32);
    let mut f = Function::new("allocate", Type::U64, span);
    f.is_pub = true;
    let init = f.add_block();
    let end = f.add_block();
    let result = f.add_local("result", Type::U64, false, span);
    let size = |n| Operand::Const(ConstValue::U32(n));
    let mut assign = |name: &str, ty, rvalue| {
        let local = f.add_local(name, ty, true, span);
        let place = Place::local(local);
        f.block_mut(init).push(Statement::Assign {
            place: place.clone(),
            rvalue,
            span,
        });
        place
    };
    let buffer = assign(
        "buffer",
        Type::Table(bytes),
        Rvalue::TableNew {
            table_id: packed,
            capacity: size(2),
        },
    );
    let rows = assign(
        "rows",
        Type::Table(words),
        Rvalue::TableNew {
            table_id: table,
            capacity: size(2),
        },
    );
    let cols = assign(
        "cols",
        Type::Columns(fields),
        Rvalue::ColumnsNew {
            elem_type: fields,
            capacity: size(3),
        },
    );
    for additional in [2, 3, 4, 32] {
        f.block_mut(init).push(Statement::TableReserve {
            table: buffer.clone(),
            additional: size(additional),
            span,
        });
    }
    for place in [buffer, rows, cols] {
        f.block_mut(init).push(Statement::Drop { place, span });
    }
    f.block_mut(init).set_term(Terminator::Call {
        callee: Operand::FuncRef(query),
        args: vec![],
        dst: Some(Place::local(result)),
        next: end,
        span,
    });
    f.block_mut(end).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    let allocate = m.add_function(f);
    (m, allocate)
}

fn session(intrinsic: MirIntrinsic) -> LiveSession {
    let (mut m, _) = workload(intrinsic);
    verify_all(&mut m).expect("verified requests");
    LiveSession::new(m, JitOptions::default()).expect("compile requests")
}

#[test]
fn count_control() {
    let mut jit = session(MirIntrinsic::HeapAllocs);
    for n in [1, 2] {
        assert_eq!(
            jit.call_by_name("allocate", vec![]).expect("allocate"),
            Value::U64(n * 5)
        );
    }
}

#[test]
fn requested_bytes_include_whole_replacements() {
    let mut jit = session(MirIntrinsic::HeapBytes);
    let requested = 2 + 4 + 32 + 2 * (16 + 8) + 3 * 4;
    for n in [1, 2] {
        assert_eq!(
            jit.call_by_name("allocate", vec![]).expect("allocate"),
            Value::U64(n * requested)
        );
        assert_eq!(jit.alloc_bytes(), n * requested);
    }
}

#[test]
fn failed_requests_preserve_only_preceding_successful_bytes() {
    for (nth, expected) in [(1, 0), (2, 2), (3, 50), (4, 62), (5, 66)] {
        let mut jit = session(MirIntrinsic::HeapBytes);
        jit.set_alloc_fail_on(nth);
        assert!(matches!(
            jit.call_by_name("allocate", vec![]),
            Err(CraneliftError::Trap {
                code: TrapCode::OutOfMemory,
                ..
            })
        ));
        assert_eq!(jit.alloc_bytes(), expected);
    }
}

#[test]
fn tiered_calls_share_bytes_within_one_execution() {
    let (mut m, allocate) = workload(MirIntrinsic::HeapBytes);
    let span = Span::synthetic();
    let mut f = Function::new("twice", Type::U64, span);
    f.is_pub = true;
    let result = f.add_local("bytes", Type::U64, true, span);
    let mut block = f.add_block();
    for _ in 0..2 {
        let next = f.add_block();
        f.block_mut(block).set_term(Terminator::Call {
            callee: Operand::FuncRef(allocate),
            args: vec![],
            dst: Some(Place::local(result)),
            next,
            span,
        });
        block = next;
    }
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(result),
        span,
    });
    m.add_function(f);
    verify_all(&mut m).expect("verified tiered wrapper");
    let mut tiered = TieredSession::new_verified(
        m,
        TieredOptions {
            call_threshold: 32,
            ..Default::default()
        },
    )
    .expect("tiered session");
    tiered
        .compile_reachable(allocate)
        .expect("compile callee only");
    for runs in 1..=2 {
        assert_eq!(
            tiered.call_by_name("twice", vec![]).expect("tiered call"),
            Value::U64(196)
        );
        assert_eq!(tiered.stats().jit_calls, runs * 2);
        assert_eq!(tiered.stats().vm_calls, runs);
    }
}

#[test]
fn packed_halfwords_and_heap_cells_have_distinct_widths() {
    let span = Span::synthetic();
    let mut m = Module::new("payloads");
    let half = m.add_table_type("half", Type::U32);
    m.table_types[half.index()].buffer = Some(BufferLayout {
        narrow_bits: Some(16),
    });
    let halfwords = m.add_table("halfwords", half);
    let mut f = Function::new("build", Type::Unit, span);
    f.is_pub = true;
    let block = f.add_block();
    let buffer = f.add_local("buffer", Type::Table(half), true, span);
    let ptr = f.add_local(
        "ptr",
        Type::Ref {
            mutable: true,
            inner: Box::new(Type::U64),
        },
        false,
        span,
    );
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(buffer),
        rvalue: Rvalue::TableNew {
            table_id: halfwords,
            capacity: Operand::Const(ConstValue::U32(13)),
        },
        span,
    });
    f.block_mut(block).push(Statement::Assign {
        place: Place::local(ptr),
        rvalue: Rvalue::Alloc {
            ty: Type::U64,
            count: Operand::Const(ConstValue::U32(3)),
        },
        span,
    });
    f.block_mut(block).push(Statement::Drop {
        place: Place::local(buffer),
        span,
    });
    f.block_mut(block).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span,
    });
    m.add_function(f);
    verify_all(&mut m).expect("valid halfwords and cells");
    let mut jit = LiveSession::new(m, JitOptions::default()).expect("JIT");
    jit.call_by_name("build", vec![]).expect("allocate");
    assert_eq!(jit.alloc_bytes(), 13 * 2 + 3 * 8);
}
