//! Optional Apple Metal Performance Shaders (`MPSMatrixMultiplication`)
//! provider bridge for strided/transposed `f32` GEMM, with a deterministic
//! `f64`-accumulated CPU oracle and honest non-Apple fallback.
//!
//! Keeps `slime-gpu` free of `unsafe` code and extra Cargo dependencies by
//! invoking a small, self-contained Objective-C ARC helper over stdio on macOS.

use crate::error::{GpuError, GpuErrorKind};

/// Stable provider identifier matching the tensor package's explicit MPS route.
pub const MPS_GEMM_PROVIDER_ID: &str = "apple.mps.matrix_multiplication.f32";

/// Caller-selected execution provider for `gemm_f32`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GemmProvider {
    /// Use live `MPSMatrixMultiplication` on macOS when available; otherwise fall
    /// back cleanly to the CPU oracle and report [`GemmProviderUsed::CpuFallback`].
    Auto,
    /// Require live `MPSMatrixMultiplication`; fail closed if unavailable.
    Mps,
    /// Run the deterministic `f64`-accumulated CPU oracle directly.
    Cpu,
}

/// Provider that actually executed a [`gemm_f32_provider`] call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GemmProviderUsed {
    /// Executed on Apple Metal via `MPSMatrixMultiplication`.
    Mps,
    /// Requested `Auto` and fell back to the CPU oracle.
    CpuFallback,
    /// Requested `Cpu` explicitly.
    Cpu,
}

/// Strided/transposed `C = alpha * op(A) * op(B) + beta * C` request in `f32`.
pub struct GemmF32Request<'a> {
    /// Output rows (`op(A)` rows).
    pub m: usize,
    /// Output columns (`op(B)` columns).
    pub n: usize,
    /// Reduction dimension (`op(A)` columns / `op(B)` rows).
    pub k: usize,
    /// Leading dimension (row stride in `f32` elements) of stored `A`.
    pub lda: usize,
    /// Leading dimension (row stride in `f32` elements) of stored `B`.
    pub ldb: usize,
    /// Leading dimension (row stride in `f32` elements) of stored `C`.
    pub ldc: usize,
    /// Whether `A` is stored transposed (`k x m` instead of `m x k`).
    pub trans_a: bool,
    /// Whether `B` is stored transposed (`n x k` instead of `k x n`).
    pub trans_b: bool,
    /// Scalar multiplier applied to `op(A) * op(B)`.
    pub alpha: f32,
    /// Scalar multiplier applied to existing `C`.
    pub beta: f32,
    /// Row-major backing buffer for `A`.
    pub a: &'a [f32],
    /// Row-major backing buffer for `B`.
    pub b: &'a [f32],
    /// Row-major backing buffer for `C` (updated in place within active `m x n` rows).
    pub c: &'a mut [f32],
}

/// Execution provenance returned by [`gemm_f32_provider`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GemmF32Output {
    /// Provider that actually ran the computation.
    pub used_provider: GemmProviderUsed,
    /// Physical Metal device name when `used_provider == GemmProviderUsed::Mps`.
    pub device_name: String,
    /// Hardware GPU elapsed time in nanoseconds when reported by Metal.
    pub gpu_ns: Option<u64>,
    /// Reason `Auto` fell back to CPU, when applicable.
    pub fallback_reason: Option<String>,
}

fn required_span(rows: usize, cols: usize, ld: usize, label: &str) -> Result<usize, GpuError> {
    if rows == 0 || cols == 0 {
        return Ok(0);
    }
    if ld < cols {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            label,
            format!("leading dimension {ld} is smaller than active column count {cols}"),
        ));
    }
    let tail = (rows - 1).checked_mul(ld).ok_or_else(|| {
        GpuError::with_context(GpuErrorKind::Validation, label, "row stride multiplication overflow")
    })?;
    tail.checked_add(cols).ok_or_else(|| {
        GpuError::with_context(GpuErrorKind::Validation, label, "buffer element count overflow")
    })
}

fn check_u32_dim(val: usize, name: &str) -> Result<u32, GpuError> {
    u32::try_from(val).map_err(|_| {
        GpuError::with_context(
            GpuErrorKind::Validation,
            name,
            format!("dimension or stride {val} exceeds u32"),
        )
    })
}

impl GemmF32Request<'_> {
    /// Validate matrix shapes, strides, and backing slice lengths.
    pub fn validate(&self) -> Result<(), GpuError> {
        let _ = check_u32_dim(self.m, "m")?;
        let _ = check_u32_dim(self.n, "n")?;
        let _ = check_u32_dim(self.k, "k")?;
        let _ = check_u32_dim(self.lda, "lda")?;
        let _ = check_u32_dim(self.ldb, "ldb")?;
        let _ = check_u32_dim(self.ldc, "ldc")?;

        let (rows_a, cols_a) = if self.trans_a { (self.k, self.m) } else { (self.m, self.k) };
        let (rows_b, cols_b) = if self.trans_b { (self.n, self.k) } else { (self.k, self.n) };

        let need_a = required_span(rows_a, cols_a, self.lda, "a")?;
        let need_b = required_span(rows_b, cols_b, self.ldb, "b")?;
        let need_c = required_span(self.m, self.n, self.ldc, "c")?;
        if self.a.len() < need_a {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "a",
                format!("buffer too short: need {need_a} f32 elements, got {}", self.a.len()),
            ));
        }
        if self.b.len() < need_b {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "b",
                format!("buffer too short: need {need_b} f32 elements, got {}", self.b.len()),
            ));
        }
        if self.c.len() < need_c {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                "c",
                format!("buffer too short: need {need_c} f32 elements, got {}", self.c.len()),
            ));
        }
        Ok(())
    }
}

/// Deterministic `f64`-accumulated reference oracle matching
/// `packages/tensor/src/ops.slime::gemm_f32` under `PrecisionPolicy::F64Ref`.
pub fn gemm_f32_cpu_oracle(req: &mut GemmF32Request<'_>) -> Result<(), GpuError> {
    req.validate()?;
    let alpha = f64::from(req.alpha);
    let beta = f64::from(req.beta);
    for i in 0..req.m {
        for j in 0..req.n {
            let mut sum = 0.0f64;
            let mut comp = 0.0f64;
            for p in 0..req.k {
                let a_idx = if req.trans_a { p * req.lda + i } else { i * req.lda + p };
                let b_idx = if req.trans_b { j * req.ldb + p } else { p * req.ldb + j };
                let prod = f64::from(req.a[a_idx]) * f64::from(req.b[b_idx]);
                let t = sum + prod;
                if sum.abs() >= prod.abs() {
                    comp += (sum - t) + prod;
                } else {
                    comp += (prod - t) + sum;
                }
                sum = t;
            }
            let c_idx = i * req.ldc + j;
            let prev = if req.beta == 0.0 {
                0.0f64
            } else {
                beta * f64::from(req.c[c_idx])
            };
            req.c[c_idx] = (alpha * (sum + comp) + prev) as f32;
        }
    }
    Ok(())
}

/// Execute `gemm_f32` using the requested provider without silent substitution.
pub fn gemm_f32_provider(
    req: &mut GemmF32Request<'_>,
    provider: GemmProvider,
) -> Result<GemmF32Output, GpuError> {
    req.validate()?;
    match provider {
        GemmProvider::Cpu => {
            gemm_f32_cpu_oracle(req)?;
            Ok(GemmF32Output {
                used_provider: GemmProviderUsed::Cpu,
                device_name: "cpu-oracle-f64-acc".to_owned(),
                gpu_ns: None,
                fallback_reason: None,
            })
        }
        GemmProvider::Mps => {
            if req.m == 0 || req.n == 0 || req.k == 0 {
                if !cfg!(target_os = "macos") {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Unsupported,
                        MPS_GEMM_PROVIDER_ID,
                        "MPSMatrixMultiplication is only available on macOS",
                    ));
                }
                gemm_f32_cpu_oracle(req)?;
                return Ok(GemmF32Output {
                    used_provider: GemmProviderUsed::Mps,
                    device_name: "apple-mps-empty-noop".to_owned(),
                    gpu_ns: Some(0),
                    fallback_reason: None,
                });
            }
            run_mps_platform(req)
        }
        GemmProvider::Auto => {
            if req.m == 0 || req.n == 0 || req.k == 0 {
                gemm_f32_cpu_oracle(req)?;
                return Ok(GemmF32Output {
                    used_provider: GemmProviderUsed::CpuFallback,
                    device_name: "cpu-oracle-f64-acc".to_owned(),
                    gpu_ns: None,
                    fallback_reason: Some("empty dimension handled on CPU without GPU launch".to_owned()),
                });
            }
            match run_mps_platform(req) {
                Ok(out) => Ok(out),
                Err(err) => {
                    gemm_f32_cpu_oracle(req)?;
                    Ok(GemmF32Output {
                        used_provider: GemmProviderUsed::CpuFallback,
                        device_name: "cpu-oracle-f64-acc".to_owned(),
                        gpu_ns: None,
                        fallback_reason: Some(err.to_string()),
                    })
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn run_mps_platform(_req: &mut GemmF32Request<'_>) -> Result<GemmF32Output, GpuError> {
    Err(GpuError::with_context(
        GpuErrorKind::Unsupported,
        MPS_GEMM_PROVIDER_ID,
        "MPSMatrixMultiplication is only available on macOS",
    ))
}

#[cfg(target_os = "macos")]
fn run_mps_platform(req: &mut GemmF32Request<'_>) -> Result<GemmF32Output, GpuError> {
    use std::io::{Read as _, Write as _};
    use std::process::{Command, Stdio};

    let helper = macos_mps::ensure_mps_helper()?;
    let (rows_a, cols_a) = if req.trans_a { (req.k, req.m) } else { (req.m, req.k) };
    let (rows_b, cols_b) = if req.trans_b { (req.n, req.k) } else { (req.k, req.n) };

    let a_full = rows_a.checked_mul(req.lda).ok_or_else(|| {
        GpuError::with_context(GpuErrorKind::Validation, "a", "padded matrix size overflow")
    })?;
    let b_full = rows_b.checked_mul(req.ldb).ok_or_else(|| {
        GpuError::with_context(GpuErrorKind::Validation, "b", "padded matrix size overflow")
    })?;
    let c_full = req.m.checked_mul(req.ldc).ok_or_else(|| {
        GpuError::with_context(GpuErrorKind::Validation, "c", "padded matrix size overflow")
    })?;

    let mut payload = Vec::with_capacity(36 + (a_full + b_full + c_full) * 4);
    payload.extend_from_slice(&(req.m as u32).to_le_bytes());
    payload.extend_from_slice(&(req.n as u32).to_le_bytes());
    payload.extend_from_slice(&(req.k as u32).to_le_bytes());
    payload.extend_from_slice(&(req.lda as u32).to_le_bytes());
    payload.extend_from_slice(&(req.ldb as u32).to_le_bytes());
    payload.extend_from_slice(&(req.ldc as u32).to_le_bytes());
    payload.extend_from_slice(&[u8::from(req.trans_a), u8::from(req.trans_b), 0, 0]);
    payload.extend_from_slice(&req.alpha.to_le_bytes());
    payload.extend_from_slice(&req.beta.to_le_bytes());

    let push_padded = |dst: &mut Vec<u8>, src: &[f32], rows: usize, cols: usize, ld: usize| {
        for r in 0..rows {
            let base = r * ld;
            for c in 0..cols {
                dst.extend_from_slice(&src[base + c].to_le_bytes());
            }
            if ld > cols {
                dst.resize(dst.len() + (ld - cols) * 4, 0);
            }
        }
    };
    push_padded(&mut payload, req.a, rows_a, cols_a, req.lda);
    push_padded(&mut payload, req.b, rows_b, cols_b, req.ldb);
    if req.beta == 0.0 {
        payload.resize(payload.len() + c_full * 4, 0);
    } else {
        push_padded(&mut payload, req.c, req.m, req.n, req.ldc);
    }

    let mut child = Command::new(helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            GpuError::with_context(
                GpuErrorKind::Unsupported,
                MPS_GEMM_PROVIDER_ID,
                format!("failed to spawn MPS helper: {e}"),
            )
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&payload).map_err(|e| {
            GpuError::with_context(
                GpuErrorKind::QueueFault,
                MPS_GEMM_PROVIDER_ID,
                format!("failed writing MPS request: {e}"),
            )
        })?;
    }
    let mut resp = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout.read_to_end(&mut resp).map_err(|e| {
            GpuError::with_context(
                GpuErrorKind::QueueFault,
                MPS_GEMM_PROVIDER_ID,
                format!("failed reading MPS response: {e}"),
            )
        })?;
    }
    let output = child.wait_with_output().map_err(|e| {
        GpuError::with_context(
            GpuErrorKind::QueueFault,
            MPS_GEMM_PROVIDER_ID,
            format!("failed waiting on MPS helper: {e}"),
        )
    })?;
    if resp.len() < 16 {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(GpuError::with_context(
            GpuErrorKind::QueueFault,
            MPS_GEMM_PROVIDER_ID,
            format!("short MPS response ({} bytes): {stderr}", resp.len()),
        ));
    }
    let status = u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]]);
    let name_len = u32::from_le_bytes([resp[4], resp[5], resp[6], resp[7]]) as usize;
    let gpu_ns = u64::from_le_bytes([
        resp[8], resp[9], resp[10], resp[11], resp[12], resp[13], resp[14], resp[15],
    ]);
    let after_name = 16usize.checked_add(name_len).ok_or_else(|| {
        GpuError::with_context(GpuErrorKind::QueueFault, MPS_GEMM_PROVIDER_ID, "invalid device name length")
    })?;
    if resp.len() < after_name {
        return Err(GpuError::with_context(
            GpuErrorKind::QueueFault,
            MPS_GEMM_PROVIDER_ID,
            "truncated MPS device name",
        ));
    }
    let device_name = String::from_utf8_lossy(&resp[16..after_name]).into_owned();
    if status != 0 {
        let kind = match status {
            1 => GpuErrorKind::Unsupported,
            2 => GpuErrorKind::Validation,
            _ => GpuErrorKind::QueueFault,
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(GpuError::with_context(
            kind,
            MPS_GEMM_PROVIDER_ID,
            format!("MPS helper failed (status {status}): {}", stderr.trim()),
        ));
    }
    let out_bytes = &resp[after_name..];
    let want_bytes = c_full.checked_mul(4).ok_or_else(|| {
        GpuError::with_context(GpuErrorKind::QueueFault, MPS_GEMM_PROVIDER_ID, "output byte length overflow")
    })?;
    if out_bytes.len() != want_bytes {
        return Err(GpuError::with_context(
            GpuErrorKind::QueueFault,
            MPS_GEMM_PROVIDER_ID,
            format!("MPS output length mismatch: expected {want_bytes} bytes, got {}", out_bytes.len()),
        ));
    }
    for r in 0..req.m {
        let base = r * req.ldc;
        for c in 0..req.n {
            let off = (base + c) * 4;
            req.c[base + c] = f32::from_le_bytes([
                out_bytes[off],
                out_bytes[off + 1],
                out_bytes[off + 2],
                out_bytes[off + 3],
            ]);
        }
    }
    Ok(GemmF32Output {
        used_provider: GemmProviderUsed::Mps,
        device_name,
        gpu_ns: Some(gpu_ns),
        fallback_reason: None,
    })
}

#[cfg(target_os = "macos")]
mod macos_mps {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::OnceLock;

    use crate::error::{GpuError, GpuErrorKind};
    use crate::hash::sha256_hex;

    use super::MPS_GEMM_PROVIDER_ID;

    const MPS_GEMM_OBJC_MAIN: &str = r#"#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <MetalPerformanceShaders/MetalPerformanceShaders.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int read_all(void *dst, size_t n) {
    uint8_t *p = (uint8_t *)dst;
    size_t got = 0;
    while (got < n) {
        size_t r = fread(p + got, 1, n - got, stdin);
        if (r == 0) {
            return 0;
        }
        got += r;
    }
    return 1;
}

static void write_hdr(uint32_t status, const char *name, uint64_t gpu_ns) {
    uint32_t name_len = name ? (uint32_t)strlen(name) : 0u;
    fwrite(&status, 4, 1, stdout);
    fwrite(&name_len, 4, 1, stdout);
    fwrite(&gpu_ns, 8, 1, stdout);
    if (name_len > 0u) {
        fwrite(name, 1, name_len, stdout);
    }
}

int main(void) {
    @autoreleasepool {
        uint8_t hdr[36];
        if (!read_all(hdr, sizeof(hdr))) {
            fprintf(stderr, "short request header\n");
            write_hdr(2u, "", 0u);
            return 2;
        }
        uint32_t m = 0, n = 0, k = 0, lda = 0, ldb = 0, ldc = 0;
        memcpy(&m, hdr + 0, 4);
        memcpy(&n, hdr + 4, 4);
        memcpy(&k, hdr + 8, 4);
        memcpy(&lda, hdr + 12, 4);
        memcpy(&ldb, hdr + 16, 4);
        memcpy(&ldc, hdr + 20, 4);
        uint8_t trans_a = hdr[24];
        uint8_t trans_b = hdr[25];
        float alpha = 0.0f, beta = 0.0f;
        memcpy(&alpha, hdr + 28, 4);
        memcpy(&beta, hdr + 32, 4);
        if (m == 0u || n == 0u || k == 0u) {
            fprintf(stderr, "empty matrix dimension\n");
            write_hdr(2u, "", 0u);
            return 2;
        }
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev || !MPSSupportsMTLDevice(dev)) {
            fprintf(stderr, "Metal MPS device unavailable\n");
            write_hdr(1u, "", 0u);
            return 1;
        }
        const char *dev_name = [[dev name] UTF8String];
        NSUInteger rows_a = trans_a ? (NSUInteger)k : (NSUInteger)m;
        NSUInteger cols_a = trans_a ? (NSUInteger)m : (NSUInteger)k;
        NSUInteger rows_b = trans_b ? (NSUInteger)n : (NSUInteger)k;
        NSUInteger cols_b = trans_b ? (NSUInteger)k : (NSUInteger)n;
        NSUInteger bytes_a = rows_a * (NSUInteger)lda * sizeof(float);
        NSUInteger bytes_b = rows_b * (NSUInteger)ldb * sizeof(float);
        NSUInteger bytes_c = (NSUInteger)m * (NSUInteger)ldc * sizeof(float);

        id<MTLBuffer> buf_a = [dev newBufferWithLength:bytes_a options:MTLResourceStorageModeShared];
        id<MTLBuffer> buf_b = [dev newBufferWithLength:bytes_b options:MTLResourceStorageModeShared];
        id<MTLBuffer> buf_c = [dev newBufferWithLength:bytes_c options:MTLResourceStorageModeShared];
        if (!buf_a || !buf_b || !buf_c) {
            fprintf(stderr, "Metal buffer allocation failed\n");
            write_hdr(3u, dev_name, 0u);
            return 3;
        }
        if (!read_all([buf_a contents], bytes_a) ||
            !read_all([buf_b contents], bytes_b) ||
            !read_all([buf_c contents], bytes_c)) {
            fprintf(stderr, "short matrix payload\n");
            write_hdr(2u, dev_name, 0u);
            return 2;
        }
        MPSMatrixDescriptor *da = [MPSMatrixDescriptor matrixDescriptorWithRows:rows_a
                                                                        columns:cols_a
                                                                       rowBytes:(NSUInteger)lda * sizeof(float)
                                                                       dataType:MPSDataTypeFloat32];
        MPSMatrixDescriptor *db = [MPSMatrixDescriptor matrixDescriptorWithRows:rows_b
                                                                        columns:cols_b
                                                                       rowBytes:(NSUInteger)ldb * sizeof(float)
                                                                       dataType:MPSDataTypeFloat32];
        MPSMatrixDescriptor *dc = [MPSMatrixDescriptor matrixDescriptorWithRows:(NSUInteger)m
                                                                        columns:(NSUInteger)n
                                                                       rowBytes:(NSUInteger)ldc * sizeof(float)
                                                                       dataType:MPSDataTypeFloat32];
        MPSMatrix *ma = [[MPSMatrix alloc] initWithBuffer:buf_a descriptor:da];
        MPSMatrix *mb = [[MPSMatrix alloc] initWithBuffer:buf_b descriptor:db];
        MPSMatrix *mc = [[MPSMatrix alloc] initWithBuffer:buf_c descriptor:dc];
        MPSMatrixMultiplication *mm = [[MPSMatrixMultiplication alloc] initWithDevice:dev
                                                                        transposeLeft:(trans_a != 0)
                                                                       transposeRight:(trans_b != 0)
                                                                           resultRows:(NSUInteger)m
                                                                        resultColumns:(NSUInteger)n
                                                                      interiorColumns:(NSUInteger)k
                                                                                alpha:(double)alpha
                                                                                 beta:(double)beta];
        id<MTLCommandQueue> queue = [dev newCommandQueue];
        if (!queue || !mm) {
            fprintf(stderr, "MPS kernel or command queue creation failed\n");
            write_hdr(3u, dev_name, 0u);
            return 3;
        }
        id<MTLCommandBuffer> cb = [queue commandBuffer];
        [mm encodeToCommandBuffer:cb leftMatrix:ma rightMatrix:mb resultMatrix:mc];
        [cb commit];
        [cb waitUntilCompleted];
        if (cb.status != MTLCommandBufferStatusCompleted) {
            fprintf(stderr, "MPS command buffer failed: status=%ld\n", (long)cb.status);
            write_hdr(3u, dev_name, 0u);
            return 3;
        }
        double dur = cb.GPUEndTime - cb.GPUStartTime;
        uint64_t gpu_ns = dur > 0.0 ? (uint64_t)(dur * 1.0e9) : 0u;
        write_hdr(0u, dev_name, gpu_ns);
        fwrite([buf_c contents], 1, bytes_c, stdout);
        fflush(stdout);
        return 0;
    }
}
"#;

    pub(super) fn ensure_mps_helper() -> Result<PathBuf, GpuError> {
        static BIN: OnceLock<Result<PathBuf, String>> = OnceLock::new();
        let res = BIN.get_or_init(|| {
            let digest = &sha256_hex(MPS_GEMM_OBJC_MAIN.as_bytes())[..16];
            let dir = std::env::temp_dir().join("slime_mps_gemm");
            fs::create_dir_all(&dir).map_err(|e| format!("create helper dir: {e}"))?;
            let bin = dir.join(format!("mps_gemm_{digest}"));
            if bin.is_file() {
                return Ok(bin);
            }
            let pid = std::process::id();
            let src = dir.join(format!("mps_gemm_{digest}_{pid}.m"));
            let tmp_bin = dir.join(format!("mps_gemm_{digest}_{pid}.tmp"));
            fs::write(&src, MPS_GEMM_OBJC_MAIN).map_err(|e| format!("write helper source: {e}"))?;
            let status = Command::new("xcrun")
                .args([
                    "clang",
                    "-fobjc-arc",
                    "-O2",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                ])
                .arg(&src)
                .args([
                    "-framework",
                    "Foundation",
                    "-framework",
                    "Metal",
                    "-framework",
                    "MetalPerformanceShaders",
                    "-o",
                ])
                .arg(&tmp_bin)
                .output()
                .map_err(|e| format!("spawn xcrun clang: {e}"))?;
            let _ = fs::remove_file(&src);
            if !status.status.success() {
                let _ = fs::remove_file(&tmp_bin);
                return Err(format!(
                    "compile MPS helper failed: {}",
                    String::from_utf8_lossy(&status.stderr).trim()
                ));
            }
            fs::rename(&tmp_bin, &bin).map_err(|e| format!("publish MPS helper: {e}"))?;
            Ok(bin)
        });
        match res {
            Ok(path) => Ok(path.clone()),
            Err(msg) => Err(GpuError::with_context(
                GpuErrorKind::Unsupported,
                MPS_GEMM_PROVIDER_ID,
                msg.clone(),
            )),
        }
    }
}
