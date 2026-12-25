use slime_mir::{BlockId, FuncId, Span};

use crate::value::Value;

/// Event emitted on writes when write tracing is enabled.
#[derive(Clone, Debug)]
pub struct WriteEvent {
    pub tick: u64,
    pub span: Span,
    pub func: FuncId,
    pub local_name: String,
    pub field_path: String,
    pub old_value: Option<Value>,
    pub new_value: Value,
}

/// Optional per-field write trace hook for deterministic debugging and diffing.
pub trait WriteTraceHook {
    fn on_write(&mut self, event: WriteEvent);
}

#[derive(Default)]
pub struct VecWriteTracer {
    pub events: Vec<WriteEvent>,
}

impl WriteTraceHook for VecWriteTracer {
    fn on_write(&mut self, event: WriteEvent) {
        self.events.push(event);
    }
}

/// Directed MIR basic-block branch edge `(func_id, from_bb, to_bb)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BranchEdgeEvent {
    pub func: FuncId,
    pub from: BlockId,
    pub to: BlockId,
}
