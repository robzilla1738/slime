//! Blind adversarial review tests for PR #580 (Y07 ray-query IR & emitters).

use std::collections::HashSet;
use std::fs;
use std::process::Command;

use naga::valid::{Capabilities, ValidationFlags, Validator};
use slime_gpu::{
    emit_metal_ray_query_msl, emit_ray_query_shader, emit_vulkan_ray_query_spirv,
    emit_wgsl_ray_query, portable_fallback_for, ray_query_support, trace_ray_cpu,
    validate_ray_query_spec, FeatureFallback, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo,
    GpuDeviceLimits, GpuErrorKind, GpuFeatureFlags, RayDesc, RayQueryFlags, RayQueryShaderSpec,
    RayQuerySupport, RayQueryTarget, Triangle,
};

fn make_device(backend: GpuBackendKind, features: GpuFeatureFlags) -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend,
        device_class: match backend {
            GpuBackendKind::CpuOracle => GpuDeviceClass::SoftwareCpu,
            _ => GpuDeviceClass::IntegratedGpu,
        },
        device_name: format!("test-{}", backend.as_str()),
        vendor: "test".to_string(),
        vendor_id: 0,
        device_id: 0,
        driver_version: "1.0".to_string(),
        architecture: "test".to_string(),
        features,
        limits: GpuDeviceLimits::default(),
    }
}

#[test]
fn capability_matrix_fails_closed_without_silent_downgrade() {
    assert_eq!(
        portable_fallback_for(GpuFeatureFlags::RAY_QUERY),
        FeatureFallback::SoftwareBvh
    );
    let spec = RayQueryShaderSpec::default();
    for backend in [
        GpuBackendKind::Metal,
        GpuBackendKind::Vulkan,
        GpuBackendKind::D3D12,
        GpuBackendKind::WebGpu,
        GpuBackendKind::WebGl2,
        GpuBackendKind::Ptx,
        GpuBackendKind::CpuOracle,
    ] {
        // Without RAY_QUERY flag, every backend must fail closed on hardware targets.
        let dev_off = make_device(backend, GpuFeatureFlags::NONE);
        assert_eq!(ray_query_support(&dev_off), RayQuerySupport::SoftwareBvhFallback);
        for hw in [RayQueryTarget::MetalMsl, RayQueryTarget::VulkanSpirv] {
            let err = emit_ray_query_shader(&spec, hw, Some(&dev_off))
                .expect_err("hardware target without RAY_QUERY must fail");
            assert_eq!(err.kind, GpuErrorKind::Unsupported);
        }
        // Explicit software-BVH target is opt-in and records fallback honestly.
        let sw = emit_ray_query_shader(&spec, RayQueryTarget::WgslSoftwareBvh, Some(&dev_off))
            .expect("explicit software BVH");
        assert_eq!(sw.fallback, Some(FeatureFallback::SoftwareBvh));
        assert!(sw.wgsl.is_some() && sw.msl.is_none() && sw.spirv.is_none());

        // With RAY_QUERY flag, only Metal/Vulkan/D3D12 report Hardware.
        let dev_on = make_device(backend, GpuFeatureFlags::RAY_QUERY);
        let expected_hw = matches!(
            backend,
            GpuBackendKind::Metal | GpuBackendKind::Vulkan | GpuBackendKind::D3D12
        );
        assert_eq!(
            matches!(ray_query_support(&dev_on), RayQuerySupport::Hardware { .. }),
            expected_hw,
            "unexpected ray_query_support for {backend:?}"
        );
        if !expected_hw {
            let err = emit_ray_query_shader(&spec, RayQueryTarget::MetalMsl, Some(&dev_on))
                .expect_err("non-HW backend must fail even with RAY_QUERY bit set");
            assert_eq!(err.kind, GpuErrorKind::Unsupported);
        }
    }

    // Backend mismatch fails closed even when RAY_QUERY is advertised.
    let metal_hw = make_device(GpuBackendKind::Metal, GpuFeatureFlags::RAY_QUERY);
    let vulkan_hw = make_device(GpuBackendKind::Vulkan, GpuFeatureFlags::RAY_QUERY);
    assert!(emit_ray_query_shader(&spec, RayQueryTarget::MetalMsl, Some(&metal_hw)).is_ok());
    assert!(emit_ray_query_shader(&spec, RayQueryTarget::VulkanSpirv, Some(&vulkan_hw)).is_ok());
    assert_eq!(
        emit_ray_query_shader(&spec, RayQueryTarget::VulkanSpirv, Some(&metal_hw))
            .expect_err("VulkanSpirv on Metal device must fail")
            .kind,
        GpuErrorKind::Unsupported
    );
    assert_eq!(
        emit_ray_query_shader(&spec, RayQueryTarget::MetalMsl, Some(&vulkan_hw))
            .expect_err("MetalMsl on Vulkan device must fail")
            .kind,
        GpuErrorKind::Unsupported
    );
}

#[test]
fn spec_validation_rejects_injection_and_invalid_bounds() {
    for bad_entry in [
        "",
        "9main",
        "main() {}",
        "a;b",
        "a\nb",
        "a-b",
        "foo bar",
        "return",
        "fn",
        "let",
        "var",
        "struct",
        "kernel",
        "device",
        "constant",
    ] {
        let spec = RayQueryShaderSpec {
            entry_point: bad_entry.to_string(),
            ..Default::default()
        };
        assert!(validate_ray_query_spec(&spec).is_err(), "accepted bad entry: {bad_entry:?}");
        assert!(emit_metal_ray_query_msl(&spec).is_err());
        assert!(emit_wgsl_ray_query(&spec).is_err());
        assert!(emit_vulkan_ray_query_spirv(&spec).is_err());
    }
    for bad_wg in [0, 1025, u32::MAX] {
        let spec = RayQueryShaderSpec {
            workgroup_size: bad_wg,
            ..Default::default()
        };
        assert!(validate_ray_query_spec(&spec).is_err());
    }
    let both_cull = RayQueryShaderSpec {
        flags: RayQueryFlags::CULL_BACK_FACES.union(RayQueryFlags::CULL_FRONT_FACES),
        ..Default::default()
    };
    assert!(validate_ray_query_spec(&both_cull).is_err());
    let unknown_flag = RayQueryShaderSpec {
        flags: RayQueryFlags(1 << 10),
        ..Default::default()
    };
    assert!(validate_ray_query_spec(&unknown_flag).is_err());
}

#[test]
fn msl_and_wgsl_validate_across_all_flag_combos() {
    let combos = [
        RayQueryFlags::NONE,
        RayQueryFlags::TERMINATE_ON_FIRST_HIT,
        RayQueryFlags::CULL_BACK_FACES,
        RayQueryFlags::CULL_FRONT_FACES,
        RayQueryFlags::TERMINATE_ON_FIRST_HIT.union(RayQueryFlags::CULL_BACK_FACES),
        RayQueryFlags::TERMINATE_ON_FIRST_HIT.union(RayQueryFlags::CULL_FRONT_FACES),
    ];
    let dir = std::env::temp_dir().join(format!("slime-y07-spruce-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    for (idx, flags) in combos.iter().enumerate() {
        let spec = RayQueryShaderSpec {
            entry_point: format!("rq_entry_{idx}"),
            workgroup_size: 32,
            flags: *flags,
        };
        let wgsl = emit_wgsl_ray_query(&spec).expect("emit wgsl");
        let module = naga::front::wgsl::parse_str(&wgsl).expect("parse wgsl");
        Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .expect("validate wgsl");

        let msl = emit_metal_ray_query_msl(&spec).expect("emit msl");
        let msl_path = dir.join(format!("rq_{idx}.metal"));
        let air_path = dir.join(format!("rq_{idx}.air"));
        fs::write(&msl_path, msl).expect("write metal");
        for std_flag in ["-std=macos-metal2.4", "-std=metal3.0"] {
            let out = Command::new("xcrun")
                .args([
                    "-sdk",
                    "macosx",
                    "metal",
                    std_flag,
                    "-c",
                    msl_path.to_str().expect("utf8"),
                    "-o",
                    air_path.to_str().expect("utf8"),
                ])
                .output()
                .expect("run metal compiler");
            assert!(
                out.status.success(),
                "{std_flag} compile failed for {flags:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn spirv_binary_stream_has_valid_header_ids_opcodes_and_ray_query_ext() {
    let spec = RayQueryShaderSpec {
        entry_point: "spv_rq_test".to_string(),
        workgroup_size: 64,
        flags: RayQueryFlags::TERMINATE_ON_FIRST_HIT.union(RayQueryFlags::CULL_BACK_FACES),
    };
    let words = emit_vulkan_ray_query_spirv(&spec).expect("emit spirv");
    assert!(words.len() >= 5);
    assert_eq!(words[0], 0x0723_0203);
    assert_eq!(words[1], 0x0001_0400);
    let bound = words[3];
    assert!(bound > 1);

    let mut pos = 5usize;
    let mut ops = Vec::new();
    let mut seen_defs = HashSet::new();
    let mut has_cap_rq = false;
    let mut has_ext_rq = false;
    let mut has_binding_3 = false;
    let mut selection_merges = 0usize;
    let mut idx_uless = None;
    let mut idx_isnan = None;
    let mut idx_isinf = None;
    let mut idx_dot = None;
    let mut idx_fgt = None;
    let mut idx_rq_init = None;
    while pos < words.len() {
        let hdr = words[pos];
        let wc = (hdr >> 16) as usize;
        let op = hdr & 0xffff;
        assert!(wc >= 1 && pos + wc <= words.len(), "bad word count at {pos}: {wc}");
        let operands = &words[pos + 1..pos + wc];
        let inst_idx = ops.len();
        ops.push(op);
        if op == spirv::Op::Decorate as u32
            && operands.len() == 3
            && operands[1] == spirv::Decoration::Binding as u32
            && operands[2] == 3
        {
            has_binding_3 = true;
        }
        if op == spirv::Op::SelectionMerge as u32 {
            selection_merges += 1;
        }
        if op == spirv::Op::ULessThan as u32 && idx_uless.is_none() {
            idx_uless = Some(inst_idx);
        }
        if op == spirv::Op::IsNan as u32 && idx_isnan.is_none() {
            idx_isnan = Some(inst_idx);
        }
        if op == spirv::Op::IsInf as u32 && idx_isinf.is_none() {
            idx_isinf = Some(inst_idx);
        }
        if op == spirv::Op::Dot as u32 && idx_dot.is_none() {
            idx_dot = Some(inst_idx);
        }
        if op == spirv::Op::FOrdGreaterThan as u32 && idx_fgt.is_none() {
            idx_fgt = Some(inst_idx);
        }
        if op == spirv::Op::RayQueryInitializeKHR as u32 && idx_rq_init.is_none() {
            idx_rq_init = Some(inst_idx);
        }
        if op == 17 && operands == [4472] {
            has_cap_rq = true;
        }
        if op == 10 {
            let mut bytes = Vec::new();
            for &w in operands {
                for b in w.to_le_bytes() {
                    if b == 0 {
                        break;
                    }
                    bytes.push(b);
                }
            }
            if String::from_utf8(bytes).expect("utf8 ext") == "SPV_KHR_ray_query" {
                has_ext_rq = true;
            }
        }
        // Check result ID uniqueness on OpType*/OpConstant/OpVariable/OpFunction/OpLabel.
        let result_id = match op {
            19..=33 | 248 => operands.first().copied(),
            o if o == spirv::Op::TypeAccelerationStructureKHR as u32
                || o == spirv::Op::TypeRayQueryKHR as u32 =>
            {
                operands.first().copied()
            }
            43 | 54 | 59 | 61 | 65 | 80 | 81 | 170 => operands.get(1).copied(),
            o if o == spirv::Op::RayQueryProceedKHR as u32
                || o == spirv::Op::RayQueryGetIntersectionTypeKHR as u32
                || o == spirv::Op::RayQueryGetIntersectionTKHR as u32
                || o == spirv::Op::RayQueryGetIntersectionPrimitiveIndexKHR as u32
                || o == spirv::Op::RayQueryGetIntersectionBarycentricsKHR as u32 =>
            {
                operands.get(1).copied()
            }
            _ => None,
        };
        if let Some(id) = result_id {
            assert!(id > 0 && id < bound, "result id {id} out of bound {bound} for op {op}");
            assert!(seen_defs.insert(id), "duplicate def for id {id} at op {op}");
        }
        pos += wc;
    }
    assert_eq!(pos, words.len());
    assert!(has_cap_rq, "missing OpCapability RayQueryKHR (4472)");
    assert!(has_ext_rq, "missing OpExtension SPV_KHR_ray_query");
    for required_op in [
        spirv::Op::RayQueryInitializeKHR as u32,
        spirv::Op::RayQueryProceedKHR as u32,
        spirv::Op::RayQueryGetIntersectionTypeKHR as u32,
        spirv::Op::RayQueryGetIntersectionTKHR as u32,
        spirv::Op::RayQueryGetIntersectionPrimitiveIndexKHR as u32,
        spirv::Op::RayQueryGetIntersectionBarycentricsKHR as u32,
        spirv::Op::FOrdGreaterThanEqual as u32,
        spirv::Op::LoopMerge as u32,
    ] {
        assert!(ops.contains(&required_op), "missing SPIR-V opcode {required_op}");
    }
    assert!(has_binding_3, "missing uniform ray_count Binding 3");
    assert!(selection_merges >= 3, "expected bounds, validity, and hit/miss SelectionMerge");
    let init_at = idx_rq_init.expect("missing OpRayQueryInitializeKHR");
    assert!(idx_uless.expect("missing OpULessThan") < init_at);
    assert!(idx_isnan.expect("missing OpIsNan") < init_at);
    assert!(idx_isinf.expect("missing OpIsInf") < init_at);
    assert!(idx_dot.expect("missing OpDot") < init_at);
    assert!(idx_fgt.expect("missing OpFOrdGreaterThan") < init_at);
}

#[test]
fn trace_ray_cpu_handles_culling_ties_boundaries_degenerates_and_nan() {
    let front_z2 = Triangle {
        v0: [-1.0, -1.0, 2.0],
        v1: [1.0, -1.0, 2.0],
        v2: [0.0, 1.0, 2.0],
        prim_id: 10,
    };
    let front_z2_low_id = Triangle {
        prim_id: 3,
        ..front_z2
    };
    let back_z1 = Triangle {
        v0: [-1.0, -1.0, 1.0],
        v1: [0.0, 1.0, 1.0],
        v2: [1.0, -1.0, 1.0],
        prim_id: 99,
    };
    let degenerate = Triangle {
        v0: [0.0, 0.0, 0.5],
        v1: [1.0, 0.0, 0.5],
        v2: [2.0, 0.0, 0.5],
        prim_id: 1,
    };
    let ray = RayDesc {
        origin: [0.0, 0.0, 0.0],
        dir: [0.0, 0.0, 1.0],
        t_min: 0.0,
        t_max: 10.0,
    };

    // Equal-t tie breaks by lowest prim_id regardless of triangle order.
    let h1 = trace_ray_cpu(&ray, &[front_z2, front_z2_low_id, degenerate], RayQueryFlags::NONE);
    let h2 = trace_ray_cpu(&ray, &[front_z2_low_id, front_z2, degenerate], RayQueryFlags::NONE);
    assert!(h1.hit && h1.prim_id == 3 && h2.prim_id == 3);

    // Backface vs frontface culling on CCW front_z2 (det > 0? Wait: check sign from dir=(0,0,1)).
    let no_cull = trace_ray_cpu(&ray, &[back_z1, front_z2], RayQueryFlags::NONE);
    let cull_back = trace_ray_cpu(&ray, &[back_z1, front_z2], RayQueryFlags::CULL_BACK_FACES);
    let cull_front = trace_ray_cpu(&ray, &[back_z1, front_z2], RayQueryFlags::CULL_FRONT_FACES);
    assert!(no_cull.hit && no_cull.prim_id == 99);
    assert!(cull_back.hit && cull_front.hit && cull_back.prim_id != cull_front.prim_id);

    // Inclusive t_min == t and t_max == t boundaries.
    let exact_min = RayDesc { t_min: 2.0, t_max: 2.0, ..ray };
    assert!(trace_ray_cpu(&exact_min, &[front_z2], RayQueryFlags::NONE).hit);
    let miss_after = RayDesc { t_min: 2.01, t_max: 5.0, ..ray };
    assert!(!trace_ray_cpu(&miss_after, &[front_z2], RayQueryFlags::NONE).hit);

    // Parallel ray misses cleanly.
    let parallel = RayDesc { dir: [1.0, 0.0, 0.0], ..ray };
    assert!(!trace_ray_cpu(&parallel, &[front_z2], RayQueryFlags::NONE).hit);

    // TERMINATE_ON_FIRST_HIT returns first valid triangle in input order.
    let first = trace_ray_cpu(
        &ray,
        &[front_z2, back_z1],
        RayQueryFlags::TERMINATE_ON_FIRST_HIT,
    );
    assert!(first.hit && first.prim_id == 10);

    // Invalid rays fail closed as miss.
    for bad in [
        RayDesc { origin: [f32::NAN, 0.0, 0.0], ..ray },
        RayDesc { dir: [0.0, f32::INFINITY, 0.0], ..ray },
        RayDesc { dir: [0.0, 0.0, 0.0], ..ray },
        RayDesc { t_min: -0.1, ..ray },
        RayDesc { t_min: 5.0, t_max: 2.0, ..ray },
        RayDesc { t_max: f32::NAN, ..ray },
    ] {
        assert!(!trace_ray_cpu(&bad, &[front_z2], RayQueryFlags::NONE).hit);
    }
}
