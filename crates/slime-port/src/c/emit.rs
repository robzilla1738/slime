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
    /// Union tag names, typedef aliases, and structs containing untagged unions transitively.
    union_types: BTreeSet<String>,
    /// Unions that appear solely inside tagged structs (with a scalar/enum/fn_ptr tag) and never standalone.
    tagged_union_types: BTreeSet<String>,
    /// Global variable names whose type touches an untagged union.
    union_globals: BTreeSet<String>,
    /// Function parameters lowered from single-scalar `T *` to `mut T` / `T` borrows.
    scalar_borrow_params: BTreeSet<String>,
    /// Function parameter names that are single-object scalar borrows across known functions.
    fn_scalar_borrows: BTreeMap<String, BTreeSet<usize>>,
    /// Function parameter indices that take mutable slice/array/struct borrows.
    fn_mut_params: BTreeMap<String, BTreeSet<usize>>,
    /// Function parameters lowered from byte-cast-only `void *` to `[u8]` / `mut [u8]`.
    byte_void_params: BTreeSet<String>,
    /// Function parameters lowered from typedef fixed-array pointers `T (*p)` to `[[u8; M]; N]`.
    array_ptr_params: BTreeSet<String>,
    /// Slice parameters lowered with an explicit cursor offset for `p += n` / `p -= n`.
    slice_cursor_params: BTreeMap<String, String>,
    /// Active structured cleanup `goto` label (jumps rewrite to `break` inside `loop { ... break }`).
    active_cleanup_label: Option<String>,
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
        tagged_union_types: BTreeSet::new(),
        union_globals: BTreeSet::new(),
        scalar_borrow_params: BTreeSet::new(),
        fn_scalar_borrows: BTreeMap::new(),
        fn_mut_params: BTreeMap::new(),
        byte_void_params: BTreeSet::new(),
        array_ptr_params: BTreeSet::new(),
        slice_cursor_params: BTreeMap::new(),
        active_cleanup_label: None,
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
                let sname = safe_ident(name);
                // Skip self-typedef forward decls (`typedef struct Foo Foo;`) so they never shadow `struct_ctypes`.
                if !(ty.ptr_depth == 0 && ty.array_dims.is_empty() && ctype_base_ident(ty) == sname) {
                    ctx.typedef_ctypes.insert(sname, ty.clone());
                }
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
                ctx.fn_param_types.insert(fname.clone(), params);
                if let Some(sb) = ctx.state.scalar_borrows.get(&f.name) {
                    ctx.fn_scalar_borrows.insert(fname.clone(), sb.clone());
                }
                if let Some(body) = &f.body {
                    let mut written = BTreeSet::new();
                    collect_written_locals(body, &mut written);
                    let mp: BTreeSet<usize> = f
                        .params
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| {
                            (p.ty.ptr_depth > 0 || !p.ty.array_dims.is_empty())
                                && !p.ty.is_const
                                && written.contains(&safe_ident(&p.name))
                        })
                        .map(|(i, _)| i)
                        .collect();
                    ctx.fn_mut_params.insert(fname, mp);
                }
            }
            _ => {}
        }
    }

    // Classify unions: standalone or untagged unions stay strictly in `union_types`
    // (preserving `M_C_UNION`), while unions embedded strictly inside a struct that
    // carries a discriminant field (`tagged_union_types`) lower as product structs.
    let mut raw_unions: BTreeSet<String> = ctx.union_types.clone();
    let mut ru_changed = true;
    while ru_changed {
        ru_changed = false;
        for item in &unit.items {
            if let Item::Typedef { name, ty, .. } = item {
                if ty.is_union || raw_unions.contains(&ctype_base_ident(ty)) {
                    ru_changed |= raw_unions.insert(safe_ident(name));
                }
            }
        }
    }
    let mut standalone_unions = BTreeSet::new();
    let mark_standalone = |ty: &CType, out: &mut BTreeSet<String>| {
        let id = ctype_base_ident(ty);
        if ty.is_union || raw_unions.contains(&id) {
            out.insert(id);
        }
    };
    let mut in_tagged_struct = BTreeSet::new();
    for item in &unit.items {
        match item {
            Item::Global { ty, .. } => mark_standalone(ty, &mut standalone_unions),
            Item::Fn(f) => {
                mark_standalone(&f.ret_ty, &mut standalone_unions);
                for p in &f.params {
                    mark_standalone(&p.ty, &mut standalone_unions);
                }
                if let Some(body) = &f.body {
                    scan_standalone_unions_stmts(body, &raw_unions, &mut standalone_unions);
                }
            }
            Item::Struct { is_union: false, fields, .. } => {
                let has_tag = fields.len() >= 2
                    && fields.iter().any(|(_, fty)| {
                        fty.ptr_depth == 0
                            && fty.array_dims.is_empty()
                            && !fty.is_union
                            && !raw_unions.contains(&ctype_base_ident(fty))
                            && !ctx.struct_fields.contains_key(&ctype_base_ident(fty))
                    });
                for (_, fty) in fields {
                    let id = ctype_base_ident(fty);
                    if fty.is_union || raw_unions.contains(&id) {
                        if has_tag && fty.ptr_depth == 0 && fty.array_dims.is_empty() {
                            in_tagged_struct.insert(id);
                        } else {
                            standalone_unions.insert(id);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // Propagate standalone taint through typedef chains.
    let mut st_changed = true;
    while st_changed {
        st_changed = false;
        for item in &unit.items {
            if let Item::Typedef { name, ty, .. } = item {
                let sname = safe_ident(name);
                let base = ctype_base_ident(ty);
                if standalone_unions.contains(&base) {
                    st_changed |= standalone_unions.insert(sname);
                } else if standalone_unions.contains(&sname) && raw_unions.contains(&base) {
                    st_changed |= standalone_unions.insert(base);
                }
            }
        }
    }
    for u in in_tagged_struct {
        if !standalone_unions.contains(&u) {
            ctx.tagged_union_types.insert(u.clone());
            ctx.union_types.remove(&u);
        }
    }
    // Propagate remaining untagged union taint through typedef aliases and enclosing structs.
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

    // Also propagate `fn_mut_params` across calls (e.g. `Cipher` forwarding `state` to `AddRoundKey`).
    let mut mp_changed = true;
    while mp_changed {
        mp_changed = false;
        for item in &unit.items {
            let Item::Fn(f) = item else { continue };
            let Some(body) = &f.body else { continue };
            let fname = safe_ident(&f.name);
            let mut calls = Vec::new();
            collect_call_args_stmts(body, &mut calls);
            for (callee, args) in calls {
                let Some(callee_mp) = ctx.fn_mut_params.get(&safe_ident(callee)).cloned() else {
                    continue;
                };
                for (idx, arg) in args.iter().enumerate() {
                    if !callee_mp.contains(&idx) {
                        continue;
                    }
                    let target = match arg {
                        Expr::Cast(_, inner, _) => inner.as_ref(),
                        other => other,
                    };
                    if let Some(root) = expr_root_ident(target) {
                        let sroot = safe_ident(&root);
                        if let Some(pidx) = f.params.iter().position(|p| safe_ident(&p.name) == sroot && !p.ty.is_const && (p.ty.ptr_depth > 0 || !p.ty.array_dims.is_empty())) {
                            mp_changed |= ctx.fn_mut_params.entry(fname.clone()).or_default().insert(pidx);
                        }
                    }
                }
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
    let mut emitted_imports = BTreeSet::new();
    for import in imports.values() {
        if emitted_imports.insert(import.as_str()) {
            ctx.em.out.push_str(import);
        }
    }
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
        if ty.base == "char" && !ty.is_unsigned && ty.ptr_depth == 1 && ty.is_const {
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
        match e {
            Expr::Ident(name, _) => {
                if self.lookup_type(&safe_ident(name))?.starts_with('[') {
                    return None;
                }
                self.borrowed_record(self.local_ctype(name)?)
            }
            Expr::Member { .. } | Expr::Index(..) => {
                let cty = self.expr_ctype(e)?;
                self.borrowed_record(&cty)
            }
            Expr::Unary("&", inner, _) => {
                let cty = self.value_record_ctype(inner)?;
                self.record(&cty)
            }
            _ => None,
        }
    }

    fn render_argument(
        &mut self,
        arg: &Expr,
        param: Option<&CType>,
        is_scalar_borrow: bool,
        borrows: &mut BTreeMap<String, bool>,
    ) -> String {
        let Some(param) = param else { return self.render_expr(arg, None) };
        if is_scalar_borrow {
            if let Some(s_arg) = self.scalar_borrow_arg(arg, param, borrows) {
                return s_arg;
            }
            self.em.diag("M_C_RAW_PTR", arg.line(), "expected a borrow of one compatible scalar");
        }
        // Typedef fixed-array pointer `state_t *` passed `(state_t *)buf` or `state`!
        if param.ptr_depth == 1
            && self.typedef_ctypes.get(&ctype_base_ident(param)).is_some_and(|t| !t.array_dims.is_empty())
        {
            let target = match arg {
                Expr::Cast(_, inner, _) => inner.as_ref(),
                other => other,
            };
            let mode = if param.is_const { "" } else { "mut " };
            return format!("{mode}{}", self.render_expr(target, None));
        }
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
            // C idiom: `T s[1]; helper(s);` passes the single element as `T *`.
            if let Expr::Ident(name, _) = arg {
                if let Some(ty) = self.local_ctype(name) {
                    if ty.ptr_depth == 0
                        && ty.array_dims.len() == 1
                        && ty.array_dims[0].as_deref() == Some("1")
                        && self.record(&CType { array_dims: Vec::new(), ..ty.clone() }).as_ref() == Some(&record)
                        && (param.is_const || !ty.is_const)
                    {
                        let mode = if param.is_const { "" } else { "mut " };
                        return format!("{mode}{}[0usize]", safe_ident(name));
                    }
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
        let id = ctype_base_ident(ty);
        if self.tagged_union_types.contains(&id) {
            return false;
        }
        ty.is_union || self.union_types.contains(&id)
    }

    fn raw_fn_sig(&self, ty: &CType) -> Option<(Box<CType>, Vec<CType>)> {
        ty.fn_sig.clone().or_else(|| {
            self.typedef_ctypes
                .get(&safe_ident(&ty.base))
                .and_then(|t| t.fn_sig.clone())
        })
    }

    fn safe_fn_sig(&self, ty: &CType) -> Option<(Box<CType>, Vec<CType>)> {
        let sig = self.raw_fn_sig(ty)?;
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
                let sname = if name.is_empty() {
                    format!("AnonStruct{line}")
                } else {
                    safe_ident(name)
                };
                self.em.flush_comments_before(*line);
                if *is_union && !self.tagged_union_types.contains(&sname) {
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
                } else if *is_union {
                    self.em.writeln(&format!("// C tagged union payload `{name}` (guarded by enclosing tag field)"));
                }
                let has_non_copy = fields.iter().any(|(_, fty)| {
                    fty.fn_sig.is_some()
                        || self
                            .typedef_ctypes
                            .get(&ctype_base_ident(fty))
                            .is_some_and(|t| t.fn_sig.is_some())
                });
                if !has_non_copy {
                    self.em.writeln("@copy");
                }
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
        let prev_scalar_borrows = std::mem::take(&mut self.scalar_borrow_params);
        let prev_byte_void = std::mem::take(&mut self.byte_void_params);
        let prev_array_ptrs = std::mem::take(&mut self.array_ptr_params);
        let prev_slice_cursors = std::mem::take(&mut self.slice_cursor_params);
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
        let fn_sb = self.state.scalar_borrows.get(&f.name).cloned().unwrap_or_default();
        let fn_bv = self.state.byte_void_params.get(&f.name).cloned().unwrap_or_default();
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
            let is_scalar_borrow = fn_sb.contains(&i);
            let is_byte_void = fn_bv.contains(&i);
            let typedef_array_ty = if p.ty.ptr_depth == 1 && p.ty.array_dims.is_empty() {
                self.typedef_ctypes
                    .get(&ctype_base_ident(&p.ty))
                    .filter(|t| !t.array_dims.is_empty() && self.array_dims_eval(t).is_some())
                    .cloned()
            } else {
                None
            };
            let record = if is_scalar_borrow || is_byte_void || typedef_array_ty.is_some() {
                None
            } else {
                self.borrowed_record(&param_ty)
            };
            let ty = if is_scalar_borrow {
                self.scalar_borrow_params.insert(pname.clone());
                map_c_type(&CType { ptr_depth: 0, ..p.ty.clone() })
            } else if is_byte_void {
                self.byte_void_params.insert(pname.clone());
                "[u8]".to_owned()
            } else if let Some(ref arr_ty) = typedef_array_ty {
                self.array_ptr_params.insert(pname.clone());
                self.storage_type(arr_ty)
            } else {
                record.clone().unwrap_or_else(|| map_c_type(&p.ty))
            };
            if self.is_union_ctype(&p.ty) {
                self.flag_union_use(
                    f.line,
                    format!("parameter `{pname}` uses union-backed type `{}`", p.ty.base),
                );
            }
            // Pointer/array parameters written inside the body become `mut` slice params;
            // scalar parameters are pass-by-value in C, so shadow them with `let mut` locally.
            let is_slice_ptr = !is_scalar_borrow && (p.ty.ptr_depth > 0 || !p.ty.array_dims.is_empty());
            let is_safe_fn_ptr = self.safe_fn_sig(&p.ty).is_some();
            if p.ty.ptr_depth > 1
                || (p.ty.ptr_depth == 1 && p.ty.base == "void" && !is_byte_void)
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
            let pmut = (is_scalar_borrow && !p.ty.is_const)
                || (is_slice_ptr
                    && !p.ty.is_const
                    && (record.is_some()
                        || mut_written.contains(&pname)
                        || self.fn_mut_params.get(&fname).is_some_and(|s| s.contains(&i))));
            if !is_slice_ptr && !is_scalar_borrow && mut_written.contains(&pname) {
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
        let slice_candidates: BTreeSet<String> = if process {
            BTreeSet::new()
        } else {
            f.params
                .iter()
                .filter_map(|p| {
                    let sname = safe_ident(&p.name);
                    if !p.name.is_empty()
                        && !self.scalar_borrow_params.contains(&sname)
                        && !self.array_ptr_params.contains(&sname)
                        && (p.ty.ptr_depth == 1 || !p.ty.array_dims.is_empty())
                        && self.local_types.last().and_then(|sc| sc.get(&sname)).is_some_and(|t| t.starts_with('[') && !t.contains(';'))
                    {
                        Some(p.name.clone())
                    } else {
                        None
                    }
                })
                .collect()
        };
        for raw_name in collect_slice_cursor_params(body, &slice_candidates) {
            let sname = safe_ident(&raw_name);
            let off = format!("_c_off_{sname}");
            self.em.writeln(&format!("let mut {off}: usize = 0usize"));
            self.slice_cursor_params.insert(sname, off);
        }
        // Structured forward cleanup `goto cleanup;` where the label sits at the
        // tail of the body and normal flow falls into it.
        if let Some((prefix, label, cleanup)) = split_cleanup_goto(body) {
            let hoisted: Vec<(CType, String, Option<Expr>)> = prefix
                .iter()
                .filter_map(|st| match st {
                    Stmt::VarDecl { is_static: false, ty, name, init, .. } => {
                        Some((ty.clone(), name.clone(), init.clone()))
                    }
                    _ => None,
                })
                .collect();
            let mut hoisted_names = BTreeSet::new();
            for (ty, name, _) in &hoisted {
                let sname = safe_ident(name);
                let sty = self.storage_type(ty);
                let zero = self.zero(ty, &mut BTreeSet::new());
                self.bind_local(&sname, sty.clone());
                if let Some(cs) = self.local_ctypes.last_mut() {
                    cs.insert(name.clone(), ty.clone());
                }
                self.em.writeln(&format!("let mut {sname}: {sty} = {zero}"));
                hoisted_names.insert(name.clone());
            }
            let prev_lbl = self.active_cleanup_label.replace(label);
            self.em.writeln("loop {");
            self.em.indent += 1;
            for st in prefix {
                if let Stmt::VarDecl { is_static: false, name, init, line, ty } = st {
                    if hoisted_names.contains(name) {
                        if let Some(e) = init {
                            let sname = safe_ident(name);
                            let sty = self.storage_type(ty);
                            let val = self.render_expr(e, Some(&sty));
                            self.em.writeln(&format!("{sname} = {val}"));
                        }
                        let _ = line;
                        continue;
                    }
                }
                self.emit_stmt(st);
            }
            self.em.writeln("break");
            self.em.indent -= 1;
            self.em.writeln("}");
            self.active_cleanup_label = prev_lbl;
            for st in &cleanup {
                if is_test && matches!(st, Stmt::Return(Some(_), _)) {
                    continue;
                }
                self.emit_stmt(st);
            }
        } else {
            for st in body {
                if is_test && matches!(st, Stmt::Return(Some(_), _)) {
                    continue;
                }
                self.emit_stmt(st);
            }
        }
        if executable && ret_ty == "i32" && !matches!(body.last(), Some(Stmt::Return(..))) {
            self.em.writeln("0i32");
        }
        self.local_constants.pop();
        self.local_ctypes.pop();
        self.local_types.pop();
        self.cparam_arrays = prev_param_arrays;
        self.scalar_borrow_params = prev_scalar_borrows;
        self.byte_void_params = prev_byte_void;
        self.array_ptr_params = prev_array_ptrs;
        self.slice_cursor_params = prev_slice_cursors;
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
                    match init {
                        Some(Expr::InitList(elems, _)) => {
                            concrete.array_dims[0] = Some(elems.len().to_string());
                        }
                        Some(Expr::Str(s, _)) if concrete.base == "char" => {
                            concrete.array_dims[0] = Some((s.len() + 1).to_string());
                        }
                        _ => {}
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
                    // A local read-only slice alias (`const uint8_t *b = (const uint8_t *)p;`)
                    // over an already-safe `[u8]` slice parameter avoids raw-pointer emission.
                    let ro_byte_slice = ty.ptr_depth == 1
                        && ty.is_const
                        && matches!(ty.base.as_str(), "uint8_t" | "unsigned char" | "char")
                        && init.as_ref().is_some_and(|e| {
                            let inner = match e {
                                Expr::Cast(_, x, _) => x.as_ref(),
                                other => other,
                            };
                            matches!(self.infer_expr_type(inner).as_deref(), Some("[u8]"))
                                || self.infer_expr_type(inner).as_deref().is_some_and(|t| t.starts_with("[u8;"))
                        });
                    if ro_byte_slice {
                        let rhs_raw = init.as_ref().expect("checked");
                        let inner = match rhs_raw {
                            Expr::Cast(_, x, _) => x.as_ref(),
                            other => other,
                        };
                        let ity = self.infer_expr_type(inner).unwrap_or_default();
                        let mut rhs = self.render_expr(inner, None);
                        if ity.starts_with("[u8;") {
                            rhs.push_str(".as_slice()");
                        }
                        self.bind_local(&sname, "[u8]".to_owned());
                        if let Some(cs) = self.local_ctypes.last_mut() {
                            cs.insert(name.clone(), ty.clone());
                        }
                        self.em.writeln(&format!("let {sname}: [u8] = {rhs}"));
                        return;
                    }
                    // A local read-only struct borrow (`const T *p = &x;` or `const T *p = q;`)
                    // is safe to copy into an immutable local `T` when `T` is a `@copy` record.
                    let ro_record = if ty.ptr_depth == 1 && ty.is_const {
                        self.record(ty).filter(|_| match init {
                            Some(Expr::Unary("&", inner, _)) => {
                                self.value_record_ctype(inner)
                                    .is_some_and(|t| self.record(&t) == self.record(ty))
                            }
                            Some(e @ Expr::Ident(..)) => self.record_ref(e) == self.record(ty),
                            _ => false,
                        })
                    } else {
                        None
                    };
                    if let Some(rec) = ro_record {
                        let rhs = match init {
                            Some(Expr::Unary("&", inner, _)) => self.render_expr(inner, None),
                            Some(e) => self.render_expr(e, None),
                            None => unreachable!(),
                        };
                        self.bind_local(&sname, rec.clone());
                        if let Some(cs) = self.local_ctypes.last_mut() {
                            let mut val_ty = ty.clone();
                            val_ty.ptr_depth = 0;
                            cs.insert(name.clone(), val_ty);
                        }
                        self.em.writeln(&format!("let {sname}: {rec} = {rhs}"));
                        return;
                    }
                    self.em.diag(
                        "M_C_RAW_PTR",
                        *line,
                        format!("local pointer `{name}` requires ownership/slice conversion"),
                    );
                }
                let init_s = match init {
                    Some(Expr::Str(s, _)) if !ty.array_dims.is_empty() && ty.base == "char" => {
                        let bytes: Vec<String> = s
                            .as_bytes()
                            .iter()
                            .copied()
                            .chain(std::iter::once(0u8))
                            .map(|b| format!("{b}u8"))
                            .collect();
                        format!("[{}]", bytes.join(", "))
                    }
                    Some(init_expr @ Expr::InitList(elems, _)) if !ty.array_dims.is_empty() => {
                        if let Some((_, dims)) = self.array_dims_eval(ty) {
                            if dims.len() == 1 {
                                let n = dims[0];
                                let mut base = ty.clone();
                                base.array_dims.clear();
                                let ety = map_c_type(&base);
                                let has_designators = elems.iter().any(|e| matches!(e, Expr::ArrayDesignated(..)));
                                if has_designators {
                                    let zero = self.zero(ty, &mut BTreeSet::new());
                                    self.bind_local(&sname, sty.clone());
                                    if let Some(cs) = self.local_ctypes.last_mut() {
                                        cs.insert(name.clone(), ty.clone());
                                    }
                                    self.em.writeln(&format!("let mut {sname}: {sty} = {zero}"));
                                    let mut cursor = 0usize;
                                    for elem in elems {
                                        let (idx, val) = match elem {
                                            Expr::ArrayDesignated(ix, v, l) => {
                                                if let Some(k) = eval_simple_int_with(ix, &self.enum_consts)
                                                    .and_then(|v| usize::try_from(v).ok())
                                                {
                                                    cursor = k;
                                                    (k, v.as_ref())
                                                } else {
                                                    self.em.diag("M_C_INIT", *l, "non-constant array designator");
                                                    continue;
                                                }
                                            }
                                            v => (cursor, v),
                                        };
                                        if idx >= n {
                                            self.em.diag("M_C_INIT", elem.line(), "array designator out of bounds");
                                            continue;
                                        }
                                        let rendered = self.render_expr(val, Some(&ety));
                                        self.em.writeln(&format!("{sname}[{idx}usize] = {rendered}"));
                                        cursor = idx + 1;
                                    }
                                    return;
                                }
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
                if self.active_cleanup_label.as_deref() == Some(lbl.as_str()) {
                    self.em.writeln("break");
                } else {
                    self.em
                        .diag("M_C_GOTO", *line, format!("C `goto {lbl}` has no direct Slime equivalent"));
                    self.em.writeln(&format!("/* goto {lbl}; */"));
                }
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
        if let Expr::Int(raw, _) = expr {
            let digits = raw.trim_end_matches(['u', 'U', 'l', 'L']).replace('\'', "");
            if let Ok(v) = if let Some(h) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
                i128::from_str_radix(h, 16)
            } else {
                digits.parse::<i128>()
            } {
                return if v != 0 { "true".to_owned() } else { "false".to_owned() };
            }
        }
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
            Expr::Binary(op, lhs, rhs, line)
                if matches!(*op, "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=") =>
            {
                if matches!(*op, "+=" | "-=") {
                    if let Expr::Ident(n, _) = lhs.as_ref() {
                        let sname = safe_ident(n);
                        if let Some(off) = self.slice_cursor_params.get(&sname).cloned() {
                            let r_s = self.render_expr(rhs, Some("usize"));
                            let method = if *op == "+=" { "wrapping_add" } else { "wrapping_sub" };
                            return format!("{off} = {off}.{method}(({r_s}).to_usize())");
                        }
                        if self.lookup_type(&sname).is_some_and(|t| t.starts_with('[') && !t.contains(';')) {
                            self.em.diag(
                                "M_C_RAW_PTR",
                                *line,
                                format!("pointer cursor update `{n} {op} ...` requires slice offset conversion"),
                            );
                        }
                    }
                }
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
                    if !matches!(cur, Expr::Ident(..) | Expr::Member { .. })
                        && !matches!(cur, Expr::Unary("*", p, _) if matches!(p.as_ref(), Expr::Ident(n, _) if self.array_ptr_params.contains(&safe_ident(n))))
                    {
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
                    if name == "fprintf"
                        && !self.fn_param_types.contains_key(name)
                        && matches!(args.first(), Some(Expr::Ident(s, _)) if s == "stdout")
                    {
                        if let Some(output) = self.printf(&args[1..]) {
                            return output;
                        }
                    }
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
                    _ => self.expr_ctype(base).and_then(|t| self.record(&t))
                        .or_else(|| self.infer_expr_type(base))?,
                };
                self.struct_fields.get(&record)?.iter()
                    .find(|(name, _)| *name == safe_ident(field))
                    .map(|(_, ty)| ty.clone())
            }
            Expr::Ident(n, _) => self
                .lookup_type(&safe_ident(n))
                .or_else(|| self.global_ctypes.get(&safe_ident(n)).map(|t| self.storage_type(t)))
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
                    } else if matches!(lt.as_deref(), Some("u8" | "i8" | "u16" | "i16"))
                        || matches!(rt.as_deref(), Some("u8" | "i8" | "u16" | "i16"))
                    {
                        Some("i32".into())
                    } else if matches!((lt.as_deref(), rt.as_deref()), (Some("u32"), Some("u64"))) {
                        rt
                    } else {
                        lt.or(rt)
                    }
                }
            }
                Expr::Unary("!", _, _) => Some("bool".to_owned()),
            Expr::Unary("*", inner, _) => {
                if let Expr::Ident(name, _) = inner.as_ref() {
                    if self.array_ptr_params.contains(&safe_ident(name)) {
                        return self.lookup_type(&safe_ident(name));
                    }
                }
                self.expr_ctype(expr).map(|t| self.storage_type(&t))
            }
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
            Expr::ArrayDesignated(idx, value, line) => {
                let rendered_idx = self.render_expr(idx, None);
                self.em.diag("M_C_INIT", *line, format!("array designator `[{rendered_idx}]` requires positional expansion"));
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
                let mut clean = raw.trim_end_matches(['f', 'F', 'l', 'L']).to_owned();
                if clean.starts_with('.') {
                    clean.insert(0, '0');
                }
                if clean.ends_with('.') {
                    clean.push('0');
                } else if !clean.contains('.') && !clean.contains(['e', 'E', 'p', 'P']) {
                    clean.push_str(".0");
                }
                let suf = if raw.ends_with('f') || raw.ends_with('F') {
                    "f32"
                } else if raw.ends_with('l') || raw.ends_with('L') {
                    "f64"
                } else if matches!(expected_ty, Some("f32" | "f64")) {
                    expected_ty.expect("matched")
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
                if let Expr::Ident(name, _) = inner.as_ref() {
                    if self.byte_void_params.contains(&safe_ident(name))
                        && ty.ptr_depth == 1
                        && matches!(ty.base.as_str(), "uint8_t" | "unsigned char" | "char")
                    {
                        return safe_ident(name);
                    }
                    if ty.ptr_depth == 1 && self.typedef_ctypes.get(&ctype_base_ident(ty)).is_some_and(|t| !t.array_dims.is_empty()) {
                        return self.render_expr(inner, None);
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
                } else if is_int_type(&dst) && src_ty.as_deref() == Some("bool") {
                    if dst == "i32" {
                        format!("if {s} {{ 1i32 }} else {{ 0i32 }}")
                    } else {
                        format!("if {s} {{ 1{dst} }} else {{ 0{dst} }}")
                    }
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
                    if let Expr::Ident(name, _) = inner.as_ref() {
                        let sname = safe_ident(name);
                        if self.scalar_borrow_params.contains(&sname) || self.array_ptr_params.contains(&sname) {
                            return sname;
                        }
                        if self.lookup_type(&sname).as_deref() == Some("str") {
                            return format!("{sname}.as_bytes()[0usize]");
                        }
                        if self.lookup_type(&sname).is_some_and(|t| t.starts_with('[') && !t.contains(';')) {
                            return format!("{sname}[0usize]");
                        }
                    }
                    if let Expr::Binary("+", base, off, _) = inner.as_ref() {
                        if let Some(bt) = self.infer_expr_type(base) {
                            if bt == "str" || bt.starts_with('[') {
                                let mut b = self.render_expr(base, None);
                                if bt == "str" {
                                    b.push_str(".as_bytes()");
                                }
                                let o = self.render_expr(off, Some("usize"));
                                return format!("{b}[{o}]");
                            }
                        }
                    }
                    self.em
                        .diag("M_C_RAW_PTR", *line, "pointer dereference requires slice/ref migration");
                    self.em.uses_trusted = true;
                    format!("(*{})", self.render_expr(inner, None))
                }
                "++pre" | "--pre" => {
                    if let Expr::Ident(name, _) = inner.as_ref() {
                        let s = safe_ident(name);
                        if let Some(ty) = self.lookup_type(&s) {
                            if is_int_type(&ty) {
                                let step = if *op == "++pre" {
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
                                return format!("{{ {step}; {s} }}");
                            }
                        }
                    }
                    self.em
                        .diag("M_C_INC_DEC_EXPR", *line, format!("prefix `{op}` used in expression context"));
                    self.render_expr(inner, expected_ty)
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
                if let Expr::Unary("*", ptr, _) = inner.as_ref() {
                    if let Expr::Ident(name, _) = ptr.as_ref() {
                        let s = safe_ident(name);
                        if self.scalar_borrow_params.contains(&s) {
                            if let Some(ty) = self.lookup_type(&s) {
                                if is_int_type(&ty) {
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
                    }
                }
                if let Expr::Index(base, idx, _) = inner.as_ref() {
                    if matches!(base.as_ref(), Expr::Ident(..) | Expr::Member { .. }) {
                        if let Some(ty) = self.infer_expr_type(inner) {
                            if is_int_type(&ty) {
                                let b = self.render_expr(base, None);
                                let ix = self.render_expr(idx, Some("usize"));
                                let itmp = format!("_c_idx_{}", self.tmp_id);
                                self.tmp_id += 1;
                                let tmp = format!("_c_post_{}", self.tmp_id);
                                self.tmp_id += 1;
                                let step = if *op == "++post" {
                                    if is_unsigned_type(&ty) {
                                        format!("{b}[{itmp}] = {b}[{itmp}].wrapping_add(1{ty})")
                                    } else {
                                        format!("{b}[{itmp}] += 1{ty}")
                                    }
                                } else if is_unsigned_type(&ty) {
                                    format!("{b}[{itmp}] = {b}[{itmp}].wrapping_sub(1{ty})")
                                } else {
                                    format!("{b}[{itmp}] -= 1{ty}")
                                };
                                return format!("{{ let {itmp}: usize = {ix}; let {tmp} = {b}[{itmp}]; {step}; {tmp} }}");
                            }
                        }
                    }
                }
                if let Expr::Member { .. } = inner.as_ref() {
                    if let Some(ty) = self.infer_expr_type(inner) {
                        if is_int_type(&ty) {
                            if let Some(place) = self.render_place_base(inner) {
                                let tmp = format!("_c_post_{}", self.tmp_id);
                                self.tmp_id += 1;
                                let step = if *op == "++post" {
                                    if is_unsigned_type(&ty) {
                                        format!("{place} = {place}.wrapping_add(1{ty})")
                                    } else {
                                        format!("{place} += 1{ty}")
                                    }
                                } else if is_unsigned_type(&ty) {
                                    format!("{place} = {place}.wrapping_sub(1{ty})")
                                } else {
                                    format!("{place} -= 1{ty}")
                                };
                                return format!("{{ let {tmp} = {place}; {step}; {tmp} }}");
                            }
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
                if let Expr::Binary("+", ptr, off, _) = base.as_ref() {
                    if let Some(pty) = self.infer_expr_type(ptr) {
                        if pty == "str" || pty.starts_with('[') {
                            let mut b = self.render_expr(ptr, None);
                            if pty == "str" {
                                b.push_str(".as_bytes()");
                            }
                            let o = self.render_expr(off, Some("usize"));
                            let i = self.render_expr(idx, Some("usize"));
                            return format!("{b}[({o}) + ({i})]");
                        }
                    }
                }
                let bty = self.infer_expr_type(base);
                let mut b = self.render_expr(base, None);
                if bty.as_deref() == Some("str") {
                    b.push_str(".as_bytes()");
                }
                let i = self.render_expr(idx, Some("usize"));
                if matches!(base.as_ref(), Expr::Ident(n, _) if self.argv.as_ref() == Some(n)) {
                    return format!("c_args[{b} + {i}].as_str()");
                }
                if let Expr::Ident(n, _) = base.as_ref() {
                    if let Some(off) = self.slice_cursor_params.get(&safe_ident(n)) {
                        return format!("{b}[({off}) + ({i})]");
                    }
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
                        if let Some(ty) = self.local_ctype(name) {
                            if ty.ptr_depth == 0
                                && ty.array_dims.len() == 1
                                && ty.array_dims[0].as_deref() == Some("1")
                                && self.record(&CType { array_dims: Vec::new(), ..ty.clone() }).is_some()
                            {
                                return format!("{}[0usize].{}", safe_ident(name), safe_ident(field));
                            }
                        }
                    }
                    if self.record_ref(base).is_some() {
                        if let Some(b) = self.render_place_base(base) {
                            return format!("{b}.{}", safe_ident(field));
                        }
                        if let Expr::Unary("&", inner, _) = base.as_ref() {
                            if self.value_record_ctype(inner).is_some() {
                                let b = self.render_expr(inner, None);
                                return format!("{b}.{}", safe_ident(field));
                            }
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
        let promote = op != "="
            && (matches!(lt.as_deref(), Some("u8" | "i8" | "u16" | "i16"))
                || matches!(rt.as_deref(), Some("u8" | "i8" | "u16" | "i16")));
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
            if let Some(mem_lowering) = self.try_lower_mem_intrinsic(name, args) {
                return mem_lowering;
            }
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
            let sb_set = self.fn_scalar_borrows.get(&safe_ident(name)).cloned().unwrap_or_default();
            let mp_set = self.fn_mut_params.get(&safe_ident(name)).cloned().unwrap_or_default();
            if let Some(arr_cast_call) = self.try_render_array_ptr_cast_call(name, &ptypes, &sb_set, &mp_set, args) {
                return arr_cast_call;
            }
            return self.render_call_inner(name, args, &ptypes, &sb_set, &mp_set);
        }
        let c = self.render_expr(callee, None);
        let member_ptypes = self
            .expr_ctype(callee)
            .and_then(|t| self.raw_fn_sig(&t))
            .map(|(_, ps)| ps)
            .unwrap_or_default();
        let mut borrows = BTreeMap::new();
        let rendered: Vec<String> = args
            .iter()
            .enumerate()
            .map(|(i, a)| self.render_argument(a, member_ptypes.get(i), false, &mut borrows))
            .collect();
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
        let elem = if ty.ptr_depth > 0 || ty.fn_sig.is_some() {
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
            let res = if let Some((is_union, fields)) = self.struct_ctypes.get(&key) {
                if fields.is_empty() || (*is_union && !self.tagged_union_types.contains(&key)) {
                    None
                } else if *is_union {
                    let mut max_size = 0usize;
                    let mut max_align = 1usize;
                    let mut ok = true;
                    for (_, fty) in fields {
                        let Some((fsz, fal)) = self.layout_of_ctype(fty, visiting) else {
                            ok = false;
                            break;
                        };
                        max_size = max_size.max(fsz);
                        max_align = max_align.max(fal.max(1));
                    }
                    if ok {
                        let rem = max_size % max_align;
                        let sz = if rem != 0 {
                            max_size.checked_add(max_align - rem)?
                        } else {
                            max_size
                        };
                        Some((sz, max_align))
                    } else {
                        None
                    }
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
            } else if let Some(target) = self.typedef_ctypes.get(&key) {
                if target.fn_sig.is_some() {
                    Some((8usize, 8usize))
                } else {
                    self.layout_of_ctype(target, visiting)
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
        Expr::Index(b, _, _) | Expr::Member { base: b, .. } | Expr::Unary("*", b, _) => {
            expr_root_ident(b)
        }
        _ => None,
    }
}

impl CCtx {
    /// Pack/unpack a flat byte slice `[u8]` cast to a 2D byte array typedef
    /// (e.g. `Cipher((state_t *)buf, rk)` where `typedef uint8_t state_t[4][4]`).
    fn try_render_array_ptr_cast_call(
        &mut self,
        name: &str,
        ptypes: &[CType],
        sb_set: &BTreeSet<usize>,
        mp_set: &BTreeSet<usize>,
        args: &[Expr],
    ) -> Option<String> {
        struct Arr2dPack {
            idx: usize,
            buf: String,
            off: Option<String>,
            tmp: String,
            rows: usize,
            cols: usize,
            is_mut: bool,
        }
        let mut packs: Vec<Arr2dPack> = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let p = ptypes.get(i)?;
            if p.ptr_depth != 1 {
                continue;
            }
            let Some(arr_ty) = self.typedef_ctypes.get(&ctype_base_ident(p)).cloned() else {
                continue;
            };
            let Some((elem, dims)) = self.array_dims_eval(&arr_ty) else {
                continue;
            };
            if dims.len() != 2 || map_c_type(&elem) != "u8" {
                continue;
            }
            let inner = match a {
                Expr::Cast(_, inner, _) => inner.as_ref(),
                other => other,
            };
            let ity = self.infer_expr_type(inner)?;
            if ity != "[u8]" && !ity.starts_with("[u8;") {
                continue;
            }
            let buf_expr = self.render_expr(inner, None);
            let off = match inner {
                Expr::Ident(n, _) => self.slice_cursor_params.get(&safe_ident(n)).cloned(),
                _ => None,
            };
            let tmp = format!("_c_arr2d_{}", self.tmp_id);
            self.tmp_id += 1;
            packs.push(Arr2dPack {
                idx: i,
                buf: buf_expr,
                off,
                tmp,
                rows: dims[0],
                cols: dims[1],
                is_mut: mp_set.contains(&i),
            });
        }
        if packs.is_empty() {
            return None;
        }
        let mut borrows = BTreeMap::new();
        let mut rendered = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            if let Some(pack) = packs.iter().find(|x| x.idx == i) {
                rendered.push(if pack.is_mut {
                    format!("mut {}", pack.tmp)
                } else {
                    pack.tmp.clone()
                });
            } else {
                let mut s = self.render_argument(a, ptypes.get(i), sb_set.contains(&i), &mut borrows);
                if mp_set.contains(&i)
                    && !s.starts_with("mut ")
                    && ptypes.get(i).is_some_and(|p| p.ptr_depth > 0 || !p.array_dims.is_empty())
                {
                    s = format!("mut {s}");
                }
                rendered.push(s);
            }
        }
        if let Some(slots) = self.state.functions.get(name) {
            rendered.extend(slots.iter().map(|slot| format!("mut {slot}")));
        }
        let mut out = String::from("{\n");
        for pack in &packs {
            let kw = if pack.is_mut { "let mut" } else { "let" };
            let mut row_lits = Vec::with_capacity(pack.rows);
            for r in 0..pack.rows {
                let cells: Vec<String> = (0..pack.cols)
                    .map(|c| match &pack.off {
                        Some(o) => format!("{}[{o} + {}usize]", pack.buf, r * pack.cols + c),
                        None => format!("{}[{}usize]", pack.buf, r * pack.cols + c),
                    })
                    .collect();
                row_lits.push(format!("[{}]", cells.join(", ")));
            }
            out.push_str(&format!(
                "    {kw} {}: [[u8; {}]; {}] = [{}]\n",
                pack.tmp,
                pack.cols,
                pack.rows,
                row_lits.join(", ")
            ));
        }
        out.push_str(&format!("    {}({})\n", safe_ident(name), rendered.join(", ")));
        for pack in &packs {
            if pack.is_mut {
                for r in 0..pack.rows {
                    for c in 0..pack.cols {
                        let dst = match &pack.off {
                            Some(o) => format!("{}[{o} + {}usize]", pack.buf, r * pack.cols + c),
                            None => format!("{}[{}usize]", pack.buf, r * pack.cols + c),
                        };
                        out.push_str(&format!("    {dst} = {}[{r}usize][{c}usize]\n", pack.tmp));
                    }
                }
            }
        }
        out.push('}');
        Some(out)
    }

    fn render_call_inner(
        &mut self,
        name: &str,
        args: &[Expr],
        ptypes: &[CType],
        sb_set: &BTreeSet<usize>,
        mp_set: &BTreeSet<usize>,
    ) -> String {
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
                                let kw = if mp_set.contains(&i) { "mut " } else { "" };
                                return format!("{kw}{b}[{o}..{b}.len()]");
                            }
                        }
                    }
                }
            let mut s = self.render_argument(a, ptypes.get(i), sb_set.contains(&i), &mut borrows);
            if let Some(p) = ptypes.get(i) {
                let is_array_ptr_typedef = p.ptr_depth == 1
                    && self
                        .typedef_ctypes
                        .get(&ctype_base_ident(p))
                        .is_some_and(|t| !t.array_dims.is_empty());
                let param_is_slice = !is_array_ptr_typedef
                    && (p.ptr_depth > 0 || !p.array_dims.is_empty())
                    && map_c_type(p).starts_with('[')
                    && self.borrowed_record(p).is_none();
                if param_is_slice {
                    if let Expr::Ident(n, _) = a {
                        if let Some(off) = self.slice_cursor_params.get(&safe_ident(n)) {
                            s = format!("{s}[{off}..{s}.len()]");
                        }
                    } else if let Expr::Cast(_, inner, _) = a {
                        if let Expr::Ident(n, _) = inner.as_ref() {
                            if self.slice_cursor_params.contains_key(&safe_ident(n)) {
                                self.em.diag(
                                    "M_C_RAW_PTR",
                                    a.line(),
                                    format!("cursor-stepped slice `{n}` cast in call requires explicit slice conversion"),
                                );
                            }
                        }
                    }
                } else {
                    let inner = match a {
                        Expr::Cast(_, x, _) => x.as_ref(),
                        other => other,
                    };
                    if let Expr::Ident(n, _) = inner {
                        if self.slice_cursor_params.contains_key(&safe_ident(n)) {
                            self.em.diag(
                                "M_C_RAW_PTR",
                                a.line(),
                                format!("cursor-stepped slice `{n}` passed to non-slice parameter"),
                            );
                        }
                    }
                }
                if param_is_slice
                    && self.infer_expr_type(a).as_deref().is_some_and(|t| t.starts_with('[') && t.contains(';'))
                    && !s.ends_with(".as_slice()")
                {
                    s.push_str(".as_slice()");
                }
            }
            if mp_set.contains(&i)
                && !s.starts_with("mut ")
                && ptypes.get(i).is_some_and(|p| p.ptr_depth > 0 || !p.array_dims.is_empty())
                && matches!(a, Expr::Ident(..) | Expr::Member { .. } | Expr::Index(..) | Expr::Cast(..))
            {
                s = format!("mut {s}");
            }
            s
            })
            .collect();
        if let Some(slots) = self.state.functions.get(name) {
            rendered.extend(slots.iter().map(|slot| format!("mut {slot}")));
        }
        format!("{}({})", safe_ident(name), rendered.join(", "))
    }

    /// Lower safe, exact `memset(&local, 0, sizeof(local))` and typed byte-slice `memcpy`.
    fn try_lower_mem_intrinsic(&mut self, name: &str, args: &[Expr]) -> Option<String> {
        match (name, args) {
            ("memset", [dst, val, size]) => {
                let fill = eval_simple_int(val)?;
                if fill != 0 {
                    return None;
                }
                let target = match dst {
                    Expr::Unary("&", inner, _) => inner.as_ref(),
                    other => other,
                };
                let cty = self.expr_ctype(target)?;
                let n = match size {
                    Expr::Sizeof(what, _) => self.eval_sizeof(what)?,
                    other => usize::try_from(eval_simple_int(other)?).ok()?,
                };
                if cty.ptr_depth == 0 && !self.is_union_ctype(&cty) {
                    if let Some((sz, _)) = self.layout_of_ctype(&cty, &mut BTreeSet::new()) {
                        if n == sz {
                            let place = self.render_place_base(target)?;
                            let zero = self.zero(&cty, &mut BTreeSet::new());
                            return Some(format!("{place} = {zero}"));
                        }
                    }
                }
                None
            }
            ("memcpy" | "memmove", [dst, src, len]) => {
                let d_inner = match dst {
                    Expr::Cast(_, x, _) => x.as_ref(),
                    other => other,
                };
                let s_inner = match src {
                    Expr::Cast(_, x, _) => x.as_ref(),
                    other => other,
                };
                let dt = self.infer_expr_type(d_inner)?;
                let st = self.infer_expr_type(s_inner)?;
                let dst_is_bytes = dt == "[u8]" || dt.starts_with("[u8;");
                let src_is_bytes = st == "[u8]" || st.starts_with("[u8;") || st == "str";
                if !dst_is_bytes || !src_is_bytes {
                    return None;
                }
                let i = format!("_c_mc_{}", self.tmp_id);
                self.tmp_id += 1;
                let (d, s) = {
                    let render_byte_ptr = |ctx: &mut Self, expr: &Expr, idx: &str, is_str: bool| -> String {
                        if let Expr::Binary("+", ptr, off, _) = expr {
                            let mut b = ctx.render_expr(ptr, None);
                            if is_str {
                                b.push_str(".as_bytes()");
                            }
                            let o = ctx.render_expr(off, Some("usize"));
                            format!("{b}[({o}) + ({idx})]")
                        } else {
                            let mut b = ctx.render_expr(expr, None);
                            if is_str {
                                b.push_str(".as_bytes()");
                            }
                            if let Expr::Ident(n, _) = expr {
                                if let Some(off) = ctx.slice_cursor_params.get(&safe_ident(n)) {
                                    return format!("{b}[({off}) + ({idx})]");
                                }
                            }
                            format!("{b}[{idx}]")
                        }
                    };
                    let d_elem = render_byte_ptr(self, d_inner, &i, false);
                    let s_elem = render_byte_ptr(self, s_inner, &i, st == "str");
                    (d_elem, s_elem)
                };
                let n = self.render_expr(len, Some("usize"));
                if name == "memmove" {
                    let s_elem_mv = {
                        if let Expr::Binary("+", ptr, off, _) = s_inner {
                            let mut b = self.render_expr(ptr, None);
                            if st == "str" { b.push_str(".as_bytes()"); }
                            let o = self.render_expr(off, Some("usize"));
                            format!("{b}[({o}) + ({i})]")
                        } else {
                            let mut b = self.render_expr(s_inner, None);
                            if st == "str" { b.push_str(".as_bytes()"); }
                            if let Expr::Ident(n, _) = s_inner {
                                if let Some(off) = self.slice_cursor_params.get(&safe_ident(n)) {
                                    format!("{b}[({off}) + ({i})]")
                                } else {
                                    format!("{b}[{i}]")
                                }
                            } else {
                                format!("{b}[{i}]")
                            }
                        }
                    };
                    let tmp = format!("_c_mv_{}", self.tmp_id);
                    self.tmp_id += 1;
                    let j = format!("_c_mj_{}", self.tmp_id);
                    self.tmp_id += 1;
                    let d_mv = d.replace(&i, &j);
                    Some(format!(
                        "{{ let mut {tmp}: Vec<u8> = Vec.new(); for {i} in 0usize..({n}) {{ {tmp}.push({s_elem_mv}) }}; for {j} in 0usize..({n}) {{ {d_mv} = {tmp}[{j}] }} }}"
                    ))
                } else {
                    Some(format!("for {i} in 0usize..({n}) {{ {d} = {s} }}"))
                }
            }
            _ => None,
        }
    }
}

fn collect_slice_cursor_params(body: &[Stmt], candidates: &BTreeSet<String>) -> Vec<String> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut stepped = BTreeSet::new();
    let mut disqualified = BTreeSet::new();
    for st in body {
        scan_slice_cursor_stmt(st, candidates, &mut stepped, &mut disqualified);
    }
    candidates
        .iter()
        .filter(|n| stepped.contains(*n) && !disqualified.contains(*n))
        .cloned()
        .collect()
}

fn scan_slice_cursor_stmt(
    st: &Stmt,
    candidates: &BTreeSet<String>,
    stepped: &mut BTreeSet<String>,
    disqualified: &mut BTreeSet<String>,
) {
    match st {
        Stmt::VarDecl { name, init, .. } => {
            if candidates.contains(name) {
                disqualified.insert(name.clone());
            }
            if let Some(e) = init {
                scan_slice_cursor_expr(e, candidates, stepped, disqualified, false);
            }
        }
        Stmt::Enum(vars, _) => {
            for (_, init) in vars {
                if let Some(e) = init {
                    scan_slice_cursor_expr(e, candidates, stepped, disqualified, false);
                }
            }
        }
        Stmt::Declarations(body) | Stmt::Block(body, _) => {
            for s in body {
                scan_slice_cursor_stmt(s, candidates, stepped, disqualified);
            }
        }
        Stmt::If { cond, then_s, else_s, .. } => {
            scan_slice_cursor_expr(cond, candidates, stepped, disqualified, false);
            scan_slice_cursor_stmt(then_s, candidates, stepped, disqualified);
            if let Some(s) = else_s {
                scan_slice_cursor_stmt(s, candidates, stepped, disqualified);
            }
        }
        Stmt::While { cond, body, .. } | Stmt::DoWhile { cond, body, .. } => {
            scan_slice_cursor_expr(cond, candidates, stepped, disqualified, false);
            scan_slice_cursor_stmt(body, candidates, stepped, disqualified);
        }
        Stmt::For { init, cond, step, body, .. } => {
            if let Some(s) = init {
                scan_slice_cursor_stmt(s, candidates, stepped, disqualified);
            }
            if let Some(e) = cond {
                scan_slice_cursor_expr(e, candidates, stepped, disqualified, false);
            }
            if let Some(e) = step {
                scan_slice_cursor_expr(e, candidates, stepped, disqualified, false);
            }
            scan_slice_cursor_stmt(body, candidates, stepped, disqualified);
        }
        Stmt::Switch { expr, cases, .. } => {
            scan_slice_cursor_expr(expr, candidates, stepped, disqualified, false);
            for s in cases.iter().flat_map(|c| &c.body) {
                scan_slice_cursor_stmt(s, candidates, stepped, disqualified);
            }
        }
        Stmt::Label(_, s, _) => scan_slice_cursor_stmt(s, candidates, stepped, disqualified),
        Stmt::Return(Some(e), _) | Stmt::Expr(e, _) => {
            scan_slice_cursor_expr(e, candidates, stepped, disqualified, false);
        }
        Stmt::Return(None, _) | Stmt::Break(_) | Stmt::Continue(_) | Stmt::Goto(..) | Stmt::Asm(..) | Stmt::Empty(_) => {}
    }
}

fn scan_slice_cursor_expr(
    e: &Expr,
    candidates: &BTreeSet<String>,
    stepped: &mut BTreeSet<String>,
    disqualified: &mut BTreeSet<String>,
    allow_ident: bool,
) {
    match e {
        Expr::Ident(n, _) if candidates.contains(n) && !allow_ident => {
            disqualified.insert(n.clone());
        }
        Expr::Binary("+=" | "-=", lhs, rhs, _) if matches!(lhs.as_ref(), Expr::Ident(n, _) if candidates.contains(n)) => {
            if let Expr::Ident(n, _) = lhs.as_ref() {
                stepped.insert(n.clone());
            }
            scan_slice_cursor_expr(rhs, candidates, stepped, disqualified, false);
        }
        Expr::Index(base, idx, _) => {
            scan_slice_cursor_expr(base, candidates, stepped, disqualified, true);
            scan_slice_cursor_expr(idx, candidates, stepped, disqualified, false);
        }
        Expr::Cast(_, inner, _) => {
            scan_slice_cursor_expr(inner, candidates, stepped, disqualified, allow_ident);
        }
        Expr::Call(callee, args, _) => {
            scan_slice_cursor_expr(callee, candidates, stepped, disqualified, false);
            for a in args {
                scan_slice_cursor_expr(a, candidates, stepped, disqualified, true);
            }
        }
        Expr::Binary(_, a, b, _) | Expr::ArrayDesignated(a, b, _) => {
            scan_slice_cursor_expr(a, candidates, stepped, disqualified, false);
            scan_slice_cursor_expr(b, candidates, stepped, disqualified, false);
        }
        Expr::Ternary(a, b, c, _) => {
            scan_slice_cursor_expr(a, candidates, stepped, disqualified, false);
            scan_slice_cursor_expr(b, candidates, stepped, disqualified, false);
            scan_slice_cursor_expr(c, candidates, stepped, disqualified, false);
        }
        Expr::InitList(items, _) => {
            for x in items {
                scan_slice_cursor_expr(x, candidates, stepped, disqualified, false);
            }
        }
        Expr::Designated(_, x, _) | Expr::Unary(_, x, _) | Expr::Postfix(_, x, _) | Expr::Member { base: x, .. } => {
            scan_slice_cursor_expr(x, candidates, stepped, disqualified, false);
        }
        Expr::Ident(..) | Expr::Int(..) | Expr::Float(..) | Expr::Char(..) | Expr::Str(..) | Expr::Sizeof(..) => {}
    }
}

fn scan_standalone_unions_stmts(
    stmts: &[Stmt],
    raw_unions: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    for st in stmts {
        match st {
            Stmt::VarDecl { ty, init, .. } => {
                let id = ctype_base_ident(ty);
                if ty.is_union || raw_unions.contains(&id) {
                    out.insert(id);
                }
                if let Some(e) = init {
                    scan_standalone_unions_expr(e, raw_unions, out);
                }
            }
            Stmt::Declarations(ss) | Stmt::Block(ss, _) => {
                scan_standalone_unions_stmts(ss, raw_unions, out);
            }
            Stmt::If { cond, then_s, else_s, .. } => {
                scan_standalone_unions_expr(cond, raw_unions, out);
                scan_standalone_unions_stmts(std::slice::from_ref(then_s.as_ref()), raw_unions, out);
                if let Some(el) = else_s {
                    scan_standalone_unions_stmts(std::slice::from_ref(el.as_ref()), raw_unions, out);
                }
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { body, cond, .. } => {
                scan_standalone_unions_expr(cond, raw_unions, out);
                scan_standalone_unions_stmts(std::slice::from_ref(body.as_ref()), raw_unions, out);
            }
            Stmt::For { init, cond, step, body, .. } => {
                if let Some(i) = init {
                    scan_standalone_unions_stmts(std::slice::from_ref(i.as_ref()), raw_unions, out);
                }
                if let Some(c) = cond {
                    scan_standalone_unions_expr(c, raw_unions, out);
                }
                if let Some(s) = step {
                    scan_standalone_unions_expr(s, raw_unions, out);
                }
                scan_standalone_unions_stmts(std::slice::from_ref(body.as_ref()), raw_unions, out);
            }
            Stmt::Switch { expr, cases, .. } => {
                scan_standalone_unions_expr(expr, raw_unions, out);
                for c in cases {
                    scan_standalone_unions_stmts(&c.body, raw_unions, out);
                }
            }
            Stmt::Label(_, inner, _) => {
                scan_standalone_unions_stmts(std::slice::from_ref(inner.as_ref()), raw_unions, out);
            }
            Stmt::Return(Some(e), _) | Stmt::Expr(e, _) => {
                scan_standalone_unions_expr(e, raw_unions, out);
            }
            _ => {}
        }
    }
}

fn scan_standalone_unions_expr(
    e: &Expr,
    raw_unions: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    match e {
        Expr::Cast(ty, inner, _) => {
            let id = ctype_base_ident(ty);
            if ty.is_union || raw_unions.contains(&id) {
                out.insert(id);
            }
            scan_standalone_unions_expr(inner, raw_unions, out);
        }
        Expr::Sizeof(what, _) => {
            if let Some(ty) = parse_sizeof_ctype(what) {
                let id = ctype_base_ident(&ty);
                if ty.is_union || raw_unions.contains(&id) {
                    out.insert(id);
                }
            }
        }
        Expr::InitList(es, _) => {
            for x in es {
                scan_standalone_unions_expr(x, raw_unions, out);
            }
        }
        Expr::Call(f, args, _) => {
            scan_standalone_unions_expr(f, raw_unions, out);
            for a in args {
                scan_standalone_unions_expr(a, raw_unions, out);
            }
        }
        Expr::Binary(_, a, b, _) | Expr::Index(a, b, _) | Expr::ArrayDesignated(a, b, _) => {
            scan_standalone_unions_expr(a, raw_unions, out);
            scan_standalone_unions_expr(b, raw_unions, out);
        }
        Expr::Ternary(a, b, c, _) => {
            scan_standalone_unions_expr(a, raw_unions, out);
            scan_standalone_unions_expr(b, raw_unions, out);
            scan_standalone_unions_expr(c, raw_unions, out);
        }
        Expr::Designated(_, x, _)
        | Expr::Unary(_, x, _)
        | Expr::Postfix(_, x, _)
        | Expr::Member { base: x, .. } => scan_standalone_unions_expr(x, raw_unions, out),
        _ => {}
    }
}

/// Detect a single trailing cleanup label `L:` where every `goto L;` jumps
/// forward and normal control flow falls through into `L:` (never an
/// error-only label bypassed by an earlier `return`).
fn split_cleanup_goto(body: &[Stmt]) -> Option<(&[Stmt], String, Vec<Stmt>)> {
    let label_pos = body.iter().position(|s| matches!(s, Stmt::Label(..)))?;
    if label_pos == 0 {
        return None;
    }
    let Stmt::Label(label, first_cleanup, _) = &body[label_pos] else {
        return None;
    };
    let prefix = &body[..label_pos];
    // Reject if prefix ends with an unconditional return/goto (error-only jump target).
    if matches!(prefix.last(), Some(Stmt::Return(..))) {
        return None;
    }
    let mut gotos = BTreeSet::new();
    collect_gotos(prefix, &mut gotos);
    if gotos.len() != 1 || !gotos.contains(label) || has_goto_in_nested_breakable(prefix, label, false) {
        return None;
    }
    let mut cleanup_gotos = BTreeSet::new();
    let mut cleanup = Vec::with_capacity(body.len() - label_pos);
    cleanup.push((**first_cleanup).clone());
    cleanup.extend(body[label_pos + 1..].iter().cloned());
    if has_any_label(&cleanup) || has_any_label(prefix) {
        return None;
    }
    collect_gotos(&cleanup, &mut cleanup_gotos);
    if !cleanup_gotos.is_empty() {
        return None;
    }
    Some((prefix, label.clone(), cleanup))
}

fn collect_gotos(stmts: &[Stmt], out: &mut BTreeSet<String>) {
    for st in stmts {
        match st {
            Stmt::Goto(lbl, _) => {
                out.insert(lbl.clone());
            }
            Stmt::Block(ss, _) | Stmt::Declarations(ss) => collect_gotos(ss, out),
            Stmt::If { then_s, else_s, .. } => {
                collect_gotos(std::slice::from_ref(then_s.as_ref()), out);
                if let Some(el) = else_s {
                    collect_gotos(std::slice::from_ref(el.as_ref()), out);
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::For { body, .. } => {
                collect_gotos(std::slice::from_ref(body.as_ref()), out);
            }
            Stmt::Switch { cases, .. } => {
                for c in cases {
                    collect_gotos(&c.body, out);
                }
            }
            Stmt::Label(_, inner, _) => collect_gotos(std::slice::from_ref(inner.as_ref()), out),
            _ => {}
        }
    }
}

fn has_goto_in_nested_breakable(stmts: &[Stmt], label: &str, in_breakable: bool) -> bool {
    stmts.iter().any(|st| match st {
        Stmt::Goto(l, _) => in_breakable && l == label,
        Stmt::Block(ss, _) | Stmt::Declarations(ss) => {
            has_goto_in_nested_breakable(ss, label, in_breakable)
        }
        Stmt::If { then_s, else_s, .. } => {
            has_goto_in_nested_breakable(std::slice::from_ref(then_s.as_ref()), label, in_breakable)
                || else_s.as_ref().is_some_and(|e| {
                    has_goto_in_nested_breakable(std::slice::from_ref(e.as_ref()), label, in_breakable)
                })
        }
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::For { body, .. } => {
            has_goto_in_nested_breakable(std::slice::from_ref(body.as_ref()), label, true)
        }
        Stmt::Switch { cases, .. } => cases
            .iter()
            .any(|c| has_goto_in_nested_breakable(&c.body, label, true)),
        _ => false,
    })
}

fn collect_call_args_stmts<'a>(stmts: &'a [Stmt], out: &mut Vec<(&'a str, &'a [Expr])>) {
    for st in stmts {
        match st {
            Stmt::VarDecl { init: Some(e), .. } | Stmt::Return(Some(e), _) | Stmt::Expr(e, _) => {
                collect_call_args_expr(e, out);
            }
            Stmt::Block(ss, _) | Stmt::Declarations(ss) => collect_call_args_stmts(ss, out),
            Stmt::If { cond, then_s, else_s, .. } => {
                collect_call_args_expr(cond, out);
                collect_call_args_stmts(std::slice::from_ref(then_s.as_ref()), out);
                if let Some(el) = else_s {
                    collect_call_args_stmts(std::slice::from_ref(el.as_ref()), out);
                }
            }
            Stmt::While { cond, body, .. } | Stmt::DoWhile { body, cond, .. } => {
                collect_call_args_expr(cond, out);
                collect_call_args_stmts(std::slice::from_ref(body.as_ref()), out);
            }
            Stmt::For { init, cond, step, body, .. } => {
                if let Some(i) = init { collect_call_args_stmts(std::slice::from_ref(i.as_ref()), out); }
                if let Some(c) = cond { collect_call_args_expr(c, out); }
                if let Some(s) = step { collect_call_args_expr(s, out); }
                collect_call_args_stmts(std::slice::from_ref(body.as_ref()), out);
            }
            Stmt::Switch { expr, cases, .. } => {
                collect_call_args_expr(expr, out);
                for c in cases { collect_call_args_stmts(&c.body, out); }
            }
            Stmt::Label(_, inner, _) => collect_call_args_stmts(std::slice::from_ref(inner.as_ref()), out),
            _ => {}
        }
    }
}

fn collect_call_args_expr<'a>(e: &'a Expr, out: &mut Vec<(&'a str, &'a [Expr])>) {
    match e {
        Expr::Call(callee, args, _) => {
            if let Expr::Ident(n, _) = callee.as_ref() {
                out.push((n.as_str(), args.as_slice()));
            } else {
                collect_call_args_expr(callee, out);
            }
            for a in args { collect_call_args_expr(a, out); }
        }
        Expr::Binary(_, a, b, _) | Expr::Index(a, b, _) | Expr::ArrayDesignated(a, b, _) => {
            collect_call_args_expr(a, out);
            collect_call_args_expr(b, out);
        }
        Expr::Ternary(a, b, c, _) => {
            collect_call_args_expr(a, out);
            collect_call_args_expr(b, out);
            collect_call_args_expr(c, out);
        }
        Expr::Unary(_, x, _) | Expr::Postfix(_, x, _) | Expr::Cast(_, x, _) | Expr::Designated(_, x, _) | Expr::Member { base: x, .. } => {
            collect_call_args_expr(x, out);
        }
        Expr::InitList(es, _) => { for x in es { collect_call_args_expr(x, out); } }
        _ => {}
    }
}

fn has_any_label(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|st| match st {
        Stmt::Label(..) => true,
        Stmt::Block(ss, _) | Stmt::Declarations(ss) => has_any_label(ss),
        Stmt::If { then_s, else_s, .. } => {
            has_any_label(std::slice::from_ref(then_s.as_ref()))
                || else_s
                    .as_ref()
                    .is_some_and(|e| has_any_label(std::slice::from_ref(e.as_ref())))
        }
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::For { body, .. } => {
            has_any_label(std::slice::from_ref(body.as_ref()))
        }
        Stmt::Switch { cases, .. } => cases.iter().any(|c| has_any_label(&c.body)),
        _ => false,
    })
}
