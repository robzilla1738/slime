use slime_mir::{layout, HandleOp, Span, Type};

use crate::patterns::{step_mut, step_ref};
use crate::value::{RefTarget, Value};
use crate::vm::{Vm, VmError};

impl Vm<'_> {
    pub(super) fn handle_exchange(
        &mut self,
        op: HandleOp,
        tag: u32,
        key: u64,
        target: &RefTarget,
        span: Span,
    ) -> Result<u64, VmError> {
        let (id, present) = self.inspect_target(target, span, |root, steps| {
            match step_ref(root, steps, span)? {
                Value::Enum { id, variant, .. } => Ok((*id, *variant == 1)),
                _ => Err(VmError::Runtime("handle exchange requires Option".into())),
            }
        })?;
        let bytes = layout::allocation_width(self.module, &Type::Enum(id)) + 24;
        let mut handles = std::mem::take(&mut self.handles);
        let result = handles.exchange(op, tag, key, present, |stored, ()| {
            if op == HandleOp::Publish && self.memory_budget.is_active() {
                if self.memory_budget.try_charge(bytes).is_err() {
                    return Ok(false);
                }
                self.reserved_bytes = self.memory_budget.used_bytes();
            }
            self.mutate_target(target, span, |root, steps| {
                let cell = step_mut(root, steps, span)?;
                if op.deposits() {
                    let empty = Value::Enum { id, variant: 0, payload: Vec::new() };
                    *stored = Some(std::mem::replace(cell, empty));
                } else {
                    if !matches!(stored, Some(Value::Enum { id: stored_id, .. }) if *stored_id == id) {
                        return Ok(false);
                    }
                    *cell = stored.take().expect("validated handle entry");
                }
                Ok(true)
            })
        });
        self.handles = handles;
        let value = result?;
        if value != 0 {
            match op {
                HandleOp::Publish => self.record_alloc(bytes),
                HandleOp::Retire => {
                    self.free_count += 1;
                    self.release_memory(bytes);
                }
                _ => {}
            }
        }
        Ok(value)
    }
}
