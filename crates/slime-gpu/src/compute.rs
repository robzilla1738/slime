//! Map GPU buffer bytes to the packed, four-byte fields used by Wasm kernels.
use std::ops::Range;

use naga::{ArraySize, Handle, Module, Type, TypeInner};

use crate::CompiledGpuBundle;

impl CompiledGpuBundle {
    /// Live byte ranges of a single argument or result, in source field order.
    /// Read Naga's actual offsets, including nested record and array padding.
    pub fn element_ranges(&self, group: u32, slot: u32) -> Result<Vec<Range<u32>>, String> {
        let module = &self.shaders.naga_module;
        let (_, global) = module
            .global_variables
            .iter()
            .find(|(_, g)| {
                g.binding
                    .as_ref()
                    .is_some_and(|b| b.group == group && b.binding == slot)
            })
            .ok_or_else(|| format!("missing shader binding {group}:{slot}"))?;
        let ty = match module.types[global.ty].inner {
            TypeInner::Array {
                base,
                size: ArraySize::Dynamic,
                ..
            } => base,
            _ => global.ty,
        };
        let mut ranges = Vec::new();
        collect(module, ty, 0, &mut ranges)?;
        Ok(ranges)
    }
}

fn collect(
    module: &Module,
    ty: Handle<Type>,
    start: u32,
    ranges: &mut Vec<Range<u32>>,
) -> Result<(), String> {
    let size = match &module.types[ty].inner {
        TypeInner::Scalar(s) => u32::from(s.width),
        TypeInner::Vector { size, scalar } => *size as u32 * u32::from(scalar.width),
        TypeInner::Matrix {
            columns,
            rows,
            scalar,
        } => {
            let size = *rows as u32 * u32::from(scalar.width);
            let stride = size.next_power_of_two();
            for i in 0..*columns as u32 {
                let offset = start + i * stride;
                append(ranges, offset..offset + size);
            }
            return Ok(());
        }
        TypeInner::Struct { members, .. } => {
            for member in members {
                collect(module, member.ty, start + member.offset, ranges)?;
            }
            return Ok(());
        }
        TypeInner::Array {
            base,
            size: ArraySize::Constant(count),
            stride,
        } => {
            let mut fields = Vec::new();
            collect(module, *base, 0, &mut fields)?;
            if fields.len() == 1 && fields[0] == (0..*stride) {
                count.get() * stride
            } else {
                // Each discontinuity needs a separate transfer in the batch adapter.
                if fields.len().saturating_mul(count.get() as usize) > 4096 {
                    return Err("too many discontinuities in padded compute array".into());
                }
                for i in 0..count.get() {
                    let offset = start + i * stride;
                    for field in &fields {
                        append(ranges, offset + field.start..offset + field.end);
                    }
                }
                return Ok(());
            }
        }
        _ => return Err("unsupported pointwise element layout".into()),
    };
    append(ranges, start..start + size);
    Ok(())
}

fn append(ranges: &mut Vec<Range<u32>>, range: Range<u32>) {
    if let Some(last) = ranges.last_mut() {
        if last.end == range.start {
            last.end = range.end;
            return;
        }
    }
    ranges.push(range);
}
