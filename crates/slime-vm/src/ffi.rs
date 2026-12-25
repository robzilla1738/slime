//! Safe-Rust `extern "c"` dispatch registry and `.slimerun` boundary-taint recorder for `slime-vm`.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::value::Value;

/// `.slimerun` replay fidelity tag attached to foreign `extern "c"` calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfiFidelity {
    /// Deterministic value-only call whose arguments and return value can be logged verbatim.
    ValueLogged,
    /// Call accepting `MutPtr<T>` or mutating foreign state; marks the `.slimerun` trace tainted.
    BoundaryTainted,
}

impl FfiFidelity {
    /// Canonical `.slimerun` string tag.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ValueLogged => "value_logged",
            Self::BoundaryTainted => "boundary_tainted",
        }
    }
}

/// Recorded invocation of an `extern "c"` symbol inside `slime-vm`.
#[derive(Clone, Debug, PartialEq)]
pub struct FfiCallRecord {
    /// Foreign symbol name.
    pub symbol: String,
    /// Replay fidelity classification (`value_logged` or `boundary_tainted`).
    pub fidelity: FfiFidelity,
    /// Snapshot of scalar arguments passed across the boundary.
    pub args: Vec<Value>,
    /// Returned scalar value.
    pub ret: Value,
}

type FfiCallback = Arc<dyn Fn(&[Value]) -> Result<Value, String> + Send + Sync>;

struct RegisteredFfi {
    fidelity: FfiFidelity,
    callback: FfiCallback,
}

/// Safe-Rust registry allowing `slime-vm` to invoke `extern "c"` shims while tracking `.slimerun`
/// fidelity (`boundary_tainted` whenever a `MutPtr<T>` C call runs).
#[derive(Default)]
pub struct ExternCRegistry {
    symbols: BTreeMap<String, RegisteredFfi>,
    records: Vec<FfiCallRecord>,
}

impl ExternCRegistry {
    /// Construct an empty `extern "c"` registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a foreign C symbol with its `.slimerun` replay fidelity.
    pub fn register(
        &mut self,
        symbol: impl Into<String>,
        fidelity: FfiFidelity,
        callback: impl Fn(&[Value]) -> Result<Value, String> + Send + Sync + 'static,
    ) {
        self.symbols.insert(
            symbol.into(),
            RegisteredFfi {
                fidelity,
                callback: Arc::new(callback),
            },
        );
    }

    /// Invoke a registered `extern "c"` symbol and record its fidelity in the call log.
    pub fn call(&mut self, symbol: &str, args: &[Value]) -> Result<Value, String> {
        let Some(entry) = self.symbols.get(symbol) else {
            return Err(format!("unresolved extern \"c\" symbol `{symbol}`"));
        };
        let ret = (entry.callback)(args)?;
        self.records.push(FfiCallRecord {
            symbol: symbol.to_owned(),
            fidelity: entry.fidelity,
            args: args.to_vec(),
            ret: ret.clone(),
        });
        Ok(ret)
    }

    /// Return all recorded foreign calls.
    pub fn records(&self) -> &[FfiCallRecord] {
        &self.records
    }

    /// True if any recorded call crossed a `MutPtr<T>` (`boundary_tainted`) boundary.
    pub fn is_boundary_tainted(&self) -> bool {
        self.records
            .iter()
            .any(|r| r.fidelity == FfiFidelity::BoundaryTainted)
    }
}
