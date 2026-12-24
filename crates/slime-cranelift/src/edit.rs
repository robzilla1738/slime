//! Verified live edits keep scalar literals in an immutable, per-epoch block.
//! A matching body can keep its machine code while a new generation binds
//! different values. All other changes go through normal Cranelift compilation.

use slime_mir::{ConstValue, Function, Operand, Rvalue, Statement, Terminator};

pub(crate) struct Edit {
    pub(crate) body: Function,
    pub(crate) words: Box<[u64]>,
}

impl Edit {
    pub(crate) fn new(verified: &Function) -> Self {
        let mut body = verified.clone();
        let mut words = Vec::new();
        let mut types = Vec::new();
        // Only plain scalar value operands may become private read-only
        // inputs. Control flow, places, tags, lengths and trap spans are exact.
        let mut bind = |op: &mut Operand| {
            let Operand::Const(c) = op else { return };
            let bits = match c {
                ConstValue::Bool(x) => u64::from(*x),
                ConstValue::I32(x) => u64::from(*x as u32),
                ConstValue::U32(x) => u64::from(*x),
                ConstValue::I64(x) => *x as u64,
                ConstValue::U64(x) => *x,
                ConstValue::F32(x) => u64::from(x.to_bits()),
                ConstValue::F64(x) => x.to_bits(),
                _ => return,
            };
            let Ok(id) = u32::try_from(verified.locals.len() + words.len()) else {
                return;
            };
            types.push(c.ty());
            words.push(bits);
            *op = Operand::copy_local(slime_mir::LocalId(id));
        };
        for block in &mut body.blocks {
            for stmt in &mut block.stmts {
                let Statement::Assign { rvalue, .. } = stmt else {
                    continue;
                };
                match rvalue {
                    Rvalue::BinaryOp { lhs, rhs, .. } => {
                        bind(lhs);
                        bind(rhs);
                    }
                    Rvalue::Use(op)
                    | Rvalue::UnaryOp { operand: op, .. }
                    | Rvalue::Cast { operand: op, .. } => bind(op),
                    Rvalue::Aggregate { operands, .. } => operands.iter_mut().for_each(&mut bind),
                    _ => {}
                }
            }
            if let Terminator::Return { value, .. } = &mut block.terminator {
                bind(value)
            }
        }
        for ty in types {
            body.add_local("", ty, false, verified.span);
        }
        Self {
            body,
            words: words.into_boxed_slice(),
        }
    }

    pub(crate) fn matches(&self, prior: &Self) -> bool {
        self.words.len() == prior.words.len() && self.body == prior.body
    }
}
