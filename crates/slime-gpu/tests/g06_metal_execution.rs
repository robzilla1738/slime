//! Real Apple Metal 4 hardware execution tests for G06.
//!
//! Exercises Slime's emitted MSL shaders through `NativeGpuDriver` and
//! `GpuExecutionSession` (`GpuResourceTracker`), checking every output lane
//! against CPU reference math, indirect dispatch, multi-queue `MTLEvent` fences,
//! async readback polling, hardware GPU timestamps, writable storage textures,
//! offscreen graphics rendering, native `simdgroup_float8x8` matrix units, and
//! every negative/fault/recovery contract without any silent CPU fallback.

#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use slime_gpu::backend::{
    AsyncPollStatus, DispatchMode, GpuBackendDriver, GpuExecutionSession,
};
use slime_gpu::capabilities::{
    FeatureRequest, GpuBackendKind, GpuDeviceClass, GpuFeatureFlags,
};
use slime_gpu::error::GpuErrorKind;
use slime_gpu::exclusivity::GpuAccessMode;
use slime_gpu::native_rt::NativeGpuDriver;
use slime_gpu::resources::{
    BufferDesc, BufferUsage, ByteSpan, MemoryKind, QueueId, SubmissionBinding, SubresourceSpan,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn ensure_runtime_and_fixtures() -> (PathBuf, PathBuf) {
    static INIT: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    INIT.get_or_init(|| {
        let root = repo_root();
        let rt = root.join("target/slime-rt-gpu/slime_gpu_metal");
        if !rt.exists() {
            let status = Command::new("bash")
                .arg(root.join("runtime/slime-rt-gpu/build.sh"))
                .status()
                .expect("build runtime");
            assert!(status.success(), "runtime/slime-rt-gpu/build.sh failed");
        }
        let fx = root.join("target/g06-fixtures");
        if !fx.join("radix_scatter.msl").exists() {
            let status = Command::new(env!("CARGO"))
                .current_dir(&root)
                .args([
                    "run",
                    "--locked",
                    "-p",
                    "slime-gpu",
                    "--example",
                    "emit_g06_suite",
                    "--",
                ])
                .arg(&fx)
                .status()
                .expect("emit g06 fixtures");
            assert!(status.success(), "emit_g06_suite failed");
        }
        (rt, fx)
    })
    .clone()
}

fn read_msl(fx: &Path, name: &str) -> String {
    fs::read_to_string(fx.join(format!("{name}.msl"))).expect("read msl")
}

fn u32_bytes(vals: &[u32]) -> Vec<u8> {
    vals.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn bytes_u32(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn bytes_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn f32_bytes(vals: &[f32]) -> Vec<u8> {
    vals.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn buf_desc(label: &str, bytes: u64, usage: BufferUsage) -> BufferDesc {
    BufferDesc {
        label: label.into(),
        byte_size: bytes,
        usage,
        memory: MemoryKind::DeviceLocal,
    }
}

fn rw_bind(buffer: slime_gpu::resources::DeviceBufferHandle, bytes: u64, binding: u32) -> SubmissionBinding {
    SubmissionBinding {
        buffer,
        span: SubresourceSpan::Bytes(ByteSpan::whole(bytes)),
        group: 0,
        binding,
        access: GpuAccessMode::ReadWrite,
    }
}

fn ro_bind(buffer: slime_gpu::resources::DeviceBufferHandle, bytes: u64, binding: u32) -> SubmissionBinding {
    SubmissionBinding {
        buffer,
        span: SubresourceSpan::Bytes(ByteSpan::whole(bytes)),
        group: 0,
        binding,
        access: GpuAccessMode::Read,
    }
}

fn open_session(rt: &Path) -> GpuExecutionSession<NativeGpuDriver> {
    let driver = NativeGpuDriver::spawn(rt).expect("spawn slime_gpu_metal");
    let req = FeatureRequest {
        required: GpuFeatureFlags::STORAGE_ATOMICS_U32
            .union(GpuFeatureFlags::SUBGROUPS)
            .union(GpuFeatureFlags::SUBGROUP_BALLOT)
            .union(GpuFeatureFlags::SUBGROUP_ARITHMETIC)
            .union(GpuFeatureFlags::INDIRECT_DISPATCH)
            .union(GpuFeatureFlags::ASYNC_READBACK)
            .union(GpuFeatureFlags::TIMESTAMP_QUERY)
            .union(GpuFeatureFlags::MULTI_QUEUE),
        optional: GpuFeatureFlags::MATRIX_UNITS
            .union(GpuFeatureFlags::HALF_FLOAT)
            .union(GpuFeatureFlags::STORAGE_TEXTURES),
    };
    GpuExecutionSession::new(driver, 512 * 1024 * 1024, req).expect("open metal session")
}

#[test]
fn g06_metal_probe_and_core_kernels_lane_exact() {
    let (rt, fx) = ensure_runtime_and_fixtures();
    let mut sess = open_session(&rt);
    let info = sess.device_info().clone();
    assert_eq!(info.backend, GpuBackendKind::Metal);
    assert!(info.device_class.is_physical_gpu());
    assert!(
        matches!(info.device_class, GpuDeviceClass::IntegratedGpu | GpuDeviceClass::DiscreteGpu),
        "unexpected device class {:?}",
        info.device_class
    );
    assert!(!info.device_name.is_empty());
    assert!(info.limits.max_queues >= 4);
    assert!(info.features.contains(GpuFeatureFlags::MATRIX_UNITS));
    assert!(info.features.contains(GpuFeatureFlags::HALF_FLOAT));

    // 1. prefix_sum_portable (64 lanes)
    {
        let input: Vec<u32> = (1..=64).map(|x| x * 3).collect();
        let expected: Vec<u32> = input
            .iter()
            .scan(0u32, |acc, &x| {
                *acc = acc.wrapping_add(x);
                Some(*acc)
            })
            .collect();
        let nbytes = (input.len() * 4) as u64;
        let inp = sess.create_buffer(buf_desc("ps_in", nbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
        let out = sess.create_buffer(buf_desc("ps_out", nbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
        sess.write_buffer(inp, 0, &u32_bytes(&input)).unwrap();
        let pipe = sess.compile_pipeline("prefix_sum_portable", [64, 1, 1], read_msl(&fx, "prefix_sum_portable").as_bytes()).unwrap();
        let sub = sess.dispatch(QueueId(0), pipe, DispatchMode::Direct([1, 1, 1]), &[ro_bind(inp, nbytes, 0), rw_bind(out, nbytes, 1)], &[], true, false).unwrap();
        let ticket = sess.begin_async_readback(sub, out, ByteSpan::whole(nbytes)).unwrap();
        let got = bytes_u32(&sess.wait_readback(ticket).unwrap());
        assert_eq!(got, expected, "prefix_sum_portable mismatch");
    }

    // 2. subgroup_ops (scan + ballot + shuffle xor 1)
    {
        let input: Vec<u32> = (0..32).map(|i| (i % 6) + 1).collect();
        let expected_scan: Vec<u32> = input.iter().scan(0u32, |a, &x| { *a += x; Some(*a) }).collect();
        let mut expected_ballot = 0u32;
        for (i, &v) in input.iter().enumerate() {
            if v > 2 {
                expected_ballot |= 1u32 << i;
            }
        }
        let expected_shfl: Vec<u32> = (0..32).map(|i| input[i ^ 1]).collect();
        let nbytes = 128u64;
        let inp = sess.create_buffer(buf_desc("sg_in", nbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
        let s_out = sess.create_buffer(buf_desc("sg_scan", nbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
        let b_out = sess.create_buffer(buf_desc("sg_bal", nbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
        let sh_out = sess.create_buffer(buf_desc("sg_shfl", nbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
        sess.write_buffer(inp, 0, &u32_bytes(&input)).unwrap();
        let pipe = sess.compile_pipeline("subgroup_ops", [32, 1, 1], read_msl(&fx, "subgroup_ops").as_bytes()).unwrap();
        let sub = sess.dispatch(
            QueueId(0),
            pipe,
            DispatchMode::Direct([1, 1, 1]),
            &[ro_bind(inp, nbytes, 0), rw_bind(s_out, nbytes, 1), rw_bind(b_out, nbytes, 2), rw_bind(sh_out, nbytes, 3)],
            &[],
            true,
            false,
        ).unwrap();
        let t0 = sess.begin_async_readback(sub, s_out, ByteSpan::whole(nbytes)).unwrap();
        let t1 = sess.begin_async_readback(sub, b_out, ByteSpan::whole(nbytes)).unwrap();
        let t2 = sess.begin_async_readback(sub, sh_out, ByteSpan::whole(nbytes)).unwrap();
        assert_eq!(bytes_u32(&sess.wait_readback(t0).unwrap()), expected_scan);
        assert_eq!(bytes_u32(&sess.wait_readback(t1).unwrap()), vec![expected_ballot; 32]);
        assert_eq!(bytes_u32(&sess.wait_readback(t2).unwrap()), expected_shfl);
    }

    // 3. atomic_ops (Add, Min, Max, Xor, Or, CAS)
    {
        let input: Vec<u32> = (1..=64).collect();
        let nbytes = (input.len() * 4) as u64;
        let acc_init = vec![0u32, u32::MAX, 0u32, 0u32, 0u32, 0u32];
        let abytes = (acc_init.len() * 4) as u64;
        let inp = sess.create_buffer(buf_desc("at_in", nbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
        let acc = sess.create_buffer(buf_desc("at_acc", abytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE).union(BufferUsage::MAP_READ))).unwrap();
        sess.write_buffer(inp, 0, &u32_bytes(&input)).unwrap();
        sess.write_buffer(acc, 0, &u32_bytes(&acc_init)).unwrap();
        let pipe = sess.compile_pipeline("atomic_ops", [64, 1, 1], read_msl(&fx, "atomic_ops").as_bytes()).unwrap();
        let sub = sess.dispatch(QueueId(0), pipe, DispatchMode::Direct([1, 1, 1]), &[ro_bind(inp, nbytes, 0), rw_bind(acc, abytes, 1)], &[], true, false).unwrap();
        let ticket = sess.begin_async_readback(sub, acc, ByteSpan::whole(abytes)).unwrap();
        let got = bytes_u32(&sess.wait_readback(ticket).unwrap());
        let sum: u32 = input.iter().sum();
        let xr: u32 = input.iter().fold(0, |a, &x| a ^ x);
        let orv: u32 = input.iter().fold(0, |a, &x| a | x);
        assert_eq!(got, vec![sum, 1, 64, xr, orv, 99]);
    }

    // 4. hash_map_insert (concurrent CAS open-addressing hash map with duplicates)
    {
        let n_keys = 128u32;
        let keys: Vec<u32> = (0..n_keys).map(|i| ((i % 64) * 37) + 1).collect();
        let unique: BTreeSet<u32> = keys.iter().copied().collect();
        let cap = 256usize;
        let kbytes = (keys.len() * 4) as u64;
        let tbytes = (cap * 4) as u64;
        let cfg = [cap as u32 - 1, n_keys, 0, 0];
        let kb = sess.create_buffer(buf_desc("hm_k", kbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
        let tb = sess.create_buffer(buf_desc("hm_t", tbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE).union(BufferUsage::MAP_READ))).unwrap();
        let cb = sess.create_buffer(buf_desc("hm_c", tbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE).union(BufferUsage::MAP_READ))).unwrap();
        let cf = sess.create_buffer(buf_desc("hm_cfg", 16, BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE))).unwrap();
        sess.write_buffer(kb, 0, &u32_bytes(&keys)).unwrap();
        sess.write_buffer(tb, 0, &u32_bytes(&vec![u32::MAX; cap])).unwrap();
        sess.write_buffer(cb, 0, &u32_bytes(&vec![0u32; cap])).unwrap();
        sess.write_buffer(cf, 0, &u32_bytes(&cfg)).unwrap();
        let pipe = sess.compile_pipeline("hash_map_insert", [64, 1, 1], read_msl(&fx, "hash_map_insert").as_bytes()).unwrap();
        let sub = sess.dispatch(
            QueueId(0),
            pipe,
            DispatchMode::Direct([2, 1, 1]),
            &[ro_bind(kb, kbytes, 0), rw_bind(tb, tbytes, 1), rw_bind(cb, tbytes, 2), ro_bind(cf, 16, 3)],
            &[],
            true,
            false,
        ).unwrap();
        let t_tbl = sess.begin_async_readback(sub, tb, ByteSpan::whole(tbytes)).unwrap();
        let t_cnt = sess.begin_async_readback(sub, cb, ByteSpan::whole(tbytes)).unwrap();
        let tbl = bytes_u32(&sess.wait_readback(t_tbl).unwrap());
        let cnt = bytes_u32(&sess.wait_readback(t_cnt).unwrap());
        let mut found = BTreeSet::new();
        for (slot, &k) in tbl.iter().enumerate() {
            if k != u32::MAX {
                assert!(found.insert(k), "duplicate key {k} in hash map");
                assert_eq!(cnt[slot], 2, "expected count=2 for key {k}");
            }
        }
        assert_eq!(found, unique);
    }

    // 5. bitonic_sort_step (full 128-element sort)
    {
        let n = 128usize;
        let mut data: Vec<u32> = (0..n as u32).map(|i| (i.wrapping_mul(2_654_435_761)) ^ (i >> 1)).collect();
        let mut expected = data.clone();
        expected.sort_unstable();
        let bytes = (n * 4) as u64;
        let db = sess.create_buffer(buf_desc("bs_d", bytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE).union(BufferUsage::MAP_READ))).unwrap();
        let cf = sess.create_buffer(buf_desc("bs_cfg", 16, BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE))).unwrap();
        sess.write_buffer(db, 0, &u32_bytes(&data)).unwrap();
        let pipe = sess.compile_pipeline("bitonic_sort_step", [64, 1, 1], read_msl(&fx, "bitonic_sort_step").as_bytes()).unwrap();
        let mut last_sub = None;
        let mut k = 2usize;
        while k <= n {
            let mut j = k >> 1;
            while j > 0 {
                sess.write_buffer(cf, 0, &u32_bytes(&[j as u32, k as u32, 0, 0])).unwrap();
                last_sub = Some(sess.dispatch(
                    QueueId(0),
                    pipe,
                    DispatchMode::Direct([2, 1, 1]),
                    &[rw_bind(db, bytes, 0), ro_bind(cf, 16, 1)],
                    &[],
                    true,
                    false,
                ).unwrap());
                j >>= 1;
            }
            k <<= 1;
        }
        let t = sess.begin_async_readback(last_sub.unwrap(), db, ByteSpan::whole(bytes)).unwrap();
        data = bytes_u32(&sess.wait_readback(t).unwrap());
        assert_eq!(data, expected, "bitonic sort mismatch");
    }

    // 6. ray_cast (16x16 image verified pixel-for-pixel against CPU)
    {
        let (w, h) = (16u32, 16u32);
        let nbytes = u64::from(w * h * 4);
        let pb = sess.create_buffer(buf_desc("ray_px", nbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
        let cf = sess.create_buffer(buf_desc("ray_cfg", 16, BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE))).unwrap();
        sess.write_buffer(cf, 0, &u32_bytes(&[w, h, 0, 0])).unwrap();
        let pipe = sess.compile_pipeline("ray_cast", [64, 1, 1], read_msl(&fx, "ray_cast").as_bytes()).unwrap();
        let sub = sess.dispatch(QueueId(0), pipe, DispatchMode::Direct([(w * h).div_ceil(64), 1, 1]), &[rw_bind(pb, nbytes, 0), ro_bind(cf, 16, 1)], &[], true, false).unwrap();
        let t = sess.begin_async_readback(sub, pb, ByteSpan::whole(nbytes)).unwrap();
        let got = bytes_u32(&sess.wait_readback(t).unwrap());
        for gi in 0..(w * h) {
            let px = gi % w;
            let py = gi / w;
            let u = ((px as f32 + 0.5) / w as f32) * 2.0 - 1.0;
            let v = 1.0 - ((py as f32 + 0.5) / h as f32) * 2.0;
            let a = u * u + v * v + 1.0;
            let disc = 4.0 - a * 3.2775;
            let exp = if disc >= 0.0 {
                let t = (2.0 - disc.sqrt()) / a;
                let shade = ((2.0 - t) / 1.2).clamp(0.1, 1.0);
                let r = (shade * 220.0) as u32;
                let g = (shade * 160.0) as u32;
                let b = (shade * 255.0) as u32;
                0xff00_0000 | r | (g << 8) | (b << 16)
            } else {
                0xff10_1820
            };
            // Allow <= 1 LSB rounding difference for sqrt/div between Metal and host libm.
            for shift in [0, 8, 16, 24] {
                let gc = ((got[gi as usize] >> shift) & 0xff) as i32;
                let ec = ((exp >> shift) & 0xff) as i32;
                assert!((gc - ec).abs() <= 1, "ray_cast px={px} py={py} ch={shift}: got={gc} exp={ec}");
            }
        }
    }

    // 7. f16_ops (portable f32 fallback in Naga MSL: y = x * 1.5 + 0.5)
    {
        let input: Vec<f32> = (0..64).map(|i| i as f32 * 0.25).collect();
        let expected: Vec<f32> = input.iter().map(|&x| x * 1.5 + 0.5).collect();
        let nbytes = (input.len() * 4) as u64;
        let inp = sess.create_buffer(buf_desc("f16_in", nbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
        let out = sess.create_buffer(buf_desc("f16_out", nbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
        sess.write_buffer(inp, 0, &f32_bytes(&input)).unwrap();
        let pipe = sess.compile_pipeline("f16_ops", [64, 1, 1], read_msl(&fx, "f16_ops").as_bytes()).unwrap();
        let sub = sess.dispatch(QueueId(0), pipe, DispatchMode::Direct([1, 1, 1]), &[ro_bind(inp, nbytes, 0), rw_bind(out, nbytes, 1)], &[], true, false).unwrap();
        let t = sess.begin_async_readback(sub, out, ByteSpan::whole(nbytes)).unwrap();
        let got = bytes_f32(&sess.wait_readback(t).unwrap());
        assert_eq!(got, expected);
    }

    // 8. matrix_unit_matmul (8x8 portable tiled fallback emitted by Slime)
    {
        let a: Vec<f32> = (0..64).map(|i| (i % 7) as f32 * 0.5 - 1.0).collect();
        let b: Vec<f32> = (0..64).map(|i| ((i * 3) % 5) as f32 * 0.25).collect();
        let c: Vec<f32> = (0..64).map(|i| i as f32 * 0.1).collect();
        let mut expected = c.clone();
        for r in 0..8 {
            for col in 0..8 {
                let mut acc = c[r * 8 + col];
                for kk in 0..8 {
                    acc += a[r * 8 + kk] * b[kk * 8 + col];
                }
                expected[r * 8 + col] = acc;
            }
        }
        let nbytes = 256u64;
        let ba = sess.create_buffer(buf_desc("mm_a", nbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
        let bb = sess.create_buffer(buf_desc("mm_b", nbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
        let bc = sess.create_buffer(buf_desc("mm_c", nbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
        let bd = sess.create_buffer(buf_desc("mm_d", nbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
        sess.write_buffer(ba, 0, &f32_bytes(&a)).unwrap();
        sess.write_buffer(bb, 0, &f32_bytes(&b)).unwrap();
        sess.write_buffer(bc, 0, &f32_bytes(&c)).unwrap();
        let pipe = sess.compile_pipeline("matrix_unit_matmul", [1, 1, 1], read_msl(&fx, "matrix_unit_matmul").as_bytes()).unwrap();
        let sub = sess.dispatch(QueueId(0), pipe, DispatchMode::Direct([1, 1, 1]), &[ro_bind(ba, nbytes, 0), ro_bind(bb, nbytes, 1), ro_bind(bc, nbytes, 2), rw_bind(bd, nbytes, 3)], &[], true, false).unwrap();
        let t = sess.begin_async_readback(sub, bd, ByteSpan::whole(nbytes)).unwrap();
        let got = bytes_f32(&sess.wait_readback(t).unwrap());
        for (i, (&g, &e)) in got.iter().zip(&expected).enumerate() {
            assert!((g - e).abs() < 1e-4, "matmul[{i}]: got={g} exp={e}");
        }
    }

    // 9. Hardware GPU timestamps were actually populated.
    assert!(sess.timings().iter().any(|t| t.gpu_ns.unwrap_or(0) > 0), "expected >0ns Metal GPU timestamp");
}

#[test]
fn g06_metal_fast_scan_and_radix_sort_exact() {
    let (rt, fx) = ensure_runtime_and_fixtures();
    let mut sess = open_session(&rt);

    // 1. 3-pass subgroup prefix sum on 16,384 elements (16 workgroups of 1024).
    let n = 16_384u32;
    let num_wgs = n / 1024;
    let input: Vec<u32> = (0..n).map(|i| (i % 13) + 1).collect();
    let expected: Vec<u32> = input.iter().scan(0u32, |a, &x| { *a = a.wrapping_add(x); Some(*a) }).collect();
    let nbytes = u64::from(n) * 4;
    let bbytes = u64::from(num_wgs.max(4)) * 4;
    let inp = sess.create_buffer(buf_desc("fs_in", nbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
    let out = sess.create_buffer(buf_desc("fs_out", nbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
    let bs = sess.create_buffer(buf_desc("fs_bs", bbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
    let bs_scan = sess.create_buffer(buf_desc("fs_bs2", bbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
    let bs_dummy = sess.create_buffer(buf_desc("fs_d", 16, BufferUsage::STORAGE)).unwrap();
    let cfg_n = sess.create_buffer(buf_desc("fs_cfgn", 16, BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE))).unwrap();
    let cfg_b = sess.create_buffer(buf_desc("fs_cfgb", 16, BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE))).unwrap();
    sess.write_buffer(inp, 0, &u32_bytes(&input)).unwrap();
    sess.write_buffer(cfg_n, 0, &u32_bytes(&[n, 0, 0, 0])).unwrap();
    sess.write_buffer(cfg_b, 0, &u32_bytes(&[num_wgs, 0, 0, 0])).unwrap();

    let scan_p = sess.compile_pipeline("scan_local", [256, 1, 1], read_msl(&fx, "scan_local").as_bytes()).unwrap();
    let add_p = sess.compile_pipeline("add_block_sums", [256, 1, 1], read_msl(&fx, "add_block_sums").as_bytes()).unwrap();
    let s1 = sess.dispatch(QueueId(0), scan_p, DispatchMode::Direct([num_wgs, 1, 1]), &[ro_bind(inp, nbytes, 0), rw_bind(out, nbytes, 1), rw_bind(bs, bbytes, 2), ro_bind(cfg_n, 16, 3)], &[], true, false).unwrap();
    let s2 = sess.dispatch(QueueId(0), scan_p, DispatchMode::Direct([1, 1, 1]), &[ro_bind(bs, bbytes, 0), rw_bind(bs_scan, bbytes, 1), rw_bind(bs_dummy, 16, 2), ro_bind(cfg_b, 16, 3)], &[s1.fence], true, false).unwrap();
    let s3 = sess.dispatch(QueueId(0), add_p, DispatchMode::Direct([num_wgs, 1, 1]), &[rw_bind(out, nbytes, 0), ro_bind(bs_scan, bbytes, 1), ro_bind(cfg_n, 16, 2)], &[s2.fence], true, false).unwrap();
    let t = sess.begin_async_readback(s3, out, ByteSpan::whole(nbytes)).unwrap();
    let got = bytes_u32(&sess.wait_readback(t).unwrap());
    assert_eq!(got, expected, "fast subgroup scan mismatch on {n} elements");

    // 2. Full 8-pass 4-bit radix sort on 12,345 elements (non-multiple of 4096 tail test!).
    let rn = 12_345u32;
    let rwgs = rn.div_ceil(4096);
    let rinput: Vec<u32> = (0..rn).map(|i| i.wrapping_mul(2_654_435_761) ^ (i.wrapping_mul(40_503))).collect();
    let mut rexpected = rinput.clone();
    rexpected.sort_unstable();
    let rbytes = u64::from(rn) * 4;
    let hlen = 16 * rwgs;
    let hbytes = u64::from(hlen) * 4;
    let ping = sess.create_buffer(buf_desc("rx_a", rbytes, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE).union(BufferUsage::MAP_READ))).unwrap();
    let pong = sess.create_buffer(buf_desc("rx_b", rbytes, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
    let hist = sess.create_buffer(buf_desc("rx_h", hbytes, BufferUsage::STORAGE)).unwrap();
    let hscan = sess.create_buffer(buf_desc("rx_hs", hbytes, BufferUsage::STORAGE)).unwrap();
    let hbs = sess.create_buffer(buf_desc("rx_hbs", 64, BufferUsage::STORAGE)).unwrap();
    let rcfg = sess.create_buffer(buf_desc("rx_cfg", 16, BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE))).unwrap();
    let hcfg = sess.create_buffer(buf_desc("rx_hcfg", 16, BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE))).unwrap();
    sess.write_buffer(ping, 0, &u32_bytes(&rinput)).unwrap();
    sess.write_buffer(hcfg, 0, &u32_bytes(&[hlen, 0, 0, 0])).unwrap();

    let hist_p = sess.compile_pipeline("radix_hist", [256, 1, 1], read_msl(&fx, "radix_hist").as_bytes()).unwrap();
    let scat_p = sess.compile_pipeline("radix_scatter", [256, 1, 1], read_msl(&fx, "radix_scatter").as_bytes()).unwrap();

    let (mut src, mut dst) = (ping, pong);
    let mut last = None;
    for pass in 0..8u32 {
        sess.write_buffer(rcfg, 0, &u32_bytes(&[rn, pass * 4, rwgs, 0])).unwrap();
        let sh = sess.dispatch(QueueId(0), hist_p, DispatchMode::Direct([rwgs, 1, 1]), &[ro_bind(src, rbytes, 0), rw_bind(hist, hbytes, 1), ro_bind(rcfg, 16, 2)], &[], false, false).unwrap();
        // hlen = 16 * 4 = 64 <= 1024, so a single scan_local workgroup scans all bins.
        let ss = sess.dispatch(QueueId(0), scan_p, DispatchMode::Direct([hlen.div_ceil(1024), 1, 1]), &[ro_bind(hist, hbytes, 0), rw_bind(hscan, hbytes, 1), rw_bind(hbs, 64, 2), ro_bind(hcfg, 16, 3)], &[sh.fence], false, false).unwrap();
        let sc = sess.dispatch(QueueId(0), scat_p, DispatchMode::Direct([rwgs, 1, 1]), &[ro_bind(src, rbytes, 0), ro_bind(hist, hbytes, 1), ro_bind(hscan, hbytes, 2), rw_bind(dst, rbytes, 3), ro_bind(rcfg, 16, 4)], &[ss.fence], false, false).unwrap();
        last = Some(sc);
        std::mem::swap(&mut src, &mut dst);
    }
    let t = sess.begin_async_readback(last.unwrap(), src, ByteSpan::whole(rbytes)).unwrap();
    let got_sorted = bytes_u32(&sess.wait_readback(t).unwrap());
    assert_eq!(got_sorted, rexpected, "radix sort mismatch on {rn} elements");
}

#[test]
fn g06_metal_indirect_multiqueue_async_texture_and_render_quad() {
    let (rt, fx) = ensure_runtime_and_fixtures();
    let mut sess = open_session(&rt);

    // 1. Multi-queue indirect dispatch: Q0 writes indirect args, Q1 waits via MTLEvent and dispatches indirectly.
    let args_buf = sess.create_buffer(buf_desc("ind_args", 16, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
    let cfg_buf = sess.create_buffer(buf_desc("ind_cfg", 16, BufferUsage::UNIFORM.union(BufferUsage::HOST_WRITE))).unwrap();
    let out_buf = sess.create_buffer(buf_desc("ind_out", 256 * 4, BufferUsage::STORAGE.union(BufferUsage::MAP_READ))).unwrap();
    let inp_buf = sess.create_buffer(buf_desc("ind_in", 256 * 4, BufferUsage::STORAGE.union(BufferUsage::HOST_WRITE))).unwrap();
    let input: Vec<u32> = (1..=256).collect();
    sess.write_buffer(cfg_buf, 0, &u32_bytes(&[4, 0, 0, 0])).unwrap(); // 4 groups * 64 threads = 256
    sess.write_buffer(inp_buf, 0, &u32_bytes(&input)).unwrap();

    let writer_p = sess.compile_pipeline("indirect_args_writer", [1, 1, 1], read_msl(&fx, "indirect_args_writer").as_bytes()).unwrap();
    let ps_p = sess.compile_pipeline("prefix_sum_portable", [64, 1, 1], read_msl(&fx, "prefix_sum_portable").as_bytes()).unwrap();
    let s_write = sess.dispatch(QueueId(0), writer_p, DispatchMode::Direct([1, 1, 1]), &[rw_bind(args_buf, 16, 0), ro_bind(cfg_buf, 16, 1)], &[], true, true).unwrap();
    let s_ind = sess.dispatch(QueueId(1), ps_p, DispatchMode::Indirect { args_buffer: args_buf, offset: 0 }, &[ro_bind(inp_buf, 1024, 0), rw_bind(out_buf, 1024, 1)], &[s_write.fence], true, true).unwrap();
    let ticket = sess.begin_async_readback(s_ind, out_buf, ByteSpan::whole(1024)).unwrap();
    let mut got_async = None;
    for _ in 0..10_000 {
        match sess.poll_readback(ticket).unwrap() {
            AsyncPollStatus::Pending => std::thread::yield_now(),
            AsyncPollStatus::Ready(bytes) => {
                got_async = Some(bytes_u32(&bytes));
                break;
            }
        }
    }
    let got = got_async.unwrap_or_else(|| bytes_u32(&sess.wait_readback(ticket).unwrap()));
    // First 64 elements equal inclusive scan of 1..=64 (since prefix_sum_portable scans per 64-lane group).
    let group0_exp: Vec<u32> = (1..=64u32).scan(0, |a, x| { *a += x; Some(*a) }).collect();
    let group3_exp: Vec<u32> = (193..=256u32).scan(0, |a, x| { *a += x; Some(*a) }).collect();
    assert_eq!(&got[0..64], &group0_exp[..]);
    assert_eq!(&got[192..256], &group3_exp[..]);

    // 2. Writable storage texture (8x8 r32uint) + offscreen RENDER_QUAD on raw NativeGpuDriver.
    let mut drv = NativeGpuDriver::spawn(&rt).unwrap();
    drv.create_storage_texture(1, 8, 8, "r32uint").unwrap();
    drv.compile_pipeline(1, "storage_tex_fill", [8, 8, 1], read_msl(&fx, "storage_tex_fill").as_bytes()).unwrap();
    drv.submit_dispatch_with_textures(QueueId(0), 1, DispatchMode::Direct([1, 1, 1]), &[], &[1], &[], false).unwrap();
    let texels = bytes_u32(&drv.read_storage_texture(1).unwrap());
    for y in 0..8u32 {
        for x in 0..8u32 {
            assert_eq!(texels[(y * 8 + x) as usize], y * 100 + x);
        }
    }
    let px = drv.render_quad(16, 16, "quad_vs", "quad_fs", &read_msl(&fx, "graphics_quad")).unwrap();
    assert_eq!(px.len(), 16 * 16 * 4);
    for chunk in px.chunks_exact(4) {
        assert!((i32::from(chunk[0]) - 64).abs() <= 1, "R={}", chunk[0]);
        assert!((i32::from(chunk[1]) - 191).abs() <= 1, "G={}", chunk[1]);
        assert_eq!(chunk[2], 255);
        assert_eq!(chunk[3], 255);
    }

    // 3. Real Apple Metal 4 native simdgroup_float8x8 matrix-unit hardware execution.
    let matrix_msl = r#"
#include <metal_stdlib>
#include <simd/simd.h>
using namespace metal;
kernel void simd_matmul_8x8(
    device const float* A [[buffer(0)]],
    device const float* B [[buffer(1)]],
    device const float* C [[buffer(2)]],
    device float* D [[buffer(3)]],
    uint tiisg [[thread_index_in_simdgroup]]
) {
    (void)tiisg;
    simdgroup_float8x8 ma, mb, mc;
    simdgroup_load(ma, A, 8);
    simdgroup_load(mb, B, 8);
    simdgroup_load(mc, C, 8);
    simdgroup_multiply_accumulate(mc, ma, mb, mc);
    simdgroup_store(mc, D, 8);
}
"#;
    let a: Vec<f32> = (0..64).map(|i| (i % 5) as f32).collect();
    let b: Vec<f32> = (0..64).map(|i| (i % 3) as f32).collect();
    let c: Vec<f32> = (0..64).map(|i| i as f32 * 0.5).collect();
    let mut exp = c.clone();
    for r in 0..8 {
        for col in 0..8 {
            for k in 0..8 {
                exp[r * 8 + col] += a[r * 8 + k] * b[k * 8 + col];
            }
        }
    }
    drv.alloc_buffer(10, &buf_desc("mA", 256, BufferUsage::STORAGE)).unwrap();
    drv.alloc_buffer(11, &buf_desc("mB", 256, BufferUsage::STORAGE)).unwrap();
    drv.alloc_buffer(12, &buf_desc("mC", 256, BufferUsage::STORAGE)).unwrap();
    drv.alloc_buffer(13, &buf_desc("mD", 256, BufferUsage::STORAGE)).unwrap();
    drv.write_buffer(10, 0, &f32_bytes(&a)).unwrap();
    drv.write_buffer(11, 0, &f32_bytes(&b)).unwrap();
    drv.write_buffer(12, 0, &f32_bytes(&c)).unwrap();
    drv.compile_pipeline(2, "simd_matmul_8x8", [32, 1, 1], matrix_msl.as_bytes()).unwrap();
    drv.submit_dispatch(QueueId(0), 2, DispatchMode::Direct([1, 1, 1]), &[(10, 0), (11, 0), (12, 0), (13, 0)], &[], true, false).unwrap();
    let got = bytes_f32(&drv.read_buffer(13, 0, 256).unwrap());
    for (i, (&g, &e)) in got.iter().zip(&exp).enumerate() {
        assert!((g - e).abs() < 1e-3, "simdgroup matmul[{i}]: got={g} exp={e}");
    }
}

#[test]
fn g06_metal_faults_device_loss_recovery_oom_and_invalid_shader() {
    let (rt, fx) = ensure_runtime_and_fixtures();

    // 1. Invalid shader rejected explicitly with E_GPU_SHADER_INVALID (zero CPU fallback).
    let mut sess = open_session(&rt);
    let err = sess.compile_pipeline("broken", [1, 1, 1], b"this is not valid MSL {{{{").unwrap_err();
    assert_eq!(err.kind, GpuErrorKind::ShaderInvalid);

    // 2. Session-level and driver-level queue fault propagation.
    let pipe = sess.compile_pipeline("prefix_sum_portable", [64, 1, 1], read_msl(&fx, "prefix_sum_portable").as_bytes()).unwrap();
    let b = sess.create_buffer(buf_desc("qf_b", 256, BufferUsage::STORAGE)).unwrap();
    let o = sess.create_buffer(buf_desc("qf_o", 256, BufferUsage::STORAGE)).unwrap();
    sess.inject_queue_fault("synthetic Metal queue timeout");
    let qerr = sess.dispatch(QueueId(0), pipe, DispatchMode::Direct([1, 1, 1]), &[ro_bind(b, 256, 0), rw_bind(o, 256, 1)], &[], false, false).unwrap_err();
    assert_eq!(qerr.kind, GpuErrorKind::QueueFault);

    // 3. OOM refusal when exceeding max_buffer_bytes / session budget.
    let oom = sess.create_buffer(buf_desc("huge", 1024 * 1024 * 1024, BufferUsage::STORAGE)).unwrap_err();
    assert_eq!(oom.kind, GpuErrorKind::OutOfMemory);

    // 4. Native device_lost -> explicit E_GPU_DEVICE_LOST -> RECOVER bumps epoch and restores dispatch.
    let mut drv = NativeGpuDriver::spawn(&rt).unwrap();
    drv.inject_fault("queue_fault").unwrap();
    drv.compile_pipeline(1, "prefix_sum_portable", [64, 1, 1], read_msl(&fx, "prefix_sum_portable").as_bytes()).unwrap();
    drv.alloc_buffer(1, &buf_desc("d1", 256, BufferUsage::STORAGE)).unwrap();
    drv.alloc_buffer(2, &buf_desc("d2", 256, BufferUsage::STORAGE)).unwrap();
    let derr = drv.submit_dispatch(QueueId(0), 1, DispatchMode::Direct([1, 1, 1]), &[(1, 0), (2, 0)], &[], false, false).unwrap_err();
    assert_eq!(derr.kind, GpuErrorKind::QueueFault);

    drv.inject_fault("device_lost").unwrap();
    let lerr = drv.alloc_buffer(3, &buf_desc("lost", 64, BufferUsage::STORAGE)).unwrap_err();
    assert_eq!(lerr.kind, GpuErrorKind::DeviceLost);
    drv.recover_device().unwrap();
    drv.alloc_buffer(3, &buf_desc("after_recover", 64, BufferUsage::STORAGE)).unwrap();

    // 5. Session recovery bumps epoch and invalidates pre-recovery handles.
    let e0 = sess.epoch();
    sess.mark_device_lost("simulated GPU hang");
    let rec = sess.recover_device().unwrap();
    assert!(sess.epoch().0 > e0.0);
    assert!(rec.new_epoch.0 > e0.0);
    let stale = sess.write_buffer(b, 0, &[1, 2, 3, 4]).unwrap_err();
    assert_eq!(stale.kind, GpuErrorKind::DeviceLost);
}

#[test]
fn g06_metal_binding_limit_error_and_rapid_sync_recover() {
    let (rt, fx) = ensure_runtime_and_fixtures();
    let mut drv = NativeGpuDriver::spawn(&rt).unwrap();
    drv.compile_pipeline(
        1,
        "prefix_sum_portable",
        [64, 1, 1],
        read_msl(&fx, "prefix_sum_portable").as_bytes(),
    )
    .unwrap();
    drv.alloc_buffer(1, &buf_desc("b1", 256, BufferUsage::STORAGE))
        .unwrap();
    drv.alloc_buffer(2, &buf_desc("b2", 256, BufferUsage::STORAGE))
        .unwrap();
    // 31 bindings must fail explicitly with E_GPU_UNSUPPORTED (never silently truncate to 30).
    let too_many: Vec<(u32, u64)> = (0..31).map(|_| (1u32, 0u64)).collect();
    let err = drv
        .submit_dispatch(
            QueueId(0),
            1,
            DispatchMode::Direct([1, 1, 1]),
            &too_many,
            &[],
            false,
            false,
        )
        .unwrap_err();
    assert_eq!(err.kind, GpuErrorKind::Unsupported);

    // Rapid sync dispatch + RECOVER loop verifies no completion-handler slot-reuse race.
    for _ in 0..25 {
        drv.compile_pipeline(
            1,
            "prefix_sum_portable",
            [64, 1, 1],
            read_msl(&fx, "prefix_sum_portable").as_bytes(),
        )
        .unwrap();
        drv.alloc_buffer(1, &buf_desc("b1", 256, BufferUsage::STORAGE))
            .unwrap();
        drv.alloc_buffer(2, &buf_desc("b2", 256, BufferUsage::STORAGE))
            .unwrap();
        let _ = drv
            .submit_dispatch(
                QueueId(0),
                1,
                DispatchMode::Direct([1, 1, 1]),
                &[(1, 0), (2, 0)],
                &[],
                true,
                false,
            )
            .unwrap();
        drv.recover_device().unwrap();
    }
}
