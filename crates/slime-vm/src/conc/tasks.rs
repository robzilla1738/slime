
use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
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
