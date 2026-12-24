//! Reusable host storage for no-alloc calls with scalar slices and plain data.
//! One frame belongs to one session. Only layouts and storage survive a call.
//! Input values, lengths and addresses are refreshed before every dispatch.

use crate::layout::{
    array_elem_stride, encode_direct_arg, is_direct_arg_type, marshal_value, type_size_abi,
    unmarshal_value, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
use crate::trampoline::AlignedBuf;
use crate::HostArg;
use slime_mir::{
    compute_struct_layout, FuncId, Function, LayoutRule, Module, StructId, TrapCode, Type,
};
use slime_vm::Value;

enum Plain {
    Scalar(Type),
    Struct(StructId, Vec<(usize, usize, Plain)>),
    Array(usize, usize, Box<Plain>),
}

impl Plain {
    fn plan(m: &Module, ty: &Type) -> Option<Self> {
        match ty {
            Type::Struct(id) => {
                let layout = compute_struct_layout(m, *id, LayoutRule::Abi)?;
                let fields = &m.structs.get(id.index())?.fields;
                let plan = fields
                    .iter()
                    .zip(layout.fields)
                    .map(|(field, slot)| {
                        Some((
                            slot.offset as usize,
                            slot.size as usize,
                            Self::plan(m, &field.ty)?,
                        ))
                    })
                    .collect::<Option<_>>()?;
                Some(Self::Struct(*id, plan))
            }
            Type::Array(elem, len) => Some(Self::Array(
                *len as usize,
                array_elem_stride(m, elem)? as usize,
                Box::new(Self::plan(m, elem)?),
            )),
            Type::Unit
            | Type::Bool
            | Type::I32
            | Type::U32
            | Type::I64
            | Type::U64
            | Type::F32
            | Type::F64 => Some(Self::Scalar(ty.clone())),
            _ => None,
        }
    }

    fn write(&self, m: &Module, value: &Value, dst: &mut [u8]) -> Option<()> {
        match (self, value) {
            (Self::Scalar(ty), v) => {
                marshal_value(m, ty, v, dst, &mut |_| Err(TrapCode::Panic)).ok()
            }
            (Self::Struct(sid, plan), Value::Struct { id, fields })
                if sid == id && plan.len() == fields.len() =>
            {
                for ((offset, size, field), v) in plan.iter().zip(fields) {
                    field.write(m, v, dst.get_mut(*offset..offset.checked_add(*size)?)?)?;
                }
                Some(())
            }
            (Self::Array(n, stride, elem), Value::Array(values)) if *n == values.len() => {
                for (i, v) in values.iter().enumerate() {
                    let start = i.checked_mul(*stride)?;
                    elem.write(m, v, dst.get_mut(start..start.checked_add(*stride)?)?)?;
                }
                Some(())
            }
            _ => None,
        }
    }
}

enum Slot {
    Direct(Type),
    Aggregate(Plain, AlignedBuf),
    Floats {
        mutable: bool,
        header: AlignedBuf,
        data: AlignedBuf,
    },
}

pub(crate) struct CallbackFrame {
    pub(crate) id: FuncId,
    slots: Vec<Slot>,
    pub(crate) raw: Vec<u64>,
    pub(crate) result: AlignedBuf,
}

impl CallbackFrame {
    pub(crate) fn new(m: &Module, id: FuncId, f: &Function) -> Option<Self> {
        if !f.is_no_alloc || !matches!(Plain::plan(m, &f.ret_ty)?, Plain::Scalar(_)) {
            return None;
        }
        let params = &f.locals[..f.param_count];
        if !params.iter().any(|p| matches!(p.ty, Type::Slice { .. })) {
            return None;
        }
        let mut slots = Vec::with_capacity(params.len());
        for p in params {
            slots.push(match &p.ty {
                Type::Slice { mutable, elem } if **elem == Type::F32 => Slot::Floats {
                    mutable: *mutable,
                    header: AlignedBuf::new_zeroed(NATIVE_SLICE_SIZE as usize),
                    data: AlignedBuf::new_zeroed(0),
                },
                ty => {
                    let plan = Plain::plan(m, ty)?;
                    if is_direct_arg_type(ty) {
                        Slot::Direct(ty.clone())
                    } else {
                        Slot::Aggregate(
                            plan,
                            AlignedBuf::new_zeroed(type_size_abi(m, ty).ok()? as usize),
                        )
                    }
                }
            });
        }
        Some(Self {
            id,
            slots,
            raw: vec![0; params.len()],
            result: AlignedBuf::new_zeroed(type_size_abi(m, &f.ret_ty).ok()? as usize),
        })
    }

    // A mismatch takes the general marshalling path for its normal diagnostics.
    // No host state or caller-owned value is changed by preparation.
    pub(crate) fn prepare(&mut self, m: &Module, args: &[HostArg]) -> Option<()> {
        self.result.as_bytes_mut().fill(0);
        for ((slot, raw), arg) in self.slots.iter_mut().zip(&mut self.raw).zip(args) {
            *raw = match (slot, arg) {
                (Slot::Direct(ty), HostArg::Value(v)) => encode_direct_arg(ty, v).ok()?,
                (Slot::Aggregate(plan, buf), HostArg::Value(v)) => {
                    buf.as_bytes_mut().fill(0);
                    plan.write(m, v, buf.as_bytes_mut())?;
                    buf.as_mut_ptr() as u64
                }
                (
                    Slot::Floats { header, data, .. },
                    HostArg::Slice {
                        elem_ty: Type::F32,
                        elems,
                    },
                ) => {
                    let count = u32::try_from(elems.len()).ok()?;
                    let size = elems.len().checked_mul(4)?;
                    if data.as_bytes().len() < size {
                        *data = AlignedBuf::new_zeroed(size);
                    }
                    for (bytes, value) in data
                        .as_bytes_mut()
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(elems)
                    {
                        let Value::F32(x) = value else { return None };
                        bytes.copy_from_slice(&x.to_ne_bytes());
                    }
                    let base = if size == 0 {
                        0
                    } else {
                        data.as_mut_ptr() as u64
                    };
                    let dst = header.as_bytes_mut();
                    let ptr = NATIVE_SLICE_PTR_OFF as usize;
                    let len = NATIVE_SLICE_LEN_OFF as usize;
                    dst[ptr..ptr + 8].copy_from_slice(&base.to_ne_bytes());
                    dst[len..len + 8].copy_from_slice(&u64::from(count).to_ne_bytes());
                    header.as_mut_ptr() as u64
                }
                _ => return None,
            }
        }
        Some(())
    }

    pub(crate) fn finish(
        &self,
        m: &Module,
        ret: &Type,
        args: &mut [HostArg],
    ) -> Result<Value, TrapCode> {
        for (slot, arg) in self.slots.iter().zip(args) {
            if let (
                Slot::Floats {
                    mutable: true,
                    data,
                    ..
                },
                HostArg::Slice { elems, .. },
            ) = (slot, arg)
            {
                for (bytes, value) in data.as_bytes().as_chunks::<4>().0.iter().zip(elems) {
                    *value = Value::F32(f32::from_ne_bytes(*bytes));
                }
            }
        }
        unmarshal_value(m, ret, self.result.as_bytes(), &|_| None)
    }
}
