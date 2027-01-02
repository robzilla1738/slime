use std::collections::VecDeque;

use slime_mir::{Module, TrapCode, Type};

use crate::value::{TableInstance, Value};

/// Resolves `etid` to its canonical non-copy `TableId` in `module.tables`.
fn canonical_table_id(module: &Module, etid: slime_mir::ElemTypeId) -> u32 {
    let copy_id = module.buffer_copy_tables.get(&etid).copied();
    module
        .tables
        .iter()
        .find(|t| t.elem_type == etid && Some(t.id) != copy_id)
        .or_else(|| module.tables.iter().find(|t| t.elem_type == etid))
        .map_or(etid.0, |t| t.id.0)
}

/// Normalizes module-specific `EnumId` / `TableId` tags on capability return values
/// (e.g., generic `Result<T, E>` or byte-buffer `String`/`Vec<u8>` results) against `dst_ty`.
pub fn normalize_cap_value(module: &Module, dst_ty: &Type, val: &mut Value) {
    match dst_ty {
        Type::Enum(eid) => {
            if let Value::Enum { id, variant, payload } = val {
                *id = *eid;
                if let Some(vdef) = module
                    .enums
                    .get(eid.index())
                    .and_then(|e| e.variants.get(*variant as usize))
                {
                    for (pty, pv) in vdef.payload.iter().zip(payload.iter_mut()) {
                        normalize_cap_value(module, pty, pv);
                    }
                }
            }
        }
        Type::Table(tid) => match val {
            Value::Table(tbl) => {
                tbl.table_id = canonical_table_id(module, *tid);
            }
            Value::Array(items) => {
                if let Some(tdef) = module.table_types.get(tid.0 as usize) {
                    let mut tbl = TableInstance::new(
                        canonical_table_id(module, *tid),
                        None,
                        vec![("value".to_owned(), tdef.elem_ty.clone())],
                        items.len() as u32,
                    );
                    for item in items.iter() {
                        let mut elem = item.clone();
                        normalize_cap_value(module, &tdef.elem_ty, &mut elem);
                        let _ = tbl.insert(elem);
                    }
                    *val = Value::Table(tbl);
                }
            }
            _ => {}
        },
        _ => {}
    }
}

/// Pluggable capability provider trait for `CapabilityCall` instructions.
/// Tests swap real host providers (`Clock`, `Input`, `Gpu`, etc.) for deterministic mocks.
pub trait CapabilityProvider {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode>;

    /// Root calls use task 0. Each joined scope reserves IDs in spawn order,
    /// independent of which sibling the scheduler selects first.
    fn call_in_task(
        &mut self,
        _task_id: u32,
        cap: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, TrapCode> {
        self.call(cap, method, args)
    }

    /// Optional OS poll plan for a pending Net operation. Each tuple is
    /// `(tag, fd, events)` with event bit 1 = read and bit 2 = write.
    /// Providers without host descriptors return `None` and keep timer probing.
    fn net_poll_plan(&mut self, _method: &str, _args: &[Value]) -> Option<Vec<(u64, i32, u8)>> {
        None
    }

    /// Optional OS poll plan for Net.wait: tag 0 is the listener, tag `i + 1`
    /// is the `i`th stream handle.
    fn net_wait_poll_plan(
        &mut self,
        _listener: u64,
        _streams: &[u64],
    ) -> Option<Vec<(u64, i32, u8)>> {
        None
    }

    /// Current monotonic clock reading in nanoseconds, if this provider exposes
    /// a clock directly without executing a recorded capability call.
    fn clock_now_ns(&mut self) -> Option<u64> {
        None
    }

    /// True when the provider uses a virtual clock (`Clock.Fixed` or simulation
    /// mock) so pending deadlines advance immediately with zero host sleeps.
    fn is_virtual_clock(&self) -> bool {
        false
    }

    /// Advances a virtual clock directly to `target_ns` (monotonic; never moves
    /// backwards). Returns `true` if the clock was advanced.
    fn advance_virtual_clock_to(&mut self, _target_ns: u64) -> bool {
        false
    }

    /// Non-blocking attempt for a `Net` capability call.
    ///
    /// - `None`: provider does not support non-blocking dispatch; caller falls
    ///   back to synchronous `call_in_task`.
    /// - `Some(Ok(Some(val)))`: completed immediately with `val`.
    /// - `Some(Ok(None))`: would block (`WouldBlock`); caller should park in
    ///   the VM wait set rather than sleeping the host thread.
    /// - `Some(Err(code))`: trapped with `code`.
    fn try_call_net_in_task(
        &mut self,
        _task_id: u32,
        _method: &str,
        _args: &[Value],
    ) -> Option<Result<Option<Value>, TrapCode>> {
        None
    }

    /// Waits briefly for external host I/O or real-time progress when no VM task
    /// is runnable and the provider is NOT using a virtual clock.
    /// Returns `true` if the provider may have new readiness.
    fn wait_external_event(&mut self, _timeout_ns: Option<u64>) -> bool {
        false
    }
}

/// Default provider that rejects any capability invocation with `MissingCapability`.
#[derive(Default)]
pub struct NullCapabilities;

impl CapabilityProvider for NullCapabilities {
    fn call(&mut self, _cap: &str, _method: &str, _args: &[Value]) -> Result<Value, TrapCode> {
        Err(TrapCode::MissingCapability)
    }
}

/// Deterministic scripted capability provider backed by a FIFO queue of responses.
#[derive(Default)]
pub struct ScriptedCapabilities {
    responses: VecDeque<(String, String, Value)>,
    pub log: Vec<(String, String, Vec<Value>)>,
}

impl ScriptedCapabilities {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_response(
        &mut self,
        cap: impl Into<String>,
        method: impl Into<String>,
        value: Value,
    ) {
        self.responses.push_back((cap.into(), method.into(), value));
    }
}

impl CapabilityProvider for ScriptedCapabilities {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.log.push((cap.to_string(), method.to_string(), args.to_vec()));
        if let Some((ec, em, _val)) = self.responses.front() {
            if ec == cap && em == method {
                if let Some((_, _, v)) = self.responses.pop_front() {
                    return Ok(v);
                }
            }
        }
        Err(TrapCode::MissingCapability)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_cap_value_resolves_non_copy_table_id_for_nested_buffers() {
        let mut m = Module::new("cap_table_id");
        let str_etid = m.add_table_type("String", Type::U32);
        let str_tid = m.add_table("String", str_etid);
        let str_copy = m.add_table("String::copy", str_etid);
        m.buffer_copy_tables.insert(str_etid, str_copy);

        // ElemTypeId(1) now diverges from TableId(2) because String::copy took TableId(1).
        let vec_etid = m.add_table_type("Vec<String>", Type::Table(str_etid));
        let vec_copy_first = m.add_table("Vec<String>::copy", vec_etid);
        let vec_tid = m.add_table("Vec<String>", vec_etid);
        m.buffer_copy_tables.insert(vec_etid, vec_copy_first);

        let mut nested = Value::Array(vec![Value::Array(vec![Value::U32(b'a' as u32)])]);
        normalize_cap_value(&m, &Type::Table(vec_etid), &mut nested);
        match nested {
            Value::Table(outer) => {
                assert_eq!(outer.table_id, vec_tid.0);
                assert_eq!(outer.len(), 1);
                match outer.read_row(0) {
                    Value::Table(inner) => assert_eq!(inner.table_id, str_tid.0),
                    other => panic!("expected inner Table, got {other:?}"),
                }
            }
            other => panic!("expected outer Table, got {other:?}"),
        }

        let mut existing = Value::Table(TableInstance::new(
            0,
            None,
            vec![("value".to_owned(), Type::Table(str_etid))],
            0,
        ));
        normalize_cap_value(&m, &Type::Table(vec_etid), &mut existing);
        match existing {
            Value::Table(outer) => assert_eq!(outer.table_id, vec_tid.0),
            other => panic!("expected Table, got {other:?}"),
        }
    }

    #[test]
    fn table_instance_clone_preserves_reserved_slot_capacity() {
        let mut tbl = TableInstance::new(0, None, vec![("v".to_owned(), Type::I32)], 4);
        let (_, alloc0) = tbl.insert(Value::I32(10)).expect("insert row 0");
        assert!(!alloc0);
        let mut cloned = tbl.clone();
        assert_eq!(cloned.capacity, 4);
        assert!(cloned.slots.capacity() >= 4);
        assert!(cloned.dense_to_slot.capacity() >= 4);
        let (_, alloc1) = cloned.insert(Value::I32(20)).expect("insert row 1");
        assert!(!alloc1, "clone must not cause spurious slot reallocation within capacity");
    }
}
