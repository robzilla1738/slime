//! Rich Slime value formatting and expandable DAP variable trees.
//!
//! Renders structs, enums, arrays/lists, tables/maps, slices, handles/IDs,
//! tasks, references, vectors/matrices, exact float bits (`-0.0`, `NaN`), and
//! GPU oracle values as readable Slime values instead of raw hex dumps.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use slime_gpu::GpuModule;
use slime_mir::Module;
use slime_vm::gpu_oracle::OracleValue;
use slime_vm::{ColumnData, TableInstance, Value, Vm};

/// One DAP variable entry returned by `variables`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DapVar {
    /// Variable name, field name, or index (`[0]`).
    pub name: String,
    /// Human-readable Slime value rendering.
    pub value: String,
    /// Static or dynamic Slime type label.
    pub type_name: String,
    /// Non-zero when expandable in a subsequent `variables` request.
    pub variables_reference: u64,
    /// Optional indexed child count for arrays/tables.
    pub indexed_variables: Option<usize>,
    /// Optional named child count for structs/maps/scopes.
    pub named_variables: Option<usize>,
}

/// Arena storing expandable variable children for the current debugger stop.
#[derive(Default)]
pub struct VarArena {
    next_ref: u64,
    children: BTreeMap<u64, Vec<DapVar>>,
}

impl VarArena {
    /// Create a fresh arena starting at reference ID 1 (0 means leaf).
    pub fn new() -> Self {
        Self {
            next_ref: 1,
            children: BTreeMap::new(),
        }
    }

    /// Drop all previously allocated variable references on resume/step.
    pub fn clear(&mut self) {
        self.next_ref = 1;
        self.children.clear();
    }

    /// Allocate a fresh expandable container returning its DAP `variablesReference`.
    pub fn alloc(&mut self, items: Vec<DapVar>) -> u64 {
        let id = self.next_ref;
        self.next_ref += 1;
        self.children.insert(id, items);
        id
    }

    /// Read children for `reference`.
    pub fn get(&self, reference: u64) -> &[DapVar] {
        self.children
            .get(&reference)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Format an `f32` preserving `-0.0`, infinities, and NaN payloads cleanly.
pub fn format_f32(v: f32) -> String {
    if v.is_nan() {
        format!("NaN(0x{:08x})", v.to_bits())
    } else if v == 0.0 && v.is_sign_negative() {
        "-0.0f32".to_owned()
    } else {
        format!("{v}f32")
    }
}

/// Format an `f64` preserving `-0.0`, infinities, and NaN payloads cleanly.
pub fn format_f64(v: f64) -> String {
    if v.is_nan() {
        format!("NaN(0x{:016x})", v.to_bits())
    } else if v == 0.0 && v.is_sign_negative() {
        "-0.0".to_owned()
    } else {
        format!("{v}")
    }
}

/// Compact one-line rendering of a Slime runtime value.
pub fn format_value(module: &Module, value: &Value) -> String {
    format_value_depth(module, value, 0)
}

fn format_value_depth(module: &Module, value: &Value, depth: usize) -> String {
    if depth > 6 {
        return "...".to_owned();
    }
    match value {
        Value::Unit => "()".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::I32(v) => v.to_string(),
        Value::I64(v) => format!("{v}i64"),
        Value::U32(v) => format!("{v}u32"),
        Value::U64(v) => format!("{v}u64"),
        Value::F32(v) => format_f32(*v),
        Value::F64(v) => format_f64(*v),
        Value::Vec2([x, y]) => format!("vec2({x}, {y})"),
        Value::Vec3([x, y, z]) => format!("vec3({x}, {y}, {z})"),
        Value::Vec4([x, y, z, w]) => format!("vec4({x}, {y}, {z}, {w})"),
        Value::Mat4(m) => format!("mat4([{}, {}, ..., {}])", m[0], m[1], m[15]),
        Value::Struct { id, fields } => {
            let sdef = module.structs.get(id.index());
            let sname = sdef.map_or("struct", |s| s.name.as_str());
            let mut out = format!("{sname} {{ ");
            for (i, fv) in fields.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                if i >= 6 {
                    out.push_str("...");
                    break;
                }
                let fname = sdef
                    .and_then(|s| s.fields.get(i))
                    .map_or("?", |f| f.name.as_str());
                let _ = write!(out, "{fname}: {}", format_value_depth(module, fv, depth + 1));
            }
            out.push_str(" }");
            out
        }
        Value::Enum {
            id,
            variant,
            payload,
        } => {
            let edef = module.enums.get(id.index());
            let ename = edef.map_or("enum", |e| e.name.as_str());
            let vname = edef
                .and_then(|e| e.variants.get(*variant as usize))
                .map_or("?", |v| v.name.as_str());
            if payload.is_empty() {
                format!("{ename}::{vname}")
            } else {
                let args: Vec<String> = payload
                    .iter()
                    .take(6)
                    .map(|p| format_value_depth(module, p, depth + 1))
                    .collect();
                let tail = if payload.len() > 6 { ", ..." } else { "" };
                format!("{ename}::{vname}({}{tail})", args.join(", "))
            }
        }
        Value::Tuple(elems) => {
            let parts: Vec<String> = elems
                .iter()
                .take(8)
                .map(|e| format_value_depth(module, e, depth + 1))
                .collect();
            let tail = if elems.len() > 8 { ", ..." } else { "" };
            format!("({}{tail})", parts.join(", "))
        }
        Value::Array(elems) => {
            let parts: Vec<String> = elems
                .iter()
                .take(8)
                .map(|e| format_value_depth(module, e, depth + 1))
                .collect();
            let tail = if elems.len() > 8 {
                format!(", ... ({} total)", elems.len())
            } else {
                String::new()
            };
            format!("[{}{tail}]", parts.join(", "))
        }
        Value::Table(t) => {
            let name = t
                .struct_id
                .and_then(|sid| module.structs.get(sid.index()))
                .map_or("Table", |s| s.name.as_str());
            format!(
                "table<{name}>(id={}, live={}, cap={}, free={})",
                t.table_id,
                t.dense_to_slot.len(),
                t.capacity,
                t.free_list.len()
            )
        }
        Value::Columns(c) => {
            let name = c
                .struct_id
                .and_then(|sid| module.structs.get(sid.index()))
                .map_or("Columns", |s| s.name.as_str());
            format!("columns<{name}>(len={}, cap={})", c.len, c.capacity)
        }
        Value::ColumnsView { fields, len, .. } => {
            format!("columns_view(cols={}, len={len})", fields.len())
        }
        Value::Handle(h) => {
            format!("id(table={}, slot={}, gen={})", h.table_id, h.slot, h.gen)
        }
        Value::Func(fid) => {
            let name = module
                .functions
                .get(fid.index())
                .map_or("?", |f| f.name.as_str());
            format!("fn {name}")
        }
        Value::Ref(target) => format!("&{target:?}"),
        Value::Slice { start, len, .. } => format!("slice(start={start}, len={len})"),
    }
}

fn value_type_name(module: &Module, value: &Value) -> String {
    match value {
        Value::Unit => "()".to_owned(),
        Value::Bool(_) => "bool".to_owned(),
        Value::I32(_) => "i32".to_owned(),
        Value::I64(_) => "i64".to_owned(),
        Value::U32(_) => "u32".to_owned(),
        Value::U64(_) => "u64".to_owned(),
        Value::F32(_) => "f32".to_owned(),
        Value::F64(_) => "f64".to_owned(),
        Value::Vec2(_) => "vec2".to_owned(),
        Value::Vec3(_) => "vec3".to_owned(),
        Value::Vec4(_) => "vec4".to_owned(),
        Value::Mat4(_) => "mat4".to_owned(),
        Value::Struct { id, .. } => module
            .structs
            .get(id.index())
            .map_or_else(|| "struct".to_owned(), |s| s.name.clone()),
        Value::Enum { id, .. } => module
            .enums
            .get(id.index())
            .map_or_else(|| "enum".to_owned(), |e| e.name.clone()),
        Value::Tuple(elems) => format!("({} elems)", elems.len()),
        Value::Array(elems) => format!("[_; {}]", elems.len()),
        Value::Table(t) => {
            let name = t
                .struct_id
                .and_then(|sid| module.structs.get(sid.index()))
                .map_or("Row", |s| s.name.as_str());
            format!("table<{name}>")
        }
        Value::Columns(_) => "columns".to_owned(),
        Value::ColumnsView { .. } => "columns_view".to_owned(),
        Value::Handle(_) => "id".to_owned(),
        Value::Func(_) => "fn".to_owned(),
        Value::Ref(_) => "ref".to_owned(),
        Value::Slice { .. } => "slice".to_owned(),
    }
}

/// Insert a `Value` into `arena` returning a fully expandable `DapVar`.
pub fn insert_value(
    arena: &mut VarArena,
    vm: Option<&Vm<'_>>,
    module: &Module,
    name: impl Into<String>,
    value: &Value,
    depth: usize,
) -> DapVar {
    let name = name.into();
    let display = format_value_depth(module, value, 0);
    let type_name = value_type_name(module, value);
    if depth >= 6 {
        return DapVar {
            name,
            value: display,
            type_name,
            variables_reference: 0,
            indexed_variables: None,
            named_variables: None,
        };
    }

    match value {
        Value::Struct { id, fields } => {
            let sdef = module.structs.get(id.index());
            let children: Vec<DapVar> = fields
                .iter()
                .enumerate()
                .map(|(i, fv)| {
                    let fname = sdef
                        .and_then(|s| s.fields.get(i))
                        .map_or_else(|| format!("field_{i}"), |f| f.name.clone());
                    insert_value(arena, vm, module, fname, fv, depth + 1)
                })
                .collect();
            let count = children.len();
            let vref = if count == 0 { 0 } else { arena.alloc(children) };
            DapVar {
                name,
                value: display,
                type_name,
                variables_reference: vref,
                indexed_variables: None,
                named_variables: Some(count),
            }
        }
        Value::Enum { payload, .. } if !payload.is_empty() => {
            let children: Vec<DapVar> = payload
                .iter()
                .enumerate()
                .map(|(i, pv)| insert_value(arena, vm, module, format!("{i}"), pv, depth + 1))
                .collect();
            let count = children.len();
            let vref = arena.alloc(children);
            DapVar {
                name,
                value: display,
                type_name,
                variables_reference: vref,
                indexed_variables: Some(count),
                named_variables: None,
            }
        }
        Value::Tuple(elems) | Value::Array(elems) if !elems.is_empty() => {
            let children: Vec<DapVar> = elems
                .iter()
                .enumerate()
                .map(|(i, ev)| insert_value(arena, vm, module, format!("[{i}]"), ev, depth + 1))
                .collect();
            let vref = arena.alloc(children);
            DapVar {
                name,
                value: display,
                type_name,
                variables_reference: vref,
                indexed_variables: Some(elems.len()),
                named_variables: None,
            }
        }
        Value::Table(t) => {
            let children = table_children(arena, vm, module, t, depth + 1);
            let child_count = children.len();
            let vref = arena.alloc(children);
            DapVar {
                name,
                value: display,
                type_name,
                variables_reference: vref,
                indexed_variables: Some(t.dense_to_slot.len()),
                named_variables: Some(child_count),
            }
        }
        Value::Handle(h) => {
            let children = vec![
                leaf("table_id", h.table_id.to_string(), "u32"),
                leaf("slot", h.slot.to_string(), "u32"),
                leaf("gen", h.gen.to_string(), "u32"),
            ];
            let vref = arena.alloc(children);
            DapVar {
                name,
                value: display,
                type_name,
                variables_reference: vref,
                indexed_variables: None,
                named_variables: Some(3),
            }
        }
        Value::Ref(target) => {
            if let Some(live_vm) = vm {
                if let Some(resolved) = live_vm.debug_resolve_ref(target) {
                    let child = insert_value(arena, vm, module, "*deref", &resolved, depth + 1);
                    let vref = arena.alloc(vec![child]);
                    return DapVar {
                        name,
                        value: format!("&({})", format_value_depth(module, &resolved, 0)),
                        type_name,
                        variables_reference: vref,
                        indexed_variables: None,
                        named_variables: Some(1),
                    };
                }
            }
            leaf(name, display, type_name)
        }
        Value::Slice { target, start, len } => {
            if let Some(live_vm) = vm {
                let resolved_elems: Option<Vec<Value>> = match live_vm.debug_resolve_ref(target) {
                    Some(Value::Array(elems)) => Some(elems),
                    Some(Value::Table(t)) => Some(
                        (0..t.dense_to_slot.len())
                            .filter_map(|i| t.get_at(i as u32).ok())
                            .collect(),
                    ),
                    Some(Value::Columns(c)) => Some(
                        (0..c.len)
                            .map(|row_idx| {
                                let fields = c
                                    .columns
                                    .iter()
                                    .map(|col| read_col_elem(col, row_idx as usize))
                                    .collect();
                                match c.struct_id {
                                    Some(id) => Value::Struct { id, fields },
                                    None => Value::Tuple(fields),
                                }
                            })
                            .collect(),
                    ),
                    _ => None,
                };
                if let Some(elems) = resolved_elems {
                    let end = start.saturating_add(*len).min(elems.len());
                    let slice = elems.get(*start..end).unwrap_or(&[]);
                    let children: Vec<DapVar> = slice
                        .iter()
                        .enumerate()
                        .map(|(i, ev)| insert_value(arena, vm, module, format!("[{i}]"), ev, depth + 1))
                        .collect();
                    let vref = if children.is_empty() {
                        0
                    } else {
                        arena.alloc(children)
                    };
                    return DapVar {
                        name,
                        value: format_value_depth(module, &Value::Array(slice.to_vec()), 0),
                        type_name,
                        variables_reference: vref,
                        indexed_variables: Some(slice.len()),
                        named_variables: None,
                    };
                }
            }
            leaf(name, display, type_name)
        }
        _ => leaf(name, display, type_name),
    }
}

fn table_children(
    arena: &mut VarArena,
    vm: Option<&Vm<'_>>,
    module: &Module,
    t: &TableInstance,
    depth: usize,
) -> Vec<DapVar> {
    let exhausted = t.slots.iter().filter(|s| s.exhausted).count();
    let mut rows = Vec::new();
    for (row_idx, &slot) in t.dense_to_slot.iter().enumerate() {
        let mut fields = Vec::new();
        for (cname, col) in t.col_names.iter().zip(&t.columns) {
            let v = read_col_elem(col, row_idx);
            fields.push(insert_value(arena, vm, module, cname.as_str(), &v, depth + 1));
        }
        let gen = t.slots.get(slot as usize).map_or(0, |s| s.gen);
        let row_ref = arena.alloc(fields);
        rows.push(DapVar {
            name: format!("row[{row_idx}] (slot={slot}, gen={gen})"),
            value: format!("{} cols", t.col_names.len()),
            type_name: "row".to_owned(),
            variables_reference: row_ref,
            indexed_variables: None,
            named_variables: Some(t.col_names.len()),
        });
    }
    let rows_ref = if rows.is_empty() { 0 } else { arena.alloc(rows) };
    vec![
        leaf("table_id", t.table_id.to_string(), "u32"),
        leaf("arena_id", t.arena_id.to_string(), "u32"),
        leaf("live_rows", t.dense_to_slot.len().to_string(), "usize"),
        leaf("capacity", t.capacity.to_string(), "u32"),
        leaf("free_slots", t.free_list.len().to_string(), "usize"),
        leaf("exhausted_slots", exhausted.to_string(), "usize"),
        DapVar {
            name: "rows".to_owned(),
            value: format!("{} rows", t.dense_to_slot.len()),
            type_name: "rows".to_owned(),
            variables_reference: rows_ref,
            indexed_variables: Some(t.dense_to_slot.len()),
            named_variables: None,
        },
    ]
}

fn read_col_elem(col: &ColumnData, idx: usize) -> Value {
    match col {
        ColumnData::Unit(_) => Value::Unit,
        ColumnData::Bool(v) => v.get(idx).copied().map_or(Value::Unit, Value::Bool),
        ColumnData::I32(v) => v.get(idx).copied().map_or(Value::Unit, Value::I32),
        ColumnData::I64(v) => v.get(idx).copied().map_or(Value::Unit, Value::I64),
        ColumnData::U32(v) => v.get(idx).copied().map_or(Value::Unit, Value::U32),
        ColumnData::U64(v) => v.get(idx).copied().map_or(Value::Unit, Value::U64),
        ColumnData::F32(v) => v.get(idx).copied().map_or(Value::Unit, Value::F32),
        ColumnData::F64(v) => v.get(idx).copied().map_or(Value::Unit, Value::F64),
        ColumnData::Vec2(v) => v.get(idx).copied().map_or(Value::Unit, Value::Vec2),
        ColumnData::Vec3(v) => v.get(idx).copied().map_or(Value::Unit, Value::Vec3),
        ColumnData::Vec4(v) => v.get(idx).copied().map_or(Value::Unit, Value::Vec4),
        ColumnData::Mat4(v) => v.get(idx).copied().map_or(Value::Unit, Value::Mat4),
        ColumnData::Generic(v) => v.get(idx).cloned().unwrap_or(Value::Unit),
    }
}

/// Format a GPU CPU-oracle value clearly for kernel debugging.
pub fn format_oracle_value(module: &GpuModule, value: &OracleValue) -> String {
    match value {
        OracleValue::Unit => "()".to_owned(),
        OracleValue::Bool(b) => b.to_string(),
        OracleValue::I32(v) => v.to_string(),
        OracleValue::U32(v) => format!("{v}u32"),
        OracleValue::F32(v) => format_f32(*v),
        OracleValue::Vec {
            scalar,
            lanes,
            bits,
        } => {
            let parts: Vec<String> = match scalar {
                slime_gpu::GpuScalar::F32 | slime_gpu::GpuScalar::F16 => {
                    lanes.iter().map(|v| format_f32(*v)).collect()
                }
                slime_gpu::GpuScalar::I32 => bits.iter().map(|b| (*b as i32).to_string()).collect(),
                slime_gpu::GpuScalar::U32 => bits.iter().map(|b| format!("{b}u32")).collect(),
                slime_gpu::GpuScalar::Bool => {
                    bits.iter().map(|b| (*b != 0).to_string()).collect()
                }
            };
            format!("vec{}({})", parts.len(), parts.join(", "))
        }
        OracleValue::Mat { cols, rows, data } => {
            format!("mat{cols}x{rows}({} elems)", data.len())
        }
        OracleValue::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .take(8)
                .map(|x| format_oracle_value(module, x))
                .collect();
            let tail = if items.len() > 8 {
                format!(", ... ({})", items.len())
            } else {
                String::new()
            };
            format!("[{}{tail}]", parts.join(", "))
        }
        OracleValue::Struct { id, fields } => {
            let sdef = module.structs.get(id.0 as usize);
            let sname = sdef.map_or("struct", |s| s.name.as_str());
            let parts: Vec<String> = fields
                .iter()
                .enumerate()
                .take(6)
                .map(|(i, fv)| {
                    let fn_ = sdef
                        .and_then(|s| s.fields.get(i))
                        .map_or("?", |f| f.name.as_str());
                    format!("{fn_}: {}", format_oracle_value(module, fv))
                })
                .collect();
            format!("{sname} {{ {} }}", parts.join(", "))
        }
    }
}

/// Construct a leaf `DapVar` with no expandable children.
pub fn leaf(
    name: impl Into<String>,
    value: impl Into<String>,
    type_name: impl Into<String>,
) -> DapVar {
    DapVar {
        name: name.into(),
        value: value.into(),
        type_name: type_name.into(),
        variables_reference: 0,
        indexed_variables: None,
        named_variables: None,
    }
}
