//! Emit a small native LLVM entry wrapper (`@__slime_result_main`) when a
//! program's `main()` returns `Result<T, E>`.
//!
//! Lowering directly in LLVM IR avoids fragile C ABI struct-return rules across
//! x86_64 SysV, AArch64 AAPCS64, and Win64 for arbitrary `%enum.E<id>` sizes and
//! adds zero bytes to programs whose `main` does not return `Result`.

use std::fmt::Write as _;

use slime_mir::{ElemTypeId, EnumId, Module, NarrowShape, Type};

use crate::emit::{enum_max_payload_bytes, field_narrow_shape, llvm_type_size_align, shaped_storage_type, CodegenError, Target};

const MAX_FORMAT_DEPTH: u32 = 4;

/// Returns `Some(enum_id)` when `ty` is a 2-variant `Ok`/`Err` enum with at most
/// one payload field per variant.
pub fn result_enum_id(m: &Module, ty: &Type) -> Option<EnumId> {
    let Type::Enum(eid) = *ty else { return None };
    let def = m.enums.get(eid.index())?;
    if def.variants.len() == 2
        && def.variants[0].name == "Ok"
        && def.variants[1].name == "Err"
        && def.variants[0].payload.len() <= 1
        && def.variants[1].payload.len() <= 1
    {
        Some(eid)
    } else {
        None
    }
}

/// Strips package/module mangling prefixes (`__pkg_<pkg>__`, `__module_...__`)
/// so formatted error names match source identifiers across VM, JIT, and native.
pub fn short_type_name(raw: &str) -> &str {
    if raw.starts_with("__pkg_") || raw.starts_with("__module_") {
        if let Some((_, tail)) = raw.rsplit_once("__") {
            if !tail.is_empty() {
                return tail;
            }
        }
    }
    raw
}

/// True for `String` / `Vec<u8>` byte-packed tables (`narrow_bits == Some(8)`).
pub fn is_byte_table(m: &Module, etid: ElemTypeId) -> bool {
    m.table_types
        .get(etid.index())
        .and_then(|tt| tt.buffer.as_ref())
        .and_then(|b| b.narrow_bits)
        == Some(8)
}

/// Returns the `Ok` payload type of a `Result` enum (`Type::Unit` when empty).
pub fn result_ok_type(m: &Module, eid: EnumId) -> Type {
    m.enums[eid.index()].variants[0]
        .payload
        .first()
        .cloned()
        .unwrap_or(Type::Unit)
}

/// Returns the `Err` payload type of a `Result` enum (`Type::Unit` when empty).
pub fn result_err_type(m: &Module, eid: EnumId) -> Type {
    m.enums[eid.index()].variants[1]
        .payload
        .first()
        .cloned()
        .unwrap_or(Type::Unit)
}

/// C helper definitions linked inside the native entry harness only when `main`
/// returns `Result<T, E>`.
pub fn c_format_helpers(to_result_file: bool) -> &'static str {
    if to_result_file {
        "static FILE *__slime_cli_ok_fp = NULL;\n\
static void __slime_cli_fmt_bytes(int is_err, const void *p, uint64_t n) { FILE *f = is_err ? stderr : (__slime_cli_ok_fp ? __slime_cli_ok_fp : stdout); if (n > 0 && p) fwrite(p, 1, (size_t)n, f); }\n\
static void __slime_cli_fmt_i64(int is_err, int64_t v) { fprintf(is_err ? stderr : (__slime_cli_ok_fp ? __slime_cli_ok_fp : stdout), \"%lld\", (long long)v); }\n\
static void __slime_cli_fmt_u64(int is_err, uint64_t v) { fprintf(is_err ? stderr : (__slime_cli_ok_fp ? __slime_cli_ok_fp : stdout), \"%llu\", (unsigned long long)v); }\n\
static void __slime_cli_fmt_f32(int is_err, float v) { fprintf(is_err ? stderr : (__slime_cli_ok_fp ? __slime_cli_ok_fp : stdout), \"%.9g\", (double)v); }\n\
static void __slime_cli_fmt_f64(int is_err, double v) { fprintf(is_err ? stderr : (__slime_cli_ok_fp ? __slime_cli_ok_fp : stdout), \"%.17g\", v); }\n"
    } else {
        "static void __slime_cli_fmt_bytes(int is_err, const void *p, uint64_t n) { FILE *f = is_err ? stderr : stdout; if (n > 0 && p) fwrite(p, 1, (size_t)n, f); }\n\
static void __slime_cli_fmt_i64(int is_err, int64_t v) { fprintf(is_err ? stderr : stdout, \"%lld\", (long long)v); }\n\
static void __slime_cli_fmt_u64(int is_err, uint64_t v) { fprintf(is_err ? stderr : stdout, \"%llu\", (unsigned long long)v); }\n\
static void __slime_cli_fmt_f32(int is_err, float v) { fprintf(is_err ? stderr : stdout, \"%.9g\", (double)v); }\n\
static void __slime_cli_fmt_f64(int is_err, double v) { fprintf(is_err ? stderr : stdout, \"%.17g\", v); }\n"
    }
}

/// Returns the non-static C helper signatures if `c_format_helpers` must have external
/// linkage for LLVM IR calls.
pub fn c_format_helpers_extern(to_result_file: bool) -> String {
    c_format_helpers(to_result_file).replace("static void ", "void ")
}

fn align_up(v: u32, align: u32) -> u32 {
    let a = align.max(1);
    let rem = v % a;
    if rem == 0 { v } else { v + (a - rem) }
}

fn llvm_c_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        if (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            let _ = write!(out, "\\{b:02X}");
        }
    }
    out
}

struct WrapperGen<'a> {
    m: &'a Module,
    globals: Vec<(String, Vec<u8>)>,
    body: String,
    next_id: usize,
    next_lbl: usize,
}

impl<'a> WrapperGen<'a> {
    fn tmp(&mut self) -> String {
        let id = self.next_id;
        self.next_id += 1;
        format!("%rm{id}")
    }

    fn lbl(&mut self, prefix: &str) -> String {
        let id = self.next_lbl;
        self.next_lbl += 1;
        format!("{prefix}_{id}")
    }

    fn intern(&mut self, bytes: &[u8]) -> (String, usize) {
        if let Some((sym, data)) = self.globals.iter().find(|(_, d)| d.as_slice() == bytes) {
            return (sym.clone(), data.len());
        }
        let sym = format!("@.slime_rm_s{}", self.globals.len());
        self.globals.push((sym.clone(), bytes.to_vec()));
        (sym, bytes.len())
    }

    fn emit_lit(&mut self, is_err: i32, text: &str) {
        let (sym, len) = self.intern(text.as_bytes());
        let _ = writeln!(
            self.body,
            "  call void @__slime_cli_fmt_bytes(i32 {is_err}, ptr {sym}, i64 {len})"
        );
    }

    fn emit_fmt_ptr(&mut self, is_err: i32, ptr: &str, ty: &Type, shape: Option<&NarrowShape>, depth: u32) -> Result<(), CodegenError> {
        if depth > MAX_FORMAT_DEPTH {
            self.emit_lit(is_err, "...");
            return Ok(());
        }
        match ty {
            Type::Unit => self.emit_lit(is_err, "()"),
            Type::Bool => {
                let v = self.tmp();
                let t_bb = self.lbl("rm_t");
                let f_bb = self.lbl("rm_f");
                let d_bb = self.lbl("rm_bd");
                let _ = writeln!(self.body, "  {v} = load i1, ptr {ptr}");
                let _ = writeln!(self.body, "  br i1 {v}, label %{t_bb}, label %{f_bb}");
                let _ = writeln!(self.body, "{t_bb}:");
                self.emit_lit(is_err, "true");
                let _ = writeln!(self.body, "  br label %{d_bb}");
                let _ = writeln!(self.body, "{f_bb}:");
                self.emit_lit(is_err, "false");
                let _ = writeln!(self.body, "  br label %{d_bb}");
                let _ = writeln!(self.body, "{d_bb}:");
            }
            Type::I32 | Type::I64 => {
                let st = shaped_storage_type(self.m, ty, shape);
                let v = self.tmp();
                let _ = writeln!(self.body, "  {v} = load {st}, ptr {ptr}");
                let wide = if st == "i64" {
                    v
                } else {
                    let w = self.tmp();
                    let _ = writeln!(self.body, "  {w} = sext {st} {v} to i64");
                    w
                };
                let _ = writeln!(self.body, "  call void @__slime_cli_fmt_i64(i32 {is_err}, i64 {wide})");
            }
            Type::U32 | Type::U64 => {
                let st = shaped_storage_type(self.m, ty, shape);
                let v = self.tmp();
                let _ = writeln!(self.body, "  {v} = load {st}, ptr {ptr}");
                let wide = if st == "i64" {
                    v
                } else {
                    let w = self.tmp();
                    let _ = writeln!(self.body, "  {w} = zext {st} {v} to i64");
                    w
                };
                let _ = writeln!(self.body, "  call void @__slime_cli_fmt_u64(i32 {is_err}, i64 {wide})");
            }
            Type::F32 => {
                let v = self.tmp();
                let _ = writeln!(self.body, "  {v} = load float, ptr {ptr}");
                let _ = writeln!(self.body, "  call void @__slime_cli_fmt_f32(i32 {is_err}, float {v})");
            }
            Type::F64 => {
                let v = self.tmp();
                let _ = writeln!(self.body, "  {v} = load double, ptr {ptr}");
                let _ = writeln!(self.body, "  call void @__slime_cli_fmt_f64(i32 {is_err}, double {v})");
            }
            Type::Table(etid) if is_byte_table(self.m, *etid) => {
                let dp = self.tmp();
                let lp = self.tmp();
                let l32 = self.tmp();
                let l64 = self.tmp();
                let _ = writeln!(self.body, "  {dp} = load ptr, ptr {ptr}");
                let _ = writeln!(self.body, "  {lp} = getelementptr %slime.Buffer, ptr {ptr}, i32 0, i32 1");
                let _ = writeln!(self.body, "  {l32} = load i32, ptr {lp}");
                let _ = writeln!(self.body, "  {l64} = zext i32 {l32} to i64");
                let _ = writeln!(self.body, "  call void @__slime_cli_fmt_bytes(i32 {is_err}, ptr {dp}, i64 {l64})");
            }
            Type::Slice { elem, .. } if **elem == Type::U32 => {
                let dp = self.tmp();
                let lp = self.tmp();
                let l64 = self.tmp();
                let _ = writeln!(self.body, "  {dp} = load ptr, ptr {ptr}");
                let _ = writeln!(self.body, "  {lp} = getelementptr %slime.Slice, ptr {ptr}, i32 0, i32 1");
                let _ = writeln!(self.body, "  {l64} = load i64, ptr {lp}");
                let _ = writeln!(self.body, "  call void @__slime_cli_fmt_bytes(i32 {is_err}, ptr {dp}, i64 {l64})");
            }
            Type::Enum(eid) => {
                let def = self.m.enums[eid.index()].clone();
                let ename = short_type_name(&def.name).to_owned();
                let has_pay = enum_max_payload_bytes(self.m, eid.0, Target::Native) > 0;
                let tp = self.tmp();
                let tag = self.tmp();
                let done_bb = self.lbl("rm_edone");
                let _ = writeln!(self.body, "  {tp} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 0", eid.0);
                let _ = writeln!(self.body, "  {tag} = load i32, ptr {tp}");
                for (vi, vdef) in def.variants.iter().enumerate() {
                    let cmp = self.tmp();
                    let hit = self.lbl("rm_ecase");
                    let miss = self.lbl("rm_enext");
                    let _ = writeln!(self.body, "  {cmp} = icmp eq i32 {tag}, {vi}");
                    let _ = writeln!(self.body, "  br i1 {cmp}, label %{hit}, label %{miss}");
                    let _ = writeln!(self.body, "{hit}:");
                    self.emit_lit(is_err, &format!("{ename}.{}", vdef.name));
                    if has_pay && !vdef.payload.is_empty() {
                        self.emit_lit(is_err, "(");
                        let base = self.tmp();
                        let _ = writeln!(self.body, "  {base} = getelementptr %enum.E{}, ptr {ptr}, i32 0, i32 1", eid.0);
                        let mut off = 0u32;
                        for (pi, pty) in vdef.payload.iter().enumerate() {
                            if pi > 0 {
                                self.emit_lit(is_err, ", ");
                            }
                            let (sz, al) = llvm_type_size_align(self.m, pty, Target::Native);
                            off = align_up(off, al);
                            let fp = self.tmp();
                            let _ = writeln!(self.body, "  {fp} = getelementptr i8, ptr {base}, i32 {off}");
                            self.emit_fmt_ptr(is_err, &fp, pty, None, depth + 1)?;
                            off = off.saturating_add(sz);
                        }
                        self.emit_lit(is_err, ")");
                    }
                    let _ = writeln!(self.body, "  br label %{done_bb}");
                    let _ = writeln!(self.body, "{miss}:");
                }
                self.emit_lit(is_err, &ename);
                let _ = writeln!(self.body, "  br label %{done_bb}");
                let _ = writeln!(self.body, "{done_bb}:");
            }
            Type::Struct(sid) => {
                let def = self.m.structs[sid.index()].clone();
                let sname = short_type_name(&def.name).to_owned();
                if def.fields.is_empty() {
                    self.emit_lit(is_err, &sname);
                } else {
                    self.emit_lit(is_err, &format!("{sname} {{ "));
                    for (fi, fdef) in def.fields.iter().enumerate() {
                        if fi > 0 {
                            self.emit_lit(is_err, ", ");
                        }
                        self.emit_lit(is_err, &format!("{}: ", fdef.name));
                        let fp = self.tmp();
                        let _ = writeln!(self.body, "  {fp} = getelementptr %struct.S{}, ptr {ptr}, i32 0, i32 {fi}", sid.0);
                        let fs = field_narrow_shape(self.m, *sid, fi, Target::Native);
                        self.emit_fmt_ptr(is_err, &fp, &fdef.ty, fs.as_ref(), depth + 1)?;
                    }
                    self.emit_lit(is_err, " }");
                }
            }
            Type::Tuple(elems) => {
                let lty = shaped_storage_type(self.m, ty, shape);
                self.emit_lit(is_err, "(");
                for (i, ety) in elems.iter().enumerate() {
                    if i > 0 {
                        self.emit_lit(is_err, ", ");
                    }
                    let ep = self.tmp();
                    let _ = writeln!(self.body, "  {ep} = getelementptr {lty}, ptr {ptr}, i32 0, i32 {i}");
                    let es = shape.and_then(|s| s.field_shape(i));
                    self.emit_fmt_ptr(is_err, &ep, ety, es.as_ref(), depth + 1)?;
                }
                self.emit_lit(is_err, ")");
            }
            other => {
                let _ = other;
                self.emit_lit(is_err, "<value>");
            }
        }
        Ok(())
    }
}

/// Appends `@__slime_result_main() -> i32` calling `@<main_sym>()` to `out`.
/// On `Ok(v)`: prints `v` (if `print_ok` and `Ok` payload is non-`Unit`) and returns `0`.
/// On `Err(e)`: writes `"error: " + format(e) + "\n"` to `stderr` and returns `1`.
pub fn emit_result_main_wrapper(
    m: &Module,
    main_sym: &str,
    eid: EnumId,
    print_ok: bool,
    out: &mut String,
) -> Result<(), CodegenError> {
    let ety = format!("%enum.E{}", eid.0);
    let ok_ty = result_ok_type(m, eid);
    let err_ty = result_err_type(m, eid);
    let has_pay = enum_max_payload_bytes(m, eid.0, Target::Native) > 0;
    let mut g = WrapperGen {
        m,
        globals: Vec::new(),
        body: String::new(),
        next_id: 0,
        next_lbl: 0,
    };

    let _ = writeln!(g.body, "define i32 @__slime_result_main() nounwind {{");
    let _ = writeln!(g.body, "entry:");
    let _ = writeln!(g.body, "  %rm_slot = alloca {ety}, align 8");
    let _ = writeln!(g.body, "  %rm_res = call {ety} @{main_sym}()");
    let _ = writeln!(g.body, "  store {ety} %rm_res, ptr %rm_slot");
    let _ = writeln!(g.body, "  %rm_tp = getelementptr {ety}, ptr %rm_slot, i32 0, i32 0");
    let _ = writeln!(g.body, "  %rm_tag = load i32, ptr %rm_tp");
    let _ = writeln!(g.body, "  %rm_is_ok = icmp eq i32 %rm_tag, 0");
    let _ = writeln!(g.body, "  br i1 %rm_is_ok, label %rm_ok, label %rm_err");
    let _ = writeln!(g.body, "rm_ok:");
    if print_ok && ok_ty != Type::Unit {
        if has_pay {
            let _ = writeln!(g.body, "  %rm_okp = getelementptr {ety}, ptr %rm_slot, i32 0, i32 1");
            g.emit_fmt_ptr(0, "%rm_okp", &ok_ty, None, 0)?;
        }
        g.emit_lit(0, "\n");
    }
    let _ = writeln!(g.body, "  ret i32 0");
    let _ = writeln!(g.body, "rm_err:");
    g.emit_lit(1, "error: ");
    if has_pay && err_ty != Type::Unit {
        let _ = writeln!(g.body, "  %rm_errp = getelementptr {ety}, ptr %rm_slot, i32 0, i32 1");
        g.emit_fmt_ptr(1, "%rm_errp", &err_ty, None, 0)?;
    } else {
        g.emit_lit(1, "()");
    }
    g.emit_lit(1, "\n");
    let _ = writeln!(g.body, "  ret i32 1");
    let _ = writeln!(g.body, "}}");

    out.push('\n');
    out.push_str("declare void @__slime_cli_fmt_bytes(i32, ptr, i64) nounwind\n");
    out.push_str("declare void @__slime_cli_fmt_i64(i32, i64) nounwind\n");
    out.push_str("declare void @__slime_cli_fmt_u64(i32, i64) nounwind\n");
    out.push_str("declare void @__slime_cli_fmt_f32(i32, float) nounwind\n");
    out.push_str("declare void @__slime_cli_fmt_f64(i32, double) nounwind\n");
    for (sym, data) in &g.globals {
        let _ = writeln!(
            out,
            "{sym} = private unnamed_addr constant [{} x i8] c\"{}\", align 1",
            data.len(),
            llvm_c_bytes(data)
        );
    }
    out.push_str(&g.body);
    Ok(())
}
