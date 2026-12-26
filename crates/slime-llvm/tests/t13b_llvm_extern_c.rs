//! T13b native LLVM `extern "c"` parity test: compiles a single `slime_mir::Module`
//! declaring `libz::crc32`, `libsqlite3::sqlite3_libversion_number`, `sqlite3_open`,
//! and `sqlite3_close`, links `-lz -lsqlite3`, executes natively, and checks parity with `slime-vm`.

#[cfg(unix)]
#[test]
fn t13b_llvm_native_links_and_runs_libz_and_sqlite3() {
    use std::env;
    use std::fs;
    use std::process::Command;

    use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
    use slime_mir::{
        verify_module, AggregateKind, BinOp, ConstValue, ExternFnDef, FieldDef, Function, Module,
        Operand, Place, Rvalue, Span, Statement, StructDef, Terminator, Type,
    };
    use slime_vm::ffi::FfiFidelity;
    use slime_vm::{Value, Vm};

    let sp = || Span::new(0, 0, 1);
    let mut crc: u32 = 0xffff_ffff;
    for &b in b"12345678" {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    let want_crc = u64::from(!crc);

    let mut m = Module::new("t13b_llvm");
    let mem_str_sid = m.add_struct(StructDef {
        id: slime_mir::StructId(0),
        name: "MemStr".into(),
        fields: vec![
            FieldDef { name: "lo".into(), ty: Type::U64, span: sp(), default_value: None },
            FieldDef { name: "hi".into(), ty: Type::U32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    let eid_crc = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "crc32".into(),
        library: Some("libz".into()),
        params: vec![Type::U64, Type::Ref { mutable: false, inner: Box::new(Type::U64) }, Type::U32],
        param_is_mut_ptr: vec![false, false, false],
        ret: Type::U64,
    });
    let eid_ver = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "sqlite3_libversion_number".into(),
        library: Some("libsqlite3".into()),
        params: vec![],
        param_is_mut_ptr: vec![],
        ret: Type::I32,
    });
    let eid_open = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "sqlite3_open".into(),
        library: Some("libsqlite3".into()),
        params: vec![
            Type::Ref { mutable: false, inner: Box::new(Type::Struct(mem_str_sid)) },
            Type::Ref { mutable: true, inner: Box::new(Type::U64) },
        ],
        param_is_mut_ptr: vec![false, true],
        ret: Type::I32,
    });
    let eid_close = m.add_extern_fn(ExternFnDef {
        id: slime_mir::ExternFnId(0),
        symbol: "sqlite3_close".into(),
        library: Some("libsqlite3".into()),
        params: vec![Type::U64],
        param_is_mut_ptr: vec![false],
        ret: Type::I32,
    });

    let add_stub = |m: &mut Module, name: &str, params: Vec<(&str, Type)>, ret: Type, eid: slime_mir::ExternFnId| {
        let mut f = Function::new(name, ret, sp());
        for (pn, pt) in params {
            f.add_param(pn, pt, false, sp());
        }
        f.extern_c = Some(eid);
        m.add_function(f)
    };
    let f_crc = add_stub(&mut m, "ext_crc32", vec![("c", Type::U64), ("p", Type::Ref { mutable: false, inner: Box::new(Type::U64) }), ("n", Type::U32)], Type::U64, eid_crc);
    let f_ver = add_stub(&mut m, "ext_sq_ver", vec![], Type::I32, eid_ver);
    let f_open = add_stub(&mut m, "ext_sq_open", vec![("p", Type::Ref { mutable: false, inner: Box::new(Type::Struct(mem_str_sid)) }), ("d", Type::Ref { mutable: true, inner: Box::new(Type::U64) })], Type::I32, eid_open);
    let f_close = add_stub(&mut m, "ext_sq_close", vec![("d", Type::U64)], Type::I32, eid_close);

    let run = {
        let mut f = Function::new("run_t13b", Type::U64, sp());
        f.is_pub = true;
        let data = f.add_local("data", Type::U64, false, sp());
        let rd = f.add_local("rd", Type::Ref { mutable: false, inner: Box::new(Type::U64) }, false, sp());
        let crc_v = f.add_local("crc_v", Type::U64, false, sp());
        let ver = f.add_local("ver", Type::I32, false, sp());
        let path = f.add_local("path", Type::Struct(mem_str_sid), false, sp());
        let db = f.add_local("db", Type::U64, true, sp());
        let rp = f.add_local("rp", Type::Ref { mutable: false, inner: Box::new(Type::Struct(mem_str_sid)) }, false, sp());
        let rdb = f.add_local("rdb", Type::Ref { mutable: true, inner: Box::new(Type::U64) }, false, sp());
        let rc1 = f.add_local("rc1", Type::I32, false, sp());
        let rc2 = f.add_local("rc2", Type::I32, false, sp());
        let rc_sum = f.add_local("rc_sum", Type::I32, false, sp());
        let rc_u32 = f.add_local("rc_u32", Type::U32, false, sp());
        let tmp = f.add_local("tmp", Type::U64, false, sp());
        let out = f.add_local("out", Type::U64, false, sp());
        let b: Vec<_> = (0..5).map(|_| f.add_block()).collect();
        f.block_mut(b[0]).push(Statement::Assign { place: Place::local(data), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(u64::from_le_bytes(*b"12345678")))), span: sp() });
        f.block_mut(b[0]).push(Statement::Assign { place: Place::local(rd), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(data) }, span: sp() });
        f.block_mut(b[0]).set_term(Terminator::Call { callee: Operand::FuncRef(f_crc), args: vec![Operand::Const(ConstValue::U64(0)), Operand::copy_local(rd), Operand::Const(ConstValue::U32(8))], dst: Some(Place::local(crc_v)), next: b[1], span: sp() });
        f.block_mut(b[1]).set_term(Terminator::Call { callee: Operand::FuncRef(f_ver), args: vec![], dst: Some(Place::local(ver)), next: b[2], span: sp() });
        f.block_mut(b[2]).push(Statement::Assign {
            place: Place::local(path),
            rvalue: Rvalue::Aggregate { kind: AggregateKind::Struct(mem_str_sid), operands: vec![Operand::Const(ConstValue::U64(u64::from_le_bytes(*b":memory:"))), Operand::Const(ConstValue::U32(0))] },
            span: sp(),
        });
        f.block_mut(b[2]).push(Statement::Assign { place: Place::local(db), rvalue: Rvalue::Use(Operand::Const(ConstValue::U64(0))), span: sp() });
        f.block_mut(b[2]).push(Statement::Assign { place: Place::local(rp), rvalue: Rvalue::Borrow { mutable: false, place: Place::local(path) }, span: sp() });
        f.block_mut(b[2]).push(Statement::Assign { place: Place::local(rdb), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(db) }, span: sp() });
        f.block_mut(b[2]).set_term(Terminator::Call { callee: Operand::FuncRef(f_open), args: vec![Operand::copy_local(rp), Operand::copy_local(rdb)], dst: Some(Place::local(rc1)), next: b[3], span: sp() });
        f.block_mut(b[3]).set_term(Terminator::Call { callee: Operand::FuncRef(f_close), args: vec![Operand::copy_local(db)], dst: Some(Place::local(rc2)), next: b[4], span: sp() });
        f.block_mut(b[4]).push(Statement::Assign { place: Place::local(rc_sum), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(rc1), rhs: Operand::copy_local(rc2) }, span: sp() });
        f.block_mut(b[4]).push(Statement::Assign { place: Place::local(rc_u32), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::I32ToU32Wrap, operand: Operand::copy_local(rc_sum) }, span: sp() });
        f.block_mut(b[4]).push(Statement::Assign { place: Place::local(tmp), rvalue: Rvalue::Cast { kind: slime_mir::CastKind::U32ToU64, operand: Operand::copy_local(rc_u32) }, span: sp() });
        f.block_mut(b[4]).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::WrapAdd, lhs: Operand::copy_local(crc_v), rhs: Operand::copy_local(tmp) }, span: sp() });
        f.block_mut(b[4]).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        m.add_function(f)
    };
    m.entry_points = vec![run];
    verify_module(&m).expect("verify");

    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O2,
        trap_mode: TrapMode::TrapCode,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit");
    let dir = env::temp_dir().join(format!("slime_t13b_llvm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("t13b.ll");
    let hc = dir.join("h.c");
    let bin = dir.join("t13b");
    fs::write(&ll, &emitted.llvm_ir).expect("write ll");
    fs::write(
        &hc,
        format!(
            "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\nvoid __slime_trap(int32_t c){{ fprintf(stderr,\"trap %d\\n\",c); abort(); }}\nextern uint64_t run_t13b(void);\nint main(void){{ uint64_t r=run_t13b(); printf(\"%llu\\n\",(unsigned long long)r); return r=={want_crc}ULL?0:1; }}\n"
        ),
    )
    .expect("write h.c");
    let comp = Command::new("clang")
        .args(["-O2"])
        .arg(&ll)
        .arg(&hc)
        .args(["-lz", "-lsqlite3", "-o"])
        .arg(&bin)
        .output()
        .expect("clang");
    assert!(comp.status.success(), "clang failed:\n{}\nIR:\n{}", String::from_utf8_lossy(&comp.stderr), emitted.llvm_ir);
    let out = Command::new(&bin).output().expect("run");
    let _ = fs::remove_dir_all(&dir);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), want_crc.to_string());

    // VM parity on exact same MIR module.
    let mut vm = Vm::new(&m);
    vm.extern_c_mut().register("crc32", FfiFidelity::ValueLogged, move |_| Ok(Value::U64(want_crc)));
    vm.extern_c_mut().register("sqlite3_libversion_number", FfiFidelity::ValueLogged, |_| Ok(Value::I32(3_045_000)));
    vm.extern_c_mut().register("sqlite3_open", FfiFidelity::BoundaryTainted, |_| Ok(Value::I32(0)));
    vm.extern_c_mut().register("sqlite3_close", FfiFidelity::ValueLogged, |_| Ok(Value::I32(0)));
    assert_eq!(vm.call_by_name("run_t13b", vec![]).expect("vm"), Value::U64(want_crc));
    assert!(vm.is_boundary_tainted());
}
