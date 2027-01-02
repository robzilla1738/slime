//! C11-to-Slime emitter with exact fixed-width integer mapping, unsigned wrapping arithmetic,
//! safe array/slice parameter lowering, `for`-loop `continue` preservation, and honest
//! pointer/union/goto/malloc/asm diagnostics.

use crate::c::ast::{CType, CUnit, Expr, FnDecl, Item, Stmt};
use crate::common::{escape_slime_string, safe_ident, PortEmitter, SourceComment};
use crate::{PortModule, SourceLang};
use std::collections::{BTreeMap, BTreeSet};

mod process;
mod storage;
pub(crate) use process::effects;

struct CCtx {
    argv: Option<String>,
    opaque_ids: BTreeMap<String, usize>,
    numeric_argument: bool,
    local_constants: Vec<BTreeMap<String, usize>>,
    builtins: BTreeSet<String>,
    state: super::state::Plan,
    em: PortEmitter,
    referenced: BTreeSet<String>,
    /// Local variable Slime types (for unsigned wrapping and cast selection).
    local_types: Vec<BTreeMap<String, String>>,
    /// Local variable C types (for `sizeof(var)` layout evaluation).
    local_ctypes: Vec<BTreeMap<String, CType>>,
    /// Global variable C types (for `sizeof(global)` layout evaluation).
    global_ctypes: BTreeMap<String, CType>,
    /// Typedef alias -> target C type (for `sizeof(Alias)`).
    typedef_ctypes: BTreeMap<String, CType>,
    /// Struct/union definitions `(is_union, fields)` (for `sizeof(struct S)`).
    struct_ctypes: BTreeMap<String, (bool, Vec<(String, CType)>)>,
    /// Function parameters declared with C array syntax (decay to LP64 pointers in `sizeof`).
    cparam_arrays: BTreeSet<String>,
    /// Integer enumerator values for constant folding and `sizeof` array dimensions.
    enum_consts: BTreeMap<String, i64>,
    /// Object-like integer `#define` constants (for `sizeof(T[LEN])`).
    define_ints: BTreeMap<String, usize>,
    /// Parameter types of known functions.
    fn_param_types: BTreeMap<String, Vec<CType>>,
    /// Return types of known functions.
    fn_ret_types: BTreeMap<String, String>,
    /// Struct field names for lowering C brace initializers `{ a, b }` cleanly.
    struct_fields: BTreeMap<String, Vec<(String, String)>>,
    /// Union tag names, typedef aliases, and structs containing unions transitively.
    union_types: BTreeSet<String>,
    /// Global variable names whose type touches a union.
    union_globals: BTreeSet<String>,
    /// Active function return type.
    cur_ret_ty: String,
    /// True when translating inside a test file.
    in_test_file: bool,
    /// Stack of `for`-loop step expressions injected before `continue`.
    for_steps: Vec<Option<String>>,
    /// Counter for temporary variables emitted by safe postfix `++`/`--`.
    tmp_id: usize,
}

/// Emits a parsed `CUnit` into a `PortModule`.
pub fn emit_unit(
    unit: &CUnit,
    comments: Vec<SourceComment>,
    capacity_hint: usize,
    path_label: &str,
    is_test_file: bool,
) -> PortModule {
    let plan = super::state::analyze(&[(path_label, unit)]).pop().expect("one unit");
    emit_linked(unit, comments, capacity_hint, path_label, is_test_file, &BTreeMap::new(), plan).0
}

pub(super) fn emit_linked(
    unit: &CUnit,
    comments: Vec<SourceComment>,
    capacity_hint: usize,
    path_label: &str,
    is_test_file: bool,
    imports: &BTreeMap<usize, String>,
    state: super::state::Plan,
) -> (PortModule, BTreeSet<String>) {
    let comments_total = comments.len();
    let mut ctx = CCtx {
        argv: None,
        opaque_ids: BTreeMap::new(),
        numeric_argument: false,
        local_constants: Vec::new(),
        builtins: BTreeSet::new(),
        state,
        em: PortEmitter::new(comments, capacity_hint),
        referenced: BTreeSet::new(),
        local_types: vec![BTreeMap::new()],
        local_ctypes: vec![BTreeMap::new()],
        global_ctypes: BTreeMap::new(),
        typedef_ctypes: BTreeMap::new(),
        struct_ctypes: BTreeMap::new(),
        cparam_arrays: BTreeSet::new(),
        enum_consts: BTreeMap::new(),
        define_ints: BTreeMap::new(),
        fn_param_types: BTreeMap::new(),
        fn_ret_types: BTreeMap::new(),
        struct_fields: BTreeMap::new(),
        union_types: BTreeSet::new(),
        union_globals: BTreeSet::new(),
        cur_ret_ty: "()".to_owned(),
        in_test_file: is_test_file,
        for_steps: Vec::new(),
        tmp_id: 0,
    };

    for item in &unit.items {
        match item {
            Item::Struct {
                is_union,
                name,
                fields,
                ..
            } if !name.is_empty() => {
                let sname = safe_ident(name);
                if *is_union {
                    ctx.union_types.insert(sname.clone());
                }
                ctx.struct_ctypes
                    .insert(sname.clone(), (*is_union, fields.clone()));
                ctx.struct_fields.insert(
                    sname,
                    fields
                        .iter()
                        .map(|(fnm, fty)| (safe_ident(fnm), map_c_type(fty)))
                        .collect(),
                );
            }
            Item::Typedef { name, ty, .. } => {
                ctx.typedef_ctypes.insert(safe_ident(name), ty.clone());
            }
            Item::Global { name, ty, .. } => {
                ctx.global_ctypes.insert(safe_ident(name), ty.clone());
            }
            Item::Fn(f) => {
                let fname = safe_ident(&f.name);
                ctx.fn_ret_types.insert(fname.clone(), map_c_type(&f.ret_ty));
                let params = f.params.iter().enumerate().map(|(index, p)| {
                    let mut ty = p.ty.clone();
                    if ty.ptr_depth == 1 && ty.array_dims.is_empty()
                        && ctx.state.indexed.get(&f.name).is_some_and(|s| s.contains(&index))
                    {
                        ty.array_dims.push(None);
                    }
                    ty
                }).collect();
                ctx.fn_param_types.insert(fname, params);
            }
            _ => {}
        }
    }

    // Propagate union taint through typedef aliases and enclosing structs.
    let mut changed = true;
    while changed {
        changed = false;
        for item in &unit.items {
            match item {
                Item::Typedef { name, ty, .. } => {
                    if ctx.is_union_ctype(ty) {
                        changed |= ctx.union_types.insert(safe_ident(name));
                    }
                }
                Item::Struct {
                    name, fields, ..
                } if !name.is_empty()
                    && fields.iter().any(|(_, fty)| ctx.is_union_ctype(fty)) =>
                {
                    changed |= ctx.union_types.insert(safe_ident(name));
                }
                _ => {}
            }
        }
    }
    for item in &unit.items {
        if let Item::Global { name, ty, .. } = item {
            if ctx.is_union_ctype(ty) {
                ctx.union_globals.insert(safe_ident(name));
            }
        }
    }

    // Emit simple numeric/string object-like `#define` constants.
    for def in &unit.defines {
        if def.params.is_none() && !def.body.is_empty() {
            if let Some((ty, val)) = classify_define_const(&def.body) {
                if let Some(n) = parse_define_usize(&def.body) {
                    ctx.define_ints.insert(def.name.clone(), n);
                }
                ctx.em.flush_comments_before(def.line);
                ctx.em
                    .writeln(&format!("pub const {}: {ty} = {val}", safe_ident(&def.name)));
            }
        }
    }

    for import in &ctx.state.imports { ctx.em.out.push_str(import); }
    for import in imports.values() { ctx.em.out.push_str(import); }
    for (index, item) in unit.items.iter().enumerate() {
        if !imports.contains_key(&index) {
            ctx.emit_item(item);
        }
    }
    ctx.emit_helpers();
    ctx.em.flush_remaining_comments();

    let module = PortModule {
        lang: SourceLang::C,
        source_path: path_label.to_owned(),
        slime_source: ctx.em.out,
        comments_total,
        comments_emitted: ctx.em.comments_emitted,
        uses_trusted: ctx.em.uses_trusted,
        capabilities: ctx.em.capabilities,
        result_conversions: ctx.em.result_conversions,
        functions: ctx.em.fn_records,
        diagnostics: ctx.em.diagnostics,
        obligations: ctx.em.obligations,
    };
    (module, ctx.referenced)
}

fn classify_define_const(body: &str) -> Option<(&'static str, String)> {
    let trimmed = body.trim().trim_matches('(').trim_matches(')').trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('"') && trimmed.ends_with('"') {
        return Some(("str", trimmed.to_owned()));
    }
    let is_long = trimmed.ends_with("UL") || trimmed.ends_with("ul") || trimmed.ends_with("ULL") || trimmed.ends_with("ull") || trimmed.ends_with('L') || trimmed.ends_with('l');
    let unsigned = trimmed.ends_with('u') || trimmed.ends_with('U') || trimmed.ends_with("UL") || trimmed.ends_with("ul") || trimmed.ends_with("ULL") || trimmed.ends_with("ull");
    let clean = trimmed.trim_end_matches(['u', 'U', 'l', 'L']);
    if clean.starts_with("0x") || clean.starts_with("0X") {
        let digits = &clean[2..];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            let suf = if is_long || digits.len() > 8 { "u64" } else { "u32" };
            return Some((suf, format!("{clean}{suf}")));
        }
    }
    if let Ok(v) = clean.parse::<u128>() {
        let suf = if is_long || v > u32::MAX as u128 {
            if unsigned { "u64" } else { "i64" }
        } else if unsigned {
            "u32"
        } else {
            "i32"
        };
        return Some((suf, format!("{clean}{suf}")));
    }
    if clean.starts_with('-') && clean.parse::<i64>().is_ok() {
        let suf = if is_long { "i64" } else { "i32" };
        return Some((suf, format!("({clean}{suf})")));
    }
    None
}

pub(super) fn map_c_type(ty: &CType) -> String {
    if let Some((ret, params)) = &ty.fn_sig {
        let ps = params.iter().map(map_c_type).collect::<Vec<_>>().join(", ");
        let rt = map_c_type(ret);
        return if rt == "()" {
            format!("fn({ps})")
        } else {
            format!("fn({ps}) -> {rt}")
        };
    }
    let base = match ty.base.as_str() {
        "void" => "()".to_owned(),
        "bool" | "_Bool" => "bool".to_owned(),
        "float" => "f32".to_owned(),
        "double" | "long double" => "f64".to_owned(),
        "int8_t" | "signed char" => "i8".to_owned(),
        "uint8_t" | "unsigned char" | "char" => "u8".to_owned(),
        "int16_t" | "short" | "short int" => "i16".to_owned(),
        "uint16_t" | "unsigned short" | "unsigned short int" => "u16".to_owned(),
        "int32_t" | "int" | "signed int" => {
            if ty.is_unsigned { "u32".to_owned() } else { "i32".to_owned() }
        }
        "uint32_t" | "unsigned int" | "unsigned" => "u32".to_owned(),
        "int64_t" | "long" | "long int" | "long long" | "long long int" => {
            if ty.is_unsigned { "u64".to_owned() } else { "i64".to_owned() }
        }
        "uint64_t" | "unsigned long" | "unsigned long long" => "u64".to_owned(),
        "size_t" => "usize".to_owned(),
        "ssize_t" | "ptrdiff_t" => "isize".to_owned(),
        "uintptr_t" => "u64".to_owned(),
        "intptr_t" => "i64".to_owned(),
        other if ty.is_unsigned && other == "char" => "u8".to_owned(),
        other => safe_ident(other.split_whitespace().last().unwrap_or(other)),
    };
    if !ty.array_dims.is_empty() {
        format!("[{base}]")
    } else if ty.ptr_depth > 0 {
        if ty.base == "char" && ty.ptr_depth == 1 && ty.is_const {
            "str".to_owned()
        } else {
            format!("[{base}]")
        }
    } else {
        base
    }
}

fn is_unsigned_type(t: &str) -> bool {
    matches!(t, "u8" | "u16" | "u32" | "u64" | "u128" | "usize")
}

pub(super) fn is_int_type(t: &str) -> bool {
    matches!(
        t,
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
    )
}

fn ctype_base_ident(ty: &CType) -> String {
    safe_ident(ty.base.split_whitespace().last().unwrap_or(&ty.base))
}

impl CCtx {
    fn record(&self, ty: &CType) -> Option<String> {
        if ty.ptr_depth > 1 || !ty.array_dims.is_empty() || self.is_union_ctype(ty) {
            return None;
        }
        let mut tag = ctype_base_ident(ty);
        for _ in 0..=self.typedef_ctypes.len() {
            if self.struct_fields.contains_key(&tag) {
                return Some(tag);
            }
            let base = self.typedef_ctypes.get(&tag)?;
            if base.ptr_depth != 0 || !base.array_dims.is_empty() {
                break;
            }
            tag = ctype_base_ident(base);
        }
        None
    }

    fn borrowed_record(&self, ty: &CType) -> Option<String> {
        if ty.ptr_depth != 1 {
            return None;
        }
        self.record(ty)
    }

    fn local_ctype(&self, name: &str) -> Option<&CType> {
        self.local_ctypes.iter().rev().find_map(|scope| scope.get(name))
            .or_else(|| self.state.globals.get(name).and_then(|_| self.global_ctypes.get(&safe_ident(name))))
    }

    fn record_ref(&self, e: &Expr) -> Option<String> {
        let Expr::Ident(name, _) = e else { return None };
        if self.lookup_type(&safe_ident(name))?.starts_with('[') {
            return None;
        }
        self.borrowed_record(self.local_ctype(name)?)
    }

    fn render_argument(
        &mut self,
        arg: &Expr,
        param: Option<&CType>,
        borrows: &mut BTreeMap<String, bool>,
    ) -> String {
        let Some(param) = param else { return self.render_expr(arg, None) };
        if let Some(record) = self.borrowed_record(param) {
            if let Some(borrow) = self.field_borrow(arg, param, &record, borrows) {
                return borrow;
            }
            let source = match arg {
                Expr::Unary("&", inner, _) => match inner.as_ref() {
                    Expr::Ident(name, _) => self.local_ctype(name)
                        .filter(|ty| ty.ptr_depth == 0)
                        .map(|ty| (name, ty)),
                    _ => None,
                },
                Expr::Ident(name, _) if self.record_ref(arg).is_some() => self.local_ctype(name)
                    .map(|ty| (name, ty)),
                _ => None,
            };
            if let Some((name, ty)) = source {
                if self.record(ty).as_ref() == Some(&record) && (param.is_const || !ty.is_const) {
                    match borrows.insert(name.clone(), !param.is_const) {
                        Some(previous_mut) if previous_mut || !param.is_const => {
                            self.em.diag("M_C_ALIAS", arg.line(), format!("overlapping mutable borrow of `{name}`"));
                        }
                        _ => {}
                    }
                    let mode = if param.is_const { "" } else { "mut " };
                    let binding = self.state.globals.get(name)
                        .map(|state| state.slot.clone()).unwrap_or_else(|| safe_ident(name));
                    return format!("{mode}{binding}");
                }
            }
            self.em.diag("M_C_RAW_PTR", arg.line(), "expected a borrow of one compatible struct");
        }
        let ty = map_c_type(param);
        let previous = std::mem::replace(&mut self.numeric_argument, is_int_type(&ty));
        let rendered = self.render_expr(arg, Some(&ty));
        self.numeric_argument = previous;
        rendered
    }

    fn is_union_ctype(&self, ty: &CType) -> bool {
        ty.is_union || self.union_types.contains(&ctype_base_ident(ty))
    }

    fn safe_fn_sig(&self, ty: &CType) -> Option<(Box<CType>, Vec<CType>)> {
        let sig = ty.fn_sig.clone().or_else(|| {
            self.typedef_ctypes
                .get(&safe_ident(&ty.base))
                .and_then(|t| t.fn_sig.clone())
        })?;
        let is_safe = |t: &CType| {
            !self.is_union_ctype(t)
                && t.ptr_depth <= 1
                && !(t.ptr_depth == 1 && t.base == "void")
                && (t.base != "fn_ptr" || t.fn_sig.is_some())
        };
        if is_safe(&sig.0) && sig.1.iter().all(is_safe) {
            Some(sig)
        } else {
            None
        }
    }

    fn flag_union_use(&mut self, line: usize, detail: impl Into<String>) {
        self.em.diag("M_C_UNION", line, detail.into());
    }

    fn record_initializer(&mut self, tag: &str, elems: &[Expr]) -> String {
        let fields = self.struct_ctypes[tag].1.clone();
        let mut writes = BTreeSet::new();
        let mut cursor = 0;
        let mut parts = Vec::new();
        for element in elems {
            let value = if let Expr::Designated(name, value, line) = element {
                let Some(index) = fields.iter().position(|(field, _)| safe_ident(field) == safe_ident(name)) else {
                    self.em.diag("M_C_INIT", *line, format!("unknown field `{name}` on {tag}"));
                    continue;
                };
                cursor = index;
                value.as_ref()
            } else {
                element
            };
            let Some((raw_name, fty)) = fields.get(cursor) else {
                self.em.diag("M_C_INIT", value.line(), format!("excess initializer on {tag}"));
                continue;
            };
            let name = safe_ident(raw_name);
            if !writes.insert(cursor) {
                self.em.diag("M_C_INIT", value.line(), format!("overlapping initializer for `{name}`"));
            }
            parts.push(format!("{name}: {}", self.render_init_value(value, fty)));
            cursor += 1;
        }
        // C initializes any omitted fields as if they had static storage.
        for (index, (raw_name, fty)) in fields.iter().enumerate() {
            if !writes.contains(&index) {
                let name = safe_ident(raw_name);
                let ty = self.storage_type(fty);
                if !is_int_type(&ty) && !matches!(ty.as_str(), "bool" | "f32" | "f64") {
                    self.em.diag("M_C_INIT", elems.first().map_or(1, Expr::line),
                        format!("verify zero initialization for `{name}`"));
                }
                parts.push(format!("{name}: {}", self.zero(fty, &mut BTreeSet::new())));
            }
        }
        format!("{tag} {{ {} }}", parts.join(", "))
    }

    fn render_init_value(&mut self, value: &Expr, fty: &CType) -> String {
        if let Expr::InitList(elems, _) = value {
            if let Some((elem_ty, dims)) = self.array_dims_eval(fty) {
                let n = dims[0];
                let mut sub_ty = elem_ty;
                if dims.len() > 1 {
                    sub_ty.array_dims = dims[1..].iter().map(|d| Some(d.to_string())).collect();
                }
                let mut parts: Vec<String> = elems
                    .iter()
                    .map(|e| self.render_init_value(e, &sub_ty))
                    .collect();
                if parts.len() == 1 && n > 1 && matches!(elems.first(), Some(Expr::Int(s, _)) if s == "0") {
                    return format!("[{}; {n}]", parts[0]);
                }
                if parts.len() > n {
                    self.em.diag("M_C_INIT", value.line(), "too many array initializer elements");
                }
                while parts.len() < n {
                    parts.push(self.zero(&sub_ty, &mut BTreeSet::new()));
                }
                return format!("[{}]", parts.join(", "));
            }
            if fty.ptr_depth == 0 {
                if let Some(sub_tag) = self.record(fty) {
                    return self.record_initializer(&sub_tag, elems);
                }
            }
        }
        let ty = self.storage_type(fty);
        self.render_expr(value, Some(&ty))
    }

    fn emit_item(&mut self, item: &Item) {
        match item {
            Item::Struct {
                is_union,
                name,
                fields,
                line,
            } => {
                self.em.flush_comments_before(*line);
                if *is_union {
                    self.em.diag(
                        "M_C_UNION",
                        *line,
                        format!("C union `{name}` requires tagged enum or trusted layout review"),
                    );
                    self.em.emit_obligation(
                        "c",
                        "provenance",
                        *line,
                        &format!("union {name}"),
                        "Verify active union member discipline and byte layout.",
                    );
                }
                let sname = if name.is_empty() {
                    format!("AnonStruct{line}")
                } else {
                    safe_ident(name)
                };
                self.em.writeln("@copy");
                self.em.writeln(&format!("pub struct {sname} {{"));
                self.em.indent += 1;
                for (fname, fty) in fields {
                    self.em
                        .writeln(&format!("pub {}: {},", safe_ident(fname), self.storage_type(fty)));
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.em.writeln("");
            }
            Item::Enum {
                name,
                variants,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let ename = if name.is_empty() {
                    format!("AnonEnum{line}")
                } else {
                    safe_ident(name)
                };
                // Emit integer constants matching C enum semantics (usable in arithmetic/switch).
                self.em.writeln(&format!("// C enum {ename}"));
                let mut next_val: i64 = 0;
                for (vname, val_expr) in variants {
                    if let Some(e) = val_expr {
                        if let Some(v) = eval_simple_int_with(e, &self.enum_consts) {
                            next_val = v;
                        }
                    }
                    self.enum_consts.insert(vname.clone(), next_val);
                    if let Ok(n) = usize::try_from(next_val) {
                        self.define_ints.insert(vname.clone(), n);
                    }
                    let lit = if next_val < 0 {
                        format!("({next_val}i32)")
                    } else {
                        format!("{next_val}i32")
                    };
                    self.em
                        .writeln(&format!("pub const {}: i32 = {lit}", safe_ident(vname)));
                    next_val += 1;
                }
                self.em.writeln("");
            }
            Item::Typedef { name, ty, line } => {
                self.em.flush_comments_before(*line);
                let mapped = map_c_type(ty);
                let sname = safe_ident(name);
                if sname != mapped && mapped != "()" {
                    self.em.writeln(&format!("pub type {sname} = {mapped}"));
                }
            }
            Item::Global {
                name,
                ty,
                init,
                line,
                ..
            } => {
                self.em.flush_comments_before(*line);
                if let Some(state) = self.state.globals.get(name) {
                    let slot = state.slot.clone();
                    let tag = state.record.clone();
                    let init = self.record_initializer(&tag, &state.fields.clone());
                    self.em.writeln(&format!("pub type {slot}_type = {tag}"));
                    self.em.writeln(&format!("pub fn {slot}_init() -> {tag} {{ {init} }}"));
                    return;
                }
                let mapped = map_c_type(ty);
                let sname = safe_ident(name);
                let identity_only = self.state.opaque_addresses && self.state.address_only.contains(name);
                if !ty.is_const && !identity_only {
                    self.em.diag(
                        "M_C_MUT_GLOBAL",
                        *line,
                        format!("mutable C global `{name}` requires explicit state passing"),
                    );
                }
                let val = init
                    .as_ref()
                    .map(|e| self.render_expr(e, Some(&mapped)))
                    .unwrap_or_else(|| default_value_for(&mapped));
                self.em.writeln(&format!("pub const {sname}: {mapped} = {val}"));
                self.em.writeln("");
            }
            Item::Fn(f) => {
                let Some(body) = &f.body else {
                    // Skip forward declarations without penalizing clean function counts.
                    return;
                };
                self.em.flush_comments_before(f.line);
                self.emit_fn(f, body);
            }
        }
    }

    fn emit_fn(&mut self, f: &FnDecl, body: &[Stmt]) {
        let fname = safe_ident(&f.name);
        let is_test = (self.in_test_file || fname.starts_with("test_"))
            && f.params.is_empty()
            && matches!(f.ret_ty.base.as_str(), "void" | "int");
        self.em.enter_fn(fname.clone());

        if f.is_variadic {
            self.em
                .diag("M_C_VARIADIC", f.line, format!("variadic C function `{fname}` requires explicit slice params"));
        }
        if self.is_union_ctype(&f.ret_ty) {
            self.flag_union_use(
                f.line,
                format!("function `{fname}` returns union-backed type `{}`", f.ret_ty.base),
            );
        }

        let mut scope = BTreeMap::new();
        let mut cscope = BTreeMap::new();
        let prev_param_arrays = std::mem::take(&mut self.cparam_arrays);
        let mut params_out = Vec::new();
        let mut shadow_mut_params: Vec<(String, String)> = Vec::new();
        let mut mut_written = BTreeSet::new();
        collect_written_locals(body, &mut mut_written);

        let process = process::has_argv(f);
        let executable = process || (f.name == "main" && f.params.is_empty() && f.ret_ty.base == "int");
        let caps = self.state.effects.get(&f.name).cloned().unwrap_or_default();
        self.opaque_ids.clear();
        if process {
            self.argv = Some(f.params[1].name.clone());
            params_out.push("c_args: [String]".to_owned());
            if self.state.opaque_addresses && !self.state.addresses.is_empty() {
                for (i, name) in self.state.addresses.iter().enumerate() {
                    self.opaque_ids.insert(name.clone(), (i + 1) * 16);
                }
                params_out.push("c_address_base: u64".to_owned());
                self.em.writeln("// Address casts are process-local identity tokens, never raw pointers.");
            }
        }
        self.em.capabilities.extend(caps.iter().cloned());
        for (i, p) in f.params.iter().enumerate() {
            let pname = if p.name.is_empty() {
                format!("arg{i}")
            } else {
                safe_ident(&p.name)
            };
            if process {
                scope.insert(pname, if i == 0 { "i32" } else { "usize" }.into());
                cscope.insert(p.name.clone(), p.ty.clone());
                continue;
            }
            let param_ty = self.fn_param_types[&fname].get(i).unwrap_or(&p.ty).clone();
            let record = self.borrowed_record(&param_ty);
            let ty = record.clone().unwrap_or_else(|| map_c_type(&p.ty));
            if self.is_union_ctype(&p.ty) {
                self.flag_union_use(
                    f.line,
                    format!("parameter `{pname}` uses union-backed type `{}`", p.ty.base),
                );
            }
            // Pointer/array parameters written inside the body become `mut` slice params;
            // scalar parameters are pass-by-value in C, so shadow them with `let mut` locally.
            let is_slice_ptr = p.ty.ptr_depth > 0 || !p.ty.array_dims.is_empty();
            let is_safe_fn_ptr = self.safe_fn_sig(&p.ty).is_some();
            if p.ty.ptr_depth > 1
                || (p.ty.ptr_depth == 1 && p.ty.base == "void")
                || (p.ty.base == "fn_ptr" && !is_safe_fn_ptr)
            {
                self.em.diag(
                    "M_C_RAW_PTR",
                    f.line,
                    format!("parameter `{pname}` uses unsupported C pointer type `{}`", p.ty.base),
                );
                self.em.emit_obligation(
                    "c",
                    "ffi_boundary",
                    f.line,
                    &format!("{} {}", p.ty.base, pname),
                    "Validate pointer provenance, bounds, and aliasing at the boundary.",
                );
            }
            let pmut = is_slice_ptr && !p.ty.is_const && (record.is_some() || mut_written.contains(&pname));
            if !is_slice_ptr && mut_written.contains(&pname) {
                shadow_mut_params.push((pname.clone(), ty.clone()));
            }
            scope.insert(pname.clone(), ty.clone());
            // Keep the source declaration intact for LP64 sizeof(pointer).
            if !p.ty.array_dims.is_empty() {
                self.cparam_arrays.insert(p.name.clone());
            }
            cscope.insert(p.name.clone(), p.ty.clone());
            let kw = if pmut { "mut " } else { "" };
            params_out.push(format!("{kw}{pname}: {ty}"));
        }

        let slots = self.state.functions.get(&f.name).cloned().unwrap_or_default();
        let entry = is_test || f.name == "main";
        if !entry {
            for slot in &slots {
                params_out.push(format!("mut {slot}: {slot}_type"));
            }
        }
        let ret_ty = map_c_type(&f.ret_ty);
        let prev_ret = std::mem::replace(&mut self.cur_ret_ty, ret_ty.clone());
        let vis = if f.is_static { "" } else { "pub " };
        let ret_clause = if ret_ty == "()" {
            String::new()
        } else {
            format!(" -> {ret_ty}")
        };
        if is_test {
            self.em.writeln(&format!("test \"{fname}\" {{"));
        } else {
            let name = if executable { "c_entry" } else { &fname };
            self.em.writeln(&format!(
                "{vis}fn {name}({}){ret_clause}{} {{",
                params_out.join(", "), effects(&caps)
            ));
        }
        self.em.indent += 1;
        if process {
            let count = safe_ident(&f.params[0].name);
            let cursor = safe_ident(&f.params[1].name);
            self.em.writeln(&format!("let mut {count} = c_args.len().to_i32()"));
            self.em.writeln(&format!("let mut {cursor} = 0usize"));
        }
        if entry {
            for slot in slots {
                self.em.writeln(&format!("let mut {slot}: {slot}_type = {slot}_init()"));
            }
        }
        self.local_types.push(scope);
        self.local_constants.push(BTreeMap::new());
        self.local_ctypes.push(cscope);
        for (sp, st) in shadow_mut_params {
            self.em.writeln(&format!("let mut {sp}: {st} = {sp}"));
        }
        for st in body {
            if is_test && matches!(st, Stmt::Return(Some(_), _)) {
                continue;
            }
            self.emit_stmt(st);
        }
        if executable && ret_ty == "i32" && !matches!(body.last(), Some(Stmt::Return(..))) {
            self.em.writeln("0i32");
        }
        self.local_constants.pop();
        self.local_ctypes.pop();
        self.local_types.pop();
        self.cparam_arrays = prev_param_arrays;
        self.cur_ret_ty = prev_ret;
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln("");
        if executable {
            self.emit_process(process, caps);
            self.argv = None;
            self.opaque_ids.clear();
        }
        self.em.exit_fn(f.line, is_test);
    }

    fn bind_local(&mut self, name: &str, ty: String) {
        if let Some(scope) = self.local_types.last_mut() {
            scope.insert(name.to_owned(), ty);
        }
    }

    fn lookup_type(&self, name: &str) -> Option<String> {
        for scope in self.local_types.iter().rev() {
            if let Some(ty) = scope.get(name) {
                return Some(ty.clone());
            }
        }
        None
    }

    fn emit_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Empty(_) => {}
            Stmt::Declarations(decls) => {
                for decl in decls { self.emit_stmt(decl); }
            }
            Stmt::Enum(variants, line) => {
                let mut next = Some(0i64);
                for (name, expr) in variants {
                    let Some(value) = expr.as_ref().map(eval_simple_int).unwrap_or(next) else {
                        self.em.diag("M_C_ENUM", *line, format!("unresolved enumerator {name}"));
                        next = None;
                        continue;
                    };
                    let id = safe_ident(name);
                    self.bind_local(&id, "i32".into());
                    self.em.writeln(&format!("let {id}: i32 = {value}i32"));
                    if let (Some(scope), Ok(size)) = (self.local_constants.last_mut(), usize::try_from(value)) {
                        scope.insert(name.clone(), size);
                    }
                    next = value.checked_add(1);
                }
            }
            Stmt::VarDecl {
                is_static,
                ty,
                name,
                init,
                line,
            } => {
                self.em.flush_comments_before(*line);
                if *is_static && !ty.is_const {
                    self.em.diag(
                        "M_C_MUT_GLOBAL",
                        *line,
                        format!("mutable static C local `{name}` requires explicit state passing"),
                    );
                }
                let sname = safe_ident(name);
                let mut concrete = ty.clone();
                if concrete.array_dims == [None] {
                    if let Some(Expr::InitList(elems, _)) = init {
                        concrete.array_dims[0] = Some(elems.len().to_string());
                    }
                }
                let ty = &concrete;
                let sty = self.storage_type(ty);
                if !ty.array_dims.is_empty() && self.array_dims_eval(ty).is_none() {
                    self.em.diag("M_C_ARRAY", *line, format!("unresolved dimensions of {name}"));
                }
                if self.is_union_ctype(ty) {
                    self.flag_union_use(
                        *line,
                        format!("local `{name}` uses union-backed type `{}`", ty.base),
                    );
                }
                if ty.ptr_depth > 0 && ty.array_dims.is_empty() && !matches!(sty.as_str(), "str") {
                    self.em.diag(
                        "M_C_RAW_PTR",
                        *line,
                        format!("local pointer `{name}` requires ownership/slice conversion"),
                    );
                }
                let init_s = match init {
                    Some(init_expr @ Expr::InitList(elems, _)) if !ty.array_dims.is_empty() => {
                        if let Some((_, dims)) = self.array_dims_eval(ty) {
                            if dims.len() == 1 {
                                let n = dims[0];
                                let mut base = ty.clone();
                                base.array_dims.clear();
                                let ety = map_c_type(&base);
                                let parts: Vec<String> = elems
                                    .iter()
                                    .map(|e| self.render_expr(e, Some(&ety)))
                                    .collect();
                                if parts.len() < n {
                                    let zero = self.zero(ty, &mut BTreeSet::new());
                                    self.bind_local(&sname, sty.clone());
                                    if let Some(cs) = self.local_ctypes.last_mut() {
                                        cs.insert(name.clone(), ty.clone());
                                    }
                                    self.em.writeln(&format!("let mut {sname}: {sty} = {zero}"));
                                    for (i, value) in parts.iter().enumerate() {
                                        self.em.writeln(&format!("{sname}[{i}usize] = {value}"));
                                    }
                                    return;
                                }
                                if parts.len() > n {
                                    self.em.diag("M_C_INIT", *line, "too many array initializer elements");
                                }
                                format!("[{}]", parts.join(", "))
                            } else {
                                self.render_init_value(init_expr, ty)
                            }
                        } else {
                            let parts: Vec<String> = elems.iter().map(|e| self.render_expr(e, None)).collect();
                            format!("[{}]", parts.join(", "))
                        }
                    }
                    Some(Expr::InitList(elems, _)) if self.record(ty).is_some() => {
                        let sty = self.record(ty).expect("checked record");
                        self.record_initializer(&sty, elems)
                    }
                    Some(e) => self.render_expr(e, Some(&sty)),
                    None => self.zero(ty, &mut BTreeSet::new()),
                };
                self.bind_local(&sname, sty.clone());
                if let Some(cs) = self.local_ctypes.last_mut() {
                    cs.insert(name.clone(), ty.clone());
                }
                let kw = if *is_static && ty.is_const { "let" } else { "let mut" };
                self.em.writeln(&format!("{kw} {sname}: {sty} = {init_s}"));
            }
            Stmt::Block(stmts, _) => {
                self.em.writeln("{");
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                self.local_constants.push(BTreeMap::new());
                self.local_ctypes.push(BTreeMap::new());
                for s in stmts {
                    self.emit_stmt(s);
                }
                self.local_constants.pop();
                self.local_ctypes.pop();
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::If {
                cond,
                then_s,
                else_s,
                line,
            } => {
                self.em.flush_comments_before(*line);
                let c = self.render_cond(cond);
                self.em.writeln(&format!("if {c} {{"));
                self.em.indent += 1;
                self.emit_stmt_as_block(then_s);
                self.em.indent -= 1;
                if let Some(el) = else_s {
                    self.em.writeln("} else {");
                    self.em.indent += 1;
                    self.emit_stmt_as_block(el);
                    self.em.indent -= 1;
                }
                self.em.writeln("}");
            }
            Stmt::While { cond, body, line } => {
                self.em.flush_comments_before(*line);
                let c = self.render_cond(cond);
                self.em.writeln(&format!("while {c} {{"));
                self.em.indent += 1;
                self.for_steps.push(None);
                self.emit_stmt_as_block(body);
                self.for_steps.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::DoWhile { body, cond, line } => {
                self.em.flush_comments_before(*line);
                let c = self.render_cond(cond);
                self.em.writeln("loop {");
                self.em.indent += 1;
                self.for_steps.push(None);
                self.emit_stmt_as_block(body);
                self.for_steps.pop();
                self.em.writeln(&format!("if !({c}) {{ break }}"));
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                line,
            } => {
                self.em.flush_comments_before(*line);
                self.em.writeln("{");
                self.em.indent += 1;
                self.local_types.push(BTreeMap::new());
                self.local_constants.push(BTreeMap::new());
                self.local_ctypes.push(BTreeMap::new());
                if let Some(i_stmt) = init {
                    self.emit_stmt(i_stmt);
                }
                let step_s = step.as_ref().map(|e| self.render_stmt_expr(e));
                if let Some(cond) = cond {
                    let c = self.render_cond(cond);
                    self.em.writeln(&format!("while {c} {{"));
                } else {
                    self.em.writeln("loop {");
                }
                self.em.indent += 1;
                self.for_steps.push(step_s.clone());
                self.emit_stmt_as_block(body);
                self.for_steps.pop();
                if let Some(ss) = step_s {
                    self.em.writeln(&ss);
                }
                self.em.indent -= 1;
                self.em.writeln("}");
                self.local_constants.pop();
                self.local_ctypes.pop();
                self.local_types.pop();
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::Switch { expr, cases, line } => {
                self.em.flush_comments_before(*line);
                let s = self.render_expr(expr, None);
                self.em.writeln(&format!("match {s} {{"));
                self.em.indent += 1;
                let mut has_default = false;
                for (ci, case) in cases.iter().enumerate() {
                    let is_last = ci + 1 == cases.len();
                    if case.falls_through && !is_last {
                        self.em.diag(
                            "M_C_FALLTHROUGH",
                            *line,
                            "C switch case fallthrough requires manual control-flow review",
                        );
                    }
                    let pats: Vec<String> = case
                        .labels
                        .iter()
                        .map(|lbl| match lbl {
                            Some(e) => self.render_expr(e, None),
                            None => {
                                has_default = true;
                                "_".to_owned()
                            }
                        })
                        .collect();
                    let pat_str = if pats.is_empty() {
                        has_default = true;
                        "_".to_owned()
                    } else {
                        pats.join(" | ")
                    };
                    self.em.writeln(&format!("{pat_str} => {{"));
                    self.em.indent += 1;
                    let mut idx = ci;
                    loop {
                        let cur_case = &cases[idx];
                        let mut stopped = false;
                        for cs in &cur_case.body {
                            if matches!(cs, Stmt::Break(_)) {
                                stopped = true;
                                break;
                            }
                            self.emit_stmt(cs);
                            if matches!(cs, Stmt::Return(..) | Stmt::Continue(_) | Stmt::Goto(..)) {
                                stopped = true;
                                break;
                            }
                        }
                        if stopped || !cur_case.falls_through || idx + 1 >= cases.len() {
                            break;
                        }
                        idx += 1;
                    }
                    self.em.indent -= 1;
                    self.em.writeln("},");
                }
                if !has_default {
                    self.em.writeln("_ => {},");
                }
                self.em.indent -= 1;
                self.em.writeln("}");
            }
            Stmt::Return(expr, line) => {
                self.em.flush_comments_before(*line);
                match expr {
                    Some(e) => {
                        let exp = self.cur_ret_ty.clone();
                        let s = self.render_expr(e, Some(&exp));
                        self.em.writeln(&format!("return {s}"));
                    }
                    None => self.em.writeln("return"),
                }
            }
            Stmt::Break(line) => {
                self.em.flush_comments_before(*line);
                self.em.writeln("break");
            }
            Stmt::Continue(line) => {
                self.em.flush_comments_before(*line);
                if let Some(Some(step)) = self.for_steps.last().cloned() {
                    self.em.writeln(&step);
                }
                self.em.writeln("continue");
            }
            Stmt::Goto(lbl, line) => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_C_GOTO", *line, format!("C `goto {lbl}` has no direct Slime equivalent"));
                self.em.writeln(&format!("/* goto {lbl}; */"));
            }
            Stmt::Label(lbl, inner, line) => {
                self.em.flush_comments_before(*line);
                self.em
                    .diag("M_C_LABEL", *line, format!("C label `{lbl}:` requires manual restructuring"));
                self.emit_stmt(inner);
            }
            Stmt::Asm(raw, line) => {
                self.em.flush_comments_before(*line);
                self.em.diag("M_C_INLINE_ASM", *line, "inline C assembly requires manual port");
                self.em.emit_obligation(
                    "c",
                    "inline_asm",
                    *line,
                    raw,
                    "Replace inline assembly with safe Slime or audited foreign call.",
                );
                self.em.writeln(&format!("/* asm: {raw} */"));
            }
            Stmt::Expr(expr, line) => {
                self.em.flush_comments_before(*line);
                let s = self.render_stmt_expr(expr);
                for line in s.lines() {
                    self.em.writeln(line);
                }
            }
        }
    }

    fn emit_stmt_as_block(&mut self, stmt: &Stmt) {
        if let Stmt::Block(stmts, _) = stmt {
            self.local_types.push(BTreeMap::new());
            self.local_constants.push(BTreeMap::new());
            self.local_ctypes.push(BTreeMap::new());
            for s in stmts {
                self.emit_stmt(s);
            }
            self.local_constants.pop();
            self.local_ctypes.pop();
            self.local_types.pop();
        } else {
            self.emit_stmt(stmt);
        }
    }

    fn render_cond(&mut self, expr: &Expr) -> String {
        let ty = self.infer_expr_type(expr);
        let s = self.render_expr(expr, None);
        if ty.as_deref().is_some_and(is_int_type) {
            format!("({s}) != 0{}", ty.unwrap_or_default())
        } else {
            s
        }
    }

    fn render_stmt_expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Postfix("++post", inner, _) | Expr::Unary("++pre", inner, _) => {
                let ty = self.infer_expr_type(inner);
                let s = self.render_expr(inner, None);
                let one = ty.as_deref().filter(|t| is_int_type(t)).map(|t| format!("1{t}")).unwrap_or_else(|| "1".to_owned());
                if ty.as_deref().is_some_and(is_unsigned_type) {
                    format!("{s} = {s}.wrapping_add({one})")
                } else {
                    format!("{s} += {one}")
                }
            }
            Expr::Postfix("--post", inner, _) | Expr::Unary("--pre", inner, _) => {
                let ty = self.infer_expr_type(inner);
                let s = self.render_expr(inner, None);
                let one = ty.as_deref().filter(|t| is_int_type(t)).map(|t| format!("1{t}")).unwrap_or_else(|| "1".to_owned());
                if ty.as_deref().is_some_and(is_unsigned_type) {
                    format!("{s} = {s}.wrapping_sub({one})")
                } else {
                    format!("{s} -= {one}")
                }
            }
            Expr::Binary(",", lhs, rhs, _) => {
                format!("{}\n{}", self.render_stmt_expr(lhs), self.render_stmt_expr(rhs))
            }
            Expr::Binary(op, lhs, rhs, _)
                if matches!(*op, "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=") =>
            {
                let lt = self.infer_expr_type(lhs);
                let r_exp = if matches!(*op, "<<=" | ">>=") {
                    Some("u32")
                } else {
                    lt.as_deref()
                };
                // Stabilize all nested LHS array indices (e.g. `m[i++][j++] &= 3`) once before RMW.
                let (prefix, l) = if matches!(lhs.as_ref(), Expr::Index(..)) {
                    let mut indices = Vec::new();
                    let mut cur = lhs.as_ref();
                    while let Expr::Index(base, idx, _) = cur {
                        indices.push(idx.as_ref());
                        cur = base.as_ref();
                    }
                    indices.reverse();
                    if !matches!(cur, Expr::Ident(..) | Expr::Member { .. }) {
                        self.em.diag(
                            "M_C_INC_DEC_EXPR",
                            lhs.line(),
                            "compound assignment base expression may be evaluated multiple times",
                        );
                    }
                    let mut pre = String::new();
                    let mut place = self.render_expr(cur, None);
                    for idx in indices {
                        let idx_ty = self.infer_expr_type(idx);
                        let idx_s = self.render_expr(idx, Some("usize"));
                        let idx_expr = if idx_ty.as_deref() == Some("usize") {
                            idx_s
                        } else {
                            format!("({idx_s}).to_usize()")
                        };
                        let itmp = format!("_c_idx_{}", self.tmp_id);
                        self.tmp_id += 1;
                        pre.push_str(&format!("let {itmp}: usize = {idx_expr}\n"));
                        place.push_str(&format!("[{itmp}]"));
                    }
                    (Some(pre), place)
                } else {
                    (None, self.render_expr(lhs, None))
                };
                let r = self.render_expr(rhs, r_exp);
                let body = if lt.as_deref().is_some_and(is_unsigned_type) {
                    match *op {
                        "+=" => format!("{l} = {l}.wrapping_add({r})"),
                        "-=" => format!("{l} = {l}.wrapping_sub({r})"),
                        "*=" => format!("{l} = {l}.wrapping_mul({r})"),
                        "<<=" => format!("{l} = {l}.wrapping_shl({r})"),
                        ">>=" => format!("{l} = {l}.wrapping_shr({r})"),
                        _ if matches!(*op, "&=" | "|=" | "^=" | "/=" | "%=") => {
                            let bin = &op[..1];
                            format!("{l} = {l} {bin} ({r})")
                        }
                        _ => format!("{l} {op} {r}"),
                    }
                } else if matches!(*op, "&=" | "|=" | "^=" | "/=" | "%=") {
                    let bin = &op[..1];
                    format!("{l} = {l} {bin} ({r})")
                } else {
                    format!("{l} {op} {r}")
                };
                match prefix {
                    Some(pre) => format!("{pre}{body}"),
                    None => body,
                }
            }
            Expr::Call(callee, args, line) => {
                if let Expr::Ident(name, _) = callee.as_ref() {
                    if name == "printf" && !self.fn_param_types.contains_key(name) {
                        if let Some(output) = self.printf(args) { return output; }
                    }
                    if name == "puts" && args.len() == 1 && !self.fn_param_types.contains_key(name) {
                        return format!("println({})", self.render_expr(&args[0], Some("str")));
                    }
                    if name == "assert" && args.len() == 1 {
                        return format!("assert {}", self.render_cond(&args[0]));
                    }
                }
                self.render_call(callee, args, *line)
            }
            other => self.render_expr(other, None),
        }
    }

    fn infer_expr_type(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Member { base, field, .. } => {
                let record = match base.as_ref() {
                    Expr::Ident(name, _) => self.record(self.local_ctype(name)?)?,
                    _ => self.infer_expr_type(base)?,
                };
                self.struct_fields.get(&record)?.iter()
                    .find(|(name, _)| *name == safe_ident(field))
                    .map(|(_, ty)| ty.clone())
            }
            Expr::Ident(n, _) => self
                .lookup_type(&safe_ident(n))
                .or_else(|| process::std_const(n).map(|(t, _)| t.to_owned()))
                .or_else(|| self.enum_consts.contains_key(n).then(|| "i32".to_owned())),
            Expr::Int(s, _) => {
                let lower = s.to_ascii_lowercase();
                if lower.ends_with("ull") || lower.ends_with("ul") {
                    Some("u64".to_owned())
                } else if lower.ends_with('u') {
                    Some("u32".to_owned())
                } else if lower.ends_with("ll") || lower.ends_with('l') {
                    Some("i64".to_owned())
                } else {
                    None
                }
            }
            Expr::Float(s, _) => {
                if s.ends_with('f') || s.ends_with('F') {
                    Some("f32".to_owned())
                } else {
                    Some("f64".to_owned())
                }
            }
            Expr::Char(_, _) => Some("u8".to_owned()),
            Expr::Str(_, _) => Some("str".to_owned()),
            Expr::Cast(ty, _, _) => Some(map_c_type(ty)),
            Expr::Index(base, _, _) => self
                .infer_expr_type(base)
                .and_then(|t| {
                    if t == "str" {
                        return Some("u8".to_owned());
                    }
                    let elem = t.strip_prefix('[')?.strip_suffix(']')?;
                    if let Some(pos) = elem.rfind(';') {
                        if elem[pos + 1..].trim().bytes().all(|b| b.is_ascii_digit()) {
                            return Some(elem[..pos].trim().to_owned());
                        }
                    }
                    Some(elem.trim().to_owned())
                }),
            Expr::Call(callee, _, _) => {
                if let Expr::Ident(n, _) = callee.as_ref() {
                    if let Some(sig) = self.local_ctype(n).and_then(|t| self.safe_fn_sig(t)) {
                        return Some(map_c_type(&sig.0));
                    }
                    self.fn_ret_types
                        .get(&safe_ident(n))
                        .cloned()
                        .or_else(|| process::std_fn_ret_type(n).map(str::to_owned))
                } else {
                    None
                }
            }
            Expr::Binary(op, lhs, rhs, _) => {
                if matches!(*op, "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") {
                    Some("bool".to_owned())
                } else {
                    let lt = self.infer_expr_type(lhs);
                    let rt = self.infer_expr_type(rhs);
                    if matches!(*op, "<<" | ">>" | "=") {
                        lt
                    } else if matches!(lt.as_deref(), Some("u8" | "i8" | "u16" | "i16")) {
                        Some("i32".into())
                    } else if matches!((lt.as_deref(), rt.as_deref()), (Some("u32"), Some("u64"))) {
                        rt
                    } else {
                        lt.or(rt)
                    }
                }
            }
            Expr::Unary("!", _, _) => Some("bool".to_owned()),
            Expr::Unary("-" | "~", inner, _) => self.infer_expr_type(inner),
            _ => None,
        }
    }

    fn render_expr(&mut self, expr: &Expr, expected_ty: Option<&str>) -> String {
        // C computes the full expression in its operand width before the
        // assignment, return, or argument conversion takes place.
        if let Some(dest) = expected_ty.filter(|ty| is_int_type(ty)) {
            if let Some(src) = self.infer_expr_type(expr).as_deref().filter(|ty| is_int_type(ty)) {
                if src != dest {
                    let value = self.render_value(expr, Some(src));
                    return format!("({value}).wrapping_to_{dest}()");
                }
            }
        }
        self.render_value(expr, expected_ty)
    }

    fn render_value(&mut self, expr: &Expr, expected_ty: Option<&str>) -> String {
        match expr {
            Expr::Designated(name, value, line) => {
                self.em.diag("M_C_INIT", *line, format!("unresolved field designator `{name}`"));
                self.render_expr(value, expected_ty)
            }
            Expr::Int(raw, _) => {
                let lower = raw.to_ascii_lowercase();
                let digits = raw.trim_end_matches(['u', 'U', 'l', 'L']).replace('\'', "");
                let suf = if lower.ends_with("ull") || lower.ends_with("ul") {
                    "u64"
                } else if lower.ends_with('u') {
                    "u32"
                } else if lower.ends_with("ll") || lower.ends_with('l') {
                    "i64"
                } else {
                    expected_ty.filter(|t| is_int_type(t)).unwrap_or_default()
                };
                format!("{digits}{suf}")
            }
            Expr::Float(raw, _) => {
                let clean = raw.trim_end_matches(['f', 'F', 'l', 'L']);
                let suf = if raw.ends_with('f') || raw.ends_with('F') {
                    "f32"
                } else {
                    "f64"
                };
                format!("{clean}{suf}")
            }
            Expr::Str(s, _) => escape_slime_string(s),
            Expr::Char(c, _) => c_char_to_u8(c),
            Expr::Ident(n, line) => match n.as_str() {
                "NULL" => "0".to_owned(),
                "true" | "false" => n.clone(),
                other => {
                    if let Some(state) = self.state.globals.get(other) {
                        return state.slot.clone();
                    }
                    let s = safe_ident(other);
                    if self.lookup_type(&s).is_none() && !self.global_ctypes.contains_key(&s) {
                        if let Some((_, lit)) = process::std_const(other) {
                            return lit.to_owned();
                        }
                    }
                    if self.record_ref(expr).is_some() {
                        self.em.diag("M_C_RAW_PTR", *line, "struct pointer escapes its single-object borrow");
                    }
                    if self.fn_ret_types.contains_key(&s) && self.lookup_type(&s).is_none() {
                        self.referenced.insert(s.clone());
                    }
                    if self.union_globals.contains(&s) && self.lookup_type(&s).is_none() {
                        self.flag_union_use(*line, format!("accesses union-backed global `{other}`"));
                    }
                    s
                }
            },
            Expr::InitList(elems, _) => {
                let parts: Vec<String> = elems.iter().map(|e| self.render_expr(e, None)).collect();
                format!("[{}]", parts.join(", "))
            }
            Expr::Cast(ty, inner, line) => {
                if self.is_union_ctype(ty) {
                    self.flag_union_use(*line, format!("cast to union-backed type `{}`", ty.base));
                }
                if let Expr::InitList(elems, _) = inner.as_ref() {
                    if let Some(tag) = self.record(ty) {
                        return self.record_initializer(&tag, elems);
                    }
                    if ty.ptr_depth == 0 && !ty.array_dims.is_empty() {
                        return self.render_init_value(inner, ty);
                    }
                }
                let dst = map_c_type(ty);
                if self.numeric_argument && matches!(ty.base.as_str(), "intptr_t" | "uintptr_t") {
                    if let Expr::Unary("&", addr, _) = inner.as_ref() {
                        if let Expr::Ident(name, _) = addr.as_ref() {
                            let known = self.local_ctype(name).is_some()
                                || self.global_ctypes.contains_key(&safe_ident(name))
                                || self.fn_ret_types.contains_key(&safe_ident(name))
                                || name == "printf";
                            if let Some(offset) = self.opaque_ids.get(name).filter(|_| known) {
                                return format!("c_address_base.wrapping_add({offset}u64).wrapping_to_{dst}()");
                            }
                        }
                    }
                }
                let src_ty = self.infer_expr_type(inner);
                let s = self.render_expr(inner, None);
                if src_ty.as_deref() == Some(dst.as_str()) {
                    s
                } else if is_int_type(&dst) && src_ty.as_deref().is_some_and(is_int_type) {
                    format!("({s}).wrapping_to_{dst}()")
                } else if dst == "i32" && matches!(src_ty.as_deref(), Some("f32" | "f64")) {
                    format!("({s}).trunc_i32()")
                } else if dst == "i64" && matches!(src_ty.as_deref(), Some("f32" | "f64")) {
                    format!("({s}).trunc_i64()")
                } else if dst == "u64" && matches!(src_ty.as_deref(), Some("f32" | "f64")) {
                    format!("({s}).to_u64()")
                } else if is_int_type(&dst) && matches!(src_ty.as_deref(), Some("f32" | "f64")) {
                    format!("({s}).trunc_i64().wrapping_to_{dst}()")
                } else if is_int_type(&dst) || matches!(dst.as_str(), "f32" | "f64") {
                    format!("({s}).to_{dst}()")
                } else {
                    s
                }
            }
            Expr::Sizeof(what, line) => {
                if let Some(bytes) = self.eval_sizeof(what) {
                    format!("{bytes}usize /* sizeof{what} */")
                } else {
                    self.em
                        .diag("M_C_SIZEOF", *line, format!("verify `sizeof{what}` layout conversion"));
                    format!("0usize /* sizeof{what} */")
                }
            }
            Expr::Unary(op, inner, line) => match *op {
                "*" => {
                    self.em
                        .diag("M_C_RAW_PTR", *line, "pointer dereference requires slice/ref migration");
                    self.em.uses_trusted = true;
                    format!("(*{})", self.render_expr(inner, None))
                }
                "&" => {
                    self.em
                        .diag("M_C_ADDR_OF", *line, "address-of `&` requires explicit `mut` parameter or slice");
                    self.render_expr(inner, None)
                }
                "-" if matches!(self.infer_expr_type(inner).as_deref(), Some("u32" | "u64")) => {
                    let ty = self.infer_expr_type(inner).expect("unsigned operand");
                    format!("0{ty}.wrapping_sub({})", self.render_expr(inner, Some(&ty)))
                }
                "-" if matches!(inner.as_ref(), Expr::Binary(..)) => {
                    format!("-({})", self.render_expr(inner, expected_ty))
                }
                "-" => format!("-{}", self.render_expr(inner, expected_ty)),
                "+" => self.render_expr(inner, expected_ty),
                "!" => format!("!({})", self.render_cond(inner)),
                "~" => format!("~({})", self.render_expr(inner, expected_ty)),
                _ => self.render_stmt_expr(expr),
            },
            Expr::Postfix(op, inner, line) => {
                if let Expr::Ident(name, _) = inner.as_ref() {
                    if let Some(ty) = self.lookup_type(&safe_ident(name)) {
                        if is_int_type(&ty) {
                            let s = safe_ident(name);
                            let tmp = format!("_c_post_{}", self.tmp_id);
                            self.tmp_id += 1;
                            let step = if *op == "++post" {
                                if is_unsigned_type(&ty) {
                                    format!("{s} = {s}.wrapping_add(1{ty})")
                                } else {
                                    format!("{s} += 1{ty}")
                                }
                            } else if is_unsigned_type(&ty) {
                                format!("{s} = {s}.wrapping_sub(1{ty})")
                            } else {
                                format!("{s} -= 1{ty}")
                            };
                            return format!("{{ let {tmp} = {s}; {step}; {tmp} }}");
                        }
                    }
                }
                self.em
                    .diag("M_C_INC_DEC_EXPR", *line, format!("postfix `{op}` used in expression context"));
                self.render_expr(inner, expected_ty)
            }
            Expr::Binary(op, lhs, rhs, line) => self.render_binary(op, lhs, rhs, expected_ty, *line),
            Expr::Ternary(cond, t, f, _) => {
                let c = self.render_cond(cond);
                let ts = self.render_expr(t, expected_ty);
                let fs = self.render_expr(f, expected_ty);
                format!("if {c} {{ {ts} }} else {{ {fs} }}")
            }
            Expr::Call(callee, args, line) => self.render_call(callee, args, *line),
            Expr::Index(base, idx, _) => {
                let bty = self.infer_expr_type(base);
                let mut b = self.render_expr(base, None);
                if bty.as_deref() == Some("str") {
                    b.push_str(".as_bytes()");
                }
                let i = self.render_expr(idx, Some("usize"));
                if matches!(base.as_ref(), Expr::Ident(n, _) if self.argv.as_ref() == Some(n)) {
                    return format!("c_args[{b} + {i}].as_str()");
                }
                format!("{b}[{i}]")
            }
            Expr::Member {
                base,
                field,
                is_arrow,
                line,
            } => {
                if *is_arrow {
                    if let Expr::Ident(name, _) = base.as_ref() {
                        if self.record_ref(base).is_some() {
                            return format!("{}.{}", safe_ident(name), safe_ident(field));
                        }
                    }
                    if let Expr::Unary("&", inner, _) = base.as_ref() {
                        if self.value_record_ctype(inner).is_some() {
                            let b = self.render_expr(inner, None);
                            return format!("{b}.{}", safe_ident(field));
                        }
                    }
                    self.em
                        .diag("M_C_ARROW", *line, format!("pointer member `->{field}` requires value/mut param review"));
                }
                let b = self.render_expr(base, None);
                format!("{b}.{}", safe_ident(field))
            }
        }
    }

    fn render_binary(
        &mut self,
        op: &str,
        lhs: &Expr,
        rhs: &Expr,
        expected_ty: Option<&str>,
        _line: usize,
    ) -> String {
        if matches!(op, "&&" | "||") {
            let l = self.render_cond(lhs);
            let r = self.render_cond(rhs);
            return format!("({l}) {op} ({r})");
        }
        let lt = self.infer_expr_type(lhs);
        let rt = self.infer_expr_type(rhs);
        let wide = !matches!(op, "<<" | ">>" | "=")
            && matches!((lt.as_deref(), rt.as_deref()), (Some("u32"), Some("u64")));
        let promote = op != "=" && matches!(lt.as_deref(), Some("u8" | "i8" | "u16" | "i16"));
        let shared = wide.then_some("u64").or(promote.then_some("i32")).or(expected_ty)
            .filter(|t| is_int_type(t) || matches!(*t, "f32" | "f64"))
            .or_else(|| lt.as_deref().filter(|t| is_int_type(t) || matches!(*t, "f32" | "f64")))
            .or_else(|| rt.as_deref().filter(|t| is_int_type(t) || matches!(*t, "f32" | "f64")));

        let l = self.render_expr(lhs, if op == "=" { None } else { shared });
        let r = self.render_expr(rhs, if matches!(op, "<<" | ">>") { Some("u32") } else { shared });
        let is_wrap = shared.is_some_and(is_unsigned_type);
        let l_atom = if matches!(lhs, Expr::Binary(..) | Expr::Unary("~", ..)) {
            format!("({l})")
        } else {
            l
        };
        if is_wrap {
            match op {
                "+" => return format!("{l_atom}.wrapping_add({r})"),
                "-" => return format!("{l_atom}.wrapping_sub({r})"),
                "*" => return format!("{l_atom}.wrapping_mul({r})"),
                "<<" => return format!("{l_atom}.wrapping_shl({r})"),
                ">>" => return format!("{l_atom}.wrapping_shr({r})"),
                _ => {}
            }
        }
        let r_atom = if matches!(rhs, Expr::Binary(..)) {
            format!("({r})")
        } else {
            r
        };
        format!("{l_atom} {op} {r_atom}")
    }

    fn render_call(&mut self, callee: &Expr, args: &[Expr], line: usize) -> String {
        if let Expr::Ident(name, _) = callee {
            if let Some(value) = self.process_call(name, args) { return value; }
            if matches!(name.as_str(), "malloc" | "calloc" | "realloc" | "free" | "memcpy" | "memmove" | "memset") {
                self.em.diag(
                    "M_C_ALLOC",
                    line,
                    format!("C memory intrinsic `{name}` requires Vec/Slice ownership port"),
                );
                self.em.emit_obligation(
                    "c",
                    "provenance",
                    line,
                    name,
                    "Replace raw heap/memory calls with bounds-checked Slime collections.",
                );
            }
            if name == "assert" && args.len() == 1 {
                return format!("assert {}", self.render_cond(&args[0]));
            }
            if name == "printf" || name == "fprintf" {
                self.em
                    .diag("M_C_PRINTF", line, format!("verify `{name}` format string conversion"));
            }
            self.referenced.insert(safe_ident(name));
            let ptypes = self
                .local_ctype(name)
                .and_then(|t| self.safe_fn_sig(t))
                .map(|(_, ps)| ps)
                .or_else(|| self.fn_param_types.get(&safe_ident(name)).cloned())
                .unwrap_or_default();
            let mut borrows = BTreeMap::new();
            let mut rendered: Vec<String> = args
                .iter()
                .enumerate()
                .map(|(i, a)| {
                    if let Some(p) = ptypes.get(i) {
                        if !p.array_dims.is_empty() && p.ptr_depth == 1 {
                            if let Expr::Binary("+", base, off, _) = a {
                                if self.infer_expr_type(base).as_deref().is_some_and(|t| t.starts_with('[')) {
                                    let b = self.render_expr(base, None);
                                    let o = self.render_expr(off, Some("usize"));
                                    return format!("{b}[{o}..{b}.len()]");
                                }
                            }
                        }
                    }
                    self.render_argument(a, ptypes.get(i), &mut borrows)
                })
                .collect();
            if let Some(slots) = self.state.functions.get(name) {
                rendered.extend(slots.iter().map(|slot| format!("mut {slot}")));
            }
            return format!("{}({})", safe_ident(name), rendered.join(", "));
        }
        let c = self.render_expr(callee, None);
        let rendered: Vec<String> = args.iter().map(|a| self.render_expr(a, None)).collect();
        format!("{c}({})", rendered.join(", "))
    }

    fn eval_sizeof(&self, raw: &str) -> Option<usize> {
        let mut s = raw.trim();
        while s.starts_with('(') && s.ends_with(')') && parens_wrap_whole(s) {
            s = s[1..s.len() - 1].trim();
        }
        if s.is_empty() {
            return None;
        }
        // Single identifier: check parameter-array decay, local/global variable CType, then enum consts.
        if !s.contains([' ', '*', '[', ']', '(', ')', '.', '-', '>', '"', '\'']) {
            if self.cparam_arrays.contains(s) {
                return Some(8);
            }
            for scope in self.local_ctypes.iter().rev() {
                if let Some(ty) = scope.get(s) {
                    return self.layout_of_ctype(ty, &mut BTreeSet::new()).map(|(sz, _)| sz);
                }
            }
            if let Some(ty) = self.global_ctypes.get(&safe_ident(s)).or_else(|| self.global_ctypes.get(s)) {
                return self.layout_of_ctype(ty, &mut BTreeSet::new()).map(|(sz, _)| sz);
            }
            if self.enum_consts.contains_key(s) {
                return Some(4);
            }
        }
        if let Some(ty) = parse_sizeof_ctype(s) {
            if let Some((sz, _)) = self.layout_of_ctype(&ty, &mut BTreeSet::new()) {
                return Some(sz);
            }
        }
        let expr = super::parse::parse_sizeof_expr(s)?;
        self.sizeof_expr(&expr)
    }

    fn sizeof_expr(&self, expr: &Expr) -> Option<usize> {
        match expr {
            Expr::Str(s, _) => s.len().checked_add(1),
            Expr::Char(..) => Some(4),
            Expr::Int(raw, _) => {
                let lower = raw.to_ascii_lowercase();
                Some(if lower.ends_with("ll") || lower.ends_with('l') { 8 } else { 4 })
            }
            Expr::Float(raw, _) => Some(if raw.ends_with('f') || raw.ends_with('F') { 4 } else { 8 }),
            Expr::Ident(name, _) if self.cparam_arrays.contains(name) => Some(8),
            Expr::Ident(name, _) if self.enum_consts.contains_key(name) && self.local_ctype(name).is_none() => Some(4),
            _ => {
                let ty = self.expr_ctype(expr)?;
                if ty.base == "void" && ty.ptr_depth == 0 {
                    return None;
                }
                self.layout_of_ctype(&ty, &mut BTreeSet::new()).map(|(sz, _)| sz)
            }
        }
    }

    fn expr_ctype(&self, expr: &Expr) -> Option<CType> {
        match expr {
            Expr::Ident(name, _) => {
                if self.cparam_arrays.contains(name) {
                    let mut ty = self.local_ctype(name)?.clone();
                    ty.array_dims.clear();
                    ty.ptr_depth += 1;
                    return Some(ty);
                }
                self.local_ctype(name).cloned()
            }
            Expr::Unary("*", inner, _) => {
                let mut ty = self.expr_ctype(inner)?;
                if !ty.array_dims.is_empty() {
                    ty.array_dims.remove(0);
                    return Some(ty);
                }
                if ty.ptr_depth == 0 {
                    return None;
                }
                ty.ptr_depth -= 1;
                Some(ty)
            }
            Expr::Index(base, _, _) => {
                let mut ty = self.expr_ctype(base)?;
                if !ty.array_dims.is_empty() {
                    ty.array_dims.remove(0);
                    return Some(ty);
                }
                if ty.ptr_depth == 0 {
                    return None;
                }
                ty.ptr_depth -= 1;
                Some(ty)
            }
            Expr::Member { base, field, is_arrow, .. } => {
                let owner = self.expr_ctype(base)?;
                if *is_arrow != (owner.ptr_depth == 1) || !owner.array_dims.is_empty() {
                    return None;
                }
                let tag = self.record(&owner)?;
                let (_, fields) = self.struct_ctypes.get(&tag)?;
                fields.iter().find(|(n, _)| n == field).map(|(_, ty)| ty.clone())
            }
            Expr::Cast(ty, _, _) => Some(ty.clone()),
            _ => None,
        }
    }

    fn value_record_ctype(&self, expr: &Expr) -> Option<CType> {
        let ty = self.expr_ctype(expr)?;
        if ty.ptr_depth == 0 && ty.array_dims.is_empty() && self.record(&ty).is_some() {
            Some(ty)
        } else {
            None
        }
    }

    /// Computes `(size, align)` under LP64 rules; returns `None` for unions,
    /// opaque/incomplete structs, unsized arrays, `long double`, or unknown types.
    fn layout_of_ctype(
        &self,
        ty: &CType,
        visiting: &mut BTreeSet<String>,
    ) -> Option<(usize, usize)> {
        let mut total_elems = 1usize;
        for dim in &ty.array_dims {
            let d = dim.as_deref()?.trim();
            let n = self.dimension(d)?;
            total_elems = total_elems.checked_mul(n)?;
        }
        let elem = if ty.ptr_depth > 0 {
            (8usize, 8usize)
        } else if ty.is_enum {
            (4usize, 4usize)
        } else if self.is_union_ctype(ty) {
            return None;
        } else if let Some(pair) = primitive_lp64_layout(&ty.base, ty.is_unsigned) {
            pair
        } else {
            let key = ctype_base_ident(ty);
            if !visiting.insert(key.clone()) {
                return None;
            }
            let res = if let Some(target) = self.typedef_ctypes.get(&key) {
                self.layout_of_ctype(target, visiting)
            } else if let Some((is_union, fields)) = self.struct_ctypes.get(&key) {
                if *is_union || fields.is_empty() {
                    None
                } else {
                    let mut offset = 0usize;
                    let mut max_align = 1usize;
                    let mut ok = true;
                    for (_, fty) in fields {
                        let Some((fsz, fal)) = self.layout_of_ctype(fty, visiting) else {
                            ok = false;
                            break;
                        };
                        let align = fal.max(1);
                        let rem = offset % align;
                        if rem != 0 {
                            offset = offset.checked_add(align - rem)?;
                        }
                        offset = offset.checked_add(fsz)?;
                        max_align = max_align.max(align);
                    }
                    if ok {
                        let rem = offset % max_align;
                        if rem != 0 {
                            offset = offset.checked_add(max_align - rem)?;
                        }
                        Some((offset, max_align))
                    } else {
                        None
                    }
                }
            } else {
                None
            };
            visiting.remove(&key);
            res?
        };
        if ty.array_dims.is_empty() {
            Some(elem)
        } else {
            Some((elem.0.checked_mul(total_elems)?, elem.1))
        }
    }
}

fn parens_wrap_whole(s: &str) -> bool {
    let mut depth = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 && i + 1 < s.len() {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

fn parse_define_usize(body: &str) -> Option<usize> {
    let s = body.trim().trim_matches('(').trim_matches(')').trim();
    let clean = s.trim_end_matches(['u', 'U', 'l', 'L']);
    if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16).ok()
    } else {
        clean.parse::<usize>().ok()
    }
}

fn primitive_lp64_layout(base: &str, _is_unsigned: bool) -> Option<(usize, usize)> {
    let pair = match base.trim() {
        "bool" | "_Bool" | "char" | "signed char" | "unsigned char" | "int8_t" | "uint8_t" => (1, 1),
        "short" | "short int" | "signed short" | "signed short int" | "unsigned short"
        | "unsigned short int" | "int16_t" | "uint16_t" => (2, 2),
        "int" | "signed" | "signed int" | "unsigned" | "unsigned int" | "int32_t" | "uint32_t"
        | "float" => (4, 4),
        "long" | "long int" | "signed long" | "unsigned long" | "unsigned long int"
        | "long long" | "long long int" | "signed long long" | "unsigned long long"
        | "unsigned long long int" | "int64_t" | "uint64_t" | "double" | "size_t" | "ssize_t"
        | "ptrdiff_t" | "uintptr_t" | "intptr_t" => (8, 8),
        _ => return None,
    };
    Some(pair)
}

fn parse_sizeof_ctype(raw: &str) -> Option<CType> {
    let mut s = raw.trim();
    let mut array_dims = Vec::new();
    while s.ends_with(']') {
        let open = s.rfind('[')?;
        let dim = s[open + 1..s.len() - 1].trim();
        array_dims.push(if dim.is_empty() { None } else { Some(dim.to_owned()) });
        s = s[..open].trim_end();
    }
    array_dims.reverse();
    let mut ptr_depth = 0usize;
    while s.ends_with('*') {
        ptr_depth += 1;
        s = s[..s.len() - 1].trim_end();
    }
    let mut tokens: Vec<&str> = s
        .split_whitespace()
        .filter(|t| !matches!(*t, "const" | "volatile" | "restrict"))
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut is_struct = false;
    let mut is_enum = false;
    let mut is_union = false;
    match tokens[0] {
        "struct" => {
            is_struct = true;
            tokens.remove(0);
        }
        "enum" => {
            is_enum = true;
            tokens.remove(0);
        }
        "union" => {
            is_union = true;
            tokens.remove(0);
        }
        _ => {}
    }
    if tokens.is_empty() {
        return None;
    }
    let base = tokens.join(" ");
    Some(CType {
        is_unsigned: tokens.contains(&"unsigned"),
        base,
        ptr_depth,
        is_const: false,
        array_dims,
        is_struct,
        is_enum,
        is_union,
        fn_sig: None,
    })
}

fn c_char_to_u8(raw: &str) -> String {
    let val: u8 = match raw {
        "\\n" => b'\n',
        "\\r" => b'\r',
        "\\t" => b'\t',
        "\\0" => 0,
        "\\\\" => b'\\',
        "\\'" => b'\'',
        "\\\"" => b'"',
        s if s.starts_with("\\x") && s.len() > 2 => {
            u8::from_str_radix(&s[2..], 16).unwrap_or(0)
        }
        s if s.starts_with('\\') && s.len() > 1 && s[1..].bytes().all(|b| matches!(b, b'0'..=b'7')) => {
            u8::from_str_radix(&s[1..], 8).unwrap_or(0)
        }
        s if s.len() == 1 => s.as_bytes()[0],
        _ => return "0u8".to_owned(),
    };
    format!("{val}u8")
}

fn default_value_for(ty: &str) -> String {
    match ty {
        "bool" => "false".to_owned(),
        "f32" => "0.0f32".to_owned(),
        "f64" => "0.0f64".to_owned(),
        "str" => "\"\"".to_owned(),
        t if is_int_type(t) => format!("0{t}"),
        t if t.starts_with('[') => "[]".to_owned(),
        _ => "0".to_owned(),
    }
}

fn eval_simple_int(expr: &Expr) -> Option<i64> {
    eval_simple_int_with(expr, &BTreeMap::new())
}

fn eval_simple_int_with(expr: &Expr, consts: &BTreeMap<String, i64>) -> Option<i64> {
    match expr {
        Expr::Ident(name, _) => consts.get(name).copied(),
        Expr::Int(s, _) => {
            let clean = s.trim_end_matches(['u', 'U', 'l', 'L']);
            if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
                i64::from_str_radix(hex, 16).ok()
            } else {
                clean.parse::<i64>().ok()
            }
        }
        Expr::Unary("-", inner, _) => eval_simple_int_with(inner, consts)?.checked_neg(),
        Expr::Unary("~", inner, _) => Some(!eval_simple_int_with(inner, consts)?),
        Expr::Binary("<<", l, r, _) => {
            let shift = u32::try_from(eval_simple_int_with(r, consts)?).ok()?;
            eval_simple_int_with(l, consts)?.checked_shl(shift)
        }
        Expr::Binary(">>", l, r, _) => {
            let shift = u32::try_from(eval_simple_int_with(r, consts)?).ok()?;
            eval_simple_int_with(l, consts)?.checked_shr(shift)
        }
        Expr::Binary("+", l, r, _) => eval_simple_int_with(l, consts)?.checked_add(eval_simple_int_with(r, consts)?),
        Expr::Binary("-", l, r, _) => eval_simple_int_with(l, consts)?.checked_sub(eval_simple_int_with(r, consts)?),
        Expr::Binary("*", l, r, _) => eval_simple_int_with(l, consts)?.checked_mul(eval_simple_int_with(r, consts)?),
        Expr::Binary("/", l, r, _) => eval_simple_int_with(l, consts)?.checked_div(eval_simple_int_with(r, consts)?),
        Expr::Binary("|", l, r, _) => Some(eval_simple_int_with(l, consts)? | eval_simple_int_with(r, consts)?),
        Expr::Binary("&", l, r, _) => Some(eval_simple_int_with(l, consts)? & eval_simple_int_with(r, consts)?),
        Expr::Binary("^", l, r, _) => Some(eval_simple_int_with(l, consts)? ^ eval_simple_int_with(r, consts)?),
        _ => None,
    }
}

fn collect_written_locals(stmts: &[Stmt], out: &mut BTreeSet<String>) {
    for st in stmts {
        match st {
            Stmt::Block(ss, _) | Stmt::Declarations(ss) => collect_written_locals(ss, out),
            Stmt::If { then_s, else_s, .. } => {
                collect_written_locals(std::slice::from_ref(then_s.as_ref()), out);
                if let Some(el) = else_s {
                    collect_written_locals(std::slice::from_ref(el.as_ref()), out);
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } => {
                collect_written_locals(std::slice::from_ref(body.as_ref()), out);
            }
            Stmt::For { init, step, body, .. } => {
                if let Some(i) = init {
                    collect_written_locals(std::slice::from_ref(i.as_ref()), out);
                }
                if let Some(e) = step {
                    collect_written_expr(e, out);
                }
                collect_written_locals(std::slice::from_ref(body.as_ref()), out);
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    collect_written_locals(&c.body, out);
                }
            }
            Stmt::Expr(e, _) => collect_written_expr(e, out),
            _ => {}
        }
    }
}

fn collect_written_expr(expr: &Expr, out: &mut BTreeSet<String>) {
    match expr {
        Expr::Binary(op, lhs, rhs, _)
            if matches!(
                *op,
                "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>="
            ) =>
        {
            if let Some(root) = expr_root_ident(lhs) {
                out.insert(safe_ident(&root));
            }
            collect_written_expr(rhs, out);
        }
        Expr::Unary("++pre" | "--pre", inner, _) | Expr::Postfix("++post" | "--post", inner, _) => {
            if let Some(root) = expr_root_ident(inner) {
                out.insert(safe_ident(&root));
            }
        }
        Expr::Binary(_, l, r, _) => {
            collect_written_expr(l, out);
            collect_written_expr(r, out);
        }
        _ => {}
    }
}

fn expr_root_ident(e: &Expr) -> Option<String> {
    match e {
        Expr::Ident(s, _) => Some(s.clone()),
        Expr::Index(b, _, _) | Expr::Member { base: b, .. } => expr_root_ident(b),
        _ => None,
    }
}
