//! Generated single-source-of-truth registry of built-in types, methods,
//! capabilities, and handles loaded from `contracts/v007_ops.toml`.

/// Classification of a built-in entry in the canonical contract table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinKind {
    /// Instance method called as `value.method(...)`.
    Method,
    /// Static/associated function called as `Type.method(...)`.
    Static,
    /// Built-in value constructor such as `Some(x)` or `None`.
    Ctor,
    /// Free built-in function such as `sin(x)` or `println(x)`.
    Free,
    /// Capability operation called as `Cap.method(...)`.
    Cap,
    /// Method on an owned linear handle such as `File.read(...)`.
    Handle,
}

impl BuiltinKind {
    /// Stable lowercase label for JSON and diagnostic output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Method => "method",
            Self::Static => "static",
            Self::Ctor => "ctor",
            Self::Free => "free",
            Self::Cap => "cap",
            Self::Handle => "handle",
        }
    }
}

/// One built-in operation entry generated from `contracts/v007_ops.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinEntry {
    /// Owning type or capability name (e.g. `"Option"`, `"Vec"`, `"Fs"`, `"builtin"`).
    pub receiver: &'static str,
    /// Method, function, or constructor name.
    pub method: &'static str,
    /// Entry classification.
    pub kind: BuiltinKind,
    /// Human-readable Slime signature.
    pub signature: &'static str,
    /// Declarative parameter type specs (excluding receiver).
    pub params: &'static [&'static str],
    /// Declarative return type spec.
    pub returns: &'static str,
    /// Minimum runtime argument count.
    pub min_args: usize,
    /// Maximum runtime argument count.
    pub max_args: usize,
    /// Required explicit type argument count (e.g. `1` for `parse.<T>()`).
    pub type_arity: usize,
    /// Whether this operation requires exclusive mutable receiver access.
    pub mutates: bool,
    /// Whether this operation linearly consumes `self` (`take self`).
    pub consumes: bool,
    /// Required capability name, or empty string when pure.
    pub cap: &'static str,
    /// Self-contained runnable Slime example snippet, or empty for legacy ops with file examples.
    pub example: &'static str,
    /// Claimed target names (`"vm"`, `"jit"`, `"native"`, `"wasm"`, `"gpu"`).
    pub targets: &'static [&'static str],
    /// Short one-line description.
    pub doc: &'static str,
    /// Stable numeric contract trace ID (`0` for non-trace language built-ins).
    pub op_id: u32,
}

/// Built-in capability specification generated from `contracts/v007_ops.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapSpec {
    /// Capability name (e.g. `"Fs"`, `"Net"`, `"Clock"`).
    pub name: &'static str,
    /// Active operation names callable on the capability.
    pub methods: &'static [&'static str],
    /// Provider constructor names (e.g. `"Fixed"`, `"Memory"`).
    pub provider_ctors: &'static [&'static str],
    /// Provider constant values (e.g. `"Null"`, `"Os"`).
    pub provider_values: &'static [&'static str],
    /// Whether the capability has an active runtime provider.
    pub runtime_active: bool,
}

/// Owned linear handle specification generated from `[handles.*]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandleSpec {
    /// Handle type name (e.g. `"File"`, `"TcpStream"`).
    pub name: &'static str,
    /// Owning capability name.
    pub cap: &'static str,
    /// Whether the handle must be linearly consumed.
    pub linear: bool,
    /// Whether the handle is `@copy`.
    pub is_copy: bool,
    /// Whether the handle is `Send`.
    pub is_send: bool,
}

include!(concat!(env!("OUT_DIR"), "/builtins_gen.rs"));

/// Looks up a built-in entry by receiver type name, method name, and kind.
pub fn find_entry(receiver: &str, method: &str, kind: BuiltinKind) -> Option<&'static BuiltinEntry> {
    ALL_BUILTINS
        .iter()
        .find(|e| e.receiver == receiver && e.method == method && e.kind == kind)
}

/// Looks up a built-in capability spec by name.
pub fn cap_spec(name: &str) -> Option<&'static CapSpec> {
    BUILTIN_CAP_SPECS.iter().find(|c| c.name == name)
}

/// Looks up a built-in handle spec by name.
pub fn handle_spec(name: &str) -> Option<&'static HandleSpec> {
    BUILTIN_HANDLES.iter().find(|h| h.name == name)
}

/// Returns all built-in entries matching `query`:
/// - leading `.method` matches every type implementing `method`
/// - `Type.method` matches exact receiver and method
/// - `Type` matches all entries owned by `Type`
/// - unqualified `name` matches free/ctor entries or matching method names
pub fn query_builtins(query: &str) -> Vec<&'static BuiltinEntry> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    if let Some(method) = q.strip_prefix('.') {
        return ALL_BUILTINS
            .iter()
            .filter(|e| e.method == method && e.kind != BuiltinKind::Free)
            .collect();
    }
    if let Some((owner, method)) = q.split_once('.') {
        let base_owner = owner.split('<').next().unwrap_or(owner).trim();
        return ALL_BUILTINS
            .iter()
            .filter(|e| {
                (e.receiver == base_owner || e.cap == base_owner && e.kind == BuiltinKind::Cap)
                    && e.method == method.trim()
            })
            .collect();
    }
    let exact_owner: Vec<&'static BuiltinEntry> = ALL_BUILTINS
        .iter()
        .filter(|e| e.receiver == q || (e.cap == q && e.kind == BuiltinKind::Cap))
        .collect();
    if !exact_owner.is_empty() {
        return exact_owner;
    }
    ALL_BUILTINS.iter().filter(|e| e.method == q).collect()
}
