use std::fmt::Write as _;

use slime_mir::{BlockId, FuncId, Module, Span, TrapCode, Type};

use crate::value::{RefStep, Value};

/// Location after following references and applying the runtime slice offset.
/// Frame zero denotes a global. Stack slots are unique within an invocation.
#[derive(Clone, Debug)]
pub struct WriteTarget {
    pub frame: u64,
    pub slot: u32,
    pub name: String,
}

pub(crate) fn resolved_path(
    module: &Module,
    mut name: String,
    ty: &Type,
    steps: &[RefStep],
) -> String {
    let mut ty = Some(ty);
    for step in steps {
        ty = match (step, ty) {
            (RefStep::Field(i), Some(Type::Struct(s))) => {
                let field = &module.structs[s.index()].fields[*i as usize];
                name.push('.');
                name.push_str(&field.name);
                Some(&field.ty)
            }
            (RefStep::Field(i), ty) => {
                let _ = write!(name, ".{i}");
                match ty {
                    Some(Type::Tuple(fields)) => fields.get(*i as usize),
                    _ => None,
                }
            }
            (RefStep::Index(i), ty) => {
                let _ = write!(name, "[{i}]");
                match ty {
                    Some(Type::Array(inner, _) | Type::Slice { elem: inner, .. }) => {
                        Some(inner.as_ref())
                    }
                    _ => None,
                }
            }
            (RefStep::Downcast(i), _) => {
                let _ = write!(name, "@{i}");
                None
            }
        };
    }
    name
}

/// Event emitted on writes when write tracing is enabled.
#[derive(Clone, Debug)]
pub struct WriteEvent {
    pub task_id: u32,
    pub tick: u64,
    /// Invocation of the writer, distinct from the owner for an inout argument.
    pub frame: u64,
    pub target: Option<WriteTarget>,
    pub span: Span,
    pub func: FuncId,
    pub local_name: String,
    pub field_path: String,
    pub old_value: Option<Value>,
    pub new_value: Value,
}

/// Optional per-field write trace hook for deterministic debugging and diffing.
pub trait WriteTraceHook {
    /// Filter before cloning the old value or formatting names. Large programs
    /// may have millions of temporary assignments per visible mutation.
    fn wants_write(&mut self, _temporary: bool, _value: &Value) -> bool {
        true
    }
    fn on_write(&mut self, event: WriteEvent);
    fn on_capability(
        &mut self,
        _cap: &str,
        _method: &str,
        _args: &[Value],
        _result: Result<&Value, TrapCode>,
    ) {
    }
    /// The task identity is the one passed to the capability provider.
    fn on_capability_in_task(
        &mut self,
        _task_id: u32,
        cap: &str,
        method: &str,
        args: &[Value],
        result: Result<&Value, TrapCode>,
    ) {
        self.on_capability(cap, method, args, result);
    }
    fn on_print(&mut self, _text: &str) {}
    fn on_print_in_task(&mut self, _task_id: u32, text: &str) {
        self.on_print(text);
    }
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
