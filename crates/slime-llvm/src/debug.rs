//! Map Slime byte spans to LLVM source locations before the optimizer runs.
use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

use crate::emit::{
    enum_max_payload_bytes, field_narrow_shape, llvm_type, llvm_type_size_align,
    shaped_storage_layout,
};
use crate::{CodegenError, CodegenOptions, OptLevel, Target};
use slime_diagnostics::{FileId, SourceMap};
use slime_mir::{align_up, Function, Module, NarrowShape, Span, Type};

type TypeKey = (Type, Option<NarrowShape>);

fn escape(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b' '..=b'!' | b'#'..=b'[' | b']'..=b'~' => out.push(char::from(byte)),
            _ => {
                let _ = write!(out, "\\{byte:02X}");
            }
        }
    }
    out
}

fn normalize_shape(ty: &Type, shape: Option<&NarrowShape>) -> Option<NarrowShape> {
    let shape = shape?;
    match (ty, shape) {
        (t, NarrowShape::Bits(_)) if t.is_int() => Some(shape.clone()),
        (Type::Array(elem, _), NarrowShape::Bits(_)) if elem.is_int_or_int_array() => {
            Some(shape.clone())
        }
        (Type::Array(_, _), NarrowShape::Array(_)) => Some(shape.clone()),
        (Type::Tuple(_), NarrowShape::Tuple(_)) => Some(shape.clone()),
        (Type::Ref { .. } | Type::Slice { .. }, _) => Some(shape.clone()),
        _ => None,
    }
}

fn array_elem_shape<'a>(elem: &Type, shape: Option<&'a NarrowShape>) -> Option<&'a NarrowShape> {
    match shape {
        Some(s @ NarrowShape::Bits(_)) if elem.is_int_or_int_array() => Some(s),
        Some(NarrowShape::Array(inner)) => Some(inner.as_ref()),
        _ => None,
    }
}

fn bits(bytes: u32) -> u64 {
    u64::from(bytes) * 8
}

/// Extracts `(ty, val, local_id)` from `store <ty> <val>, ptr %l<id>[, align N]`
/// so `-O2`/`-O3` builds anchor `@llvm.dbg.value` before `mem2reg` eliminates allocas.
/// Supports scalars, pointers, vectors, arrays, structs, tuples, and enums when the
/// stored value is a representable SSA register, scalar literal, or `zeroinitializer`.
fn parse_local_store(line: &str) -> Option<(&str, &str, u32)> {
    let rest = line.strip_prefix("store ")?;
    let (lhs, rhs) = rest.split_once(", ptr %l")?;
    let id_str: String = rhs.chars().take_while(char::is_ascii_digit).collect();
    if id_str.is_empty() {
        return None;
    }
    let after = &rhs[id_str.len()..];
    if !(after.is_empty() || after.starts_with(',')) {
        return None;
    }
    let (ty, val) = split_ty_val(lhs)?;
    if matches!(val, "undef" | "poison") || val.starts_with('{') || val.starts_with('[') {
        return None;
    }
    let supported_scalar = matches!(
        ty,
        "i1" | "i8" | "i16" | "i32" | "i64" | "float" | "double" | "ptr"
    );
    let supported_agg = ty.starts_with("%struct.")
        || ty.starts_with("%enum.")
        || ty.starts_with("%slime.")
        || ty.starts_with('{')
        || ty.starts_with('[');
    if supported_scalar || supported_agg {
        Some((ty, val, id_str.parse().ok()?))
    } else {
        None
    }
}

fn split_ty_val(lhs: &str) -> Option<(&str, &str)> {
    let s = lhs.trim();
    let mut depth = 0i32;
    let mut split_at = None;
    for (i, ch) in s.char_indices() {
        match ch {
            '{' | '[' | '<' | '(' => depth += 1,
            '}' | ']' | '>' | ')' => depth -= 1,
            ' ' if depth == 0 => split_at = Some(i),
            _ => {}
        }
    }
    let idx = split_at?;
    let ty = s[..idx].trim();
    let val = s[idx + 1..].trim();
    (!ty.is_empty() && !val.is_empty()).then_some((ty, val))
}

fn is_slot_buffer_ty(m: &Module, ty: &Type) -> bool {
    let Type::Table(etid) = ty else {
        return false;
    };
    let Some(tt) = m.table_types.get(etid.index()) else {
        return false;
    };
    tt.buffer.is_some()
        && matches!(&tt.elem_ty, Type::Tuple(fs) if fs.len() == 3 && fs.iter().all(|t| *t == Type::U32))
}

pub(crate) struct DebugInfo<'a> {
    sources: &'a SourceMap,
    files: HashMap<FileId, usize>,
    default_file: FileId,
    nodes: Vec<String>,
    types: HashMap<TypeKey, usize>,
    slot_ty: Option<usize>,
    unit: usize,
    optimized: bool,
    target: Target,
    native: bool,
    windows_msvc: bool,
    function: Span,
    scopes: Vec<(Span, usize)>,
    locations: HashMap<(u32, u32), usize>,
    local_vars: HashMap<u32, usize>,
}

impl<'a> DebugInfo<'a> {
    pub fn new(sources: &'a SourceMap, opts: &CodegenOptions) -> Result<Self, CodegenError> {
        let mut info = Self {
            sources,
            files: HashMap::new(),
            default_file: FileId(0),
            nodes: Vec::new(),
            types: HashMap::new(),
            slot_ty: None,
            unit: 0,
            optimized: opts.opt_level != OptLevel::O0,
            target: opts.target,
            native: opts.target == Target::Native,
            windows_msvc: opts.target == Target::Native && opts.native_triple.contains("windows-msvc"),
            function: Span::synthetic(),
            scopes: Vec::new(),
            locations: HashMap::new(),
            local_vars: HashMap::new(),
        };
        let mut first = None;
        for file in sources.files() {
            let path = Path::new(file.name());
            let full = path.canonicalize().unwrap_or_else(|_| path.to_owned());
            let (filename, directory) = if info.native {
                (
                    full.file_name().unwrap_or_default(),
                    full.parent().unwrap_or(Path::new("")).as_os_str(),
                )
            } else {
                (full.as_os_str(), std::ffi::OsStr::new(""))
            };
            let name = escape(&filename.to_string_lossy());
            let dir = escape(&directory.to_string_lossy());
            let id = info.node(format!(
                "!DIFile(filename: \"{name}\", directory: \"{dir}\")"
            ));
            if first.is_none() {
                first = Some(id);
                info.default_file = file.id();
            }
            info.files.insert(file.id(), id);
        }
        let first = first.ok_or_else(|| CodegenError::new("debug build needs source files"))?;
        info.unit = info.node(format!(
            "distinct !DICompileUnit(language: DW_LANG_C, file: !{first}, producer: \"Slime\", isOptimized: {}, runtimeVersion: 0, emissionKind: FullDebug)",
            info.optimized
        ));
        Ok(info)
    }

    pub(crate) fn add_raw_node(&mut self, text: String) -> usize {
        self.node(text)
    }

    pub(crate) fn add_raw_node_with_id(&mut self, text: impl FnOnce(usize) -> String) -> usize {
        self.node(text(self.nodes.len()))
    }

    fn node(&mut self, text: String) -> usize {
        self.nodes.push(text);
        self.nodes.len() - 1
    }

    fn reserve_node(&mut self) -> usize {
        self.node(String::new())
    }

    fn ptr_bytes(&self) -> u32 {
        match self.target {
            Target::Native => 8,
            Target::Wasm32 => 4,
        }
    }

    fn file_line_attrs(&self, span: Span) -> String {
        if span.is_synthetic() {
            return String::new();
        }
        let (Some(&file), Some(source)) = (
            self.files.get(&FileId(span.file)),
            self.sources.get(FileId(span.file)),
        ) else {
            return String::new();
        };
        let line = source.line_col(span.start).line;
        format!(", file: !{file}, line: {line}")
    }

    fn basic_int(&mut self, name: &str, width: u32, signed: bool) -> usize {
        let enc = if signed { "signed" } else { "unsigned" };
        self.node(format!(
            "!DIBasicType(name: \"{name}\", size: {width}, encoding: DW_ATE_{enc})"
        ))
    }

    fn member_in(&mut self, scope: usize, name: &str, ty_ref: &str, size_bytes: u32, offset_bytes: u32) -> usize {
        let name = escape(name);
        self.node(format!(
            "!DIDerivedType(tag: DW_TAG_member, name: \"{name}\", scope: !{scope}, baseType: {ty_ref}, size: {}, offset: {})",
            bits(size_bytes),
            bits(offset_bytes)
        ))
    }

    fn ptr_to(&mut self, base: Option<usize>) -> usize {
        let base_ref = base.map_or_else(|| "null".to_owned(), |id| format!("!{id}"));
        let pbits = bits(self.ptr_bytes());
        self.node(format!(
            "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: {base_ref}, size: {pbits})"
        ))
    }

    fn node_list(&mut self, ids: &[usize]) -> usize {
        let body = ids
            .iter()
            .map(|id| format!("!{id}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.node(format!("!{{{body}}}"))
    }

    fn slot_type(&mut self) -> usize {
        if let Some(id) = self.slot_ty {
            return id;
        }
        let u32_id = self.scalar_u32();
        let id = self.reserve_node();
        let members = [
            self.member_in(id, "gen", &format!("!{u32_id}"), 4, 0),
            self.member_in(id, "dense", &format!("!{u32_id}"), 4, 4),
            self.member_in(id, "flags", &format!("!{u32_id}"), 4, 8),
        ];
        let elems = self.node_list(&members);
        self.nodes[id] = format!(
            "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"__slime_Slot\", size: 96, align: 32, elements: !{elems})"
        );
        self.slot_ty = Some(id);
        id
    }

    fn scalar_u32(&mut self) -> usize {
        let key = (Type::U32, None);
        if let Some(&id) = self.types.get(&key) {
            return id;
        }
        let id = self.basic_int("u32", 32, false);
        self.types.insert(key, id);
        id
    }

    fn scalar_len_ty(&mut self) -> (usize, u32) {
        let ty = match self.target {
            Target::Native => Type::U64,
            Target::Wasm32 => Type::U32,
        };
        let key = (ty.clone(), None);
        let id = if let Some(&id) = self.types.get(&key) {
            id
        } else {
            let (name, w) = match self.target {
                Target::Native => ("u64", 64),
                Target::Wasm32 => ("u32", 32),
            };
            let id = self.basic_int(name, w, false);
            self.types.insert(key, id);
            id
        };
        (id, self.ptr_bytes())
    }

    fn di_map_type(
        &mut self,
        m: &Module,
        id: usize,
        name: &str,
        file_line: &str,
        fields: &[(String, Type, Option<NarrowShape>)],
    ) {
        self.struct_type(m, id, name, file_line, fields);
    }

    fn di_set_type(
        &mut self,
        m: &Module,
        id: usize,
        name: &str,
        file_line: &str,
        fields: &[(String, Type, Option<NarrowShape>)],
    ) {
        self.struct_type(m, id, name, file_line, fields);
    }

    fn di_task_type(
        &mut self,
        m: &Module,
        id: usize,
        name: &str,
        file_line: &str,
        fields: &[(String, Type, Option<NarrowShape>)],
    ) {
        self.struct_type(m, id, name, file_line, fields);
    }

    fn struct_type(
        &mut self,
        m: &Module,
        id: usize,
        name: &str,
        file_line: &str,
        fields: &[(String, Type, Option<NarrowShape>)],
    ) {
        let mut off = 0u32;
        let mut max_a = 1u32;
        let mut members = Vec::with_capacity(fields.len());
        for (fname, fty, fshape) in fields {
            let (sz, al) = shaped_storage_layout(m, fty, self.target, fshape.as_ref());
            off = align_up(off, al);
            if let Some(fty_id) = self.di_type(m, fty, fshape.as_ref()) {
                members.push(self.member_in(id, fname, &format!("!{fty_id}"), sz, off));
            }
            off = off.saturating_add(sz);
            max_a = max_a.max(al);
        }
        let total = align_up(off, max_a);
        let elems = self.node_list(&members);
        let name = escape(name);
        self.nodes[id] = format!(
            "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\"{file_line}, size: {}, align: {}, elements: !{elems})",
            bits(total),
            bits(max_a)
        );
    }

    /// Emit faithful LLVM DWARF type metadata matching `facts/layout.rs` and `ops/module.rs`.
    fn di_type(&mut self, m: &Module, ty: &Type, shape: Option<&NarrowShape>) -> Option<usize> {
        let norm = normalize_shape(ty, shape);
        let key = (ty.clone(), norm.clone());
        if let Some(&id) = self.types.get(&key) {
            return Some(id);
        }
        let ptr_b = self.ptr_bytes();
        let id = match ty {
            Type::Unit => return None,
            Type::Bool => self.node("!DIBasicType(name: \"bool\", size: 8, encoding: DW_ATE_boolean)".into()),
            Type::I32 | Type::I64 | Type::U32 | Type::U64 => {
                let signed = ty.is_signed_int();
                let width = match norm {
                    Some(NarrowShape::Bits(w)) => w,
                    _ => ty.int_bit_width().unwrap_or(32),
                };
                let prefix = if signed { "i" } else { "u" };
                self.basic_int(&format!("{prefix}{width}"), width, signed)
            }
            Type::F32 => self.node("!DIBasicType(name: \"f32\", size: 32, encoding: DW_ATE_float)".into()),
            Type::F64 => self.node("!DIBasicType(name: \"f64\", size: 64, encoding: DW_ATE_float)".into()),
            Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                let len = ty.vec_len().unwrap_or(2);
                let f32_id = self.di_type(m, &Type::F32, None)?;
                let id = self.reserve_node();
                self.types.insert(key, id);
                let axes = ["x", "y", "z", "w"];
                let members: Vec<usize> = (0..len)
                    .map(|i| self.member_in(id, axes[i], &format!("!{f32_id}"), 4, (i as u32) * 4))
                    .collect();
                let elems = self.node_list(&members);
                self.nodes[id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"Vec{len}\", size: {}, align: 32, elements: !{elems})",
                    bits((len as u32) * 4)
                );
                return Some(id);
            }
            Type::Mat4 => {
                let f32_id = self.di_type(m, &Type::F32, None)?;
                let sr = self.node("!DISubrange(count: 16)".into());
                let sr_list = self.node_list(&[sr]);
                let arr = self.node(format!(
                    "!DICompositeType(tag: DW_TAG_array_type, baseType: !{f32_id}, size: 512, align: 32, elements: !{sr_list})"
                ));
                let id = self.reserve_node();
                self.types.insert(key, id);
                let mem = self.member_in(id, "m", &format!("!{arr}"), 64, 0);
                let elems = self.node_list(&[mem]);
                self.nodes[id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"Mat4\", size: 512, align: 32, elements: !{elems})"
                );
                return Some(id);
            }
            Type::Array(elem, len) => {
                let eshape = array_elem_shape(elem, norm.as_ref());
                let (es, ea) = shaped_storage_layout(m, elem, self.target, eshape);
                let total = align_up(es, ea).saturating_mul(*len);
                let elem_id = self.di_type(m, elem, eshape)?;
                let sr = self.node(format!("!DISubrange(count: {len})"));
                let sr_list = self.node_list(&[sr]);
                self.node(format!(
                    "!DICompositeType(tag: DW_TAG_array_type, baseType: !{elem_id}, size: {}, align: {}, elements: !{sr_list})",
                    bits(total),
                    bits(ea)
                ))
            }
            Type::Tuple(elems) => {
                if elems.is_empty() {
                    return None;
                }
                let id = self.reserve_node();
                self.types.insert(key, id);
                let is_map_3 = elems.len() == 3
                    && matches!(elems[0], Type::Table(_))
                    && is_slot_buffer_ty(m, &elems[1])
                    && matches!(elems[2], Type::Table(_));
                let is_map_2 = elems.len() == 2
                    && is_slot_buffer_ty(m, &elems[1])
                    && matches!(&elems[0], Type::Table(etid) if m.table_types.get(etid.index()).is_some_and(|tt| tt.buffer.is_some() && matches!(&tt.elem_ty, Type::Tuple(kv) if kv.len() == 2)));
                let is_set_2 = elems.len() == 2
                    && !is_map_2
                    && is_slot_buffer_ty(m, &elems[1])
                    && matches!(elems[0], Type::Table(_));
                let field_names: Vec<String> = if is_map_3 {
                    vec!["values".into(), "slots".into(), "keys".into()]
                } else if is_map_2 {
                    vec!["entries".into(), "slots".into()]
                } else if is_set_2 {
                    vec!["keys".into(), "slots".into()]
                } else {
                    (0..elems.len()).map(|i| i.to_string()).collect()
                };
                let fields: Vec<(String, Type, Option<NarrowShape>)> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let fs = match &norm {
                            Some(NarrowShape::Tuple(fs)) => fs.get(i).and_then(Clone::clone),
                            _ => None,
                        };
                        (field_names[i].clone(), e.clone(), fs)
                    })
                    .collect();
                if is_map_2 || is_map_3 {
                    self.di_map_type(m, id, "Map", "", &fields);
                } else if is_set_2 {
                    self.di_set_type(m, id, "Set", "", &fields);
                } else {
                    let label = format!("tuple{}", elems.len());
                    self.struct_type(m, id, &label, "", &fields);
                }
                return Some(id);
            }
            Type::Struct(sid) => {
                let id = self.reserve_node();
                self.types.insert(key, id);
                let Some(def) = m.structs.get(sid.index()) else {
                    self.nodes[id] = format!(
                        "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"S{}\", size: 64, align: 64, elements: !{{}})",
                        sid.0
                    );
                    return Some(id);
                };
                let fl = self.file_line_attrs(def.span);
                let fields: Vec<(String, Type, Option<NarrowShape>)> = def
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        (
                            f.name.clone(),
                            f.ty.clone(),
                            field_narrow_shape(m, *sid, i, self.target),
                        )
                    })
                    .collect();
                if def.name == "Map" || def.name.ends_with("Map") {
                    self.di_map_type(m, id, &def.name, &fl, &fields);
                } else if def.name == "Set" || def.name.ends_with("Set") {
                    self.di_set_type(m, id, &def.name, &fl, &fields);
                } else if def.name == "Task" || def.name.starts_with("Task<") {
                    self.di_task_type(m, id, &def.name, &fl, &fields);
                } else {
                    self.struct_type(m, id, &def.name, &fl, &fields);
                }
                return Some(id);
            }
            Type::Enum(eid) => {
                let i32_id = self.di_type(m, &Type::I32, None)?;
                let id = self.reserve_node();
                self.types.insert(key, id);
                let Some(def) = m.enums.get(eid.index()) else {
                    self.nodes[id] = format!(
                        "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"E{}\", size: 32, align: 32, elements: !{{}})",
                        eid.0
                    );
                    return Some(id);
                };
                let fl = self.file_line_attrs(def.span);
                let ename = escape(&def.name);
                let mut enumerators = Vec::with_capacity(def.variants.len());
                for (i, v) in def.variants.iter().enumerate() {
                    let vname = escape(&v.name);
                    enumerators.push(self.node(format!("!DIEnumerator(name: \"{vname}\", value: {i})")));
                }
                let enum_list = self.node_list(&enumerators);
                let max_bytes = enum_max_payload_bytes(m, eid.0, self.target);
                if max_bytes == 0 {
                    self.nodes[id] = format!(
                        "distinct !DICompositeType(tag: DW_TAG_enumeration_type, name: \"{ename}\"{fl}, baseType: !{i32_id}, size: 32, align: 32, elements: !{enum_list})"
                    );
                    return Some(id);
                }
                let tag_ty = self.node(format!(
                    "!DICompositeType(tag: DW_TAG_enumeration_type, name: \"{ename}Tag\"{fl}, baseType: !{i32_id}, size: 32, align: 32, elements: !{enum_list})"
                ));
                let words = max_bytes.div_ceil(8);
                let payload_bytes = words.saturating_mul(8);
                let total_bytes = 8u32.saturating_add(payload_bytes);
                let union_id = self.reserve_node();
                let mut variants = Vec::new();
                for v in &def.variants {
                    if v.payload.is_empty() {
                        continue;
                    }
                    let mut off = 0u32;
                    let mut max_a = 1u32;
                    let vfields: Vec<(String, Type, Option<NarrowShape>)> = v
                        .payload
                        .iter()
                        .enumerate()
                        .map(|(i, p)| {
                            let (sz, al) = llvm_type_size_align(m, p, self.target);
                            off = align_up(off, al).saturating_add(sz);
                            max_a = max_a.max(al);
                            (i.to_string(), p.clone(), None)
                        })
                        .collect();
                    let vsize = align_up(off, max_a);
                    if vsize == 0 {
                        continue;
                    }
                    let vs_id = self.reserve_node();
                    let vlabel = format!("{}::{}", def.name, v.name);
                    self.struct_type(m, vs_id, &vlabel, "", &vfields);
                    variants.push(self.member_in(union_id, &v.name, &format!("!{vs_id}"), vsize, 0));
                }
                let vlist = self.node_list(&variants);
                self.nodes[union_id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_union_type, name: \"{ename}Payload\", size: {}, align: 64, elements: !{vlist})",
                    bits(payload_bytes)
                );
                let members = [
                    self.member_in(id, "tag", &format!("!{tag_ty}"), 4, 0),
                    self.member_in(id, "payload", &format!("!{union_id}"), payload_bytes, 8),
                ];
                let elems = self.node_list(&members);
                self.nodes[id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"{ename}\"{fl}, size: {}, align: 64, elements: !{elems})",
                    bits(total_bytes)
                );
                return Some(id);
            }
            Type::Ref { inner, .. } => {
                let target_id = self.di_type(m, inner, norm.as_ref());
                self.ptr_to(target_id)
            }
            Type::Slice { elem, .. } => {
                let elem_di = self.di_type(m, elem, norm.as_ref());
                let data_ptr = self.ptr_to(elem_di);
                let (len_id, len_b) = self.scalar_len_ty();
                let id = self.reserve_node();
                self.types.insert(key, id);
                let adapted = self.target == Target::Native && m.adapted_slice(ty);
                let (total_b, name, members) = if adapted {
                    let void_ptr = self.ptr_to(None);
                    let ms = vec![
                        self.member_in(id, "data", &format!("!{data_ptr}"), 8, 0),
                        self.member_in(id, "len", &format!("!{len_id}"), 8, 8),
                        self.member_in(id, "stride", &format!("!{len_id}"), 8, 16),
                        self.member_in(id, "align_mask", &format!("!{len_id}"), 8, 24),
                        self.member_in(id, "load", &format!("!{void_ptr}"), 8, 32),
                        self.member_in(id, "store", &format!("!{void_ptr}"), 8, 40),
                        self.member_in(id, "ctx", &format!("!{void_ptr}"), 8, 48),
                    ];
                    (56u32, "View", ms)
                } else {
                    let ms = vec![
                        self.member_in(id, "data", &format!("!{data_ptr}"), ptr_b, 0),
                        self.member_in(id, "len", &format!("!{len_id}"), len_b, ptr_b),
                    ];
                    (ptr_b * 2, "Slice", ms)
                };
                let elems = self.node_list(&members);
                self.nodes[id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\", size: {}, align: {}, elements: !{elems})",
                    bits(total_b),
                    bits(ptr_b)
                );
                return Some(id);
            }
            Type::Handle(_) => {
                // Matches `%slime.Handle = type { i32, i32, i32 }` (`table_id`, `slot`, `gen`).
                let u32_id = self.scalar_u32();
                let id = self.reserve_node();
                self.types.insert(key, id);
                let members = [
                    self.member_in(id, "table_id", &format!("!{u32_id}"), 4, 0),
                    self.member_in(id, "slot", &format!("!{u32_id}"), 4, 4),
                    self.member_in(id, "gen", &format!("!{u32_id}"), 4, 8),
                ];
                let elems = self.node_list(&members);
                self.nodes[id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"Handle\", size: 96, align: 32, elements: !{elems})"
                );
                return Some(id);
            }
            Type::Table(etid) => {
                // Matches `%slime.Table = type { ptr, i32, i32, i32, i32, i32, ptr, ptr, ptr, i32, i32, i32 }`.
                let id = self.reserve_node();
                self.types.insert(key, id);
                let u32_id = self.scalar_u32();
                let slot_ty = self.slot_type();
                let slot_ptr = self.ptr_to(Some(slot_ty));
                let u32_ptr = self.ptr_to(Some(u32_id));
                let cols_base = m.table_types.get(etid.index()).and_then(|tt| {
                    tt.buffer.as_ref()?;
                    let bshape = (self.target == Target::Native)
                        .then(|| m.buffer_narrow_shape(*etid))
                        .flatten();
                    self.di_type(m, &tt.elem_ty, bshape.as_ref())
                });
                let cols_ptr = self.ptr_to(cols_base);
                if let Some(tt) = m.table_types.get(etid.index()).filter(|tt| tt.buffer.is_some()) {
                    let u32_ty = format!("!{u32_id}");
                    let members = [
                        self.member_in(id, "cols", &format!("!{cols_ptr}"), ptr_b, 0),
                        self.member_in(id, "len", &u32_ty, 4, ptr_b),
                        self.member_in(id, "cap", &u32_ty, 4, ptr_b + 4),
                        self.member_in(id, "table_id", &u32_ty, 4, ptr_b + 8),
                        self.member_in(id, "flags", &u32_ty, 4, ptr_b + 12),
                    ];
                    let elems = self.node_list(&members);
                    let name = escape(&format!("Table<{}>",tt.name));
                    self.nodes[id] = format!(
                        "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\", size: {}, align: {}, elements: !{elems})",
                        bits(ptr_b + 16),
                        bits(ptr_b)
                    );
                    return Some(id);
                }
                let (o0, o1, o2, o3, o4, o5, o6, o7, o8, o9, o10, o11, total) = match self.target {
                    Target::Native => (0, 8, 12, 16, 20, 24, 32, 40, 48, 56, 60, 64, 72u32),
                    Target::Wasm32 => (0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48u32),
                };
                let members = [
                    self.member_in(id, "cols", &format!("!{cols_ptr}"), ptr_b, o0),
                    self.member_in(id, "len", &format!("!{u32_id}"), 4, o1),
                    self.member_in(id, "cap", &format!("!{u32_id}"), 4, o2),
                    self.member_in(id, "table_id", &format!("!{u32_id}"), 4, o3),
                    self.member_in(id, "slots_len", &format!("!{u32_id}"), 4, o4),
                    self.member_in(id, "slots_cap", &format!("!{u32_id}"), 4, o5),
                    self.member_in(id, "slots", &format!("!{slot_ptr}"), ptr_b, o6),
                    self.member_in(id, "dense_to_slot", &format!("!{u32_ptr}"), ptr_b, o7),
                    self.member_in(id, "free_list", &format!("!{u32_ptr}"), ptr_b, o8),
                    self.member_in(id, "free_head", &format!("!{u32_id}"), 4, o9),
                    self.member_in(id, "free_tail", &format!("!{u32_id}"), 4, o10),
                    self.member_in(id, "free_len", &format!("!{u32_id}"), 4, o11),
                ];
                let elems = self.node_list(&members);
                let name = m
                    .table_types
                    .get(etid.index())
                    .map_or("Table", |tt| tt.name.as_str());
                let name = escape(&format!("Table<{name}>"));
                self.nodes[id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\", size: {}, align: {}, elements: !{elems})",
                    bits(total),
                    bits(ptr_b)
                );
                return Some(id);
            }
            Type::Columns(etid) => {
                // Matches `%slime.Columns = type { ptr, i32, i32 }` (`cols`, `len`, `cap`).
                let id = self.reserve_node();
                self.types.insert(key, id);
                let u32_id = self.scalar_u32();
                let void_ptr = self.ptr_to(None);
                let (total, len_off, cap_off) = match self.target {
                    Target::Native => (16u32, 8u32, 12u32),
                    Target::Wasm32 => (12u32, 4u32, 8u32),
                };
                let members = [
                    self.member_in(id, "cols", &format!("!{void_ptr}"), ptr_b, 0),
                    self.member_in(id, "len", &format!("!{u32_id}"), 4, len_off),
                    self.member_in(id, "cap", &format!("!{u32_id}"), 4, cap_off),
                ];
                let elems = self.node_list(&members);
                let name = m
                    .table_types
                    .get(etid.index())
                    .map_or("Columns", |tt| tt.name.as_str());
                let name = escape(&format!("Columns<{name}>"));
                self.nodes[id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\", size: {}, align: {}, elements: !{elems})",
                    bits(total),
                    bits(ptr_b)
                );
                return Some(id);
            }
            Type::ColumnsView { elem_type, fields, .. } => {
                // Matches `{ ptr, ..., ptr, i32 }` (`layout.rs:228-232`).
                let id = self.reserve_node();
                self.types.insert(key, id);
                let row_struct = m.table_types.get(elem_type.index()).and_then(|tt| match tt.elem_ty {
                    Type::Struct(sid) => m.structs.get(sid.index()).map(|s| (sid, s)),
                    _ => None,
                });
                let mut members = Vec::with_capacity(fields.len() + 1);
                for (i, &f_idx) in fields.iter().enumerate() {
                    let (fname, fbase) = if let Some((sid, sdef)) = row_struct {
                        if let Some(fd) = sdef.fields.get(f_idx as usize) {
                            let fshape = field_narrow_shape(m, sid, f_idx as usize, self.target);
                            (fd.name.clone(), self.di_type(m, &fd.ty, fshape.as_ref()))
                        } else {
                            (format!("col{f_idx}"), None)
                        }
                    } else {
                        (format!("col{f_idx}"), None)
                    };
                    let fptr = self.ptr_to(fbase);
                    members.push(self.member_in(id, &fname, &format!("!{fptr}"), ptr_b, (i as u32) * ptr_b));
                }
                let u32_id = self.scalar_u32();
                let len_off = (fields.len() as u32) * ptr_b;
                members.push(self.member_in(id, "len", &format!("!{u32_id}"), 4, len_off));
                let total = align_up(len_off + 4, ptr_b);
                let elems = self.node_list(&members);
                self.nodes[id] = format!(
                    "distinct !DICompositeType(tag: DW_TAG_structure_type, name: \"ColumnsView\", size: {}, align: {}, elements: !{elems})",
                    bits(total),
                    bits(ptr_b)
                );
                return Some(id);
            }
            Type::Func(fsid) => {
                let id = self.reserve_node();
                self.types.insert(key, id);
                let base = if let Some(sig) = m.func_sigs.get(fsid.index()) {
                    let sig_types = std::iter::once(&sig.ret)
                        .chain(sig.params.iter())
                        .map(|t| {
                            self.di_type(m, t, None)
                                .map_or_else(|| "null".to_owned(), |n| format!("!{n}"))
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    Some(self.node(format!("!DISubroutineType(types: !{{{sig_types}}})")))
                } else {
                    None
                };
                let base_ref = base.map_or_else(|| "null".to_owned(), |n| format!("!{n}"));
                self.nodes[id] = format!(
                    "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: {base_ref}, size: {})",
                    bits(ptr_b)
                );
                return Some(id);
            }
        };
        self.types.insert(key, id);
        Some(id)
    }

    fn scope(&self, span: Span) -> usize {
        self.scopes
            .iter()
            .rev()
            .find(|(s, _)| s.file == span.file && s.start <= span.start && span.end <= s.end)
            .unwrap_or(&self.scopes[0])
            .1
    }

    pub fn begin_function(&mut self, m: &Module, f: &Function) -> Result<String, CodegenError> {
        self.scopes.clear();
        self.locations.clear();
        self.local_vars.clear();
        let (file_id, file, source, line) = match (
            self.files.get(&FileId(f.span.file)),
            self.sources.get(FileId(f.span.file)),
        ) {
            (Some(&file), Some(source)) => {
                let line = if f.span.is_synthetic() {
                    0
                } else {
                    source.line_col(f.span.start).line
                };
                (FileId(f.span.file), file, source, line)
            }
            _ => {
                let fallback_source = self
                    .sources
                    .get(self.default_file)
                    .ok_or_else(|| CodegenError::new(format!("missing debug source for {}", f.name)))?;
                let fallback_file = *self
                    .files
                    .get(&self.default_file)
                    .ok_or_else(|| CodegenError::new(format!("missing debug file for {}", f.name)))?;
                (self.default_file, fallback_file, fallback_source, 0)
            }
        };
        self.function = if file_id.0 == f.span.file && !f.span.is_synthetic() {
            f.span
        } else {
            Span::new(file_id.0, 0, 0)
        };
        let signature = std::iter::once(&f.ret_ty)
            .chain(f.param_locals().iter().map(|p| &p.ty))
            .map(|ty| {
                self.di_type(m, ty, None)
                    .map_or_else(|| "null".to_owned(), |n| format!("!{n}"))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let ty = self.node(format!("!DISubroutineType(types: !{{{signature}}})"));
        let symbol = escape(&f.name);
        let name = if symbol.starts_with("__pkg_") {
            symbol.rsplit("__").next().unwrap_or(&symbol)
        } else {
            &symbol
        };
        let flags = if self.optimized {
            "DISPFlagDefinition | DISPFlagOptimized"
        } else {
            "DISPFlagDefinition"
        };
        let subprogram = self.node(format!(
            "distinct !DISubprogram(name: \"{name}\", linkageName: \"{symbol}\", scope: !{file}, file: !{file}, line: {line}, type: !{ty}, scopeLine: {line}, spFlags: {flags}, unit: !{})",
            self.unit
        ));
        self.scopes.push((self.function, subprogram));
        // HIR lowering records outer blocks before entering nested scopes.
        for &span in &f.lexical_scopes {
            if span.file != self.function.file {
                continue;
            }
            let parent = self.scope(span);
            let pos = source.line_col(span.start);
            let block = self.node(format!(
                "distinct !DILexicalBlock(scope: !{parent}, file: !{file}, line: {}, column: {})",
                pos.line, pos.column
            ));
            self.scopes.push((span, block));
        }
        let attrs = if self.optimized {
            ""
        } else {
            " noinline optnone \"frame-pointer\"=\"all\""
        };
        Ok(format!("{attrs} !dbg !{subprogram}"))
    }

    fn location(&mut self, span: Span) -> usize {
        let span = if span.is_synthetic()
            || self.sources.get(FileId(span.file)).is_none()
        {
            self.function
        } else {
            span
        };
        if let Some(&id) = self.locations.get(&(span.file, span.start)) {
            return id;
        }
        let source = self
            .sources
            .get(FileId(span.file))
            .expect("validated function source");
        let pos = source.line_col(span.start);
        let scope = if span.file == self.function.file {
            self.scope(span)
        } else {
            let file = self.files[&FileId(span.file)];
            let parent = self.scopes[0].1;
            self.node(format!(
                "distinct !DILexicalBlock(scope: !{parent}, file: !{file}, line: {}, column: {})",
                pos.line, pos.column
            ))
        };
        let id = self.node(format!(
            "!DILocation(line: {}, column: {}, scope: !{scope})",
            pos.line, pos.column
        ));
        self.locations.insert((span.file, span.start), id);
        id
    }

    pub fn declare_locals(
        &mut self,
        m: &Module,
        f: &Function,
        view_shapes: &[Option<NarrowShape>],
        out: &mut String,
    ) {
        if !self.native {
            return;
        }
        let file = self.files[&FileId(self.function.file)];
        let source = self
            .sources
            .get(FileId(self.function.file))
            .expect("validated function source");
        for (index, local) in f.locals.iter().enumerate() {
            if local.is_temporary || llvm_type(m, &local.ty) == "{}" {
                continue;
            }
            let shape = view_shapes.get(local.id.index()).and_then(Option::as_ref);
            let Some(ty) = self.di_type(m, &local.ty, shape) else {
                continue;
            };
            let name = escape(&local.name);
            let arg = if index < f.param_count {
                format!(", arg: {}", index + 1)
            } else {
                String::new()
            };
            let (vfile, vsource) = match (
                self.files.get(&FileId(local.span.file)),
                self.sources.get(FileId(local.span.file)),
            ) {
                (Some(&vf), Some(vs)) if !local.span.is_synthetic() => (vf, vs),
                _ => (file, source),
            };
            let vspan = if local.span.is_synthetic() || self.sources.get(FileId(local.span.file)).is_none() {
                self.function
            } else {
                local.span
            };
            let scope = self.scope(vspan);
            let line = vsource.line_col(vspan.start).line;
            let var = self.node(format!("!DILocalVariable(name: \"{name}\"{arg}, scope: !{scope}, file: !{vfile}, line: {line}, type: !{ty})"));
            self.local_vars.insert(local.id.0, var);
            let loc = self.location(vspan);
            let _ = writeln!(
                out,
                "  call void @llvm.dbg.declare(metadata ptr %l{}, metadata !{var}, metadata !DIExpression()), !dbg !{loc}",
                local.id.0
            );
        }
    }

    pub fn annotate(&mut self, out: &mut String, start: usize, span: Span) {
        if start == out.len() {
            return;
        }
        let loc = self.location(span);
        let code = out.split_off(start);
        let mut in_switch = false;
        for line in code.lines() {
            out.push_str(line);
            let text = line.trim();
            if text.starts_with("switch ") {
                in_switch = true;
            }
            if text == "]" {
                in_switch = false;
            }
            if !in_switch && !text.is_empty() && !text.ends_with(':') && !text.starts_with(';') {
                let _ = write!(out, ", !dbg !{loc}");
            }
            out.push('\n');
            if self.native && self.optimized && text.starts_with("store ") {
                if let Some((ty, val, lid)) = parse_local_store(text) {
                    if let Some(&var) = self.local_vars.get(&lid) {
                        let _ = writeln!(
                            out,
                            "  call void @llvm.dbg.value(metadata {ty} {val}, metadata !{var}, metadata !DIExpression()), !dbg !{loc}"
                        );
                    }
                }
            }
        }
    }

    pub fn finish(mut self, out: &mut String) {
        if self.native {
            out.push_str("declare void @llvm.dbg.declare(metadata, metadata, metadata)\n");
            if self.optimized {
                out.push_str("declare void @llvm.dbg.value(metadata, metadata, metadata)\n");
            }
        }
        let debug = self.node("!{i32 2, !\"Debug Info Version\", i32 3}".into());
        let format_flag = if self.windows_msvc {
            self.node("!{i32 2, !\"CodeView\", i32 1}".into())
        } else {
            self.node("!{i32 2, !\"Dwarf Version\", i32 4}".into())
        };
        let _ = writeln!(out, "!llvm.dbg.cu = !{{!{}}}", self.unit);
        let _ = writeln!(out, "!llvm.module.flags = !{{!{format_flag}, !{debug}}}");
        for (id, node) in self.nodes.iter().enumerate() {
            let _ = writeln!(out, "!{id} = {node}");
        }
    }
}
