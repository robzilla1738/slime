//! Target descriptors, support tiers, `usize` width rules, cross-target
//! diagnostics, and reproducible build flag helpers.

pub mod diagnostics;
pub mod repro;

use std::fmt::Write as _;

use crate::emit::CodegenError;

pub use diagnostics::{
    format_missing_toolchain_error, validate_capabilities, validate_link_mode,
    CrossTargetDiagnostic, RequestedCapabilities,
};
pub use repro::{
    check_path_leak, repro_c_flags, repro_link_flags, sanitize_env_for_repro,
    REPRO_SOURCE_PREFIX,
};

pub const XTENSA_BACKEND_PLAN_DOC: &str =
    "docs/v0.1.0/evidence/orders/P08/xtensa-backend-plan.md";
pub const USIZE_WIDTH_RULE_DOC: &str =
    "docs/v0.1.0/evidence/orders/P08/usize-width-rule.md";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SupportTier {
    /// Fully supported primary host/target with automated build + runtime proof.
    Tier1,
    /// Cross-compiled and conformance-tested; secondary platform or emulator proof.
    Tier2,
    /// Descriptor, data layout, and diagnostics shipped; requires target SDK or hardware.
    Tier3,
    /// Explicit written backend plan shipped; codegen not yet enabled.
    Planned,
}

impl SupportTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tier1 => "tier1",
            Self::Tier2 => "tier2",
            Self::Tier3 => "tier3",
            Self::Planned => "planned",
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Planned)
    }

    pub const fn requires_real_hardware_proof(self) -> bool {
        matches!(self, Self::Tier1 | Self::Tier2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arch {
    X86_64,
    Aarch64,
    Riscv64,
    Riscv32,
    Arm32,
    Thumb,
    Wasm32,
    Wasm64,
    Xtensa,
}

impl Arch {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
            Self::Riscv64 => "riscv64",
            Self::Riscv32 => "riscv32",
            Self::Arm32 => "arm32",
            Self::Thumb => "thumb",
            Self::Wasm32 => "wasm32",
            Self::Wasm64 => "wasm64",
            Self::Xtensa => "xtensa",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Os {
    Linux,
    Windows,
    Macos,
    Ios,
    Android,
    Freebsd,
    Browser,
    Wasi,
    None,
}

impl Os {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
            Self::Macos => "macos",
            Self::Ios => "ios",
            Self::Android => "android",
            Self::Freebsd => "freebsd",
            Self::Browser => "browser",
            Self::Wasi => "wasi",
            Self::None => "none",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AbiEnv {
    Gnu,
    Musl,
    Msvc,
    Apple,
    Android,
    Freebsd,
    Unknown,
    WasiP1,
    WasiP2,
    Eabi,
    Eabihf,
    Elf,
}

impl AbiEnv {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gnu => "gnu",
            Self::Musl => "musl",
            Self::Msvc => "msvc",
            Self::Apple => "apple",
            Self::Android => "android",
            Self::Freebsd => "freebsd",
            Self::Unknown => "unknown",
            Self::WasiP1 => "wasip1",
            Self::WasiP2 => "wasip2",
            Self::Eabi => "eabi",
            Self::Eabihf => "eabihf",
            Self::Elf => "elf",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LinkMode {
    Static,
    #[default]
    Dynamic,
}

impl LinkMode {
    pub fn parse(raw: &str) -> Result<Self, CodegenError> {
        match raw {
            "static" => Ok(Self::Static),
            "dynamic" => Ok(Self::Dynamic),
            other => Err(CodegenError::new(format!(
                "unknown link mode `{other}` (expected static|dynamic)"
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Dynamic => "dynamic",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DebugFormat {
    Dwarf5,
    Dwarf4,
    CodeView,
    WasmDwarf,
}

impl DebugFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dwarf5 => "dwarf5",
            Self::Dwarf4 => "dwarf4",
            Self::CodeView => "codeview",
            Self::WasmDwarf => "wasm-dwarf",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProfilerKind {
    Perf,
    Instruments,
    Etw,
    DTrace,
    WasmNameSection,
    None,
}

impl ProfilerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Perf => "perf",
            Self::Instruments => "instruments",
            Self::Etw => "etw",
            Self::DTrace => "dtrace",
            Self::WasmNameSection => "wasm-name-section",
            Self::None => "none",
        }
    }
}

/// Written target-width contract for `usize` (see `USIZE_WIDTH_RULE_DOC`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsizeRule {
    pub rule_id: &'static str,
    pub width_bits: u16,
    pub align_bits: u16,
    pub pointer_size_bytes: u16,
    pub max_value_hex: &'static str,
    pub c_type: &'static str,
    pub llvm_type: &'static str,
    pub signed_counterpart_bits: u16,
}

impl UsizeRule {
    pub const W32: Self = Self {
        rule_id: "slime-usize-w32-v1",
        width_bits: 32,
        align_bits: 32,
        pointer_size_bytes: 4,
        max_value_hex: "0xffffffff",
        c_type: "uint32_t",
        llvm_type: "i32",
        signed_counterpart_bits: 32,
    };

    pub const W64: Self = Self {
        rule_id: "slime-usize-w64-v1",
        width_bits: 64,
        align_bits: 64,
        pointer_size_bytes: 8,
        max_value_hex: "0xffffffffffffffff",
        c_type: "uint64_t",
        llvm_type: "i64",
        signed_counterpart_bits: 64,
    };

    pub const fn max_value(self) -> u128 {
        match self.width_bits {
            32 => u32::MAX as u128,
            64 => u64::MAX as u128,
            _ => unreachable!(),
        }
    }

    pub const fn fits_literal(self, value: u128) -> bool {
        value <= self.max_value()
    }

    pub const fn is_valid_pointer_width(self) -> bool {
        (self.width_bits == 32 && self.pointer_size_bytes == 4 && self.align_bits == 32)
            || (self.width_bits == 64 && self.pointer_size_bytes == 8 && self.align_bits == 64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilitySet {
    pub threads: bool,
    pub fs: bool,
    pub net: bool,
    pub tls: bool,
    pub db: bool,
    pub process: bool,
    pub clock: bool,
    pub desktop: bool,
    pub http_ffi: bool,
    pub static_link: bool,
    pub dynamic_link: bool,
    pub simd: bool,
    pub native_profiler: bool,
}

const HOST_OS_CAPS: CapabilitySet = CapabilitySet {
    threads: true,
    fs: true,
    net: true,
    tls: true,
    db: true,
    process: true,
    clock: true,
    desktop: true,
    http_ffi: true,
    static_link: true,
    dynamic_link: true,
    simd: true,
    native_profiler: true,
};

const APPLE_DESKTOP_CAPS: CapabilitySet = CapabilitySet {
    static_link: false, // macOS does not support fully static libc executables.
    ..HOST_OS_CAPS
};

const MOBILE_CAPS: CapabilitySet = CapabilitySet {
    desktop: false,
    http_ffi: false,
    process: false,
    static_link: false,
    ..HOST_OS_CAPS
};

const FREEBSD_CAPS: CapabilitySet = CapabilitySet {
    http_ffi: false,
    desktop: false,
    ..HOST_OS_CAPS
};

const LINUX_EMBEDDED_CAPS: CapabilitySet = CapabilitySet {
    desktop: false,
    http_ffi: false,
    ..HOST_OS_CAPS
};

const WINDOWS_MINGW_CAPS: CapabilitySet = CapabilitySet {
    http_ffi: false, // Cross HTTP/WS FFI archive is not cross-built; SDL3 desktop is supported via SLIME_WINDOWS_SDL3_DIR.
    ..HOST_OS_CAPS
};

const FREESTANDING_CAPS: CapabilitySet = CapabilitySet {
    threads: false,
    fs: false,
    net: false,
    tls: false,
    db: false,
    process: false,
    clock: false,
    desktop: false,
    http_ffi: false,
    static_link: true,
    dynamic_link: false,
    simd: false,
    native_profiler: false,
};

const WASM_BROWSER_CAPS: CapabilitySet = CapabilitySet {
    threads: false,
    fs: false,
    net: false,
    tls: false,
    db: false,
    process: false,
    clock: false,
    desktop: false,
    http_ffi: false,
    static_link: true,
    dynamic_link: false,
    simd: true,
    native_profiler: false,
};

const WASM_WASI_CAPS: CapabilitySet = CapabilitySet {
    fs: true,
    clock: true,
    process: true,
    ..WASM_BROWSER_CAPS
};

const WASM64_CAPS: CapabilitySet = CapabilitySet {
    simd: true,
    ..WASM_BROWSER_CAPS
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetDescriptor {
    pub id: &'static str,
    pub triple: &'static str,
    pub aliases: &'static [&'static str],
    pub arch: Arch,
    pub os: Os,
    pub env: AbiEnv,
    pub tier: SupportTier,
    pub data_layout: &'static str,
    pub runtime_id: &'static str,
    pub linker: &'static str,
    pub sdk_hint: &'static str,
    pub cpu_feature_min: &'static str,
    pub debug_format: DebugFormat,
    pub profiler: ProfilerKind,
    pub usize_rule: UsizeRule,
    pub default_link_mode: LinkMode,
    pub supports_static_exe: bool,
    pub supports_dynamic_exe: bool,
    pub exe_ext: &'static str,
    pub shared_lib_ext: &'static str,
    pub static_lib_ext: &'static str,
    pub pic_default: bool,
    pub emulated_tls: bool,
    pub capabilities: CapabilitySet,
    pub backend_plan_doc: Option<&'static str>,
}

const DL_X86_64_ELF: &str =
    "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128";
const DL_X86_64_MACHO: &str =
    "e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128";
const DL_X86_64_COFF: &str =
    "e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128";
const DL_AARCH64_ELF: &str =
    "e-m:e-p270:32:32-p271:32:32-p272:64:64-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128-Fn32";
const DL_AARCH64_MACHO: &str =
    "e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-n32:64-S128-Fn32";
const DL_AARCH64_COFF: &str =
    "e-m:w-p270:32:32-p271:32:32-p272:64:64-p:64:64-i32:32-i64:64-i128:128-n32:64-S128-Fn32";
const DL_RISCV64_ELF: &str = "e-m:e-p:64:64-i64:64-i128:128-n32:64-S128";
const DL_RISCV32_ELF: &str = "e-m:e-p:32:32-i64:64-n32-S128";
const DL_ARM32_ELF: &str = "e-m:e-p:32:32-Fi8-i64:64-v128:64:128-a:0:32-n32-S64";
const DL_WASM32: &str = "e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-i128:128-n32:64-S128-ni:1:10:20";
const DL_WASM64: &str = "e-m:e-p:64:64-p10:8:8-p20:8:8-i64:64-i128:128-n32:64-S128-ni:1:10:20";
const DL_XTENSA_ELF: &str = "e-m:e-p:32:32-i8:8:32-i16:16:32-i64:64-n32-S128";

pub const TARGETS: &[TargetDescriptor] = &[
    // --- x86-64 ---
    TargetDescriptor {
        id: "linux-x86_64-gnu",
        triple: "x86_64-unknown-linux-gnu",
        aliases: &["x86_64-pc-linux-gnu", "x86_64-linux-gnu"],
        arch: Arch::X86_64,
        os: Os::Linux,
        env: AbiEnv::Gnu,
        tier: SupportTier::Tier1,
        data_layout: DL_X86_64_ELF,
        runtime_id: "slime-rt-native+glibc",
        linker: "ld.lld",
        sdk_hint: "glibc >= 2.28 sysroot or host build-essential",
        cpu_feature_min: "x86-64+sse2",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: HOST_OS_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "linux-x86_64-musl",
        triple: "x86_64-unknown-linux-musl",
        aliases: &["x86_64-linux-musl"],
        arch: Arch::X86_64,
        os: Os::Linux,
        env: AbiEnv::Musl,
        tier: SupportTier::Tier2,
        data_layout: DL_X86_64_ELF,
        runtime_id: "slime-rt-native+musl",
        linker: "ld.lld",
        sdk_hint: "musl sysroot (x86_64-linux-musl-gcc or offline musl sysroot)",
        cpu_feature_min: "x86-64+sse2",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: LINUX_EMBEDDED_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "macos-x86_64",
        triple: "x86_64-apple-darwin",
        aliases: &["x86_64-darwin"],
        arch: Arch::X86_64,
        os: Os::Macos,
        env: AbiEnv::Apple,
        tier: SupportTier::Tier1,
        data_layout: DL_X86_64_MACHO,
        runtime_id: "slime-rt-native+apple",
        linker: "ld64",
        sdk_hint: "Apple macOS SDK (Xcode Command Line Tools)",
        cpu_feature_min: "x86-64+sse2",
        debug_format: DebugFormat::Dwarf4,
        profiler: ProfilerKind::Instruments,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: false,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".dylib",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: APPLE_DESKTOP_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "windows-x86_64-msvc",
        triple: "x86_64-pc-windows-msvc",
        aliases: &["windows-x86_64", "x86_64-windows-msvc"],
        arch: Arch::X86_64,
        os: Os::Windows,
        env: AbiEnv::Msvc,
        tier: SupportTier::Tier1,
        data_layout: DL_X86_64_COFF,
        runtime_id: "slime-rt-native+win32-msvc",
        linker: "lld-link",
        sdk_hint: "Windows SDK + MSVC CRT (lib/x64)",
        cpu_feature_min: "x86-64+sse2",
        debug_format: DebugFormat::CodeView,
        profiler: ProfilerKind::Etw,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: ".exe",
        shared_lib_ext: ".dll",
        static_lib_ext: ".lib",
        pic_default: false,
        emulated_tls: false,
        capabilities: HOST_OS_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "windows-x86_64-gnu",
        triple: "x86_64-pc-windows-gnu",
        aliases: &["x86_64-w64-mingw32"],
        arch: Arch::X86_64,
        os: Os::Windows,
        env: AbiEnv::Gnu,
        tier: SupportTier::Tier2,
        data_layout: DL_X86_64_COFF,
        runtime_id: "slime-rt-native+win32-mingw",
        linker: "lld",
        sdk_hint: "MinGW-w64 sysroot (x86_64-w64-mingw32-gcc-posix)",
        cpu_feature_min: "x86-64+sse2",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Etw,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: ".exe",
        shared_lib_ext: ".dll",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: true,
        capabilities: WINDOWS_MINGW_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "freebsd-x86_64",
        triple: "x86_64-unknown-freebsd",
        aliases: &["x86_64-freebsd"],
        arch: Arch::X86_64,
        os: Os::Freebsd,
        env: AbiEnv::Freebsd,
        tier: SupportTier::Tier3,
        data_layout: DL_X86_64_ELF,
        runtime_id: "slime-rt-native+freebsd",
        linker: "ld.lld",
        sdk_hint: "FreeBSD sysroot (base.txz usr/include + usr/lib)",
        cpu_feature_min: "x86-64+sse2",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::DTrace,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: FREEBSD_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "android-x86_64",
        triple: "x86_64-linux-android",
        aliases: &["x86_64-unknown-linux-android"],
        arch: Arch::X86_64,
        os: Os::Android,
        env: AbiEnv::Android,
        tier: SupportTier::Tier3,
        data_layout: DL_X86_64_ELF,
        runtime_id: "slime-rt-native+bionic",
        linker: "ld.lld",
        sdk_hint: "Android NDK sysroot (API >= 24)",
        cpu_feature_min: "x86-64+sse4.2",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: false,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: true,
        capabilities: MOBILE_CAPS,
        backend_plan_doc: None,
    },
    // --- ARM64 ---
    TargetDescriptor {
        id: "linux-arm64-gnu",
        triple: "aarch64-unknown-linux-gnu",
        aliases: &["aarch64-linux-gnu", "arm64-linux-gnu"],
        arch: Arch::Aarch64,
        os: Os::Linux,
        env: AbiEnv::Gnu,
        tier: SupportTier::Tier1,
        data_layout: DL_AARCH64_ELF,
        runtime_id: "slime-rt-native+glibc",
        linker: "ld.lld",
        sdk_hint: "glibc >= 2.28 ARM64 sysroot or aarch64-linux-gnu-gcc",
        cpu_feature_min: "armv8-a+neon",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: HOST_OS_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "linux-arm64-musl",
        triple: "aarch64-unknown-linux-musl",
        aliases: &["aarch64-linux-musl"],
        arch: Arch::Aarch64,
        os: Os::Linux,
        env: AbiEnv::Musl,
        tier: SupportTier::Tier2,
        data_layout: DL_AARCH64_ELF,
        runtime_id: "slime-rt-native+musl",
        linker: "ld.lld",
        sdk_hint: "musl ARM64 sysroot (aarch64-linux-musl-gcc or offline musl sysroot)",
        cpu_feature_min: "armv8-a+neon",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: LINUX_EMBEDDED_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "macos-arm64",
        triple: "arm64-apple-darwin",
        aliases: &["aarch64-apple-darwin"],
        arch: Arch::Aarch64,
        os: Os::Macos,
        env: AbiEnv::Apple,
        tier: SupportTier::Tier1,
        data_layout: DL_AARCH64_MACHO,
        runtime_id: "slime-rt-native+apple",
        linker: "ld64",
        sdk_hint: "Apple macOS SDK (Xcode Command Line Tools)",
        cpu_feature_min: "apple-m1",
        debug_format: DebugFormat::Dwarf4,
        profiler: ProfilerKind::Instruments,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: false,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".dylib",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: APPLE_DESKTOP_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "ios-arm64",
        triple: "aarch64-apple-ios",
        aliases: &["arm64-apple-ios"],
        arch: Arch::Aarch64,
        os: Os::Ios,
        env: AbiEnv::Apple,
        tier: SupportTier::Tier3,
        data_layout: DL_AARCH64_MACHO,
        runtime_id: "slime-rt-native+ios",
        linker: "ld64",
        sdk_hint: "Apple iPhoneOS SDK (Xcode, minimum iOS 15.0)",
        cpu_feature_min: "armv8-a+neon",
        debug_format: DebugFormat::Dwarf4,
        profiler: ProfilerKind::Instruments,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: false,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".dylib",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: MOBILE_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "android-arm64",
        triple: "aarch64-linux-android",
        aliases: &["arm64-linux-android", "aarch64-unknown-linux-android"],
        arch: Arch::Aarch64,
        os: Os::Android,
        env: AbiEnv::Android,
        tier: SupportTier::Tier3,
        data_layout: DL_AARCH64_ELF,
        runtime_id: "slime-rt-native+bionic",
        linker: "ld.lld",
        sdk_hint: "Android NDK sysroot (API >= 24)",
        cpu_feature_min: "armv8-a+neon",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: false,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: true,
        capabilities: MOBILE_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "windows-arm64-msvc",
        triple: "aarch64-pc-windows-msvc",
        aliases: &["arm64-pc-windows-msvc"],
        arch: Arch::Aarch64,
        os: Os::Windows,
        env: AbiEnv::Msvc,
        tier: SupportTier::Tier3,
        data_layout: DL_AARCH64_COFF,
        runtime_id: "slime-rt-native+win32-msvc",
        linker: "lld-link",
        sdk_hint: "Windows SDK + MSVC ARM64 CRT (lib/arm64)",
        cpu_feature_min: "armv8-a+neon",
        debug_format: DebugFormat::CodeView,
        profiler: ProfilerKind::Etw,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: ".exe",
        shared_lib_ext: ".dll",
        static_lib_ext: ".lib",
        pic_default: false,
        emulated_tls: false,
        capabilities: LINUX_EMBEDDED_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "freebsd-arm64",
        triple: "aarch64-unknown-freebsd",
        aliases: &["aarch64-freebsd"],
        arch: Arch::Aarch64,
        os: Os::Freebsd,
        env: AbiEnv::Freebsd,
        tier: SupportTier::Tier3,
        data_layout: DL_AARCH64_ELF,
        runtime_id: "slime-rt-native+freebsd",
        linker: "ld.lld",
        sdk_hint: "FreeBSD ARM64 sysroot (base.txz usr/include + usr/lib)",
        cpu_feature_min: "armv8-a+neon",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::DTrace,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: FREEBSD_CAPS,
        backend_plan_doc: None,
    },
    // --- RISC-V 64 ---
    TargetDescriptor {
        id: "linux-riscv64-gnu",
        triple: "riscv64-unknown-linux-gnu",
        aliases: &["riscv64gc-unknown-linux-gnu", "riscv64-linux-gnu"],
        arch: Arch::Riscv64,
        os: Os::Linux,
        env: AbiEnv::Gnu,
        tier: SupportTier::Tier2,
        data_layout: DL_RISCV64_ELF,
        runtime_id: "slime-rt-native+glibc",
        linker: "ld.lld",
        sdk_hint: "RISC-V 64 glibc sysroot (riscv64-linux-gnu-gcc)",
        cpu_feature_min: "rv64gc",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: LINUX_EMBEDDED_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "linux-riscv64-musl",
        triple: "riscv64-unknown-linux-musl",
        aliases: &["riscv64gc-unknown-linux-musl", "riscv64-linux-musl"],
        arch: Arch::Riscv64,
        os: Os::Linux,
        env: AbiEnv::Musl,
        tier: SupportTier::Tier3,
        data_layout: DL_RISCV64_ELF,
        runtime_id: "slime-rt-native+musl",
        linker: "ld.lld",
        sdk_hint: "RISC-V 64 musl sysroot",
        cpu_feature_min: "rv64gc",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: LINUX_EMBEDDED_CAPS,
        backend_plan_doc: None,
    },
    // --- RISC-V 32 ---
    TargetDescriptor {
        id: "linux-riscv32-gnu",
        triple: "riscv32-unknown-linux-gnu",
        aliases: &["riscv32imac-unknown-linux-gnu", "riscv32-linux-gnu"],
        arch: Arch::Riscv32,
        os: Os::Linux,
        env: AbiEnv::Gnu,
        tier: SupportTier::Tier3,
        data_layout: DL_RISCV32_ELF,
        runtime_id: "slime-rt-native+glibc",
        linker: "ld.lld",
        sdk_hint: "RISC-V 32 glibc sysroot (riscv32-linux-gnu-gcc)",
        cpu_feature_min: "rv32imac",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: LINUX_EMBEDDED_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "riscv32-none-elf",
        triple: "riscv32-unknown-none-elf",
        aliases: &["riscv32imac-unknown-none-elf", "riscv32-none-elf"],
        arch: Arch::Riscv32,
        os: Os::None,
        env: AbiEnv::Elf,
        tier: SupportTier::Tier3,
        data_layout: DL_RISCV32_ELF,
        runtime_id: "slime-rt-freestanding",
        linker: "ld.lld",
        sdk_hint: "bundled-freestanding (supply board linker script)",
        cpu_feature_min: "rv32imac",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::None,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".elf",
        shared_lib_ext: "",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: FREESTANDING_CAPS,
        backend_plan_doc: None,
    },
    // --- ARM32 & Thumb ---
    TargetDescriptor {
        id: "linux-armv7-gnueabihf",
        triple: "armv7-unknown-linux-gnueabihf",
        aliases: &["arm-unknown-linux-gnueabihf", "armv7-linux-gnueabihf"],
        arch: Arch::Arm32,
        os: Os::Linux,
        env: AbiEnv::Eabihf,
        tier: SupportTier::Tier2,
        data_layout: DL_ARM32_ELF,
        runtime_id: "slime-rt-native+glibc",
        linker: "ld.lld",
        sdk_hint: "ARMv7 hard-float glibc sysroot (arm-linux-gnueabihf-gcc)",
        cpu_feature_min: "armv7-a+vfp3",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: LINUX_EMBEDDED_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "linux-armv7-musleabihf",
        triple: "armv7-unknown-linux-musleabihf",
        aliases: &["arm-unknown-linux-musleabihf"],
        arch: Arch::Arm32,
        os: Os::Linux,
        env: AbiEnv::Musl,
        tier: SupportTier::Tier3,
        data_layout: DL_ARM32_ELF,
        runtime_id: "slime-rt-native+musl",
        linker: "ld.lld",
        sdk_hint: "ARMv7 hard-float musl sysroot",
        cpu_feature_min: "armv7-a+vfp3",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: false,
        capabilities: LINUX_EMBEDDED_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "android-armv7",
        triple: "armv7-linux-androideabi",
        aliases: &["armv7a-linux-androideabi"],
        arch: Arch::Arm32,
        os: Os::Android,
        env: AbiEnv::Android,
        tier: SupportTier::Tier3,
        data_layout: DL_ARM32_ELF,
        runtime_id: "slime-rt-native+bionic",
        linker: "ld.lld",
        sdk_hint: "Android NDK sysroot (API >= 24)",
        cpu_feature_min: "armv7-a+vfp3-d16",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::Perf,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Dynamic,
        supports_static_exe: false,
        supports_dynamic_exe: true,
        exe_ext: "",
        shared_lib_ext: ".so",
        static_lib_ext: ".a",
        pic_default: true,
        emulated_tls: true,
        capabilities: MOBILE_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "thumbv7em-none-eabihf",
        triple: "thumbv7em-none-eabihf",
        aliases: &["cortex-m4f", "cortex-m7f"],
        arch: Arch::Thumb,
        os: Os::None,
        env: AbiEnv::Eabihf,
        tier: SupportTier::Tier3,
        data_layout: DL_ARM32_ELF,
        runtime_id: "slime-rt-freestanding",
        linker: "ld.lld",
        sdk_hint: "bundled-freestanding (supply MCU linker script)",
        cpu_feature_min: "thumbv7em+fpv4-sp-d16",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::None,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".elf",
        shared_lib_ext: "",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: FREESTANDING_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "thumbv6m-none-eabi",
        triple: "thumbv6m-none-eabi",
        aliases: &["cortex-m0", "cortex-m0+"],
        arch: Arch::Thumb,
        os: Os::None,
        env: AbiEnv::Eabi,
        tier: SupportTier::Tier3,
        data_layout: DL_ARM32_ELF,
        runtime_id: "slime-rt-freestanding",
        linker: "ld.lld",
        sdk_hint: "bundled-freestanding (supply MCU linker script)",
        cpu_feature_min: "thumbv6m",
        debug_format: DebugFormat::Dwarf5,
        profiler: ProfilerKind::None,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".elf",
        shared_lib_ext: "",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: FREESTANDING_CAPS,
        backend_plan_doc: None,
    },
    // --- WebAssembly ---
    TargetDescriptor {
        id: "wasm32-browser",
        triple: "wasm32-unknown-unknown",
        aliases: &["wasm32", "web", "browser"],
        arch: Arch::Wasm32,
        os: Os::Browser,
        env: AbiEnv::Unknown,
        tier: SupportTier::Tier1,
        data_layout: DL_WASM32,
        runtime_id: "slime-rt-wasm",
        linker: "wasm-ld",
        sdk_hint: "bundled-freestanding (requires wasm-ld)",
        cpu_feature_min: "mvp",
        debug_format: DebugFormat::WasmDwarf,
        profiler: ProfilerKind::WasmNameSection,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".wasm",
        shared_lib_ext: ".wasm",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: WASM_BROWSER_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "wasm32-wasip1",
        triple: "wasm32-wasip1",
        aliases: &["wasm32-wasi", "wasi"],
        arch: Arch::Wasm32,
        os: Os::Wasi,
        env: AbiEnv::WasiP1,
        tier: SupportTier::Tier2,
        data_layout: DL_WASM32,
        runtime_id: "slime-rt-wasip1",
        linker: "wasm-ld",
        sdk_hint: "wasi-sdk sysroot (wasm32-wasip1)",
        cpu_feature_min: "mvp",
        debug_format: DebugFormat::WasmDwarf,
        profiler: ProfilerKind::WasmNameSection,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".wasm",
        shared_lib_ext: ".wasm",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: WASM_WASI_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "wasm32-wasip2",
        triple: "wasm32-wasip2",
        aliases: &["wasip2"],
        arch: Arch::Wasm32,
        os: Os::Wasi,
        env: AbiEnv::WasiP2,
        tier: SupportTier::Tier2,
        data_layout: DL_WASM32,
        runtime_id: "slime-rt-wasip2",
        linker: "wasm-ld",
        sdk_hint: "wasi-sdk sysroot (wasm32-wasip2 component adapter)",
        cpu_feature_min: "mvp",
        debug_format: DebugFormat::WasmDwarf,
        profiler: ProfilerKind::WasmNameSection,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".wasm",
        shared_lib_ext: ".wasm",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: WASM_WASI_CAPS,
        backend_plan_doc: None,
    },
    TargetDescriptor {
        id: "wasm64-unknown-unknown",
        triple: "wasm64-unknown-unknown",
        aliases: &["wasm64", "memory64"],
        arch: Arch::Wasm64,
        os: Os::Browser,
        env: AbiEnv::Unknown,
        tier: SupportTier::Tier3,
        data_layout: DL_WASM64,
        runtime_id: "slime-rt-wasm64",
        linker: "wasm-ld",
        sdk_hint: "bundled-freestanding (requires wasm-ld with memory64)",
        cpu_feature_min: "memory64",
        debug_format: DebugFormat::WasmDwarf,
        profiler: ProfilerKind::WasmNameSection,
        usize_rule: UsizeRule::W64,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".wasm",
        shared_lib_ext: ".wasm",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: WASM64_CAPS,
        backend_plan_doc: None,
    },
    // --- Xtensa (planned backend) ---
    TargetDescriptor {
        id: "xtensa-esp32-none-elf",
        triple: "xtensa-esp32-none-elf",
        aliases: &["esp32", "xtensa-esp32"],
        arch: Arch::Xtensa,
        os: Os::None,
        env: AbiEnv::Elf,
        tier: SupportTier::Planned,
        data_layout: DL_XTENSA_ELF,
        runtime_id: "slime-rt-xtensa-planned",
        linker: "xtensa-esp32-elf-ld",
        sdk_hint: "Espressif LLVM fork + ESP-IDF (see xtensa-backend-plan.md)",
        cpu_feature_min: "lx6",
        debug_format: DebugFormat::Dwarf4,
        profiler: ProfilerKind::None,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".elf",
        shared_lib_ext: "",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: FREESTANDING_CAPS,
        backend_plan_doc: Some(XTENSA_BACKEND_PLAN_DOC),
    },
    TargetDescriptor {
        id: "xtensa-esp32s3-none-elf",
        triple: "xtensa-esp32s3-none-elf",
        aliases: &["esp32s3", "xtensa-esp32s3"],
        arch: Arch::Xtensa,
        os: Os::None,
        env: AbiEnv::Elf,
        tier: SupportTier::Planned,
        data_layout: DL_XTENSA_ELF,
        runtime_id: "slime-rt-xtensa-planned",
        linker: "xtensa-esp32s3-elf-ld",
        sdk_hint: "Espressif LLVM fork + ESP-IDF (see xtensa-backend-plan.md)",
        cpu_feature_min: "lx7",
        debug_format: DebugFormat::Dwarf4,
        profiler: ProfilerKind::None,
        usize_rule: UsizeRule::W32,
        default_link_mode: LinkMode::Static,
        supports_static_exe: true,
        supports_dynamic_exe: false,
        exe_ext: ".elf",
        shared_lib_ext: "",
        static_lib_ext: ".a",
        pic_default: false,
        emulated_tls: false,
        capabilities: FREESTANDING_CAPS,
        backend_plan_doc: Some(XTENSA_BACKEND_PLAN_DOC),
    },
];

/// Look up a target descriptor by canonical `id`, LLVM `triple`, or alias.
pub fn lookup_target(spec: &str) -> Option<&'static TargetDescriptor> {
    if spec.is_empty() {
        return lookup_target(crate::emit::host_triple());
    }
    TARGETS.iter().find(|d| {
        d.id == spec || d.triple == spec || d.aliases.contains(&spec)
    })
}

/// Resolve a target triple/id for codegen, rejecting planned targets (Xtensa)
/// and malformed triples with actionable cross-target diagnostics.
pub fn resolve_target(spec: &str) -> Result<&'static TargetDescriptor, CodegenError> {
    if spec.is_empty() {
        return resolve_target(crate::emit::host_triple());
    }
    let Some(desc) = lookup_target(spec) else {
        let mut known: Vec<&str> = TARGETS.iter().map(|d| d.id).collect();
        known.sort_unstable();
        return Err(CrossTargetDiagnostic {
            code: "P08_UNKNOWN_TARGET",
            target: spec.to_owned(),
            reason: "target is not in Slime's registered target descriptor matrix".to_owned(),
            hint: format!("choose one of: {}", known.join(", ")),
        }
        .to_codegen_error());
    };
    if desc.tier == SupportTier::Planned {
        let plan = desc.backend_plan_doc.unwrap_or(XTENSA_BACKEND_PLAN_DOC);
        return Err(CrossTargetDiagnostic {
            code: "P08_PLANNED_TARGET",
            target: desc.triple.to_owned(),
            reason: "backend is planned and not enabled in this compiler build".to_owned(),
            hint: format!("see backend plan at {plan}"),
        }
        .to_codegen_error());
    }
    Ok(desc)
}

/// Canonical `(arch, os, abi)` classification used by cross-target discovery.
/// Preserves existing vendor-insensitive behavior for `x86_64`/`aarch64` while
/// distinguishing `musl` from `gnu`, `android` from `linux`, and covering all
/// registered P08 architectures and OSes.
pub fn canonical_arch_os(triple: &str) -> (&'static str, &'static str) {
    let (arch, os, _) = canonical_arch_os_env(triple);
    (arch, os)
}

pub fn canonical_arch_os_env(triple: &str) -> (&'static str, &'static str, &'static str) {
    let first = triple.split('-').next().unwrap_or("");
    let arch = match first {
        "arm64" | "aarch64" => "aarch64",
        "amd64" | "x86_64" => "x86_64",
        s if s.starts_with("riscv64") => "riscv64",
        s if s.starts_with("riscv32") => "riscv32",
        s if s.starts_with("thumb") => "thumb",
        s if s.starts_with("armv7") || s.starts_with("arm") => "arm32",
        "wasm32" => "wasm32",
        "wasm64" => "wasm64",
        s if s.starts_with("xtensa") => "xtensa",
        _ => "unknown",
    };
    let os = if triple.contains("windows") {
        "windows"
    } else if triple.contains("apple-ios") || triple.contains("-ios") {
        "ios"
    } else if triple.contains("apple") || triple.contains("darwin") {
        "darwin"
    } else if triple.contains("android") {
        "android"
    } else if triple.contains("freebsd") {
        "freebsd"
    } else if triple.contains("wasi") {
        "wasi"
    } else if triple.contains("linux") {
        "linux"
    } else if triple.contains("none") {
        "none"
    } else {
        ""
    };
    let env = if triple.contains("musl") {
        "musl"
    } else if triple.contains("msvc") {
        "msvc"
    } else if triple.contains("android") {
        "android"
    } else if triple.contains("wasip2") {
        "wasip2"
    } else if triple.contains("wasip1") || triple.contains("wasi") {
        "wasip1"
    } else if triple.contains("eabihf") {
        "eabihf"
    } else if triple.contains("eabi") {
        "eabi"
    } else if triple.contains("gnu") {
        "gnu"
    } else if triple.contains("freebsd") {
        "freebsd"
    } else if triple.contains("apple") || triple.contains("darwin") {
        "apple"
    } else if triple.contains("elf") {
        "elf"
    } else if triple.contains("-unknown") {
        "unknown"
    } else {
        ""
    };
    (arch, os, env)
}

/// Deterministic JSON manifest of all registered target descriptors.
/// Contains zero timestamps, absolute paths, or host-dependent fields.
pub fn to_json_manifest() -> String {
    let mut out = String::from("{\n  \"schema_version\": 1,\n");
    let _ = writeln!(out, "  \"usize_width_rule_doc\": \"{USIZE_WIDTH_RULE_DOC}\",");
    let _ = writeln!(out, "  \"xtensa_backend_plan_doc\": \"{XTENSA_BACKEND_PLAN_DOC}\",");
    out.push_str("  \"targets\": [\n");
    for (idx, d) in TARGETS.iter().enumerate() {
        let aliases = d
            .aliases
            .iter()
            .map(|a| format!("\"{a}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let plan = match d.backend_plan_doc {
            Some(p) => format!("\"{p}\""),
            None => "null".to_owned(),
        };
        let c = d.capabilities;
        let comma = if idx + 1 == TARGETS.len() { "" } else { "," };
        let _ = writeln!(
            out,
            "    {{\n\
               \"id\": \"{}\",\n\
               \"triple\": \"{}\",\n\
               \"aliases\": [{aliases}],\n\
               \"arch\": \"{}\",\n\
               \"os\": \"{}\",\n\
               \"env\": \"{}\",\n\
               \"tier\": \"{}\",\n\
               \"data_layout\": \"{}\",\n\
               \"runtime_id\": \"{}\",\n\
               \"linker\": \"{}\",\n\
               \"sdk_hint\": \"{}\",\n\
               \"cpu_feature_min\": \"{}\",\n\
               \"debug_format\": \"{}\",\n\
               \"profiler\": \"{}\",\n\
               \"usize_rule\": {{\n\
                 \"rule_id\": \"{}\",\n\
                 \"width_bits\": {},\n\
                 \"align_bits\": {},\n\
                 \"pointer_size_bytes\": {},\n\
                 \"max_value_hex\": \"{}\",\n\
                 \"c_type\": \"{}\",\n\
                 \"llvm_type\": \"{}\",\n\
                 \"signed_counterpart_bits\": {}\n\
               }},\n\
               \"default_link_mode\": \"{}\",\n\
               \"supports_static_exe\": {},\n\
               \"supports_dynamic_exe\": {},\n\
               \"exe_ext\": \"{}\",\n\
               \"shared_lib_ext\": \"{}\",\n\
               \"static_lib_ext\": \"{}\",\n\
               \"pic_default\": {},\n\
               \"emulated_tls\": {},\n\
               \"capabilities\": {{\n\
                 \"threads\": {},\n\
                 \"fs\": {},\n\
                 \"net\": {},\n\
                 \"tls\": {},\n\
                 \"db\": {},\n\
                 \"process\": {},\n\
                 \"clock\": {},\n\
                 \"desktop\": {},\n\
                 \"http_ffi\": {},\n\
                 \"static_link\": {},\n\
                 \"dynamic_link\": {},\n\
                 \"simd\": {},\n\
                 \"native_profiler\": {}\n\
               }},\n\
               \"backend_plan_doc\": {plan}\n\
             }}{comma}",
            d.id,
            d.triple,
            d.arch.as_str(),
            d.os.as_str(),
            d.env.as_str(),
            d.tier.as_str(),
            d.data_layout,
            d.runtime_id,
            d.linker,
            d.sdk_hint,
            d.cpu_feature_min,
            d.debug_format.as_str(),
            d.profiler.as_str(),
            d.usize_rule.rule_id,
            d.usize_rule.width_bits,
            d.usize_rule.align_bits,
            d.usize_rule.pointer_size_bytes,
            d.usize_rule.max_value_hex,
            d.usize_rule.c_type,
            d.usize_rule.llvm_type,
            d.usize_rule.signed_counterpart_bits,
            d.default_link_mode.as_str(),
            d.supports_static_exe,
            d.supports_dynamic_exe,
            d.exe_ext,
            d.shared_lib_ext,
            d.static_lib_ext,
            d.pic_default,
            d.emulated_tls,
            c.threads,
            c.fs,
            c.net,
            c.tls,
            c.db,
            c.process,
            c.clock,
            c.desktop,
            c.http_ffi,
            c.static_link,
            c.dynamic_link,
            c.simd,
            c.native_profiler,
        );
    }
    out.push_str("  ]\n}\n");
    out
}
