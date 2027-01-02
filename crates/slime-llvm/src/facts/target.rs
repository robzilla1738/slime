//! Target triple datalayout, `--target-cpu` tuning, and resolved CPU feature detection.
//!
//! Never relaxes checked integer overflow or IEEE-754 floating-point semantics:
//! only selects legal hardware instruction sets and canonical ABI datalayouts.

use std::sync::OnceLock;

use crate::emit::{CodegenError, Target};

/// Explicit native CPU tuning tier for LLVM code generation and C compilation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TargetCpu {
    #[default]
    Generic,
    Sse2,
    X86_64V3,
    Avx512,
    Neon,
    Sve,
    Rvv,
    AppleM1,
    Native,
}

impl TargetCpu {
    pub fn parse(raw: &str) -> Result<Self, CodegenError> {
        match raw {
            "generic" => Ok(Self::Generic),
            "sse2" => Ok(Self::Sse2),
            "x86-64-v3" | "avx2" => Ok(Self::X86_64V3),
            "x86-64-v4" | "avx512" | "avx512f" => Ok(Self::Avx512),
            "neon" => Ok(Self::Neon),
            "sve" => Ok(Self::Sve),
            "rvv" => Ok(Self::Rvv),
            "apple-m1" => Ok(Self::AppleM1),
            "native" => Ok(Self::Native),
            other => Err(CodegenError::new(format!(
                "unknown target CPU `{other}` (expected generic|sse2|x86-64-v3|avx512|neon|sve|rvv|apple-m1|native)"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Sse2 => "sse2",
            Self::X86_64V3 => "x86-64-v3",
            Self::Avx512 => "x86-64-v4",
            Self::Neon => "neon",
            Self::Sve => "sve",
            Self::Rvv => "rvv",
            Self::AppleM1 => "apple-m1",
            Self::Native => "native",
        }
    }

    /// Returns the Clang `-march=` / `-mcpu=` flag matching `self` for `triple`,
    /// or `None` when baseline target defaults apply.
    pub fn clang_flag(self, triple: &str) -> Option<String> {
        let is_x86 = triple.starts_with("x86_64-") || triple.starts_with("i686-");
        let is_apple_arm = triple.starts_with("arm64-apple-") || triple.starts_with("aarch64-apple-");
        match self {
            Self::Generic => None,
            Self::Sse2 => Some("-march=x86-64".to_owned()),
            Self::X86_64V3 => Some("-march=x86-64-v3".to_owned()),
            Self::Avx512 => Some("-march=x86-64-v4".to_owned()),
            Self::Neon if is_apple_arm => Some("-mcpu=apple-m1".to_owned()),
            Self::Neon => Some("-march=armv8-a+simd".to_owned()),
            Self::Sve => Some("-march=armv8-a+sve".to_owned()),
            Self::Rvv => Some("-march=rv64gcv".to_owned()),
            Self::AppleM1 => Some("-mcpu=apple-m1".to_owned()),
            Self::Native if is_x86 => Some("-march=native".to_owned()),
            Self::Native => Some("-mcpu=native".to_owned()),
        }
    }

    /// Checks whether `self` is valid for a native target triple.
    pub fn validate_for_triple(self, triple: &str) -> Result<(), CodegenError> {
        let is_x86 = triple.starts_with("x86_64-") || triple.starts_with("i686-");
        let is_arm64 = triple.starts_with("arm64-") || triple.starts_with("aarch64-");
        let is_riscv64 = triple.starts_with("riscv64");
        match self {
            Self::Sse2 | Self::X86_64V3 | Self::Avx512 if !is_x86 => {
                Err(CodegenError::new(format!(
                    "--target-cpu {} is only supported on x86-64 triples (got `{triple}`)",
                    self.as_str()
                )))
            }
            Self::Neon | Self::Sve | Self::AppleM1 if !is_arm64 => {
                Err(CodegenError::new(format!(
                    "--target-cpu {} is only supported on ARM64 triples (got `{triple}`)",
                    self.as_str()
                )))
            }
            Self::Rvv if !is_riscv64 => Err(CodegenError::new(format!(
                "--target-cpu rvv is only supported on RISC-V 64 triples (got `{triple}`)"
            ))),
            _ => Ok(()),
        }
    }
}

/// Concrete CPU model and feature mask reported by the active Clang/LLVM driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCpu {
    pub requested: String,
    pub cpu: String,
    pub features: Vec<String>,
}

impl ResolvedCpu {
    pub fn with_features(
        requested: impl Into<String>,
        cpu: impl Into<String>,
        features: Vec<String>,
    ) -> Self {
        Self {
            requested: requested.into(),
            cpu: cpu.into(),
            features,
        }
    }

    /// Explicit scalar-only profile for fallback testing and targets without SIMD.
    pub fn scalar_only(triple: &str) -> Self {
        Self {
            requested: "scalar-only".to_owned(),
            cpu: default_cpu_name(triple).to_owned(),
            features: vec![
                "-avx512f".to_owned(),
                "-avx512dq".to_owned(),
                "-avx512bw".to_owned(),
                "-avx512vl".to_owned(),
                "-avx2".to_owned(),
                "-sse4.2".to_owned(),
                "-sse2".to_owned(),
                "-sse".to_owned(),
                "-neon".to_owned(),
                "-sve".to_owned(),
                "-v".to_owned(),
                "-simd128".to_owned(),
                "-fma".to_owned(),
            ],
        }
    }

    pub fn llvm_features_attr(&self) -> String {
        self.features.join(",")
    }

    /// Returns true if `name` is explicitly enabled and not subsequently disabled.
    pub fn has_feature(&self, name: &str) -> bool {
        self.feature_enabled(name, false)
    }

    fn feature_enabled(&self, name: &str, default: bool) -> bool {
        let mut enabled = default;
        for entry in &self.features {
            if let Some(feat) = entry.strip_prefix('+') {
                if feat == name {
                    enabled = true;
                }
            } else if let Some(feat) = entry.strip_prefix('-') {
                if feat == name {
                    enabled = false;
                }
            }
        }
        enabled
    }

    pub fn supports_fma(&self) -> bool {
        self.has_feature("fma")
    }

    pub fn supports_sse2(&self, triple: &str) -> bool {
        (triple.starts_with("x86_64-") && self.feature_enabled("sse2", true))
            || (triple.starts_with("i686-") && self.has_feature("sse2"))
    }

    pub fn supports_avx2(&self, triple: &str) -> bool {
        (triple.starts_with("x86_64-") || triple.starts_with("i686-")) && self.has_feature("avx2")
    }

    pub fn supports_avx512(&self, triple: &str) -> bool {
        (triple.starts_with("x86_64-") || triple.starts_with("i686-"))
            && self.has_feature("avx512f")
    }

    pub fn supports_neon(&self, triple: &str) -> bool {
        (triple.starts_with("aarch64-") || triple.starts_with("arm64-"))
            && self.feature_enabled("neon", true)
    }

    pub fn supports_sve(&self, triple: &str) -> bool {
        (triple.starts_with("aarch64-") || triple.starts_with("arm64-")) && self.has_feature("sve")
    }

    pub fn supports_rvv(&self, triple: &str) -> bool {
        triple.starts_with("riscv64") && self.has_feature("v")
    }

    pub fn supports_wasm_simd128(&self, triple: &str) -> bool {
        triple.starts_with("wasm32") && self.has_feature("simd128")
    }

    /// Canonical name of the widest legal SIMD ISA tier for `triple`.
    pub fn isa_tier_name(&self, triple: &str) -> &'static str {
        if self.supports_avx512(triple) {
            "avx512f"
        } else if self.supports_avx2(triple) {
            "avx2"
        } else if self.supports_sse2(triple) {
            "sse2"
        } else if self.supports_sve(triple) {
            "sve"
        } else if self.supports_neon(triple) {
            "neon"
        } else if self.supports_rvv(triple) {
            "rvv"
        } else if self.supports_wasm_simd128(triple) {
            "wasm_simd128"
        } else {
            "scalar"
        }
    }

    /// Widest legal SIMD register width in bits for `triple` under these features,
    /// or `0` when the target must execute strictly scalar loops.
    pub fn simd_width_bits(&self, triple: &str) -> u32 {
        self.legal_vector_widths_bits(triple).into_iter().max().unwrap_or(0)
    }

    /// Ascending list of legal SIMD widths (in bits) supported on `triple`.
    /// Each width is gated on its own architectural feature so e.g.
    /// `+avx512f,-avx2` never advertises 256-bit AVX2.
    pub fn legal_vector_widths_bits(&self, triple: &str) -> Vec<u32> {
        let mut widths = Vec::new();
        if triple.starts_with("x86_64-") {
            if self.feature_enabled("sse2", true) {
                widths.push(128);
            }
            if self.has_feature("avx2") {
                widths.push(256);
            }
            if self.has_feature("avx512f") {
                widths.push(512);
            }
        } else if triple.starts_with("i686-") {
            if self.has_feature("sse2") {
                widths.push(128);
            }
            if self.has_feature("avx2") {
                widths.push(256);
            }
            if self.has_feature("avx512f") {
                widths.push(512);
            }
        } else if triple.starts_with("aarch64-") || triple.starts_with("arm64-") {
            if self.feature_enabled("neon", true) {
                widths.push(128);
            }
        } else if triple.starts_with("wasm32") && self.has_feature("simd128") {
            widths.push(128);
        }
        widths
    }

    pub fn supports_width_bits(&self, triple: &str, width_bits: u32) -> bool {
        width_bits == 0 || self.legal_vector_widths_bits(triple).contains(&width_bits)
    }

    /// Chooses the widest legal power-of-two lane count for an element of `elem_bits`,
    /// clamped by `max_lanes` when supplied. Returns `1` for scalar fallback.
    pub fn select_vector_lanes(&self, triple: &str, elem_bits: u32, max_lanes: Option<u32>) -> u32 {
        if elem_bits == 0 {
            return 1;
        }
        let max_bits = self.simd_width_bits(triple);
        let avail = max_bits / elem_bits;
        if avail < 2 {
            return 1;
        }
        let capped = max_lanes.map_or(avail, |req| avail.min(req.max(1)));
        if capped < 2 {
            1
        } else {
            1u32 << (31 - capped.leading_zeros())
        }
    }
}

/// Canonical LLVM datalayout string for supported triples.
///
/// Emitting this explicitly prevents `clang -x ir` from parsing Slime IR under
/// LLVM's generic fallback layout (which downgrades `i64` alignment to `4`).
pub fn canonical_datalayout(target: Target, triple: &str) -> Option<&'static str> {
    if target == Target::Wasm32 {
        return crate::targets::lookup_target("wasm32-unknown-unknown").map(|d| d.data_layout);
    }
    if triple.is_empty() {
        return None;
    }
    if let Some(desc) = crate::targets::lookup_target(triple).filter(|d| d.tier.is_enabled()) {
        return Some(desc.data_layout);
    }
    // Preserve layout lookup for unregistered vendor/OS-versioned triples (e.g. arm64-apple-macosx14.0),
    // but return None for distinct ABIs (x32, ILP32, Emscripten) and unsupported OS/arch pairs.
    let abi = triple.rsplit('-').next().unwrap_or("");
    if abi.ends_with("x32") || abi.contains("ilp32") || triple.contains("emscripten") {
        return None;
    }
    let canonical = match crate::targets::canonical_arch_os_env(triple) {
        ("aarch64", "darwin" | "ios", "apple") => "arm64-apple-darwin",
        ("aarch64", "linux" | "android" | "freebsd", "gnu" | "musl" | "android" | "freebsd" | "") => {
            "aarch64-unknown-linux-gnu"
        }
        ("aarch64", "windows", "msvc" | "gnu") => "aarch64-pc-windows-msvc",
        ("x86_64", "darwin", "apple") => "x86_64-apple-darwin",
        ("x86_64", "windows", "msvc" | "gnu") => "x86_64-pc-windows-msvc",
        ("x86_64", "linux" | "android" | "freebsd", "gnu" | "musl" | "android" | "freebsd" | "") => {
            "x86_64-unknown-linux-gnu"
        }
        (
            "riscv64",
            "linux" | "android" | "freebsd" | "none",
            "gnu" | "musl" | "android" | "freebsd" | "elf" | "",
        ) => "riscv64-unknown-linux-gnu",
        (
            "riscv32",
            "linux" | "android" | "freebsd" | "none",
            "gnu" | "musl" | "android" | "freebsd" | "elf" | "",
        )
        | ("riscv32", "", "elf") => "riscv32-unknown-linux-gnu",
        (
            "arm32" | "thumb",
            "linux" | "android" | "freebsd" | "none",
            "gnu" | "musl" | "android" | "freebsd" | "eabi" | "eabihf" | "elf" | "",
        )
        | ("arm32" | "thumb", "", "eabi" | "eabihf") => "armv7-unknown-linux-gnueabihf",
        ("wasm32", "" | "wasi", "unknown" | "wasip1" | "wasip2" | "") => "wasm32-unknown-unknown",
        ("wasm64", "" | "wasi", "unknown" | "wasip1" | "wasip2" | "") => "wasm64-unknown-unknown",
        _ => return None,
    };
    crate::targets::lookup_target(canonical).map(|d| d.data_layout)
}

/// Probes Clang's emitted LLVM IR once for the exact `"target-cpu"` and
/// `"target-features"` attributes so Slime bodies match `link_c_entries`
/// bit-for-bit without `conflicting target features` inline barriers.
fn probe_clang_target(triple: &str, cpu_flag: Option<&str>, simd128: bool) -> (String, Vec<String>) {
    use std::io::Write;
    use std::process::Stdio;

    let Ok(mut cmd) = crate::compiler::command("clang") else {
        // This optional probe cannot emit an artifact. The driver reports
        // the configuration error before compiling or linking anything.
        return (default_cpu_name(triple).to_owned(), Vec::new());
    };
    cmd.args(["-target", triple]);
    if let Some(flag) = cpu_flag {
        cmd.arg(flag);
    }
    if simd128 && triple.starts_with("wasm32") {
        cmd.arg("-msimd128");
    }
    cmd.args(["-S", "-emit-llvm", "-x", "c", "-", "-o", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return (default_cpu_name(triple).to_owned(), Vec::new());
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"void __slime_probe(void) {}\n");
    }
    let Ok(output) = child.wait_with_output() else {
        return (default_cpu_name(triple).to_owned(), Vec::new());
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut cpu = None;
    let mut features = Vec::new();
    for line in text.lines() {
        if !line.starts_with("attributes #0 ") {
            continue;
        }
        if let Some(val) = extract_ir_attr(line, "\"target-cpu\"=\"") {
            cpu = Some(val.to_owned());
        }
        if let Some(val) = extract_ir_attr(line, "\"target-features\"=\"") {
            features = val
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }
        break;
    }
    let cpu = cpu.unwrap_or_else(|| default_cpu_name(triple).to_owned());
    (cpu, features)
}

fn extract_ir_attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(key)? + key.len();
    let end = line[start..].find('"')? + start;
    Some(&line[start..end])
}

fn default_cpu_name(triple: &str) -> &'static str {
    if triple.starts_with("wasm32") {
        "generic"
    } else if triple.starts_with("arm64-apple-") || triple.starts_with("aarch64-apple-") {
        "apple-m1"
    } else if triple.starts_with("aarch64-") {
        "generic"
    } else if triple.starts_with("riscv64") {
        "generic-rv64"
    } else {
        "x86-64"
    }
}

/// Resolves the concrete target CPU and feature mask for codegen and provenance.
pub fn resolve_target_cpu(
    target: Target,
    requested: TargetCpu,
    triple: &str,
    simd128: bool,
) -> ResolvedCpu {
    if target == Target::Wasm32 {
        static WASM_BASE: OnceLock<(String, Vec<String>)> = OnceLock::new();
        static WASM_SIMD: OnceLock<(String, Vec<String>)> = OnceLock::new();
        let slot = if simd128 { &WASM_SIMD } else { &WASM_BASE };
        let (cpu, features) = slot.get_or_init(|| probe_clang_target("wasm32-unknown-unknown", Some("-mcpu=generic"), simd128));
        return ResolvedCpu {
            requested: if simd128 { "generic+simd128" } else { "generic" }.to_owned(),
            cpu: cpu.clone(),
            features: features.clone(),
        };
    }

    // Cache the common host native probe to keep repeated builds fast.
    if requested == TargetCpu::Native {
        static NATIVE_CACHE: OnceLock<(String, String, Vec<String>)> = OnceLock::new();
        if let Some((cached_triple, cpu, features)) = NATIVE_CACHE.get() {
            if cached_triple == triple {
                return ResolvedCpu {
                    requested: requested.as_str().to_owned(),
                    cpu: cpu.clone(),
                    features: features.clone(),
                };
            }
        }
        let flag = requested.clang_flag(triple);
        let (cpu, features) = probe_clang_target(triple, flag.as_deref(), false);
        let _ = NATIVE_CACHE.set((triple.to_owned(), cpu.clone(), features.clone()));
        return ResolvedCpu {
            requested: requested.as_str().to_owned(),
            cpu,
            features,
        };
    }

    let flag = requested.clang_flag(triple);
    let (cpu, features) = probe_clang_target(triple, flag.as_deref(), false);
    ResolvedCpu {
        requested: requested.as_str().to_owned(),
        cpu,
        features,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::{lookup_target, validate_link_mode, LinkMode};

    #[test]
    fn canonical_datalayout_covers_tier2_tier3_and_bare_triples() {
        let cases = [
            ("x86_64-unknown-freebsd", "x86_64-unknown-freebsd"),
            ("x86_64-unknown-freebsd15.0", "x86_64-unknown-freebsd"),
            ("aarch64-unknown-freebsd", "aarch64-unknown-freebsd"),
            ("aarch64-unknown-freebsd14.0", "aarch64-unknown-freebsd"),
            ("armv7-unknown-freebsd-eabihf", "armv7-unknown-linux-gnueabihf"),
            ("x86_64-linux-android", "x86_64-linux-android"),
            ("x86_64-linux-android24", "x86_64-linux-android"),
            ("aarch64-linux-android", "aarch64-linux-android"),
            ("aarch64-linux-android35", "aarch64-linux-android"),
            ("armv7-linux-androideabi", "armv7-linux-androideabi"),
            ("armv7a-linux-androideabi24", "armv7-linux-androideabi"),
            ("riscv32-unknown-linux-gnu", "riscv32-unknown-linux-gnu"),
            ("riscv32-unknown-linux-musl", "riscv32-unknown-linux-gnu"),
            ("riscv32-unknown-none-elf", "riscv32-unknown-none-elf"),
            ("riscv32-unknown-elf", "riscv32-unknown-none-elf"),
            ("armv7-unknown-linux-gnueabihf", "armv7-unknown-linux-gnueabihf"),
            ("armv7-unknown-linux-musleabihf", "armv7-unknown-linux-musleabihf"),
            ("armv7-unknown-unknown-eabi", "armv7-unknown-linux-gnueabihf"),
            ("thumbv7em-none-eabihf", "thumbv7em-none-eabihf"),
            ("thumbv7em-unknown-eabi", "thumbv7em-none-eabihf"),
            ("thumbv7m-none-eabi", "thumbv6m-none-eabi"),
            ("thumbv6m-none-eabi", "thumbv6m-none-eabi"),
            ("wasm64-unknown-unknown", "wasm64-unknown-unknown"),
            ("wasm64-unknown-wasip1", "wasm64-unknown-unknown"),
            ("wasm64-unknown-wasip2", "wasm64-unknown-unknown"),
            ("wasm64-wasi", "wasm64-unknown-unknown"),
        ];
        for (triple, canonical_id) in cases {
            let expected = lookup_target(canonical_id)
                .expect("registered canonical target")
                .data_layout;
            assert_eq!(
                canonical_datalayout(Target::Native, triple),
                Some(expected),
                "unexpected datalayout for {triple}"
            );
        }
        // Verify link-mode rules stay intact for Tier 2/3 descriptors.
        let freebsd = lookup_target("x86_64-unknown-freebsd").expect("freebsd");
        assert!(validate_link_mode(freebsd, LinkMode::Dynamic).is_ok());
        assert!(validate_link_mode(freebsd, LinkMode::Static).is_ok());
        let android = lookup_target("aarch64-linux-android").expect("android");
        assert!(validate_link_mode(android, LinkMode::Dynamic).is_ok());
        assert!(validate_link_mode(android, LinkMode::Static).is_err());
        let thumb = lookup_target("thumbv7em-none-eabihf").expect("thumb");
        assert!(validate_link_mode(thumb, LinkMode::Static).is_ok());
        assert!(validate_link_mode(thumb, LinkMode::Dynamic).is_err());
        let wasm64 = lookup_target("wasm64-unknown-unknown").expect("wasm64");
        assert!(validate_link_mode(wasm64, LinkMode::Static).is_ok());
        assert!(validate_link_mode(wasm64, LinkMode::Dynamic).is_err());
    }
}
