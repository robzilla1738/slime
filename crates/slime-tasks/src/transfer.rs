//! Type-only `Send` and `Sync` classification for the task contract.
//!
//! The compiler and the runtime share one decision procedure: whether a value
//! may move to another task or be shared with another task is decided from
//! its type alone. A refusal carries the path of the field that blocks it.

use std::fmt;

/// Stored/returned closure ownership kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClosureKind {
    /// Immutable/shared captures.
    Fn,
    /// Exclusive mutable captures.
    FnMut,
    /// Consuming captures.
    FnOnce,
}

impl ClosureKind {
    /// Surface spelling used in diagnostics.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Fn => "Fn",
            Self::FnMut => "FnMut",
            Self::FnOnce => "FnOnce",
        }
    }
}

/// Built-in foreign/OS resource handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ForeignHandle {
    /// `File`
    File,
    /// `TcpListener`
    TcpListener,
    /// `TcpStream`
    TcpStream,
    /// `DbConn`
    DbConn,
    /// `DbStmt`
    DbStmt,
    /// `DbTx`
    DbTx,
    /// `DbRows`
    DbRows,
    /// `HttpReq`
    HttpReq,
    /// `WsSession`
    WsSession,
    /// `WsFrame`
    WsFrame,
    /// `TlsServerCtx`
    TlsServerCtx,
    /// `TlsClientCtx`
    TlsClientCtx,
    /// `TlsStream`
    TlsStream,
    /// `DesktopWindow`
    DesktopWindow,
    /// `PickedFile`
    PickedFile,
}

impl ForeignHandle {
    /// Type name in Slime source.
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

    /// Whether the handle may move to another task.
    pub const fn is_send(self) -> bool {
        matches!(
            self,
            Self::File
                | Self::TcpListener
                | Self::TcpStream
                | Self::HttpReq
                | Self::WsFrame
                | Self::TlsServerCtx
                | Self::TlsClientCtx
        )
    }

    /// Whether the handle is linear and therefore cannot cross a
    /// channel/lock payload boundary.
    pub const fn is_linear(self) -> bool {
        true
    }
}

/// The two task-boundary obligations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Requirement {
    /// May move to another task (`Send`).
    Send,
    /// May be shared with another task (`Sync`).
    Sync,
}

impl Requirement {
    /// Diagnostic spelling.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Send => "Send",
            Self::Sync => "Sync",
        }
    }
}

/// A refusal to transfer or share a value, with the blocking field path.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Refusal {
    /// Obligation that failed.
    pub requirement: Requirement,
    /// Field path from the outermost value to the blocking leaf.
    pub path: Vec<String>,
    /// Why the leaf blocks the obligation.
    pub reason: String,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not {}: ", self.requirement.name())?;
        if !self.path.is_empty() {
            write!(f, "{}: ", self.path.join(" -> "))?;
        }
        write!(f, "{}", self.reason)
    }
}

/// Reference type lattice used by the task contract and its generated matrix.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RefTy {
    /// `()`
    Unit,
    /// `bool`
    Bool,
    /// Integer scalar.
    Int,
    /// Floating scalar.
    Float,
    /// `char`
    Char,
    /// Owned `String`
    String,
    /// Borrowed `str`
    Str,
    /// Fixed array `[T; N]`
    Array(Box<RefTy>),
    /// `Vec<T>`
    Vec(Box<RefTy>),
    /// `Option<T>`
    Option(Box<RefTy>),
    /// `Result<T, E>`
    Result(Box<RefTy>, Box<RefTy>),
    /// Tuple fields.
    Tuple(Vec<RefTy>),
    /// `Map<K, V>`
    Map(Box<RefTy>, Box<RefTy>),
    /// `Set<T>`
    Set(Box<RefTy>),
    /// `table<T>`
    Table(Box<RefTy>),
    /// `columns<T>`
    Columns(Box<RefTy>),
    /// `columns<T, ...>` projection view.
    ColumnsView,
    /// `Owned<T>`
    Owned(Box<RefTy>),
    /// `Shared<T>`
    Shared(Box<RefTy>),
    /// `Box<T>`
    Boxed(Box<RefTy>),
    /// `Secret<T>`
    Secret(Box<RefTy>),
    /// `Id<T>`
    Id(Box<RefTy>),
    /// `Range<T>`
    Range(Box<RefTy>),
    /// Borrowed slice `[T]`
    Slice(Box<RefTy>),
    /// Shared borrowed `view T`
    View(Box<RefTy>),
    /// Exclusive borrowed `mut T`
    MutView(Box<RefTy>),
    /// Raw immutable pointer `Ptr<T>`
    Ptr(Box<RefTy>),
    /// Raw mutable pointer `MutPtr<T>`
    MutPtr(Box<RefTy>),
    /// Borrowed erased `dyn Trait`
    DynTrait(String),
    /// Owned erased `Box<dyn Trait>`
    BoxDyn(String),
    /// Stored/erased closure.
    Closure(ClosureKind),
    /// Unboxed function value `fn(...)`.
    FnPtr,
    /// `Chan<T>`
    Chan(Box<RefTy>),
    /// `Lock<T>`
    Lock(Box<RefTy>),
    /// `AtomicU64`
    AtomicU64,
    /// `AtomicBool`
    AtomicBool,
    /// Built-in foreign handle.
    Foreign(ForeignHandle),
    /// Capability provider state bound in a `with` scope.
    Provider {
        /// Capability name.
        capability: String,
        /// Provider state value.
        state: Box<RefTy>,
    },
    /// Owned web-worker endpoint handle.
    WebWorker,
    /// Shader-only GPU resource handle.
    GpuResource,
    /// Device-owned GPU buffer.
    GpuBuffer(Box<RefTy>),
    /// Submitted device operation carrying a result payload.
    DeviceSubmission(Box<RefTy>),
    /// Foreign callback, with optional captured context.
    ForeignCallback {
        /// Callback name for diagnostics.
        name: String,
        /// Whether the callback is declared thread-safe.
        thread_safe: bool,
        /// Optional callback context value.
        context: Option<Box<RefTy>>,
    },
    /// User struct with named fields.
    Named {
        /// Type name.
        name: String,
        /// Fields in declaration order.
        fields: Vec<(String, RefTy)>,
    },
    /// User enum with named variants and fields.
    Enum {
        /// Type name.
        name: String,
        /// Variants in declaration order.
        variants: Vec<(String, Vec<(String, RefTy)>)>,
    },
    /// Mutable map entry handle.
    MapEntry,
    /// Multiplexed wait event payload.
    WaitEvent(Box<RefTy>),
    /// Single-task iterator state.
    Iter(Box<RefTy>),
    /// Single-task replay state.
    Replay,
    /// Generic type parameter whose concrete type is not known yet.
    TypeParam(u32),
}

impl RefTy {
    /// Check whether this type may move to another task.
    pub fn check_send(&self) -> Result<(), Refusal> {
        let mut visiting = Vec::new();
        self.check(Requirement::Send, &mut visiting)
    }

    /// Check whether this type may be shared with another task.
    pub fn check_sync(&self) -> Result<(), Refusal> {
        let mut visiting = Vec::new();
        self.check(Requirement::Sync, &mut visiting)
    }

    fn check(&self, req: Requirement, visiting: &mut Vec<String>) -> Result<(), Refusal> {
        let ok = |_req: Requirement| Ok(());
        let refuse = |reason: &str| Err(self.refusal(req, reason));
        match self {
            Self::Unit
            | Self::Bool
            | Self::Int
            | Self::Float
            | Self::Char
            | Self::String
            | Self::AtomicU64
            | Self::AtomicBool
            | Self::Id(_) => ok(req),
            Self::Str => {
                if req == Requirement::Send {
                    refuse("borrowed text cannot move to another task")
                } else {
                    ok(req)
                }
            }
            Self::Array(t)
            | Self::Vec(t)
            | Self::Option(t)
            | Self::Table(t)
            | Self::Columns(t)
            | Self::Owned(t)
            | Self::Boxed(t)
            | Self::Secret(t)
            | Self::Range(t) => t.check(req, visiting),
            Self::Result(a, b) | Self::Map(a, b) => {
                a.check(req, visiting)?;
                b.check(req, visiting)
            }
            Self::Set(t) => t.check(req, visiting),
            Self::Tuple(fields) => {
                for (i, field) in fields.iter().enumerate() {
                    field
                        .check(req, visiting)
                        .map_err(|r| r.prepend(format!("field {i} of tuple")))?;
                }
                ok(req)
            }
            Self::Slice(t) | Self::View(t) => {
                if req == Requirement::Send {
                    refuse("borrowed view cannot move to another task")
                } else {
                    t.check(req, visiting)
                }
            }
            Self::MutView(_) => refuse("exclusive mutable view is neither Send nor Sync"),
            Self::Ptr(_) => refuse("raw pointer `Ptr<T>` is neither Send nor Sync"),
            Self::MutPtr(_) => refuse("raw mutable pointer `MutPtr<T>` is neither Send nor Sync"),
            Self::DynTrait(name) => refuse(&format!(
                "erased trait object `dyn {name}` hides its concrete type"
            )),
            Self::BoxDyn(name) => refuse(&format!(
                "erased heap trait object `Box<dyn {name}>` is neither Send nor Sync"
            )),
            Self::Closure(kind) => refuse(&format!(
                "erased closure `{}` hides its captured environment",
                kind.name()
            )),
            Self::FnPtr => refuse("unboxed closure is not Send or Sync"),
            Self::Chan(payload) => payload
                .check(Requirement::Send, visiting)
                .map_err(|r| r.qualify("channel payload")),
            Self::Lock(payload) => payload
                .check(Requirement::Send, visiting)
                .map_err(|r| r.qualify("lock payload")),
            Self::Shared(inner) => {
                if let Err(r) = inner.check(Requirement::Send, visiting) {
                    return Err(r.qualify("Shared<T> value must be Send and Sync"));
                }
                inner
                    .check(Requirement::Sync, visiting)
                    .map_err(|r| r.qualify("Shared<T> value must be Send and Sync"))
            }
            Self::Foreign(handle) => {
                if req == Requirement::Send {
                    if handle.is_send() {
                        ok(req)
                    } else {
                        refuse(&format!(
                            "foreign handle `{}` is not Send across tasks",
                            handle.name()
                        ))
                    }
                } else {
                    refuse(&format!(
                        "foreign handle `{}` is not Sync; move it or wrap it in `Lock`",
                        handle.name()
                    ))
                }
            }
            Self::Provider { capability, state } => {
                if let Err(r) = state.check(Requirement::Send, visiting) {
                    return Err(r.qualify(&format!(
                        "provider state for `{capability}` is shared by every task in its scope"
                    )));
                }
                state
                    .check(Requirement::Sync, visiting)
                    .map_err(|r| {
                        r.qualify(&format!(
                            "provider state for `{capability}` is shared by every task in its scope"
                        ))
                    })
            }
            Self::WebWorker => {
                if req == Requirement::Send {
                    ok(req)
                } else {
                    refuse("web worker handle is not Sync; send messages instead of sharing it")
                }
            }
            Self::GpuResource => {
                refuse("GPU resource handle is device-only and neither Send nor Sync")
            }
            Self::GpuBuffer(_) => refuse(
                "GPU buffer is device-owned and cannot move or be shared across tasks; submit it through a device submission",
            ),
            Self::DeviceSubmission(payload) => {
                if req == Requirement::Send {
                    payload
                        .check(Requirement::Send, visiting)
                        .map_err(|r| {
                            r.prepend("field `payload` of device submission".to_owned())
                                .qualify("device submission payload must be owned and Send")
                        })
                } else {
                    refuse("device submission handle is single-owner and not Sync")
                }
            }
            Self::ForeignCallback {
                name,
                thread_safe,
                context,
            } => {
                if !*thread_safe {
                    return refuse(&format!(
                        "foreign callback `{name}` is not declared thread-safe"
                    ));
                }
                if let Some(context) = context {
                    if let Err(r) = context.check(Requirement::Send, visiting) {
                        return Err(r
                            .prepend(format!("field `context` of callback `{name}`"))
                            .qualify(&format!(
                                "foreign callback `{name}` context must be Send and Sync"
                            )));
                    }
                    context.check(Requirement::Sync, visiting).map_err(|r| {
                        r.prepend(format!("field `context` of callback `{name}`"))
                            .qualify(&format!(
                                "foreign callback `{name}` context must be Send and Sync"
                            ))
                    })?;
                }
                ok(req)
            }
            Self::Named { name, fields } => {
                if !visiting.iter().any(|seen| seen == name) {
                    visiting.push(name.clone());
                    for (field_name, field_ty) in fields {
                        if let Err(r) = field_ty.check(req, visiting) {
                            visiting.pop();
                            return Err(r.prepend(format!("field `{field_name}` of `{name}`")));
                        }
                    }
                    visiting.pop();
                }
                ok(req)
            }
            Self::Enum { name, variants } => {
                if !visiting.iter().any(|seen| seen == name) {
                    visiting.push(name.clone());
                    for (variant_name, fields) in variants {
                        for (field_name, field_ty) in fields {
                            if let Err(r) = field_ty.check(req, visiting) {
                                visiting.pop();
                                return Err(r.prepend(format!(
                                    "variant `{variant_name}`, field `{field_name}` of `{name}`"
                                )));
                            }
                        }
                    }
                    visiting.pop();
                }
                ok(req)
            }
            Self::ColumnsView => refuse("column projection view is neither Send nor Sync"),
            Self::MapEntry => refuse("mutable map entry handle is neither Send nor Sync"),
            Self::WaitEvent(_) => refuse("`@linear` wait event handle is neither Send nor Sync"),
            Self::Iter(_) => refuse("iterator state is single-task and neither Send nor Sync"),
            Self::Replay => refuse("replay state is single-task and neither Send nor Sync"),
            Self::TypeParam(i) => refuse(&format!(
                "type parameter {} must inherit its {} requirement from the caller",
                i + 1,
                req.name()
            )),
        }
    }

    fn refusal(&self, requirement: Requirement, reason: &str) -> Refusal {
        Refusal {
            requirement,
            path: Vec::new(),
            reason: reason.to_owned(),
        }
        .with_requirement(requirement)
    }
}

impl Refusal {
    fn with_requirement(mut self, requirement: Requirement) -> Self {
        self.requirement = requirement;
        self
    }

    fn prepend(mut self, label: String) -> Self {
        self.path.insert(0, label);
        self
    }

    fn qualify(mut self, label: &str) -> Self {
        let message = format!("{label}: {}", self.reason);
        if self.path.is_empty() {
            self.reason = message;
        } else {
            self.path.insert(0, label.to_owned());
        }
        self
    }
}
