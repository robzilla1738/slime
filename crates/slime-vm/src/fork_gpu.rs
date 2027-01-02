//! Automatic runtime Metal GPU dispatch for pure GPU-eligible `forks(...)` calls.
//!
//! Environment controls:
//! - `SLIME_FORKS_GPU=0`: always run on CPU.
//! - `SLIME_FORKS_GPU=1`: force GPU execution (fail closed if unavailable or on error; no silent fallback).
//! - Unset / `auto`: dispatch on Metal GPU when `SLIME_GPU_METAL` points to a live runtime binary
//!   and `len >= SLIME_FORKS_GPU_MIN` (default `1024`), otherwise run deterministically on CPU.
//! - `SLIME_FORKS_GPU_TRACE=1`: print dispatch trace lines to stderr.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use slime_gpu::{
    BufferDesc, BufferUsage, DispatchMode, GpuBackendDriver, MemoryKind, NativeGpuDriver, QueueId,
};
use slime_mir::{ForkGpuKernel, Module, StructId, Type};

use crate::value::Value;

static DISPATCH_COUNT: AtomicU64 = AtomicU64::new(0);

/// Total number of `forks(...)` calls executed on GPU via this dispatcher in the current process.
pub fn dispatch_count() -> u64 {
    DISPATCH_COUNT.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DispatchModeEnv {
    Off,
    Auto,
    Force,
}

fn mode_from_env() -> DispatchModeEnv {
    match std::env::var("SLIME_FORKS_GPU").ok().as_deref() {
        Some("0") | Some("off") | Some("false") => DispatchModeEnv::Off,
        Some("1") | Some("force") | Some("on") | Some("true") => DispatchModeEnv::Force,
        _ => DispatchModeEnv::Auto,
    }
}

fn min_len_from_env() -> usize {
    std::env::var("SLIME_FORKS_GPU_MIN")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1024)
}

fn trace_enabled() -> bool {
    matches!(std::env::var("SLIME_FORKS_GPU_TRACE").ok().as_deref(), Some("1"))
}

struct CachedMetal {
    path: PathBuf,
    driver: NativeGpuDriver,
    pipelines: HashMap<(String, u64), u32>,
    next_pipe_id: u32,
}

static METAL_CACHE: Mutex<Option<CachedMetal>> = Mutex::new(None);

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3u64);
    }
    h
}

/// Attempt to execute `kernel` for `len` worlds on a live Metal GPU runtime.
/// Returns `Ok(None)` when falling back cleanly to deterministic CPU execution,
/// `Ok(Some(out_bytes))` when GPU execution succeeded, or `Err(msg)` when
/// `SLIME_FORKS_GPU=1` is set and GPU execution fails.
pub fn try_dispatch_fork_gpu(
    kernel: &ForkGpuKernel,
    len: usize,
    world_bytes: &[u8],
    cap_bytes: &[&[u8]],
) -> Result<Option<Vec<u8>>, String> {
    let mode = mode_from_env();
    if mode == DispatchModeEnv::Off || len == 0 {
        return Ok(None);
    }
    if mode == DispatchModeEnv::Auto && len < min_len_from_env() {
        return Ok(None);
    }
    let Some(rt_path) = std::env::var_os("SLIME_GPU_METAL").map(PathBuf::from) else {
        return if mode == DispatchModeEnv::Force {
            Err("SLIME_FORKS_GPU=1 requires SLIME_GPU_METAL to point to slime_gpu_metal".into())
        } else {
            Ok(None)
        };
    };
    if !rt_path.is_file() {
        return if mode == DispatchModeEnv::Force {
            Err(format!("SLIME_GPU_METAL not found: {}", rt_path.display()))
        } else {
            Ok(None)
        };
    }
    if world_bytes.len() != kernel.world_bytes as usize
        || cap_bytes.len() != kernel.capture_bytes.len()
        || cap_bytes
            .iter()
            .zip(&kernel.capture_bytes)
            .any(|(b, &want)| b.len() != want as usize)
    {
        return if mode == DispatchModeEnv::Force {
            Err("fork GPU argument byte size mismatch".into())
        } else {
            Ok(None)
        };
    }
    let Ok(count) = u32::try_from(len) else {
        return if mode == DispatchModeEnv::Force {
            Err("fork GPU dispatch count exceeds u32::MAX".into())
        } else {
            Ok(None)
        };
    };
    let wg = kernel.workgroup_x.max(1);
    let out_len = (len as u64)
        .checked_mul(u64::from(kernel.out_bytes))
        .ok_or_else(|| "fork GPU output byte size overflow".to_string())?;
    let res = run_cached_metal(&rt_path, kernel, count, wg, world_bytes, cap_bytes, out_len);
    match res {
        Ok((bytes, gpu_ns)) => {
            DISPATCH_COUNT.fetch_add(1, Ordering::Relaxed);
            if trace_enabled() {
                eprintln!(
                    "[slime-forks-gpu] backend=metal entry={} count={count} gpu_ns={gpu_ns:?}",
                    kernel.msl_entry
                );
            }
            Ok(Some(bytes))
        }
        Err(msg) if mode == DispatchModeEnv::Force => Err(msg),
        Err(_) => Ok(None),
    }
}

fn run_cached_metal(
    rt_path: &Path,
    kernel: &ForkGpuKernel,
    count: u32,
    wg: u32,
    world_bytes: &[u8],
    cap_bytes: &[&[u8]],
    out_len: u64,
) -> Result<(Vec<u8>, Option<u64>), String> {
    let mut guard = METAL_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let need_spawn = guard.as_ref().is_none_or(|c| c.path != rt_path);
    if need_spawn {
        let mut drv = NativeGpuDriver::spawn(rt_path).map_err(|e| format!("spawn Metal: {e}"))?;
        drv.set_math_mode("safe").map_err(|e| format!("MTLMathModeSafe: {e}"))?;
        *guard = Some(CachedMetal {
            path: rt_path.to_path_buf(),
            driver: drv,
            pipelines: HashMap::new(),
            next_pipe_id: 1,
        });
    }
    let cache = guard.as_mut().expect("cached Metal initialized");
    let key = (kernel.msl_entry.clone(), fnv1a_64(kernel.msl_source.as_bytes()));
    let pid = if let Some(&pid) = cache.pipelines.get(&key) {
        pid
    } else {
        let pid = cache.next_pipe_id;
        cache.next_pipe_id = cache.next_pipe_id.wrapping_add(1).max(1);
        cache
            .driver
            .compile_pipeline(pid, &kernel.msl_entry, [wg, 1, 1], kernel.msl_source.as_bytes())
            .map_err(|e| format!("compile fork MSL `{}`: {e}", kernel.msl_entry))?;
        cache.pipelines.insert(key, pid);
        pid
    };

    let usage = BufferUsage::STORAGE
        .union(BufferUsage::COPY_DST)
        .union(BufferUsage::COPY_SRC);
    let mut alloced = Vec::new();
    let mut bindings = Vec::with_capacity(2 + cap_bytes.len() + 2);
    let mut next_bid = 1u32;

    let run = (|| -> Result<(Vec<u8>, Option<u64>), String> {
        // Input 0: snapshot world replicated `count` times.
        let mut wbuf = Vec::with_capacity(world_bytes.len() * count as usize);
        for _ in 0..count {
            wbuf.extend_from_slice(world_bytes);
        }
        let wb_id = next_bid;
        next_bid += 1;
        cache
            .driver
            .alloc_buffer(
                wb_id,
                &BufferDesc {
                    label: "fork_w".into(),
                    byte_size: wbuf.len() as u64,
                    usage,
                    memory: MemoryKind::DeviceLocal,
                },
            )
            .map_err(|e| format!("alloc world: {e}"))?;
        alloced.push(wb_id);
        cache.driver.write_buffer(wb_id, 0, &wbuf).map_err(|e| format!("write world: {e}"))?;
        bindings.push((wb_id, 0));

        // Input 1: ordinal u64 (LE vec2<u32>).
        let mut obuf = Vec::with_capacity(count as usize * 8);
        for i in 0..count {
            obuf.extend_from_slice(&u64::from(i).to_le_bytes());
        }
        let ob_id = next_bid;
        next_bid += 1;
        cache
            .driver
            .alloc_buffer(
                ob_id,
                &BufferDesc {
                    label: "fork_ord".into(),
                    byte_size: obuf.len() as u64,
                    usage,
                    memory: MemoryKind::DeviceLocal,
                },
            )
            .map_err(|e| format!("alloc ord: {e}"))?;
        alloced.push(ob_id);
        cache.driver.write_buffer(ob_id, 0, &obuf).map_err(|e| format!("write ord: {e}"))?;
        bindings.push((ob_id, 0));

        // Inputs 2..: plain captures replicated `count` times.
        for (idx, cbytes) in cap_bytes.iter().enumerate() {
            let mut cbuf = Vec::with_capacity(cbytes.len() * count as usize);
            for _ in 0..count {
                cbuf.extend_from_slice(cbytes);
            }
            let cb_id = next_bid;
            next_bid += 1;
            cache
                .driver
                .alloc_buffer(
                    cb_id,
                    &BufferDesc {
                        label: format!("fork_cap_{idx}"),
                        byte_size: cbuf.len() as u64,
                        usage,
                        memory: MemoryKind::DeviceLocal,
                    },
                )
                .map_err(|e| format!("alloc cap {idx}: {e}"))?;
            alloced.push(cb_id);
            cache.driver.write_buffer(cb_id, 0, &cbuf).map_err(|e| format!("write cap {idx}: {e}"))?;
            bindings.push((cb_id, 0));
        }

        // Output buffer.
        let out_id = next_bid;
        next_bid += 1;
        cache
            .driver
            .alloc_buffer(
                out_id,
                &BufferDesc {
                    label: "fork_out".into(),
                    byte_size: out_len,
                    usage,
                    memory: MemoryKind::DeviceLocal,
                },
            )
            .map_err(|e| format!("alloc out: {e}"))?;
        alloced.push(out_id);
        bindings.push((out_id, 0));

        // Uniform count buffer (16 B).
        let cnt_id = next_bid;
        cache
            .driver
            .alloc_buffer(
                cnt_id,
                &BufferDesc {
                    label: "fork_cnt".into(),
                    byte_size: 16,
                    usage: BufferUsage::UNIFORM.union(BufferUsage::COPY_DST),
                    memory: MemoryKind::DeviceLocal,
                },
            )
            .map_err(|e| format!("alloc count: {e}"))?;
        alloced.push(cnt_id);
        let mut cnt_bytes = [0u8; 16];
        cnt_bytes[0..4].copy_from_slice(&count.to_le_bytes());
        cache.driver.write_buffer(cnt_id, 0, &cnt_bytes).map_err(|e| format!("write count: {e}"))?;
        bindings.push((cnt_id, 0));

        let (_fence, gpu_ns) = cache
            .driver
            .submit_dispatch(
                QueueId(0),
                pid,
                DispatchMode::Direct([count.div_ceil(wg), 1, 1]),
                &bindings,
                &[],
                true,
                false,
            )
            .map_err(|e| format!("dispatch fork GPU: {e}"))?;
        let out_bytes = cache
            .driver
            .read_buffer(out_id, 0, out_len)
            .map_err(|e| format!("readback fork GPU: {e}"))?;
        if out_bytes.len() as u64 != out_len {
            return Err(format!("short fork GPU readback: {} != {out_len}", out_bytes.len()));
        }
        Ok((out_bytes, gpu_ns))
    })();

    for bid in alloced {
        let _ = cache.driver.release_buffer(bid);
    }
    if run.is_err() {
        *guard = None;
    }
    run
}

/// Encode a VM `Value` matching an ABI-exact GPU scalar/struct type into little-endian bytes.
pub(crate) fn value_to_abi_bytes(module: &Module, ty: &Type, val: &Value, out: &mut Vec<u8>) -> Option<()> {
    match (ty, val) {
        (Type::U32, Value::U32(v)) => out.extend_from_slice(&v.to_le_bytes()),
        (Type::I32, Value::I32(v)) => out.extend_from_slice(&v.to_le_bytes()),
        (Type::F32, Value::F32(v)) => out.extend_from_slice(&v.to_le_bytes()),
        (Type::U64, Value::U64(v)) => out.extend_from_slice(&v.to_le_bytes()),
        (Type::I64, Value::I64(v)) => out.extend_from_slice(&v.to_le_bytes()),
        (Type::F64, Value::F64(v)) => out.extend_from_slice(&v.to_le_bytes()),
        (Type::Struct(sid), Value::Struct { id, fields }) if sid == id => {
            let sdef = module.structs.get(sid.index())?;
            let lay = slime_mir::compute_struct_layout(module, *sid, slime_mir::LayoutRule::Abi)?;
            if sdef.fields.len() != fields.len() || lay.fields.len() != fields.len() {
                return None;
            }
            let base = out.len();
            out.resize(base.checked_add(lay.size as usize)?, 0);
            for ((fd, fv), fl) in sdef.fields.iter().zip(fields).zip(&lay.fields) {
                let mut fbytes = Vec::with_capacity(fl.size as usize);
                value_to_abi_bytes(module, &fd.ty, fv, &mut fbytes)?;
                if fbytes.len() != fl.size as usize {
                    return None;
                }
                let start = base + fl.offset as usize;
                out[start..start + fbytes.len()].copy_from_slice(&fbytes);
            }
        }
        _ => return None,
    }
    Some(())
}

/// Decode little-endian bytes back into a VM `Value` matching an ABI-exact GPU scalar/struct type.
pub(crate) fn abi_bytes_to_value(module: &Module, ty: &Type, bytes: &[u8]) -> Option<Value> {
    match ty {
        Type::U32 => Some(Value::U32(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))),
        Type::I32 => Some(Value::I32(i32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))),
        Type::F32 => Some(Value::F32(f32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))),
        Type::U64 => Some(Value::U64(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?))),
        Type::I64 => Some(Value::I64(i64::from_le_bytes(bytes.get(..8)?.try_into().ok()?))),
        Type::F64 => Some(Value::F64(f64::from_le_bytes(bytes.get(..8)?.try_into().ok()?))),
        Type::Struct(sid) => {
            let sdef = module.structs.get(sid.index())?;
            let lay = slime_mir::compute_struct_layout(module, *sid, slime_mir::LayoutRule::Abi)?;
            let mut fields = Vec::with_capacity(sdef.fields.len());
            for (fd, fl) in sdef.fields.iter().zip(&lay.fields) {
                let start = fl.offset as usize;
                let end = start.checked_add(fl.size as usize)?;
                fields.push(abi_bytes_to_value(module, &fd.ty, bytes.get(start..end)?)?);
            }
            Some(Value::Struct { id: StructId(sid.0), fields })
        }
        _ => None,
    }
}
