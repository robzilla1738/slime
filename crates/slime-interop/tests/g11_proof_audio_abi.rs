//! G11 proof-first tests for audio cartridge real-time profile enforcement,
//! layout validation, and generated AudioWorklet host-buffer/SPSC safety.

use std::process::Command;

use slime_interop::{
    extract_audio_contract, verify_audio_no_alloc, AbiField, AbiFunc, AbiParam, AbiStruct,
    AbiType, ExportModule, TargetAbi,
};
use slime_mir::{
    ConstValue, Function, GlobalDef, MirIntrinsic, Module, Operand, Span, Statement, Terminator,
    Type,
};

const SP: Span = Span::new(1, 1, 10);

fn minimal_audio_export() -> ExportModule {
    ExportModule {
        name: "g11_dsp".to_owned(),
        structs: vec![
            AbiStruct {
                name: "DspState".to_owned(),
                fields: vec![AbiField {
                    name: "phase".to_owned(),
                    ty: AbiType::F32,
                    doc: None,
                }],
                doc: None,
            },
            AbiStruct {
                name: "DspParams".to_owned(),
                fields: vec![AbiField {
                    name: "gain".to_owned(),
                    ty: AbiType::F32,
                    doc: None,
                }],
                doc: None,
            },
        ],
        enums: vec![],
        functions: vec![AbiFunc {
            name: "process".to_owned(),
            export_symbol: "dsp_process".to_owned(),
            params: vec![
                AbiParam { name: "state".to_owned(), ty: AbiType::Struct(slime_interop::StructId(0)) },
                AbiParam { name: "params".to_owned(), ty: AbiType::Struct(slime_interop::StructId(1)) },
                AbiParam { name: "sample_rate".to_owned(), ty: AbiType::F32 },
                AbiParam { name: "left".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: true } },
                AbiParam { name: "right".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: true } },
            ],
            ret: AbiType::Void,
            no_alloc: true,
            doc: None,
        }],
        handles: vec![],
        c_name_spans: Default::default(),
        doc: None,
        budget: Default::default(),
    }
}

fn minimal_mir_with_helper(helper: Option<Function>) -> Module {
    let mut m = Module::new("g11_dsp");
    let st = m.add_struct(slime_mir::StructDef {
        id: slime_mir::StructId(0),
        name: "DspState".to_owned(),
        fields: vec![slime_mir::FieldDef { name: "phase".to_owned(), ty: Type::F32, default_value: None, span: SP }],
        is_copy: true,
        is_world: false,
        span: SP,
    });
    let pa = m.add_struct(slime_mir::StructDef {
        id: slime_mir::StructId(1),
        name: "DspParams".to_owned(),
        fields: vec![slime_mir::FieldDef { name: "gain".to_owned(), ty: Type::F32, default_value: None, span: SP }],
        is_copy: true,
        is_world: false,
        span: SP,
    });
    let helper_id = helper.map(|h| m.add_function(h));
    let mut proc_fn = Function::new("process", Type::Unit, SP);
    proc_fn.is_no_alloc = true;
    proc_fn.add_param("state", Type::Ref { inner: Box::new(Type::Struct(st)), mutable: true }, false, SP);
    proc_fn.add_param("params", Type::Struct(pa), false, SP);
    proc_fn.add_param("sample_rate", Type::F32, false, SP);
    proc_fn.add_param("left", Type::Slice { elem: Box::new(Type::F32), mutable: true }, false, SP);
    proc_fn.add_param("right", Type::Slice { elem: Box::new(Type::F32), mutable: true }, false, SP);
    let b0 = proc_fn.add_block();
    if let Some(hid) = helper_id {
        let b1 = proc_fn.add_block();
        proc_fn.block_mut(b0).set_term(Terminator::Call {
            callee: Operand::FuncRef(hid),
            args: vec![],
            dst: None,
            next: b1,
            span: SP,
        });
        proc_fn.block_mut(b1).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    } else {
        proc_fn.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    }
    m.add_function(proc_fn);
    m
}

#[test]
fn passing_control_clean_audio_cartridge_extracts() {
    let exp = minimal_audio_export();
    let mir = minimal_mir_with_helper(None);
    assert!(verify_audio_no_alloc(&exp, &mir).is_ok());
    let contract = extract_audio_contract(&exp, &mir, TargetAbi::NATIVE64).expect("clean contract");
    assert_eq!(contract.params.len(), 1);
    assert_eq!(contract.state.byte_size, 4);
}

#[test]
fn audio_cartridge_rejects_blocking_recursion_and_hidden_init() {
    let exp = minimal_audio_export();

    let mut lock_rel = Function::new("unlock_hidden", Type::Unit, SP);
    lock_rel.intrinsic = Some(MirIntrinsic::LockRelease);
    let b0 = lock_rel.add_block();
    lock_rel.block_mut(b0).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let mir_lock = minimal_mir_with_helper(Some(lock_rel));
    let err_lock = verify_audio_no_alloc(&exp, &mir_lock).expect_err("LockRelease must fail audio RT check");
    assert!(err_lock.iter().any(|m| m.contains("dsp_process") && m.contains("unlock_hidden")), "{err_lock:?}");

    let mut mir_rec = minimal_mir_with_helper(None);
    let pid = mir_rec.functions[0].id;
    let p_entry = mir_rec.functions[0].entry_block;
    let p_next = mir_rec.functions[0].add_block();
    mir_rec.functions[0].block_mut(p_entry).set_term(Terminator::Call {
        callee: Operand::FuncRef(pid),
        args: vec![],
        dst: None,
        next: p_next,
        span: SP,
    });
    mir_rec.functions[0].block_mut(p_next).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let err_rec = verify_audio_no_alloc(&exp, &mir_rec).expect_err("recursion must fail audio RT check");
    assert!(err_rec.iter().any(|m| m.contains("dsp_process") && m.contains("recursion")), "{err_rec:?}");

    let mut mir_init = minimal_mir_with_helper(None);
    let gid = mir_init.add_global(GlobalDef {
        id: slime_mir::GlobalId(0),
        name: "LAZY_TABLE_READY".to_owned(),
        ty: Type::Bool,
        init: ConstValue::Bool(false),
        is_param: false,
        is_mut: true,
        span: SP,
    });
    let mut init_h = Function::new("init_lut", Type::Unit, SP);
    let ib = init_h.add_block();
    init_h.block_mut(ib).push(Statement::WriteGlobal { global: gid, value: Operand::Const(ConstValue::Bool(true)), span: SP });
    init_h.block_mut(ib).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let hid = mir_init.add_function(init_h);
    let pe = mir_init.functions[0].entry_block;
    let pn = mir_init.functions[0].add_block();
    mir_init.functions[0].block_mut(pe).set_term(Terminator::Call {
        callee: Operand::FuncRef(hid),
        args: vec![],
        dst: None,
        next: pn,
        span: SP,
    });
    mir_init.functions[0].block_mut(pn).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let err_init = verify_audio_no_alloc(&exp, &mir_init).expect_err("hidden init must fail audio RT check");
    assert!(err_init.iter().any(|m| m.contains("dsp_process") && m.contains("LAZY_TABLE_READY")), "{err_init:?}");

    let mut try_rx = Function::new("poll_chan", Type::Unit, SP);
    try_rx.intrinsic = Some(MirIntrinsic::ChanTryRecv { elem_ty: Type::I32 });
    let tb = try_rx.add_block();
    try_rx.block_mut(tb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: SP });
    let mir_try = minimal_mir_with_helper(Some(try_rx));
    let err_try = extract_audio_contract(&exp, &mir_try, TargetAbi::NATIVE64)
        .expect_err("ChanTryRecv locks mutexes and must fail audio contract");
    assert!(err_try.to_string().contains("E_BLOCKING_IN_REAL_TIME"), "{err_try}");
}

#[test]
fn worklet_validates_host_buffer_aliasing_length_and_spsc_bounds() {
    let exp = minimal_audio_export();
    let mir = minimal_mir_with_helper(None);
    let contract = extract_audio_contract(&exp, &mir, TargetAbi::WASM32).expect("contract");
    let files = slime_interop::emit_worklet_cartridge(&exp, &contract, |_, _| slime_interop::Passing::Value)
        .expect("worklet files");
    let dir = std::env::temp_dir().join(format!("g11_worklet_proof_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let mjs = dir.join("g11.worklet.mjs");
    std::fs::write(&mjs, &files.processor_mjs).expect("write mjs");
    let ring_mjs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../runtime/slime-rt-web/slime_worklet.mjs");
    let script = r#"
import { pathToFileURL } from "node:url";
const mod = await import(pathToFileURL(process.argv[1]).href);
const ringMod = await import(pathToFileURL(process.argv[2]).href);
const src = mod.SlimeG11DspProcessor.prototype.process.toString();
const checks = [
  ["aliased outL===outR", src.includes("outL === outR")],
  ["mismatched outR.length", src.includes("outR.length !== frames")],
  ["bounded SPSC ring drain", src.includes("this._ringCap") && (src.includes("drained") || src.includes("pending"))],
];
const failed = checks.filter(([, ok]) => !ok).map(([name]) => name);
if (failed.length) {
  console.error("missing worklet checks:", failed.join(", "));
  process.exit(1);
}
const dummyWasm = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
for (const bad of [{ sampleRate: -48000 }, { sampleRate: 0 }, { sampleRate: NaN }, { maxBlockFrames: 0 }, { maxBlockFrames: -16 }, { maxBlockFrames: 1.5 }]) {
  let threw = false;
  try {
    new mod.SlimeG11DspProcessor({ processorOptions: { wasmBytes: dummyWasm, ...bad } });
  } catch (e) {
    threw = e instanceof RangeError;
  }
  if (!threw) {
    console.error("expected RangeError for", bad);
    process.exit(1);
  }
}
const prod = new ringMod.SlimeSpscRing({ capacity: 64, strideBytes: 32 });
const attached = new ringMod.SlimeSpscRing({ buffer: prod.buffer });
if (attached.capacity !== 64 || attached.strideBytes !== 32) {
  console.error("attach mismatch:", attached.capacity, attached.strideBytes);
  process.exit(1);
}
for (const badOpt of [{ capacity: 32 }, { strideBytes: 16 }]) {
  let threw = false;
  try {
    new ringMod.SlimeSpscRing({ buffer: prod.buffer, ...badOpt });
  } catch (e) {
    threw = e instanceof RangeError;
  }
  if (!threw) {
    console.error("expected RangeError for mismatched attach", badOpt);
    process.exit(1);
  }
}
"#;
    let out = Command::new("node")
        .args(["--input-type=module", "-e", script])
        .arg(&mjs)
        .arg(&ring_mjs)
        .output()
        .expect("node");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "worklet missing host-buffer/SPSC guards:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
