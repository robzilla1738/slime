//! Worker loops use Slime's structured parallel execution. Keep the
//! scheduling permission in signatures and bind it at the pool boundary.
use super::{safe_ident, BloodCtx, Expr, Pattern, Stmt, TypeExpr, View};
use std::collections::BTreeMap;

impl BloodCtx<'_> {
    pub(super) fn task_scope(&mut self) {
        self.em.capabilities.insert("Tasks".into());
        self.declare("task_pool", "pub capability Tasks {}\nstruct _BloodPool {}");
    }

    pub(super) fn require_pool(&mut self, line: usize) {
        if !self.pool_in_scope {
            self.em.diag(
                "M_BLOOD_SCHEDULER",
                line,
                "worker requires an active Tasks provider or a declared Tasks effect",
            );
        }
    }

    pub(super) fn calls_pool_function(&self, callee: &Expr) -> bool {
        let name = match callee {
            Expr::Ident(name, _) if self.lookup_type(name).is_none() => safe_ident(name),
            Expr::Field(base, method, _) => {
                let Some(ty) = self.infer_expr_type(base) else {
                    return false;
                };
                safe_ident(&format!("{ty}.{method}"))
            }
            _ => return false,
        };
        self.needs_pool.contains(&name)
    }

    fn chunk_loop(&mut self, types: &[TypeExpr], args: &[(bool, bool, Expr)]) -> Option<String> {
        let [item] = types else { return None };
        let [(_, _, source), (_, _, size), (
            _,
            _,
            Expr::Closure {
                params, body, line, ..
            },
        )] = args
        else {
            return None;
        };
        let [Pattern::Ident(group), Pattern::Ident(part)] = params.as_slice() else {
            return None;
        };
        let [Stmt::Expr(Expr::Block(stmts, _))] = body.as_slice() else {
            return None;
        };
        // A whole-chunk callback cannot be split into individual operations
        // in general. Accept only a direct, independent call per element.
        let [Stmt::For {
            is_mut: true,
            consuming: false,
            var: Pattern::Ident(row),
            iter: Expr::Ident(chunk, _),
            body,
            exhausted: None,
            ..
        }] = stmts.as_slice()
        else {
            return None;
        };
        if chunk != part || !matches!(body.as_slice(), [Stmt::Expr(Expr::Call { .. })]) {
            return None;
        }
        let mut id = format!("_blood_chunk_{line}");
        while self
            .local_types
            .iter()
            .any(|s| s.keys().any(|n| n.starts_with(&id)))
            || [group, row, part].iter().any(|s| s.starts_with(&id))
        {
            id.push('_');
        }
        let element = self.fmt_type(item);
        let width = self.render_expr(size, Some("u64"));
        let place = self.render_expr(source, None);
        let (setup, data) = if matches!(source, Expr::Ident(..)) {
            (String::new(), place)
        } else {
            (format!("let mut {id}_data={place}\n"), format!("{id}_data"))
        };
        let row = safe_ident(row);
        let group = safe_ident(group);
        self.local_types.push(BTreeMap::from([
            (group.clone(), "u64".into()),
            (row.clone(), element),
        ]));
        let old = self
            .view_aliases
            .insert(row.clone(), View::Alias(format!("{data}[{id}_i]")));
        let action = self.render_inline_block(body);
        self.local_types.pop();
        self.view_aliases.remove(&row);
        if let Some(alias) = old {
            self.view_aliases.insert(row, alias);
        }
        self.task_scope();
        Some(format!(
            "{{
{setup}let {id}_width={width}
assert {id}_width>0u64
let {id}_n={data}.len()
par for {id}_i in 0usize..{id}_n {{
    let {group}={id}_i.to_u64()/{id}_width
    {action}
}}
}}"
        ))
    }

    pub(super) fn worker_call(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let path = super::intrinsics::path(callee)?;
        if !path.starts_with("std.tasks.par_") {
            return None;
        }
        self.require_pool(callee.line());
        let rendered = match path.as_str() {
            "std.tasks.par_for_chunks_mut" => self.chunk_loop(types, args),
            "std.tasks.par_map" => self.ordered_map(types, args),
            _ => None,
        };
        if rendered.is_none() {
            self.em.diag(
                "M_BLOOD_WORKER",
                callee.line(),
                "worker callback needs a checked disjoint or ordered-map translation",
            );
        }
        rendered
    }

    fn ordered_map(&mut self, types: &[TypeExpr], args: &[(bool, bool, Expr)]) -> Option<String> {
        let [item, result] = types else { return None };
        let [(_, _, source), (
            _,
            _,
            Expr::Closure {
                params, body, line, ..
            },
        )] = args
        else {
            return None;
        };
        let [Pattern::Ident(param)] = params.as_slice() else {
            return None;
        };
        if !matches!(body.as_slice(), [Stmt::Expr(_)]) {
            return None;
        }
        let item = self.fmt_type(item);
        let output = self.owned_type(result);
        let mut id = format!("_blood_map_{line}");
        while self
            .local_types
            .iter()
            .any(|s| s.keys().any(|n| n.starts_with(&id)))
            || param.starts_with(&id)
        {
            id.push('_')
        }
        let mut prep = String::new();
        let source_code = self.render_expr(source, Some(&format!("[{item}]")));
        // The input must not be moved out of its owner. Snapshot its
        // descriptor and length exactly once, outside the workers.
        let storage = if self
            .infer_expr_type(source)
            .is_some_and(|ty| ty.starts_with("Vec<"))
        {
            if matches!(source, Expr::Ident(..) | Expr::Field(..) | Expr::Index(..)) {
                format!("{source_code}.as_slice()")
            } else {
                prep.push_str(&format!("let {id}_owner = {source_code}\n"));
                format!("{id}_owner.as_slice()")
            }
        } else {
            source_code
        };
        let name = safe_ident(param);
        self.local_types
            .push(BTreeMap::from([(name.clone(), item.clone())]));
        let callback = self.render_block_with_type(body, Some(&output));
        self.local_types.pop();
        let mut code = format!(
            "{{ {prep}let {id}_data:[{item}] = {storage}
let {id}_n={id}_data.len()\n"
        );
        // Empty Vec descriptors need no element storage. Other owned
        // results use optional slots until every worker has joined.
        let rows = output.starts_with("Vec<");
        let (slot, empty, value) = if rows {
            (
                output.clone(),
                "Vec.with_capacity(0usize)",
                format!("{{ {callback} }}"),
            )
        } else {
            (
                format!("Option<{output}>"),
                "None",
                format!("Some({{ {callback} }})"),
            )
        };
        code.push_str(&format!(
            "let mut {id}_out: Vec<{slot}> = Vec.with_capacity({id}_n)
for _ in 0usize..{id}_n {{ {id}_out.push({empty}) }}
par for {id}_i in 0usize..{id}_n {{
    let {name} = {id}_data[{id}_i]
    {id}_out[{id}_i] = {value}
}}\n"
        ));
        if rows {
            code.push_str(&format!("{id}_out }}"))
        } else {
            code.push_str(&format!(
                "let mut {id}_result: Vec<{output}> = Vec.with_capacity({id}_n)
{id}_out.reverse()
for _ in 0usize..{id}_n {{ {id}_result.push({id}_out.pop().unwrap().unwrap()) }}
{id}_result }}"
            ))
        }
        self.task_scope();
        Some(code)
    }
}
