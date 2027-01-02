//! Independent adversarial review suite for G08 in-process zero-RPC GPU runtime.
//! Designed from the non-test implementation diff (`runtime/slime-rt-gpu/` and
//! `crates/slime-gpu/inproc/src/lib.rs`) prior to reading author tests or evidence.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use slime_gpu::{
    AsyncPollStatus, BufferDesc, BufferUsage, DeviceBufferHandle, DispatchMode, GpuBackendDriver,
    GpuErrorKind, MemoryKind, NativeGpuDriver, QueueId, TransferKind,
};
use slime_gpu_inproc::InprocGpuDriver;

const MSL_MIX: &str = r#"
#include <metal_stdlib>
using namespace metal;
kernel void mix_buf(
    device const uint *a [[buffer(0)]],
    device const uint *b [[buffer(1)]],
    device uint *out [[buffer(2)]],
    uint i [[thread_position_in_grid]]) {
    uint x = a[i] ^ (b[i] * 2654435761u);
    out[i] = (x << 7) | (x >> 25);
}
"#;

const MSL_HEAVY: &str = r#"
#include <metal_stdlib>
using namespace metal;
kernel void heavy_spin(
    device uint *buf [[buffer(0)]],
    uint i [[thread_position_in_grid]]) {
    uint x = buf[i] + i + 1u;
    for (uint k = 0; k < 20000u; ++k) {
        x = x * 1664525u + 1013904223u;
    }
    buf[i] = x;
}
"#;

fn rt_out_dir() -> PathBuf {
    static RT_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    RT_DIR
        .get_or_init(|| {
            if let Ok(p) = std::env::var("SLIME_GPU_RT_DIR") {
                let d = PathBuf::from(p);
                if d.join("libslime_gpu_metal.dylib").exists()
                    && d.join("slime_gpu_metal").exists()
                    && d.join("libslime_gpu_d3d12.dylib").exists()
                {
                    return d;
                }
            }
            let base = std::env::temp_dir().join(format!("slime_g08_rev_rt_{}", std::process::id()));
            let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../../runtime/slime-rt-gpu/build.sh");
            let status = Command::new("bash")
                .arg(&script)
                .arg(&base)
                .status()
                .expect("run runtime/slime-rt-gpu/build.sh");
            assert!(status.success(), "runtime build.sh failed");
            base
        })
        .clone()
}

fn buf_desc(bytes: u64) -> BufferDesc {
    BufferDesc {
        label: "rev".into(),
        byte_size: bytes,
        usage: BufferUsage::STORAGE.union(BufferUsage::COPY_SRC).union(BufferUsage::COPY_DST),
        memory: MemoryKind::DeviceLocal,
    }
}

#[test]
fn open_invalid_and_missing_symbols_fail_closed() {
    let out = rt_out_dir();
    let missing = out.join("does_not_exist_gpu_rt.dylib");
    assert_eq!(InprocGpuDriver::open(&missing).err().map(|e| e.kind), Some(GpuErrorKind::Unsupported));
    assert_eq!(InprocGpuDriver::open(&out).err().map(|e| e.kind), Some(GpuErrorKind::Unsupported));
    assert_eq!(
        InprocGpuDriver::open(std::path::Path::new("/tmp/bad\0path.dylib")).err().map(|e| e.kind),
        Some(GpuErrorKind::Unsupported)
    );
    // D3D12 stub on macOS fails closed.
    let d3d = out.join("libslime_gpu_d3d12.dylib");
    assert_eq!(InprocGpuDriver::open(&d3d).err().map(|e| e.kind), Some(GpuErrorKind::Unsupported));

    // Compile a valid dylib missing slime_gpu_inproc_* symbols; confirm dlclose + SlotGuard release.
    let tmp = std::env::temp_dir().join(format!("slime_g08_nosym_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let src = tmp.join("empty.c");
    let dylib = tmp.join("libempty.dylib");
    std::fs::write(&src, "int slime_dummy_sym(void) { return 42; }\n").expect("write dummy c");
    let st = Command::new("cc")
        .args(["-dynamiclib", "-fPIC"])
        .arg(&src)
        .arg("-o")
        .arg(&dylib)
        .status()
        .expect("compile dummy dylib");
    assert!(st.success());
    let Err(err) = InprocGpuDriver::open(&dylib) else {
        panic!("missing symbols must fail");
    };
    assert_eq!(err.kind, GpuErrorKind::Unsupported);
    let _ = std::fs::remove_dir_all(&tmp);

    // Must still be able to open the real Metal runtime right afterwards (no SlotGuard leak).
    let drv = InprocGpuDriver::open(&out.join("libslime_gpu_metal.dylib")).expect("open metal");
    assert!(drv.is_inproc());
}

#[cfg(target_os = "macos")]
#[test]
fn inproc_busy_serializes_concurrent_threads() {
    let lib = rt_out_dir().join("libslime_gpu_metal.dylib");
    let t1_entered = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let t1_enter_sig = Arc::clone(&t1_entered);
    let t1_released = Arc::new(AtomicBool::new(false));
    let t1_flag = Arc::clone(&t1_released);
    let lib1 = lib.clone();
    let lib2 = lib.clone();

    let h1 = thread::spawn(move || {
        let mut drv = InprocGpuDriver::open(&lib1).expect("t1 open");
        {
            let mut started = t1_enter_sig.0.lock().unwrap_or_else(|e| e.into_inner());
            *started = true;
            t1_enter_sig.1.notify_one();
        }
        drv.alloc_buffer(1, &buf_desc(16)).expect("t1 alloc");
        drv.write_buffer(1, 0, &0x1122_3344u32.to_le_bytes()).expect("t1 write");
        thread::sleep(Duration::from_millis(180));
        let got = drv.read_buffer(1, 0, 4).expect("t1 read");
        assert_eq!(got, 0x1122_3344u32.to_le_bytes());
        t1_flag.store(true, Ordering::SeqCst);
        drop(drv);
        Instant::now()
    });

    {
        let mut started = t1_entered.0.lock().unwrap_or_else(|e| e.into_inner());
        while !*started {
            started = t1_entered.1.wait(started).unwrap_or_else(|e| e.into_inner());
        }
    }
    let h2 = thread::spawn(move || {
        let mut drv = InprocGpuDriver::open(&lib2).expect("t2 open");
        assert!(
            t1_released.load(Ordering::SeqCst),
            "second thread entered active Metal runtime before first dropped"
        );
        drv.alloc_buffer(1, &buf_desc(16)).expect("t2 alloc");
        drv.write_buffer(1, 0, &0xAABB_CCDDu32.to_le_bytes()).expect("t2 write");
        let got = drv.read_buffer(1, 0, 4).expect("t2 read");
        assert_eq!(got, 0xAABB_CCDDu32.to_le_bytes());
    });

    let _ = h1.join().expect("t1 join");
    h2.join().expect("t2 join");
}

#[cfg(target_os = "macos")]
#[test]
fn stale_double_free_invalid_shader_limits_and_recovery() {
    let lib = rt_out_dir().join("libslime_gpu_metal.dylib");
    let mut drv = InprocGpuDriver::open(&lib).expect("open metal");

    // Stale handles before any alloc.
    assert_eq!(drv.release_buffer(77).err().map(|e| e.kind), Some(GpuErrorKind::StaleHandle));
    assert_eq!(drv.read_buffer(77, 0, 4).err().map(|e| e.kind), Some(GpuErrorKind::StaleHandle));
    assert_eq!(drv.write_buffer(77, 0, &[1, 2, 3, 4]).err().map(|e| e.kind), Some(GpuErrorKind::StaleHandle));
    assert!(matches!(drv.poll_fence(999_999), Err(e) if e.kind == GpuErrorKind::StaleHandle));
    assert!(matches!(drv.wait_fence(999_999), Err(e) if e.kind == GpuErrorKind::StaleHandle));

    // Double-free check + zero-byte buffer clamping.
    drv.alloc_buffer(1, &buf_desc(0)).expect("alloc zero");
    drv.write_buffer(1, 0, &[]).expect("write empty");
    assert_eq!(drv.read_buffer(1, 0, 0).expect("read empty"), Vec::<u8>::new());
    assert!(drv.write_buffer(1, 4, &[1]).is_err());
    assert!(drv.write_buffer(1, u64::MAX, &[1]).is_err());
    assert!(drv.read_buffer(1, 4, 1).is_err());
    assert!(drv.read_buffer(1, u64::MAX, 0).is_err());
    drv.release_buffer(1).expect("first free");
    assert_eq!(drv.release_buffer(1).err().map(|e| e.kind), Some(GpuErrorKind::StaleHandle));

    // Invalid shaders must fail closed without poisoning subsequent valid compiles.
    assert_eq!(
        drv.compile_pipeline(10, "mix_buf", [1, 1, 1], b"kernel void broken((({").err().map(|e| e.kind),
        Some(GpuErrorKind::ShaderInvalid)
    );
    assert_eq!(
        drv.compile_pipeline(10, "no_such_entry", [1, 1, 1], MSL_MIX.as_bytes()).err().map(|e| e.kind),
        Some(GpuErrorKind::ShaderInvalid)
    );
    assert_eq!(
        drv.compile_pipeline(10, "mix_buf", [1, 1, 1], b"").err().map(|e| e.kind),
        Some(GpuErrorKind::ShaderInvalid)
    );
    assert_eq!(
        drv.compile_pipeline(10, "bad\0entry", [1, 1, 1], MSL_MIX.as_bytes()).err().map(|e| e.kind),
        Some(GpuErrorKind::ShaderInvalid)
    );
    assert_eq!(
        drv.compile_pipeline(10, "mix_buf", [1, 1, 1], &[0xff, 0xfe, 0xfd]).err().map(|e| e.kind),
        Some(GpuErrorKind::ShaderInvalid)
    );

    drv.compile_pipeline(1, "mix_buf", [4, 1, 1], MSL_MIX.as_bytes()).expect("valid compile after errors");
    drv.alloc_buffer(2, &buf_desc(16)).expect("alloc 2");
    drv.alloc_buffer(3, &buf_desc(16)).expect("alloc 3");
    drv.alloc_buffer(4, &buf_desc(16)).expect("alloc 4");

    // >30 bindings, >32 textures, >64 waits, invalid queue, indirect overflow, overlapping copy.
    let too_many_bufs: Vec<(u32, u64)> = (0..31).map(|_| (2, 0)).collect();
    assert_eq!(
        drv.submit_dispatch(QueueId(0), 1, DispatchMode::Direct([1, 1, 1]), &too_many_bufs, &[], false, false)
            .err()
            .map(|e| e.kind),
        Some(GpuErrorKind::Unsupported)
    );
    let too_many_texs: Vec<u32> = (0..33).collect();
    assert_eq!(
        drv.submit_dispatch_with_textures(QueueId(0), 1, DispatchMode::Direct([1, 1, 1]), &[(2, 0)], &too_many_texs, &[], false)
            .err()
            .map(|e| e.kind),
        Some(GpuErrorKind::Unsupported)
    );
    let too_many_waits: Vec<u64> = (1..=65).collect();
    assert_eq!(
        drv.submit_dispatch(QueueId(0), 1, DispatchMode::Direct([1, 1, 1]), &[(2, 0), (3, 0), (4, 0)], &too_many_waits, false, false)
            .err()
            .map(|e| e.kind),
        Some(GpuErrorKind::Unsupported)
    );
    assert_eq!(
        drv.submit_dispatch(QueueId(4), 1, DispatchMode::Direct([1, 1, 1]), &[(2, 0), (3, 0), (4, 0)], &[], false, false)
            .err()
            .map(|e| e.kind),
        Some(GpuErrorKind::Unsupported)
    );
    assert_eq!(
        drv.submit_dispatch(
            QueueId(0),
            1,
            DispatchMode::Indirect { args_buffer: DeviceBufferHandle { id: 2, generation: 1, epoch: slime_gpu::DeviceEpoch(1) }, offset: u64::MAX },
            &[(2, 0), (3, 0), (4, 0)],
            &[],
            false,
            false,
        )
        .err()
        .map(|e| e.kind),
        Some(GpuErrorKind::Validation)
    );
    assert!(drv
        .submit_dispatch(
            QueueId(0),
            1,
            DispatchMode::Indirect { args_buffer: DeviceBufferHandle { id: 2, generation: 1, epoch: slime_gpu::DeviceEpoch(1) }, offset: 8 },
            &[(2, 0), (3, 0), (4, 0)],
            &[],
            false,
            false,
        )
        .is_err());
    assert_eq!(
        drv.submit_copy(QueueId(0), TransferKind::DeviceCopy, 2, 0, 2, 4, 8, &[], false, false)
            .err()
            .map(|e| e.kind),
        Some(GpuErrorKind::Validation)
    );
    assert_eq!(drv.set_math_mode("bogus").err().map(|e| e.kind), Some(GpuErrorKind::Unsupported));

    // Fault injection + recovery invalidates prior handles.
    drv.inject_fault("queue_fault").expect("inject queue fault");
    assert_eq!(
        drv.submit_dispatch(QueueId(0), 1, DispatchMode::Direct([1, 1, 1]), &[(2, 0), (3, 0), (4, 0)], &[], false, false)
            .err()
            .map(|e| e.kind),
        Some(GpuErrorKind::QueueFault)
    );
    drv.inject_fault("device_lost").expect("inject lost");
    assert_eq!(drv.alloc_buffer(9, &buf_desc(16)).err().map(|e| e.kind), Some(GpuErrorKind::DeviceLost));
    assert_eq!(drv.read_buffer(2, 0, 4).err().map(|e| e.kind), Some(GpuErrorKind::DeviceLost));
    drv.recover_device().expect("recover");
    assert_eq!(drv.read_buffer(2, 0, 4).err().map(|e| e.kind), Some(GpuErrorKind::StaleHandle));
    drv.alloc_buffer(2, &buf_desc(16)).expect("fresh alloc post-recover");
    drv.write_buffer(2, 0, &42u32.to_le_bytes()).expect("write post-recover");
    assert_eq!(drv.read_buffer(2, 0, 4).expect("read post-recover"), 42u32.to_le_bytes());
}

#[cfg(target_os = "macos")]
#[test]
fn read_buffer_huge_len_returns_err_instead_of_aborting() {
    let out = rt_out_dir();
    if std::env::var("G08_READ_OOM_CHILD").as_deref() == Ok("1") {
        let mut drv = InprocGpuDriver::open(&out.join("libslime_gpu_metal.dylib")).expect("open");
        drv.alloc_buffer(1, &buf_desc(16)).expect("alloc");
        let res = drv.read_buffer(1, 0, 1u64 << 50);
        assert!(res.is_err(), "out-of-bounds huge read_buffer must return Err");
        return;
    }

    // Control: NativeGpuDriver handles huge read_buffer cleanly with Err (no abort).
    let mut rpc = NativeGpuDriver::spawn(&out.join("slime_gpu_metal")).expect("spawn rpc");
    rpc.alloc_buffer(1, &buf_desc(16)).expect("rpc alloc");
    let rpc_err = rpc.read_buffer(1, 0, 1u64 << 50).expect_err("rpc must reject huge read");
    assert_eq!(rpc_err.kind, GpuErrorKind::ShaderInvalid);
    drop(rpc);

    let exe = std::env::current_exe().expect("current_exe");
    let child = Command::new(exe)
        .args(["--exact", "read_buffer_huge_len_returns_err_instead_of_aborting", "--nocapture"])
        .env("G08_READ_OOM_CHILD", "1")
        .output()
        .expect("spawn child");
    assert!(
        child.status.success(),
        "InprocGpuDriver::read_buffer(1, 0, 1<<50) aborted process instead of returning Err: status={:?}, stderr={}",
        child.status,
        String::from_utf8_lossy(&child.stderr)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn drop_mid_flight_async_dispatch_and_reopen() {
    let lib = rt_out_dir().join("libslime_gpu_metal.dylib");
    for iter in 0..5u32 {
        let mut drv = InprocGpuDriver::open(&lib).expect("open");
        drv.alloc_buffer(1, &buf_desc(4096)).expect("alloc 1");
        drv.alloc_buffer(2, &buf_desc(4096)).expect("alloc 2");
        drv.compile_pipeline(1, "heavy_spin", [64, 1, 1], MSL_HEAVY.as_bytes()).expect("compile");
        let (f0, ns0) = drv
            .submit_dispatch(QueueId(0), 1, DispatchMode::Direct([16, 1, 1]), &[(1, 0)], &[], false, true)
            .expect("async dispatch 0");
        assert!(ns0.is_none());
        let (_f1, _ns1) = drv
            .submit_copy(QueueId(1), TransferKind::DeviceCopy, 1, 0, 2, 0, 4096, &[f0], false, true)
            .expect("async copy 1");
        drop(drv);

        // Immediately reopen and verify a clean synchronous roundtrip.
        let mut check = InprocGpuDriver::open(&lib).expect("reopen");
        check.alloc_buffer(1, &buf_desc(16)).expect("alloc check");
        let pat = (iter + 100).to_le_bytes();
        check.write_buffer(1, 0, &pat).expect("write check");
        assert_eq!(check.read_buffer(1, 0, 4).expect("read check"), pat);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn bit_exact_parity_vs_stdio_rpc_multibuf_copy_wait_repeat() {
    fn run_workload<D: GpuBackendDriver>(drv: &mut D) -> (String, Vec<u8>, Vec<u8>) {
        let info = drv.device_info();
        let meta = format!(
            "{:?}|{}|{}|{}|{:?}|{}|{}|{}|{:?}",
            info.backend,
            info.device_name,
            info.vendor,
            info.architecture,
            info.device_class,
            info.limits.max_buffer_bytes,
            info.limits.max_queues,
            info.limits.subgroup_size,
            info.features
        );
        let n = 64usize;
        let bytes = (n * 4) as u64;
        for id in 1..=4u32 {
            drv.alloc_buffer(id, &buf_desc(bytes * 2)).expect("alloc");
        }
        let mut a = Vec::with_capacity(n * 4);
        let mut b = Vec::with_capacity(n * 4);
        for i in 0..n as u32 {
            a.extend_from_slice(&(i.wrapping_mul(17).wrapping_add(3)).to_le_bytes());
            b.extend_from_slice(&(i.wrapping_mul(31).wrapping_add(9)).to_le_bytes());
        }
        drv.write_buffer(1, bytes, &a).expect("write a at offset");
        drv.write_buffer(2, bytes, &b).expect("write b at offset");
        drv.compile_pipeline(1, "mix_buf", [32, 1, 1], MSL_MIX.as_bytes()).expect("compile");

        for step in 0..20u32 {
            let async_mode = step % 2 == 1;
            let (fd, _) = drv
                .submit_dispatch(
                    QueueId(0),
                    1,
                    DispatchMode::Direct([2, 1, 1]),
                    &[(1, bytes), (2, bytes), (3, bytes)],
                    &[],
                    false,
                    async_mode,
                )
                .expect("dispatch");
            let (fc, _) = drv
                .submit_copy(
                    QueueId(1),
                    TransferKind::DeviceCopy,
                    3,
                    bytes,
                    4,
                    0,
                    bytes,
                    &[fd],
                    false,
                    true,
                )
                .expect("copy");
            // Zero-length copy must also succeed cleanly.
            let (fz, _) = drv
                .submit_copy(QueueId(1), TransferKind::DeviceCopy, 4, 0, 1, 0, 0, &[fc], false, true)
                .expect("zero copy");
            let mut spins = 0;
            loop {
                match drv.poll_fence(fz).expect("poll") {
                    AsyncPollStatus::Ready(_) => break,
                    AsyncPollStatus::Pending => {
                        spins += 1;
                        assert!(spins < 10_000, "fence did not complete");
                        thread::yield_now();
                    }
                }
            }
            let _ = drv.wait_fence(fc).expect("wait");
            // Feed D back into A for the next iteration.
            let _ = drv
                .submit_copy(QueueId(0), TransferKind::DeviceCopy, 4, 0, 1, bytes, bytes, &[], false, false)
                .expect("feedback copy");
        }
        let c = drv.read_buffer(3, bytes, bytes).expect("read c");
        let d = drv.read_buffer(4, 0, bytes).expect("read d");
        (meta, c, d)
    }

    let out = rt_out_dir();
    let mut rpc = NativeGpuDriver::spawn(&out.join("slime_gpu_metal")).expect("spawn rpc");
    let (m_rpc, c_rpc, d_rpc) = run_workload(&mut rpc);
    drop(rpc);

    let mut ip = InprocGpuDriver::open(&out.join("libslime_gpu_metal.dylib")).expect("open inproc");
    let (m_ip, c_ip, d_ip) = run_workload(&mut ip);
    drop(ip);

    assert_eq!(m_ip, m_rpc, "device_info mismatch");
    assert_eq!(c_ip, c_rpc, "buffer C bytes mismatch vs stdio RPC");
    assert_eq!(d_ip, d_rpc, "buffer D bytes mismatch vs stdio RPC");
    assert_eq!(c_ip, d_ip, "copy destination D mismatch vs source C");
}

#[test]
fn d3d12_preserves_ieee_strictness() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let d3d = std::fs::read_to_string(root.join("runtime/slime-rt-gpu/slime_gpu_d3d12.c"))
        .expect("read slime_gpu_d3d12.c");
    assert!(
        d3d.contains("D3DCOMPILE_IEEE_STRICTNESS"),
        "regression: D3DCOMPILE_IEEE_STRICTNESS was removed from slime_gpu_d3d12.c D3DCompile call"
    );
}

#[test]
fn vulkan_avoids_unaligned_spirv_cast() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let vk = std::fs::read_to_string(root.join("runtime/slime-rt-gpu/slime_gpu_vulkan.c"))
        .expect("read slime_gpu_vulkan.c");
    assert!(
        !vk.contains("(const uint32_t *)src"),
        "UB: slime_gpu_inproc_compile casts unaligned const uint8_t* src directly to const uint32_t*"
    );
}
