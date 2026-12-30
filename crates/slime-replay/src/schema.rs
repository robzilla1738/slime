use slime_mir::{StructDef, Type};
use slime_vm::{const_to_value, Value};

use crate::error::ReplayError;

/// Deterministic schema migration step (zero heuristics, zero silent zero-fills).
#[derive(Clone, Debug, PartialEq)]
pub enum FieldAction {
    Copy { old_idx: usize, new_idx: usize, name: String },
    Default { new_idx: usize, name: String, value: Value },
    Drop { old_idx: usize, name: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaPlan {
    pub old_hash: u64,
    pub new_hash: u64,
    pub actions: Vec<FieldAction>,
}

/// Deterministic FNV-1a 64-bit hash of a struct's field names and shallow types.
/// For structural hashing that follows nested `StructId` definitions, use
/// [`struct_schema_hash_in_module`].
pub fn struct_schema_hash(def: &StructDef) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    feed(def.name.as_bytes());
    feed(&[0]);
    for f in &def.fields {
        feed(f.name.as_bytes());
        feed(b":");
        feed(format!("{:?}", f.ty).as_bytes());
        feed(b";");
    }
    h
}

/// Deterministic cycle-safe FNV-1a 64-bit structural hash of a struct and all nested
/// struct definitions referenced by its fields.
pub fn struct_schema_hash_in_module(def: &StructDef, structs: &[StructDef]) -> u64 {
    fn feed(h: &mut u64, bytes: &[u8]) {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x100000001b3);
        }
    }
    fn hash_type(h: &mut u64, ty: &Type, structs: &[StructDef], visiting: &mut Vec<usize>) {
        match ty {
            Type::Struct(sid) => {
                feed(h, b"struct{");
                let idx = sid.index();
                if let Some(pos) = visiting.iter().position(|&v| v == idx) {
                    feed(h, b"rec:");
                    feed(h, &(pos as u64).to_le_bytes());
                } else if let Some(nested) = structs.get(idx) {
                    visiting.push(idx);
                    hash_struct(h, nested, structs, visiting);
                    visiting.pop();
                } else {
                    feed(h, b"missing:");
                    feed(h, &(idx as u64).to_le_bytes());
                }
                feed(h, b"}");
            }
            Type::Tuple(elems) => {
                feed(h, b"tuple(");
                feed(h, &(elems.len() as u64).to_le_bytes());
                for elem in elems {
                    hash_type(h, elem, structs, visiting);
                    feed(h, b",");
                }
                feed(h, b")");
            }
            Type::Array(elem, len) => {
                feed(h, b"array[");
                hash_type(h, elem, structs, visiting);
                feed(h, b";");
                feed(h, &len.to_le_bytes());
                feed(h, b"]");
            }
            Type::Ref { mutable, inner } => {
                feed(h, if *mutable { b"ref_mut(" } else { b"ref(" });
                hash_type(h, inner, structs, visiting);
                feed(h, b")");
            }
            Type::Slice { mutable, elem } => {
                feed(h, if *mutable { b"slice_mut[" } else { b"slice[" });
                hash_type(h, elem, structs, visiting);
                feed(h, b"]");
            }
            Type::Unit
            | Type::Bool
            | Type::I32
            | Type::I64
            | Type::U32
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Vec2
            | Type::Vec3
            | Type::Vec4
            | Type::Mat4
            | Type::Enum(_)
            | Type::Table(_)
            | Type::Columns(_)
            | Type::ColumnsView { .. }
            | Type::Handle(_)
            | Type::Func(_) => feed(h, format!("{ty:?}").as_bytes()),
        }
    }
    fn hash_struct(h: &mut u64, def: &StructDef, structs: &[StructDef], visiting: &mut Vec<usize>) {
        feed(h, def.name.as_bytes());
        feed(h, &[0]);
        for f in &def.fields {
            feed(h, f.name.as_bytes());
            feed(h, b":");
            hash_type(h, &f.ty, structs, visiting);
            feed(h, b";");
        }
    }
    let mut h: u64 = 0xcbf29ce484222325;
    let mut visiting = vec![def.id.index()];
    hash_struct(&mut h, def, structs, &mut visiting);
    h
}

/// Validates a schema change strictly without Mun-style position/type guessing:
/// - Unchanged or reordered fields with identical name & type copy directly.
/// - Removed fields are dropped explicitly.
/// - Added fields MUST have an explicit `default_value` whose type matches `field.ty`.
/// - Renames require an entry in `explicit_renames` (`(old_name, new_name)`) with matching type.
/// - Ambiguous remove+add pairs of the same type without an explicit mapping are REJECTED.
pub fn validate_schema_transition(
    old: &StructDef,
    new: &StructDef,
    explicit_renames: &[(String, String)],
) -> Result<SchemaPlan, ReplayError> {
    let mut old_names = std::collections::BTreeSet::new();
    for f in &old.fields {
        if !old_names.insert(f.name.as_str()) {
            return Err(ReplayError::SchemaIncompatible {
                reason: format!("duplicate field `{}` in old schema `{}`", f.name, old.name),
            });
        }
    }
    let mut new_names = std::collections::BTreeSet::new();
    for f in &new.fields {
        if !new_names.insert(f.name.as_str()) {
            return Err(ReplayError::SchemaIncompatible {
                reason: format!("duplicate field `{}` in new schema `{}`", f.name, new.name),
            });
        }
    }
    let mut rename_srcs = std::collections::BTreeSet::new();
    let mut rename_dsts = std::collections::BTreeSet::new();
    for (src, dst) in explicit_renames {
        if !rename_srcs.insert(src.as_str()) {
            return Err(ReplayError::SchemaIncompatible {
                reason: format!("duplicate source `{src}` in explicit renames"),
            });
        }
        if !rename_dsts.insert(dst.as_str()) {
            return Err(ReplayError::SchemaIncompatible {
                reason: format!("duplicate target `{dst}` in explicit renames"),
            });
        }
    }
    let mut actions = Vec::new();
    let mut old_used = vec![false; old.fields.len()];

    for (new_idx, nf) in new.fields.iter().enumerate() {
        // 1. Check explicit rename mapping targeting nf.name.
        if let Some((old_name, _)) = explicit_renames.iter().find(|(_, dst)| dst == &nf.name) {
            let Some((old_idx, of)) = old
                .fields
                .iter()
                .enumerate()
                .find(|(_, f)| f.name == *old_name)
            else {
                return Err(ReplayError::SchemaIncompatible {
                    reason: format!(
                        "explicit rename `{}` -> `{}` references missing old field",
                        old_name, nf.name
                    ),
                });
            };
            if of.ty != nf.ty {
                return Err(ReplayError::SchemaIncompatible {
                    reason: format!(
                        "explicit rename `{}` -> `{}` changes type from {:?} to {:?}",
                        old_name, nf.name, of.ty, nf.ty
                    ),
                });
            }
            if old_used[old_idx] {
                return Err(ReplayError::SchemaIncompatible {
                    reason: format!(
                        "old field `{}` cannot be mapped to multiple new fields (duplicate target `{}`)",
                        old_name, nf.name
                    ),
                });
            }
            old_used[old_idx] = true;
            actions.push(FieldAction::Copy {
                old_idx,
                new_idx,
                name: nf.name.clone(),
            });
            continue;
        }

        // 2. Exact name match.
        if let Some((old_idx, of)) = old
            .fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == nf.name)
        {
            if of.ty != nf.ty {
                return Err(ReplayError::SchemaIncompatible {
                    reason: format!(
                        "field `{}` changed type from {:?} to {:?}",
                        nf.name, of.ty, nf.ty
                    ),
                });
            }
            if old_used[old_idx] {
                return Err(ReplayError::SchemaIncompatible {
                    reason: format!(
                        "old field `{}` is already mapped by an explicit rename; cannot also copy to `{}`",
                        of.name, nf.name
                    ),
                });
            }
            old_used[old_idx] = true;
            actions.push(FieldAction::Copy {
                old_idx,
                new_idx,
                name: nf.name.clone(),
            });
            continue;
        }

        // 3. Newly added field — reject if it looks like an unmapped rename of a removed field!
        let removed_same_type = old.fields.iter().enumerate().any(|(oi, of)| {
            !old_used[oi]
                && !new.fields.iter().any(|x| x.name == of.name)
                && !explicit_renames.iter().any(|(src, _)| src == &of.name)
                && of.ty == nf.ty
        });
        if removed_same_type {
            return Err(ReplayError::SchemaIncompatible {
                reason: format!(
                    "ambiguous possible rename introducing `{}` ({:?}); supply explicit rename or replay .tape",
                    nf.name, nf.ty
                ),
            });
        }

        // 4. Require explicit default value (never silently zero-initialize!).
        let Some(ref default_const) = nf.default_value else {
            return Err(ReplayError::SchemaIncompatible {
                reason: format!(
                    "added field `{}` ({:?}) lacks explicit default value",
                    nf.name, nf.ty
                ),
            });
        };
        if default_const.ty() != nf.ty {
            return Err(ReplayError::SchemaIncompatible {
                reason: format!(
                    "added field `{}` default has type {:?}, expected {:?}",
                    nf.name,
                    default_const.ty(),
                    nf.ty
                ),
            });
        }
        actions.push(FieldAction::Default {
            new_idx,
            name: nf.name.clone(),
            value: const_to_value(default_const),
        });
    }

    for (old_idx, of) in old.fields.iter().enumerate() {
        if !old_used[old_idx] {
            actions.push(FieldAction::Drop {
                old_idx,
                name: of.name.clone(),
            });
        }
    }

    // Ensure explicit renames didn't point to nonexistent fields.
    for (src, dst) in explicit_renames {
        if !old.fields.iter().any(|f| f.name == *src)
            || !new.fields.iter().any(|f| f.name == *dst)
        {
            return Err(ReplayError::SchemaIncompatible {
                reason: format!("explicit rename `{}` -> `{}` does not match schemas", src, dst),
            });
        }
    }

    Ok(SchemaPlan {
        old_hash: struct_schema_hash(old),
        new_hash: struct_schema_hash(new),
        actions,
    })
}

/// Applies a validated `SchemaPlan` to a flat `Value::Struct`.
pub fn apply_schema_plan(
    old_world: &Value,
    new_def: &StructDef,
    plan: &SchemaPlan,
) -> Result<Value, ReplayError> {
    let expected_new = struct_schema_hash(new_def);
    if plan.new_hash != expected_new {
        return Err(ReplayError::SchemaIncompatible {
            reason: format!(
                "schema plan target hash 0x{:016x} does not match `{}` (0x{:016x})",
                plan.new_hash, new_def.name, expected_new
            ),
        });
    }
    let Value::Struct { fields: old_fields, .. } = old_world else {
        return Err(ReplayError::SchemaIncompatible {
            reason: "expected flat Value::Struct for schema transition".into(),
        });
    };
    let mut new_fields = vec![Value::Unit; new_def.fields.len()];
    for action in &plan.actions {
        match action {
            FieldAction::Copy {
                old_idx, new_idx, ..
            } => {
                let val = old_fields
                    .get(*old_idx)
                    .ok_or_else(|| ReplayError::SchemaIncompatible {
                        reason: format!("old field index {} out of bounds", old_idx),
                    })?;
                let slot = new_fields
                    .get_mut(*new_idx)
                    .ok_or_else(|| ReplayError::SchemaIncompatible {
                        reason: format!("new field index {} out of bounds", new_idx),
                    })?;
                *slot = val.clone();
            }
            FieldAction::Default { new_idx, value, .. } => {
                let slot = new_fields
                    .get_mut(*new_idx)
                    .ok_or_else(|| ReplayError::SchemaIncompatible {
                        reason: format!("new field index {} out of bounds", new_idx),
                    })?;
                *slot = value.clone();
            }
            FieldAction::Drop { .. } => {}
        }
    }
    let _ = Type::Unit;
    Ok(Value::Struct {
        id: new_def.id,
        fields: new_fields,
    })
}
