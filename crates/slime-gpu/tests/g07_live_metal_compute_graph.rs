//! Live Apple Metal 4 execution parity across all 5 fused ComputeGraph stage patterns (G07):
//! Elementwise (chained Map/Zip), Filter (predicate + short-circuit post_map),
//! Reduce (sum/max), PrefixScan (inclusive & exclusive), and Scatter (duplicate Sum).

#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use slime_gpu::backend::{DispatchMode, GpuExecutionSession};
use slime_gpu::capabilities::{FeatureRequest, GpuBackendKind, GpuFeatureFlags};
use slime_gpu::compile_gpu_module;
use slime_gpu::exclusivity::GpuAccessMode;
use slime_gpu::ir::{
    GpuAddressSpace, GpuAtomicOp, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalId,
    GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuScalar,
    GpuStage, GpuStmt, GpuType,
};
use slime_gpu::naga_emit::CompileOptions;
use slime_gpu::native_rt::NativeGpuDriver;
use slime_gpu::resources::{
    BufferDesc, BufferUsage, ByteSpan, MemoryKind, QueueId, SubmissionBinding, SubresourceSpan,
};
use slime_gpu::validate::BackendLimits;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn ensure_metal_rt() -> PathBuf {
    static RT: OnceLock<PathBuf> = OnceLock::new();
    RT.get_or_init(|| {
        let out_dir = PathBuf::from(
            std::env::var_os("CARGO_TARGET_DIR")
                .unwrap_or_else(|| repo_root().join("target").into_os_string()),
        )
        .join("slime-rt-gpu");
        let bin = out_dir.join("slime_gpu_metal");
        if !bin.exists() {
            let status = Command::new("bash")
                .arg(repo_root().join("runtime/slime-rt-gpu/build.sh"))
                .arg(&out_dir)
                .status()
                .expect("build slime_gpu_metal");
            assert!(status.success(), "runtime/slime-rt-gpu/build.sh failed");
        }
        bin
    })
    .clone()
}

fn u32_bytes(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn bytes_u32(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn storage_buf(
    sess: &mut GpuExecutionSession<NativeGpuDriver>,
    label: &str,
    bytes: u64,
    host_write: bool,
    map_read: bool,
) -> slime_gpu::resources::DeviceBufferHandle {
    let mut usage = BufferUsage::STORAGE;
    if host_write {
        usage = usage.union(BufferUsage::HOST_WRITE);
    }
    if map_read {
        usage = usage.union(BufferUsage::MAP_READ);
    }
    sess.create_buffer(BufferDesc {
        label: label.into(),
        byte_size: bytes,
        usage,
        memory: MemoryKind::DeviceLocal,
    })
    .expect("create buffer")
}

fn bind(
    buffer: slime_gpu::resources::DeviceBufferHandle,
    bytes: u64,
    binding: u32,
    access: GpuAccessMode,
) -> SubmissionBinding {
    SubmissionBinding {
        buffer,
        span: SubresourceSpan::Bytes(ByteSpan::whole(bytes)),
        group: 0,
        binding,
        access,
    }
}

fn gid_x() -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    }
}

fn arr_idx(gid: u32, idx: GpuExpr) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Global(GpuGlobalId(gid))),
        index: Box::new(idx),
    }
}

fn assign_arr(gid: u32, idx: GpuExpr, value: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace::global(GpuGlobalId(gid)).index(idx),
        value,
    }
}

fn bin_u32(op: GpuBinaryOp, l: GpuExpr, r: GpuExpr) -> GpuExpr {
    GpuExpr::Binary {
        op,
        lhs: Box::new(l),
        rhs: Box::new(r),
    }
}

fn lit_u32(v: u32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::U32(v))
}

fn gvar(name: &str, binding: u32, space: GpuAddressSpace, elem: GpuType) -> GpuGlobalVar {
    GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space,
        ty: GpuType::RuntimeArray {
            elem: Box::new(elem),
        },
        source_table: None,
        source_column: None,
    }
}

fn make_module(name: &str, globals: Vec<GpuGlobalVar>, body: Vec<GpuStmt>) -> GpuModule {
    let mut m = GpuModule::new(name);
    for g in globals {
        m.add_global(g);
    }
    m.add_function(GpuFunction {
        name: name.into(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::Vector { size: slime_gpu::ir::GpuVecSize::Tri, scalar: GpuScalar::U32 },
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([64, 1, 1]),
        body,
    });
    m
}

#[test]
fn g07_live_metal4_all_five_compute_graph_stages_exact() {
    let rt = ensure_metal_rt();
    let driver = NativeGpuDriver::spawn(&rt).expect("spawn slime_gpu_metal");
    let req = FeatureRequest {
        required: GpuFeatureFlags::STORAGE_ATOMICS_U32,
        optional: GpuFeatureFlags::default(),
    };
    let mut sess = GpuExecutionSession::new(driver, 64 * 1024 * 1024, req).expect("open metal session");
    assert_eq!(sess.device_info().backend, GpuBackendKind::Metal);
    let limits = BackendLimits::default();
    let opts = CompileOptions::default();

    let n = 64u32;
    let nbytes = u64::from(n) * 4;
    let src_a: Vec<u32> = (0..n).map(|i| (i * 5 + 3) % 19).collect();
    let src_b: Vec<u32> = (0..n).map(|i| i + 1).collect();

    // 1. Elementwise fused chain: ((a * 2) + b) * 3
    {
        let mod_ew = make_module(
            "cg_elementwise",
            vec![
                gvar("a", 0, GpuAddressSpace::StorageRead, GpuType::u32()),
                gvar("b", 1, GpuAddressSpace::StorageRead, GpuType::u32()),
                gvar("out", 2, GpuAddressSpace::StorageReadWrite, GpuType::u32()),
            ],
            vec![assign_arr(
                2,
                gid_x(),
                bin_u32(
                    GpuBinaryOp::Mul,
                    bin_u32(
                        GpuBinaryOp::Add,
                        bin_u32(GpuBinaryOp::Mul, arr_idx(0, gid_x()), lit_u32(2)),
                        arr_idx(1, gid_x()),
                    ),
                    lit_u32(3),
                ),
            )],
        );
        let bundle = compile_gpu_module(&mod_ew, &limits, &opts).expect("compile elementwise");
        assert!(!bundle.shaders.hlsl.is_empty());
        let ba = storage_buf(&mut sess, "ew_a", nbytes, true, false);
        let bb = storage_buf(&mut sess, "ew_b", nbytes, true, false);
        let bo = storage_buf(&mut sess, "ew_out", nbytes, false, true);
        sess.write_buffer(ba, 0, &u32_bytes(&src_a)).expect("metal gpu op");
        sess.write_buffer(bb, 0, &u32_bytes(&src_b)).expect("metal gpu op");
        let pipe = sess
            .compile_pipeline(&bundle.manifest.entry_points[0].msl_name, [64, 1, 1], bundle.shaders.msl.as_bytes())
            .expect("metal gpu op");
        let sub = sess
            .dispatch(
                QueueId(0),
                pipe,
                DispatchMode::Direct([1, 1, 1]),
                &[
                    bind(ba, nbytes, 0, GpuAccessMode::Read),
                    bind(bb, nbytes, 1, GpuAccessMode::Read),
                    bind(bo, nbytes, 2, GpuAccessMode::ReadWrite),
                ],
                &[],
                true,
                false,
            )
            .expect("metal gpu op");
        let tk = sess.begin_async_readback(sub, bo, ByteSpan::whole(nbytes)).expect("metal gpu op");
        let got = bytes_u32(&sess.wait_readback(tk).expect("metal gpu op"));
        let exp: Vec<u32> = src_a.iter().zip(&src_b).map(|(a, b)| (a * 2 + b) * 3).collect();
        assert_eq!(got, exp, "fused Elementwise parity mismatch");
    }

    // 2. Filter (predicate keep = a != 0, short-circuit post_map = 100 / a)
    {
        let mod_filt = make_module(
            "cg_filter",
            vec![
                gvar("a", 0, GpuAddressSpace::StorageRead, GpuType::u32()),
                gvar("keep", 1, GpuAddressSpace::StorageReadWrite, GpuType::u32()),
                gvar("mapped", 2, GpuAddressSpace::StorageReadWrite, GpuType::u32()),
            ],
            vec![
                GpuStmt::Let {
                    id: 0,
                    name: "x".into(),
                    ty: GpuType::u32(),
                    init: arr_idx(0, gid_x()),
                    mutable: false,
                },
                GpuStmt::If {
                    cond: bin_u32(GpuBinaryOp::Ne, GpuExpr::Local(0), lit_u32(0)),
                    then_body: vec![
                        assign_arr(1, gid_x(), lit_u32(1)),
                        assign_arr(2, gid_x(), bin_u32(GpuBinaryOp::Div, lit_u32(100), GpuExpr::Local(0))),
                    ],
                    else_body: vec![
                        assign_arr(1, gid_x(), lit_u32(0)),
                        assign_arr(2, gid_x(), lit_u32(0)),
                    ],
                },
            ],
        );
        let bundle = compile_gpu_module(&mod_filt, &limits, &opts).expect("compile filter");
        assert!(!bundle.shaders.hlsl.is_empty());
        let ba = storage_buf(&mut sess, "f_a", nbytes, true, false);
        let bk = storage_buf(&mut sess, "f_k", nbytes, false, true);
        let bm = storage_buf(&mut sess, "f_m", nbytes, false, true);
        sess.write_buffer(ba, 0, &u32_bytes(&src_a)).expect("metal gpu op");
        let pipe = sess
            .compile_pipeline(&bundle.manifest.entry_points[0].msl_name, [64, 1, 1], bundle.shaders.msl.as_bytes())
            .expect("metal gpu op");
        let sub = sess
            .dispatch(
                QueueId(0),
                pipe,
                DispatchMode::Direct([1, 1, 1]),
                &[
                    bind(ba, nbytes, 0, GpuAccessMode::Read),
                    bind(bk, nbytes, 1, GpuAccessMode::ReadWrite),
                    bind(bm, nbytes, 2, GpuAccessMode::ReadWrite),
                ],
                &[],
                true,
                false,
            )
            .expect("metal gpu op");
        let tk = sess.begin_async_readback(sub, bk, ByteSpan::whole(nbytes)).expect("metal gpu op");
        let tm = sess.begin_async_readback(sub, bm, ByteSpan::whole(nbytes)).expect("metal gpu op");
        let got_k = bytes_u32(&sess.wait_readback(tk).expect("metal gpu op"));
        let got_m = bytes_u32(&sess.wait_readback(tm).expect("metal gpu op"));
        let exp_k: Vec<u32> = src_a.iter().map(|&x| u32::from(x != 0)).collect();
        let exp_m: Vec<u32> = src_a.iter().map(|&x| 100u32.checked_div(x).unwrap_or(0)).collect();
        assert_eq!(got_k, exp_k, "Filter keep mask mismatch");
        assert_eq!(got_m, exp_m, "Filter post_map short-circuit mismatch");
    }

    // 3. Reduce (atomic Add + Max over 64 elements)
    {
        let mod_red = make_module(
            "cg_reduce",
            vec![
                gvar("a", 0, GpuAddressSpace::StorageRead, GpuType::u32()),
                gvar("acc", 1, GpuAddressSpace::StorageReadWrite, GpuType::Atomic(GpuScalar::U32)),
            ],
            vec![
                GpuStmt::Let {
                    id: 0,
                    name: "v".into(),
                    ty: GpuType::u32(),
                    init: arr_idx(0, gid_x()),
                    mutable: false,
                },
                GpuStmt::Atomic {
                    target: GpuPlace::global(GpuGlobalId(1)).index(lit_u32(0)),
                    op: GpuAtomicOp::Add,
                    value: GpuExpr::Local(0),
                    compare: None,
                    result_local: None,
                },
                GpuStmt::Atomic {
                    target: GpuPlace::global(GpuGlobalId(1)).index(lit_u32(1)),
                    op: GpuAtomicOp::Max,
                    value: GpuExpr::Local(0),
                    compare: None,
                    result_local: None,
                },
            ],
        );
        let bundle = compile_gpu_module(&mod_red, &limits, &opts).expect("compile reduce");
        let ba = storage_buf(&mut sess, "r_a", nbytes, true, false);
        let bacc = storage_buf(&mut sess, "r_acc", 16, true, true);
        sess.write_buffer(ba, 0, &u32_bytes(&src_a)).expect("metal gpu op");
        sess.write_buffer(bacc, 0, &u32_bytes(&[0, 0, 0, 0])).expect("metal gpu op");
        let pipe = sess
            .compile_pipeline(&bundle.manifest.entry_points[0].msl_name, [64, 1, 1], bundle.shaders.msl.as_bytes())
            .expect("metal gpu op");
        let sub = sess
            .dispatch(
                QueueId(0),
                pipe,
                DispatchMode::Direct([1, 1, 1]),
                &[
                    bind(ba, nbytes, 0, GpuAccessMode::Read),
                    bind(bacc, 16, 1, GpuAccessMode::ReadWrite),
                ],
                &[],
                true,
                false,
            )
            .expect("metal gpu op");
        let tk = sess.begin_async_readback(sub, bacc, ByteSpan::whole(16)).expect("metal gpu op");
        let got = bytes_u32(&sess.wait_readback(tk).expect("metal gpu op"));
        let sum: u32 = src_a.iter().sum();
        let max_v: u32 = *src_a.iter().max().expect("metal gpu op");
        assert_eq!(&got[..2], &[sum, max_v], "Reduce sum/max mismatch");
    }

    // 4. PrefixScan (inclusive & exclusive)
    {
        let mod_scan = make_module(
            "cg_scan",
            vec![
                gvar("a", 0, GpuAddressSpace::StorageRead, GpuType::u32()),
                gvar("inc", 1, GpuAddressSpace::StorageReadWrite, GpuType::u32()),
                gvar("exc", 2, GpuAddressSpace::StorageReadWrite, GpuType::u32()),
            ],
            vec![
                GpuStmt::Let { id: 0, name: "i".into(), ty: GpuType::u32(), init: gid_x(), mutable: false },
                GpuStmt::Let { id: 1, name: "j".into(), ty: GpuType::u32(), init: lit_u32(0), mutable: true },
                GpuStmt::Let { id: 2, name: "s".into(), ty: GpuType::u32(), init: lit_u32(0), mutable: true },
                GpuStmt::Loop {
                    body: vec![
                        GpuStmt::If {
                            cond: bin_u32(GpuBinaryOp::Ge, GpuExpr::Local(1), GpuExpr::Local(0)),
                            then_body: vec![GpuStmt::Break],
                            else_body: vec![],
                        },
                        GpuStmt::Assign {
                            target: GpuPlace::local(2),
                            value: bin_u32(GpuBinaryOp::Add, GpuExpr::Local(2), arr_idx(0, GpuExpr::Local(1))),
                        },
                    ],
                    continuing: vec![GpuStmt::Assign {
                        target: GpuPlace::local(1),
                        value: bin_u32(GpuBinaryOp::Add, GpuExpr::Local(1), lit_u32(1)),
                    }],
                },
                assign_arr(1, GpuExpr::Local(0), bin_u32(GpuBinaryOp::Add, GpuExpr::Local(2), arr_idx(0, GpuExpr::Local(0)))),
                assign_arr(2, GpuExpr::Local(0), GpuExpr::Local(2)),
            ],
        );
        let bundle = compile_gpu_module(&mod_scan, &limits, &opts).expect("compile prefix scan");
        let ba = storage_buf(&mut sess, "s_a", nbytes, true, false);
        let bi = storage_buf(&mut sess, "s_i", nbytes, false, true);
        let be = storage_buf(&mut sess, "s_e", nbytes, false, true);
        sess.write_buffer(ba, 0, &u32_bytes(&src_a)).expect("metal gpu op");
        let pipe = sess
            .compile_pipeline(&bundle.manifest.entry_points[0].msl_name, [64, 1, 1], bundle.shaders.msl.as_bytes())
            .expect("metal gpu op");
        let sub = sess
            .dispatch(
                QueueId(0),
                pipe,
                DispatchMode::Direct([1, 1, 1]),
                &[
                    bind(ba, nbytes, 0, GpuAccessMode::Read),
                    bind(bi, nbytes, 1, GpuAccessMode::ReadWrite),
                    bind(be, nbytes, 2, GpuAccessMode::ReadWrite),
                ],
                &[],
                true,
                false,
            )
            .expect("metal gpu op");
        let ti = sess.begin_async_readback(sub, bi, ByteSpan::whole(nbytes)).expect("metal gpu op");
        let te = sess.begin_async_readback(sub, be, ByteSpan::whole(nbytes)).expect("metal gpu op");
        let got_inc = bytes_u32(&sess.wait_readback(ti).expect("metal gpu op"));
        let got_exc = bytes_u32(&sess.wait_readback(te).expect("metal gpu op"));
        let exp_inc: Vec<u32> = src_a.iter().scan(0u32, |a, &x| { *a += x; Some(*a) }).collect();
        let exp_exc: Vec<u32> = exp_inc.iter().zip(&src_a).map(|(i, x)| i - x).collect();
        assert_eq!(got_inc, exp_inc, "inclusive PrefixScan mismatch");
        assert_eq!(got_exc, exp_exc, "exclusive PrefixScan mismatch");
    }

    // 5. Scatter (duplicate Sum into 8 bins using atomicAdd)
    {
        let bins = 8u32;
        let indices: Vec<u32> = (0..n).map(|i| (i * 3 + 1) % bins).collect();
        let mod_scat = make_module(
            "cg_scatter",
            vec![
                gvar("vals", 0, GpuAddressSpace::StorageRead, GpuType::u32()),
                gvar("idx", 1, GpuAddressSpace::StorageRead, GpuType::u32()),
                gvar("dst", 2, GpuAddressSpace::StorageReadWrite, GpuType::Atomic(GpuScalar::U32)),
            ],
            vec![GpuStmt::Atomic {
                target: GpuPlace::global(GpuGlobalId(2)).index(arr_idx(1, gid_x())),
                op: GpuAtomicOp::Add,
                value: arr_idx(0, gid_x()),
                compare: None,
                result_local: None,
            }],
        );
        let bundle = compile_gpu_module(&mod_scat, &limits, &opts).expect("compile scatter");
        let bbytes = u64::from(bins) * 4;
        let bv = storage_buf(&mut sess, "sc_v", nbytes, true, false);
        let bi = storage_buf(&mut sess, "sc_i", nbytes, true, false);
        let bd = storage_buf(&mut sess, "sc_d", bbytes, true, true);
        sess.write_buffer(bv, 0, &u32_bytes(&src_a)).expect("metal gpu op");
        sess.write_buffer(bi, 0, &u32_bytes(&indices)).expect("metal gpu op");
        sess.write_buffer(bd, 0, &u32_bytes(&vec![0u32; bins as usize])).expect("metal gpu op");
        let pipe = sess
            .compile_pipeline(&bundle.manifest.entry_points[0].msl_name, [64, 1, 1], bundle.shaders.msl.as_bytes())
            .expect("metal gpu op");
        let sub = sess
            .dispatch(
                QueueId(0),
                pipe,
                DispatchMode::Direct([1, 1, 1]),
                &[
                    bind(bv, nbytes, 0, GpuAccessMode::Read),
                    bind(bi, nbytes, 1, GpuAccessMode::Read),
                    bind(bd, bbytes, 2, GpuAccessMode::ReadWrite),
                ],
                &[],
                true,
                false,
            )
            .expect("metal gpu op");
        let td = sess.begin_async_readback(sub, bd, ByteSpan::whole(bbytes)).expect("metal gpu op");
        let got = bytes_u32(&sess.wait_readback(td).expect("metal gpu op"));
        let mut exp = vec![0u32; bins as usize];
        for (&v, &idx) in src_a.iter().zip(&indices) {
            exp[idx as usize] += v;
        }
        assert_eq!(got, exp, "Scatter Sum mismatch");
    }
}
