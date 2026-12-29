//! Borrowed data can leave its statement inside another descriptor, a
//! collection of descriptors, an aggregate or a call result. Track possible
//! storage dependencies separately from the exclusivity of a particular loan.
use super::*;

pub(super) struct Dependents {
    edges: Vec<Vec<LocalId>>,
    pending: Vec<LocalId>,
    visited: Vec<bool>,
}

impl Dependents {
    pub(super) fn build(func: &Function) -> Self {
        let mut edges = vec![Vec::new(); func.locals.len()];
        let mut add = |from: &Place, to: &Place| {
            if from.local != to.local && may_reference(&func.locals[to.local.index()].ty) {
                edges[from.local.index()].push(to.local);
            }
        };
        for block in &func.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::Assign {
                        rvalue:
                            Rvalue::TableInsert { table, value }
                            | Rvalue::TableTryInsert { table, value, .. },
                        ..
                    }
                    | Statement::TableSet { table, value, .. }
                    | Statement::TableSetAt { table, value, .. }
                    | Statement::ColumnsPush {
                        columns: table,
                        value,
                        ..
                    }
                    | Statement::ColumnsSetAt {
                        columns: table,
                        value,
                        ..
                    } => {
                        visit_op_places(value, &mut |p| add(p, table));
                    }
                    Statement::Assign { place, .. }
                    | Statement::CapabilityCall {
                        dst: Some(place), ..
                    } => {
                        visit_stmt_uses_and_def(stmt, |p| add(p, place));
                    }
                    Statement::Swap { a, b, .. } => {
                        add(a, b);
                        add(b, a);
                    }
                    _ => {}
                }
            }
            if let Terminator::Call {
                args,
                dst: Some(dst),
                ..
            } = &block.terminator
            {
                for arg in args {
                    visit_op_places(arg, &mut |p| add(p, dst));
                }
            }
        }
        Self {
            edges,
            pending: Vec::new(),
            visited: vec![false; func.locals.len()],
        }
    }

    pub(super) fn still_needed(&mut self, storage: LocalId, live: &LivePlaces) -> bool {
        self.pending.push(storage);
        self.visited[storage.index()] = true;
        let mut index = 0;
        let mut needed = false;
        while let Some(&local) = self.pending.get(index) {
            if live.contains(&local) {
                needed = true;
                break;
            }
            for &next in &self.edges[local.index()] {
                if !self.visited[next.index()] {
                    self.visited[next.index()] = true;
                    self.pending.push(next);
                }
            }
            index += 1;
        }
        for local in self.pending.drain(..) {
            self.visited[local.index()] = false;
        }
        needed
    }
}

fn may_reference(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Ref { .. }
            | Type::Slice { .. }
            | Type::ColumnsView { .. }
            | Type::Table(_)
            | Type::Columns(_)
            | Type::Struct(_)
            | Type::Enum(_)
            | Type::Tuple(_)
            | Type::Array(..)
    )
}
