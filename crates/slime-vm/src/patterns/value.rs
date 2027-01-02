
use slime_mir::*;

use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn account_releases(&mut self, releases: Releases) {
        if let Some(trace) = &mut self.collection_trace {
            trace.record(&releases);
        }
        let mut cells = 0;
        for id in releases.heap_ids {
            cells += u64::from(self.heap_cells.remove(&id).is_some());
        }
        self.free_count += releases.backed_collections + cells;
        self.drop_count += releases.collections + cells;
    }
    pub(crate) fn drop_value(&mut self, val: Value) {
        let mut releases = Releases::default();
        releases.consume(val);
        self.account_releases(releases);
    }
}
pub fn const_to_value(c: &ConstValue) -> Value {
    match c {
        ConstValue::Unit => Value::Unit,
        ConstValue::Bool(b) => Value::Bool(*b),
        ConstValue::I32(x) => Value::I32(*x),
        ConstValue::I64(x) => Value::I64(*x),
        ConstValue::U32(x) => Value::U32(*x),
        ConstValue::U64(x) => Value::U64(*x),
        ConstValue::F32(x) => Value::F32(*x),
        ConstValue::F64(x) => Value::F64(*x),
        ConstValue::Vec2(v) => Value::Vec2(*v),
        ConstValue::Vec3(v) => Value::Vec3(*v),
        ConstValue::Vec4(v) => Value::Vec4(*v),
        ConstValue::Mat4(m) => Value::Mat4(*m),
    }
}
pub(crate) fn default_value(module: &Module, ty: &Type) -> Value {
    match ty {
        Type::Unit => Value::Unit,
        Type::Bool => Value::Bool(false),
        Type::I32 => Value::I32(0),
        Type::I64 => Value::I64(0),
        Type::U32 => Value::U32(0),
        Type::U64 => Value::U64(0),
        Type::F32 => Value::F32(0.0),
        Type::F64 => Value::F64(0.0),
        Type::Vec2 => Value::Vec2([0.0; 2]),
        Type::Vec3 => Value::Vec3([0.0; 3]),
        Type::Vec4 => Value::Vec4([0.0; 4]),
        Type::Mat4 => Value::Mat4([0.0; 16]),
        Type::Array(elem, n) => Value::Array(vec![default_value(module, elem); *n as usize]),
        Type::Tuple(elems) => Value::Tuple(elems.iter().map(|e| default_value(module, e)).collect()),
        Type::Struct(sid) => {
            let s = &module.structs[sid.index()];
            Value::Struct {
                id: *sid,
                fields: s
                    .fields
                    .iter()
                    .map(|f| {
                        f.default_value
                            .as_ref()
                            .map(const_to_value)
                            .unwrap_or_else(|| default_value(module, &f.ty))
                    })
                    .collect(),
            }
        }
        Type::Enum(eid) => {
            if let Some(e) = module.enums.get(eid.index()) {
                let payload = e
                    .variants
                    .first()
                    .map(|v| v.payload.iter().map(|p| default_value(module, p)).collect())
                    .unwrap_or_default();
                Value::Enum {
                    id: *eid,
                    variant: 0,
                    payload,
                }
            } else {
                Value::Unit
            }
        }
        _ => Value::Unit,
    }
}
