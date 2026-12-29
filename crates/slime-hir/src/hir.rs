//! Resolved High-Level IR (HIR) data structures for Slime v0.1.

use std::collections::HashMap;
use std::sync::OnceLock;

use slime_diagnostics::{DiagnosticBag, Span};
use slime_syntax::ast::{ArgMode, AssignOp, BinaryOp, Literal, ParamMode, UnaryOp, Visibility};

use crate::attrs::ValidatedAttrs;
use crate::ids::{DefHash, DefId, HirId, LocalId, ModuleId};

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
    /// `usize`
    Usize,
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
    /// `AtomicU64` sequentially-consistent atomic counter.
    AtomicU64,
    /// `AtomicBool` sequentially-consistent atomic flag.
    AtomicBool,
    /// `embed("relative/path")` compile-time byte-slice embedding.
    FnEmbed,
    /// `sql_check.<T>("SELECT ...")` comptime SQL schema validation.
    FnSqlCheck,
    /// Contextual `tasks { ... }` structured concurrency scope.
    FnTasks,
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
    /// `println()` / `println(value)`
    FnPrintln,
    /// `dbg(expr)` (dev/test only; prints file:line expr = value and returns expr)
    FnDbg,
    /// `fmt_into(mut buf: [u8], format_str) -> Result<str, FmtError>` (`@no_alloc`)
    FnFmtInto,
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
            "isize" => Self::Isize,
            "u8" => Self::U8,
            "u16" => Self::U16,
            "u32" => Self::U32,
            "u64" => Self::U64,
            "usize" => Self::Usize,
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
            "Box" => Self::Box,
            "Fn" => Self::ClosureFn,
            "FnMut" => Self::ClosureFnMut,
            "FnOnce" => Self::ClosureFnOnce,
            "Ptr" => Self::Ptr,
            "MutPtr" => Self::MutPtr,
            "Secret" => Self::Secret,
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
            "AtomicU64" => Self::AtomicU64,
            "AtomicBool" => Self::AtomicBool,
            "embed" => Self::FnEmbed,
            "sql_check" => Self::FnSqlCheck,
            "__slime_tasks" => Self::FnTasks,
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
            "print" => Self::FnPrint,
            "println" => Self::FnPrintln,
            "dbg" => Self::FnDbg,
            "fmt_into" => Self::FnFmtInto,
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

/// Complete resolved HIR module.
#[derive(Clone, Debug)]
pub struct HirModule {
    /// Edition of the primary source.
    pub edition: slime_syntax::Edition,
    /// Base directory for assets declared by each linked source file.
    pub source_roots: HashMap<slime_diagnostics::FileId, std::path::PathBuf>,
    /// Linked files retain their declaring package's edition.
    pub source_editions: HashMap<slime_diagnostics::FileId, slime_syntax::Edition>,
    /// Resource declarations or stage-specific builtins require shader call graph validation.
    pub has_shader_operations: bool,
    /// The builtin `Secret` was resolved, including in uninstantiated templates.
    /// Preserved before transparent MIR lowering erases the wrapper.
    pub has_secrets: bool,
    /// Module ID.
    pub id: ModuleId,
    /// Validated module-level attributes (`@!budget(...)`, etc.).
    pub attrs: ValidatedAttrs,
    /// Top-level items in source order.
    pub items: Vec<HirItem>,
    /// All registered definition metadata indexed by `DefId.0`.
    pub defs: Vec<DefInfo>,
    /// Top-level symbol lookup table (name -> `DefId`).
    pub symbols: HashMap<String, DefId>,
    /// Registered `use` imports.
    pub imports: Vec<HirImport>,
    /// Resolved struct definitions keyed by `DefId`.
    pub structs: HashMap<DefId, HirStruct>,
    /// Resolved enum definitions keyed by `DefId`.
    pub enums: HashMap<DefId, HirEnum>,
    /// Resolved function/method/extern signatures & bodies keyed by `DefId`.
    pub fns: HashMap<DefId, HirFn>,
    /// Resolved trait definitions keyed by `DefId`.
    pub traits: HashMap<DefId, HirTrait>,
    /// Resolved impl blocks in source order.
    pub impls: Vec<HirImpl>,
    /// Resolved capability declarations keyed by name.
    pub capabilities: HashMap<String, HirCapability>,
    /// Resolved type aliases keyed by `DefId`.
    pub type_aliases: HashMap<DefId, HirTypeAlias>,
    /// Resolved constants keyed by `DefId`.
    pub consts: HashMap<DefId, HirConst>,
    /// Source spellings visible to legacy string interpolation diagnostics.
    pub constant_scopes: crate::ModuleScopes,
    /// Resolved tests in source order.
    pub tests: Vec<HirTest>,
    /// Inherent methods indexed by `(target_def_id, method_name) -> fn_def_id`.
    pub inherent_methods: HashMap<(DefId, String), DefId>,
    /// Inherent methods attached by embedded `std/` modules to built-in types.
    pub builtin_inherent_methods: HashMap<(BuiltinSym, String), DefId>,
    /// Trait impl methods indexed by `(target_def_id, method_name) -> (trait_def_id, fn_def_id)`.
    pub trait_impl_methods: HashMap<(DefId, String), (DefId, DefId)>,
    /// All trait impl candidates indexed by `(target_def_id, method_name)`
    /// so ambiguous trait method calls can report every candidate location.
    pub all_trait_impl_methods: HashMap<(DefId, String), Vec<TraitMethodCandidate>>,
    /// All `impl Trait for Type` spans indexed by `(target_def_id, trait_def_id)` for conflict detection.
    pub trait_impls_by_pair: HashMap<(DefId, DefId), Vec<Span>>,
    /// Duplicate inherent method definitions `(target_def_id, method_name, first_span, dup_span)`.
    pub duplicate_inherent_methods: Vec<(DefId, String, Span, Span)>,
    /// Metadata for all locals indexed by `LocalId.0`.
    pub locals: Vec<LocalInfo>,
    /// Const generic parameter reference for `[T; N]` types and `[expr; N]` repeats.
    pub array_const_params: HashMap<HirId, (u32, String)>,
    /// Bounded const-generic integer arithmetic expression for `[T; N + 1]` / `[T; N * 2]`.
    pub array_const_exprs: HashMap<HirId, ConstLenExpr>,
    /// Evaluated const generic arguments placed inside `Named.args` / `type_args`, keyed by argument `HirType.id`.
    pub const_generic_args: HashMap<HirId, HirConstArg>,
    /// Lowering and attribute validation diagnostics.
    pub diagnostics: DiagnosticBag,
}

/// Candidate method implementation from a `impl Trait for Type` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraitMethodCandidate {
    /// Trait definition ID.
    pub trait_id: DefId,
    /// Implementing method function `DefId`.
    pub fn_id: DefId,
    /// Span of the implementing method definition.
    pub span: Span,
}

impl HirModule {
    /// Whether `id` belongs to an embedded standard-library module loaded into this module.
    ///
    /// Embedded `std/` modules reuse the importing file's [`slime_diagnostics::FileId`], so their
    /// byte spans overlap the user's own source offsets. Navigation and editor queries must skip
    /// those definitions and entries instead of treating them as user declarations.
    pub fn is_std_def(&self, id: DefId) -> bool {
        if let Some(function) = self.fns.get(&id) {
            return function.from_std;
        }
        let Some(info) = self.def(id) else {
            return false;
        };
        let Some(entries) = embedded_std_decl_keys().get(&(info.span.start, info.span.end)) else {
            return false;
        };
        entries.iter().any(|(name, module)| {
            name == &info.name && self.std_module_loaded(module)
        })
    }

    /// Whether an embedded standard-library module was actually loaded into this HIR.
    fn std_module_loaded(&self, module: &str) -> bool {
        let prefix = format!("std__{module}__");
        let keys = embedded_std_decl_keys();
        self.fns.values().filter(|f| f.from_std).any(|f| {
            f.name.starts_with(&prefix)
                || keys
                    .get(&(f.span.start, f.span.end))
                    .is_some_and(|entries| {
                        entries.iter().any(|(name, owner)| {
                            name == &f.name && *owner == module
                        })
                    })
        })
    }

    /// Whether an unqualified identifier resolves to a constant at this literal.
    pub fn constant_in_scope(&self, span: Span, name: &str) -> bool {
        self.constant_scopes.symbol(span, name)
            .and_then(|symbol| self.symbols.get(symbol))
            .is_some_and(|id| self.consts.contains_key(id))
    }

    /// Retrieves definition metadata for a [`DefId`].
    #[inline]
    pub fn def(&self, id: DefId) -> Option<&DefInfo> {
        self.defs.get(id.0 as usize)
    }

    /// Retrieves local variable metadata for a [`LocalId`].
    #[inline]
    pub fn local(&self, id: LocalId) -> Option<&LocalInfo> {
        self.locals.get(id.0 as usize)
    }
}

/// Exact source keys of declarations in all embedded standard-library modules,
/// paired with the module that owns each declaration name.
fn embedded_std_decl_keys() -> &'static HashMap<(u32, u32), Vec<(String, &'static str)>> {
    static KEYS: OnceLock<HashMap<(u32, u32), Vec<(String, &'static str)>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let mut keys = HashMap::new();
        for module in slime_stdlib::ALL_MODULES {
            let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), module.source);
            collect_std_decl_keys(&parsed.module.items, module.name, &mut keys);
        }
        keys
    })
}

fn collect_std_decl_keys(
    items: &[slime_syntax::ast::Item],
    module: &'static str,
    keys: &mut HashMap<(u32, u32), Vec<(String, &'static str)>>,
) {
    use slime_syntax::ast::ItemKind;
    fn insert(
        keys: &mut HashMap<(u32, u32), Vec<(String, &'static str)>>,
        span: Span,
        name: &str,
        module: &'static str,
    ) {
        let names = keys.entry((span.start, span.end)).or_default();
        if !names.iter().any(|(existing, owner)| existing == name && *owner == module) {
            names.push((name.to_owned(), module));
        }
    }
    for item in items {
        match &item.kind {
            ItemKind::Fn(f) => insert(keys, item.span, &f.name.name, module),
            ItemKind::Struct(s) => insert(keys, item.span, &s.name.name, module),
            ItemKind::Enum(e) => {
                insert(keys, item.span, &e.name.name, module);
                for v in &e.variants {
                    insert(keys, v.span, &v.name.name, module);
                }
            }
            ItemKind::Trait(t) => {
                insert(keys, item.span, &t.name.name, module);
                collect_std_decl_keys(&t.items, module, keys);
            }
            ItemKind::Impl(imp) => collect_std_decl_keys(&imp.items, module, keys),
            ItemKind::Capability(c) => {
                insert(keys, item.span, &c.name.name, module);
                collect_std_decl_keys(&c.items, module, keys);
            }
            ItemKind::TypeAlias(t) => insert(keys, item.span, &t.name.name, module),
            ItemKind::Const(c) => insert(keys, item.span, &c.name.name, module),
            ItemKind::Mod(m) => {
                insert(keys, item.span, &m.name.name, module);
                if let Some(body) = &m.body {
                    collect_std_decl_keys(body, module, keys);
                }
            }
            ItemKind::Extern(ext) => collect_std_decl_keys(&ext.items, module, keys),
            ItemKind::Use(_) | ItemKind::Test(_) | ItemKind::Error(_) => {}
        }
    }
}

/// Metadata for a local binding or parameter.
#[derive(Clone, Debug)]
pub struct LocalInfo {
    /// Assigned local ID.
    pub id: LocalId,
    /// Binding name.
    pub name: String,
    /// Whether declared mutable (`let mut` or `mut` parameter).
    pub is_mut: bool,
    /// Parameter passing mode (for params/closure params).
    pub mode: ParamMode,
    /// Declaration span.
    pub span: Span,
}

/// Imported module path.
#[derive(Clone, Debug)]
pub struct HirImport {
    /// Base dot-separated path.
    pub path: Vec<String>,
    /// Whether glob import (`.*`).
    pub is_glob: bool,
    /// Grouped names if `.{...}`.
    pub items: Vec<String>,
    /// Source span.
    pub span: Span,
}

/// Top-level HIR item handle.
#[derive(Clone, Debug)]
pub enum HirItem {
    /// Function item.
    Fn(DefId),
    /// Struct item.
    Struct(DefId),
    /// Enum item.
    Enum(DefId),
    /// Trait item.
    Trait(DefId),
    /// Impl block index in `HirModule::impls`.
    Impl(usize),
    /// Capability item name.
    Capability(String),
    /// Type alias.
    TypeAlias(DefId),
    /// Constant.
    Const(DefId),
    /// Extern function.
    ExternFn(DefId),
    /// Test item index in `HirModule::tests`.
    Test(usize),
    /// Module declaration.
    Mod(DefId),
    /// Error placeholder.
    Error(Span),
}

/// Compile-time constant integer argument or forwarded const generic parameter.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HirConstArg {
    /// Concrete nonnegative integer literal fitting in `usize`.
    Literal(usize),
    /// Forwarded `const N: usize` generic parameter `(index, name)`.
    Param(u32, String),
}

/// Generic type or const parameter declaration on an item.
#[derive(Clone, Debug)]
pub struct HirGenericParam {
    /// Index within the item's generic list.
    pub index: u32,
    /// Parameter name.
    pub name: String,
    /// Trait bound names (e.g., `Ord`, `Copy`).
    pub bounds: Vec<String>,
    /// True for `const N: usize` generic parameters.
    pub is_const: bool,
    /// Declared type for a const generic parameter.
    pub const_ty: Option<Box<HirType>>,
    /// Span.
    pub span: Span,
}

/// Resolved type expression.
#[derive(Clone, Debug)]
pub struct HirType {
    /// Unique HIR node ID.
    pub id: HirId,
    /// Resolved kind.
    pub kind: HirTypeKind,
    /// Validated attributes (e.g., `@location(0)` on return types).
    pub attrs: ValidatedAttrs,
    /// Span.
    pub span: Span,
}

/// Specific form of a [`HirType`].
#[derive(Clone, Debug)]
pub enum HirTypeKind {
    /// Resolved nominal or built-in type with type arguments.
    Named {
        /// Target resolution.
        res: Resolution,
        /// Segment display name.
        name: String,
        /// Generic arguments.
        args: Vec<HirType>,
    },
    /// Tuple type (empty = unit `()`).
    Tuple(Vec<HirType>),
    /// Fixed-size array `[T; N]`.
    Array {
        /// Element type.
        elem: Box<HirType>,
        /// Optional evaluated constant length.
        len: Option<usize>,
    },
    /// Borrowed contiguous slice `[T]`.
    Slice(Box<HirType>),
    /// Function type `fn(mut T, U) -> R needs { ... }`.
    Fn {
        /// Parameter modes and types.
        params: Vec<(ParamMode, HirType)>,
        /// Return type.
        ret: Box<HirType>,
        /// Capability names.
        needs: Vec<String>,
    },
    /// Placeholder `_`.
    Infer,
    /// Error recovery type.
    Error,
}

/// Resolved struct definition.
#[derive(Clone, Debug)]
pub struct HirStruct {
    /// Whether declared with contextual `view struct`.
    pub is_view: bool,
    /// Struct definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Validated attributes (`@copy`, `@world`, `@params`, etc.).
    pub attrs: ValidatedAttrs,
    /// Generic parameters.
    pub generics: Vec<HirGenericParam>,
    /// Fields in declaration order.
    pub fields: Vec<HirField>,
    /// Span.
    pub span: Span,
}

/// Resolved struct field.
#[derive(Clone, Debug)]
pub struct HirField {
    /// Field name.
    pub name: String,
    /// Field visibility.
    pub vis: Visibility,
    /// Validated field attributes (`@location`, `@builtin`, etc.).
    pub attrs: ValidatedAttrs,
    /// Field type.
    pub ty: HirType,
    /// Optional inline refinement predicate (`where self >= 0.0`).
    pub refinement: Option<HirExpr>,
    /// Optional default value expression.
    pub default: Option<HirExpr>,
    /// Span.
    pub span: Span,
}

/// Resolved enum definition.
#[derive(Clone, Debug)]
pub struct HirEnum {
    /// Enum definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Validated attributes.
    pub attrs: ValidatedAttrs,
    /// Generic parameters.
    pub generics: Vec<HirGenericParam>,
    /// Variants in declaration order.
    pub variants: Vec<HirVariant>,
    /// Span.
    pub span: Span,
}

/// Resolved enum variant.
#[derive(Clone, Debug)]
pub struct HirVariant {
    /// Variant definition ID.
    pub def_id: DefId,
    /// Variant index within parent enum.
    pub index: usize,
    /// Variant name.
    pub name: String,
    /// Payload shape.
    pub kind: HirVariantKind,
    /// Span.
    pub span: Span,
}

/// Payload shape of an enum variant.
#[derive(Clone, Debug)]
pub enum HirVariantKind {
    /// Unit variant.
    Unit,
    /// Tuple payload types.
    Tuple(Vec<HirType>),
    /// Named struct fields.
    Struct(Vec<HirField>),
}

/// Resolved function, method, or extern signature/body.
#[derive(Clone, Debug)]
pub struct HirFn {
    /// Module-local node IDs allocated while lowering this definition.
    pub node_ids: std::ops::Range<u32>,
    /// Module-local bindings allocated within this function.
    pub local_ids: std::ops::Range<u32>,
    /// Function definition ID.
    pub def_id: DefId,
    /// Function name.
    pub name: String,
    /// Visibility.
    pub vis: Visibility,
    /// Validated attributes (`@no_alloc`, `@gpu(...)`, `@step`, `@render`, `@export`, etc.).
    pub attrs: ValidatedAttrs,
    /// Generic parameters (enclosing `impl` generics followed by the function's own generics).
    pub generics: Vec<HirGenericParam>,
    /// Number of leading entries in `generics` inherited from the enclosing `impl` block.
    pub impl_generics_count: usize,
    /// Parameters in declaration order.
    pub params: Vec<HirParam>,
    /// Explicit return type (defaults to unit `()` when omitted).
    pub ret: Option<HirType>,
    /// Explicit contextual `from a, b` return-loan parameter bindings (`None` if omitted).
    pub return_from: Option<Vec<(String, Option<LocalId>, Span)>>,
    /// Required capability names (`needs { Gpu, Clock }`).
    pub needs: Vec<String>,
    /// Owning struct/enum `DefId` if defined inside an `impl` block.
    pub owner: Option<DefId>,
    /// Owning built-in type if defined inside a `std/` inherent `impl` block.
    pub builtin_owner: Option<BuiltinSym>,
    /// True when defined inside an embedded `std/` module.
    pub from_std: bool,
    /// Owning trait `DefId` if part of a trait or trait `impl`.
    pub trait_id: Option<DefId>,
    /// Optional function body (`None` for extern/trait signatures).
    pub body: Option<HirBlock>,
    /// Span.
    pub span: Span,
}

/// Resolved function parameter.
#[derive(Clone, Debug)]
pub struct HirParam {
    /// Local binding ID.
    pub local: LocalId,
    /// Parameter name.
    pub name: String,
    /// Parameter attributes (`@uniform`, `@location`, `@builtin`, `@storage`).
    pub attrs: ValidatedAttrs,
    /// Passing mode (`Read`, `Mut`, `Take`).
    pub mode: ParamMode,
    /// Whether this is a `self` receiver parameter.
    pub is_self: bool,
    /// Declared type (`None` only for untyped `self`).
    pub ty: Option<HirType>,
    /// Optional contextual loan-source names (`from src`).
    pub from_sources: Vec<String>,
    /// Optional inline refinement expression (`where self >= 0.0`).
    pub refinement: Option<HirExpr>,
    /// Optional default expression.
    pub default: Option<HirExpr>,
    /// Span.
    pub span: Span,
}

/// Resolved trait definition.
#[derive(Clone, Debug)]
pub struct HirTrait {
    /// Trait definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Generic parameters.
    pub generics: Vec<HirGenericParam>,
    /// Direct supertrait names (e.g. `trait Sub: Super`).
    pub supertraits: Vec<String>,
    /// Method `DefId`s declared on this trait.
    pub methods: Vec<DefId>,
    /// Span.
    pub span: Span,
}

/// Resolved `impl` block.
#[derive(Clone, Debug)]
pub struct HirImpl {
    /// Generic parameters declared on the `impl<...>` block.
    pub generics: Vec<HirGenericParam>,
    /// Optional implemented trait `DefId`.
    pub trait_id: Option<DefId>,
    /// Type arguments on the implemented trait (e.g. `ErrA` in `impl From<ErrA> for AppErr`).
    pub trait_args: Vec<HirType>,
    /// Target type.
    pub target: HirType,
    /// Target nominal `DefId` if resolved.
    pub target_def: Option<DefId>,
    /// Method `DefId`s defined in this impl block.
    pub methods: Vec<DefId>,
    /// Span.
    pub span: Span,
}

/// Resolved capability interface declaration.
#[derive(Clone, Debug)]
pub struct HirCapability {
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Operation signatures keyed by method name.
    pub ops: HashMap<String, DefId>,
    /// Span.
    pub span: Span,
}

/// Resolved type alias.
#[derive(Clone, Debug)]
pub struct HirTypeAlias {
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Generic parameters.
    pub generics: Vec<HirGenericParam>,
    /// Target type.
    pub target: Option<HirType>,
    /// Immediate alias qualifier retained when a rename chain is compressed.
    pub namespace_parent: Option<DefId>,
    /// Span.
    pub span: Span,
}

/// Resolved constant declaration.
#[derive(Clone, Debug)]
pub struct HirConst {
    /// Folded integer initializer with checked intermediate values.
    pub integer: Option<i128>,
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: String,
    /// Explicit type.
    pub ty: HirType,
    /// Initializer expression.
    pub value: Option<HirExpr>,
    /// Span.
    pub span: Span,
}

/// Resolved quantified property-test parameter (`forall x: T`).
#[derive(Clone, Debug)]
pub struct HirTestParam {
    /// Local binding ID.
    pub local: LocalId,
    /// Parameter name.
    pub name: String,
    /// Declared parameter type.
    pub ty: HirType,
    /// Source span.
    pub span: Span,
}

/// Resolved `test "name" [(forall x: T, ...)] { ... }` block.
#[derive(Clone, Debug)]
pub struct HirTest {
    /// Module-local node IDs allocated while lowering this definition.
    pub node_ids: std::ops::Range<u32>,
    /// Definition ID.
    pub def_id: DefId,
    /// Test display name.
    pub name: String,
    /// Quantified property-test parameters (empty for plain tests).
    pub params: Vec<HirTestParam>,
    /// Explicit `needs { ... }` capabilities on the test.
    pub needs: Vec<String>,
    /// Recorded provider inputs for this test, decoded by the replay runtime.
    pub replay: Option<String>,
    /// Expected automatic collection releases for this test.
    pub releases: Option<String>,
    /// Test body block.
    pub body: HirBlock,
    /// Span.
    pub span: Span,
}

/// Resolved block of statements and optional tail expression.
#[derive(Clone, Debug)]
pub struct HirBlock {
    /// Unique HIR ID.
    pub id: HirId,
    /// Statements in order.
    pub stmts: Vec<HirStmt>,
    /// Optional trailing expression.
    pub tail: Option<Box<HirExpr>>,
    /// Span.
    pub span: Span,
}

/// Resolved statement.
#[derive(Clone, Debug)]
pub struct HirStmt {
    /// Unique HIR ID.
    pub id: HirId,
    /// Statement kind.
    pub kind: HirStmtKind,
    /// Span.
    pub span: Span,
}

/// Specific form of a [`HirStmt`].
#[derive(Clone, Debug)]
pub enum HirStmtKind {
    /// `let [mut] pat [: ty] = init`
    Let {
        /// Mutability flag.
        is_mut: bool,
        /// Binding pattern.
        pattern: HirPattern,
        /// Optional type annotation.
        ty: Option<Box<HirType>>,
        /// Optional contextual loan-source names (`from src`).
        from_sources: Vec<String>,
        /// Initializer expression.
        init: HirExpr,
        /// Diverging fallback on pattern mismatch.
        else_branch: Option<Box<HirBlock>>,
    },
    /// Assignment or compound assignment.
    Assign {
        /// Place expression.
        target: HirExpr,
        /// Assignment operator.
        op: AssignOp,
        /// Assigned value.
        value: HirExpr,
    },
    /// Expression statement.
    Expr {
        /// Evaluated expression.
        expr: HirExpr,
        /// Whether terminated by `;`.
        has_semi: bool,
    },
    /// Compute workgroup shared memory declaration (`@workgroup_var var name: [T; N]`).
    WorkgroupVar {
        /// Local binding ID.
        local: LocalId,
        /// Variable name.
        name: String,
        /// Declared type.
        ty: Box<HirType>,
    },
    /// Nested item ignored/lowered separately.
    Item,
}

/// Resolved expression node.
#[derive(Clone, Debug)]
pub struct HirExpr {
    /// Unique HIR ID.
    pub id: HirId,
    /// Expression kind.
    pub kind: HirExprKind,
    /// Source span.
    pub span: Span,
}

/// Specific form of a [`HirExpr`].
#[derive(Clone, Debug)]
pub enum HirExprKind {
    /// Literal value.
    Literal(Literal),
    /// Resolved identifier or path.
    Path {
        /// Dotted segments as written.
        segments: Vec<String>,
        /// Resolved target of the path (or prefix if member access follows).
        res: Resolution,
    },
    /// Implicit enum shorthand (`.Space`, `.NegativeRadius`, `.NoteOn { ... }`).
    EnumShorthand {
        /// Variant name.
        name: String,
        /// Optional positional/named call arguments.
        args: Option<Vec<HirCallArg>>,
    },
    /// Tuple expression.
    Tuple(Vec<HirExpr>),
    /// Array literal.
    Array(Vec<HirExpr>),
    /// Repeat array `[val; count]`.
    ArrayRepeat {
        /// Element expression.
        value: Box<HirExpr>,
        /// Count expression.
        count: Box<HirExpr>,
        /// Evaluated constant length if literal.
        const_len: Option<usize>,
    },
    /// Map literal `[k => v]`.
    MapLit(Vec<(HirExpr, HirExpr)>),
    /// Struct literal.
    StructLit {
        /// Target struct resolution.
        res: Resolution,
        /// Type name as written.
        name: String,
        /// Field initializers `(field_name, value_expr, span)`.
        fields: Vec<(String, HirExpr, Span)>,
        /// Optional `..rest`.
        rest: Option<Box<HirExpr>>,
    },
    /// Unary prefix operation.
    Unary {
        /// Operator.
        op: UnaryOp,
        /// Operand.
        expr: Box<HirExpr>,
    },
    /// Binary infix operation.
    Binary {
        /// Operator.
        op: BinaryOp,
        /// Left operand.
        lhs: Box<HirExpr>,
        /// Right operand.
        rhs: Box<HirExpr>,
    },
    /// Range expression.
    Range {
        /// Optional start.
        start: Option<Box<HirExpr>>,
        /// Optional end.
        end: Option<Box<HirExpr>>,
        /// Inclusive `..=`.
        inclusive: bool,
    },
    /// `?` error/option propagation.
    Try(Box<HirExpr>),
    /// Field or tuple-index access.
    Field {
        /// Base expression.
        base: Box<HirExpr>,
        /// Field name or numeric index text.
        field: String,
        /// Field span.
        field_span: Span,
    },
    /// Comptime field projection (`val.(field)`).
    FieldProject {
        /// Base expression.
        base: Box<HirExpr>,
        /// Local ID of the bound `comptime for` descriptor variable.
        field_local: LocalId,
        /// Descriptor variable name.
        field_name: String,
        /// Span of the projection variable.
        field_span: Span,
    },
    /// Method call (`base.method.<T>(args)`).
    MethodCall {
        /// Base receiver.
        base: Box<HirExpr>,
        /// Method name.
        method: String,
        /// Method name span.
        method_span: Span,
        /// Explicit generic arguments if any.
        type_args: Vec<HirType>,
        /// Arguments.
        args: Vec<HirCallArg>,
    },
    /// Explicit generic type application (`table.<Particle>`).
    TypeApply {
        /// Base expression.
        expr: Box<HirExpr>,
        /// Type arguments.
        type_args: Vec<HirType>,
    },
    /// Function or constructor call.
    Call {
        /// Callee expression.
        callee: Box<HirExpr>,
        /// Explicit generic arguments if any.
        type_args: Vec<HirType>,
        /// Arguments.
        args: Vec<HirCallArg>,
    },
    /// Indexing expression `base[index]`.
    Index {
        /// Base expression.
        base: Box<HirExpr>,
        /// Index expression.
        index: Box<HirExpr>,
    },
    /// Block expression.
    Block(HirBlock),
    /// Conditional expression.
    If {
        /// Condition.
        cond: Box<HirExpr>,
        /// Then block.
        then_branch: HirBlock,
        /// Optional else expression (`Block` or nested `If`).
        else_branch: Option<Box<HirExpr>>,
    },
    /// Match expression.
    Match {
        /// Scrutinee.
        scrutinee: Box<HirExpr>,
        /// Arms.
        arms: Vec<HirMatchArm>,
    },
    /// `for` loop.
    For {
        /// Binders `(is_mut, pattern)`.
        binders: Vec<(bool, HirPattern)>,
        /// Iterable.
        iter: Box<HirExpr>,
        /// Body block.
        body: HirBlock,
    },
    /// `while` loop.
    While {
        /// Condition.
        cond: Box<HirExpr>,
        /// Body.
        body: HirBlock,
    },
    /// `loop` block.
    Loop(HirBlock),
    /// `break [expr]`.
    Break(Option<Box<HirExpr>>),
    /// `continue`.
    Continue,
    /// `return [expr]`.
    Return(Option<Box<HirExpr>>),
    /// `assert cond [, msg]`.
    Assert {
        /// Condition.
        cond: Box<HirExpr>,
        /// Optional message.
        message: Option<Box<HirExpr>>,
    },
    /// Closure expression.
    Closure {
        /// Closure parameters.
        params: Vec<(ParamMode, HirPattern, Option<HirType>)>,
        /// Optional explicit return type.
        ret: Option<Box<HirType>>,
        /// Body expression.
        body: Box<HirExpr>,
    },
    /// Capability provider scope (`provide { ... } { ... }`).
    Provide {
        /// Provider expressions.
        providers: Vec<HirExpr>,
        /// Scoped body block.
        body: HirBlock,
    },
    /// Edition 0.5 string interpolation (`"score = {total}, pct = {pct:.1}"`).
    FormatString {
        /// Alternating literal chunks and formatted expressions.
        parts: Vec<HirFormatPart>,
    },
    /// Pure, fuel-bounded `comptime for` schema reflection over `T.fields` or `T.variants`.
    ComptimeFor {
        /// Local ID of the field/variant descriptor variable.
        binder: LocalId,
        /// Name of the descriptor variable.
        binder_name: String,
        /// Reflected struct or enum type `T`.
        target: Box<HirType>,
        /// Whether iterating `T.fields` or `T.variants`.
        kind: slime_syntax::ast::ReflectKind,
        /// Unrolled body block.
        body: HirBlock,
    },
    /// Recovered error expression.
    Error,
}

/// Segment inside a [`HirExprKind::FormatString`].
#[derive(Clone, Debug)]
pub enum HirFormatPart {
    /// Unescaped literal text.
    Literal(String),
    /// Formatted expression with optional format specifier (e.g. `".1"`, `"x"`).
    Expr {
        /// Expression to format.
        expr: Box<HirExpr>,
        /// Optional format specifier.
        spec: Option<String>,
        /// Placeholder span.
        span: Span,
    },
}

/// Arithmetic operator allowed in bounded const-generic array dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConstBinOp {
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Rem,
}

/// Bounded symbolic integer expression for const-generic array lengths (`[T; N + 1]`, `[T; N * 2]`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ConstLenExpr {
    /// Non-negative integer literal.
    Lit(usize),
    /// Const generic parameter `(param_index, name)`.
    Param(u32, String),
    /// Checked binary arithmetic expression.
    Binary {
        /// Arithmetic operator.
        op: ConstBinOp,
        /// Left operand.
        lhs: Box<ConstLenExpr>,
        /// Right operand.
        rhs: Box<ConstLenExpr>,
    },
}

impl ConstLenExpr {
    /// Evaluates this expression using `env(param_index)` if all referenced parameters are known.
    /// Returns `Ok(None)` when a parameter is still symbolic, or `Err(reason)` on overflow/invalid arithmetic.
    pub fn eval(&self, env: &dyn Fn(u32) -> Option<usize>) -> Result<Option<usize>, &'static str> {
        match self {
            Self::Lit(n) => Ok(Some(*n)),
            Self::Param(idx, _) => Ok(env(*idx)),
            Self::Binary { op, lhs, rhs } => {
                let (Some(a), Some(b)) = (lhs.eval(env)?, rhs.eval(env)?) else {
                    return Ok(None);
                };
                let (a, b) = (a as i128, b as i128);
                let out = match op {
                    ConstBinOp::Add => a.checked_add(b),
                    ConstBinOp::Sub => a.checked_sub(b),
                    ConstBinOp::Mul => a.checked_mul(b),
                    ConstBinOp::Div if b == 0 => return Err("division by zero in const array length"),
                    ConstBinOp::Div => a.checked_div(b),
                    ConstBinOp::Rem if b == 0 => return Err("remainder by zero in const array length"),
                    ConstBinOp::Rem => a.checked_rem(b),
                }
                .ok_or("integer overflow in const array length")?;
                if out < 0 {
                    return Err("negative const array length");
                }
                u32::try_from(out)
                    .map(|v| Some(v as usize))
                    .map_err(|_| "const array length must fit in u32")
            }
        }
    }

    /// Formats this expression for diagnostics.
    pub fn display(&self) -> String {
        match self {
            Self::Lit(n) => n.to_string(),
            Self::Param(_, name) => name.clone(),
            Self::Binary { op, lhs, rhs } => {
                let sym = match op {
                    ConstBinOp::Add => "+",
                    ConstBinOp::Sub => "-",
                    ConstBinOp::Mul => "*",
                    ConstBinOp::Div => "/",
                    ConstBinOp::Rem => "%",
                };
                format!("({} {sym} {})", lhs.display(), rhs.display())
            }
        }
    }
}

/// Resolved call argument.
#[derive(Clone, Debug)]
pub struct HirCallArg {
    /// Optional label (`ticks:`, `params:`, `after:`, `using:`).
    pub label: Option<String>,
    /// Call-site passing mode (`Normal`, `Mut`, `Take`).
    pub mode: ArgMode,
    /// Argument expression.
    pub value: HirExpr,
    /// Span.
    pub span: Span,
}

/// Resolved match arm.
#[derive(Clone, Debug)]
pub struct HirMatchArm {
    /// Arm pattern.
    pub pattern: HirPattern,
    /// Optional guard expression.
    pub guard: Option<HirExpr>,
    /// Arm body expression.
    pub body: HirExpr,
    /// Span.
    pub span: Span,
}

/// Resolved pattern.
#[derive(Clone, Debug)]
pub struct HirPattern {
    /// Unique HIR ID.
    pub id: HirId,
    /// Pattern kind.
    pub kind: HirPatternKind,
    /// Span.
    pub span: Span,
}

/// Specific form of a [`HirPattern`].
#[derive(Clone, Debug)]
pub enum HirPatternKind {
    /// `_`
    Wildcard,
    /// Variable binding.
    Binding {
        /// Bound local ID.
        local: LocalId,
        /// Variable name.
        name: String,
        /// Mutability flag.
        is_mut: bool,
        /// Optional `@ subpattern`.
        subpattern: Option<Box<HirPattern>>,
    },
    /// Literal pattern.
    Literal {
        /// Literal value.
        lit: Literal,
        /// Whether preceded by unary `-`.
        negated: bool,
    },
    /// Range pattern.
    Range {
        /// Start pattern.
        start: Option<Box<HirPattern>>,
        /// End pattern.
        end: Option<Box<HirPattern>>,
        /// Inclusive `..=`.
        inclusive: bool,
    },
    /// Resolved unit variant / constant path.
    Path(Resolution, Vec<String>),
    /// Leading-dot enum shorthand pattern (`.Unit`, `.Circle(r)`, `.NoteOn { voice, .. }`).
    EnumShorthand {
        /// Variant name.
        name: String,
        /// Payload form.
        payload: HirEnumPatPayload,
    },
    /// Tuple struct / variant pattern (`Some(x)`, `Shape.Circle(r)`).
    TupleStruct {
        /// Target resolution.
        res: Resolution,
        /// Path segments.
        segments: Vec<String>,
        /// Positional subpatterns.
        fields: Vec<HirPattern>,
    },
    /// Struct / struct-variant pattern.
    Struct {
        /// Target resolution.
        res: Resolution,
        /// Path segments.
        segments: Vec<String>,
        /// Named fields `(name, is_mut, explicit_subpat, binding_local_if_shorthand, span)`.
        fields: Vec<HirStructPatField>,
        /// Whether `..` was present.
        has_rest: bool,
    },
    /// Tuple pattern.
    Tuple(Vec<HirPattern>),
    /// Slice pattern.
    Slice(Vec<HirPattern>),
    /// Or pattern (`a | b`).
    Or(Vec<HirPattern>),
    /// Error placeholder.
    Error,
}

/// Payload shape on a leading-dot enum shorthand pattern.
#[derive(Clone, Debug)]
pub enum HirEnumPatPayload {
    /// Unit variant.
    Unit,
    /// Tuple payload.
    Tuple(Vec<HirPattern>),
    /// Struct payload.
    Struct {
        /// Field subpatterns.
        fields: Vec<HirStructPatField>,
        /// Whether `..` was present.
        has_rest: bool,
    },
}

/// Single field entry in a struct or struct-variant pattern.
#[derive(Clone, Debug)]
pub struct HirStructPatField {
    /// Field name.
    pub name: String,
    /// Whether `mut` preceded shorthand binding.
    pub is_mut: bool,
    /// Bound local when shorthand field punning is used.
    pub shorthand_local: Option<LocalId>,
    /// Explicit subpattern if `: pat` was provided.
    pub pattern: Option<HirPattern>,
    /// Span.
    pub span: Span,
}
