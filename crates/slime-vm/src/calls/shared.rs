use std::sync::atomic::Ordering;

use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn extract_carrier_u64(val: &Value, label: &str) -> Result<u64, VmError> {
        match val {
            Value::Struct { fields, .. } if !fields.is_empty() => match fields[0] {
                Value::U64(h) => Ok(h),
                _ => Err(VmError::Runtime(format!("{label} field 0 must be u64"))),
            },
            Value::U64(h) => Ok(*h),
            _ => Err(VmError::Runtime(format!("{label} expected struct/u64 carrier"))),
        }
    }
    pub(crate) fn extract_fat_pair(val: &Value) -> Result<(u64, u64), VmError> {
        match val {
            Value::Struct { fields, .. } if fields.len() == 2 => match (&fields[0], &fields[1]) {
                (Value::U64(data), Value::U64(vt)) => Ok((*data, *vt)),
                _ => Err(VmError::Runtime("fat pointer fields must be (u64, u64)".into())),
            },
            _ => Err(VmError::Runtime("expected fat-pointer struct (data, vtable)".into())),
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn drop_fat_object(
        &mut self,
        data_id: u64,
        vt_id: u64,
        owned: bool,
        run_drop_fn: bool,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        if !owned {
            self.borrowed_fat_refs.remove(&data_id);
            return Ok(());
        }
        if data_id == 0
            && self
                .module
                .vtables
                .get(vt_id as usize)
                .is_some_and(|v| matches!(&v.concrete_ty, Type::Struct(sid) if self.module.structs[sid.index()].fields.is_empty()))
        {
            return Ok(());
        }
        let Some(val) = self.heap_cells.remove(&data_id) else {
            return Err(self.record_trap(
                TrapCode::StaleHandle,
                TrapOperandKind::None,
                data_id,
                vt_id,
                "double-drop or invalid owned fat pointer",
                span,
            ));
        };
        let vt = self
            .fat_cell_vtables
            .remove(&data_id)
            .unwrap_or(VtableId(vt_id as u32));
        if run_drop_fn {
            if let Some(drop_fn) = self.module.vtables.get(vt.index()).and_then(|v| v.drop_fn) {
            if matches!(
                self.module.functions[drop_fn.index()].locals.first().map(|l| &l.ty),
                Some(Type::Ref { .. })
            ) {
                self.heap_cells.insert(data_id, val);
                let _ = self.run_nested_call(
                    drop_fn,
                    vec![Value::Ref(RefTarget::Heap {
                        alloc_id: data_id,
                        steps: Vec::new(),
                    })],
                    span,
                    caps,
                    tracer,
                )?;
                let _ = self.heap_cells.remove(&data_id);
            } else {
                let _ = self.run_nested_call(drop_fn, vec![val], span, caps, tracer)?;
            }
        }
        }
        self.free_count += 1;
        self.drop_count += 1;
        Ok(())
    }
    pub(crate) fn write_ref_simple(&mut self, rt: &RefTarget, val: Value, span: Span) -> Result<(), VmError> {
        self.mutate_target(rt, span, |slot, steps| {
            if steps.is_empty() {
                *slot = val;
                Ok(())
            } else {
                Err(VmError::Runtime("nested projection ref write unsupported in intrinsic".into()))
            }
        })
    }
    /// Inspect the live strong atomic reference count of a `Shared<T>` handle.
    pub fn shared_refcount(&self, handle: u64) -> Option<u64> {
        self.shared_cells
            .get(&handle)
            .map(|(rc, _, _)| rc.load(Ordering::Acquire))
    }
}
