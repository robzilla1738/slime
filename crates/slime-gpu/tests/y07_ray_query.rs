//! Integration tests for Y07 hardware ray-query capability contracts,
//! Metal 2.4+ MSL compilation (`xcrun -sdk macosx metal`), Vulkan SPIR-V 1.4
//! `SPV_KHR_ray_query` emission, portable WGSL software-BVH Naga validation,
//! and deterministic CPU oracle semantics.

use std::process::Command;

use slime_gpu::{
    emit_metal_ray_query_msl, emit_ray_query_shader, emit_vulkan_ray_query_spirv,
    emit_wgsl_ray_query, portable_fallback_for, ray_query_support, resolve_feature_plan,
    trace_ray_cpu, validate_ray_query_spec, validate_spirv_words, FeatureFallback, FeatureRequest,
    GpuBackendKind, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuErrorKind, GpuFeatureFlags,
    RayDesc, RayQueryFlags, RayQueryShaderSpec, RayQuerySupport, RayQueryTarget, Triangle,
};
use spirv::{Capability, Op};

fn device(backend: GpuBackendKind, class: GpuDeviceClass, features: GpuFeatureFlags) -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend,
        device_name: format!("test-{}", backend.as_str()),
        vendor: "Test".to_string(),
        vendor_id: 0,
        device_id: 0,
        architecture: "test".to_string(),
        driver_version: "1.0".to_string(),
        device_class: class,
        limits: GpuDeviceLimits::default(),
        features,
    }
}

#[test]
fn ray_query_capability_contract_never_silently_downgrades() {
    let no_rq_metal = device(
        GpuBackendKind::Metal,
        GpuDeviceClass::IntegratedGpu,
        GpuFeatureFlags::NONE,
    );
    let err = resolve_feature_plan(
        &no_rq_metal,
        FeatureRequest {
            required: GpuFeatureFlags::RAY_QUERY,
            optional: GpuFeatureFlags::NONE,
        },
    )
    .expect_err("missing RAY_QUERY must fail closed");
    assert_eq!(err.kind, GpuErrorKind::Unsupported);
    assert_eq!(
        ray_query_support(&no_rq_metal),
        RayQuerySupport::SoftwareBvhFallback
    );

    let plan = resolve_feature_plan(
        &no_rq_metal,
        FeatureRequest {
            required: GpuFeatureFlags::NONE,
            optional: GpuFeatureFlags::RAY_QUERY,
        },
    )
    .expect("optional RAY_QUERY resolves explicitly to software BVH");
    assert_eq!(
        portable_fallback_for(GpuFeatureFlags::RAY_QUERY),
        FeatureFallback::SoftwareBvh
    );
    assert_eq!(plan.fallbacks.len(), 1);
    assert_eq!(plan.fallbacks[0].2, FeatureFallback::SoftwareBvh);

    for (bk, expected) in [
        (GpuBackendKind::Metal, "Metal 2.4+ (Apple7+)"),
        (GpuBackendKind::Vulkan, "Vulkan VK_KHR_ray_query"),
        (GpuBackendKind::D3D12, "D3D12 DXR 1.1 Tier 1.1"),
    ] {
        let hw = device(bk, GpuDeviceClass::DiscreteGpu, GpuFeatureFlags::RAY_QUERY);
        assert_eq!(
            ray_query_support(&hw),
            RayQuerySupport::Hardware {
                api_requirement: expected
            }
        );
    }

    let oracle = device(
        GpuBackendKind::CpuOracle,
        GpuDeviceClass::SoftwareCpu,
        GpuFeatureFlags::RAY_QUERY,
    );
    assert_eq!(
        ray_query_support(&oracle),
        RayQuerySupport::SoftwareBvhFallback
    );

    let spec = RayQueryShaderSpec::default();
    let hw_err = emit_ray_query_shader(&spec, RayQueryTarget::MetalMsl, Some(&no_rq_metal))
        .expect_err("MetalMsl on non-RAY_QUERY device must fail");
    assert_eq!(hw_err.kind, GpuErrorKind::Unsupported);
    let vk_err = emit_ray_query_shader(&spec, RayQueryTarget::VulkanSpirv, Some(&no_rq_metal))
        .expect_err("VulkanSpirv on non-RAY_QUERY device must fail");
    assert_eq!(vk_err.kind, GpuErrorKind::Unsupported);
    let sw = emit_ray_query_shader(&spec, RayQueryTarget::WgslSoftwareBvh, Some(&no_rq_metal))
        .expect("explicit WGSL software-BVH succeeds");
    assert_eq!(sw.fallback, Some(FeatureFallback::SoftwareBvh));
    assert!(sw.wgsl.is_some());
}

#[test]
fn ray_query_spec_validation_rejects_invalid_inputs() {
    for bad in [
        RayQueryShaderSpec {
            entry_point: String::new(),
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            entry_point: "1bad".to_string(),
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            workgroup_size: 0,
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            workgroup_size: 2048,
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            flags: RayQueryFlags::CULL_BACK_FACES.union(RayQueryFlags::CULL_FRONT_FACES),
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            flags: RayQueryFlags(1 << 20),
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            entry_point: "return".to_string(),
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            entry_point: "kernel".to_string(),
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            entry_point: "fn".to_string(),
            ..RayQueryShaderSpec::default()
        },
        RayQueryShaderSpec {
            entry_point: "struct".to_string(),
            ..RayQueryShaderSpec::default()
        },
    ] {
        let err = validate_ray_query_spec(&bad).expect_err("invalid spec must fail");
        assert_eq!(err.kind, GpuErrorKind::Validation);
    }

    // Mismatched backend hardware targets fail closed.
    let metal_hw = device(
        GpuBackendKind::Metal,
        GpuDeviceClass::IntegratedGpu,
        GpuFeatureFlags::RAY_QUERY,
    );
    let vulkan_hw = device(
        GpuBackendKind::Vulkan,
        GpuDeviceClass::DiscreteGpu,
        GpuFeatureFlags::RAY_QUERY,
    );
    let spec = RayQueryShaderSpec::default();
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
fn cpu_oracle_handles_occlusion_tiebreak_cull_clips_and_nan() {
    let near = Triangle {
        v0: [-1.0, -1.0, 2.0],
        v1: [1.0, -1.0, 2.0],
        v2: [0.0, 1.0, 2.0],
        prim_id: 7,
    };
    let far = Triangle {
        v0: [-2.0, -2.0, 5.0],
        v1: [2.0, -2.0, 5.0],
        v2: [0.0, 2.0, 5.0],
        prim_id: 1,
    };
    let tie_hi = Triangle { prim_id: 9, ..near };
    let tie_lo = Triangle { prim_id: 3, ..near };
    let ray = RayDesc {
        origin: [0.0, 0.0, 0.0],
        dir: [0.0, 0.0, 1.0],
        t_min: 0.0,
        t_max: 100.0,
    };

    // Occlusion: picks near over far.
    let h_occ = trace_ray_cpu(&ray, &[far, near], RayQueryFlags::NONE);
    assert!(h_occ.hit && h_occ.prim_id == 7 && (h_occ.t - 2.0).abs() < 1e-6);

    // Deterministic tie-break: smallest prim_id wins regardless of slice order.
    let h_tie = trace_ray_cpu(&ray, &[tie_hi, tie_lo], RayQueryFlags::NONE);
    assert!(h_tie.hit && h_tie.prim_id == 3);

    // Terminate on first hit returns first valid primitive in order.
    let h_any = trace_ray_cpu(&ray, &[far, near], RayQueryFlags::TERMINATE_ON_FIRST_HIT);
    assert!(h_any.hit && h_any.prim_id == 1);

    // Face culling (near has det > 0 for dir +Z).
    let h_cull_back = trace_ray_cpu(&ray, &[near], RayQueryFlags::CULL_BACK_FACES);
    assert!(!h_cull_back.hit);
    let h_cull_front = trace_ray_cpu(&ray, &[near], RayQueryFlags::CULL_FRONT_FACES);
    assert!(h_cull_front.hit);

    // t_min / t_max clipping.
    let h_clip = trace_ray_cpu(
        &RayDesc {
            t_min: 2.5,
            t_max: 4.5,
            ..ray
        },
        &[near, far],
        RayQueryFlags::NONE,
    );
    assert!(!h_clip.hit);

    // Miss ray.
    let h_miss = trace_ray_cpu(
        &RayDesc {
            dir: [1.0, 0.0, 0.0],
            ..ray
        },
        &[near, far],
        RayQueryFlags::NONE,
    );
    assert!(!h_miss.hit && h_miss.prim_id == u32::MAX);

    // NaN / negative t_min / inverted t_max / zero-direction rejection.
    for bad_ray in [
        RayDesc {
            origin: [f32::NAN, 0.0, 0.0],
            ..ray
        },
        RayDesc {
            dir: [0.0, f32::INFINITY, 1.0],
            ..ray
        },
        RayDesc { t_min: -0.1, ..ray },
        RayDesc {
            t_min: 5.0,
            t_max: 1.0,
            ..ray
        },
        RayDesc {
            dir: [0.0, 0.0, 0.0],
            ..ray
        },
    ] {
        assert!(!trace_ray_cpu(&bad_ray, &[near], RayQueryFlags::NONE).hit);
    }
}

#[test]
fn vulkan_spirv_ray_query_declares_khr_ops_and_validates_structure() {
    let spec = RayQueryShaderSpec {
        entry_point: "trace_rq".to_string(),
        workgroup_size: 32,
        flags: RayQueryFlags::TERMINATE_ON_FIRST_HIT.union(RayQueryFlags::CULL_BACK_FACES),
    };
    let words = emit_vulkan_ray_query_spirv(&spec).expect("SPIR-V emit");
    let entries = validate_spirv_words(&words, &["trace_rq"]).expect("SPIR-V header/entry valid");
    assert_eq!(entries, vec!["trace_rq"]);
    assert_eq!(words[0], 0x0723_0203);
    assert!(words[1] >= 0x0001_0400);

    let bound = words[3];
    let mut ops = Vec::new();
    let mut has_cap_rq = false;
    let mut has_ext_rq = false;
    let mut body = &words[5..];
    while let Some(&hdr) = body.first() {
        let len = (hdr >> 16) as usize;
        assert!(len >= 1 && len <= body.len(), "bad SPIR-V instruction len");
        let op = Op::from_u32(hdr & 0xffff).expect("valid spirv::Op");
        let inst = &body[..len];
        ops.push(op);
        if op == Op::Capability && inst[1] == Capability::RayQueryKHR as u32 {
            has_cap_rq = true;
        }
        if op == Op::Extension {
            let s: String = inst[1..]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .take_while(|&b| b != 0)
                .map(char::from)
                .collect();
            if s == "SPV_KHR_ray_query" {
                has_ext_rq = true;
            }
        }
        for &w in &inst[1..] {
            if matches!(
                op,
                Op::Load
                    | Op::AccessChain
                    | Op::CompositeExtract
                    | Op::RayQueryProceedKHR
                    | Op::RayQueryGetIntersectionTypeKHR
                    | Op::RayQueryGetIntersectionTKHR
                    | Op::RayQueryGetIntersectionPrimitiveIndexKHR
                    | Op::RayQueryGetIntersectionBarycentricsKHR
            ) {
                assert!(w < bound, "SPIR-V operand ID {w} exceeds bound {bound}");
            }
        }
        body = &body[len..];
    }
    assert!(has_cap_rq, "missing OpCapability RayQueryKHR");
    assert!(has_ext_rq, "missing OpExtension SPV_KHR_ray_query");
    for required in [
        Op::ULessThan,
        Op::IsNan,
        Op::IsInf,
        Op::Any,
        Op::FOrdGreaterThanEqual,
        Op::FOrdGreaterThan,
        Op::Dot,
        Op::TypeAccelerationStructureKHR,
        Op::TypeRayQueryKHR,
        Op::RayQueryInitializeKHR,
        Op::RayQueryProceedKHR,
        Op::RayQueryGetIntersectionTypeKHR,
        Op::RayQueryGetIntersectionTKHR,
        Op::RayQueryGetIntersectionPrimitiveIndexKHR,
        Op::RayQueryGetIntersectionBarycentricsKHR,
    ] {
        assert!(ops.contains(&required), "missing SPIR-V op {required:?}");
    }
}

#[test]
fn wgsl_software_bvh_validates_under_naga() {
    for flags in [
        RayQueryFlags::NONE,
        RayQueryFlags::CULL_BACK_FACES,
        RayQueryFlags::CULL_FRONT_FACES.union(RayQueryFlags::TERMINATE_ON_FIRST_HIT),
    ] {
        let spec = RayQueryShaderSpec {
            entry_point: "sw_bvh_trace".to_string(),
            workgroup_size: 64,
            flags,
        };
        let wgsl = emit_wgsl_ray_query(&spec).expect("WGSL emit");
        let module = naga::front::wgsl::parse_str(&wgsl)
            .map_err(|e| e.emit_to_string(&wgsl))
            .expect("WGSL parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("WGSL Naga validation");
        assert_eq!(module.entry_points[0].name, "sw_bvh_trace");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn metal_ray_query_msl_compiles_with_xcrun_metal() {
    let dir = std::env::temp_dir().join(format!("slime_y07_rq_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    for (idx, flags) in [
        RayQueryFlags::NONE,
        RayQueryFlags::CULL_BACK_FACES,
        RayQueryFlags::CULL_FRONT_FACES.union(RayQueryFlags::TERMINATE_ON_FIRST_HIT),
    ]
    .into_iter()
    .enumerate()
    {
        let spec = RayQueryShaderSpec {
            entry_point: format!("rq_kernel_{idx}"),
            workgroup_size: 64,
            flags,
        };
        let msl = emit_metal_ray_query_msl(&spec).expect("MSL emit");
        assert!(msl.contains("intersector<triangle_data>"));
        assert!(msl.contains("primitive_acceleration_structure"));
        let metal_path = dir.join(format!("rq_{idx}.metal"));
        let air_path = dir.join(format!("rq_{idx}.air"));
        std::fs::write(&metal_path, &msl).expect("write .metal");
        let out = Command::new("xcrun")
            .args([
                "-sdk",
                "macosx",
                "metal",
                "-std=metal3.0",
                "-c",
                metal_path.to_str().expect("utf8 path"),
                "-o",
                air_path.to_str().expect("utf8 path"),
            ])
            .output()
            .expect("xcrun metal");
        assert!(
            out.status.success(),
            "xcrun metal failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            std::fs::metadata(&air_path).expect("air meta").len() > 0,
            "empty .air output"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
