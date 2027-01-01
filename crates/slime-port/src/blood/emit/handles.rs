//! Keep Blood's result ownership explicit on unsuccessful calls. Reuse
//! the same Slime instance across exported calls and defer restorations.
use super::{intrinsics, BloodCtx, Expr, TypeExpr};

impl BloodCtx<'_> {
    pub(super) fn handle_call(
        &mut self,
        callee: &Expr,
        types: &[TypeExpr],
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let [payload] = types else { return None };
        let op = intrinsics::path(callee)?;
        let op = op.strip_prefix("std.hot.")?;
        let ty = self.fmt_type(payload);
        let name = format!("_blood_{op}");
        let (signature, arguments) = match (op, args) {
            ("try_box_new_shared", [value]) => (
                "(take item: T) -> Result<u64,T> {
    let mut slot: Option<T> = .Some(item)
    let key = Box.publish(mut slot)
    match slot { .None => .Ok(key), .Some(rejected) => .Err(rejected) }
}",
                format!("take {}", self.render_expr(&value.2, Some(&ty))),
            ),
            ("try_box_take" | "try_box_drop" | "try_box_into_inner", [key]) => (
                match op {
                    "try_box_take" => {
                        "(key: u64) -> Option<T> {
    let mut slot: Option<T> = .None
    let _ = Box.lease(key, mut slot)
    slot
}"
                    }
                    "try_box_into_inner" => {
                        "(key: u64) -> Option<T> {
    let mut slot: Option<T> = .None
    let _ = Box.retire(key, mut slot)
    slot
}"
                    }
                    _ => {
                        "(key: u64) -> bool {
    let mut slot: Option<T> = .None
    Box.retire(key, mut slot)
}"
                    }
                },
                self.render_expr(&key.2, Some("u64")),
            ),
            ("try_box_put", [key, value]) => (
                "(key: u64, take item: T) -> Option<T> {
    let mut slot: Option<T> = .Some(item)
    let _ = Box.restore(key, mut slot)
    slot
}",
                format!(
                    "{}, take {}",
                    self.render_expr(&key.2, Some("u64")),
                    self.render_expr(&value.2, Some(&ty))
                ),
            ),
            ("box_put", [key, value]) => {
                // A Blood defer transfers the final value at cleanup time.
                // A Slime take argument would move it at registration.
                let mut raw = "_blood_restore_key".to_string();
                while self.lookup_type(&raw).is_some() || self.own.contains(&raw) {
                    raw.push('_');
                }
                let key = self.render_expr(&key.2, Some("u64"));
                let value = self.render_expr(&value.2, Some(&ty));
                return Some(format!(
                    "{{ let {raw} = {key}
let mut _blood_restore_cell: Option<{ty}> = .Some({value})
assert Box.restore({raw}, mut _blood_restore_cell) }}"
                ));
            }
            _ => return None,
        };
        self.declare(&name, &format!("fn {name}<T>{signature}"));
        Some(format!("{name}.<{ty}>({arguments})"))
    }
}
