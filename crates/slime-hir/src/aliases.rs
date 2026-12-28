//! Check alias expansion before consumers recursively substitute generic arguments.
use super::{
    DefId, Diagnostic, DiagnosticBag, HashMap, HirType, HirTypeAlias, HirTypeKind, Resolution,
};
use std::collections::HashSet;

fn references(ty: &HirType, visit: &mut impl FnMut(DefId)) {
    match &ty.kind {
        HirTypeKind::Named { res, args, .. } => {
            if let Resolution::Def(id) = res {
                visit(*id);
            }
            for arg in args {
                references(arg, visit);
            }
        }
        HirTypeKind::Tuple(elems) => {
            for elem in elems {
                references(elem, visit);
            }
        }
        HirTypeKind::Array { elem, .. } | HirTypeKind::Slice(elem) => references(elem, visit),
        HirTypeKind::Fn { params, ret, .. } => {
            for (_, ty) in params {
                references(ty, visit);
            }
            references(ret, visit);
        }
        HirTypeKind::Infer | HirTypeKind::Error => {}
    }
}

/// A rename can forward type parameters unchanged. Concrete substitutions,
/// reordered parameters and constraints must retain their type information.
pub(super) fn direct_target(alias: &HirTypeAlias) -> Option<DefId> {
    let HirTypeKind::Named {
        res: Resolution::Def(id),
        args,
        ..
    } = &alias.target.as_ref()?.kind
    else {
        return None;
    };
    let forwards = args.len() == alias.generics.len()
        && args.iter().zip(&alias.generics).all(|(arg, param)| {
            !param.is_const
                && param.bounds.is_empty()
                && matches!(
                    &arg.kind, HirTypeKind::Named { res: Resolution::TypeParam(index, _), args, .. }
                        if *index == param.index && args.is_empty()
                )
        });
    forwards.then_some(*id)
}

pub(super) fn validate(
    aliases: &mut HashMap<DefId, HirTypeAlias>,
    diagnostics: &mut DiagnosticBag,
) {
    // Traverse the graph iteratively, so even long chains can be collapsed
    // without recursing through every declaration on the compiler stack.
    let mut roots: Vec<_> = aliases.keys().copied().collect();
    roots.sort_unstable();
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    let mut stack = Vec::new();
    for root in roots {
        stack.push((root, false));
        while let Some((id, leaving)) = stack.pop() {
            if done.contains(&id) {
                continue;
            }
            if leaving {
                active.remove(&id);
                done.insert(id);
                // Compress chains of plain renames, retaining actual substitutions.
                let parent = direct_target(&aliases[&id]);
                let target = parent
                    .and_then(|next| aliases.get(&next))
                    .and_then(direct_target);
                if let Some(target) = target {
                    let alias = aliases.get_mut(&id).expect("visited alias");
                    alias.namespace_parent = parent;
                    if let Some(HirType {
                        kind: HirTypeKind::Named { res, .. },
                        ..
                    }) = alias.target.as_mut()
                    {
                        *res = Resolution::Def(target);
                    }
                }
                continue;
            }
            if !active.insert(id) {
                let alias = aliases.get_mut(&id).expect("active alias");
                diagnostics.push(
                    Diagnostic::error(format!("type alias cycle involving `{}`", alias.name))
                        .with_code("E0301")
                        .with_primary(alias.span, "this alias expands to itself"),
                );
                // Error recovery may still visit these types after lowering.
                if let Some(target) = &mut alias.target {
                    target.kind = HirTypeKind::Error;
                }
                continue;
            }
            stack.push((id, true));
            if let Some(target) = &aliases[&id].target {
                references(target, &mut |next| {
                    if aliases.contains_key(&next) {
                        stack.push((next, false));
                    }
                });
            }
        }
    }
}
