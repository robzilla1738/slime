
use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    /// Dispatch one admitted child. A successful return makes one slot
    /// available, even if other children are still waiting for their turn.
    pub(crate) fn run_ready_child(
        &mut self,
        scope: &mut VmTaskScope,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        let index = match &mut self.task_schedule {
            Some(schedule) if scope.ready.len() > 1 => schedule.select(scope.ready.len())?,
            _ => 0,
        };
        let child = scope.ready.remove(index).expect("admitted child");
        if let Some(cleanup) = child.on_cancel {
            scope.cleanups.push((cleanup, child.context));
        }
        let item = (child.function, None, child.context);
        let result = self.run_vm_task_items(&[item], span, caps, tracer);
        if let Ok(Value::I32(0)) = result {
            return Ok(());
        }
        // A child that never ran still owns its capture wrapper. Started
        // children have already released it and only need their cancel hooks.
        for pending in scope.ready.drain(..).rev() {
            if let Some(discard) = pending.discard {
                let _ = self.run_nested_call(discard, vec![Value::U64(pending.context)], span, caps, tracer);
            }
        }
        for (cleanup, context) in scope.cleanups.drain(..).rev() {
            let _ = self.run_nested_call(cleanup, vec![Value::U64(context)], span, caps, tracer);
        }
        let Value::I32(rc) = result? else {
            return Err(VmError::Runtime("invalid child status".into()));
        };
        scope.failed = rc;
        Ok(())
    }
    pub(crate) fn run_vm_task_items(
        &mut self,
        items: &[(FuncId, Option<FuncId>, u64)],
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let parent = self.task_id;
        let base = self.last_task_id;
        self.last_task_id = u32::try_from(items.len())
            .ok()
            .and_then(|count| base.checked_add(count))
            .ok_or_else(|| VmError::Runtime("VM task identity exhausted".into()))?;
        let mut invoke = |vm: &mut Self, index: usize, function: FuncId| {
            vm.task_id = base + index as u32 + 1;
            let result = vm.run_nested_call(function, vec![Value::U64(items[index].2)], span, caps, tracer);
            vm.task_id = parent;
            result
        };
        let mut armed = Vec::new();
        let mut trap_rc = 0i32;
        // Preserve the ordinary VM's allocation-free traversal. Only a
        // controlled run needs a permutation of the original spawn indices.
        let mut pending = self.task_schedule.as_ref().filter(|_| items.len() > 1)
            .map(|_| (0..items.len()).collect::<Vec<_>>());
        for i in 0..items.len() {
            let index = match (&mut self.task_schedule, &mut pending) {
                (Some(schedule), Some(tasks)) => {
                    if i + 1 < tasks.len() {
                        let offset = schedule.select(tasks.len() - i)?;
                        tasks.swap(i, i + offset);
                    }
                    tasks[i]
                }
                _ => i,
            };
            let (tf, cancel_fn, _) = items[index];
            if let Some(cf) = cancel_fn {
                armed.push((index, cf));
            }
            match invoke(self, index, tf) {
                Ok(Value::I32(0)) | Ok(Value::Unit) => {}
                Ok(Value::I32(code)) => {
                    trap_rc = code;
                    break;
                }
                Err(VmError::Trap { code, .. }) => {
                    trap_rc = code as i32;
                    break;
                }
                Err(e) => return Err(e),
                _ => {}
            }
        }
        if trap_rc != 0 {
            for (index, cf) in armed.into_iter().rev() {
                let _ = invoke(self, index, cf);
            }
        }
        Ok(Value::I32(trap_rc))
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn vm_par_reduce(
        &mut self,
        start: usize,
        end: usize,
        leaf: usize,
        identity: &Value,
        map_leaf: FuncId,
        merge: FuncId,
        user_ctx: u64,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let n = end - start;
        if n <= leaf {
            let hid = self.next_heap_id;
            self.next_heap_id += 1;
            self.heap_cells.insert(hid, identity.clone());
            let res = self.run_nested_call(
                map_leaf,
                vec![
                    Value::U64(start as u64),
                    Value::U64(end as u64),
                    Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() }),
                    Value::U64(user_ctx),
                ],
                span,
                caps,
                tracer,
            );
            let acc = self.heap_cells.remove(&hid).ok_or_else(|| VmError::Runtime("par leaf cell missing".into()))?;
            let _ = res?;
            return Ok(acc);
        }
        let mid = start + n / 2;
        let left = self.vm_par_reduce(start, mid, leaf, identity, map_leaf, merge, user_ctx, span, caps, tracer)?;
        let right = self.vm_par_reduce(mid, end, leaf, identity, map_leaf, merge, user_ctx, span, caps, tracer)?;
        let hl = self.next_heap_id;
        self.next_heap_id += 1;
        let hr = self.next_heap_id;
        self.next_heap_id += 1;
        let ho = self.next_heap_id;
        self.next_heap_id += 1;
        self.heap_cells.insert(hl, left);
        self.heap_cells.insert(hr, right);
        self.heap_cells.insert(ho, identity.clone());
        let res = self.run_nested_call(
            merge,
            vec![
                Value::Ref(RefTarget::Heap { alloc_id: hl, steps: Vec::new() }),
                Value::Ref(RefTarget::Heap { alloc_id: hr, steps: Vec::new() }),
                Value::Ref(RefTarget::Heap { alloc_id: ho, steps: Vec::new() }),
                Value::U64(user_ctx),
            ],
            span,
            caps,
            tracer,
        );
        let _ = self.heap_cells.remove(&hl);
        let _ = self.heap_cells.remove(&hr);
        let out = self.heap_cells.remove(&ho).ok_or_else(|| VmError::Runtime("par merge cell missing".into()))?;
        let _ = res?;
        Ok(out)
    }
}
