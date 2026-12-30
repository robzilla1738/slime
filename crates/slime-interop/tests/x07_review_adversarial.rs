//! Independent blind adversarial tests for X07 audio ABI, CLAP descriptor, and worklet emitters.

use slime_interop::{
    emit_audio_manifest_json, emit_clap_descriptor_header, emit_worklet_cartridge,
    extract_audio_contract, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, ClapEmitOptions,
    ExportModule, Passing, StructId, TargetAbi,
};
use slime_mir::{ConstValue, Function, Module, Operand, Span, Terminator, Type};

const SP: Span = Span::new(1, 1, 10);

fn build_effect_pair(
    in_l_mut: bool,
    in_elem: AbiType,
    out_l_mut: bool,
    sr_ty: AbiType,
    with_event: bool,
) -> (ExportModule, Module) {
    let mut structs = vec![
        AbiStruct {
            name: "DspState".to_owned(),
            fields: vec![AbiField {
                name: "x".to_owned(),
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
    ];
    let mut functions = vec![AbiFunc {
        name: "process".to_owned(),
        export_symbol: "dsp_process".to_owned(),
        params: vec![
            AbiParam {
                name: "state".to_owned(),
                ty: AbiType::Struct(StructId(0)),
            },
            AbiParam {
                name: "params".to_owned(),
                ty: AbiType::Struct(StructId(1)),
            },
            AbiParam {
                name: "sample_rate".to_owned(),
                ty: sr_ty.clone(),
            },
            AbiParam {
                name: "in_left".to_owned(),
                ty: AbiType::Slice {
                    elem: Box::new(in_elem.clone()),
                    mutable: in_l_mut,
                },
            },
            AbiParam {
                name: "in_right".to_owned(),
                ty: AbiType::Slice {
                    elem: Box::new(AbiType::F32),
                    mutable: false,
                },
            },
            AbiParam {
                name: "out_left".to_owned(),
                ty: AbiType::Slice {
                    elem: Box::new(AbiType::F32),
                    mutable: out_l_mut,
                },
            },
            AbiParam {
                name: "out_right".to_owned(),
                ty: AbiType::Slice {
                    elem: Box::new(AbiType::F32),
                    mutable: true,
                },
            },
        ],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    }];
    if with_event {
        structs.push(AbiStruct {
            name: "DspCmd".to_owned(),
            fields: vec![
                AbiField {
                    name: "kind".to_owned(),
                    ty: AbiType::U32,
                    doc: None,
                },
                AbiField {
                    name: "key".to_owned(),
                    ty: AbiType::U32,
                    doc: None,
                },
                AbiField {
                    name: "velocity".to_owned(),
                    ty: AbiType::F32,
                    doc: None,
                },
            ],
            doc: None,
        });
        functions.push(AbiFunc {
            name: "event".to_owned(),
            export_symbol: "dsp_event".to_owned(),
            params: vec![
                AbiParam {
                    name: "state".to_owned(),
                    ty: AbiType::Struct(StructId(0)),
                },
                AbiParam {
                    name: "cmd".to_owned(),
                    ty: AbiType::Struct(StructId(2)),
                },
                AbiParam {
                    name: "sample_rate".to_owned(),
                    ty: AbiType::F32,
                },
            ],
            ret: AbiType::Void,
            no_alloc: true,
            doc: None,
        });
    }

    let exp = ExportModule {
        name: "adv_fx".to_owned(),
        structs,
        enums: vec![],
        functions,
        handles: vec![],
        c_name_spans: Default::default(),
        doc: None,
        budget: Default::default(),
    };

    let mut m = Module::new("adv_fx");
    let st = m.add_struct(slime_mir::StructDef {
        id: slime_mir::StructId(0),
        name: "DspState".to_owned(),
        fields: vec![slime_mir::FieldDef {
            name: "x".to_owned(),
            ty: Type::F32,
            default_value: None,
            span: SP,
        }],
        is_copy: true,
        is_world: false,
        span: SP,
    });
    let pa = m.add_struct(slime_mir::StructDef {
        id: slime_mir::StructId(1),
        name: "DspParams".to_owned(),
        fields: vec![slime_mir::FieldDef {
            name: "gain".to_owned(),
            ty: Type::F32,
            default_value: None,
            span: SP,
        }],
        is_copy: true,
        is_world: false,
        span: SP,
    });
    let mut proc_fn = Function::new("process", Type::Unit, SP);
    proc_fn.is_no_alloc = true;
    proc_fn.add_param(
        "state",
        Type::Ref {
            inner: Box::new(Type::Struct(st)),
            mutable: true,
        },
        false,
        SP,
    );
    proc_fn.add_param("params", Type::Struct(pa), false, SP);
    proc_fn.add_param("sample_rate", Type::F32, false, SP);
    proc_fn.add_param(
        "in_left",
        Type::Slice {
            elem: Box::new(Type::F32),
            mutable: in_l_mut,
        },
        false,
        SP,
    );
    proc_fn.add_param(
        "in_right",
        Type::Slice {
            elem: Box::new(Type::F32),
            mutable: false,
        },
        false,
        SP,
    );
    proc_fn.add_param(
        "out_left",
        Type::Slice {
            elem: Box::new(Type::F32),
            mutable: out_l_mut,
        },
        false,
        SP,
    );
    proc_fn.add_param(
        "out_right",
        Type::Slice {
            elem: Box::new(Type::F32),
            mutable: true,
        },
        false,
        SP,
    );
    let b0 = proc_fn.add_block();
    proc_fn.block_mut(b0).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: SP,
    });
    m.add_function(proc_fn);

    if with_event {
        let cmd = m.add_struct(slime_mir::StructDef {
            id: slime_mir::StructId(2),
            name: "DspCmd".to_owned(),
            fields: vec![
                slime_mir::FieldDef {
                    name: "kind".to_owned(),
                    ty: Type::U32,
                    default_value: None,
                    span: SP,
                },
                slime_mir::FieldDef {
                    name: "key".to_owned(),
                    ty: Type::U32,
                    default_value: None,
                    span: SP,
                },
                slime_mir::FieldDef {
                    name: "velocity".to_owned(),
                    ty: Type::F32,
                    default_value: None,
                    span: SP,
                },
            ],
            is_copy: true,
            is_world: false,
            span: SP,
        });
        let mut ev_fn = Function::new("event", Type::Unit, SP);
        ev_fn.is_no_alloc = true;
        ev_fn.add_param(
            "state",
            Type::Ref {
                inner: Box::new(Type::Struct(st)),
                mutable: true,
            },
            false,
            SP,
        );
        ev_fn.add_param("cmd", Type::Struct(cmd), false, SP);
        ev_fn.add_param("sample_rate", Type::F32, false, SP);
        let eb = ev_fn.add_block();
        ev_fn.block_mut(eb).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: SP,
        });
        m.add_function(ev_fn);
    }

    (exp, m)
}

#[test]
fn adv_effect_abi_matrix_and_emitters() {
    // Reject wrong input element type, mutable input, immutable output, wrong sample_rate type.
    for (label, in_mut, in_elem, out_mut, sr_ty) in [
        ("in_f64", false, AbiType::F64, true, AbiType::F32),
        ("in_mut", true, AbiType::F32, true, AbiType::F32),
        ("out_immut", false, AbiType::F32, false, AbiType::F32),
        ("sr_f64", false, AbiType::F32, true, AbiType::F64),
    ] {
        let (exp, mir) = build_effect_pair(in_mut, in_elem, out_mut, sr_ty, false);
        assert!(
            extract_audio_contract(&exp, &mir, TargetAbi::NATIVE64).is_err(),
            "{label} must be rejected"
        );
    }

    // Pure effect without dsp_event must emit SET_PARAM canonical offsets (0, 8, 12) and CMD_STRIDE=16.
    let (exp, mir) = build_effect_pair(false, AbiType::F32, true, AbiType::F32, false);
    let c = extract_audio_contract(&exp, &mir, TargetAbi::WASM32).expect("pure fx contract");
    assert!(c.has_inputs && !c.has_event);
    let manifest = emit_audio_manifest_json(&c, "web-worklet", true, None);
    assert!(manifest.contains("\"audio_inputs\":true"), "{manifest}");
    let wkl = emit_worklet_cartridge(&exp, &c, |_, _| Passing::Value).expect("worklet");
    assert!(wkl.processor_mjs.contains("export const HAS_AUDIO_INPUTS = true;"));
    assert!(wkl.processor_mjs.contains("const CMD_STRIDE = 16;"));
    assert!(wkl.processor_mjs.contains("this._cmdPtr + 0"), "missing kind offset 0");
    assert!(wkl.processor_mjs.contains("this._cmdPtr + 8"), "missing key offset 8");
    assert!(wkl.processor_mjs.contains("this._cmdPtr + 12"), "missing velocity offset 12");
    assert!(wkl.declarations_dts.contains("HAS_AUDIO_INPUTS: true"));

    let clap_h = emit_clap_descriptor_header(
        &c,
        &ClapEmitOptions {
            plugin_id: "com.slime.adv_fx".to_owned(),
            plugin_name: "Adv Fx".to_owned(),
            vendor: "Slime".to_owned(),
            version: "0.1.0".to_owned(),
            c_header_name: "adv_fx.h".to_owned(),
        },
    );
    assert!(clap_h.contains("#define SLIME_CLAP_HAS_AUDIO_INPUTS 1"));
    assert!(clap_h.contains("slime_clap_bind_process_fx("));
    assert!(!clap_h.contains("slime_clap_bind_process("));

    // Effect WITH dsp_event using 12-byte DspCmd { kind: u32, key: u32, velocity: f32 }.
    let (exp2, mir2) = build_effect_pair(false, AbiType::F32, true, AbiType::F32, true);
    let c2 = extract_audio_contract(&exp2, &mir2, TargetAbi::WASM32).expect("fx+event contract");
    assert!(c2.has_inputs && c2.has_event);
    let wkl2 = emit_worklet_cartridge(&exp2, &c2, |_, _| Passing::Value).expect("worklet2");
    assert!(wkl2.processor_mjs.contains("this._cmdPtr + 4"), "expected key offset 4 for 12B cmd");
    assert!(wkl2.processor_mjs.contains("this._cmdPtr + 8"), "expected velocity offset 8 for 12B cmd");
    assert!(wkl2.processor_mjs.contains("this._fnEvent("));
}

#[test]
fn adv_synth_with_custom_cmd_omitting_channel_still_maps_set_param() {
    let (exp, mir) = build_effect_pair(false, AbiType::F32, true, AbiType::F32, true);
    let c = extract_audio_contract(&exp, &mir, TargetAbi::WASM32).expect("contract");
    let clap_h = emit_clap_descriptor_header(
        &c,
        &ClapEmitOptions {
            plugin_id: "com.slime.adv_fx_ev".to_owned(),
            plugin_name: "Adv Fx Ev".to_owned(),
            vendor: "Slime".to_owned(),
            version: "0.1.0".to_owned(),
            c_header_name: "adv_fx.h".to_owned(),
        },
    );
    assert!(clap_h.contains("#define SLIME_CLAP_HAS_EVENT 1"));
    assert!(clap_h.contains("cmd.kind = kind;"));
    assert!(clap_h.contains("cmd.key = key;"));
    assert!(clap_h.contains("cmd.velocity = velocity;"));
}
