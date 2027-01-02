//! Optional in-process zero-RPC loader for Slime's direct native GPU runtimes
//! (`libslime_gpu_metal.dylib`, `libslime_gpu_vulkan.so`, `slime_gpu_d3d12.dll`
//! compiled with `-DSLIME_GPU_LIB`).
//!
//! Isolated in a standalone workspace crate (mirroring `crates/slime-net/ffi/`)
//! so `slime-gpu` keeps `unsafe_code = "forbid"` untouched.

use std::path::Path;

use slime_gpu::{
    AsyncPollStatus, BackendLimits, BufferDesc, CompiledPipelineInfo, DispatchMode,
    GpuBackendDriver, GpuBackendKind, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuError,
    GpuErrorKind, GpuFeatureFlags, QueueId, TransferKind,
};

/// Handle to a live in-process zero-RPC native GPU runtime loaded via `dlopen`/`dlsym`.
pub struct InprocGpuDriver {
    #[cfg(unix)]
    inner: unix::LoadedLib,
    info: GpuDeviceInfo,
}

impl InprocGpuDriver {
    /// Load a compiled `SLIME_GPU_LIB` shared library, initialize its GPU device,
    /// and parse its `PROBE` capability metadata.
    pub fn open(lib_path: &Path) -> Result<Self, GpuError> {
        #[cfg(unix)]
        {
            let (inner, probe_json) = unix::LoadedLib::open(lib_path)?;
            let info = parse_probe_json(&probe_json)?;
            Ok(Self { inner, info })
        }
        #[cfg(not(unix))]
        {
            Err(GpuError::with_context(
                GpuErrorKind::Unsupported,
                lib_path.display().to_string(),
                "in-process dynamic GPU loader currently supports Unix (macOS/Linux)",
            ))
        }
    }

    /// Always returns `true` for [`InprocGpuDriver`].
    pub fn is_inproc(&self) -> bool {
        true
    }

    /// Set Metal/native library math compilation mode (`"default"`, `"safe"`, or `"fast"`).
    pub fn set_math_mode(&mut self, mode: &str) -> Result<(), GpuError> {
        if !matches!(mode, "default" | "safe" | "fast") {
            return Err(GpuError::new(
                GpuErrorKind::Unsupported,
                format!("unsupported math mode `{mode}` (expected default, safe, or fast)"),
            ));
        }
        #[cfg(unix)]
        {
            self.inner.math_mode(mode)
        }
        #[cfg(not(unix))]
        {
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    /// Inject a fault state (`"queue_fault"`, `"device_lost"`, or `"clear"`).
    pub fn inject_fault(&mut self, mode: &str) -> Result<(), GpuError> {
        #[cfg(unix)]
        {
            self.inner.fault(mode)
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    /// Execute a compute dispatch binding both buffers and storage textures.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_dispatch_with_textures(
        &mut self,
        queue: QueueId,
        pipeline_id: u32,
        mode: DispatchMode,
        bindings: &[(u32, u64)],
        textures: &[u32],
        wait_fences: &[u64],
        async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        let (is_ind, g0, g1, g2) = match mode {
            DispatchMode::Direct([x, y, z]) => (0u32, u64::from(x), u64::from(y), u64::from(z)),
            DispatchMode::Indirect { args_buffer, offset } => {
                if offset.checked_add(12).is_none() {
                    return Err(GpuError::new(
                        GpuErrorKind::Validation,
                        "indirect dispatch args offset overflows u64",
                    ));
                }
                (1u32, u64::from(args_buffer.id), offset, 0)
            }
        };
        #[cfg(unix)]
        {
            self.inner.dispatch(
                is_ind,
                u32::from(async_mode),
                queue.0,
                pipeline_id,
                [g0, g1, g2],
                bindings,
                textures,
                wait_fences,
            )
        }
        #[cfg(not(unix))]
        {
            let _ = (is_ind, g0, g1, g2, queue, pipeline_id, bindings, textures, wait_fences, async_mode);
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }
}

impl GpuBackendDriver for InprocGpuDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }

    fn alloc_buffer(&mut self, driver_id: u32, desc: &BufferDesc) -> Result<(), GpuError> {
        #[cfg(unix)]
        {
            self.inner.alloc(driver_id, desc.byte_size, desc.usage.0)
        }
        #[cfg(not(unix))]
        {
            let _ = (driver_id, desc);
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    fn release_buffer(&mut self, driver_id: u32) -> Result<(), GpuError> {
        #[cfg(unix)]
        {
            self.inner.free(driver_id)
        }
        #[cfg(not(unix))]
        {
            let _ = driver_id;
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    fn write_buffer(&mut self, driver_id: u32, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        #[cfg(unix)]
        {
            self.inner.write(driver_id, offset, data)
        }
        #[cfg(not(unix))]
        {
            let _ = (driver_id, offset, data);
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    fn read_buffer(&mut self, driver_id: u32, offset: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        #[cfg(unix)]
        {
            self.inner.read(driver_id, offset, len)
        }
        #[cfg(not(unix))]
        {
            let _ = (driver_id, offset, len);
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    fn compile_pipeline(
        &mut self,
        pipeline_id: u32,
        entry_name: &str,
        workgroup_size: [u32; 3],
        shader_bytes: &[u8],
    ) -> Result<CompiledPipelineInfo, GpuError> {
        #[cfg(unix)]
        {
            self.inner.compile(pipeline_id, workgroup_size, entry_name, shader_bytes)?;
            Ok(CompiledPipelineInfo {
                pipeline_id,
                entry_name: entry_name.to_string(),
                workgroup_size,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (pipeline_id, entry_name, workgroup_size, shader_bytes);
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    fn submit_dispatch(
        &mut self,
        queue: QueueId,
        pipeline_id: u32,
        mode: DispatchMode,
        bindings: &[(u32, u64)],
        wait_fences: &[u64],
        _record_timestamps: bool,
        async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        self.submit_dispatch_with_textures(
            queue,
            pipeline_id,
            mode,
            bindings,
            &[],
            wait_fences,
            async_mode,
        )
    }

    fn poll_fence(&mut self, fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        #[cfg(unix)]
        {
            self.inner.poll(fence)
        }
        #[cfg(not(unix))]
        {
            let _ = fence;
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    fn wait_fence(&mut self, fence: u64) -> Result<Option<u64>, GpuError> {
        #[cfg(unix)]
        {
            self.inner.wait(fence)
        }
        #[cfg(not(unix))]
        {
            let _ = fence;
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    fn submit_copy(
        &mut self,
        queue: QueueId,
        _kind: TransferKind,
        src_driver_id: u32,
        src_offset: u64,
        dst_driver_id: u32,
        dst_offset: u64,
        len: u64,
        wait_fences: &[u64],
        _record_timestamps: bool,
        async_mode: bool,
    ) -> Result<(u64, Option<u64>), GpuError> {
        let src_end = src_offset.checked_add(len).ok_or_else(|| {
            GpuError::new(GpuErrorKind::Validation, "copy source range overflows u64")
        })?;
        let dst_end = dst_offset.checked_add(len).ok_or_else(|| {
            GpuError::new(GpuErrorKind::Validation, "copy destination range overflows u64")
        })?;
        if queue.0 >= self.info.limits.max_queues {
            return Err(GpuError::new(
                GpuErrorKind::Unsupported,
                "copy queue index exceeds runtime queue count",
            ));
        }
        if src_driver_id == dst_driver_id && len > 0 && src_offset < dst_end && dst_offset < src_end
        {
            return Err(GpuError::new(
                GpuErrorKind::Validation,
                "overlapping in-place buffer copy is not permitted",
            ));
        }
        #[cfg(unix)]
        {
            self.inner.copy(
                queue.0,
                i32::from(async_mode),
                dst_driver_id,
                dst_offset,
                src_driver_id,
                src_offset,
                len,
                wait_fences,
            )
        }
        #[cfg(not(unix))]
        {
            let _ = async_mode;
            let _ = wait_fences;
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }

    fn recover_device(&mut self) -> Result<(), GpuError> {
        #[cfg(unix)]
        {
            self.inner.recover()
        }
        #[cfg(not(unix))]
        {
            Err(GpuError::new(GpuErrorKind::Unsupported, "in-process GPU loader requires Unix"))
        }
    }
}

fn parse_error_kind(code: &str) -> GpuErrorKind {
    match code {
        "E_GPU_UNSUPPORTED" => GpuErrorKind::Unsupported,
        "E_GPU_OOM" => GpuErrorKind::OutOfMemory,
        "E_GPU_STALE_HANDLE" => GpuErrorKind::StaleHandle,
        "E_GPU_IN_FLIGHT" => GpuErrorKind::InFlightHazard,
        "E_GPU_DEVICE_LOST" => GpuErrorKind::DeviceLost,
        "E_GPU_QUEUE_FAULT" => GpuErrorKind::QueueFault,
        "E_GPU_SHADER_INVALID" => GpuErrorKind::ShaderInvalid,
        _ => GpuErrorKind::QueueFault,
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
mod unix {
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::path::Path;
    use std::sync::{Condvar, Mutex};

    use super::{parse_error_kind, AsyncPollStatus, GpuError, GpuErrorKind};

    const RTLD_NOW: c_int = 2;

    extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlerror() -> *const c_char;
    }

    // Native C runtimes hold process-global device/resource tables; serialize active handles.
    static INPROC_BUSY: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

    struct SlotGuard;
    impl SlotGuard {
        fn acquire() -> Self {
            let mut busy = INPROC_BUSY.0.lock().unwrap_or_else(|e| e.into_inner());
            while *busy {
                busy = INPROC_BUSY.1.wait(busy).unwrap_or_else(|e| e.into_inner());
            }
            *busy = true;
            Self
        }
    }
    impl Drop for SlotGuard {
        fn drop(&mut self) {
            let mut busy = INPROC_BUSY.0.lock().unwrap_or_else(|e| e.into_inner());
            *busy = false;
            INPROC_BUSY.1.notify_one();
        }
    }

    #[repr(C)]
    struct CDispatch {
        indirect: u32,
        async_mode: u32,
        qidx: u32,
        pipe_id: u32,
        nbufs: u32,
        ntexs: u32,
        nwaits: u32,
        _pad: u32,
        g0: u64,
        g1: u64,
        g2: u64,
        buf_ids: *const u32,
        tex_ids: *const u32,
        buf_offs: *const u64,
        wait_fences: *const u64,
    }

    type FnInit = unsafe extern "C" fn(*mut c_char, usize, *mut c_char, usize) -> c_int;
    type FnShutdown = unsafe extern "C" fn();
    type FnStr = unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> c_int;
    type FnRecover = unsafe extern "C" fn(*mut u64, *mut c_char, usize) -> c_int;
    type FnAlloc = unsafe extern "C" fn(u32, u64, u32, *mut c_char, usize) -> c_int;
    type FnFree = unsafe extern "C" fn(u32, *mut c_char, usize) -> c_int;
    type FnWrite = unsafe extern "C" fn(u32, u64, *const u8, u64, *mut c_char, usize) -> c_int;
    type FnRead = unsafe extern "C" fn(u32, u64, *mut u8, u64, *mut c_char, usize) -> c_int;
    type FnCompile =
        unsafe extern "C" fn(u32, u32, u32, u32, *const c_char, *const u8, u32, *mut c_char, usize) -> c_int;
    type FnDispatch =
        unsafe extern "C" fn(*const CDispatch, *mut u64, *mut u64, *mut c_char, usize) -> c_int;
    type FnCopy = unsafe extern "C" fn(
        u32, c_int, u32, u64, u32, u64, u64, *const u64, u32, *mut u64, *mut u64, *mut c_char, usize,
    ) -> c_int;
    type FnPoll = unsafe extern "C" fn(u64, *mut c_int, *mut u64, *mut c_char, usize) -> c_int;
    type FnWait = unsafe extern "C" fn(u64, *mut u64, *mut c_char, usize) -> c_int;

    pub(super) struct LoadedLib {
        handle: *mut c_void,
        _guard: SlotGuard,
        buf_sizes: std::collections::HashMap<u32, u64>,
        device_lost: bool,
        f_shutdown: FnShutdown,
        f_math_mode: FnStr,
        f_fault: FnStr,
        f_recover: FnRecover,
        f_alloc: FnAlloc,
        f_free: FnFree,
        f_write: FnWrite,
        f_read: FnRead,
        f_compile: FnCompile,
        f_dispatch: FnDispatch,
        f_copy: FnCopy,
        f_poll: FnPoll,
        f_wait: FnWait,
    }

    // Safety: all access to process-global runtime state is serialized by `SlotGuard` + `&mut self`.
    unsafe impl Send for LoadedLib {}

    unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &[u8]) -> Result<T, GpuError> {
        let ptr = dlsym(handle, name.as_ptr().cast::<c_char>());
        if ptr.is_null() {
            let label = std::str::from_utf8(&name[..name.len().saturating_sub(1)]).unwrap_or("?");
            return Err(GpuError::new(
                GpuErrorKind::Unsupported,
                format!("missing in-process GPU runtime symbol `{label}`"),
            ));
        }
        Ok(std::mem::transmute_copy::<*mut c_void, T>(&ptr))
    }

    fn err_from_buf(err: &[u8; 512]) -> GpuError {
        let end = err.iter().position(|&b| b == 0).unwrap_or(err.len());
        let text = String::from_utf8_lossy(&err[..end]);
        let (code, msg) = text.split_once(' ').unwrap_or((text.as_ref(), ""));
        GpuError::new(parse_error_kind(code), msg)
    }

    impl LoadedLib {
        pub(super) fn open(lib_path: &Path) -> Result<(Self, String), GpuError> {
            let cpath = CString::new(lib_path.as_os_str().to_string_lossy().as_bytes()).map_err(|_| {
                GpuError::new(GpuErrorKind::Unsupported, "library path contains interior NUL")
            })?;
            let guard = SlotGuard::acquire();
            // Safety: `cpath` is NUL-terminated for the duration of `dlopen`.
            let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW) };
            if handle.is_null() {
                let msg = unsafe {
                    let p = dlerror();
                    if p.is_null() {
                        "dlopen failed".to_string()
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                };
                return Err(GpuError::with_context(
                    GpuErrorKind::Unsupported,
                    lib_path.display().to_string(),
                    msg,
                ));
            }
            let init_res = (|| -> Result<(Self, String), GpuError> {
                // Safety: signatures match `runtime/slime-rt-gpu/slime_gpu_rt.h`.
                let f_init: FnInit = unsafe { load_sym(handle, b"slime_gpu_inproc_init\0")? };
                let f_shutdown: FnShutdown = unsafe { load_sym(handle, b"slime_gpu_inproc_shutdown\0")? };
                let f_math_mode: FnStr = unsafe { load_sym(handle, b"slime_gpu_inproc_math_mode\0")? };
                let f_fault: FnStr = unsafe { load_sym(handle, b"slime_gpu_inproc_fault\0")? };
                let f_recover: FnRecover = unsafe { load_sym(handle, b"slime_gpu_inproc_recover\0")? };
                let f_alloc: FnAlloc = unsafe { load_sym(handle, b"slime_gpu_inproc_alloc\0")? };
                let f_free: FnFree = unsafe { load_sym(handle, b"slime_gpu_inproc_free\0")? };
                let f_write: FnWrite = unsafe { load_sym(handle, b"slime_gpu_inproc_write\0")? };
                let f_read: FnRead = unsafe { load_sym(handle, b"slime_gpu_inproc_read\0")? };
                let f_compile: FnCompile = unsafe { load_sym(handle, b"slime_gpu_inproc_compile\0")? };
                let f_dispatch: FnDispatch = unsafe { load_sym(handle, b"slime_gpu_inproc_dispatch\0")? };
                let f_copy: FnCopy = unsafe { load_sym(handle, b"slime_gpu_inproc_copy\0")? };
                let f_poll: FnPoll = unsafe { load_sym(handle, b"slime_gpu_inproc_poll\0")? };
                let f_wait: FnWait = unsafe { load_sym(handle, b"slime_gpu_inproc_wait\0")? };

                let mut probe = vec![0u8; 4096];
                let mut err = [0u8; 512];
                let rc = unsafe {
                    f_init(
                        probe.as_mut_ptr().cast::<c_char>(),
                        probe.len(),
                        err.as_mut_ptr().cast::<c_char>(),
                        err.len(),
                    )
                };
                if rc != 0 {
                    return Err(err_from_buf(&err));
                }
                let end = probe.iter().position(|&b| b == 0).unwrap_or(probe.len());
                let json = String::from_utf8(probe[..end].to_vec()).map_err(|_| {
                    GpuError::new(
                        GpuErrorKind::QueueFault,
                        "non-UTF-8 probe JSON from in-process runtime",
                    )
                })?;
                Ok((
                    Self {
                        handle,
                        _guard: guard,
                        buf_sizes: std::collections::HashMap::new(),
                        device_lost: false,
                        f_shutdown,
                        f_math_mode,
                        f_fault,
                        f_recover,
                        f_alloc,
                        f_free,
                        f_write,
                        f_read,
                        f_compile,
                        f_dispatch,
                        f_copy,
                        f_poll,
                        f_wait,
                    },
                    json,
                ))
            })();
            if init_res.is_err() {
                unsafe {
                    let _ = dlclose(handle);
                }
            }
            init_res
        }

        pub(super) fn math_mode(&mut self, mode: &str) -> Result<(), GpuError> {
            let cm = CString::new(mode)
                .map_err(|_| GpuError::new(GpuErrorKind::Unsupported, "invalid mode"))?;
            let mut err = [0u8; 512];
            let rc = unsafe { (self.f_math_mode)(cm.as_ptr(), err.as_mut_ptr().cast(), err.len()) };
            if rc == 0 { Ok(()) } else { Err(err_from_buf(&err)) }
        }

        pub(super) fn fault(&mut self, mode: &str) -> Result<(), GpuError> {
            let cm = CString::new(mode)
                .map_err(|_| GpuError::new(GpuErrorKind::Unsupported, "invalid fault mode"))?;
            let mut err = [0u8; 512];
            let rc = unsafe { (self.f_fault)(cm.as_ptr(), err.as_mut_ptr().cast(), err.len()) };
            if rc == 0 {
                if mode == "device_lost" {
                    self.device_lost = true;
                } else if mode == "clear" {
                    self.device_lost = false;
                }
                Ok(())
            } else {
                Err(err_from_buf(&err))
            }
        }

        pub(super) fn recover(&mut self) -> Result<(), GpuError> {
            let mut epoch = 0u64;
            let mut err = [0u8; 512];
            let rc = unsafe { (self.f_recover)(&mut epoch, err.as_mut_ptr().cast(), err.len()) };
            if rc == 0 {
                self.buf_sizes.clear();
                self.device_lost = false;
                Ok(())
            } else {
                Err(err_from_buf(&err))
            }
        }

        pub(super) fn alloc(&mut self, id: u32, bytes: u64, usage: u32) -> Result<(), GpuError> {
            let mut err = [0u8; 512];
            let rc = unsafe { (self.f_alloc)(id, bytes, usage, err.as_mut_ptr().cast(), err.len()) };
            if rc == 0 {
                self.buf_sizes.entry(id).or_insert_with(|| bytes.max(4));
                Ok(())
            } else {
                Err(err_from_buf(&err))
            }
        }

        pub(super) fn free(&mut self, id: u32) -> Result<(), GpuError> {
            let mut err = [0u8; 512];
            let rc = unsafe { (self.f_free)(id, err.as_mut_ptr().cast(), err.len()) };
            if rc == 0 {
                self.buf_sizes.remove(&id);
                Ok(())
            } else {
                Err(err_from_buf(&err))
            }
        }

        pub(super) fn write(&mut self, id: u32, offset: u64, data: &[u8]) -> Result<(), GpuError> {
            let mut err = [0u8; 512];
            let ptr = if data.is_empty() { std::ptr::null() } else { data.as_ptr() };
            let rc = unsafe {
                (self.f_write)(id, offset, ptr, data.len() as u64, err.as_mut_ptr().cast(), err.len())
            };
            if rc == 0 { Ok(()) } else { Err(err_from_buf(&err)) }
        }

        pub(super) fn read(&mut self, id: u32, offset: u64, len: u64) -> Result<Vec<u8>, GpuError> {
            if self.device_lost {
                return Err(GpuError::new(
                    GpuErrorKind::DeviceLost,
                    "device epoch is lost; call RECOVER",
                ));
            }
            let Some(&cap) = self.buf_sizes.get(&id) else {
                return Err(GpuError::new(GpuErrorKind::StaleHandle, "unknown buffer id"));
            };
            if offset > cap || len > cap - offset {
                return Err(GpuError::new(GpuErrorKind::ShaderInvalid, "READ range out of bounds"));
            }
            let n = usize::try_from(len)
                .map_err(|_| GpuError::new(GpuErrorKind::Validation, "read length overflows usize"))?;
            let mut buf = Vec::new();
            buf.try_reserve_exact(n)
                .map_err(|_| GpuError::new(GpuErrorKind::OutOfMemory, "readback allocation failed"))?;
            buf.resize(n, 0);
            let mut err = [0u8; 512];
            let ptr = if buf.is_empty() { std::ptr::null_mut() } else { buf.as_mut_ptr() };
            let rc = unsafe { (self.f_read)(id, offset, ptr, len, err.as_mut_ptr().cast(), err.len()) };
            if rc == 0 { Ok(buf) } else { Err(err_from_buf(&err)) }
        }

        pub(super) fn compile(
            &mut self,
            pid: u32,
            wg: [u32; 3],
            entry: &str,
            shader: &[u8],
        ) -> Result<(), GpuError> {
            let cen = CString::new(entry)
                .map_err(|_| GpuError::new(GpuErrorKind::ShaderInvalid, "entry name contains NUL"))?;
            let slen = u32::try_from(shader.len())
                .map_err(|_| GpuError::new(GpuErrorKind::ShaderInvalid, "shader payload exceeds u32::MAX"))?;
            let mut err = [0u8; 512];
            let ptr = if shader.is_empty() { std::ptr::null() } else { shader.as_ptr() };
            let rc = unsafe {
                (self.f_compile)(
                    pid,
                    wg[0],
                    wg[1],
                    wg[2],
                    cen.as_ptr(),
                    ptr,
                    slen,
                    err.as_mut_ptr().cast(),
                    err.len(),
                )
            };
            if rc == 0 { Ok(()) } else { Err(err_from_buf(&err)) }
        }

        #[allow(clippy::too_many_arguments)]
        pub(super) fn dispatch(
            &mut self,
            indirect: u32,
            async_mode: u32,
            qidx: u32,
            pipe_id: u32,
            grid: [u64; 3],
            bindings: &[(u32, u64)],
            textures: &[u32],
            wait_fences: &[u64],
        ) -> Result<(u64, Option<u64>), GpuError> {
            let nbufs = u32::try_from(bindings.len())
                .map_err(|_| GpuError::new(GpuErrorKind::Validation, "too many buffer bindings"))?;
            let ntexs = u32::try_from(textures.len())
                .map_err(|_| GpuError::new(GpuErrorKind::Validation, "too many texture bindings"))?;
            let nwaits = u32::try_from(wait_fences.len())
                .map_err(|_| GpuError::new(GpuErrorKind::Validation, "too many wait fences"))?;
            let mut ids_stack = [0u32; 30];
            let mut offs_stack = [0u64; 30];
            let mut ids_heap;
            let mut offs_heap;
            let (buf_ids, buf_offs) = if bindings.len() <= 30 {
                for (i, &(id, off)) in bindings.iter().enumerate() {
                    ids_stack[i] = id;
                    offs_stack[i] = off;
                }
                (ids_stack.as_ptr(), offs_stack.as_ptr())
            } else {
                ids_heap = Vec::with_capacity(bindings.len());
                offs_heap = Vec::with_capacity(bindings.len());
                for &(id, off) in bindings {
                    ids_heap.push(id);
                    offs_heap.push(off);
                }
                (ids_heap.as_ptr(), offs_heap.as_ptr())
            };
            let d = CDispatch {
                indirect,
                async_mode,
                qidx,
                pipe_id,
                nbufs,
                ntexs,
                nwaits,
                _pad: 0,
                g0: grid[0],
                g1: grid[1],
                g2: grid[2],
                buf_ids: if bindings.is_empty() { std::ptr::null() } else { buf_ids },
                tex_ids: if textures.is_empty() { std::ptr::null() } else { textures.as_ptr() },
                buf_offs: if bindings.is_empty() { std::ptr::null() } else { buf_offs },
                wait_fences: if wait_fences.is_empty() { std::ptr::null() } else { wait_fences.as_ptr() },
            };
            let mut fence = 0u64;
            let mut gpu_ns = 0u64;
            let mut err = [0u8; 512];
            let rc = unsafe {
                (self.f_dispatch)(&d, &mut fence, &mut gpu_ns, err.as_mut_ptr().cast(), err.len())
            };
            if rc == 0 {
                Ok((fence, (async_mode == 0).then_some(gpu_ns)))
            } else {
                Err(err_from_buf(&err))
            }
        }

        #[allow(clippy::too_many_arguments)]
        pub(super) fn copy(
            &mut self,
            qidx: u32,
            async_mode: c_int,
            dst_id: u32,
            dst_off: u64,
            src_id: u32,
            src_off: u64,
            len: u64,
            waits: &[u64],
        ) -> Result<(u64, Option<u64>), GpuError> {
            let nwaits = u32::try_from(waits.len())
                .map_err(|_| GpuError::new(GpuErrorKind::Validation, "too many wait fences"))?;
            let mut fence = 0u64;
            let mut gpu_ns = 0u64;
            let mut err = [0u8; 512];
            let wptr = if waits.is_empty() { std::ptr::null() } else { waits.as_ptr() };
            let rc = unsafe {
                (self.f_copy)(
                    qidx,
                    async_mode,
                    dst_id,
                    dst_off,
                    src_id,
                    src_off,
                    len,
                    wptr,
                    nwaits,
                    &mut fence,
                    &mut gpu_ns,
                    err.as_mut_ptr().cast(),
                    err.len(),
                )
            };
            if rc == 0 {
                Ok((fence, (async_mode == 0).then_some(gpu_ns)))
            } else {
                Err(err_from_buf(&err))
            }
        }

        pub(super) fn poll(&mut self, fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
            let mut done: c_int = 0;
            let mut gpu_ns = 0u64;
            let mut err = [0u8; 512];
            let rc = unsafe {
                (self.f_poll)(fence, &mut done, &mut gpu_ns, err.as_mut_ptr().cast(), err.len())
            };
            if rc != 0 {
                return Err(err_from_buf(&err));
            }
            if done != 0 {
                Ok(AsyncPollStatus::Ready(Some(gpu_ns)))
            } else {
                Ok(AsyncPollStatus::Pending)
            }
        }

        pub(super) fn wait(&mut self, fence: u64) -> Result<Option<u64>, GpuError> {
            let mut gpu_ns = 0u64;
            let mut err = [0u8; 512];
            let rc = unsafe { (self.f_wait)(fence, &mut gpu_ns, err.as_mut_ptr().cast(), err.len()) };
            if rc == 0 { Ok(Some(gpu_ns)) } else { Err(err_from_buf(&err)) }
        }
    }

    impl Drop for LoadedLib {
        fn drop(&mut self) {
            // Safety: `self.handle` is still open and `_guard` serializes shutdown.
            unsafe {
                (self.f_shutdown)();
                let _ = dlclose(self.handle);
            }
        }
    }
}

enum JsonVal {
    Str(String),
    Num(u64),
    Arr(Vec<JsonVal>),
    Obj(std::collections::BTreeMap<String, JsonVal>),
    Other,
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_str(&mut self) -> Result<String, ()> {
        if self.peek() != Some(b'"') {
            return Err(());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = *self.bytes.get(self.pos).ok_or(())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = self.bytes.get(self.pos..self.pos + 4).ok_or(())?;
                        let s = std::str::from_utf8(hex).map_err(|_| ())?;
                        let cp = u32::from_str_radix(s, 16).map_err(|_| ())?;
                        let ch = char::from_u32(cp).ok_or(())?;
                        out.push(ch);
                        self.pos += 4;
                    }
                    _ => return Err(()),
                }
            } else {
                let start = self.pos - 1;
                let rest = std::str::from_utf8(&self.bytes[start..]).map_err(|_| ())?;
                let ch = rest.chars().next().ok_or(())?;
                out.push(ch);
                self.pos = start + ch.len_utf8();
            }
        }
        Err(())
    }

    fn parse_num(&mut self) -> Result<JsonVal, ()> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let tok = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| ())?;
        Ok(tok.parse::<u64>().map_or(JsonVal::Other, JsonVal::Num))
    }

    fn parse_val(&mut self) -> Result<JsonVal, ()> {
        match self.peek().ok_or(())? {
            b'"' => self.parse_str().map(JsonVal::Str),
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                loop {
                    items.push(self.parse_val()?);
                    match self.peek().ok_or(())? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Ok(JsonVal::Arr(items));
                        }
                        _ => return Err(()),
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                let mut map = std::collections::BTreeMap::new();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                loop {
                    let key = self.parse_str()?;
                    if self.peek() != Some(b':') {
                        return Err(());
                    }
                    self.pos += 1;
                    let val = self.parse_val()?;
                    map.insert(key, val);
                    match self.peek().ok_or(())? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Ok(JsonVal::Obj(map));
                        }
                        _ => return Err(()),
                    }
                }
            }
            b't' if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonVal::Other)
            }
            b'f' if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonVal::Other)
            }
            b'n' if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonVal::Other)
            }
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => Err(()),
        }
    }
}

fn parse_probe_json(json: &str) -> Result<GpuDeviceInfo, GpuError> {
    let mut cur = JsonCursor {
        bytes: json.as_bytes(),
        pos: 0,
    };
    let root = cur
        .parse_val()
        .ok()
        .filter(|_| cur.peek().is_none())
        .and_then(|v| match v {
            JsonVal::Obj(map) => Some(map),
            _ => None,
        })
        .ok_or_else(|| GpuError::new(GpuErrorKind::QueueFault, format!("invalid PROBE JSON: {json}")))?;

    let get_str = |key: &str| match root.get(key) {
        Some(JsonVal::Str(s)) => Some(s.as_str()),
        _ => None,
    };
    let get_u64 = |key: &str| match root.get(key) {
        Some(JsonVal::Num(n)) => Some(*n),
        _ => None,
    };

    let backend = match get_str("backend") {
        Some("metal") => GpuBackendKind::Metal,
        Some("vulkan") => GpuBackendKind::Vulkan,
        Some("d3d12") => GpuBackendKind::D3D12,
        Some("webgpu") => GpuBackendKind::WebGpu,
        Some("webgl2") => GpuBackendKind::WebGl2,
        Some("ptx") => GpuBackendKind::Ptx,
        _ => {
            return Err(GpuError::new(
                GpuErrorKind::QueueFault,
                format!("invalid PROBE backend: {json}"),
            ));
        }
    };
    let device_class = match get_str("device_class") {
        Some("INTEGRATED_GPU") => GpuDeviceClass::IntegratedGpu,
        Some("DISCRETE_GPU") => GpuDeviceClass::DiscreteGpu,
        Some("VIRTUAL_GPU") => GpuDeviceClass::VirtualGpu,
        Some("CPU") => GpuDeviceClass::SoftwareCpu,
        _ => GpuDeviceClass::Unknown,
    };
    let mut features = GpuFeatureFlags::NONE;
    if let Some(JsonVal::Arr(items)) = root.get("features") {
        for item in items {
            if let JsonVal::Str(name) = item {
                for &(flag, known) in GpuFeatureFlags::ALL {
                    if name == known {
                        features = features.union(flag);
                    }
                }
            }
        }
    }
    let shader = BackendLimits {
        max_workgroup_size_x: get_u64("max_workgroup_x").unwrap_or(256) as u32,
        max_workgroup_size_y: get_u64("max_workgroup_y").unwrap_or(256) as u32,
        max_workgroup_size_z: get_u64("max_workgroup_z").unwrap_or(64) as u32,
        max_workgroup_storage_bytes: get_u64("max_workgroup_storage_bytes").unwrap_or(16_384) as u32,
        ..BackendLimits::default()
    };
    let limits = GpuDeviceLimits {
        shader,
        max_buffer_bytes: get_u64("max_buffer_bytes").unwrap_or(256 * 1024 * 1024),
        max_storage_binding_bytes: get_u64("max_buffer_bytes").unwrap_or(128 * 1024 * 1024),
        max_dispatch_workgroups_per_dim: 65_535,
        subgroup_size: get_u64("subgroup_size").unwrap_or(0) as u32,
        max_queues: get_u64("max_queues").unwrap_or(1) as u32,
    };
    Ok(GpuDeviceInfo {
        backend,
        device_name: get_str("device_name").unwrap_or_default().to_string(),
        vendor: get_str("vendor").unwrap_or_default().to_string(),
        vendor_id: get_u64("vendor_id").unwrap_or(0) as u32,
        device_id: get_u64("device_id").unwrap_or(0) as u32,
        architecture: get_str("architecture").unwrap_or_default().to_string(),
        driver_version: get_str("driver_version").unwrap_or_default().to_string(),
        device_class,
        limits,
        features,
    })
}
