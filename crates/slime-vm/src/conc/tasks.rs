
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

    pub(crate) fn try_fork_gpu(
        &mut self,
        len: usize,
        map_leaf: FuncId,
        merge: FuncId,
        user_ctx: u64,
        span: Span,
    ) -> Result<Option<()>, VmError> {
        let Some(k) = self
            .module
            .fork_gpu_kernels
            .iter()
            .find(|k| k.map_leaf == map_leaf && k.merge == merge)
            .cloned()
        else {
            return Ok(None);
        };
        let Some((_, _, Some(Value::Struct { id, fields }))) = self.shared_cells.get(&user_ctx) else {
            return Ok(None);
        };
        if *id != k.env_struct {
            return Ok(None);
        }
        let Some(env_def) = self.module.structs.get(k.env_struct.index()) else {
            return Ok(None);
        };
        let Some(w_def) = env_def.fields.get(k.world_field as usize) else {
            return Ok(None);
        };
        let Some(w_val) = fields.get(k.world_field as usize) else {
            return Ok(None);
        };
        let mut world_bytes = Vec::with_capacity(k.world_bytes as usize);
        if crate::fork_gpu::value_to_abi_bytes(self.module, &w_def.ty, w_val, &mut world_bytes).is_none() {
            return Ok(None);
        }
        let mut cap_vecs = Vec::with_capacity(k.capture_fields.len());
        for &cfi in &k.capture_fields {
            let (Some(cfd), Some(cfv)) = (env_def.fields.get(cfi as usize), fields.get(cfi as usize)) else {
                return Ok(None);
            };
            let mut cb = Vec::new();
            if crate::fork_gpu::value_to_abi_bytes(self.module, &cfd.ty, cfv, &mut cb).is_none() {
                return Ok(None);
            }
            cap_vecs.push(cb);
        }
        let Some(Value::Slice { target, start, len: slice_len }) = fields.get(k.out_view_field as usize).cloned() else {
            return Ok(None);
        };
        if slice_len < len {
            return Ok(None);
        }
        let Some(out_field) = env_def.fields.get(k.out_view_field as usize) else {
            return Ok(None);
        };
        let Type::Slice { elem: out_elem_ty, .. } = &out_field.ty else {
            return Ok(None);
        };
        let out_elem_ty = (**out_elem_ty).clone();
        let cap_refs: Vec<&[u8]> = cap_vecs.iter().map(Vec::as_slice).collect();
        let Some(out_bytes) = crate::fork_gpu::try_dispatch_fork_gpu(&k, len, &world_bytes, &cap_refs)
            .map_err(VmError::Runtime)?
        else {
            return Ok(None);
        };
        let stride = k.out_bytes as usize;
        let mut decoded = Vec::with_capacity(len);
        for i in 0..len {
            let chunk = &out_bytes[i * stride..(i + 1) * stride];
            decoded.push(
                crate::fork_gpu::abi_bytes_to_value(self.module, &out_elem_ty, chunk)
                    .ok_or_else(|| VmError::Runtime("fork GPU output decode mismatch".into()))?,
            );
        }
        self.mutate_target(&target, span, |root, steps| {
            let end = start.checked_add(len).ok_or_else(|| VmError::Runtime("fork GPU output range overflow".into()))?;
            match crate::patterns::step_mut(root, steps, span)? {
                Value::Table(tbl) => {
                    for (i, val) in decoded.into_iter().enumerate() {
                        tbl.write_row(start + i, val).map_err(|code| VmError::Trap {
                            code,
                            message: "fork GPU output table write failed".into(),
                            span,
                        })?;
                    }
                    Ok(())
                }
                Value::Array(elems) => {
                    let dst = elems
                        .get_mut(start..end)
                        .ok_or_else(|| VmError::Runtime("fork GPU output slice out of bounds".into()))?;
                    for (slot, val) in dst.iter_mut().zip(decoded) {
                        *slot = val;
                    }
                    Ok(())
                }
                _ => Err(VmError::Runtime("fork GPU output target is not a buffer or array".into())),
            }
        })?;
        Ok(Some(()))
    }
}
