#![allow(clippy::unwrap_used)]

//! G06 PTX completeness tests:
//! - `GpuStmt::TextureStore` -> formatted NVPTX ISA 8.0 `sust.p.2d.{b32,v4.b32}.zero`
//! - `GpuStmt::MatrixUnitMulAdd` -> real 3-loop `f32` matrix multiply-add over `global`/`shared`
//! - Structural `validate_ptx_text` checks & negative controls

use slime_gpu::error::GpuErrorKind;
use slime_gpu::reflection::validate_ptx_text;
use slime_gpu::*;

fn gid_param() -> GpuParam {
    GpuParam {
        mutable: false,
        name: "gid".into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
    }
}

fn swizzle_comp(expr: GpuExpr, idx: u8) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(expr),
        components: vec![idx],
    }
}

fn storage_tex_module(
    name: &str,
    format: GpuStorageFormat,
    read: bool,
    write: bool,
    coord: GpuExpr,
    value: GpuExpr,
) -> GpuModule {
    let mut m = GpuModule::new(name);
    let tex = m.add_global(GpuGlobalVar {
        name: "out_tex".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Texture(GpuTextureKind::Storage2d { format, read, write }),
        source_table: None,
        source_column: None,
    });
    m.add_function(GpuFunction {
        name: name.into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([8, 8, 1]),
        body: vec![GpuStmt::TextureStore {
            texture: GpuExpr::Global(tex),
            coord,
            value,
        }],
    });
    m
}

fn matrix_unit_module(
    name: &str,
    elem: GpuType,
    m_dim: u32,
    n_dim: u32,
    k_dim: u32,
    use_workgroup: bool,
) -> GpuModule {
    let mut m = GpuModule::new(name);
    let (a, b, c, d) = if use_workgroup {
        (
            m.add_workgroup_var("mat_a", GpuType::array(elem.clone(), m_dim * k_dim)),
            m.add_workgroup_var("mat_b", GpuType::array(elem.clone(), k_dim * n_dim)),
            m.add_workgroup_var("mat_c", GpuType::array(elem.clone(), m_dim * n_dim)),
            m.add_workgroup_var("mat_d", GpuType::array(elem, m_dim * n_dim)),
        )
    } else {
        let add_buf = |m: &mut GpuModule, bname: &str, binding: u32, space| {
            m.add_global(GpuGlobalVar {
                name: bname.into(),
                group: 0,
                binding,
                space,
                ty: GpuType::runtime_array(elem.clone()),
                source_table: None,
                source_column: None,
            })
        };
        (
            add_buf(&mut m, "mat_a", 0, GpuAddressSpace::StorageRead),
            add_buf(&mut m, "mat_b", 1, GpuAddressSpace::StorageRead),
            add_buf(&mut m, "mat_c", 2, GpuAddressSpace::StorageRead),
            add_buf(&mut m, "mat_d", 3, GpuAddressSpace::StorageReadWrite),
        )
    };
    m.add_function(GpuFunction {
        name: name.into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([1, 1, 1]),
        body: vec![GpuStmt::MatrixUnitMulAdd {
            dst: GpuPlace::global(d),
            a: GpuPlace::global(a),
            b: GpuPlace::global(b),
            c: GpuPlace::global(c),
            m: m_dim,
            n: n_dim,
            k: k_dim,
        }],
    });
    m
}

#[test]
fn ptx_emits_storage_texture_stores_for_r32_and_rgba_formats() {
    let coord_dyn = GpuExpr::VectorCompose {
        size: GpuVecSize::Bi,
        scalar: GpuScalar::U32,
        args: vec![swizzle_comp(GpuExpr::Param(0), 0), swizzle_comp(GpuExpr::Param(0), 1)],
    };
    let val_u32_lits = GpuExpr::VectorCompose {
        size: GpuVecSize::Quad,
        scalar: GpuScalar::U32,
        args: vec![
            swizzle_comp(GpuExpr::Param(0), 0),
            GpuExpr::Literal(GpuLiteral::U32(0)),
            GpuExpr::Literal(GpuLiteral::U32(0)),
            GpuExpr::Literal(GpuLiteral::U32(1)),
        ],
    };

    let m_r32 = storage_tex_module(
        "storage_tex_r32uint",
        GpuStorageFormat::R32Uint,
        false,
        true,
        coord_dyn.clone(),
        val_u32_lits.clone(),
    );
    let ptx_r32 = emit_ptx(&m_r32, "sm_80").unwrap();
    validate_ptx_text(&ptx_r32, &["storage_tex_r32uint"]).unwrap();
    assert!(ptx_r32.contains("sust.p.2d.b32.zero ["), "missing scalar sust.p.2d:\n{ptx_r32}");
    assert!(!ptx_r32.contains("sust.p.2d.v4.b32.zero"), "single-channel format must not emit v4:\n{ptx_r32}");

    let coord_lits = GpuExpr::VectorCompose {
        size: GpuVecSize::Bi,
        scalar: GpuScalar::I32,
        args: vec![GpuExpr::Literal(GpuLiteral::I32(3)), GpuExpr::Literal(GpuLiteral::I32(5))],
    };
    let val_f32 = GpuExpr::VectorCompose {
        size: GpuVecSize::Quad,
        scalar: GpuScalar::F32,
        args: vec![
            GpuExpr::Literal(GpuLiteral::F32(0.25)),
            GpuExpr::Literal(GpuLiteral::F32(0.5)),
            GpuExpr::Literal(GpuLiteral::F32(0.75)),
            GpuExpr::Literal(GpuLiteral::F32(1.0)),
        ],
    };
    let m_rgba = storage_tex_module(
        "storage_tex_rgba32f",
        GpuStorageFormat::Rgba32Float,
        false,
        true,
        coord_lits,
        val_f32,
    );
    let ptx_rgba = emit_ptx(&m_rgba, "sm_80").unwrap();
    validate_ptx_text(&ptx_rgba, &["storage_tex_rgba32f"]).unwrap();
    assert!(
        ptx_rgba.contains("sust.p.2d.v4.b32.zero ["),
        "missing vec4 sust.p.2d for rgba32float:\n{ptx_rgba}"
    );
    // Vector/tuple operands in PTX MUST be registers, never bare literals.
    for line in ptx_rgba.lines().filter(|l| l.contains("sust.p.2d.")) {
        assert!(!line.contains("{0,"), "bare literal inside sust tuple: {line}");
        assert!(!line.contains("0f3e800000"), "bare float literal inside sust tuple: {line}");
    }

    // Negative controls: read-only texture, non-2D handle, wrong coord lanes, f16 texel.
    let ro = storage_tex_module(
        "bad_ro",
        GpuStorageFormat::R32Uint,
        true,
        false,
        coord_dyn.clone(),
        val_u32_lits.clone(),
    );
    assert_eq!(emit_ptx(&ro, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    let bad_coord = storage_tex_module(
        "bad_coord",
        GpuStorageFormat::R32Uint,
        false,
        true,
        GpuExpr::Literal(GpuLiteral::U32(0)),
        val_u32_lits.clone(),
    );
    assert_eq!(emit_ptx(&bad_coord, "sm_80").unwrap_err().kind, GpuErrorKind::BackendEmit);

    let bad_f16 = storage_tex_module(
        "bad_f16",
        GpuStorageFormat::Rgba32Float,
        false,
        true,
        coord_dyn,
        GpuExpr::VectorCompose {
            size: GpuVecSize::Quad,
            scalar: GpuScalar::F16,
            args: vec![GpuExpr::Literal(GpuLiteral::F16(0x3c00))],
        },
    );
    assert_eq!(emit_ptx(&bad_f16, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    let mut non_2d = GpuModule::new("bad_non_2d");
    let tex_2d = non_2d.add_global(GpuGlobalVar {
        name: "sampled".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::Handle,
        ty: GpuType::Texture(GpuTextureKind::Float2d),
        source_table: None,
        source_column: None,
    });
    non_2d.add_function(GpuFunction {
        name: "bad_non_2d".into(),
        params: vec![gid_param()],
        ret: GpuReturn { ty: GpuType::Unit, binding: None },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([8, 8, 1]),
        body: vec![GpuStmt::TextureStore {
            texture: GpuExpr::Global(tex_2d),
            coord: GpuExpr::VectorCompose {
                size: GpuVecSize::Bi,
                scalar: GpuScalar::U32,
                args: vec![GpuExpr::Literal(GpuLiteral::U32(0))],
            },
            value: val_u32_lits,
        }],
    });
    assert_eq!(emit_ptx(&non_2d, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);
}

#[test]
fn ptx_emits_matrix_unit_mul_add_for_global_and_shared_f32_tiles() {
    let m_global = matrix_unit_module("matrix_unit_matmul", GpuType::f32(), 8, 8, 8, false);
    let ptx_global = emit_ptx(&m_global, "sm_80").unwrap();
    validate_ptx_text(&ptx_global, &["matrix_unit_matmul"]).unwrap();
    assert!(ptx_global.contains("ld.global.f32"), "{ptx_global}");
    assert!(ptx_global.contains("st.global.f32"), "{ptx_global}");
    assert!(ptx_global.contains("mul.f32") && ptx_global.contains("add.f32"), "{ptx_global}");
    assert!(ptx_global.contains("mad.lo.u32"), "{ptx_global}");

    let m_shared = matrix_unit_module("matrix_unit_shared", GpuType::f32(), 4, 3, 2, true);
    let ptx_shared = emit_ptx(&m_shared, "sm_80").unwrap();
    validate_ptx_text(&ptx_shared, &["matrix_unit_shared"]).unwrap();
    assert!(ptx_shared.contains(".shared .align 16 .b8 smem_"), "{ptx_shared}");
    assert!(ptx_shared.contains("ld.shared.f32"), "{ptx_shared}");
    assert!(ptx_shared.contains("st.shared.f32"), "{ptx_shared}");

    // Negative controls: invalid dimensions, non-f32 element type, non-global root.
    let bad_zero = matrix_unit_module("bad_zero", GpuType::f32(), 0, 8, 8, false);
    assert_eq!(emit_ptx(&bad_zero, "sm_80").unwrap_err().kind, GpuErrorKind::Validation);

    let bad_big = matrix_unit_module("bad_big", GpuType::f32(), 33, 8, 8, false);
    assert_eq!(emit_ptx(&bad_big, "sm_80").unwrap_err().kind, GpuErrorKind::Validation);

    let bad_ty = matrix_unit_module("bad_ty", GpuType::u32(), 8, 8, 8, false);
    assert_eq!(emit_ptx(&bad_ty, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    let mut bad_root = matrix_unit_module("bad_root", GpuType::f32(), 4, 4, 4, false);
    if let GpuStmt::MatrixUnitMulAdd { dst, .. } = &mut bad_root.functions[0].body[0] {
        *dst = GpuPlace::local(0);
    }
    assert_eq!(emit_ptx(&bad_root, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    // Read-only dst, Uniform (std140) operand, and undersized fixed array must be rejected.
    let mut ro_dst = matrix_unit_module("ro_dst", GpuType::f32(), 4, 4, 4, false);
    ro_dst.globals[3].space = GpuAddressSpace::StorageRead;
    assert_eq!(emit_ptx(&ro_dst, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    let mut uniform_op = matrix_unit_module("uniform_op", GpuType::f32(), 4, 4, 4, false);
    uniform_op.globals[0].space = GpuAddressSpace::Uniform;
    assert_eq!(emit_ptx(&uniform_op, "sm_80").unwrap_err().kind, GpuErrorKind::Unsupported);

    let mut short_arr = matrix_unit_module("short_arr", GpuType::f32(), 4, 4, 4, true);
    short_arr.globals[0].ty = GpuType::array(GpuType::f32(), 4);
    assert_eq!(emit_ptx(&short_arr, "sm_80").unwrap_err().kind, GpuErrorKind::Validation);
}

#[test]
fn validate_ptx_text_rejects_structural_and_isa_defects() {
    let valid = "\
// Generated by slime-gpu direct PTX emitter
.version 8.0
.target sm_80
.address_size 64
.visible .entry ok_k(
    .param .u64 param_0_buf
)
.reqntid 1, 1, 1
{
    .reg .u64 %rd0;
    .reg .u32 %r1;
    ld.param.u64 %rd0, [param_0_buf];
    mov.u32 %r1, %tid.x;
BB_end_0:
    bra BB_end_0;
    ret;
}
";
    validate_ptx_text(valid, &["ok_k"]).unwrap();

    let parameterized = valid
        .replace(".reg .u32 %r1;", ".reg .u32 %r<4>;")
        .replace("mov.u32 %r1, %tid.x;", "mov.u32 %r3, %tid.x;");
    validate_ptx_text(&parameterized, &["ok_k"]).unwrap();

    let commented_entry = valid.replace(".visible .entry ok_k(", "// .visible .entry ok_k(");
    assert_eq!(validate_ptx_text(&commented_entry, &["ok_k"]).unwrap_err().kind, GpuErrorKind::ShaderInvalid);

    let bad_bra_uni = valid.replace("bra BB_end_0;", "bra.uni BB_missing_9;");
    assert_eq!(validate_ptx_text(&bad_bra_uni, &["ok_k"]).unwrap_err().kind, GpuErrorKind::ShaderInvalid);

    let param_oob = valid
        .replace(".reg .u32 %r1;", ".reg .u32 %r<2>;")
        .replace("mov.u32 %r1, %tid.x;", "mov.u32 %r2, %tid.x;");
    assert_eq!(validate_ptx_text(&param_oob, &["ok_k"]).unwrap_err().kind, GpuErrorKind::ShaderInvalid);

    for (label, mutated) in [
        ("missing_header", valid.replace(".address_size 64", "")),
        ("missing_entry", valid.replace("ok_k", "other_k")),
        ("unbalanced_brace", format!("{valid}\n}}\n")),
        ("undeclared_reg", valid.replace("mov.u32 %r1, %tid.x;", "mov.u32 %bogus99, %tid.x;")),
        ("undef_label", valid.replace("bra BB_end_0;", "bra BB_missing_9;")),
        ("invalid_0h", valid.replace("mov.u32 %r1, %tid.x;", "mov.b16 %r1, 0H3c00;")),
        ("invalid_f16_mem", valid.replace("mov.u32 %r1, %tid.x;", "st.global.f16 [%rd0], %r1;")),
        ("invalid_selp_f16", valid.replace("mov.u32 %r1, %tid.x;", "selp.f16 %r1, %r1, %r1, %r1;")),
    ] {
        let err = validate_ptx_text(&mutated, &["ok_k"])
            .expect_err(&format!("{label} must be rejected by validate_ptx_text"));
        assert_eq!(err.kind, GpuErrorKind::ShaderInvalid, "{label}: {err}");
    }
}
