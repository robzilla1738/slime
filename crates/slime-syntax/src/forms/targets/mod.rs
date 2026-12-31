//! Typed conditional compilation predicates over target descriptors,
//! target capabilities, and package features.
//!
//! Zero new dependencies: closed enums and the 29 target profiles mirror
//! `slime_llvm::targets::TARGETS` exactly (verified by cross-crate parity tests).

pub mod parse;
pub mod solver;

use std::collections::BTreeSet;
use std::fmt;

pub use parse::{parse_cond_expr, parse_when_attr};
pub use solver::{
    covers_all, disjoint, disjoint_with_enables, first_counterexample,
    first_counterexample_with_enables, first_overlap, first_overlap_with_enables, implies,
    is_satisfiable, is_satisfiable_with_enables, is_semantically_monotone,
    is_semantically_monotone_with_enables, MAX_SOLVER_FEATURES,
};

/// Canonical CPU architecture enum matching P08 `Arch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetArch {
    /// 64-bit x86 (AMD64).
    X86_64,
    /// 64-bit ARM (ARM64).
    Aarch64,
    /// 64-bit RISC-V.
    Riscv64,
    /// 32-bit RISC-V.
    Riscv32,
    /// 32-bit ARM.
    Arm32,
    /// ARM Thumb microcontroller ISA.
    Thumb,
    /// 32-bit WebAssembly.
    Wasm32,
    /// 64-bit WebAssembly (memory64).
    Wasm64,
    /// Espressif Xtensa microcontroller ISA.
    Xtensa,
}

impl TargetArch {
    /// All recognized target architectures.
    pub const ALL: &'static [Self] = &[
        Self::X86_64,
        Self::Aarch64,
        Self::Riscv64,
        Self::Riscv32,
        Self::Arm32,
        Self::Thumb,
        Self::Wasm32,
        Self::Wasm64,
        Self::Xtensa,
    ];

    /// Canonical string identifier used in `@when(target.arch == ...)`.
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

    /// Parses a canonical architecture identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == raw)
    }
}

/// Canonical operating system / runtime environment matching P08 `Os`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetOs {
    /// Linux kernel.
    Linux,
    /// Microsoft Windows.
    Windows,
    /// Apple macOS.
    Macos,
    /// Apple iOS.
    Ios,
    /// Android.
    Android,
    /// FreeBSD.
    Freebsd,
    /// Browser WebAssembly host.
    Browser,
    /// WebAssembly System Interface (WASI).
    Wasi,
    /// Freestanding / bare-metal target with no OS.
    None,
}

impl TargetOs {
    /// All recognized target operating systems.
    pub const ALL: &'static [Self] = &[
        Self::Linux,
        Self::Windows,
        Self::Macos,
        Self::Ios,
        Self::Android,
        Self::Freebsd,
        Self::Browser,
        Self::Wasi,
        Self::None,
    ];

    /// Canonical string identifier used in `@when(target.os == ...)`.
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

    /// Platform family grouping for this OS.
    pub const fn family(self) -> TargetFamily {
        match self {
            Self::Linux | Self::Macos | Self::Ios | Self::Android | Self::Freebsd => {
                TargetFamily::Unix
            }
            Self::Windows => TargetFamily::Windows,
            Self::Browser | Self::Wasi => TargetFamily::Wasm,
            Self::None => TargetFamily::BareMetal,
        }
    }

    /// Coarse native vs web target kind for this OS.
    pub const fn kind(self) -> TargetKindName {
        match self {
            Self::Browser | Self::Wasi => TargetKindName::Web,
            Self::Linux
            | Self::Windows
            | Self::Macos
            | Self::Ios
            | Self::Android
            | Self::Freebsd
            | Self::None => TargetKindName::Native,
        }
    }

    /// Parses a canonical OS identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == raw)
    }
}

/// Canonical ABI / libc environment matching P08 `AbiEnv`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetEnv {
    /// GNU libc environment.
    Gnu,
    /// musl libc environment.
    Musl,
    /// Microsoft Visual C++ ABI.
    Msvc,
    /// Apple Darwin ABI.
    Apple,
    /// Android Bionic ABI.
    Android,
    /// FreeBSD libc environment.
    Freebsd,
    /// Unspecified environment (e.g. browser Wasm).
    Unknown,
    /// WASI preview 1.
    WasiP1,
    /// WASI preview 2.
    WasiP2,
    /// ARM soft-float EABI.
    Eabi,
    /// ARM hard-float EABI.
    Eabihf,
    /// Bare-metal ELF ABI.
    Elf,
}

impl TargetEnv {
    /// All recognized target ABI environments.
    pub const ALL: &'static [Self] = &[
        Self::Gnu,
        Self::Musl,
        Self::Msvc,
        Self::Apple,
        Self::Android,
        Self::Freebsd,
        Self::Unknown,
        Self::WasiP1,
        Self::WasiP2,
        Self::Eabi,
        Self::Eabihf,
        Self::Elf,
    ];

    /// Canonical string identifier used in `@when(target.env == ...)`.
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

    /// Parses a canonical ABI environment identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == raw)
    }
}

/// Derived platform family grouping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetFamily {
    /// Unix-like operating systems.
    Unix,
    /// Windows operating systems.
    Windows,
    /// WebAssembly environments.
    Wasm,
    /// Bare-metal targets with no OS.
    BareMetal,
}

impl TargetFamily {
    /// All recognized target families.
    pub const ALL: &'static [Self] = &[Self::Unix, Self::Windows, Self::Wasm, Self::BareMetal];

    /// Canonical string identifier used in `@when(target.family == ...)`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unix => "unix",
            Self::Windows => "windows",
            Self::Wasm => "wasm",
            Self::BareMetal => "bare_metal",
        }
    }

    /// Parses a canonical target family identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == raw)
    }
}

/// Support tier matching P08 `SupportTier`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetTier {
    /// Tier 1 fully tested target.
    Tier1,
    /// Tier 2 supported target.
    Tier2,
    /// Tier 3 best-effort target.
    Tier3,
    /// Planned target not yet supported.
    Planned,
}

impl TargetTier {
    /// All recognized support tiers.
    pub const ALL: &'static [Self] = &[Self::Tier1, Self::Tier2, Self::Tier3, Self::Planned];

    /// Canonical string identifier used in `@when(target.tier == ...)`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tier1 => "tier1",
            Self::Tier2 => "tier2",
            Self::Tier3 => "tier3",
            Self::Planned => "planned",
        }
    }

    /// Parses a canonical support tier identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == raw)
    }
}

/// Coarse package target kind matching `slime_pkg::TargetKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetKindName {
    /// Native or bare-metal target.
    Native,
    /// WebAssembly target (browser or WASI).
    Web,
}

impl TargetKindName {
    /// All recognized package target kinds.
    pub const ALL: &'static [Self] = &[Self::Native, Self::Web];

    /// Canonical string identifier used in `@when(target.kind == ...)`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Web => "web",
        }
    }

    /// Parses a canonical package target kind identifier.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == raw)
    }
}

/// Target capability bit matching P08 `CapabilitySet`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetCap {
    /// OS thread support.
    Threads,
    /// Filesystem access.
    Fs,
    /// Network sockets.
    Net,
    /// TLS support.
    Tls,
    /// Embedded database support.
    Db,
    /// Subprocess spawning.
    Process,
    /// Wall/monotonic clock support.
    Clock,
    /// Desktop GUI integration.
    Desktop,
    /// Native HTTP FFI client support.
    HttpFfi,
    /// Static linking support.
    StaticLink,
    /// Dynamic linking support.
    DynamicLink,
    /// SIMD instruction support.
    Simd,
    /// Native profiler support.
    NativeProfiler,
}

impl TargetCap {
    /// All recognized target capabilities.
    pub const ALL: &'static [Self] = &[
        Self::Threads,
        Self::Fs,
        Self::Net,
        Self::Tls,
        Self::Db,
        Self::Process,
        Self::Clock,
        Self::Desktop,
        Self::HttpFfi,
        Self::StaticLink,
        Self::DynamicLink,
        Self::Simd,
        Self::NativeProfiler,
    ];

    /// Canonical string identifier used in `@when(capability.<name>)`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Threads => "threads",
            Self::Fs => "fs",
            Self::Net => "net",
            Self::Tls => "tls",
            Self::Db => "db",
            Self::Process => "process",
            Self::Clock => "clock",
            Self::Desktop => "desktop",
            Self::HttpFfi => "http_ffi",
            Self::StaticLink => "static_link",
            Self::DynamicLink => "dynamic_link",
            Self::Simd => "simd",
            Self::NativeProfiler => "native_profiler",
        }
    }

    /// Parses a canonical capability name.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == raw)
    }
}

/// Target capability flags mirroring P08 `CapabilitySet`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetCaps {
    /// OS thread support.
    pub threads: bool,
    /// Filesystem access.
    pub fs: bool,
    /// Network sockets.
    pub net: bool,
    /// TLS support.
    pub tls: bool,
    /// Embedded database support.
    pub db: bool,
    /// Subprocess spawning.
    pub process: bool,
    /// Wall/monotonic clock support.
    pub clock: bool,
    /// Desktop GUI integration.
    pub desktop: bool,
    /// Native HTTP FFI client support.
    pub http_ffi: bool,
    /// Static linking support.
    pub static_link: bool,
    /// Dynamic linking support.
    pub dynamic_link: bool,
    /// SIMD instruction support.
    pub simd: bool,
    /// Native profiler support.
    pub native_profiler: bool,
}

impl TargetCaps {
    /// Reads the capability flag corresponding to `cap`.
    pub const fn get(self, cap: TargetCap) -> bool {
        match cap {
            TargetCap::Threads => self.threads,
            TargetCap::Fs => self.fs,
            TargetCap::Net => self.net,
            TargetCap::Tls => self.tls,
            TargetCap::Db => self.db,
            TargetCap::Process => self.process,
            TargetCap::Clock => self.clock,
            TargetCap::Desktop => self.desktop,
            TargetCap::HttpFfi => self.http_ffi,
            TargetCap::StaticLink => self.static_link,
            TargetCap::DynamicLink => self.dynamic_link,
            TargetCap::Simd => self.simd,
            TargetCap::NativeProfiler => self.native_profiler,
        }
    }
}

const HOST_OS_CAPS: TargetCaps = TargetCaps {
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

const APPLE_DESKTOP_CAPS: TargetCaps = TargetCaps {
    static_link: false,
    ..HOST_OS_CAPS
};

const MOBILE_CAPS: TargetCaps = TargetCaps {
    desktop: false,
    http_ffi: false,
    process: false,
    static_link: false,
    ..HOST_OS_CAPS
};

const FREEBSD_CAPS: TargetCaps = TargetCaps {
    http_ffi: false,
    desktop: false,
    ..HOST_OS_CAPS
};

const LINUX_EMBEDDED_CAPS: TargetCaps = TargetCaps {
    desktop: false,
    http_ffi: false,
    ..HOST_OS_CAPS
};

const WINDOWS_MINGW_CAPS: TargetCaps = TargetCaps {
    http_ffi: false,
    ..HOST_OS_CAPS
};

const FREESTANDING_CAPS: TargetCaps = TargetCaps {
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

const WASM_BROWSER_CAPS: TargetCaps = TargetCaps {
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

const WASM_WASI_CAPS: TargetCaps = TargetCaps {
    fs: true,
    clock: true,
    process: true,
    ..WASM_BROWSER_CAPS
};

const WASM64_CAPS: TargetCaps = TargetCaps {
    simd: true,
    ..WASM_BROWSER_CAPS
};

/// Static target descriptor subset mirroring P08 `slime_llvm::targets::TARGETS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetProfile {
    /// Canonical P08 target identifier.
    pub id: &'static str,
    /// Canonical LLVM target triple.
    pub triple: &'static str,
    /// Accepted alternate target identifiers or triples.
    pub aliases: &'static [&'static str],
    /// CPU architecture.
    pub arch: TargetArch,
    /// Operating system or runtime environment.
    pub os: TargetOs,
    /// ABI or libc environment.
    pub env: TargetEnv,
    /// Compiler support tier.
    pub tier: TargetTier,
    /// Pointer width in bits (32 or 64).
    pub pointer_width: u16,
    /// Static target capability flags.
    pub caps: TargetCaps,
}

impl TargetProfile {
    /// Platform family grouping derived from `os`.
    pub const fn family(&self) -> TargetFamily {
        self.os.family()
    }

    /// Coarse native vs web target kind derived from `os`.
    pub const fn kind(&self) -> TargetKindName {
        self.os.kind()
    }

    /// Returns whether `self` satisfies `field == value`.
    pub fn matches_field(&self, field: TargetField, value: TargetValue) -> bool {
        match (field, value) {
            (TargetField::Id, TargetValue::Id(id)) => self.id == id,
            (TargetField::Arch, TargetValue::Arch(arch)) => self.arch == arch,
            (TargetField::Os, TargetValue::Os(os)) => self.os == os,
            (TargetField::Env, TargetValue::Env(env)) => self.env == env,
            (TargetField::Family, TargetValue::Family(fam)) => self.family() == fam,
            (TargetField::PointerWidth, TargetValue::PointerWidth(w)) => self.pointer_width == w,
            (TargetField::Tier, TargetValue::Tier(tier)) => self.tier == tier,
            (TargetField::Kind, TargetValue::Kind(kind)) => self.kind() == kind,
            _ => false,
        }
    }
}

/// Complete table of all 29 P08 target profiles.
pub const ALL_TARGETS: &[TargetProfile] = &[
    TargetProfile {
        id: "linux-x86_64-gnu",
        triple: "x86_64-unknown-linux-gnu",
        aliases: &["x86_64-pc-linux-gnu", "x86_64-linux-gnu"],
        arch: TargetArch::X86_64,
        os: TargetOs::Linux,
        env: TargetEnv::Gnu,
        tier: TargetTier::Tier1,
        pointer_width: 64,
        caps: HOST_OS_CAPS,
    },
    TargetProfile {
        id: "linux-x86_64-musl",
        triple: "x86_64-unknown-linux-musl",
        aliases: &["x86_64-linux-musl"],
        arch: TargetArch::X86_64,
        os: TargetOs::Linux,
        env: TargetEnv::Musl,
        tier: TargetTier::Tier2,
        pointer_width: 64,
        caps: LINUX_EMBEDDED_CAPS,
    },
    TargetProfile {
        id: "macos-x86_64",
        triple: "x86_64-apple-darwin",
        aliases: &["x86_64-darwin"],
        arch: TargetArch::X86_64,
        os: TargetOs::Macos,
        env: TargetEnv::Apple,
        tier: TargetTier::Tier1,
        pointer_width: 64,
        caps: APPLE_DESKTOP_CAPS,
    },
    TargetProfile {
        id: "windows-x86_64-msvc",
        triple: "x86_64-pc-windows-msvc",
        aliases: &["windows-x86_64", "x86_64-windows-msvc"],
        arch: TargetArch::X86_64,
        os: TargetOs::Windows,
        env: TargetEnv::Msvc,
        tier: TargetTier::Tier1,
        pointer_width: 64,
        caps: HOST_OS_CAPS,
    },
    TargetProfile {
        id: "windows-x86_64-gnu",
        triple: "x86_64-pc-windows-gnu",
        aliases: &["x86_64-w64-mingw32"],
        arch: TargetArch::X86_64,
        os: TargetOs::Windows,
        env: TargetEnv::Gnu,
        tier: TargetTier::Tier2,
        pointer_width: 64,
        caps: WINDOWS_MINGW_CAPS,
    },
    TargetProfile {
        id: "freebsd-x86_64",
        triple: "x86_64-unknown-freebsd",
        aliases: &["x86_64-freebsd"],
        arch: TargetArch::X86_64,
        os: TargetOs::Freebsd,
        env: TargetEnv::Freebsd,
        tier: TargetTier::Tier3,
        pointer_width: 64,
        caps: FREEBSD_CAPS,
    },
    TargetProfile {
        id: "android-x86_64",
        triple: "x86_64-linux-android",
        aliases: &["x86_64-unknown-linux-android"],
        arch: TargetArch::X86_64,
        os: TargetOs::Android,
        env: TargetEnv::Android,
        tier: TargetTier::Tier3,
        pointer_width: 64,
        caps: MOBILE_CAPS,
    },
    TargetProfile {
        id: "linux-arm64-gnu",
        triple: "aarch64-unknown-linux-gnu",
        aliases: &["aarch64-linux-gnu", "arm64-linux-gnu"],
        arch: TargetArch::Aarch64,
        os: TargetOs::Linux,
        env: TargetEnv::Gnu,
        tier: TargetTier::Tier1,
        pointer_width: 64,
        caps: HOST_OS_CAPS,
    },
    TargetProfile {
        id: "linux-arm64-musl",
        triple: "aarch64-unknown-linux-musl",
        aliases: &["aarch64-linux-musl"],
        arch: TargetArch::Aarch64,
        os: TargetOs::Linux,
        env: TargetEnv::Musl,
        tier: TargetTier::Tier2,
        pointer_width: 64,
        caps: LINUX_EMBEDDED_CAPS,
    },
    TargetProfile {
        id: "macos-arm64",
        triple: "arm64-apple-darwin",
        aliases: &["aarch64-apple-darwin"],
        arch: TargetArch::Aarch64,
        os: TargetOs::Macos,
        env: TargetEnv::Apple,
        tier: TargetTier::Tier1,
        pointer_width: 64,
        caps: APPLE_DESKTOP_CAPS,
    },
    TargetProfile {
        id: "ios-arm64",
        triple: "aarch64-apple-ios",
        aliases: &["arm64-apple-ios"],
        arch: TargetArch::Aarch64,
        os: TargetOs::Ios,
        env: TargetEnv::Apple,
        tier: TargetTier::Tier3,
        pointer_width: 64,
        caps: MOBILE_CAPS,
    },
    TargetProfile {
        id: "android-arm64",
        triple: "aarch64-linux-android",
        aliases: &["arm64-linux-android", "aarch64-unknown-linux-android"],
        arch: TargetArch::Aarch64,
        os: TargetOs::Android,
        env: TargetEnv::Android,
        tier: TargetTier::Tier3,
        pointer_width: 64,
        caps: MOBILE_CAPS,
    },
    TargetProfile {
        id: "windows-arm64-msvc",
        triple: "aarch64-pc-windows-msvc",
        aliases: &["arm64-pc-windows-msvc"],
        arch: TargetArch::Aarch64,
        os: TargetOs::Windows,
        env: TargetEnv::Msvc,
        tier: TargetTier::Tier3,
        pointer_width: 64,
        caps: LINUX_EMBEDDED_CAPS,
    },
    TargetProfile {
        id: "freebsd-arm64",
        triple: "aarch64-unknown-freebsd",
        aliases: &["aarch64-freebsd"],
        arch: TargetArch::Aarch64,
        os: TargetOs::Freebsd,
        env: TargetEnv::Freebsd,
        tier: TargetTier::Tier3,
        pointer_width: 64,
        caps: FREEBSD_CAPS,
    },
    TargetProfile {
        id: "linux-riscv64-gnu",
        triple: "riscv64-unknown-linux-gnu",
        aliases: &["riscv64gc-unknown-linux-gnu", "riscv64-linux-gnu"],
        arch: TargetArch::Riscv64,
        os: TargetOs::Linux,
        env: TargetEnv::Gnu,
        tier: TargetTier::Tier2,
        pointer_width: 64,
        caps: LINUX_EMBEDDED_CAPS,
    },
    TargetProfile {
        id: "linux-riscv64-musl",
        triple: "riscv64-unknown-linux-musl",
        aliases: &["riscv64gc-unknown-linux-musl", "riscv64-linux-musl"],
        arch: TargetArch::Riscv64,
        os: TargetOs::Linux,
        env: TargetEnv::Musl,
        tier: TargetTier::Tier3,
        pointer_width: 64,
        caps: LINUX_EMBEDDED_CAPS,
    },
    TargetProfile {
        id: "linux-riscv32-gnu",
        triple: "riscv32-unknown-linux-gnu",
        aliases: &["riscv32imac-unknown-linux-gnu", "riscv32-linux-gnu"],
        arch: TargetArch::Riscv32,
        os: TargetOs::Linux,
        env: TargetEnv::Gnu,
        tier: TargetTier::Tier3,
        pointer_width: 32,
        caps: LINUX_EMBEDDED_CAPS,
    },
    TargetProfile {
        id: "riscv32-none-elf",
        triple: "riscv32-unknown-none-elf",
        aliases: &["riscv32imac-unknown-none-elf", "riscv32-none-elf"],
        arch: TargetArch::Riscv32,
        os: TargetOs::None,
        env: TargetEnv::Elf,
        tier: TargetTier::Tier3,
        pointer_width: 32,
        caps: FREESTANDING_CAPS,
    },
    TargetProfile {
        id: "linux-armv7-gnueabihf",
        triple: "armv7-unknown-linux-gnueabihf",
        aliases: &["arm-unknown-linux-gnueabihf", "armv7-linux-gnueabihf"],
        arch: TargetArch::Arm32,
        os: TargetOs::Linux,
        env: TargetEnv::Eabihf,
        tier: TargetTier::Tier2,
        pointer_width: 32,
        caps: LINUX_EMBEDDED_CAPS,
    },
    TargetProfile {
        id: "linux-armv7-musleabihf",
        triple: "armv7-unknown-linux-musleabihf",
        aliases: &["arm-unknown-linux-musleabihf"],
        arch: TargetArch::Arm32,
        os: TargetOs::Linux,
        env: TargetEnv::Musl,
        tier: TargetTier::Tier3,
        pointer_width: 32,
        caps: LINUX_EMBEDDED_CAPS,
    },
    TargetProfile {
        id: "android-armv7",
        triple: "armv7-linux-androideabi",
        aliases: &["armv7a-linux-androideabi"],
        arch: TargetArch::Arm32,
        os: TargetOs::Android,
        env: TargetEnv::Android,
        tier: TargetTier::Tier3,
        pointer_width: 32,
        caps: MOBILE_CAPS,
    },
    TargetProfile {
        id: "thumbv7em-none-eabihf",
        triple: "thumbv7em-none-eabihf",
        aliases: &["cortex-m4f", "cortex-m7f"],
        arch: TargetArch::Thumb,
        os: TargetOs::None,
        env: TargetEnv::Eabihf,
        tier: TargetTier::Tier3,
        pointer_width: 32,
        caps: FREESTANDING_CAPS,
    },
    TargetProfile {
        id: "thumbv6m-none-eabi",
        triple: "thumbv6m-none-eabi",
        aliases: &["cortex-m0", "cortex-m0+"],
        arch: TargetArch::Thumb,
        os: TargetOs::None,
        env: TargetEnv::Eabi,
        tier: TargetTier::Tier3,
        pointer_width: 32,
        caps: FREESTANDING_CAPS,
    },
    TargetProfile {
        id: "wasm32-browser",
        triple: "wasm32-unknown-unknown",
        aliases: &["wasm32", "web", "browser"],
        arch: TargetArch::Wasm32,
        os: TargetOs::Browser,
        env: TargetEnv::Unknown,
        tier: TargetTier::Tier1,
        pointer_width: 32,
        caps: WASM_BROWSER_CAPS,
    },
    TargetProfile {
        id: "wasm32-wasip1",
        triple: "wasm32-wasip1",
        aliases: &["wasm32-wasi", "wasi"],
        arch: TargetArch::Wasm32,
        os: TargetOs::Wasi,
        env: TargetEnv::WasiP1,
        tier: TargetTier::Tier2,
        pointer_width: 32,
        caps: WASM_WASI_CAPS,
    },
    TargetProfile {
        id: "wasm32-wasip2",
        triple: "wasm32-wasip2",
        aliases: &["wasip2"],
        arch: TargetArch::Wasm32,
        os: TargetOs::Wasi,
        env: TargetEnv::WasiP2,
        tier: TargetTier::Tier2,
        pointer_width: 32,
        caps: WASM_WASI_CAPS,
    },
    TargetProfile {
        id: "wasm64-unknown-unknown",
        triple: "wasm64-unknown-unknown",
        aliases: &["wasm64", "memory64"],
        arch: TargetArch::Wasm64,
        os: TargetOs::Browser,
        env: TargetEnv::Unknown,
        tier: TargetTier::Tier3,
        pointer_width: 64,
        caps: WASM64_CAPS,
    },
    TargetProfile {
        id: "xtensa-esp32-none-elf",
        triple: "xtensa-esp32-none-elf",
        aliases: &["esp32", "xtensa-esp32"],
        arch: TargetArch::Xtensa,
        os: TargetOs::None,
        env: TargetEnv::Elf,
        tier: TargetTier::Planned,
        pointer_width: 32,
        caps: FREESTANDING_CAPS,
    },
    TargetProfile {
        id: "xtensa-esp32s3-none-elf",
        triple: "xtensa-esp32s3-none-elf",
        aliases: &["esp32s3", "xtensa-esp32s3"],
        arch: TargetArch::Xtensa,
        os: TargetOs::None,
        env: TargetEnv::Elf,
        tier: TargetTier::Planned,
        pointer_width: 32,
        caps: FREESTANDING_CAPS,
    },
];

/// Looks up a target profile by canonical ID, LLVM triple, or registered alias.
pub fn lookup_target_profile(raw: &str) -> Option<&'static TargetProfile> {
    let key = raw.trim().to_ascii_lowercase();
    ALL_TARGETS.iter().find(|t| {
        t.id == key
            || t.triple == key
            || t.aliases.iter().any(|a| *a == key)
    })
}

/// Returns the host machine's matching P08 profile.
pub fn host_target_profile() -> &'static TargetProfile {
    let id = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "aarch64") => "linux-arm64-gnu",
        ("linux", "x86_64") => "linux-x86_64-gnu",
        ("windows", "aarch64") => "windows-arm64-msvc",
        ("windows", "x86_64") => "windows-x86_64-msvc",
        ("freebsd", "aarch64") => "freebsd-arm64",
        ("freebsd", "x86_64") => "freebsd-x86_64",
        _ => "linux-x86_64-gnu",
    };
    lookup_target_profile(id).expect("host target profile is in ALL_TARGETS")
}

/// Active target, capability, and feature evaluation context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetContext {
    /// Active target profile being compiled or checked.
    pub profile: &'static TargetProfile,
    /// Active enabled package feature names.
    pub features: BTreeSet<String>,
    /// Declared package features (`Some` inside a package with `slime.toml`).
    pub declared_features: Option<BTreeSet<String>>,
    /// Symmetric conflict pairs declared in `[features.<name>].conflicts`.
    pub feature_conflicts: Vec<(String, String)>,
    /// Transitively closed `(from, to)` local feature enablement edges from `[features.<name>].enables`.
    pub feature_enables: Vec<(String, String)>,
}

impl TargetContext {
    /// Builds a context for `profile` with the given enabled `features`.
    pub fn from_profile(profile: &'static TargetProfile, features: BTreeSet<String>) -> Self {
        Self {
            profile,
            features,
            declared_features: None,
            feature_conflicts: Vec::new(),
            feature_enables: Vec::new(),
        }
    }

    /// Builds a default context for a 32-bit Wasm or host native target.
    pub fn for_pointer_width(is_w32: bool) -> Self {
        let profile = if is_w32 {
            lookup_target_profile("wasm32-browser").expect("wasm32-browser exists")
        } else {
            host_target_profile()
        };
        Self::from_profile(profile, BTreeSet::new())
    }

    /// Builds a context for the host machine with no features enabled.
    pub fn host_native() -> Self {
        Self::from_profile(host_target_profile(), BTreeSet::new())
    }

    /// Attaches declared package features and conflict pairs for validation and solving.
    pub fn with_declared_features(
        mut self,
        declared: BTreeSet<String>,
        conflicts: Vec<(String, String)>,
    ) -> Self {
        self.declared_features = Some(declared);
        self.feature_conflicts = conflicts;
        self
    }

    /// Attaches transitively closed local feature `enables` edges for exact solving.
    pub fn with_feature_enables(mut self, enables: Vec<(String, String)>) -> Self {
        self.feature_enables = enables;
        self
    }

    /// Replaces the enabled feature set.
    pub fn with_features(mut self, features: impl IntoIterator<Item = String>) -> Self {
        self.features = features.into_iter().collect();
        self
    }
}

/// Typed selector field on `target.<field>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetField {
    /// Canonical P08 target ID.
    Id,
    /// CPU architecture.
    Arch,
    /// Operating system or runtime environment.
    Os,
    /// ABI or libc environment.
    Env,
    /// Derived platform family grouping.
    Family,
    /// Pointer width in bits.
    PointerWidth,
    /// Support tier.
    Tier,
    /// Coarse native vs web target kind.
    Kind,
}

impl TargetField {
    /// Canonical field name after `target.`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Arch => "arch",
            Self::Os => "os",
            Self::Env => "env",
            Self::Family => "family",
            Self::PointerWidth => "pointer_width",
            Self::Tier => "tier",
            Self::Kind => "kind",
        }
    }

    /// Parses a `target.<field>` selector name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "id" => Some(Self::Id),
            "arch" => Some(Self::Arch),
            "os" => Some(Self::Os),
            "env" => Some(Self::Env),
            "family" => Some(Self::Family),
            "pointer_width" => Some(Self::PointerWidth),
            "tier" => Some(Self::Tier),
            "kind" => Some(Self::Kind),
            _ => None,
        }
    }
}

/// Typed literal value for a [`TargetField`] comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetValue {
    /// Canonical P08 target ID literal.
    Id(&'static str),
    /// Architecture literal.
    Arch(TargetArch),
    /// OS literal.
    Os(TargetOs),
    /// ABI environment literal.
    Env(TargetEnv),
    /// Platform family literal.
    Family(TargetFamily),
    /// Pointer width literal in bits.
    PointerWidth(u16),
    /// Support tier literal.
    Tier(TargetTier),
    /// Package target kind literal.
    Kind(TargetKindName),
}

impl fmt::Display for TargetValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Id(id) => write!(f, "\"{id}\""),
            Self::Arch(v) => write!(f, "\"{}\"", v.as_str()),
            Self::Os(v) => write!(f, "\"{}\"", v.as_str()),
            Self::Env(v) => write!(f, "\"{}\"", v.as_str()),
            Self::Family(v) => write!(f, "\"{}\"", v.as_str()),
            Self::PointerWidth(w) => write!(f, "{w}"),
            Self::Tier(v) => write!(f, "\"{}\"", v.as_str()),
            Self::Kind(v) => write!(f, "\"{}\"", v.as_str()),
        }
    }
}

/// Typed boolean condition over targets, target capabilities, and package features.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TargetCond {
    /// Constant boolean literal.
    Bool(bool),
    /// Comparison against a `target.<field>` selector.
    TargetCmp {
        /// Selector field being compared.
        field: TargetField,
        /// Expected typed value.
        value: TargetValue,
        /// True for `!=`, false for `==`.
        negated: bool,
    },
    /// Target capability predicate (`capability.<name>`).
    Cap(TargetCap),
    /// Package feature predicate (`feature("<name>")`).
    Feature(String),
    /// Logical negation (`!c` or `not(c)`).
    Not(Box<TargetCond>),
    /// Logical conjunction (`&&` or `all(...)`).
    All(Vec<TargetCond>),
    /// Logical disjunction (`||` or `any(...)`).
    Any(Vec<TargetCond>),
}

impl TargetCond {
    /// Evaluates this condition against `ctx`.
    pub fn eval(&self, ctx: &TargetContext) -> bool {
        self.eval_with_features(ctx.profile, &ctx.features)
    }

    /// Evaluates this condition against an explicit `profile` and `features` set.
    pub fn eval_with_features(
        &self,
        profile: &TargetProfile,
        features: &BTreeSet<String>,
    ) -> bool {
        match self {
            Self::Bool(b) => *b,
            Self::TargetCmp {
                field,
                value,
                negated,
            } => {
                let matched = profile.matches_field(*field, *value);
                if *negated { !matched } else { matched }
            }
            Self::Cap(cap) => profile.caps.get(*cap),
            Self::Feature(name) => features.contains(name),
            Self::Not(inner) => !inner.eval_with_features(profile, features),
            Self::All(items) => items.iter().all(|c| c.eval_with_features(profile, features)),
            Self::Any(items) => items.iter().any(|c| c.eval_with_features(profile, features)),
        }
    }

    /// Constant-folds all target and capability predicates against `profile`, leaving only
    /// surviving feature predicates for that target.
    pub fn simplify_for_profile(&self, profile: &TargetProfile) -> Self {
        match self {
            Self::Bool(b) => Self::Bool(*b),
            Self::TargetCmp {
                field,
                value,
                negated,
            } => {
                let matched = profile.matches_field(*field, *value);
                Self::Bool(if *negated { !matched } else { matched })
            }
            Self::Cap(cap) => Self::Bool(profile.caps.get(*cap)),
            Self::Feature(name) => Self::Feature(name.clone()),
            Self::Not(inner) => match inner.simplify_for_profile(profile) {
                Self::Bool(b) => Self::Bool(!b),
                Self::Not(double) => *double,
                other => Self::Not(Box::new(other)),
            },
            Self::All(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item.simplify_for_profile(profile) {
                        Self::Bool(false) => return Self::Bool(false),
                        Self::Bool(true) => {}
                        other => out.push(other),
                    }
                }
                match out.len() {
                    0 => Self::Bool(true),
                    1 => out.remove(0),
                    _ => Self::All(out),
                }
            }
            Self::Any(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item.simplify_for_profile(profile) {
                        Self::Bool(true) => return Self::Bool(true),
                        Self::Bool(false) => {}
                        other => out.push(other),
                    }
                }
                match out.len() {
                    0 => Self::Bool(false),
                    1 => out.remove(0),
                    _ => Self::Any(out),
                }
            }
        }
    }

    /// Collects every feature name referenced anywhere in this condition.
    pub fn collect_features(&self, out: &mut BTreeSet<String>) {
        match self {
            Self::Feature(name) => {
                out.insert(name.clone());
            }
            Self::Not(inner) => inner.collect_features(out),
            Self::All(items) | Self::Any(items) => {
                for item in items {
                    item.collect_features(out);
                }
            }
            Self::Bool(_) | Self::TargetCmp { .. } | Self::Cap(_) => {}
        }
    }

    /// Returns `true` if this condition references at least one `feature(...)` predicate.
    pub fn mentions_feature(&self) -> bool {
        match self {
            Self::Feature(_) => true,
            Self::Not(inner) => inner.mentions_feature(),
            Self::All(items) | Self::Any(items) => items.iter().any(Self::mentions_feature),
            Self::Bool(_) | Self::TargetCmp { .. } | Self::Cap(_) => false,
        }
    }

    /// Returns `false` if any `feature("...")` predicate appears under an odd number of negations.
    ///
    /// A monotone condition can never flip from `true` to `false` when more features are enabled.
    pub fn is_feature_monotone(&self) -> bool {
        self.is_feature_monotone_with_polarity(true)
    }

    fn is_feature_monotone_with_polarity(&self, positive: bool) -> bool {
        match self {
            Self::Feature(_) => positive,
            Self::Not(inner) => inner.is_feature_monotone_with_polarity(!positive),
            Self::All(items) | Self::Any(items) => items
                .iter()
                .all(|item| item.is_feature_monotone_with_polarity(positive)),
            Self::Bool(_) | Self::TargetCmp { .. } | Self::Cap(_) => true,
        }
    }

    /// Returns the simplified conjunction `a && b`.
    pub fn conjoin(a: Self, b: Self) -> Self {
        match (a, b) {
            (Self::Bool(false), _) | (_, Self::Bool(false)) => Self::Bool(false),
            (Self::Bool(true), other) | (other, Self::Bool(true)) => other,
            (Self::All(mut xs), Self::All(ys)) => {
                xs.extend(ys);
                Self::All(xs)
            }
            (Self::All(mut xs), other) => {
                xs.push(other);
                Self::All(xs)
            }
            (other, Self::All(mut ys)) => {
                ys.insert(0, other);
                Self::All(ys)
            }
            (lhs, rhs) => Self::All(vec![lhs, rhs]),
        }
    }

    /// Returns the simplified disjunction `a || b`.
    pub fn disjoin(a: Self, b: Self) -> Self {
        match (a, b) {
            (Self::Bool(true), _) | (_, Self::Bool(true)) => Self::Bool(true),
            (Self::Bool(false), other) | (other, Self::Bool(false)) => other,
            (Self::Any(mut xs), Self::Any(ys)) => {
                xs.extend(ys);
                Self::Any(xs)
            }
            (Self::Any(mut xs), other) => {
                xs.push(other);
                Self::Any(xs)
            }
            (other, Self::Any(mut ys)) => {
                ys.insert(0, other);
                Self::Any(ys)
            }
            (lhs, rhs) => Self::Any(vec![lhs, rhs]),
        }
    }

    /// Returns the simplified logical negation `!self`.
    pub fn negate(self) -> Self {
        match self {
            Self::Bool(b) => Self::Bool(!b),
            Self::Not(inner) => *inner,
            Self::TargetCmp {
                field,
                value,
                negated,
            } => Self::TargetCmp {
                field,
                value,
                negated: !negated,
            },
            other => Self::Not(Box::new(other)),
        }
    }

    /// Renders this condition in canonical Slime syntax.
    pub fn format_cond(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::TargetCmp {
                field,
                value,
                negated,
            } => {
                let op = if *negated { "!=" } else { "==" };
                format!("target.{} {op} {value}", field.as_str())
            }
            Self::Cap(cap) => format!("capability.{}", cap.as_str()),
            Self::Feature(name) => format!("feature(\"{name}\")"),
            Self::Not(inner) => format!("!{}", inner.format_atom()),
            Self::All(items) => {
                if items.is_empty() {
                    "true".to_owned()
                } else {
                    items
                        .iter()
                        .map(|c| match c {
                            Self::Any(_) => format!("({})", c.format_cond()),
                            _ => c.format_cond(),
                        })
                        .collect::<Vec<_>>()
                        .join(" && ")
                }
            }
            Self::Any(items) => {
                if items.is_empty() {
                    "false".to_owned()
                } else {
                    items
                        .iter()
                        .map(Self::format_cond)
                        .collect::<Vec<_>>()
                        .join(" || ")
                }
            }
        }
    }

    fn format_atom(&self) -> String {
        match self {
            Self::All(_) | Self::Any(_) | Self::TargetCmp { .. } => {
                format!("({})", self.format_cond())
            }
            _ => self.format_cond(),
        }
    }
}

impl fmt::Display for TargetCond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_cond())
    }
}

/// Validates a Slime package feature name (`[A-Za-z_][A-Za-z0-9_-]*`).
pub fn is_valid_feature_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
}
