//! Safe, zero-`unsafe` stdio RPC client for Slime's native GPU driver runtimes
//! (`runtime/slime-rt-gpu/slime_gpu_metal.m`, `slime_gpu_vulkan.c`, `slime_gpu_d3d12.c`).
//!
//! Matches `crates/slime-cli/src/db_rpc.rs`: keeps `slime-gpu` free of `unsafe`
//! and avoids adding any new Cargo crates or platform link dependencies to `slime`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use crate::backend::{AsyncPollStatus, CompiledPipelineInfo, DispatchMode, GpuBackendDriver};
use crate::capabilities::{GpuBackendKind, GpuDeviceClass, GpuDeviceInfo, GpuDeviceLimits, GpuFeatureFlags};
use crate::error::{GpuError, GpuErrorKind};
use crate::resources::{BufferDesc, QueueId, TransferKind};
use crate::validate::BackendLimits;

/// Handle to a live native GPU driver subprocess (`slime_gpu_metal`, `slime_gpu_vulkan`, or `slime_gpu_d3d12`).
pub struct NativeGpuDriver {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    info: GpuDeviceInfo,
}

impl NativeGpuDriver {
    /// Launch a compiled native GPU runtime executable and verify its `PROBE` contract.
    pub fn spawn(binary_path: &Path) -> Result<Self, GpuError> {
        let mut child = Command::new(binary_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                GpuError::with_context(
                    GpuErrorKind::Unsupported,
                    binary_path.display().to_string(),
                    format!("failed launching native GPU runtime: {e}"),
                )
            })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            GpuError::new(GpuErrorKind::QueueFault, "native GPU runtime stdin unavailable")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            GpuError::new(GpuErrorKind::QueueFault, "native GPU runtime stdout unavailable")
        })?;
        let mut driver = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            info: GpuDeviceInfo {
                backend: GpuBackendKind::Metal,
                device_name: "probing".into(),
                vendor: String::new(),
                vendor_id: 0,
                device_id: 0,
                architecture: String::new(),
                driver_version: String::new(),
                device_class: GpuDeviceClass::Unknown,
                limits: GpuDeviceLimits::default(),
                features: GpuFeatureFlags::NONE,
            },
        };
        let line = driver.send_cmd("PROBE\n", &[])?;
        driver.info = parse_probe_json(&line)?;
        Ok(driver)
    }

    fn send_cmd(&mut self, header: &str, payload: &[u8]) -> Result<String, GpuError> {
        self.stdin
            .write_all(header.as_bytes())
            .and_then(|()| self.stdin.write_all(payload))
            .and_then(|()| self.stdin.flush())
            .map_err(|e| GpuError::new(GpuErrorKind::QueueFault, format!("runtime write failed: {e}")))?;
        let mut line = String::new();
        let n = self
            .stdout
            .read_line(&mut line)
            .map_err(|e| GpuError::new(GpuErrorKind::QueueFault, format!("runtime read failed: {e}")))?;
        if n == 0 {
            return Err(GpuError::new(
                GpuErrorKind::DeviceLost,
                "native GPU runtime exited unexpectedly",
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(ok) = trimmed.strip_prefix("OK ") {
            return Ok(ok.to_string());
        }
        if let Some(err) = trimmed.strip_prefix("ERR ") {
            let (code, msg) = err.split_once(' ').unwrap_or((err, ""));
            return Err(GpuError::new(parse_error_kind(code), msg));
        }
        Err(GpuError::new(
            GpuErrorKind::QueueFault,
            format!("malformed runtime response: {trimmed}"),
        ))
    }

    fn send_cmd_binary(&mut self, header: &str) -> Result<Vec<u8>, GpuError> {
        let len_str = self.send_cmd(header, &[])?;
        let len: usize = len_str.trim().parse().map_err(|_| {
            GpuError::new(
                GpuErrorKind::QueueFault,
                format!("invalid binary length from runtime: {len_str}"),
            )
        })?;
        let mut buf = vec![0u8; len];
        if len > 0 {
            self.stdout.read_exact(&mut buf).map_err(|e| {
                GpuError::new(GpuErrorKind::QueueFault, format!("short binary read: {e}"))
            })?;
        }
        Ok(buf)
    }

    /// Create a real 2D storage texture on the device.
    pub fn create_storage_texture(
        &mut self,
        tex_id: u32,
        width: u32,
        height: u32,
        format: &str,
    ) -> Result<(), GpuError> {
        let _ = self.send_cmd(&format!("CREATE_TEX {tex_id} {width} {height} {format}\n"), &[])?;
        Ok(())
    }

    /// Read back raw texels from a 2D storage texture.
    pub fn read_storage_texture(&mut self, tex_id: u32) -> Result<Vec<u8>, GpuError> {
        self.send_cmd_binary(&format!("READ_TEX {tex_id}\n"))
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
            DispatchMode::Direct([x, y, z]) => (0, u64::from(x), u64::from(y), u64::from(z)),
            DispatchMode::Indirect { args_buffer, offset } => {
                if offset.checked_add(12).is_none() {
                    return Err(GpuError::new(
                        GpuErrorKind::Validation,
                        "indirect dispatch args offset overflows u64",
                    ));
                }
                (1, u64::from(args_buffer.id), offset, 0)
            }
        };
        let mut cmd = format!(
            "DISPATCH {is_ind} {} {} {pipeline_id} {g0} {g1} {g2} {} {} {}",
            u8::from(async_mode),
            queue.0,
            bindings.len(),
            textures.len(),
            wait_fences.len(),
        );
        for &(bid, off) in bindings {
            cmd.push_str(&format!(" {bid}:{off}"));
        }
        for &tid in textures {
            cmd.push_str(&format!(" {tid}"));
        }
        for &wf in wait_fences {
            cmd.push_str(&format!(" {wf}"));
        }
        cmd.push('\n');
        let resp = self.send_cmd(&cmd, &[])?;
        let fence = extract_u64(&resp, "fence").ok_or_else(|| {
            GpuError::new(GpuErrorKind::QueueFault, format!("missing fence in `{resp}`"))
        })?;
        let gpu_ns = extract_u64(&resp, "gpu_ns");
        Ok((fence, gpu_ns))
    }

    /// Set Metal/native library math compilation mode (`"default"`, `"strict"`, `"safe"`, or `"fast"`).
    /// `"default"` preserves exact pure-u32 IEEE-754 RN shaders untouched.
    pub fn set_math_mode(&mut self, mode: &str) -> Result<(), GpuError> {
        if !matches!(mode, "default" | "strict" | "safe" | "fast") {
            return Err(GpuError::new(
                GpuErrorKind::Unsupported,
                format!("unsupported math mode `{mode}` (expected default, strict, safe, or fast)"),
            ));
        }
        let _ = self.send_cmd(&format!("MATH_MODE {mode}\n"), &[])?;
        Ok(())
    }

    /// Inject a fault state (`"queue_fault"`, `"device_lost"`, or `"clear"`).
    pub fn inject_fault(&mut self, mode: &str) -> Result<(), GpuError> {
        let _ = self.send_cmd(&format!("FAULT {mode}\n"), &[])?;
        Ok(())
    }

    /// Execute an offscreen render pass using Slime-emitted vertex/fragment shaders.
    pub fn render_quad(
        &mut self,
        width: u32,
        height: u32,
        vs_entry: &str,
        fs_entry: &str,
        msl_src: &str,
    ) -> Result<Vec<u8>, GpuError> {
        let header = format!(
            "RENDER_QUAD {width} {height} {} {} {}\n",
            vs_entry.len(),
            fs_entry.len(),
            msl_src.len()
        );
        let mut payload = Vec::with_capacity(vs_entry.len() + fs_entry.len() + msl_src.len());
        payload.extend_from_slice(vs_entry.as_bytes());
        payload.extend_from_slice(fs_entry.as_bytes());
        payload.extend_from_slice(msl_src.as_bytes());
        self.stdin
            .write_all(header.as_bytes())
            .and_then(|()| self.stdin.write_all(&payload))
            .and_then(|()| self.stdin.flush())
            .map_err(|e| GpuError::new(GpuErrorKind::QueueFault, format!("render write failed: {e}")))?;
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).map_err(|e| {
            GpuError::new(GpuErrorKind::QueueFault, format!("render read failed: {e}"))
        })?;
        if n == 0 {
            return Err(GpuError::new(GpuErrorKind::DeviceLost, "runtime exited"));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(err) = trimmed.strip_prefix("ERR ") {
            let (code, msg) = err.split_once(' ').unwrap_or((err, ""));
            return Err(GpuError::new(parse_error_kind(code), msg));
        }
        let len: usize = trimmed
            .strip_prefix("OK ")
            .and_then(|s| s.trim().parse().ok())
            .ok_or_else(|| GpuError::new(GpuErrorKind::QueueFault, format!("bad render reply: {trimmed}")))?;
        let mut px = vec![0u8; len];
        self.stdout.read_exact(&mut px).map_err(|e| {
            GpuError::new(GpuErrorKind::QueueFault, format!("short pixel read: {e}"))
        })?;
        Ok(px)
    }
}

impl Drop for NativeGpuDriver {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b"QUIT\n");
        let _ = self.stdin.flush();
        let _ = self.child.wait();
    }
}

impl GpuBackendDriver for NativeGpuDriver {
    fn device_info(&self) -> &GpuDeviceInfo {
        &self.info
    }

    fn alloc_buffer(&mut self, driver_id: u32, desc: &BufferDesc) -> Result<(), GpuError> {
        let _ = self.send_cmd(
            &format!("ALLOC {driver_id} {} {}\n", desc.byte_size, desc.usage.0),
            &[],
        )?;
        Ok(())
    }

    fn release_buffer(&mut self, driver_id: u32) -> Result<(), GpuError> {
        let _ = self.send_cmd(&format!("FREE {driver_id}\n"), &[])?;
        Ok(())
    }

    fn write_buffer(&mut self, driver_id: u32, offset: u64, data: &[u8]) -> Result<(), GpuError> {
        let _ = self.send_cmd(&format!("WRITE {driver_id} {offset} {}\n", data.len()), data)?;
        Ok(())
    }

    fn read_buffer(&mut self, driver_id: u32, offset: u64, len: u64) -> Result<Vec<u8>, GpuError> {
        self.send_cmd_binary(&format!("READ {driver_id} {offset} {len}\n"))
    }

    fn compile_pipeline(
        &mut self,
        pipeline_id: u32,
        entry_name: &str,
        workgroup_size: [u32; 3],
        shader_bytes: &[u8],
    ) -> Result<CompiledPipelineInfo, GpuError> {
        let header = format!(
            "COMPILE {pipeline_id} {} {} {} {} {}\n",
            workgroup_size[0],
            workgroup_size[1],
            workgroup_size[2],
            entry_name.len(),
            shader_bytes.len()
        );
        let mut payload = Vec::with_capacity(entry_name.len() + shader_bytes.len());
        payload.extend_from_slice(entry_name.as_bytes());
        payload.extend_from_slice(shader_bytes);
        let _ = self.send_cmd(&header, &payload)?;
        Ok(CompiledPipelineInfo {
            pipeline_id,
            entry_name: entry_name.to_string(),
            workgroup_size,
        })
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
        self.submit_dispatch_with_textures(queue, pipeline_id, mode, bindings, &[], wait_fences, async_mode)
    }

    fn poll_fence(&mut self, fence: u64) -> Result<AsyncPollStatus<Option<u64>>, GpuError> {
        let resp = self.send_cmd(&format!("POLL {fence}\n"), &[])?;
        if resp.contains("\"done\":true") {
            Ok(AsyncPollStatus::Ready(extract_u64(&resp, "gpu_ns")))
        } else {
            Ok(AsyncPollStatus::Pending)
        }
    }

    fn wait_fence(&mut self, fence: u64) -> Result<Option<u64>, GpuError> {
        let resp = self.send_cmd(&format!("WAIT {fence}\n"), &[])?;
        Ok(extract_u64(&resp, "gpu_ns"))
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
        let mut cmd = format!(
            "COPY {} {} {dst_driver_id} {dst_offset} {src_driver_id} {src_offset} {len} {}",
            queue.0,
            u8::from(async_mode),
            wait_fences.len(),
        );
        for &wf in wait_fences {
            cmd.push_str(&format!(" {wf}"));
        }
        cmd.push('\n');
        let resp = self.send_cmd(&cmd, &[])?;
        let fence = extract_u64(&resp, "fence").ok_or_else(|| {
            GpuError::new(GpuErrorKind::QueueFault, format!("missing fence in `{resp}`"))
        })?;
        let gpu_ns = extract_u64(&resp, "gpu_ns");
        Ok((fence, gpu_ns))
    }

    fn recover_device(&mut self) -> Result<(), GpuError> {
        let _ = self.send_cmd("RECOVER\n", &[])?;
        Ok(())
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
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err(());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|_| ())?;
                        self.pos += 4;
                        let cp = u32::from_str_radix(hex, 16).map_err(|_| ())?;
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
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
        if matches!(self.bytes.get(self.pos), Some(b'.' | b'e' | b'E')) {
            while self.pos < self.bytes.len() {
                match self.bytes[self.pos] {
                    b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-' => self.pos += 1,
                    _ => break,
                }
            }
            return Ok(JsonVal::Other);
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

fn extract_u64(json: &str, key: &str) -> Option<u64> {
    let mut cur = JsonCursor {
        bytes: json.as_bytes(),
        pos: 0,
    };
    let JsonVal::Obj(map) = cur.parse_val().ok()? else {
        return None;
    };
    match map.get(key) {
        Some(JsonVal::Num(n)) => Some(*n),
        _ => None,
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
        _ => return Err(GpuError::new(GpuErrorKind::QueueFault, format!("invalid PROBE backend: {json}"))),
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
