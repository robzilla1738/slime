//! Semantic type representation and union-find inference table for Slime v0.1.

use std::collections::HashSet;

use slime_hir::{BuiltinSym, DefId, HirModule};
use slime_syntax::ast::ParamMode;

/// Serialized key accepted in an Input operation's first argument.
pub fn input_key_code(name: &str) -> Option<u16> {
    slime_app::KeyCode::from_name(name).map(|key| key as u16)
}

/// Callable ownership kind for stored/returned closures (`T10`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClosureKind {
    /// Immutable/shared captures (`Fn(A) -> R`).
    Fn,
    /// Exclusive mutable captures (`FnMut(A) -> R`).
    FnMut,
    /// Consuming single-call captures (`FnOnce(A) -> R`).
    FnOnce,
}

impl ClosureKind {
    /// Returns the surface keyword for this closure kind (`Fn`, `FnMut`, or `FnOnce`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fn => "Fn",
            Self::FnMut => "FnMut",
            Self::FnOnce => "FnOnce",
        }
    }
}

/// Integer primitive widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntTy {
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
}

/// Overflow behavior selected by an integer conversion method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntConversion {
    /// Reject a value outside the destination range.
    Checked,
    /// Keep the low bits of the two's-complement representation.
    Wrapping,
    /// Clamp to the closest destination value.
    Saturating,
}

impl IntTy {
    /// Parse the integer conversion matrix shared by type checking and MIR lowering.
    pub fn conversion(method: &str) -> Option<(Self, IntConversion)> {
        let (name, mode) = if let Some(suffix) = method.strip_prefix("to_") {
            (suffix, IntConversion::Checked)
        } else if let Some(suffix) = method.strip_prefix("wrapping_to_") {
            (suffix, IntConversion::Wrapping)
        } else {
            (method.strip_prefix("saturating_to_")?, IntConversion::Saturating)
        };
        Some((Self::from_suffix(name)?, mode))
    }

    pub(crate) fn bits(self, pointer_width: slime_hir::PointerWidth) -> u32 {
        match self {
            IntTy::I8 | IntTy::U8 => 8,
            IntTy::I16 | IntTy::U16 => 16,
            IntTy::I32 | IntTy::U32 => 32,
            IntTy::Isize | IntTy::Usize => match pointer_width {
                slime_hir::PointerWidth::W32 => 32,
                slime_hir::PointerWidth::W64 => 64,
            },
            IntTy::I64 | IntTy::U64 => 64,
        }
    }

    /// Returns the Slime surface name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::Isize => "isize",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::Usize => "usize",
        }
    }

    /// Returns `true` if this integer type is signed.
    pub const fn is_signed(self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::Isize)
    }

    /// Parses an integer literal suffix.
    pub fn from_suffix(s: &str) -> Option<Self> {
        Some(match s {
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
            _ => return None,
        })
    }
}

/// Floating-point primitive widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FloatTy {
    /// `f32`
    F32,
    /// `f64`
    F64,
}

impl FloatTy {
    /// Returns the Slime surface name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }

    /// Parses a float literal suffix.
    pub fn from_suffix(s: &str) -> Option<Self> {
        match s {
            "f32" => Some(Self::F32),
            "f64" => Some(Self::F64),
            _ => None,
        }
    }
}

/// Scalar element type of a SIMD/GPU vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VecElem {
    /// `f32`
    F32,
    /// `i32`
    I32,
    /// `u32`
    U32,
}

impl VecElem {
    /// Scalar type of one component.
    pub fn scalar_ty(self) -> Ty {
        match self {
            Self::F32 => Ty::Float(FloatTy::F32),
            Self::I32 => Ty::Int(IntTy::I32),
            Self::U32 => Ty::Int(IntTy::U32),
        }
    }

    /// Suffix used in vector names (`vec2` / `vec2i` / `vec2u`).
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::F32 => "",
            Self::I32 => "i",
            Self::U32 => "u",
        }
    }
}

/// Kind of type inference variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InferKind {
    /// General unconstrained type variable.
    General,
    /// Un-suffixed integer literal (defaults to `i32`).
    Int,
    /// Un-suffixed floating-point literal (defaults to `f32`).
    Float,
    /// Const generic `usize` length variable.
    Const,
}

/// Length of a fixed-size array `[T; N]`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ConstLen {
    /// Concrete compile-time length literal.
    Value(usize),
    /// Active const generic parameter `(index, name)`.
    Param(u32, String),
    /// Bounded const-generic arithmetic expression (`N + 1`, `N * 2`).
    Expr(Box<slime_hir::ConstLenExpr>),
    /// Inference variable unified against a `Ty::ConstVal(n)`.
    Infer(InferVar),
}

/// Identifier of an inference variable in [`TypeCtx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InferVar {
    /// Unique variable index.
    pub id: u32,
    /// Variable constraint class.
    pub kind: InferKind,
}

/// Built-in `@linear` owned resource handle kinds for v0.0.7 effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HandleKind {
    /// Owned file handle under capability `Fs`.
    File,
    /// Owned TCP listener handle under capability `Net`.
    TcpListener,
    /// Owned TCP stream handle under capability `Net`.
    TcpStream,
    /// Owned database connection handle under capability `Db` (`!Send`).
    DbConn,
    /// Owned prepared statement handle under capability `Db` (`!Send`).
    DbStmt,
    /// Owned transaction handle under capability `Db` (`!Send`).
    DbTx,
    /// Owned materialized query result handle under capability `Db` (`!Send`).
    DbRows,
    /// Owned parsed HTTP/1.1 request handle under capability `Http`.
    HttpReq,
    /// Owned RFC 6455 WebSocket session handle under capability `Ws`.
    WsSession,
    /// Owned decoded RFC 6455 WebSocket frame handle under capability `Ws`.
    WsFrame,
    /// Owned TLS server context handle under capability `Tls`.
    TlsServerCtx,
    /// Owned TLS client context handle under capability `Tls`.
    TlsClientCtx,
    /// Owned established TLS stream handle under capability `Tls`.
    TlsStream,
    /// Owned native desktop window handle under capability `Desktop`.
    DesktopWindow,
    /// Single-file handle granted by a desktop file dialog under capability `Desktop`.
    PickedFile,
}

impl HandleKind {
    /// Slime source type name matching `contracts/v007_ops.toml`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::TcpListener => "TcpListener",
            Self::TcpStream => "TcpStream",
            Self::DbConn => "DbConn",
            Self::DbStmt => "DbStmt",
            Self::DbTx => "DbTx",
            Self::DbRows => "DbRows",
            Self::HttpReq => "HttpReq",
            Self::WsSession => "WsSession",
            Self::WsFrame => "WsFrame",
            Self::TlsServerCtx => "TlsServerCtx",
            Self::TlsClientCtx => "TlsClientCtx",
            Self::TlsStream => "TlsStream",
            Self::DesktopWindow => "DesktopWindow",
            Self::PickedFile => "PickedFile",
        }
    }

    /// Required capability name.
    pub const fn cap(self) -> &'static str {
        match self {
            Self::File => "Fs",
            Self::TcpListener | Self::TcpStream => "Net",
            Self::DbConn | Self::DbStmt | Self::DbTx | Self::DbRows => "Db",
            Self::HttpReq => "Http",
            Self::WsSession | Self::WsFrame => "Ws",
            Self::TlsServerCtx | Self::TlsClientCtx | Self::TlsStream => "Tls",
            Self::DesktopWindow | Self::PickedFile => "Desktop",
        }
    }

    /// Whether the handle is `Send` across channels/threads (per `contracts/v007_ops.toml`).
    pub const fn is_send(self) -> bool {
        matches!(
            self,
            Self::File | Self::TcpListener | Self::TcpStream | Self::HttpReq | Self::WsFrame | Self::TlsServerCtx | Self::TlsClientCtx
        )
    }

    /// Whether `method` linearly consumes `self` (`take self`).
    pub fn is_consuming_method(self, method: &str) -> bool {
        slime_diagnostics::builtins::is_consuming_handle_method(self.name(), method)
    }
}

/// Semantic type representation used throughout `slime-check`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    /// Unit `()`.
    Unit,
    /// `bool`
    Bool,
    /// Integer scalar.
    Int(IntTy),
    /// Float scalar.
    Float(FloatTy),
    /// `char`
    Char,
    /// Borrowed UTF-8 slice `str`.
    Str,
    /// Owned heap `String`.
    String,
    /// Opaque shader parameter, never a CPU value.
    GpuResource(slime_hir::GpuResource),
    /// Math vector `vec2`/`vec3`/`vec4` (with `f32`, `i32`, or `u32` lanes).
    Vec(VecElem, u8),
    /// Square column-major matrix `mat2`/`mat3`/`mat4`.
    Mat(u8),
    /// User-defined struct or enum (`DefId`, instantiated type args).
    Named(DefId, Vec<Ty>),
    /// `Option<T>`
    Option(Box<Ty>),
    /// `Result<T, E>`
    Result(Box<Ty>, Box<Ty>),
    /// `Vec<T>`
    VecList(Box<Ty>),
    /// SoA `table<T>`
    Table(Box<Ty>),
    /// Handle-free SoA `columns<T>`
    Columns(Box<Ty>),
    /// Scoped borrowed column-subset view `columns<T, f1, f2, ...>`
    ColumnsView {
        /// Element struct type of the backing `columns<T>`.
        elem: Box<Ty>,
        /// Projected field names in view order.
        fields: Vec<String>,
    },
    /// Generational handle `Id<T>`
    Id(Box<Ty>),
    /// Insertion-ordered `Map<K, V>`
    Map(Box<Ty>, Box<Ty>),
    /// Scoped mutable entry view `MapEntry<K, V>` returned by `Map.entry(k)`.
    MapEntry(Box<Ty>, Box<Ty>),
    /// Insertion-ordered `Set<T>`
    Set(Box<Ty>),
    /// 8-byte `@copy` UTF-8 span `(start: u32, len: u32)`
    StrSpan,
    /// 8-byte `@copy` byte span `(start: u32, len: u32)`
    ByteSpan,
    /// 16-byte `@copy` UTF-8 span `(start: u64, len: u64)`
    StrSpan64,
    /// Self-owning immutable buffer paired with a `view struct` `V`
    Owned(Box<Ty>),
    /// Atomic refcounted acyclic handle `Shared<T>`.
    Shared(Box<Ty>),
    /// Borrowed fat-pointer trait object `dyn Trait`.
    DynTrait(DefId),
    /// Owned heap fat-pointer trait object `Box<dyn Trait>`.
    BoxDyn(DefId),
    /// Uniquely owned heap-allocated value `Box<T>` (enables recursive types).
    Box(Box<Ty>),
    /// Stored/returned heap closure (`Fn` / `FnMut` / `FnOnce`).
    Closure {
        /// Ownership kind (`Fn` / `FnMut` / `FnOnce`).
        kind: ClosureKind,
        /// Parameter modes and types.
        params: Vec<(ParamMode, Ty)>,
        /// Return type.
        ret: Box<Ty>,
    },
    /// Zero-allocation fused iterator pipeline descriptor over elements of type `T`.
    Iter(Box<Ty>),
    /// Raw immutable C pointer `Ptr<T>` (`trusted = true` only).
    Ptr(Box<Ty>),
    /// Raw mutable C pointer `MutPtr<T>` (`trusted = true` only).
    MutPtr(Box<Ty>),
    /// Redacted value `Secret<T>` disallowed in `print`/`println`/`fmt_into`/interpolation.
    Secret(Box<Ty>),
    /// Bounded MPMC channel handle `Chan<T>`.
    Chan(Box<Ty>),
    /// Atomic receive state `RecvState<T>` (`Item(T) | Empty | Closed`).
    RecvState(Box<Ty>),
    /// Owned send result `SendOwnedResult<T>` (`Ok | Full(T) | Closed(T)`).
    SendOwnedResult(Box<Ty>),
    /// Cancellable wait receive result `RecvWaitResult<T>` (`Item(T) | Closed | TimedOut | Cancelled`).
    RecvWaitResult(Box<Ty>),
    /// Cancellable wait send result `SendWaitResult<T>` (`Ok | Closed(T) | TimedOut(T) | Cancelled(T)`).
    SendWaitResult(Box<Ty>),
    /// Multiplexed reactor result `WaitEvent<T>` (`Visitor(TcpStream) | Ready(Vec<usize>) | Message(T) | TimeUp`).
    WaitEvent(Box<Ty>),
    /// `@copy` filesystem/network error enum matching `contracts/v007_ops.toml`.
    IoError,
    /// `@copy` database error enum matching `contracts/v007_ops.toml`.
    DbError,
    /// `@copy` filesystem metadata token struct.
    FsMeta,
    /// `@copy` IPv4 socket address struct.
    SockAddr,
    /// `@linear` owned effect handle (`File`, `TcpListener`, `TcpStream`, `DbConn`, `DbStmt`, `DbTx`, `DbRows`).
    BuiltinHandle(HandleKind),
    /// Fair FIFO ticket lock protecting `T` (`Lock<T>`).
    Lock(Box<Ty>),
    /// Sequentially-consistent atomic `u64` cell.
    AtomicU64,
    /// Sequentially-consistent atomic `bool` cell.
    AtomicBool,
    /// `Tape<I>`
    Tape(Box<Ty>),
    /// `Run<W, I>`
    Run(Box<Ty>, Box<Ty>),
    /// `Branch<W, I, P>`
    Branch(Box<Ty>, Box<Ty>, Box<Ty>),
    /// `DiffWitness<T>`
    DiffWitness(Box<Ty>),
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
    /// `FmtError` (`@copy` error returned by `@no_alloc` `fmt_into`).
    FmtError,
    /// Compile-time-only descriptor bound by `comptime for field in T.fields`.
    ComptimeField,
    /// Compile-time-only descriptor bound by `comptime for v in T.variants`.
    ComptimeVariant,
    /// Compile-time-only field projection `val.(field)` inside a generic `comptime for`.
    ComptimeProj,
    /// Fixed-length inline array `[T; N]`.
    Array(Box<Ty>, Option<ConstLen>),
    /// Concrete compile-time integer generic argument (e.g. `4` in `Ring<f32, 4>`).
    ConstVal(usize),
    /// Borrowed contiguous slice view `[T]`.
    Slice(Box<Ty>),
    /// Contextual read-only borrowed view `view T`.
    View(Box<Ty>),
    /// Contextual exclusive mutable borrowed view `mut T`.
    MutView(Box<Ty>),
    /// Tuple `(T0, T1, ...)`.
    Tuple(Vec<Ty>),
    /// Range `start..end` / `start..=end`.
    Range(Box<Ty>),
    /// Function/closure signature.
    Fn {
        /// Parameter modes and types.
        params: Vec<(ParamMode, Ty)>,
        /// Return type.
        ret: Box<Ty>,
        /// Required capability names.
        needs: Vec<String>,
    },
    /// Active generic type parameter inside a polymorphic declaration.
    TypeParam(u32, String),
    /// First-class type value when a type name appears as a static call receiver (`Arena.new()`, `Clock.delta_secs()`).
    TypeRef(Box<Ty>),
    /// Standard or user capability receiver (`Gpu`, `Clock`, `Input`, ...).
    Capability(String),
    /// Inference variable.
    Infer(InferVar),
    /// Diverging type (`return`, `break`, `continue`).
    Never,
    /// Error recovery type (unifies silently with anything).
    Error,
}

impl Ty {
    /// Stable I/O and database discriminants from contracts/v007_ops.toml.
    /// Field access, constant lowering and formatting share this mapping.
    pub fn error_variants(&self) -> &'static [(u32, &'static str)] {
        match self {
            Self::IoError => &[
                (1, "NotFound"),
                (2, "AlreadyExists"),
                (3, "PermissionDenied"),
                (4, "WouldBlock"),
                (5, "ConnectionRefused"),
                (6, "ConnectionReset"),
                (7, "NoSpace"),
                (8, "Io"),
                (9, "InvalidInput"),
                (10, "NotSupported"),
                (11, "TimedOut"),
                (12, "Cancelled"),
                (13, "Eof"),
                (14, "LimitExceeded"),
                (15, "Closed"),
                (16, "StaleHandle"),
                (17, "PathEscape"),
                (255, "Other"),
            ],
            Self::DbError => &[
                (1, "Busy"),
                (2, "Locked"),
                (3, "Constraint"),
                (4, "UniqueConflict"),
                (5, "NullViolation"),
                (6, "RangeError"),
                (7, "NoSpace"),
                (8, "Io"),
                (9, "CommitUncertain"),
                (10, "SchemaMismatch"),
                (11, "InvalidSql"),
                (12, "ActiveStatements"),
                (13, "FinalizedHandle"),
                (14, "StaleHandle"),
                (15, "TxAlreadyClosed"),
                (16, "Cancelled"),
                (17, "TimedOut"),
                (18, "PermissionDenied"),
                (255, "Other"),
            ],
            _ => &[],
        }
    }

    /// Resolve a field on an I/O or database error type.
    pub fn error_code(&self, field: &str) -> Option<u32> {
        self.error_variants()
            .iter()
            .find_map(|&(code, name)| (name == field).then_some(code))
    }

    /// Converts a built-in type symbol to its uninstantiated [`Ty`].
    pub fn from_builtin(sym: BuiltinSym, args: Vec<Ty>) -> Option<Self> {
        let arg0 = |d: Ty| args.first().cloned().unwrap_or(d);
        let arg1 = |d: Ty| args.get(1).cloned().unwrap_or(d);
        let arg2 = |d: Ty| args.get(2).cloned().unwrap_or(d);
        Some(match sym {
            BuiltinSym::Bool => Self::Bool,
            BuiltinSym::I8 => Self::Int(IntTy::I8),
            BuiltinSym::I16 => Self::Int(IntTy::I16),
            BuiltinSym::I32 => Self::Int(IntTy::I32),
            BuiltinSym::I64 => Self::Int(IntTy::I64),
            BuiltinSym::Isize => Self::Int(IntTy::Isize),
            BuiltinSym::U8 => Self::Int(IntTy::U8),
            BuiltinSym::U16 => Self::Int(IntTy::U16),
            BuiltinSym::U32 => Self::Int(IntTy::U32),
            BuiltinSym::U64 => Self::Int(IntTy::U64),
            BuiltinSym::Usize => Self::Int(IntTy::Usize),
            BuiltinSym::F32 => Self::Float(FloatTy::F32),
            BuiltinSym::F64 => Self::Float(FloatTy::F64),
            BuiltinSym::Char => Self::Char,
            BuiltinSym::Str => Self::Str,
            BuiltinSym::String => Self::String,
            BuiltinSym::Vec2f => Self::Vec(VecElem::F32, 2),
            BuiltinSym::Vec3f => Self::Vec(VecElem::F32, 3),
            BuiltinSym::Vec4f => Self::Vec(VecElem::F32, 4),
            BuiltinSym::Vec2i => Self::Vec(VecElem::I32, 2),
            BuiltinSym::Vec3i => Self::Vec(VecElem::I32, 3),
            BuiltinSym::Vec4i => Self::Vec(VecElem::I32, 4),
            BuiltinSym::Vec2u => Self::Vec(VecElem::U32, 2),
            BuiltinSym::Vec3u => Self::Vec(VecElem::U32, 3),
            BuiltinSym::Vec4u => Self::Vec(VecElem::U32, 4),
            BuiltinSym::Mat2 => Self::Mat(2),
            BuiltinSym::Mat3 => Self::Mat(3),
            BuiltinSym::Mat4 => Self::Mat(4),
            BuiltinSym::GpuResource(kind) => Self::GpuResource(kind),
            BuiltinSym::Range => Self::Range(Box::new(arg0(Self::Error))),
            BuiltinSym::Option => Self::Option(Box::new(arg0(Self::Error))),
            BuiltinSym::Result => Self::Result(Box::new(arg0(Self::Error)), Box::new(arg1(Self::Error))),
            BuiltinSym::Vec => Self::VecList(Box::new(arg0(Self::Error))),
            BuiltinSym::Table => Self::Table(Box::new(arg0(Self::Error))),
            BuiltinSym::Columns => Self::Columns(Box::new(arg0(Self::Error))),
            BuiltinSym::GpuBuf => Self::Slice(Box::new(arg0(Self::Error))),
            BuiltinSym::View => Self::View(Box::new(arg0(Self::Error))),
            BuiltinSym::MutView => Self::MutView(Box::new(arg0(Self::Error))),
            BuiltinSym::GpuColumns => Self::Columns(Box::new(arg0(Self::Error))),
            BuiltinSym::Id => Self::Id(Box::new(arg0(Self::Error))),
            BuiltinSym::Map => Self::Map(Box::new(arg0(Self::Error)), Box::new(arg1(Self::Error))),
            BuiltinSym::Set => Self::Set(Box::new(arg0(Self::Error))),
            BuiltinSym::StrSpan => Self::StrSpan,
            BuiltinSym::ByteSpan => Self::ByteSpan,
            BuiltinSym::StrSpan64 => Self::StrSpan64,
            BuiltinSym::Owned => Self::Owned(Box::new(arg0(Self::Error))),
            BuiltinSym::Shared => Self::Shared(Box::new(arg0(Self::Error))),
            BuiltinSym::Ptr => Self::Ptr(Box::new(arg0(Self::Error))),
            BuiltinSym::MutPtr => Self::MutPtr(Box::new(arg0(Self::Error))),
            BuiltinSym::Secret => Self::Secret(Box::new(arg0(Self::Error))),
            BuiltinSym::Stored => arg0(Self::Error),
            BuiltinSym::Chan => Self::Chan(Box::new(arg0(Self::Error))),
            BuiltinSym::RecvState => Self::RecvState(Box::new(arg0(Self::Error))),
            BuiltinSym::SendOwnedResult => Self::SendOwnedResult(Box::new(arg0(Self::Error))),
            BuiltinSym::RecvWaitResult => Self::RecvWaitResult(Box::new(arg0(Self::Error))),
            BuiltinSym::SendWaitResult => Self::SendWaitResult(Box::new(arg0(Self::Error))),
            BuiltinSym::WaitEvent => Self::WaitEvent(Box::new(arg0(Self::Error))),
            BuiltinSym::IoError => Self::IoError,
            BuiltinSym::DbError => Self::DbError,
            BuiltinSym::FsMeta => Self::FsMeta,
            BuiltinSym::SockAddr => Self::SockAddr,
            BuiltinSym::File => Self::BuiltinHandle(HandleKind::File),
            BuiltinSym::TcpListener => Self::BuiltinHandle(HandleKind::TcpListener),
            BuiltinSym::TcpStream => Self::BuiltinHandle(HandleKind::TcpStream),
            BuiltinSym::DbConn => Self::BuiltinHandle(HandleKind::DbConn),
            BuiltinSym::DbStmt => Self::BuiltinHandle(HandleKind::DbStmt),
            BuiltinSym::DbTx => Self::BuiltinHandle(HandleKind::DbTx),
            BuiltinSym::DbRows => Self::BuiltinHandle(HandleKind::DbRows),
            BuiltinSym::HttpReq => Self::BuiltinHandle(HandleKind::HttpReq),
            BuiltinSym::WsSession => Self::BuiltinHandle(HandleKind::WsSession),
            BuiltinSym::WsFrame => Self::BuiltinHandle(HandleKind::WsFrame),
            BuiltinSym::TlsServerCtx => Self::BuiltinHandle(HandleKind::TlsServerCtx),
            BuiltinSym::TlsClientCtx => Self::BuiltinHandle(HandleKind::TlsClientCtx),
            BuiltinSym::TlsStream => Self::BuiltinHandle(HandleKind::TlsStream),
            BuiltinSym::DesktopWindow => Self::BuiltinHandle(HandleKind::DesktopWindow),
            BuiltinSym::PickedFile => Self::BuiltinHandle(HandleKind::PickedFile),
            BuiltinSym::Lock => Self::Lock(Box::new(arg0(Self::Error))),
            BuiltinSym::AtomicU64 => Self::AtomicU64,
            BuiltinSym::AtomicBool => Self::AtomicBool,
            BuiltinSym::Box => match arg0(Self::Error) {
                Self::DynTrait(tid) => Self::BoxDyn(tid),
                Self::Named(id, _) => Self::BoxDyn(id),
                _ => return None,
            },
            BuiltinSym::DynTrait => match arg0(Self::Error) {
                Self::Named(tid, _) | Self::DynTrait(tid) => Self::DynTrait(tid),
                _ => return None,
            },
            BuiltinSym::ClosureFn | BuiltinSym::ClosureFnMut | BuiltinSym::ClosureFnOnce => {
                let kind = match sym {
                    BuiltinSym::ClosureFn => ClosureKind::Fn,
                    BuiltinSym::ClosureFnMut => ClosureKind::FnMut,
                    _ => ClosureKind::FnOnce,
                };
                match arg0(Self::Error) {
                    Self::Fn { params, ret, .. } => Self::Closure { kind, params, ret },
                    _ => return None,
                }
            }
            BuiltinSym::Tape => Self::Tape(Box::new(arg0(Self::Error))),
            BuiltinSym::Run => Self::Run(Box::new(arg0(Self::Error)), Box::new(arg1(Self::Error))),
            BuiltinSym::Branch => Self::Branch(
                Box::new(arg0(Self::Error)),
                Box::new(arg1(Self::Error)),
                Box::new(arg2(Self::Error)),
            ),
            BuiltinSym::DiffWitness => Self::DiffWitness(Box::new(arg0(Self::Error))),
            BuiltinSym::TableStats => Self::TableStats,
            BuiltinSym::CapacityError => Self::CapacityError,
            BuiltinSym::HistoryError => Self::HistoryError,
            BuiltinSym::TapeError => Self::TapeError,
            BuiltinSym::CheckError => Self::CheckError,
            BuiltinSym::FmtError => Self::FmtError,
            _ => return None,
        })
    }

    /// Formats a type using human-readable Slime syntax.
    pub fn display(&self, hir: &HirModule) -> String {
        match self {
            Self::Unit => "()".to_owned(),
            Self::Bool => "bool".to_owned(),
            Self::Int(i) => i.as_str().to_owned(),
            Self::Float(f) => f.as_str().to_owned(),
            Self::Char => "char".to_owned(),
            Self::Str => "str".to_owned(),
            Self::String => "String".to_owned(),
            Self::Vec(el, n) => format!("vec{n}{}", el.suffix()),
            Self::Mat(n) => format!("mat{n}"),
            Self::GpuResource(kind) => kind.spelling().to_owned(),
            Self::Named(id, args) => {
                let name = hir.def(*id).map(|d| d.name.as_str()).unwrap_or("?");
                if args.is_empty() {
                    name.to_owned()
                } else {
                    let inner: Vec<String> = args.iter().map(|a| a.display(hir)).collect();
                    format!("{name}<{}>", inner.join(", "))
                }
            }
            Self::Option(t) => format!("Option<{}>", t.display(hir)),
            Self::Result(t, e) => format!("Result<{}, {}>", t.display(hir), e.display(hir)),
            Self::VecList(t) => format!("Vec<{}>", t.display(hir)),
            Self::Table(t) => format!("table<{}>", t.display(hir)),
            Self::Columns(t) => format!("columns<{}>", t.display(hir)),
            Self::ColumnsView { elem, fields } => {
                format!("columns<{}, {}>", elem.display(hir), fields.join(", "))
            }
            Self::Id(t) => format!("Id<{}>", t.display(hir)),
            Self::Map(k, v) => format!("Map<{}, {}>", k.display(hir), v.display(hir)),
            Self::MapEntry(k, v) => format!("MapEntry<{}, {}>", k.display(hir), v.display(hir)),
            Self::Set(t) => format!("Set<{}>", t.display(hir)),
            Self::StrSpan => "StrSpan".to_owned(),
            Self::ByteSpan => "ByteSpan".to_owned(),
            Self::StrSpan64 => "StrSpan64".to_owned(),
            Self::Owned(v) => format!("Owned<{}>", v.display(hir)),
            Self::Shared(t) => format!("Shared<{}>", t.display(hir)),
            Self::Box(t) => format!("Box<{}>", t.display(hir)),
            Self::DynTrait(tid) => {
                let name = hir.traits.get(tid).map_or("?", |t| t.name.as_str());
                format!("dyn {name}")
            }
            Self::BoxDyn(tid) => {
                let name = hir.traits.get(tid).map_or("?", |t| t.name.as_str());
                format!("Box<dyn {name}>")
            }
            Self::Closure { kind, params, ret } => {
                let ps: Vec<String> = params.iter().map(|(_, t)| t.display(hir)).collect();
                format!("{}({}) -> {}", kind.as_str(), ps.join(", "), ret.display(hir))
            }
            Self::Iter(elem) => format!("Iter<{}>", elem.display(hir)),
            Self::Ptr(t) => format!("Ptr<{}>", t.display(hir)),
            Self::MutPtr(t) => format!("MutPtr<{}>", t.display(hir)),
            Self::Secret(t) => format!("Secret<{}>", t.display(hir)),
            Self::Chan(t) => format!("Chan<{}>", t.display(hir)),
            Self::RecvState(t) => format!("RecvState<{}>", t.display(hir)),
            Self::SendOwnedResult(t) => format!("SendOwnedResult<{}>", t.display(hir)),
            Self::RecvWaitResult(t) => format!("RecvWaitResult<{}>", t.display(hir)),
            Self::SendWaitResult(t) => format!("SendWaitResult<{}>", t.display(hir)),
            Self::WaitEvent(t) => format!("WaitEvent<{}>", t.display(hir)),
            Self::IoError => "IoError".to_owned(),
            Self::DbError => "DbError".to_owned(),
            Self::FsMeta => "FsMeta".to_owned(),
            Self::SockAddr => "SockAddr".to_owned(),
            Self::BuiltinHandle(h) => h.name().to_owned(),
            Self::Lock(t) => format!("Lock<{}>", t.display(hir)),
            Self::AtomicU64 => "AtomicU64".to_owned(),
            Self::AtomicBool => "AtomicBool".to_owned(),
            Self::Tape(i) => format!("Tape<{}>", i.display(hir)),
            Self::Run(w, i) => format!("Run<{}, {}>", w.display(hir), i.display(hir)),
            Self::Branch(w, i, p) => {
                format!("Branch<{}, {}, {}>", w.display(hir), i.display(hir), p.display(hir))
            }
            Self::DiffWitness(t) => format!("DiffWitness<{}>", t.display(hir)),
            Self::TableStats => "TableStats".to_owned(),
            Self::CapacityError => "CapacityError".to_owned(),
            Self::HistoryError => "HistoryError".to_owned(),
            Self::TapeError => "TapeError".to_owned(),
            Self::CheckError => "CheckError".to_owned(),
            Self::FmtError => "FmtError".to_owned(),
            Self::ComptimeField => "<comptime field>".to_owned(),
            Self::ComptimeVariant => "<comptime variant>".to_owned(),
            Self::ComptimeProj => "<comptime field value>".to_owned(),
            Self::Array(t, Some(ConstLen::Value(n))) => format!("[{}; {n}]", t.display(hir)),
            Self::Array(t, Some(ConstLen::Param(_, name))) => format!("[{}; {name}]", t.display(hir)),
            Self::Array(t, Some(ConstLen::Expr(e))) => format!("[{}; {}]", t.display(hir), e.display()),
            Self::Array(t, Some(ConstLen::Infer(v))) => format!("[{}; _c{}]", t.display(hir), v.id),
            Self::Array(t, None) => format!("[{}; _]", t.display(hir)),
            Self::ConstVal(n) => n.to_string(),
            Self::Slice(t) => format!("[{}]", t.display(hir)),
            Self::View(t) => format!("view {}", t.display(hir)),
            Self::MutView(t) => format!("mut {}", t.display(hir)),
            Self::Tuple(elems) => {
                let parts: Vec<String> = elems.iter().map(|e| e.display(hir)).collect();
                format!("({})", parts.join(", "))
            }
            Self::Range(t) => format!("Range<{}>", t.display(hir)),
            Self::Fn { params, ret, needs } => {
                let ps: Vec<String> = params
                    .iter()
                    .map(|(m, t)| match m {
                        ParamMode::Read => t.display(hir),
                        ParamMode::Mut => format!("mut {}", t.display(hir)),
                        ParamMode::Take => format!("take {}", t.display(hir)),
                    })
                    .collect();
                let mut signature = format!("fn({}) -> {}", ps.join(", "), ret.display(hir));
                if !needs.is_empty() {
                    signature.push_str(&format!(" uses {{ {} }}", needs.join(", ")));
                }
                signature
            }
            Self::TypeParam(_, name) => name.clone(),
            Self::TypeRef(inner) => inner.display(hir),
            Self::Capability(name) => name.clone(),
            Self::Infer(v) => match v.kind {
                InferKind::General => format!("_{}", v.id),
                InferKind::Int => "{integer}".to_owned(),
                InferKind::Float => "{float}".to_owned(),
                InferKind::Const => format!("_c{}", v.id),
            },
            Self::Never => "!".to_owned(),
            Self::Error => "{error}".to_owned(),
        }
    }

    /// Returns `true` if `self` is guaranteed `Copy` in Slime v0.1.
    pub fn is_copy(&self, hir: &HirModule) -> bool {
        let mut visiting = HashSet::new();
        self.is_copy_inner(hir, &mut visiting)
    }

    fn is_copy_inner(&self, hir: &HirModule, visiting: &mut HashSet<DefId>) -> bool {
        match self {
            Self::Unit
            | Self::Bool
            | Self::Int(_)
            | Self::Float(_)
            | Self::Char
            | Self::Vec(_, _)
            | Self::Mat(_)
            | Self::Id(_)
            | Self::TableStats
            | Self::CapacityError
            | Self::HistoryError
            | Self::TapeError
            | Self::CheckError
            | Self::ConstVal(_)
            | Self::Never
            | Self::StrSpan
            | Self::ByteSpan
            | Self::StrSpan64
            | Self::FmtError
            | Self::IoError
            | Self::DbError
            | Self::FsMeta
            | Self::SockAddr
            | Self::ComptimeField
            | Self::ComptimeVariant
            | Self::Ptr(_)
            | Self::MutPtr(_)
            | Self::Error => true,
            Self::Option(t)
            | Self::RecvState(t)
            | Self::SendOwnedResult(t)
            | Self::RecvWaitResult(t)
            | Self::SendWaitResult(t) => t.is_copy_inner(hir, visiting),
            Self::Result(t, e) => {
                t.is_copy_inner(hir, visiting) && e.is_copy_inner(hir, visiting)
            }
            Self::Array(t, _) => t.is_copy_inner(hir, visiting),
            Self::Tuple(elems) => elems.iter().all(|e| e.is_copy_inner(hir, visiting)),
            Self::Range(t) => t.is_copy_inner(hir, visiting),
            Self::Named(id, _) => {
                if !visiting.insert(*id) {
                    return true;
                }
                let ok = hir
                    .def(*id)
                    .map(|d| d.attrs.is_copy && !d.attrs.is_linear)
                    .unwrap_or(false);
                visiting.remove(id);
                ok
            }
            Self::Str
            | Self::GpuResource(_)
            | Self::String
            | Self::VecList(_)
            | Self::Table(_)
            | Self::Columns(_)
            | Self::ColumnsView { .. }
            | Self::Map(_, _)
            | Self::MapEntry(_, _)
            | Self::Set(_)
            | Self::Owned(_)
            | Self::Shared(_)
            | Self::Box(_)
            | Self::Secret(_)
            | Self::Chan(_)
            | Self::BuiltinHandle(_)
            | Self::WaitEvent(_)
            | Self::Lock(_)
            | Self::AtomicU64
            | Self::AtomicBool
            | Self::BoxDyn(_)
            | Self::Closure { .. }
            | Self::Iter(_)
            | Self::Tape(_)
            | Self::Run(_, _)
            | Self::Branch(_, _, _)
            | Self::DiffWitness(_)
            | Self::Slice(_)
            | Self::View(_)
            | Self::MutView(_)
            | Self::Fn { .. }
            | Self::TypeParam(_, _)
            | Self::TypeRef(_)
            | Self::Capability(_)
            | Self::ComptimeProj
            | Self::DynTrait(_)
            | Self::Infer(_) => false,
        }
    }

    /// Returns `true` if `self` is `@linear` or transitively contains a `@linear` value.
    pub fn is_linear(&self, hir: &HirModule) -> bool {
        let mut visiting = HashSet::new();
        self.is_linear_inner(hir, &mut visiting)
    }

    fn is_linear_inner(&self, hir: &HirModule, visiting: &mut HashSet<DefId>) -> bool {
        match self {
            Self::BuiltinHandle(_) | Self::WaitEvent(_) => true,
            Self::Option(t)
            | Self::RecvState(t)
            | Self::SendOwnedResult(t)
            | Self::RecvWaitResult(t)
            | Self::SendWaitResult(t)
            | Self::VecList(t)
            | Self::Table(t)
            | Self::Columns(t)
            | Self::Set(t)
            | Self::Tape(t)
            | Self::DiffWitness(t)
            | Self::Array(t, _)
            | Self::Range(t) => t.is_linear_inner(hir, visiting),
            Self::Result(t, e) | Self::Map(t, e) | Self::Run(t, e) => {
                t.is_linear_inner(hir, visiting) || e.is_linear_inner(hir, visiting)
            }
            Self::Branch(w, i, p) => {
                w.is_linear_inner(hir, visiting)
                    || i.is_linear_inner(hir, visiting)
                    || p.is_linear_inner(hir, visiting)
            }
            Self::Tuple(elems) => elems.iter().any(|e| e.is_linear_inner(hir, visiting)),
            Self::Named(id, args) => {
                if hir.def(*id).is_some_and(|d| d.attrs.is_linear) {
                    return true;
                }
                if args.iter().any(|a| a.is_linear_inner(hir, visiting)) {
                    return true;
                }
                if !visiting.insert(*id) {
                    return false;
                }
                let found = if let Some(s) = hir.structs.get(id) {
                    s.fields.iter().any(|f| {
                        let ty = subst_ty(&crate::resolve_hir_type(hir, &f.ty), args);
                        ty.is_linear_inner(hir, visiting)
                    })
                } else if let Some(e) = hir.enums.get(id) {
                    e.variants.iter().any(|v| match &v.kind {
                        slime_hir::HirVariantKind::Unit => false,
                        slime_hir::HirVariantKind::Tuple(ts) => ts.iter().any(|t| {
                            let ty = subst_ty(&crate::resolve_hir_type(hir, t), args);
                            ty.is_linear_inner(hir, visiting)
                        }),
                        slime_hir::HirVariantKind::Struct(fs) => fs.iter().any(|f| {
                            let ty = subst_ty(&crate::resolve_hir_type(hir, &f.ty), args);
                            ty.is_linear_inner(hir, visiting)
                        }),
                    })
                } else {
                    false
                };
                visiting.remove(id);
                found
            }
            _ => false,
        }
    }
}

/// Keep links and common numeric solutions inline. Only non-numeric solutions
/// need space for a full Ty. The logical variable is independent of tree shape.
#[derive(Clone, Copy, Debug)]
enum Slot {
    Root { representative: u32, kind: InferKind, rank: u8 },
    Parent(u32),
    Int(IntTy),
    Float(FloatTy),
    Bound(u32),
}

/// Type substitution / unification table.
#[derive(Clone, Debug, Default)]
pub struct TypeCtx {
    slots: Vec<Slot>,
    values: Vec<Ty>,
}

impl TypeCtx {
    /// Creates an empty inference context.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates a fresh inference variable.
    pub fn fresh(&mut self, kind: InferKind) -> Ty {
        let id = u32::try_from(self.slots.len()).expect("inference variable ID overflow");
        self.slots.push(Slot::Root { representative: id, kind, rank: 0 });
        Ty::Infer(InferVar { id, kind })
    }

    fn root(&self, mut id: u32) -> u32 {
        while let Slot::Parent(parent) = self.slots[id as usize] {
            id = parent;
        }
        id
    }

    /// Follows substitution links to the current representative type.
    pub fn resolve(&self, ty: &Ty) -> Ty {
        let Ty::Infer(v) = ty else { return ty.clone() };
        match self.slots[self.root(v.id) as usize] {
            Slot::Root { representative, kind, .. } => Ty::Infer(InferVar { id: representative, kind }),
            Slot::Int(t) => Ty::Int(t),
            Slot::Float(t) => Ty::Float(t),
            Slot::Bound(i) => self.values[i as usize].clone(),
            Slot::Parent(_) => unreachable!("root cannot have a parent"),
        }
    }

    // Union by rank bounds lookup depth by log2(variable count) even for
    // read-only queries. Keep the narrower kind and the original tie break.
    fn merge(&mut self, a: InferVar, b: InferVar) -> bool {
        let chosen = match (a.kind, b.kind) {
            (InferKind::General, _) => b,
            (_, InferKind::General) => a,
            (x, y) if x == y => b,
            _ => return false,
        };
        let left = self.root(a.id);
        let right = self.root(b.id);
        if left == right {
            return true;
        }
        let (Slot::Root { rank: l, .. }, Slot::Root { rank: r, .. }) =
            (self.slots[left as usize], self.slots[right as usize])
        else { unreachable!("only unsolved variables can merge") };
        let (root, child) = if l > r { (left, right) } else { (right, left) };
        self.slots[child as usize] = Slot::Parent(root);
        self.slots[root as usize] = Slot::Root {
            representative: chosen.id,
            kind: chosen.kind,
            rank: l.max(r) + u8::from(l == r),
        };
        true
    }

    fn bind(&mut self, v: InferVar, value: Ty) -> bool {
        let valid = match v.kind {
            InferKind::General => !self.occurs(v.id, &value),
            InferKind::Int => matches!(value, Ty::Int(_)),
            InferKind::Float => matches!(value, Ty::Float(_)),
            InferKind::Const => matches!(value, Ty::ConstVal(_) | Ty::TypeParam(..)),
        };
        if !valid {
            return false;
        }
        let root = self.root(v.id);
        self.slots[root as usize] = match value {
            Ty::Int(t) => Slot::Int(t),
            Ty::Float(t) => Slot::Float(t),
            other => {
                let index = u32::try_from(self.values.len()).expect("inference solution ID overflow");
                self.values.push(other);
                Slot::Bound(index)
            }
        };
        true
    }

    /// Deeply substitutes resolved variables and optionally defaults numeric literals.
    pub fn zonk(&self, ty: &Ty, default_literals: bool) -> Ty {
        let mut result = ty.clone();
        self.zonk_in_place(&mut result, default_literals);
        result
    }

    /// Substitute into an owned result table without rebuilding every enclosing type.
    pub(crate) fn zonk_in_place(&self, ty: &mut Ty, default_literals: bool) {
        if let Ty::Infer(_) = ty {
            *ty = self.resolve(ty);
        }
        let visit = |child: &mut Ty| self.zonk_in_place(child, default_literals);
        match ty {
            Ty::Infer(v) if default_literals => match v.kind {
                InferKind::Int => *ty = Ty::Int(IntTy::I32),
                InferKind::Float => *ty = Ty::Float(FloatTy::F32),
                InferKind::General | InferKind::Const => {}
            },
            Ty::TypeRef(t)
            | Ty::Option(t)
            | Ty::VecList(t)
            | Ty::Table(t)
            | Ty::Columns(t)
            | Ty::ColumnsView { elem: t, .. }
            | Ty::Id(t)
            | Ty::Set(t)
            | Ty::Owned(t)
            | Ty::Shared(t)
            | Ty::Box(t)
            | Ty::Ptr(t)
            | Ty::MutPtr(t)
            | Ty::Secret(t)
            | Ty::Chan(t)
            | Ty::RecvState(t)
            | Ty::SendOwnedResult(t)
            | Ty::RecvWaitResult(t)
            | Ty::SendWaitResult(t)
            | Ty::WaitEvent(t)
            | Ty::Lock(t)
            | Ty::Iter(t)
            | Ty::Tape(t)
            | Ty::DiffWitness(t)
            | Ty::Slice(t)
            | Ty::View(t)
            | Ty::MutView(t)
            | Ty::Range(t) => visit(t),
            Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) | Ty::Run(a, b) => {
                visit(a);
                visit(b);
            }
            Ty::Branch(a, b, c) => {
                visit(a);
                visit(b);
                visit(c);
            }
            Ty::Array(t, len) => {
                visit(t);
                match len {
                    Some(ConstLen::Infer(v)) => {
                        *len = Some(match self.resolve(&Ty::Infer(*v)) {
                            Ty::ConstVal(k) => ConstLen::Value(k),
                            Ty::Infer(other) => ConstLen::Infer(other),
                            Ty::TypeParam(idx, name) => ConstLen::Param(idx, name),
                            _ => return,
                        });
                    }
                    Some(ConstLen::Expr(expr)) => *len = Some(self.eval_const_expr_in_ctx(expr)),
                    _ => {}
                }
            }
            Ty::Tuple(ts) | Ty::Named(_, ts) => ts.iter_mut().for_each(visit),
            Ty::Fn { params, ret, .. } | Ty::Closure { params, ret, .. } => {
                for (_, t) in params {
                    visit(t);
                }
                visit(ret);
            }
            _ => {}
        }
    }

    // Concrete inputs belong to the caller. Only an inference variable needs
    // an owned snapshot because recursion can update the substitution table.
    fn unification_input<'a>(&self, ty: &'a Ty) -> std::borrow::Cow<'a, Ty> {
        match ty {
            Ty::Infer(_) => std::borrow::Cow::Owned(self.resolve(ty)),
            _ => std::borrow::Cow::Borrowed(ty),
        }
    }

    /// Attempts to unify `a` and `b`, returning `true` on success.
    pub fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let a = &*self.unification_input(a);
        let b = &*self.unification_input(b);

        if a == b {
            return true;
        }
        if matches!(a, Ty::Error | Ty::Never | Ty::ComptimeProj)
            || matches!(b, Ty::Error | Ty::Never | Ty::ComptimeProj)
        {
            return true;
        }

        match (a, b) {
            (Ty::Infer(va), Ty::Infer(vb)) => self.merge(*va, *vb),
            (Ty::Infer(v), other) | (other, Ty::Infer(v)) => self.bind(*v, other.clone()),
            (Ty::Named(da, aa), Ty::Named(db, ab)) if da == db && aa.len() == ab.len() => {
                aa.iter().zip(ab.iter()).all(|(x, y)| self.unify(x, y))
            }
            (Ty::Option(a), Ty::Option(b)) => self.unify(a, b),
            (Ty::Result(a1, a2), Ty::Result(b1, b2)) => self.unify(a1, b1) && self.unify(a2, b2),
            (Ty::VecList(a), Ty::VecList(b)) => self.unify(a, b),
            (Ty::Table(a), Ty::Table(b)) => self.unify(a, b),
            (Ty::Columns(a), Ty::Columns(b)) => self.unify(a, b),
            (
                Ty::ColumnsView { elem: ea, fields: fa },
                Ty::ColumnsView { elem: eb, fields: fb },
            ) if fa == fb => self.unify(ea, eb),
            (Ty::Id(a), Ty::Id(b)) => self.unify(a, b),
            (Ty::Map(k1, v1), Ty::Map(k2, v2)) => self.unify(k1, k2) && self.unify(v1, v2),
            (Ty::MapEntry(k1, v1), Ty::MapEntry(k2, v2)) => {
                self.unify(k1, k2) && self.unify(v1, v2)
            }
            (Ty::Set(a), Ty::Set(b)) => self.unify(a, b),
            (Ty::Owned(a), Ty::Owned(b)) => self.unify(a, b),
            (Ty::Shared(a), Ty::Shared(b)) => self.unify(a, b),
            (Ty::Box(a), Ty::Box(b)) => self.unify(a, b),
            (Ty::Ptr(a), Ty::Ptr(b)) => self.unify(a, b),
            (Ty::MutPtr(a), Ty::MutPtr(b)) => self.unify(a, b),
            (Ty::Secret(a), Ty::Secret(b)) => self.unify(a, b),
            (Ty::Chan(a), Ty::Chan(b)) => self.unify(a, b),
            (Ty::RecvState(a), Ty::RecvState(b)) => self.unify(a, b),
            (Ty::SendOwnedResult(a), Ty::SendOwnedResult(b)) => self.unify(a, b),
            (Ty::RecvWaitResult(a), Ty::RecvWaitResult(b)) => self.unify(a, b),
            (Ty::SendWaitResult(a), Ty::SendWaitResult(b)) => self.unify(a, b),
            (Ty::WaitEvent(a), Ty::WaitEvent(b)) => self.unify(a, b),
            (Ty::Lock(a), Ty::Lock(b)) => self.unify(a, b),
            (Ty::DynTrait(a), Ty::DynTrait(b)) => a == b,
            (Ty::BoxDyn(a), Ty::BoxDyn(b)) => a == b,
            (Ty::Iter(a), Ty::Iter(b)) => self.unify(a, b),
            (
                Ty::Closure { kind: ka, params: pa, ret: ra },
                Ty::Closure { kind: kb, params: pb, ret: rb },
            ) if ka == kb && pa.len() == pb.len() => {
                pa.iter()
                    .zip(pb.iter())
                    .all(|((_, ta), (_, tb))| self.unify(ta, tb))
                    && self.unify(ra, rb)
            }
            (Ty::Tape(a), Ty::Tape(b)) => self.unify(a, b),
            (Ty::Run(w1, i1), Ty::Run(w2, i2)) => self.unify(w1, w2) && self.unify(i1, i2),
            (Ty::Branch(w1, i1, p1), Ty::Branch(w2, i2, p2)) => {
                self.unify(w1, w2) && self.unify(i1, i2) && self.unify(p1, p2)
            }
            (Ty::DiffWitness(a), Ty::DiffWitness(b)) => self.unify(a, b),
            (Ty::Range(a), Ty::Range(b)) => self.unify(a, b),
            (Ty::Slice(a), Ty::Slice(b)) => self.unify(a, b),
            (Ty::View(a), Ty::View(b)) => self.unify(a, b),
            (Ty::MutView(a), Ty::MutView(b)) => self.unify(a, b),
            (Ty::Array(a, la), Ty::Array(b, lb)) => {
                let len_ok = match (la, lb) {
                    (None, _) | (_, None) => true,
                    (Some(ConstLen::Value(x)), Some(ConstLen::Value(y))) => x == y,
                    (Some(ConstLen::Param(i, _)), Some(ConstLen::Param(j, _))) => i == j,
                    (Some(ConstLen::Expr(ea)), Some(ConstLen::Expr(eb))) => ea == eb,
                    (Some(ConstLen::Expr(expr)), Some(ConstLen::Value(n)))
                    | (Some(ConstLen::Value(n)), Some(ConstLen::Expr(expr))) => {
                        matches!(self.eval_const_expr_in_ctx(expr), ConstLen::Value(k) if k == *n)
                    }
                    (Some(ConstLen::Infer(v)), Some(ConstLen::Expr(expr)))
                    | (Some(ConstLen::Expr(expr)), Some(ConstLen::Infer(v))) => {
                        match self.eval_const_expr_in_ctx(expr) {
                            ConstLen::Value(n) => self.unify(&Ty::Infer(*v), &Ty::ConstVal(n)),
                            _ => true,
                        }
                    }
                    (Some(ConstLen::Infer(v)), Some(ConstLen::Value(n)))
                    | (Some(ConstLen::Value(n)), Some(ConstLen::Infer(v))) => {
                        self.unify(&Ty::Infer(*v), &Ty::ConstVal(*n))
                    }
                    (Some(ConstLen::Infer(va)), Some(ConstLen::Infer(vb))) => {
                        self.unify(&Ty::Infer(*va), &Ty::Infer(*vb))
                    }
                    (Some(ConstLen::Infer(v)), Some(ConstLen::Param(i, name)))
                    | (Some(ConstLen::Param(i, name)), Some(ConstLen::Infer(v))) => {
                        self.unify(&Ty::Infer(*v), &Ty::TypeParam(*i, name.clone()))
                    }
                    _ => false,
                };
                len_ok && self.unify(a, b)
            }
            (Ty::Tuple(aa), Ty::Tuple(ab)) if aa.len() == ab.len() => {
                aa.iter().zip(ab.iter()).all(|(x, y)| self.unify(x, y))
            }
            (
                Ty::Fn { params: pa, ret: ra, needs: na },
                Ty::Fn { params: pb, ret: rb, needs: nb },
            ) => na.iter().all(|cap| nb.contains(cap)) && nb.iter().all(|cap| na.contains(cap))
                && self.unify_signature(pa, ra, pb, rb),
            _ => false,
        }
    }

    fn unify_signature(
        &mut self,
        a: &[(ParamMode, Ty)],
        ret_a: &Ty,
        b: &[(ParamMode, Ty)],
        ret_b: &Ty,
    ) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|((ma, ta), (mb, tb))| ma == mb && self.unify(ta, tb))
            && self.unify(ret_a, ret_b)
    }

    /// Unifies `actual` against `expected`, allowing `[T; N]` / `Vec<T>` -> `[T]` slice view
    /// coercion on non-escaping read/mut parameters.
    pub fn unify_coerce(&mut self, actual: &Ty, expected: &Ty) -> bool {
        let a = &*self.unification_input(actual);
        let e = &*self.unification_input(expected);
        // A callback may need fewer capabilities than its caller provides.
        if let (
            Ty::Fn { params: pa, ret: ra, needs: required },
            Ty::Fn { params: pb, ret: rb, needs: provided },
        ) = (a, e) {
            return required.iter().all(|cap| provided.contains(cap))
                && self.unify_signature(pa, ra, pb, rb);
        }
        if let (Ty::Array(elem_a, _), Ty::Slice(elem_e)) = (a, e) {
            return self.unify(elem_a, elem_e);
        }
        if let (Ty::VecList(elem_a), Ty::Slice(elem_e)) = (a, e) {
            return self.unify(elem_a, elem_e);
        }
        if let (Ty::String, Ty::Str) = (a, e) {
            return true;
        }
        if let (Ty::View(inner) | Ty::MutView(inner), Ty::Str) = (a, e) {
            if self.resolve(inner) == Ty::String {
                return true;
            }
        }
        // Prevent mutability escalation (`view T` -> `mut T`).
        if matches!((a, e), (Ty::View(_), Ty::MutView(_))) {
            return false;
        }
        if let (Ty::MutView(inner_a), Ty::View(inner_e)) = (a, e) {
            return self.unify(inner_a, inner_e);
        }
        if let Ty::View(inner_e) = e {
            if !matches!(a, Ty::View(_) | Ty::MutView(_)) {
                return self.unify(a, inner_e);
            }
        }
        if let Ty::MutView(inner_e) = e {
            if !matches!(a, Ty::View(_) | Ty::MutView(_)) {
                return self.unify(a, inner_e);
            }
        }
        if let (Ty::Option(oa), Ty::Option(oe)) = (a, e) {
            return self.unify_coerce(oa, oe);
        }
        if let (Ty::Result(oa, ea), Ty::Result(oe, ee)) = (a, e) {
            return self.unify_coerce(oa, oe) && self.unify_coerce(ea, ee);
        }
        if let (Ty::Tuple(ta), Ty::Tuple(te)) = (a, e) {
            if ta.len() == te.len() {
                return ta.iter().zip(te.iter()).all(|(x, y)| self.unify_coerce(x, y));
            }
        }
        self.unify(a, e)
    }

    fn eval_const_expr_in_ctx(&self, expr: &slime_hir::ConstLenExpr) -> ConstLen {
        match expr.eval(&|_| None) {
            Ok(Some(n)) => ConstLen::Value(n),
            _ => ConstLen::Expr(Box::new(expr.clone())),
        }
    }

    fn occurs(&self, var_id: u32, ty: &Ty) -> bool {
        match ty {
            Ty::Infer(v) => match self.slots[self.root(v.id) as usize] {
                Slot::Root { representative, .. } => representative == var_id,
                Slot::Bound(i) => self.occurs(var_id, &self.values[i as usize]),
                Slot::Int(_) | Slot::Float(_) => false,
                Slot::Parent(_) => unreachable!("root cannot have a parent"),
            },
            Ty::TypeRef(t)
            | Ty::Option(t)
            | Ty::VecList(t)
            | Ty::Table(t)
            | Ty::Columns(t)
            | Ty::ColumnsView { elem: t, .. }
            | Ty::Id(t)
            | Ty::Set(t)
            | Ty::Tape(t)
            | Ty::DiffWitness(t)
            | Ty::Owned(t)
            | Ty::Shared(t)
            | Ty::Box(t)
            | Ty::Ptr(t)
            | Ty::MutPtr(t)
            | Ty::Secret(t)
            | Ty::Chan(t)
            | Ty::RecvState(t)
            | Ty::SendOwnedResult(t)
            | Ty::RecvWaitResult(t)
            | Ty::SendWaitResult(t)
            | Ty::WaitEvent(t)
            | Ty::Lock(t)
            | Ty::Iter(t)
            | Ty::Slice(t)
            | Ty::View(t)
            | Ty::MutView(t)
            | Ty::Range(t) => self.occurs(var_id, t),
            Ty::Array(t, len) => {
                matches!(len, Some(ConstLen::Infer(v)) if self.occurs(var_id, &Ty::Infer(*v))) || self.occurs(var_id, t)
            }
            Ty::Result(a, b) | Ty::Map(a, b) | Ty::MapEntry(a, b) | Ty::Run(a, b) => {
                self.occurs(var_id, a) || self.occurs(var_id, b)
            }
            Ty::Branch(a, b, c) => {
                self.occurs(var_id, a) || self.occurs(var_id, b) || self.occurs(var_id, c)
            }
            Ty::Tuple(ts) | Ty::Named(_, ts) => ts.iter().any(|t| self.occurs(var_id, t)),
            Ty::Fn { params, ret, .. } | Ty::Closure { params, ret, .. } => {
                params.iter().any(|(_, t)| self.occurs(var_id, t)) || self.occurs(var_id, ret)
            }
            _ => false,
        }
    }
}

fn subst_const_expr(expr: &slime_hir::ConstLenExpr, args: &[Ty]) -> Box<slime_hir::ConstLenExpr> {
    use slime_hir::ConstLenExpr;
    Box::new(match expr {
        ConstLenExpr::Lit(n) => ConstLenExpr::Lit(*n),
        ConstLenExpr::Param(idx, name) => match args.get(*idx as usize) {
            Some(Ty::ConstVal(k)) => ConstLenExpr::Lit(*k),
            Some(Ty::TypeParam(p, pn)) => ConstLenExpr::Param(*p, pn.clone()),
            _ => ConstLenExpr::Param(*idx, name.clone()),
        },
        ConstLenExpr::Binary { op, lhs, rhs } => ConstLenExpr::Binary {
            op: *op,
            lhs: subst_const_expr(lhs, args),
            rhs: subst_const_expr(rhs, args),
        },
    })
}

/// Substitutes generic type parameters `TypeParam(idx, _)` using `args`.
pub fn subst_ty(ty: &Ty, args: &[Ty]) -> Ty {
    match ty {
        Ty::TypeParam(idx, _) => args.get(*idx as usize).cloned().unwrap_or_else(|| ty.clone()),
        Ty::TypeRef(t) => Ty::TypeRef(Box::new(subst_ty(t, args))),
        Ty::Option(t) => Ty::Option(Box::new(subst_ty(t, args))),
        Ty::Result(t, e) => Ty::Result(Box::new(subst_ty(t, args)), Box::new(subst_ty(e, args))),
        Ty::VecList(t) => Ty::VecList(Box::new(subst_ty(t, args))),
        Ty::Table(t) => Ty::Table(Box::new(subst_ty(t, args))),
        Ty::Columns(t) => Ty::Columns(Box::new(subst_ty(t, args))),
        Ty::ColumnsView { elem, fields } => Ty::ColumnsView {
            elem: Box::new(subst_ty(elem, args)),
            fields: fields.clone(),
        },
        Ty::Id(t) => Ty::Id(Box::new(subst_ty(t, args))),
        Ty::Map(k, v) => Ty::Map(Box::new(subst_ty(k, args)), Box::new(subst_ty(v, args))),
        Ty::MapEntry(k, v) => Ty::MapEntry(Box::new(subst_ty(k, args)), Box::new(subst_ty(v, args))),
        Ty::Set(t) => Ty::Set(Box::new(subst_ty(t, args))),
        Ty::Owned(v) => Ty::Owned(Box::new(subst_ty(v, args))),
        Ty::Shared(t) => Ty::Shared(Box::new(subst_ty(t, args))),
        Ty::Box(t) => Ty::Box(Box::new(subst_ty(t, args))),
        Ty::Ptr(t) => Ty::Ptr(Box::new(subst_ty(t, args))),
        Ty::MutPtr(t) => Ty::MutPtr(Box::new(subst_ty(t, args))),
        Ty::Secret(t) => Ty::Secret(Box::new(subst_ty(t, args))),
        Ty::Chan(t) => Ty::Chan(Box::new(subst_ty(t, args))),
        Ty::RecvState(t) => Ty::RecvState(Box::new(subst_ty(t, args))),
        Ty::SendOwnedResult(t) => Ty::SendOwnedResult(Box::new(subst_ty(t, args))),
        Ty::RecvWaitResult(t) => Ty::RecvWaitResult(Box::new(subst_ty(t, args))),
        Ty::SendWaitResult(t) => Ty::SendWaitResult(Box::new(subst_ty(t, args))),
        Ty::WaitEvent(t) => Ty::WaitEvent(Box::new(subst_ty(t, args))),
        Ty::Lock(t) => Ty::Lock(Box::new(subst_ty(t, args))),
        Ty::Iter(e) => Ty::Iter(Box::new(subst_ty(e, args))),
        Ty::Closure { kind, params, ret } => Ty::Closure {
            kind: *kind,
            params: params.iter().map(|(m, t)| (*m, subst_ty(t, args))).collect(),
            ret: Box::new(subst_ty(ret, args)),
        },
        Ty::Tape(i) => Ty::Tape(Box::new(subst_ty(i, args))),
        Ty::Run(w, i) => Ty::Run(Box::new(subst_ty(w, args)), Box::new(subst_ty(i, args))),
        Ty::Branch(w, i, p) => Ty::Branch(
            Box::new(subst_ty(w, args)),
            Box::new(subst_ty(i, args)),
            Box::new(subst_ty(p, args)),
        ),
        Ty::DiffWitness(t) => Ty::DiffWitness(Box::new(subst_ty(t, args))),
        Ty::Array(t, n) => {
            let len = match n {
                Some(ConstLen::Param(idx, _)) => match args.get(*idx as usize) {
                    Some(Ty::ConstVal(k)) => Some(ConstLen::Value(*k)),
                    Some(Ty::Infer(v)) => Some(ConstLen::Infer(*v)),
                    Some(Ty::TypeParam(p, pn)) => Some(ConstLen::Param(*p, pn.clone())),
                    Some(Ty::Error) => None,
                    _ => n.clone(),
                },
                Some(ConstLen::Expr(expr)) => {
                    match expr.eval(&|idx| match args.get(idx as usize) {
                        Some(Ty::ConstVal(k)) => Some(*k),
                        _ => None,
                    }) {
                        Ok(Some(k)) => Some(ConstLen::Value(k)),
                        _ => Some(ConstLen::Expr(subst_const_expr(expr, args))),
                    }
                }
                other => other.clone(),
            };
            Ty::Array(Box::new(subst_ty(t, args)), len)
        }
        Ty::Slice(t) => Ty::Slice(Box::new(subst_ty(t, args))),
        Ty::View(t) => Ty::View(Box::new(subst_ty(t, args))),
        Ty::MutView(t) => Ty::MutView(Box::new(subst_ty(t, args))),
        Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| subst_ty(t, args)).collect()),
        Ty::Range(t) => Ty::Range(Box::new(subst_ty(t, args))),
        Ty::Named(id, inner) => Ty::Named(*id, inner.iter().map(|t| subst_ty(t, args)).collect()),
        Ty::Fn { params, ret, needs } => Ty::Fn {
            params: params.iter().map(|(m, t)| (*m, subst_ty(t, args))).collect(),
            ret: Box::new(subst_ty(ret, args)),
            needs: needs.clone(),
        },
        other => other.clone(),
    }
}

/// Maps a semantic type (unwrapping `view`/`mut` wrappers) to its built-in method owner symbol
/// and generic type arguments, matching `std/` inherent `impl` blocks.
pub fn builtin_method_owner(ty: &Ty) -> Option<(BuiltinSym, Vec<Ty>)> {
    let inner = match ty {
        Ty::View(t) | Ty::MutView(t) => t.as_ref(),
        other => other,
    };
    Some(match inner {
        Ty::Option(t) => (BuiltinSym::Option, vec![t.as_ref().clone()]),
        Ty::Result(t, e) => (BuiltinSym::Result, vec![t.as_ref().clone(), e.as_ref().clone()]),
        Ty::VecList(t) => (BuiltinSym::Vec, vec![t.as_ref().clone()]),
        Ty::Map(k, v) => (BuiltinSym::Map, vec![k.as_ref().clone(), v.as_ref().clone()]),
        Ty::Set(t) => (BuiltinSym::Set, vec![t.as_ref().clone()]),
        Ty::Iter(t) => (BuiltinSym::Iter, vec![t.as_ref().clone()]),
        Ty::Range(t) => (BuiltinSym::Range, vec![t.as_ref().clone()]),
        Ty::String => (BuiltinSym::String, Vec::new()),
        Ty::Str => (BuiltinSym::Str, Vec::new()),
        Ty::Bool => (BuiltinSym::Bool, Vec::new()),
        Ty::Char => (BuiltinSym::Char, Vec::new()),
        Ty::Int(i) => (
            match i {
                IntTy::I8 => BuiltinSym::I8,
                IntTy::I16 => BuiltinSym::I16,
                IntTy::I32 => BuiltinSym::I32,
                IntTy::I64 => BuiltinSym::I64,
                IntTy::Isize => BuiltinSym::Isize,
                IntTy::U8 => BuiltinSym::U8,
                IntTy::U16 => BuiltinSym::U16,
                IntTy::U32 => BuiltinSym::U32,
                IntTy::U64 => BuiltinSym::U64,
                IntTy::Usize => BuiltinSym::Usize,
            },
            Vec::new(),
        ),
        Ty::Float(FloatTy::F32) => (BuiltinSym::F32, Vec::new()),
        Ty::Float(FloatTy::F64) => (BuiltinSym::F64, Vec::new()),
        Ty::Vec(VecElem::F32, 2) => (BuiltinSym::Vec2f, Vec::new()),
        Ty::Vec(VecElem::F32, 3) => (BuiltinSym::Vec3f, Vec::new()),
        Ty::Vec(VecElem::F32, 4) => (BuiltinSym::Vec4f, Vec::new()),
        _ => return None,
    })
}
