//! Symbolic contents of scalar and aggregate locals along one acyclic path.
//! Aggregate copies snapshot the fields. A shared borrow follows its source
//! instead and is usable only for a direct scalar read.
use std::rc::Rc;

use crate::ir::{ConstValue, Operand, Place, Projection};
use crate::types::LocalId;

#[derive(Clone)]
pub(super) enum Value {
    Scalar(Operand),
    Fields(Rc<[Operand]>),
    Shared(LocalId),
}

#[derive(Clone)]
pub(super) struct Bindings(Vec<Option<Value>>);

impl Bindings {
    pub fn new(len: usize) -> Self {
        Self(vec![None; len])
    }

    pub fn bind(&mut self, local: LocalId, value: Value) {
        self.0[local.index()] = Some(value);
    }

    pub fn read(&self, operand: &Operand) -> Option<Value> {
        match operand {
            Operand::Const(_) => Some(Value::Scalar(operand.clone())),
            Operand::Copy(place) => {
                let value = self.0[place.local.index()].as_ref()?;
                if place.is_plain_local() {
                    return Some(value.clone());
                }
                if let Value::Shared(source) = value {
                    return match place.projections.as_slice() {
                        [Projection::Deref] => {
                            Some(Value::Scalar(self.scalar(&Operand::copy_local(*source))?))
                        }
                        _ => None,
                    };
                }
                let Value::Fields(fields) = value else {
                    return None;
                };
                let index = self.field_index(place)?;
                Some(Value::Scalar(fields.get(index)?.clone()))
            }
            _ => None,
        }
    }

    pub fn scalar(&self, operand: &Operand) -> Option<Operand> {
        match self.read(operand)? {
            Value::Scalar(v) => Some(v),
            _ => None,
        }
    }

    pub fn write(&mut self, place: &Place, value: Value) -> Option<()> {
        if place.is_plain_local() {
            self.bind(place.local, value);
            return Some(());
        }
        let index = self.field_index(place)?;
        let Value::Scalar(operand) = value else {
            return None;
        };
        let Value::Fields(fields) = self.0[place.local.index()].as_mut()? else {
            return None;
        };
        *Rc::make_mut(fields).get_mut(index)? = operand;
        Some(())
    }

    pub fn swap(&mut self, a: &Place, b: &Place) -> Option<()> {
        if a.local != b.local {
            return None;
        }
        let ai = self.field_index(a)?;
        let bi = self.field_index(b)?;
        let Value::Fields(fields) = self.0[a.local.index()].as_mut()? else {
            return None;
        };
        if ai == bi || ai >= fields.len() || bi >= fields.len() {
            return None;
        }
        Rc::make_mut(fields).swap(ai, bi);
        Some(())
    }

    // Only a proven in-bounds projection can lose its runtime check.
    fn field_index(&self, place: &Place) -> Option<usize> {
        match place.projections.as_slice() {
            [Projection::Field(i)] => Some(*i as usize),
            [Projection::Index(id)] => match self.0[id.index()].as_ref()? {
                Value::Scalar(Operand::Const(ConstValue::U32(i))) => Some(*i as usize),
                _ => None,
            },
            _ => None,
        }
    }
}
