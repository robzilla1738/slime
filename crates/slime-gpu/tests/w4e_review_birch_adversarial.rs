//! Blind adversarial review tests for Wave 4E (PR #595: Y07 live Metal 4 ray-query,
//! G07 live Metal 4 ComputeGraph, G01 HLSL storage struct-array closure) by reviewer-birch.
//! Written before inspecting any author test files under `crates/slime-gpu/tests/`.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_gpu::ir::{
    GpuAddressSpace, GpuAtomicOp, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalId, GpuGlobalVar,
    GpuIoBinding, GpuLiteral, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar, GpuStage,
    GpuStmt, GpuStructDef, GpuStructField, GpuStructId, GpuType, GpuVecSize,
};
use slime_gpu::naga_emit::{lower_and_emit, CompileOptions};
use slime_gpu::ray_query::{
    emit_metal_ray_query_msl, trace_ray_cpu, RayDesc, RayQueryFlags, RayQueryShaderSpec, Triangle,
};

fn build_nested_struct_array_module(include_cas: bool) -> GpuModule {
    let inner_id = GpuStructId(0);
    let outer_id = GpuStructId(1);
    let inner_ty = GpuType::Struct(inner_id);
    let outer_ty = GpuType::Struct(outer_id);
    let row_ty = GpuType::Array {
        elem: Box::new(inner_ty.clone()),
        len: 2,
    };
    let grid_ty = GpuType::Array {
        elem: Box::new(row_ty),
        len: 3,
    };

    let mut globals = vec![
        GpuGlobalVar {
            name: "src".to_owned(),
            group: 0,
            binding: 0,
            space: GpuAddressSpace::StorageRead,
            ty: GpuType::RuntimeArray {
                elem: Box::new(outer_ty.clone()),
            },
            source_table: None,
            source_column: None,
        },
        GpuGlobalVar {
            name: "dst".to_owned(),
            group: 0,
            binding: 1,
            space: GpuAddressSpace::StorageReadWrite,
            ty: GpuType::RuntimeArray {
                elem: Box::new(outer_ty.clone()),
            },
            source_table: None,
            source_column: None,
        },
    ];

    let gid_x = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };

    let mut body = vec![
        GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(1)).index(gid_x.clone()),
            value: GpuExpr::Index {
                base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                index: Box::new(gid_x.clone()),
            },
        },
        // Self-buffer copy (dst[0] = dst[1]) exercises nested array/struct aliasing in HLSL.
        GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(1))
                .index(GpuExpr::Literal(GpuLiteral::U32(0))),
            value: GpuExpr::Index {
                base: Box::new(GpuExpr::Global(GpuGlobalId(1))),
                index: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
            },
        },
        // Direct field assignment to nested fixed-size array of structs inside storage struct.
        GpuStmt::Assign {
            target: GpuPlace::global(GpuGlobalId(1))
                .index(gid_x.clone())
                .field(1)
                .index(GpuExpr::Literal(GpuLiteral::U32(0))),
            value: GpuExpr::Index {
                base: Box::new(GpuExpr::Field {
                    base: Box::new(GpuExpr::Index {
                        base: Box::new(GpuExpr::Global(GpuGlobalId(0))),
                        index: Box::new(gid_x),
                    }),
                    index: 1,
                }),
                index: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
            },
        },
    ];

    if include_cas {
        globals.push(GpuGlobalVar {
            name: "lock".to_owned(),
            group: 0,
            binding: 2,
            space: GpuAddressSpace::StorageReadWrite,
            ty: GpuType::RuntimeArray {
                elem: Box::new(GpuType::atomic_u32()),
            },
            source_table: None,
            source_column: None,
        });
        body.push(GpuStmt::Let {
            id: 1,
            name: "prev".to_owned(),
            ty: GpuType::u32(),
            init: GpuExpr::Literal(GpuLiteral::U32(0)),
            mutable: true,
        });
        body.push(GpuStmt::Atomic {
            target: GpuPlace::global(GpuGlobalId(2))
                .index(GpuExpr::Literal(GpuLiteral::U32(0))),
            op: GpuAtomicOp::CompareExchange,
            value: GpuExpr::Literal(GpuLiteral::U32(1)),
            compare: Some(GpuExpr::Literal(GpuLiteral::U32(0))),
            result_local: Some(1),
        });
    }

    GpuModule {
        name: if include_cas {
            "w4e_nested_cas"
        } else {
            "w4e_nested"
        }
        .to_owned(),
        structs: vec![
            GpuStructDef {
                name: "Inner".to_owned(),
                is_copy: true,
                fields: vec![
                    GpuStructField {
                        name: "a".to_owned(),
                        ty: GpuType::u32(),
                        binding: None,
                    },
                    GpuStructField {
                        name: "b".to_owned(),
                        ty: GpuType::f32(),
                        binding: None,
                    },
                ],
            },
            GpuStructDef {
                name: "Outer".to_owned(),
                is_copy: true,
                fields: vec![
                    GpuStructField {
                        name: "tag".to_owned(),
                        ty: GpuType::u32(),
                        binding: None,
                    },
                    GpuStructField {
                        name: "grid".to_owned(),
                        ty: grid_ty,
                        binding: None,
                    },
                    GpuStructField {
                        name: "tail".to_owned(),
                        ty: inner_ty,
                        binding: None,
                    },
                ],
            },
        ],
        globals,
        functions: vec![GpuFunction {
            name: "main".to_owned(),
            params: vec![GpuParam {
                mutable: false,
                name: "gid".to_owned(),
                ty: GpuType::Vector {
                    size: GpuVecSize::Tri,
                    scalar: GpuScalar::U32,
                },
                binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
            }],
            ret: GpuReturn {
                ty: GpuType::Unit,
                binding: None,
            },
            stage: Some(GpuStage::Compute),
            workgroup_size: Some([64, 1, 1]),
            body,
        }],
        ..GpuModule::default()
    }
}

#[test]
fn g01_hlsl_nested_struct_arrays_self_copy_and_backend_isolation() {
    let m = build_nested_struct_array_module(false);
    let emitted = lower_and_emit(&m, &CompileOptions::default())
        .expect("nested [[Inner; 2]; 3] storage write must emit HLSL cleanly");
    assert!(
        !emitted.hlsl.is_empty(),
        "HLSL output must be non-empty"
    );
    assert!(
        emitted.hlsl.contains("while"),
        "expected HLSL loop decomposition for nested struct array:\n{}",
        emitted.hlsl
    );
    // Non-HLSL backends must NOT receive HLSL-only loop decomposition.
    assert!(
        !emitted.wgsl.contains("loop {"),
        "WGSL backend must remain free of HLSL-only store loop:\n{}",
        emitted.wgsl
    );
    assert!(
        !emitted.msl.contains("while (true)"),
        "MSL backend must remain free of HLSL-only store loop:\n{}",
        emitted.msl
    );
    assert!(!emitted.spirv_words.is_empty(), "SPIR-V output must be non-empty");
}

#[test]
fn g01_hlsl_struct_array_combined_with_compare_exchange() {
    let m = build_nested_struct_array_module(true);
    let emitted = lower_and_emit(&m, &CompileOptions::default())
        .expect("combined HLSL CAS + nested struct-array storage write must succeed");
    assert!(
        emitted.hlsl.contains("InterlockedCompareExchange"),
        "combined HLSL re-lower lost InterlockedCompareExchange rewrite:\n{}",
        emitted.hlsl
    );
    assert!(
        emitted.hlsl.contains("while"),
        "combined HLSL re-lower lost struct-array loop decomposition:\n{}",
        emitted.hlsl
    );
}

#[cfg(target_os = "macos")]
#[test]
fn y07_live_metal_non_multiple_64_and_edge_rays() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let runner_src = manifest_dir
        .parent()
        .expect("crates/")
        .parent()
        .expect("repo root")
        .join("runtime/slime-rt-gpu/tests/y07_metal_ray_query_runner.m");
    assert!(runner_src.is_file(), "missing {}", runner_src.display());

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("w4e_birch_y07_metal");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let runner_bin = tmp.join("y07_runner");

    let cc = Command::new("clang")
        .args([
            "-fobjc-arc",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-framework",
            "Foundation",
            "-framework",
            "Metal",
        ])
        .arg(&runner_src)
        .arg("-o")
        .arg(&runner_bin)
        .output()
        .expect("clang compile runner");
    assert!(
        cc.status.success(),
        "runner compile failed:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );

    // 3 overlapping triangles: near CCW (z=2), far CCW (z=4), reversed CW front-culled (z=1, shifted right).
    let tris = vec![
        Triangle {
            v0: [-1.0, -1.0, 2.0],
            v1: [1.0, -1.0, 2.0],
            v2: [0.0, 1.0, 2.0],
            prim_id: 0,
        },
        Triangle {
            v0: [-2.0, -2.0, 4.0],
            v1: [2.0, -2.0, 4.0],
            v2: [0.0, 2.0, 4.0],
            prim_id: 1,
        },
        // CW when viewed from origin looking +Z -> back-facing to +Z ray.
        Triangle {
            v0: [3.0, -1.0, 1.5],
            v1: [3.5, 1.0, 1.5],
            v2: [5.0, -1.0, 1.5],
            prim_id: 2,
        },
    ];

    // 19 rays (non-multiple of 64) exercising hits, occlusion, near-edge interior, misses,
    // culling, t_min/t_max clipping, negative t_min, inverted range, zero-dir, NaN, Inf, -0.0.
    let rays = vec![
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0], t_min: 2.5, t_max: 100.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 1.5 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0], t_min: 2.05, t_max: 3.95 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, -1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, -0.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [3.6, -0.5, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [3.6, -0.5, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 1.0 },
        RayDesc { origin: [0.0, 0.95, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [0.0, 1.05, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [-0.95, -0.95, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [10.0, 10.0, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0], t_min: 5.0, t_max: 1.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0], t_min: -1.0, t_max: 10.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, 0.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [f32::NAN, 0.0, 0.0], dir: [0.0, 0.0, 1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, f32::NAN, 1.0], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, f32::INFINITY], t_min: 0.0, t_max: 100.0 },
        RayDesc { origin: [0.0, 0.0, 0.0], dir: [0.0, 0.0, f32::NEG_INFINITY], t_min: 0.0, t_max: 100.0 },
    ];
    assert_eq!(rays.len() % 64, 19);

    let mut tris_bin = Vec::with_capacity(4 + tris.len() * 36);
    tris_bin.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for t in &tris {
        for v in [t.v0, t.v1, t.v2] {
            for c in v {
                tris_bin.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    let tris_path = tmp.join("tris.bin");
    fs::write(&tris_path, &tris_bin).expect("write tris");

    let mut rays_bin = Vec::with_capacity(4 + rays.len() * 32);
    rays_bin.extend_from_slice(&(rays.len() as u32).to_le_bytes());
    for r in &rays {
        for c in r.origin {
            rays_bin.extend_from_slice(&c.to_le_bytes());
        }
        rays_bin.extend_from_slice(&r.t_min.to_le_bytes());
        for c in r.dir {
            rays_bin.extend_from_slice(&c.to_le_bytes());
        }
        rays_bin.extend_from_slice(&r.t_max.to_le_bytes());
    }
    let rays_path = tmp.join("rays.bin");
    fs::write(&rays_path, &rays_bin).expect("write rays");

    for (label, flags) in [
        ("none", RayQueryFlags::NONE),
        ("cull_back", RayQueryFlags::CULL_BACK_FACES),
        ("cull_front", RayQueryFlags::CULL_FRONT_FACES),
        ("any_hit", RayQueryFlags::TERMINATE_ON_FIRST_HIT),
    ] {
        let spec = RayQueryShaderSpec {
            entry_point: "slime_ray_query_main".to_owned(),
            workgroup_size: 64,
            flags,
        };
        let msl = emit_metal_ray_query_msl(&spec).expect("emit msl");
        let msl_path = tmp.join(format!("{label}.metal"));
        let hits_path = tmp.join(format!("{label}.hits"));
        fs::write(&msl_path, &msl).expect("write msl");

        let out = Command::new(&runner_bin)
            .args([
                msl_path.to_str().unwrap(),
                "slime_ray_query_main",
                tris_path.to_str().unwrap(),
                rays_path.to_str().unwrap(),
                hits_path.to_str().unwrap(),
            ])
            .output()
            .expect("run metal runner");
        assert!(
            out.status.success(),
            "metal runner failed ({label}):\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let raw = fs::read(&hits_path).expect("read hits");
        assert_eq!(raw.len(), rays.len() * 32);

        for (i, ray) in rays.iter().enumerate() {
            let chunk = &raw[i * 32..(i + 1) * 32];
            let hit = u32::from_le_bytes(chunk[0..4].try_into().unwrap()) != 0;
            let prim_id = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
            let t = f32::from_le_bytes(chunk[8..12].try_into().unwrap());
            let bary_u = f32::from_le_bytes(chunk[12..16].try_into().unwrap());
            let bary_v = f32::from_le_bytes(chunk[16..20].try_into().unwrap());
            let pad0 = u32::from_le_bytes(chunk[20..24].try_into().unwrap());
            let pad1 = u32::from_le_bytes(chunk[24..28].try_into().unwrap());
            let pad2 = u32::from_le_bytes(chunk[28..32].try_into().unwrap());
            assert_eq!(
                (pad0, pad1, pad2),
                (0, 0, 0),
                "{label} ray {i}: non-zero padding leaked (0xA5 poison?): ({pad0:#x}, {pad1:#x}, {pad2:#x})"
            );

            let cpu = trace_ray_cpu(ray, &tris, flags);
            assert_eq!(
                hit, cpu.hit,
                "{label} ray {i}: hit mismatch gpu={hit} (prim={prim_id}, t={t}) vs cpu={} (prim={}, t={})",
                cpu.hit, cpu.prim_id, cpu.t
            );
            if hit && !flags.contains(RayQueryFlags::TERMINATE_ON_FIRST_HIT) {
                assert_eq!(prim_id, cpu.prim_id, "{label} ray {i}: prim_id mismatch");
                assert!((t - cpu.t).abs() < 1e-4, "{label} ray {i}: t mismatch gpu={t} cpu={}", cpu.t);
                assert!((bary_u - cpu.bary_u).abs() < 1e-4, "{label} ray {i}: bary_u mismatch");
                assert!((bary_v - cpu.bary_v).abs() < 1e-4, "{label} ray {i}: bary_v mismatch");
            }
        }
    }

    let _ = fs::remove_dir_all(&tmp);
}
