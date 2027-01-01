//! Worker loops use Slime's structured parallel execution. Keep the
//! scheduling permission in signatures and bind it at the pool boundary.
use super::{safe_ident, BloodCtx, Expr, Pattern, TypeExpr};
use std::collections::BTreeMap;

impl BloodCtx<'_> {
    pub(super) fn task_scope(&mut self) {
        self.declare("task_pool", "@copy\npub enum _BloodScheduler { Pool }");
    }

    pub(super) fn calls_pool_function(&self,callee:&Expr)->bool{
        let name=match callee{
            Expr::Ident(name,_) if self.lookup_type(name).is_none()=>safe_ident(name),
            Expr::Field(base,method,_)=>{
                let Some(ty)=self.infer_expr_type(base) else{return false};
                safe_ident(&format!("{ty}.{method}"))
            }
            _=>return false
        };
        self.needs_pool.contains(&name)
    }

    pub(super) fn worker_call(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        if super::intrinsics::path(callee).as_deref() != Some("std.tasks.par_map") {
            return None;
        }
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
        Some(format!("match _blood_scheduler {{ .Pool => {code} }}"))
    }
}
