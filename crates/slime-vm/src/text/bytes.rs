use crate::patterns::{step_read, step_ref};

use slime_mir::*;

use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn read_str_bytes(&self, val: &Value, span: Span) -> Result<Vec<u8>, VmError> {
        match val {
            Value::Ref(rt) => {
                let inner = self.inspect_target(rt, span, |root, steps| {
                    step_read(root, steps, span)
                })?;
                self.read_str_bytes(&inner, span)
            }
            Value::Slice { target, start, len } => match target {
                RefTarget::StaticBytes { bytes, .. } => {
                    let end = start.checked_add(*len).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "str slice bounds overflow".into(),
                        span,
                    })?;
                    let slice = bytes.get(*start..end).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "str slice out of bounds".into(),
                        span,
                    })?;
                    Ok(slice.to_vec())
                }
                other => {
                    let mut out = Vec::with_capacity(*len);
                    self.inspect_target(other, span, |root, steps| {
                        let base = step_ref(root, steps, span)?;
                        match base {
                            Value::Table(tbl) => {
                                let end = start.checked_add(*len).ok_or_else(|| VmError::Trap {
                                    code: TrapCode::OutOfBounds,
                                    message: "str buffer bounds overflow".into(),
                                    span,
                                })?;
                                if end > tbl.len() as usize {
                                    return Err(VmError::Trap {
                                        code: TrapCode::OutOfBounds,
                                        message: "str buffer index out of bounds".into(),
                                        span,
                                    });
                                }
                                for i in *start..end {
                                    if let Value::U32(b) = tbl.read_row(i) {
                                        out.push(b as u8);
                                    }
                                }
                                Ok(())
                            }
                            Value::Array(items) => {
                                let end = start.checked_add(*len).ok_or_else(|| VmError::Trap {
                                    code: TrapCode::OutOfBounds,
                                    message: "str array bounds overflow".into(),
                                    span,
                                })?;
                                let slice = items.get(*start..end).ok_or_else(|| VmError::Trap {
                                    code: TrapCode::OutOfBounds,
                                    message: "str array index out of bounds".into(),
                                    span,
                                })?;
                                for item in slice {
                                    if let Value::U32(b) = item {
                                        out.push(*b as u8);
                                    }
                                }
                                Ok(())
                            }
                            other_val => Err(VmError::Runtime(format!("unsupported str backing {other_val:?}"))),
                        }
                    })?;
                    Ok(out)
                }
            },
            other => Err(VmError::Runtime(format!("expected str slice for print, got {other:?}"))),
        }
    }
    pub(crate) fn read_string_bytes(&self, val: &Value, span: Span) -> Result<Vec<u8>, VmError> {
        match val {
            Value::Ref(rt) => self.inspect_target(rt, span, |root, steps| {
                let v = step_ref(root, steps, span)?;
                extract_table_bytes(v)
            }),
            other => extract_table_bytes(other),
        }
    }
}
pub(crate) fn extract_table_bytes(val: &Value) -> Result<Vec<u8>, VmError> {
    let Value::Table(tbl) = val else {
        return Err(VmError::Runtime(format!("expected String table for print, got {val:?}")));
    };
    let len = tbl.len() as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        if let Value::U32(b) = tbl.read_row(i) {
            out.push(b as u8);
        }
    }
    Ok(out)
}
