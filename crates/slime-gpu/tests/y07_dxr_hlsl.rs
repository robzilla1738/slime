//! TDD tests for Y07 D3D12 DXR 1.1 HLSL (`RayQuery<...>`) ray-query emission.

use slime_gpu::{
    emit_d3d12_ray_query_hlsl, emit_ray_query_shader, GpuBackendKind, GpuDeviceClass,
    GpuDeviceInfo, GpuDeviceLimits, GpuErrorKind, GpuFeatureFlags, RayQueryFlags,
    RayQueryShaderSpec, RayQueryTarget,
};

fn dev(backend: GpuBackendKind, features: GpuFeatureFlags) -> GpuDeviceInfo {
    GpuDeviceInfo {
        backend,
        device_name: format!("test-{}", backend.as_str()),
        vendor: "Test".into(),
        vendor_id: 0,
        device_id: 0,
        architecture: "test".into(),
        driver_version: "1.0".into(),
        device_class: GpuDeviceClass::DiscreteGpu,
        limits: GpuDeviceLimits::default(),
        features,
    }
}

#[test]
fn d3d12_dxr_hlsl_handles_all_flags_and_dxr11_intrinsics() {
    let cases = [
        (RayQueryFlags::NONE, "RayQuery<RAY_FLAG_NONE>"),
        (
            RayQueryFlags::TERMINATE_ON_FIRST_HIT,
            "RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH>",
        ),
        (
            RayQueryFlags::CULL_BACK_FACES,
            "RayQuery<RAY_FLAG_CULL_BACK_FACING_TRIANGLES>",
        ),
        (
            RayQueryFlags::CULL_FRONT_FACES,
            "RayQuery<RAY_FLAG_CULL_FRONT_FACING_TRIANGLES>",
        ),
        (
            RayQueryFlags::TERMINATE_ON_FIRST_HIT.union(RayQueryFlags::CULL_BACK_FACES),
            "RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_CULL_BACK_FACING_TRIANGLES>",
        ),
        (
            RayQueryFlags::TERMINATE_ON_FIRST_HIT.union(RayQueryFlags::CULL_FRONT_FACES),
            "RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_CULL_FRONT_FACING_TRIANGLES>",
        ),
    ];

    for (idx, (flags, expected_rq)) in cases.into_iter().enumerate() {
        let spec = RayQueryShaderSpec {
            entry_point: format!("dxr_trace_{idx}"),
            workgroup_size: 64,
            flags,
        };
        let hlsl = emit_d3d12_ray_query_hlsl(&spec).expect("DXR HLSL emit");
        assert!(hlsl.contains(expected_rq), "missing `{expected_rq}`:\n{hlsl}");
        for required in [
            "RaytracingAccelerationStructure accel : register(t0);",
            "StructuredBuffer<RayDescGpu> rays : register(t1);",
            "RWStructuredBuffer<RayHitGpu> hits : register(u0);",
            "[numthreads(64, 1, 1)]",
            &format!("void dxr_trace_{idx}(uint3 gid : SV_DispatchThreadID)"),
            "TraceRayInline(",
            "Proceed()",
            "CommittedStatus()",
            "COMMITTED_TRIANGLE_HIT",
            "CommittedTriangleBarycentrics()",
            "CommittedRayT()",
            "CommittedInstanceID()",
            "CommittedPrimitiveIndex()",
            "all(isfinite(orig))",
            "all(isfinite(dir))",
        ] {
            assert!(hlsl.contains(required), "missing `{required}` in DXR HLSL:\n{hlsl}");
        }
    }
}

#[test]
fn d3d12_dxr_hlsl_capability_gating_and_artifact_dispatch() {
    let spec = RayQueryShaderSpec::default();
    let d3d_hw = dev(GpuBackendKind::D3D12, GpuFeatureFlags::RAY_QUERY);
    let d3d_no_rq = dev(GpuBackendKind::D3D12, GpuFeatureFlags::NONE);
    let metal_hw = dev(GpuBackendKind::Metal, GpuFeatureFlags::RAY_QUERY);
    let vk_hw = dev(GpuBackendKind::Vulkan, GpuFeatureFlags::RAY_QUERY);

    let art = emit_ray_query_shader(&spec, RayQueryTarget::D3d12DxrHlsl, Some(&d3d_hw))
        .expect("DXR 1.1 on D3D12 with RAY_QUERY");
    assert_eq!(art.target, RayQueryTarget::D3d12DxrHlsl);
    assert!(art.hlsl.is_some());
    assert!(art.msl.is_none());
    assert!(art.spirv.is_none());
    assert!(art.wgsl.is_none());
    assert!(art.fallback.is_none());

    for bad_dev in [&d3d_no_rq, &metal_hw, &vk_hw] {
        let err = emit_ray_query_shader(&spec, RayQueryTarget::D3d12DxrHlsl, Some(bad_dev))
            .expect_err("must fail closed");
        assert_eq!(err.kind, GpuErrorKind::Unsupported);
    }

    let bad_spec = RayQueryShaderSpec {
        flags: RayQueryFlags::CULL_BACK_FACES.union(RayQueryFlags::CULL_FRONT_FACES),
        ..RayQueryShaderSpec::default()
    };
    assert_eq!(
        emit_d3d12_ray_query_hlsl(&bad_spec).expect_err("mutually exclusive cull").kind,
        GpuErrorKind::Validation
    );
}
