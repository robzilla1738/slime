//! Built-in symbols, GPU resources and definition kinds.

use super::*;

/// Opaque GPU resources passed by identity between shader functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuResource {
    /// Two-dimensional floating-point texture.
    Texture2d,
    /// Floating-point cube map.
    TextureCube,
    /// Two-dimensional depth texture.
    DepthTexture2d,
    /// Filtering sampler.
    Sampler,
    /// Depth comparison sampler.
    ComparisonSampler,
}

impl GpuResource {
    /// Canonical spelling including the sample type.
    pub const fn spelling(self) -> &'static str {
        match self {
            Self::Texture2d => "texture2d<f32>",
            Self::TextureCube => "texturecube<f32>",
            Self::DepthTexture2d => "depth_texture2d",
            Self::Sampler => "sampler",
            Self::ComparisonSampler => "comparison_sampler",
        }
    }
}

/// Built-in types, constructors, capabilities, and prelude functions recognized by Slime v0.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinSym {
    /// A GPU-only parameter type.
    GpuResource(GpuResource),
    /// `gpu_buf<T>` shader storage buffer binding handle.
    GpuBuf,
    /// `gpu_columns<T>` SoA GPU column storage binding handle.
    GpuColumns,
    /// Horizontal fragment derivative.
    Dpdx,
    /// Vertical fragment derivative.
    Dpdy,
    /// Sum of absolute fragment derivatives.
    Fwidth,
    /// Discard the current fragment.
    Discard,
    // Scalar primitives
    /// `bool`
    Bool,
    /// `i8`
    I8,
    /// `i16`
    I16,
    /// `i32`
    I32,
    /// `i64`
    I64,
    /// `i128`
    I128,
    /// `isize`
    Isize,
    /// `u8`
    U8,
    /// `u16`
    U16,
    /// `u32`
    U32,
    /// `u64`
    U64,
    /// `u128`
    U128,
    /// `usize`
    Usize,
    /// `f16` (IEEE-754 binary16)
    F16,
    /// `bf16` (bfloat16)
    Bf16,
    /// `f32`
    F32,
    /// `f64`
    F64,
    /// `char`
    Char,
    /// `str`
    Str,
    /// Contextual read-only borrowed view `view T`.
    View,
    /// Contextual exclusive mutable borrowed view `mut T`.
    MutView,
    /// `String`
    String,

    // Math types
    /// `vec2` / `vec2f`
    Vec2f,
    /// `vec3` / `vec3f`
    Vec3f,
    /// `vec4` / `vec4f`
    Vec4f,
    /// `vec2i`
    Vec2i,
    /// `vec3i`
    Vec3i,
    /// `vec4i`
    Vec4i,
    /// `vec2u`
    Vec2u,
    /// `vec3u`
    Vec3u,
    /// `vec4u`
    Vec4u,
    /// `mat2`
    Mat2,
    /// `mat3`
    Mat3,
    /// `mat4`
    Mat4,

    // Built-in generic & collection types
    /// `Range<T>`
    Range,
    /// `Iter<T>`
    Iter,
    /// `Option<T>`
    Option,
    /// `Result<T, E>`
    Result,
    /// `Vec<T>`
    Vec,
    /// `table<T>`
    Table,
    /// `columns<T>` (handle-free SoA columns) and `columns<T, f1, f2, ...>` (projected view)
    Columns,
    /// `Id<T>`
    Id,
    /// `Map<K, V>`
    Map,
    /// `Set<T>`
    Set,
    /// `StrSpan` (8-byte `@copy` UTF-8 span `(start: u32, len: u32)`)
    StrSpan,
    /// `ByteSpan` (8-byte `@copy` byte span `(start: u32, len: u32)`)
    ByteSpan,
    /// `StrSpan64` (16-byte `@copy` UTF-8 span `(start: u64, len: u64)`)
    StrSpan64,
    /// `Owned<V>` (self-owning immutable buffer paired with `view struct V`)
    Owned,
    /// `FmtError` (`@copy` enum returned by `@no_alloc` `fmt_into`).
    FmtError,
    /// `Shared<T>` (atomic refcounted acyclic handle).
    Shared,
    /// `Weak<T>` (non-owning weak handle paired with `Shared<T>`).
    Weak,
    /// `Box<dyn Trait>` (owned heap trait object).
    Box,
    /// `dyn Trait` (borrowed fat-pointer trait object).
    DynTrait,
    /// `Fn(A) -> R` (stored immutable closure).
    ClosureFn,
    /// `FnMut(A) -> R` (stored mutable closure).
    ClosureFnMut,
    /// `FnOnce(A) -> R` (stored consuming closure).
    ClosureFnOnce,
    /// `Ptr<T>` (immutable raw C pointer, `trusted = true` only).
    Ptr,
    /// `MutPtr<T>` (mutable raw C pointer, `trusted = true` only).
    MutPtr,
    /// `Secret<T>` (redacted value disallowed in `print`/`println`/`fmt_into`/interpolation).
    Secret,
    /// `Wrapping<T>` explicit modular integer wrapper.
    Wrapping,
    /// `Saturating<T>` explicit clamping integer wrapper.
    Saturating,
    /// `Decimal` exact base-10 fixed-scale money type (`i128` mantissa, scale `0..=38`).
    Decimal,
    /// `BigInt` arbitrary-precision signed integer.
    BigInt,
    /// Contextual `stored table<T>` / `stored Map<K, V>` persistence marker.
    Stored,
    /// `Chan<T>` bounded MPMC channel handle.
    Chan,
    /// `RecvState<T>` (`Item(T) | Empty | Closed`).
    RecvState,
    /// `SendOwnedResult<T>` (`Ok | Full(T) | Closed(T)`).
    SendOwnedResult,
    /// `RecvWaitResult<T>` (`Item(T) | Closed | TimedOut | Cancelled`).
    RecvWaitResult,
    /// `SendWaitResult<T>` (`Ok | Closed(T) | TimedOut(T) | Cancelled(T)`).
    SendWaitResult,
    /// `WaitEvent<T>` (`Visitor(TcpStream) | Ready(Vec<usize>) | Message(T) | TimeUp`).
    WaitEvent,
    /// `IoError` (`@copy` filesystem/network error enum).
    IoError,
    /// `DbError` (`@copy` database error enum).
    DbError,
    /// `FsMeta` (`@copy` filesystem metadata token struct).
    FsMeta,
    /// `SockAddr` (`@copy` IPv4 socket address struct).
    SockAddr,
    /// `@linear` owned file handle.
    File,
    /// `@linear` owned TCP listener handle.
    TcpListener,
    /// `@linear` owned TCP stream handle.
    TcpStream,
    /// `@linear` owned database connection handle (`!Send`).
    DbConn,
    /// `@linear` owned prepared statement handle (`!Send`).
    DbStmt,
    /// `@linear` owned database transaction handle (`!Send`).
    DbTx,
    /// `@linear` owned query result rows handle (`!Send`).
    DbRows,
    /// `HttpReq` parsed HTTP/1.1 request handle.
    HttpReq,
    /// `WsSession` RFC 6455 WebSocket session handle.
    WsSession,
    /// `WsFrame` decoded RFC 6455 WebSocket frame handle.
    WsFrame,
    /// `TlsServerCtx` TLS server context handle.
    TlsServerCtx,
    /// `TlsClientCtx` TLS client context handle.
    TlsClientCtx,
    /// `TlsStream` established TLS stream handle.
    TlsStream,
    /// `DesktopWindow` owned native desktop window handle (`!Send`).
    DesktopWindow,
    /// `PickedFile` single-file handle granted by an open/save dialog (`!Send`).
    PickedFile,
    /// `Lock<T>` fair FIFO ticket lock handle.
    Lock,
    /// `OnceLock<T>` thread-safe lazy once-initialized cell handle.
    OnceLock,
    /// `AtomicU64` sequentially-consistent atomic counter.
    AtomicU64,
    /// `AtomicBool` sequentially-consistent atomic flag.
    AtomicBool,
    /// Static `TaskScope` inspection namespace for the enclosing structured task scope.
    TaskScope,
    /// `embed("relative/path")` compile-time byte-slice embedding.
    FnEmbed,
    /// `sql_check.<T>("SELECT ...")` comptime SQL schema validation.
    FnSqlCheck,
    /// Contextual `tasks { ... }` structured concurrency scope.
    FnTasks,
    /// Contextual `race { ... }` first-to-finish cancellable task race.
    FnRace,
    /// Contextual `select { ... }` multi-channel wait.
    FnSelect,
    /// Contextual `spawn { ... }` child task inside `tasks { ... }`.
    FnSpawn,
    /// Contextual `par for ...` deterministic parallel reduction.
    FnParFor,
    /// `Tape<I>`
    Tape,
    /// `Run<W, I>`
    Run,
    /// `Branch<W, I, P>`
    Branch,
    /// `DiffWitness<T>`
    DiffWitness,
    /// `TableStats`
    TableStats,
    /// `CapacityError`
    CapacityError,
    /// `HistoryError`
    HistoryError,
    /// `TapeError`
    TapeError,
    /// `CheckError`
    CheckError,

    // Built-in enum constructors
    /// `Some(v)`
    Some,
    /// `None`
    None,
    /// `Ok(v)`
    Ok,
    /// `Err(e)`
    Err,

    // Built-in marker/core traits
    /// `Copy`, `Eq`, `Ord`, `Hash`, `Default`, `Display`, `Debug`, `Sized`
    CoreTrait,

    // Standard capabilities
    /// `Gpu`
    CapGpu,
    /// `Window`
    CapWindow,
    /// `Input`
    CapInput,
    /// `Audio`
    CapAudio,
    /// `Clock`
    CapClock,
    /// `Fs`
    CapFs,
    /// `Net`
    CapNet,
    /// `Random`
    CapRandom,
    /// `Env`
    CapEnv,
    /// `Args`
    CapArgs,
    /// `Db`
    CapDb,
    /// `Console`
    CapConsole,
    /// `Stdio`
    CapStdio,
    /// `Desktop`
    CapDesktop,
    /// `Process`
    CapProcess,
    /// `Http`
    CapHttp,
    /// `Ws`
    CapWs,
    /// `Tls`
    CapTls,

    // Built-in math & simulation prelude functions
    /// `min(a, b)`
    FnMin,
    /// Exchange two mutable places.
    FnSwap,
    /// Put an owned value into a mutable place and return its old value.
    FnReplace,
    /// `max(a, b)`
    FnMax,
    /// `clamp(x, lo, hi)`
    FnClamp,
    /// `abs(x)`
    FnAbs,
    /// `sqrt(x)`
    FnSqrt,
    /// `sin(x)`
    FnSin,
    /// `cos(x)`
    FnCos,
    /// `tan(x)`
    FnTan,
    /// `atan(x)`
    FnAtan,
    /// `atan2(y, x)`
    FnAtan2,
    /// `hypot(x, y)`
    FnHypot,
    /// `length(v)`
    FnLength,
    /// `distance(a, b)`
    FnDistance,
    /// `asin(x)`
    FnAsin,
    /// `acos(x)`
    FnAcos,
    /// `sign(x)`
    FnSign,
    /// `exp2(x)`
    FnExp2,
    /// `refract(i, n, eta)`
    FnRefract,
    /// `fract(x)`, the displacement above the floor.
    FnFract,
    /// `reflect(incident, normal)`.
    FnReflect,
    /// `floor(x)`
    FnFloor,
    /// `ceil(x)`
    FnCeil,
    /// `round(x)`
    FnRound,
    /// Division rounded to nearest, ties to even.
    FnDivRn,
    /// `pow(x, y)`
    FnPow,
    /// `exp(x)`
    FnExp,
    /// `log(x)`
    FnLog,
    /// `log2(x)`
    FnLog2,
    /// `normalize(x)`
    FnNormalize,
    /// `dot(a, b)`
    FnDot,
    /// `cross(a, b)`
    FnCross,
    /// `lerp(a, b, t)` / `mix(a, b, t)`
    FnLerp,
    /// `smoothstep(e0, e1, x)`
    FnSmoothstep,
    /// `step(edge, x)`
    FnStep,
    /// `simulate(init, tape, ticks:, using:, params:)`
    FnSimulate,
    /// `replay(path)`
    FnReplay,
    /// `load_tape(path)`
    FnLoadTape,
    /// `print(value)`
    FnPrint,
    /// Read the current runtime's successful Slime heap allocation count.
    FnHeapAllocs,
    /// Cumulative successful allocation requests in bytes.
    FnHeapBytes,
    /// Current interpreter progress, zero in compiled programs.
    FnVmSteps,
    /// Nonempty buffer copies performed in this context.
    FnBufferCopies,
    /// `println()` / `println(value)`
    FnPrintln,
    /// `dbg(expr)` (dev/test only; prints file:line expr = value and returns expr)
    FnDbg,
    /// `fmt_into(mut buf: [u8], format_str) -> Result<str, FmtError>` (`@no_alloc`)
    FnFmtInto,
    /// Reverse-mode automatic differentiation `grad(f)(args...) -> (value, grads)`.
    FnGrad,
    /// Speculative deterministic fan-out `forks(start, count) |mut world, i| { ... }`.
    FnForks,
    /// GPU fused multiply-add.
    Fma,
}

impl BuiltinSym {
    /// Looks up a built-in symbol by unqualified identifier name.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "bool" => Self::Bool,
            "i8" => Self::I8,
            "i16" => Self::I16,
            "i32" => Self::I32,
            "i64" => Self::I64,
            "i128" => Self::I128,
            "isize" => Self::Isize,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "u128" => Self::U128,
            "usize" => Self::Usize,
            "f16" => Self::F16,
            "bf16" => Self::Bf16,
            "f32" => Self::F32,
            "f64" => Self::F64,
            "char" => Self::Char,
            "str" => Self::Str,
            "String" => Self::String,
            "vec2" | "vec2f" => Self::Vec2f,
            "vec3" | "vec3f" => Self::Vec3f,
            "vec4" | "vec4f" => Self::Vec4f,
            "vec2i" => Self::Vec2i,
            "vec3i" => Self::Vec3i,
            "vec4i" => Self::Vec4i,
            "vec2u" => Self::Vec2u,
            "vec3u" => Self::Vec3u,
            "vec4u" => Self::Vec4u,
            "mat2" => Self::Mat2,
            "mat3" => Self::Mat3,
            "mat4" => Self::Mat4,
            "texture2d" => Self::GpuResource(GpuResource::Texture2d),
            "texturecube" => Self::GpuResource(GpuResource::TextureCube),
            "depth_texture2d" => Self::GpuResource(GpuResource::DepthTexture2d),
            "sampler" => Self::GpuResource(GpuResource::Sampler),
            "comparison_sampler" => Self::GpuResource(GpuResource::ComparisonSampler),
            "dpdx" => Self::Dpdx,
            "dpdy" => Self::Dpdy,
            "fwidth" => Self::Fwidth,
            "fma" => Self::Fma,
            "discard" => Self::Discard,
            "Range" => Self::Range,
            "Iter" => Self::Iter,
            "Option" => Self::Option,
            "Result" => Self::Result,
            "Vec" => Self::Vec,
            "table" => Self::Table,
            "columns" => Self::Columns,
            "gpu_buf" => Self::GpuBuf,
            "gpu_columns" => Self::GpuColumns,
            "Id" => Self::Id,
            "Map" => Self::Map,
            "Set" => Self::Set,
            "StrSpan" => Self::StrSpan,
            "ByteSpan" => Self::ByteSpan,
            "StrSpan64" => Self::StrSpan64,
            "Owned" => Self::Owned,
            "FmtError" => Self::FmtError,
            "Shared" => Self::Shared,
            "Weak" => Self::Weak,
            "Box" => Self::Box,
            "Fn" => Self::ClosureFn,
            "FnMut" => Self::ClosureFnMut,
            "FnOnce" => Self::ClosureFnOnce,
            "Ptr" => Self::Ptr,
            "MutPtr" => Self::MutPtr,
            "Secret" => Self::Secret,
            "Wrapping" => Self::Wrapping,
            "Saturating" => Self::Saturating,
            "Decimal" => Self::Decimal,
            "BigInt" => Self::BigInt,
            "Chan" => Self::Chan,
            "RecvState" => Self::RecvState,
            "SendOwnedResult" => Self::SendOwnedResult,
            "RecvWaitResult" => Self::RecvWaitResult,
            "SendWaitResult" => Self::SendWaitResult,
            "WaitEvent" => Self::WaitEvent,
            "IoError" => Self::IoError,
            "DbError" => Self::DbError,
            "FsMeta" => Self::FsMeta,
            "SockAddr" => Self::SockAddr,
            "File" => Self::File,
            "TcpListener" => Self::TcpListener,
            "TcpStream" => Self::TcpStream,
            "DbConn" => Self::DbConn,
            "DbStmt" => Self::DbStmt,
            "DbTx" => Self::DbTx,
            "DbRows" => Self::DbRows,
            "HttpReq" => Self::HttpReq,
            "WsSession" => Self::WsSession,
            "WsFrame" => Self::WsFrame,
            "TlsServerCtx" => Self::TlsServerCtx,
            "TlsClientCtx" => Self::TlsClientCtx,
            "TlsStream" => Self::TlsStream,
            "DesktopWindow" => Self::DesktopWindow,
            "PickedFile" => Self::PickedFile,
            "Lock" => Self::Lock,
            "OnceLock" => Self::OnceLock,
            "AtomicU64" => Self::AtomicU64,
            "AtomicBool" => Self::AtomicBool,
            "TaskScope" => Self::TaskScope,
            "embed" => Self::FnEmbed,
            "sql_check" => Self::FnSqlCheck,
            "__slime_tasks" => Self::FnTasks,
            "__slime_race" => Self::FnRace,
            "__slime_select" => Self::FnSelect,
            "__slime_spawn" => Self::FnSpawn,
            "__slime_par_for" => Self::FnParFor,
            "Tape" => Self::Tape,
            "Run" => Self::Run,
            "Branch" => Self::Branch,
            "DiffWitness" => Self::DiffWitness,
            "TableStats" => Self::TableStats,
            "CapacityError" => Self::CapacityError,
            "HistoryError" => Self::HistoryError,
            "TapeError" => Self::TapeError,
            "CheckError" => Self::CheckError,
            "Some" => Self::Some,
            "None" => Self::None,
            "Ok" => Self::Ok,
            "Err" => Self::Err,
            "Copy" | "Eq" | "Ord" | "Hash" | "Default" | "Display" | "Debug" | "Sized" => {
                Self::CoreTrait
            }
            "Gpu" => Self::CapGpu,
            "Window" => Self::CapWindow,
            "Input" => Self::CapInput,
            "Audio" => Self::CapAudio,
            "Clock" => Self::CapClock,
            "Fs" => Self::CapFs,
            "Net" => Self::CapNet,
            "Random" => Self::CapRandom,
            "Env" => Self::CapEnv,
            "Args" => Self::CapArgs,
            "Db" => Self::CapDb,
            "Console" => Self::CapConsole,
            "Stdio" => Self::CapStdio,
            "Desktop" => Self::CapDesktop,
            "Process" => Self::CapProcess,
            "Http" => Self::CapHttp,
            "Ws" => Self::CapWs,
            "Tls" => Self::CapTls,
            "min" => Self::FnMin,
            "swap" => Self::FnSwap,
            "replace" => Self::FnReplace,
            "max" => Self::FnMax,
            "clamp" => Self::FnClamp,
            "abs" => Self::FnAbs,
            "sqrt" => Self::FnSqrt,
            "sin" => Self::FnSin,
            "cos" => Self::FnCos,
            "tan" => Self::FnTan,
            "atan" => Self::FnAtan,
            "atan2" => Self::FnAtan2,
            "hypot" => Self::FnHypot,
            "length" => Self::FnLength,
            "distance" => Self::FnDistance,
            "asin" => Self::FnAsin,
            "acos" => Self::FnAcos,
            "sign" => Self::FnSign,
            "exp2" => Self::FnExp2,
            "refract" => Self::FnRefract,
            "floor" => Self::FnFloor,
            "fract" => Self::FnFract,
            "reflect" => Self::FnReflect,
            "ceil" => Self::FnCeil,
            "round" => Self::FnRound,
            "div_rn" => Self::FnDivRn,
            "pow" => Self::FnPow,
            "exp" => Self::FnExp,
            "log" => Self::FnLog,
            "log2" => Self::FnLog2,
            "normalize" => Self::FnNormalize,
            "dot" => Self::FnDot,
            "cross" => Self::FnCross,
            "lerp" | "mix" => Self::FnLerp,
            "smoothstep" => Self::FnSmoothstep,
            "step" => Self::FnStep,
            "simulate" => Self::FnSimulate,
            "replay" => Self::FnReplay,
            "load_tape" => Self::FnLoadTape,
            "heap_allocs" => Self::FnHeapAllocs,
            "buffer_copies" => Self::FnBufferCopies,
            "vm_steps" => Self::FnVmSteps,
            "heap_bytes" => Self::FnHeapBytes,
            "print" => Self::FnPrint,
            "println" => Self::FnPrintln,
            "dbg" => Self::FnDbg,
            "fmt_into" => Self::FnFmtInto,
            "grad" => Self::FnGrad,
            "__slime_forks" => Self::FnForks,
            _ => return None,
        })
    }

    /// Returns the capability name if this built-in is a standard capability.
    pub fn capability_name(self) -> Option<&'static str> {
        match self {
            Self::CapGpu => Some("Gpu"),
            Self::CapWindow => Some("Window"),
            Self::CapInput => Some("Input"),
            Self::CapAudio => Some("Audio"),
            Self::CapClock => Some("Clock"),
            Self::CapFs => Some("Fs"),
            Self::CapNet => Some("Net"),
            Self::CapRandom => Some("Random"),
            Self::CapEnv => Some("Env"),
            Self::CapArgs => Some("Args"),
            Self::CapDb => Some("Db"),
            Self::CapConsole => Some("Console"),
            Self::CapStdio => Some("Stdio"),
            Self::CapDesktop => Some("Desktop"),
            Self::CapProcess => Some("Process"),
            Self::CapHttp => Some("Http"),
            Self::CapWs => Some("Ws"),
            Self::CapTls => Some("Tls"),
            _ => None,
        }
    }
}

/// Resolution target of a path or identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// Resolved to a user-defined item (`DefId`).
    Def(DefId),
    /// Resolved to a local variable, parameter, or pattern binding.
    Local(LocalId),
    /// Resolved to an enclosing generic type parameter `(DefId, index, name)`.
    TypeParam(u32, String),
    /// Resolved to a built-in symbol.
    Builtin(BuiltinSym),
    /// Resolved to `Self` inside an `impl` or `trait` block.
    SelfType(Option<DefId>),
    /// Resolved to an enum variant `(enum_def, variant_index)`.
    Variant(DefId, usize),
    /// Unresolved identifier (diagnostic already emitted).
    Error,
}

/// Metadata summary stored for every [`DefId`].
#[derive(Clone, Debug)]
pub struct DefInfo {
    /// Assigned definition ID.
    pub id: DefId,
    /// Unqualified symbol name.
    pub name: String,
    /// High-level definition kind.
    pub kind: DefKind,
    /// Item visibility.
    pub vis: Visibility,
    /// Validated attributes.
    pub attrs: ValidatedAttrs,
    /// Source span.
    pub span: Span,
    /// Deterministic content hash (span-independent).
    pub hash: DefHash,
    /// True when this definition was lowered from an embedded `std/` module.
    ///
    /// This records the declaration's real source identity at lowering time so
    /// user declarations that happen to occupy the same offsets or names are
    /// never mistaken for standard-library definitions.
    pub from_std: bool,
}

/// Kind of definition registered in [`HirModule`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DefKind {
    /// Function or method.
    Fn,
    /// Struct declaration.
    Struct,
    /// Enum declaration.
    Enum,
    /// Enum variant.
    Variant,
    /// Trait declaration.
    Trait,
    /// Impl block.
    Impl,
    /// Capability declaration.
    Capability,
    /// Type alias.
    TypeAlias,
    /// Constant declaration.
    Const,
    /// Extern function declaration.
    ExternFn,
    /// Test block.
    Test,
    /// Sub-module declaration.
    Mod,
}
