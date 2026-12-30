#!/usr/bin/env python3
"""Instrument compiler passes with runtime-selectable planted faults.

The script instruments an isolated source copy under target/, builds
`slime-cli` and optionally copies the binary. Each planted fault
is active only when SLIME_FUZZ_FAULT names its id, so one instrumented build
can measure all faults. The generated catalog JSON records each fault's pass,
file, line and description.

Usage:
  python3 crates/slime-fuzz/tools/fault_inject.py --repo . \
      --catalog /path/faults.json --copy-binary /path/slime-fault
  python3 crates/slime-fuzz/tools/fault_inject.py --repo . --dry-run
"""
import argparse
from mutation_matrix import add_matrix
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HELPER = r'''
#[allow(dead_code)]
fn __slime_fuzz_fault_active(id: &str) -> bool {
    __slime_fuzz_selected() == id
}

fn __slime_fuzz_selected() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| std::env::var("SLIME_FUZZ_FAULT").unwrap_or_default())
}
'''


class Patcher:
    def __init__(self, repo: Path):
        self.repo = repo
        self.originals = {}
        self.contents = {}
        self.faults = []

    def read(self, rel: str) -> str:
        if rel not in self.contents:
            path = self.repo / rel
            text = path.read_text()
            self.originals[rel] = text
            self.contents[rel] = text
        return self.contents[rel]

    def alloc(self, pass_name: str, rel: str, desc: str, line: int) -> str:
        fid = f"F{len(self.faults) + 1:03d}"
        self.faults.append(
            {
                "id": fid,
                "pass": pass_name,
                "file": rel,
                "line": line,
                "description": desc,
            }
        )
        return fid

    def line_of(self, rel: str, needle: str) -> int:
        text = self.read(rel)
        idx = text.find(needle)
        if idx < 0:
            return 0
        return text[:idx].count("\n") + 1

    def replace_one(
        self,
        rel: str,
        old: str,
        new_fn,
        pass_name: str,
        desc: str,
        count: int = 1,
    ):
        text = self.contents.get(rel)
        if text is None:
            text = self.read(rel)
        occurrences = text.count(old)
        if occurrences != count:
            raise RuntimeError(
                f"{rel}: expected {count} occurrence(s) of {old!r}, found {occurrences}"
            )
        idx = text.find(old)
        line = text[:idx].count("\n") + 1
        fid = self.alloc(pass_name, rel, desc, line)
        new = new_fn(fid)
        self.contents[rel] = text.replace(old, new, count)

    def replace_all_ordered(self, rel: str, old: str, new_fn_factory):
        text = self.contents.get(rel)
        if text is None:
            text = self.read(rel)
        out = []
        pos = 0
        count = 0
        while True:
            idx = text.find(old, pos)
            if idx < 0:
                out.append(text[pos:])
                break
            out.append(text[pos:idx])
            line = text[:idx].count("\n") + 1
            new_fn = new_fn_factory(count, line, text)
            if isinstance(new_fn, tuple):
                fid, new = new_fn
            else:
                fid = f"F{len(self.faults) + 1:03d}"
                new = new_fn
            out.append(new)
            pos = idx + len(old)
            count += 1
        if count == 0:
            raise RuntimeError(f"{rel}: pattern not found: {old!r}")
        self.contents[rel] = "".join(out)
        return count


def apply_patches(p: Patcher):
    # ------------------------------------------------------------------
    # slime-syntax: parser binary operator mapping (18 faults)
    # ------------------------------------------------------------------
    rel = "crates/slime-syntax/src/forms/expression/mod.rs"
    token_ops = [
        ("TokenKind::PipePipe", "Or", "And"),
        ("TokenKind::AmpAmp", "And", "Or"),
        ("TokenKind::Pipe", "BitOr", "BitXor"),
        ("TokenKind::Caret", "BitXor", "BitAnd"),
        ("TokenKind::Amp", "BitAnd", "BitOr"),
        ("TokenKind::EqEq", "Eq", "Ne"),
        ("TokenKind::BangEq", "Ne", "Eq"),
        ("TokenKind::Lt", "Lt", "Gt"),
        ("TokenKind::LtEq", "Le", "Ge"),
        ("TokenKind::Gt", "Gt", "Lt"),
        ("TokenKind::GtEq", "Ge", "Le"),
        ("TokenKind::Shl", "Shl", "Shr"),
        ("TokenKind::Shr", "Shr", "Shl"),
        ("TokenKind::Plus", "Add", "Sub"),
        ("TokenKind::Minus", "Sub", "Add"),
        ("TokenKind::Star", "Mul", "Add"),
        ("TokenKind::Slash", "Div", "Mul"),
        ("TokenKind::Percent", "Rem", "Div"),
    ]
    for tok, orig, mutant in token_ops:
        old = f"            {tok} => BinaryOp::{orig},"
        new_fn = lambda fid, tok=tok, orig=orig, mutant=mutant: (
            f'            {tok} => if __slime_fuzz_fault_active("{fid}") {{ BinaryOp::{mutant} }} else {{ BinaryOp::{orig} }},'
        )
        p.replace_one(rel, old, new_fn, "syntax", f"parser maps {tok} to {mutant} instead of {orig}")

    # slime-syntax: binding power precedence collisions (9 faults)
    rel = "crates/slime-syntax/src/ast.rs"
    # Instrumentation calls std::env, so the instrumented copy cannot stay const.
    p.read(rel)
    p.contents[rel] = p.contents[rel].replace(
        "    pub const fn binding_power(self) -> (u8, u8) {",
        "    pub fn binding_power(self) -> (u8, u8) {",
        1,
    )
    bp = [
        ("Self::Or => (1, 2),", "(9, 10)", "Or precedence raised above comparison/and"),
        ("Self::And => (3, 4),", "(0, 1)", "And precedence lowered below Or"),
        (
            "Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge => (5, 6),",
            "(21, 22)",
            "comparison precedence raised above arithmetic",
        ),
        ("Self::BitOr => (9, 10),", "(19, 20)", "BitOr precedence raised above BitXor"),
        ("Self::BitXor => (11, 12),", "(7, 8)", "BitXor precedence lowered below BitOr"),
        ("Self::BitAnd => (13, 14),", "(19, 20)", "BitAnd precedence raised above shifts"),
        ("Self::Shl | Self::Shr => (15, 16),", "(11, 12)", "shift precedence lowered below BitAnd"),
        ("Self::Add | Self::Sub => (17, 18),", "(11, 12)", "Add precedence lowered below shifts"),
        (
            "Self::Mul | Self::Div | Self::Rem => (19, 20),",
            "(15, 16)",
            "Mul precedence lowered below Add",
        ),
    ]
    for old, mutant_bp, desc in bp:
        orig_bp = old.split("=>")[1].strip().rstrip(",")
        new_fn = lambda fid, old=old, mutant_bp=mutant_bp, orig_bp=orig_bp: old.replace(
            orig_bp,
            f'if __slime_fuzz_fault_active("{fid}") {{ {mutant_bp} }} else {{ {orig_bp} }}',
        )
        p.replace_one(rel, old, new_fn, "syntax", desc)

    # slime-syntax: numeric suffix mapping (6 faults)
    rel = "crates/slime-syntax/src/lexer.rs"
    old = '''        let suf = self.source.get(start..self.pos).unwrap_or("");
        Some(suf.to_owned())'''
    suffix_pairs = [
        ("i32", "i64"),
        ("i64", "i32"),
        ("u32", "u64"),
        ("u64", "u32"),
        ("f32", "f64"),
        ("f64", "f32"),
    ]
    fids = []
    for orig, mutant in suffix_pairs:
        idx = len(p.faults) + 1
        fid = p.alloc("syntax", rel, f"numeric suffix {orig} becomes {mutant}", p.line_of(rel, old))
        fids.append((fid, orig, mutant))
    branches = "\n            else if ".join(
        f'__slime_fuzz_fault_active("{fid}") && suf == "{orig}" {{ "{mutant}" }}'
        for fid, orig, mutant in fids
    )
    new = f'''        let suf = self.source.get(start..self.pos).unwrap_or("");
        let mapped = if {branches}
            else {{ suf }};
        Some(mapped.to_owned())'''
    p.contents[rel] = p.contents[rel].replace(old, new, 1)
    if p.contents[rel] == p.originals[rel]:
        raise RuntimeError("lexer suffix patch failed")

    # slime-syntax: escape decoding (4 faults)
    escape_specs = [
        ("            'n' => Some('\\n'),", "            'n' => if __slime_fuzz_fault_active(\"{ID}\") { Some('\\r') } else { Some('\\n') },", "escape \\n decodes as \\r"),
        ("            't' => Some('\\t'),", "            't' => if __slime_fuzz_fault_active(\"{ID}\") { Some(' ') } else { Some('\\t') },", "escape \\t decodes as space"),
        ("                        u8::from_str_radix(&s, 16).ok()", "                        if __slime_fuzz_fault_active(\"{ID}\") { u8::from_str_radix(&s, 10).ok() } else { u8::from_str_radix(&s, 16).ok() }", "\\x escape decoded in decimal"),
        ("                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)", "                    if __slime_fuzz_fault_active(\"{ID}\") { u32::from_str_radix(hex, 10).ok().and_then(char::from_u32) } else { u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) }", "\\u escape decoded in decimal"),
    ]
    for old, new_template, desc in escape_specs:
        p.replace_one(
            rel,
            old,
            lambda fid, t=new_template: t.replace("{ID}", fid),
            "syntax",
            desc,
        )

    # ------------------------------------------------------------------
    # slime-hir: BinaryOp lowering map (18 faults)
    # ------------------------------------------------------------------
    rel = "crates/slime-hir/src/forms/expression/mod.rs"
    old = '''            ExprKind::Binary { op, lhs, rhs } => HirExprKind::Binary {
                op: *op,'''
    if p.contents.get(rel, p.read(rel)).count(old) != 1:
        raise RuntimeError("hir lower binary block not unique")
    hir_pairs = [
        ("Add", "Sub"),
        ("Sub", "Add"),
        ("Mul", "Add"),
        ("Div", "Mul"),
        ("Rem", "Div"),
        ("BitAnd", "BitOr"),
        ("BitOr", "BitAnd"),
        ("BitXor", "BitOr"),
        ("Shl", "Shr"),
        ("Shr", "Shl"),
        ("And", "Or"),
        ("Or", "And"),
        ("Eq", "Ne"),
        ("Ne", "Eq"),
        ("Lt", "Gt"),
        ("Le", "Ge"),
        ("Gt", "Lt"),
        ("Ge", "Le"),
    ]
    line = p.line_of(rel, old)
    hir_fids = []
    for orig, mutant in hir_pairs:
        fid = p.alloc("hir", rel, f"HIR binary {orig} lowers as {mutant}", line)
        hir_fids.append((fid, orig, mutant))
    chain = "\n                    else if ".join(
        f'__slime_fuzz_fault_active("{fid}") && __fault_op == BinaryOp::{orig} {{ BinaryOp::{mutant} }}'
        for fid, orig, mutant in hir_fids
    )
    new = f'''            ExprKind::Binary {{ op, lhs, rhs }} => HirExprKind::Binary {{
                op: {{
                    let __fault_op = *op;
                    if {chain}
                    else {{ __fault_op }}
                }},'''
    p.contents[rel] = p.contents[rel].replace(old, new, 1)

    # slime-hir: constant expression evaluator arms (10 faults)
    rel = "crates/slime-hir/src/constants.rs"
    const_specs = [
        ("                    Add => a.checked_add(b),", "a.checked_add(b)", "a.checked_sub(b)", "const Add becomes Sub"),
        ("                    Sub => a.checked_sub(b),", "a.checked_sub(b)", "a.checked_add(b)", "const Sub becomes Add"),
        ("                    Mul => a.checked_mul(b),", "a.checked_mul(b)", "a.checked_add(b)", "const Mul becomes Add"),
        ("                    Div => a.checked_div(b),", "a.checked_div(b)", "a.checked_rem(b)", "const Div becomes Rem"),
        ("                    Rem => a.checked_rem(b),", "a.checked_rem(b)", "a.checked_div(b)", "const Rem becomes Div"),
        ("                    BitAnd => Some(a & b),", "Some(a & b)", "Some(a | b)", "const BitAnd becomes BitOr"),
        ("                    BitOr => Some(a | b),", "Some(a | b)", "Some(a & b)", "const BitOr becomes BitAnd"),
        ("                    BitXor => Some(a ^ b),", "Some(a ^ b)", "Some(a & b)", "const BitXor becomes BitAnd"),
        ("                    Shl => Some(ty.low_bits(a << b)),", "Some(ty.low_bits(a << b))", "Some(ty.low_bits(a >> b))", "const Shl becomes Shr"),
        ("                    Shr => Some(a >> b),", "Some(a >> b)", "Some(a << b)", "const Shr becomes Shl"),
    ]
    for old, orig_expr, mutant_expr, desc in const_specs:
        new_fn = lambda fid, old=old, orig_expr=orig_expr, mutant_expr=mutant_expr: old.replace(
            orig_expr,
            f'if __slime_fuzz_fault_active("{fid}") {{ {mutant_expr} }} else {{ {orig_expr} }}',
        )
        p.replace_one(rel, old, new_fn, "hir", desc)

    # ------------------------------------------------------------------
    # slime-diagnostics: code tampering, has_errors, error severity (9)
    # ------------------------------------------------------------------
    rel = "crates/slime-diagnostics/src/diagnostic.rs"
    old = '''    pub fn with_code(mut self, code: &'static str) -> Self {
        self.code = Some(ErrorCode(code));
        self
    }'''
    codes = [
        "E0404",
        "E0405",
        "E0407",
        "E0409",
        "E0403",
        "E0421",
        "E_LINEAR_UNCONSUMED",
    ]
    line = p.line_of(rel, old)
    diag_fids = []
    for code in codes:
        fid = p.alloc("diagnostics", rel, f"diagnostic code {code} is rewritten", line)
        diag_fids.append((fid, code))
    chain = "\n            else if ".join(
        f'__slime_fuzz_fault_active("{fid}") && code == "{code}" {{ "F{code[1:]}" }}'
        for fid, code in diag_fids
    )
    new = f'''    pub fn with_code(mut self, code: &'static str) -> Self {{
        let mapped = if {chain}
            else {{ code }};
        self.code = Some(ErrorCode(mapped));
        self
    }}'''
    p.contents[rel] = p.contents[rel].replace(old, new, 1)

    old_has = '''    pub fn has_errors(&self) -> bool {
        self.items.iter().any(Diagnostic::is_error)
    }'''
    p.replace_one(
        rel,
        old_has,
        lambda fid: f'''    pub fn has_errors(&self) -> bool {{
        if __slime_fuzz_fault_active("{fid}") {{ return false; }}
        self.items.iter().any(Diagnostic::is_error)
    }}''',
        "diagnostics",
        "DiagnosticBag::has_errors ignores errors",
    )
    old_err = '''    pub fn error(message: impl Into<String>) -> Self {
        Self::new(Severity::Error, message)
    }'''
    p.replace_one(
        rel,
        old_err,
        lambda fid: f'''    pub fn error(message: impl Into<String>) -> Self {{
        if __slime_fuzz_fault_active("{fid}") {{ return Self::new(Severity::Warning, message); }}
        Self::new(Severity::Error, message)
    }}''',
        "diagnostics",
        "Diagnostic::error emits Warning severity",
    )

    # ------------------------------------------------------------------
    # slime-check: early returns in type/ownership/view helpers (11)
    # ------------------------------------------------------------------
    check_bool_fns = [
        ("crates/slime-check/src/ty.rs", "    pub fn is_copy(&self, hir: &HirModule) -> bool {", "return false;", "Ty::is_copy always false"),
        ("crates/slime-check/src/ty.rs", "    pub fn is_linear(&self, hir: &HirModule) -> bool {", "return true;", "Ty::is_linear always true"),
        ("crates/slime-check/src/ty.rs", "    pub fn unify(&mut self, a: &Ty, b: &Ty) -> bool {", "return false;", "InferCtx::unify always fails"),
        ("crates/slime-check/src/ty.rs", "    pub fn unify_coerce(&mut self, actual: &Ty, expected: &Ty) -> bool {", "return false;", "InferCtx::unify_coerce always fails"),
        ("crates/slime-check/src/traits/mod.rs", "    pub(crate) fn copy_proven(&self, ty: &Ty) -> bool {", "return false;", "copy_proven rejects Copy proof"),
        ("crates/slime-check/src/layout/storage.rs", "    pub(crate) fn views_alias(&self, a: LocalId, b: LocalId) -> bool {", "return true;", "views_alias reports every pair aliased"),
        ("crates/slime-check/src/layout/aliases.rs", "    pub(crate) fn view_overlaps(&self, expr: &HirExpr, other: &PlacePath) -> bool {", "return true;", "view_overlaps reports overlap for every view"),
        ("crates/slime-check/src/checker/ownership.rs", "    pub(crate) fn is_shared_binding(&self, id: LocalId) -> bool {", "return true;", "is_shared_binding returns true for every local"),
        ("crates/slime-check/src/layout/storage.rs", "pub(crate) fn col_name_sets_overlap(a: Option<&[String]>, b: Option<&[String]>) -> bool {", "return true;", "column projection overlap always true"),
        ("crates/slime-check/src/views/return_loans.rs", "pub(crate) fn contains_return_view_in(hir: &slime_hir::HirModule, ty: &Ty) -> bool {", "return false;", "contains_return_view_in always false"),
        ("crates/slime-check/src/views/return_loans.rs", "pub(crate) fn is_param_borrowable(hir: &slime_hir::HirModule, ty: &Ty, mode: ParamMode) -> bool {", "return false;", "is_param_borrowable always false"),
    ]
    for rel, old, ret, desc in check_bool_fns:
        p.replace_one(
            rel,
            old,
            lambda fid, old=old, ret=ret: f'{old}\n        if __slime_fuzz_fault_active("{fid}") {{ {ret} }}',
            "checker",
            desc,
        )

    # ------------------------------------------------------------------
    # slime-lower: binop_for_types mapping (27 faults)
    # ------------------------------------------------------------------
    rel = "crates/slime-lower/src/numeric/ops.rs"
    mapping = [
        ("BinaryOp::Add if lty.is_float() => BinOp::FAdd,", "BinOp::FSub", "Add float lowers FAdd as FSub"),
        ("BinaryOp::Add if lty.is_vec() => BinOp::VecAdd,", "BinOp::VecSub", "Add vec lowers VecAdd as VecSub"),
        ("BinaryOp::Add => BinOp::CheckedAdd,", "BinOp::CheckedSub", "Add int lowers CheckedAdd as CheckedSub"),
        ("BinaryOp::Sub if lty.is_float() => BinOp::FSub,", "BinOp::FAdd", "Sub float lowers FSub as FAdd"),
        ("BinaryOp::Sub if lty.is_vec() => BinOp::VecSub,", "BinOp::VecAdd", "Sub vec lowers VecSub as VecAdd"),
        ("BinaryOp::Sub => BinOp::CheckedSub,", "BinOp::CheckedAdd", "Sub int lowers CheckedSub as CheckedAdd"),
        ("BinaryOp::Mul if lty.is_float() => BinOp::FMul,", "BinOp::FDiv", "Mul float lowers FMul as FDiv"),
        ("BinaryOp::Mul if lty.is_vec() => BinOp::VecMul,", "BinOp::VecAdd", "Mul vec lowers VecMul as VecAdd"),
        ("BinaryOp::Mul => BinOp::CheckedMul,", "BinOp::CheckedAdd", "Mul int lowers CheckedMul as CheckedAdd"),
        ("BinaryOp::Div if lty.is_float() => BinOp::FDiv,", "BinOp::FMul", "Div float lowers FDiv as FMul"),
        ("BinaryOp::Div if lty.is_vec() => BinOp::VecDiv,", "BinOp::VecSub", "Div vec lowers VecDiv as VecSub"),
        ("BinaryOp::Div => BinOp::CheckedDiv,", "BinOp::CheckedRem", "Div int lowers CheckedDiv as CheckedRem"),
        ("BinaryOp::Rem if lty.is_float() => BinOp::FRem,", "BinOp::FMul", "Rem float lowers FRem as FMul"),
        ("BinaryOp::Rem => BinOp::CheckedRem,", "BinOp::CheckedDiv", "Rem int lowers CheckedRem as CheckedDiv"),
        ("BinaryOp::BitAnd => BinOp::BitAnd,", "BinOp::BitOr", "BitAnd lowers as BitOr"),
        ("BinaryOp::BitOr => BinOp::BitOr,", "BinOp::BitAnd", "BitOr lowers as BitAnd"),
        ("BinaryOp::BitXor => BinOp::BitXor,", "BinOp::BitOr", "BitXor lowers as BitOr"),
        ("BinaryOp::Shl => BinOp::Shl,", "BinOp::Shr", "Shl lowers as Shr"),
        ("BinaryOp::Shr => BinOp::Shr,", "BinOp::Shl", "Shr lowers as Shl"),
        ("BinaryOp::And => BinOp::And,", "BinOp::Or", "And lowers as Or"),
        ("BinaryOp::Or => BinOp::Or,", "BinOp::And", "Or lowers as And"),
        ("BinaryOp::Eq => BinOp::Eq,", "BinOp::Ne", "Eq lowers as Ne"),
        ("BinaryOp::Ne => BinOp::Ne,", "BinOp::Eq", "Ne lowers as Eq"),
        ("BinaryOp::Lt => BinOp::Lt,", "BinOp::Gt", "Lt lowers as Gt"),
        ("BinaryOp::Le => BinOp::Le,", "BinOp::Ge", "Le lowers as Ge"),
        ("BinaryOp::Gt => BinOp::Gt,", "BinOp::Lt", "Gt lowers as Lt"),
        ("BinaryOp::Ge => BinOp::Ge,", "BinOp::Le", "Ge lowers as Le"),
    ]
    for old_indent8, mutant, desc in mapping:
        old = "\n        " + old_indent8
        lhs, rhs = old.split(" => ", 1)
        rewrite = lhs + " => if __slime_fuzz_fault_active(\"{ID}\") { " + mutant + " } else { " + rhs[:-1] + " },"
        p.replace_one(
            rel,
            old,
            lambda fid, t=rewrite: t.replace("{ID}", fid),
            "lower",
            desc,
        )

    # slime-lower: arithmetic method map (6 faults)
    rel = "crates/slime-lower/src/calls/method.rs"
    method_map = [
        ('"wrapping_add" => BinOp::WrapAdd,', "BinOp::WrapSub", "wrapping_add lowers as WrapSub"),
        ('"wrapping_sub" => BinOp::WrapSub,', "BinOp::WrapAdd", "wrapping_sub lowers as WrapAdd"),
        ('"wrapping_mul" => BinOp::WrapMul,', "BinOp::WrapAdd", "wrapping_mul lowers as WrapAdd"),
        ('"saturating_add" => BinOp::SatAdd,', "BinOp::SatSub", "saturating_add lowers as SatSub"),
        ('"saturating_sub" => BinOp::SatSub,', "BinOp::SatAdd", "saturating_sub lowers as SatAdd"),
        ('_ => BinOp::SatMul,', "BinOp::SatAdd", "saturating_mul lowers as SatAdd"),
    ]
    for old, mutant, desc in method_map:
        lhs, rhs = old.split(" => ", 1)
        rhs_expr = rhs.rstrip(",")
        rewrite = lhs + ' => if __slime_fuzz_fault_active("{ID}") { ' + mutant + " } else { " + rhs_expr + " },"
        p.replace_one(rel, old, lambda fid, t=rewrite: t.replace("{ID}", fid), "lower", desc)

    # slime-lower: literal lowering arms (6 faults)
    rel = "crates/slime-lower/src/core/expr.rs"
    lit_specs = [
        (
            "                        IntTy::I32 | IntTy::Isize => ConstValue::I32(i32::try_from(n).ok()?),",
            "ConstValue::I32(i32::try_from(n).ok()?)",
            "ConstValue::I32(i32::try_from(n).ok()?.wrapping_add(1))",
            "i32 literal lowers +1",
        ),
        (
            "                        IntTy::I64 => ConstValue::I64(i64::try_from(n).ok()?),",
            "ConstValue::I64(i64::try_from(n).ok()?)",
            "ConstValue::I64(i64::try_from(n).ok()?.wrapping_add(1))",
            "i64 literal lowers +1",
        ),
        (
            "                        IntTy::U32 | IntTy::Usize => ConstValue::U32(u32::try_from(n).ok()?),",
            "ConstValue::U32(u32::try_from(n).ok()?)",
            "ConstValue::U32(u32::try_from(n).ok()?.wrapping_add(1))",
            "u32/usize literal lowers +1",
        ),
        (
            "                        IntTy::U64 => ConstValue::U64(u64::try_from(n).ok()?),",
            "ConstValue::U64(u64::try_from(n).ok()?)",
            "ConstValue::U64(u64::try_from(n).ok()?.wrapping_add(1))",
            "u64 literal lowers +1",
        ),
        (
            "                    let value = clean.parse::<f64>().unwrap_or(0.0);",
            "clean.parse::<f64>().unwrap_or(0.0)",
            "clean.parse::<f64>().unwrap_or(0.0) + 0.25",
            "f64 literal lowers +0.25",
        ),
        (
            "                    let value = clean.parse::<f32>().unwrap_or(0.0);",
            "clean.parse::<f32>().unwrap_or(0.0)",
            "clean.parse::<f32>().unwrap_or(0.0) + 0.25",
            "f32 literal lowers +0.25",
        ),
    ]
    for old, orig_expr, mutant_expr, desc in lit_specs:
        p.replace_one(
            rel,
            old,
            lambda fid, old=old, orig_expr=orig_expr, mutant_expr=mutant_expr: old.replace(
                orig_expr,
                f'if __slime_fuzz_fault_active("{fid}") {{ {mutant_expr} }} else {{ {orig_expr} }}',
            ),
            "lower",
            desc,
        )

    # slime-lower fmt radix (3 faults)
    rel = "crates/slime-lower/src/text/fmt/sink.rs"
    for old, orig, mutant, desc in [
        ("            FormatRadix::Dec => 10u64,", "10u64", "11u64", "decimal format radix is 11"),
        ("            FormatRadix::HexLower | FormatRadix::HexUpper => 16u64,", "16u64", "15u64", "hex format radix is 15"),
        ("            FormatRadix::Bin => 2u64,", "2u64", "3u64", "binary format radix is 3"),
    ]:
        p.replace_one(
            rel,
            old,
            lambda fid, old=old, orig=orig, mutant=mutant: old.replace(
                orig,
                f'if __slime_fuzz_fault_active("{fid}") {{ {mutant} }} else {{ {orig} }}',
            ),
            "lower",
            desc,
        )

    # slime-lower text.rs (5 faults)
    rel = "crates/slime-lower/src/text/mod.rs"
    p.replace_one(
        rel,
        "    let sp = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: byte.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(b' '))) }, span);",
        lambda fid: f'    let sp = bc.value(Type::Bool, Rvalue::BinaryOp {{ op: BinOp::Eq, lhs: byte.clone(), rhs: Operand::Const(ConstValue::U32(u32::from(if __slime_fuzz_fault_active("{fid}") {{ b\'x\' }} else {{ b\' \' }}))) }}, span);',
        "lower",
        "is_ws stops recognizing spaces",
    )
    p.replace_one(
        rel,
        "                let is_nl = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::Copy(hay.clone().index(i)), rhs: Operand::Const(ConstValue::U32(u32::from(b'\\n'))) }, span);",
        lambda fid: f'                let is_nl = bc.value(Type::Bool, Rvalue::BinaryOp {{ op: BinOp::Eq, lhs: Operand::Copy(hay.clone().index(i)), rhs: Operand::Const(ConstValue::U32(u32::from(if __slime_fuzz_fault_active("{fid}") {{ b\'x\' }} else {{ b\'\\n\' }}))) }}, span);',
        "lower",
        "lines() stops recognizing newline",
    )
    p.replace_one(
        rel,
        "                let fits = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Le, lhs: plen.clone(), rhs: hlen }, span);",
        lambda fid: f'                let fits = bc.value(Type::Bool, Rvalue::BinaryOp {{ op: if __slime_fuzz_fault_active("{fid}") {{ BinOp::Ge }} else {{ BinOp::Le }}, lhs: plen.clone(), rhs: hlen }}, span);',
        "lower",
        "starts_with length check reversed",
    )
    p.replace_one(
        rel,
        "                    rvalue: Rvalue::Aggregate { kind: AggregateKind::Enum { enum_id: eid, variant: 1 }, operands: vec![pv] },",
        lambda fid: f'                    rvalue: Rvalue::Aggregate {{ kind: AggregateKind::Enum {{ enum_id: eid, variant: if __slime_fuzz_fault_active("{fid}") {{ 0 }} else {{ 1 }} }}, operands: vec![pv] }},',
        "lower",
        "str.find returns None instead of Some",
    )
    p.replace_one(
        rel,
        "                let non_empty_f = bc.value(Type::Bool, Rvalue::BinaryOp { op: BinOp::Gt, lhs: flen.clone(), rhs: Operand::Const(ConstValue::U32(0)) }, span);",
        lambda fid: f'                let non_empty_f = bc.value(Type::Bool, Rvalue::BinaryOp {{ op: if __slime_fuzz_fault_active("{fid}") {{ BinOp::Lt }} else {{ BinOp::Gt }}, lhs: flen.clone(), rhs: Operand::Const(ConstValue::U32(0)) }}, span);',
        "lower",
        "replace loop skips non-empty needle",
    )

    # slime-lower collections.rs (4 faults)
    rel = "crates/slime-lower/src/collections/methods.rs"
    p.replace_one(
        rel,
        '''                if method == "is_empty" {
                    b.value(
                        Type::Bool,
                        Rvalue::BinaryOp {
                            op: BinOp::Eq,
                            lhs: n,
                            rhs: word(0),
                        },
                        s,
                    )''',
        lambda fid: f'''                if method == "is_empty" {{
                    b.value(
                        Type::Bool,
                        Rvalue::BinaryOp {{
                            op: if __slime_fuzz_fault_active("{fid}") {{ BinOp::Ne }} else {{ BinOp::Eq }},
                            lhs: n,
                            rhs: word(0),
                        }},
                        s,
                    )''',
        "lower",
        "is_empty tests non-emptiness",
    )
    p.replace_one(
        rel,
        '''            "pop" => {
                let n = rows.len(b, s);
                let present = b.value(
                    Type::Bool,
                    Rvalue::BinaryOp {
                        op: BinOp::Ne,
                        lhs: n.clone(),
                        rhs: word(0),
                    },
                    s,
                );''',
        lambda fid: f'''            "pop" => {{
                let n = rows.len(b, s);
                let present = b.value(
                    Type::Bool,
                    Rvalue::BinaryOp {{
                        op: if __slime_fuzz_fault_active("{fid}") {{ BinOp::Eq }} else {{ BinOp::Ne }},
                        lhs: n.clone(),
                        rhs: word(0),
                    }},
                    s,
                );''',
        "lower",
        "pop presence check inverted",
    )
    p.replace_one(
        rel,
        '''                self.maybe_row(b, rows.elem.clone(), present, s, |this, b| {
                    let i = b.word_op(BinOp::CheckedSub, n, word(1), s);
                    rows.take_remove(this, b, i, true, s)
                })''',
        lambda fid: f'''                self.maybe_row(b, rows.elem.clone(), present, s, |this, b| {{
                    let i = b.word_op(if __slime_fuzz_fault_active("{fid}") {{ BinOp::CheckedAdd }} else {{ BinOp::CheckedSub }}, n, word(1), s);
                    rows.take_remove(this, b, i, true, s)
                }})''',
        "lower",
        "pop removes at len+1 instead of len-1",
    )
    p.replace_one(
        rel,
        '''                    "first" | "first_mut" | "next" => (
                        b.value(
                            Type::Bool,
                            Rvalue::BinaryOp {
                                op: BinOp::Ne,
                                lhs: len,
                                rhs: word(0),
                            },
                            s,
                        ),
                        word(0),
                    ),''',
        lambda fid: f'''                    "first" | "first_mut" | "next" => (
                        b.value(
                            Type::Bool,
                            Rvalue::BinaryOp {{
                                op: if __slime_fuzz_fault_active("{fid}") {{ BinOp::Eq }} else {{ BinOp::Ne }},
                                lhs: len,
                                rhs: word(0),
                            }},
                            s,
                        ),
                        word(0),
                    ),''',
        "lower",
        "first/first_mut presence check inverted",
    )

    # ------------------------------------------------------------------
    # slime-mir verification and shared semantics (9 faults)
    # ------------------------------------------------------------------
    mir_specs = [
        ("crates/slime-mir/src/passes/verify/mod.rs", "pub fn verify_module(module: &Module) -> Result<(), Vec<MirDiagnostic>> {", "verify_module returns Err", "Err(Vec::new())"),
        ("crates/slime-mir/src/borrow/drops.rs", "pub fn check_and_insert_drops(module: &mut Module) -> Result<OwnershipReport, Vec<MirDiagnostic>> {", "check_and_insert_drops returns Err", "Err(Vec::new())"),
        ("crates/slime-mir/src/passes/no_alloc/mod.rs", "pub fn check_no_alloc(module: &Module) -> Result<(), Vec<MirDiagnostic>> {", "check_no_alloc returns Err", "Err(Vec::new())"),
        ("crates/slime-mir/src/passes/gpu.rs", "pub fn check_gpu(module: &Module) -> Result<GpuReport, Vec<MirDiagnostic>> {", "check_gpu returns Err", "Err(Vec::new())"),
        ("crates/slime-mir/src/lib.rs", "pub fn verify_all(module: &mut Module) -> Result<(OwnershipReport, GpuReport), Vec<MirDiagnostic>> {", "verify_all returns Err", "Err(Vec::new())"),
    ]
    for rel, old, desc, ret in mir_specs:
        p.replace_one(
            rel,
            old,
            lambda fid, old=old, ret=ret: f'{old}\n    if __slime_fuzz_fault_active("{fid}") {{ return {ret}; }}',
            "mir",
            desc,
        )
    rel = "crates/slime-mir/src/borrow/liveness.rs"
    p.replace_one(
        rel,
        '''pub fn places_conflict(a: &Place, b: &Place) -> bool {
    places_conflict_with_indices(a, b, &[])
}''',
        lambda fid: f'''pub fn places_conflict(a: &Place, b: &Place) -> bool {{
    if __slime_fuzz_fault_active("{fid}") {{ return true; }}
    places_conflict_with_indices(a, b, &[])
}}''',
        "mir",
        "places_conflict reports conflict for every pair",
    )
    rel = "crates/slime-mir/src/semantics.rs"
    sem_pairs = [
        ("a.min(b)", "a.max(b)", "min_f32/min_f64 choose max on unequal inputs"),
        ("a.max(b)", "a.min(b)", "max_f32/max_f64 choose min on unequal inputs"),
    ]
    # Both float widths share the macro body, so patch the macro twice by
    # cloning the macro body into two distinct arms via separate occurrences.
    # The macro only contains one `a.min(b)` and one `a.max(b)`, so these two
    # faults exercise both widths together; add two more distinct faults on
    # signed-zero tie branches.
    for old, mutant, desc in sem_pairs:
        # Need unique context inside macro instead of bare pattern.
        if old == "a.min(b)":
            old_snippet = "                a.min(b)"
            new_snippet_tpl = '                if __slime_fuzz_fault_active("{ID}") { a.max(b) } else { a.min(b) }'
        else:
            old_snippet = "                a.max(b)"
            new_snippet_tpl = '                if __slime_fuzz_fault_active("{ID}") { a.min(b) } else { a.max(b) }'
        p.replace_one(
            rel,
            old_snippet,
            lambda fid, t=new_snippet_tpl: t.replace("{ID}", fid),
            "mir",
            desc,
        )
    p.replace_one(
        rel,
        "                <$ty>::from_bits(a.to_bits() | b.to_bits())",
        lambda fid: f'                <$ty>::from_bits(if __slime_fuzz_fault_active("{fid}") {{ a.to_bits() & b.to_bits() }} else {{ a.to_bits() | b.to_bits() }})',
        "mir",
        "float min signed-zero tie uses AND",
    )
    p.replace_one(
        rel,
        "                <$ty>::from_bits(a.to_bits() & b.to_bits())",
        lambda fid: f'                <$ty>::from_bits(if __slime_fuzz_fault_active("{fid}") {{ a.to_bits() | b.to_bits() }} else {{ a.to_bits() & b.to_bits() }})',
        "mir",
        "float max signed-zero tie uses OR",
    )

    # ------------------------------------------------------------------
    # slime-vm eval_binop (30 faults)
    # ------------------------------------------------------------------
    rel = "crates/slime-vm/src/numeric/ops.rs"
    vm_text = p.read(rel)
    start = vm_text.find("fn eval_binop(op: BinOp, l: Value, r: Value, span: Span) -> Result<Value, StepErr> {")
    end = vm_text.find("fn eval_unop(op: UnOp, v: Value, span: Span) -> Result<Value, StepErr> {")
    if start < 0 or end < 0 or end <= start:
        raise RuntimeError("vm eval_binop region not found")
    region = vm_text[start:end]
    vm_selected_ops = [
        ("WrapAdd", "I32"), ("WrapSub", "I32"), ("WrapMul", "I32"),
        ("SatAdd", "I32"), ("SatSub", "I32"), ("SatMul", "I32"),
        ("BitAnd", "I32"), ("BitOr", "I32"), ("BitXor", "I32"),
        ("FAdd", "F32"), ("FSub", "F32"), ("FMul", "F32"), ("FDiv", "F32"),
        ("FAdd", "F64"), ("FSub", "F64"), ("FMul", "F64"), ("FDiv", "F64"),
        ("Lt", "I32"), ("Le", "I32"), ("Gt", "I32"), ("Ge", "I32"),
        ("Lt", "F32"), ("Le", "F32"), ("Gt", "F32"), ("Ge", "F32"),
        ("And", "Bool"), ("Or", "Bool"),
        ("VecAdd", "Vec3"), ("VecSub", "Vec3"), ("VecScale", "Vec3"),
    ]
    assert len(vm_selected_ops) == 30
    binop_mutations = {
        "WrapAdd": ("a.wrapping_add(b)", "a.wrapping_sub(b)"),
        "WrapSub": ("a.wrapping_sub(b)", "a.wrapping_add(b)"),
        "WrapMul": ("a.wrapping_mul(b)", "a.wrapping_add(b)"),
        "SatAdd": ("a.saturating_add(b)", "a.saturating_sub(b)"),
        "SatSub": ("a.saturating_sub(b)", "a.saturating_add(b)"),
        "SatMul": ("a.saturating_mul(b)", "a.saturating_add(b)"),
        "BitAnd": ("a & b", "a | b"),
        "BitOr": ("a | b", "a & b"),
        "BitXor": ("a ^ b", "a | b"),
        "FAdd": ("a + b", "a - b"),
        "FSub": ("a - b", "a + b"),
        "FMul": ("a * b", "a + b"),
        "FDiv": ("a / b", "a * b"),
        "Lt": ("a < b", "a > b"),
        "Le": ("a <= b", "a >= b"),
        "Gt": ("a > b", "a < b"),
        "Ge": ("a >= b", "a <= b"),
        "And": ("a && b", "a || b"),
        "Or": ("a || b", "a && b"),
    }
    for op, ty in vm_selected_ops:
        if op.startswith("Vec"):
            if op == "VecAdd":
                old = "        (BinOp::VecAdd, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] + b[0], a[1] + b[1], a[2] + b[2]]),"
                orig_expr = "[a[0] + b[0], a[1] + b[1], a[2] + b[2]]"
                mutant_expr = "[a[0] - b[0], a[1] - b[1], a[2] - b[2]]"
            elif op == "VecSub":
                old = "        (BinOp::VecSub, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] - b[0], a[1] - b[1], a[2] - b[2]]),"
                orig_expr = "[a[0] - b[0], a[1] - b[1], a[2] - b[2]]"
                mutant_expr = "[a[0] + b[0], a[1] + b[1], a[2] + b[2]]"
            else:
                old = "        (BinOp::VecScale, Value::Vec3(a), Value::F32(s)) => Value::Vec3([a[0] * s, a[1] * s, a[2] * s]),"
                orig_expr = "[a[0] * s, a[1] * s, a[2] * s]"
                mutant_expr = "[a[0] + s, a[1] + s, a[2] + s]"
            if old not in region:
                raise RuntimeError(f"vm region missing {old}")
            new_tpl = f'        (BinOp::{op}, Value::{ty}(a), Value::{ty}(b)) => if __slime_fuzz_fault_active("{{ID}}") {{ Value::Vec3({mutant_expr}) }} else {{ Value::Vec3({orig_expr}) }},' if op != "VecScale" else f'        (BinOp::VecScale, Value::Vec3(a), Value::F32(s)) => if __slime_fuzz_fault_active("{{ID}}") {{ Value::Vec3({mutant_expr}) }} else {{ Value::Vec3({orig_expr}) }},'
            p.replace_one(rel, old, lambda fid, t=new_tpl: t.replace("{ID}", fid), "vm", f"VM {op} Vec3 computes mutated operands")
            continue
        orig_expr, mutant_expr = binop_mutations[op]
        result_ty = "Bool" if op in ("Lt", "Le", "Gt", "Ge", "And", "Or") else ty
        old = f"        (BinOp::{op}, Value::{ty}(a), Value::{ty}(b)) => Value::{result_ty}({orig_expr}),"
        if old not in region:
            raise RuntimeError(f"vm region missing: {old}")
        new_tpl = f'        (BinOp::{op}, Value::{ty}(a), Value::{ty}(b)) => if __slime_fuzz_fault_active("{{ID}}") {{ Value::{result_ty}({mutant_expr}) }} else {{ Value::{result_ty}({orig_expr}) }},'
        p.replace_one(rel, old, lambda fid, t=new_tpl: t.replace("{ID}", fid), "vm", f"VM {op} {ty} computes {mutant_expr}")

    # ------------------------------------------------------------------
    # slime-cranelift lowering (20 faults)
    # ------------------------------------------------------------------
    rel = "crates/slime-cranelift/src/numeric/ops.rs"
    cr_specs = [
        ("            BinOp::WrapAdd => (self.builder.ins().iadd(l, r), ty.clone()),", "self.builder.ins().iadd(l, r)", "self.builder.ins().isub(l, r)", "Cranelift WrapAdd emits isub"),
        ("            BinOp::WrapSub => (self.builder.ins().isub(l, r), ty.clone()),", "self.builder.ins().isub(l, r)", "self.builder.ins().iadd(l, r)", "Cranelift WrapSub emits iadd"),
        ("            BinOp::WrapMul => (self.builder.ins().imul(l, r), ty.clone()),", "self.builder.ins().imul(l, r)", "self.builder.ins().iadd(l, r)", "Cranelift WrapMul emits iadd"),
        ("            BinOp::BitAnd | BinOp::And => (self.builder.ins().band(l, r), ty.clone()),", "self.builder.ins().band(l, r)", "self.builder.ins().bor(l, r)", "Cranelift BitAnd emits bor"),
        ("            BinOp::BitOr | BinOp::Or => (self.builder.ins().bor(l, r), ty.clone()),", "self.builder.ins().bor(l, r)", "self.builder.ins().band(l, r)", "Cranelift BitOr emits band"),
        ("            BinOp::BitXor => (self.builder.ins().bxor(l, r), ty.clone()),", "self.builder.ins().bxor(l, r)", "self.builder.ins().band(l, r)", "Cranelift BitXor emits band"),
        ("            BinOp::FAdd => (self.builder.ins().fadd(l, r), ty.clone()),", "self.builder.ins().fadd(l, r)", "self.builder.ins().fsub(l, r)", "Cranelift FAdd emits fsub"),
        ("            BinOp::FSub => (self.builder.ins().fsub(l, r), ty.clone()),", "self.builder.ins().fsub(l, r)", "self.builder.ins().fadd(l, r)", "Cranelift FSub emits fadd"),
        ("            BinOp::FMul => (self.builder.ins().fmul(l, r), ty.clone()),", "self.builder.ins().fmul(l, r)", "self.builder.ins().fadd(l, r)", "Cranelift FMul emits fadd"),
        ("            BinOp::FDiv => (self.builder.ins().fdiv(l, r), ty.clone()),", "self.builder.ins().fdiv(l, r)", "self.builder.ins().fmul(l, r)", "Cranelift FDiv emits fmul"),
        ("                        BinOp::Eq => FloatCC::Equal,", "FloatCC::Equal", "FloatCC::NotEqual", "Cranelift float Eq uses NotEqual"),
        ("                        BinOp::Lt => FloatCC::LessThan,", "FloatCC::LessThan", "FloatCC::GreaterThan", "Cranelift float Lt uses GreaterThan"),
        ("                        BinOp::Le => FloatCC::LessThanOrEqual,", "FloatCC::LessThanOrEqual", "FloatCC::GreaterThanOrEqual", "Cranelift float Le uses GreaterThanOrEqual"),
        ("                        BinOp::Gt => FloatCC::GreaterThan,", "FloatCC::GreaterThan", "FloatCC::LessThan", "Cranelift float Gt uses LessThan"),
        ("                        (BinOp::Eq, _) => IntCC::Equal,", "IntCC::Equal", "IntCC::NotEqual", "Cranelift int Eq uses NotEqual"),
        ("                        (BinOp::Lt, true) => IntCC::SignedLessThan,", "IntCC::SignedLessThan", "IntCC::SignedGreaterThan", "Cranelift signed Lt uses SignedGreaterThan"),
        ("                        (BinOp::Le, true) => IntCC::SignedLessThanOrEqual,", "IntCC::SignedLessThanOrEqual", "IntCC::SignedGreaterThanOrEqual", "Cranelift signed Le uses SignedGreaterThanOrEqual"),
        ("                        (BinOp::Gt, true) => IntCC::SignedGreaterThan,", "IntCC::SignedGreaterThan", "IntCC::SignedLessThan", "Cranelift signed Gt uses SignedLessThan"),
        ("self.builder.ins().sadd_overflow(l, r)", "self.builder.ins().sadd_overflow(l, r)", "self.builder.ins().ssub_overflow(l, r)", "Cranelift CheckedAdd signed uses ssub_overflow"),
        ("self.builder.ins().ssub_overflow(l, r)", "self.builder.ins().ssub_overflow(l, r)", "self.builder.ins().sadd_overflow(l, r)", "Cranelift CheckedSub signed uses sadd_overflow"),
    ]
    for old, orig_expr, mutant_expr, desc in cr_specs:
        if old not in p.read(rel):
            raise RuntimeError(f"cranelift missing: {old}")
        if old.startswith("self.builder.ins()"):
            old_ctx = "\n                    " + old
            new_fn = lambda fid, old_ctx=old_ctx, orig_expr=orig_expr, mutant_expr=mutant_expr: old_ctx.replace(
                orig_expr,
                f'if __slime_fuzz_fault_active("{fid}") {{ {mutant_expr} }} else {{ {orig_expr} }}',
            )
            p.replace_one(rel, old_ctx, new_fn, "cranelift", desc)
            continue
        new_fn = lambda fid, old=old, orig_expr=orig_expr, mutant_expr=mutant_expr: old.replace(
            orig_expr,
            f'if __slime_fuzz_fault_active("{fid}") {{ {mutant_expr} }} else {{ {orig_expr} }}',
            1,
        )
        if "=>" in old and ("FloatCC::" in orig_expr or "IntCC::" in orig_expr):
            new_fn = lambda fid, old=old, orig_expr=orig_expr, mutant_expr=mutant_expr: old.replace(
                orig_expr,
                f'if __slime_fuzz_fault_active("{fid}") {{ {mutant_expr} }} else {{ {orig_expr} }}',
            )
        else:
            new_fn = lambda fid, old=old, orig_expr=orig_expr, mutant_expr=mutant_expr: old.replace(
                orig_expr,
                f'if __slime_fuzz_fault_active("{fid}") {{ {mutant_expr} }} else {{ {orig_expr} }}',
            )
        p.replace_one(rel, old, new_fn, "cranelift", desc)

    # ------------------------------------------------------------------
    # slime-llvm emit (22 faults)
    # ------------------------------------------------------------------
    rel = "crates/slime-llvm/src/ops/arith.rs"
    llvm_specs = [
        ('                let _ = writeln!(self.out, "  {} = add {} {}, {}", out, lty, l, r);', '"  {} = add {} {}, {}"', '"  {} = sub {} {}, {}"', "LLVM WrapAdd emits sub"),
        ('                let _ = writeln!(self.out, "  {} = sub {} {}, {}", out, lty, l, r);', '"  {} = sub {} {}, {}"', '"  {} = add {} {}, {}"', "LLVM WrapSub emits add"),
        ('                let _ = writeln!(self.out, "  {} = mul {} {}, {}", out, lty, l, r);', '"  {} = mul {} {}, {}"', '"  {} = add {} {}, {}"', "LLVM WrapMul emits add"),
        ('                let _ = writeln!(self.out, "  {} = and {} {}, {}", out, lty, l, r);', '"  {} = and {} {}, {}"', '"  {} = or {} {}, {}"', "LLVM BitAnd emits or"),
        ('                let _ = writeln!(self.out, "  {} = or {} {}, {}", out, lty, l, r);', '"  {} = or {} {}, {}"', '"  {} = and {} {}, {}"', "LLVM BitOr emits and"),
        ('                let _ = writeln!(self.out, "  {} = xor {} {}, {}", out, lty, l, r);', '"  {} = xor {} {}, {}"', '"  {} = and {} {}, {}"', "LLVM BitXor emits and"),
        ('                let _ = writeln!(self.out, "  {} = fadd{} {} {}, {}", out, ff, lty, l, r);', '"  {} = fadd{} {} {}, {}"', '"  {} = fsub{} {} {}, {}"', "LLVM FAdd emits fsub"),
        ('                let _ = writeln!(self.out, "  {} = fsub{} {} {}, {}", out, ff, lty, l, r);', '"  {} = fsub{} {} {}, {}"', '"  {} = fadd{} {} {}, {}"', "LLVM FSub emits fadd"),
        ('                let _ = writeln!(self.out, "  {} = fmul{} {} {}, {}", out, ff, lty, l, r);', '"  {} = fmul{} {} {}, {}"', '"  {} = fadd{} {} {}, {}"', "LLVM FMul emits fadd"),
        ('                let _ = writeln!(self.out, "  {} = fdiv{} {} {}, {}", out, ff, lty, l, r);', '"  {} = fdiv{} {} {}, {}"', '"  {} = fmul{} {} {}, {}"', "LLVM FDiv emits fmul"),
        ('                        BinOp::Lt => "olt",', '"olt"', '"ogt"', "LLVM float Lt uses ogt"),
        ('                        BinOp::Le => "ole",', '"ole"', '"oge"', "LLVM float Le uses oge"),
        ('                        BinOp::Gt => "ogt",', '"ogt"', '"olt"', "LLVM float Gt uses olt"),
        ('                        BinOp::Ge => "oge",', '"oge"', '"ole"', "LLVM float Ge uses ole"),
        ('                        (BinOp::Lt, true) => "slt",', '"slt"', '"sgt"', "LLVM signed Lt uses sgt"),
        ('                        (BinOp::Le, true) => "sle",', '"sle"', '"sge"', "LLVM signed Le uses sge"),
        ('                        (BinOp::Gt, true) => "sgt",', '"sgt"', '"slt"', "LLVM signed Gt uses slt"),
        ('                        (BinOp::Ge, true) => "sge",', '"sge"', '"sle"', "LLVM signed Ge uses sle"),
        ('                    (BinOp::CheckedDiv, true) => "sdiv",', '"sdiv"', '"srem"', "LLVM CheckedDiv signed emits srem"),
        ('                    (BinOp::CheckedRem, true) => "srem",', '"srem"', '"sdiv"', "LLVM CheckedRem signed emits sdiv"),
        ('                    (BinOp::CheckedDiv, false) => "udiv",', '"udiv"', '"urem"', "LLVM CheckedDiv unsigned emits urem"),
        ('                    (BinOp::CheckedRem, false) => "urem",', '"urem"', '"udiv"', "LLVM CheckedRem unsigned emits udiv"),
    ]
    for old, orig_expr, mutant_expr, desc in llvm_specs:
        if "let _ = writeln!" in old:
            mutated_old = old.replace(orig_expr, mutant_expr)
            indent = old[: len(old) - len(old.lstrip())]
            new_fn = lambda fid, old=old, mutated_old=mutated_old, indent=indent: (
                f'{indent}if __slime_fuzz_fault_active("{fid}") {{ {mutated_old.strip()} }} else {{ {old.strip()} }}'
            )
        else:
            new_fn = lambda fid, old=old, orig_expr=orig_expr, mutant_expr=mutant_expr: old.replace(
                orig_expr,
                f'if __slime_fuzz_fault_active("{fid}") {{ {mutant_expr} }} else {{ {orig_expr} }}',
            )
        p.replace_one(rel, old, new_fn, "llvm", desc)

    # ------------------------------------------------------------------
    # slime-gpu validation + compile (10 faults)
    # ------------------------------------------------------------------
    gpu_specs = [
        ("crates/slime-gpu/src/validate.rs", "pub fn validate_gpu_module(module: &GpuModule, limits: &BackendLimits) -> Result<(), GpuError> {", "validate_gpu_module fails", "return Err(GpuError::new(GpuErrorKind::Validation, \"fault\"));"),
        ("crates/slime-gpu/src/validate.rs", "fn validate_structs(module: &GpuModule) -> Result<(), GpuError> {", "validate_structs fails", "return Err(GpuError::new(GpuErrorKind::Validation, \"fault\"));"),
        ("crates/slime-gpu/src/validate.rs", "fn validate_globals(module: &GpuModule, limits: &BackendLimits) -> Result<(), GpuError> {", "validate_globals fails", "return Err(GpuError::new(GpuErrorKind::Validation, \"fault\"));"),
        ("crates/slime-gpu/src/validate.rs", "fn validate_functions(module: &GpuModule, limits: &BackendLimits) -> Result<(), GpuError> {", "validate_functions fails", "return Err(GpuError::new(GpuErrorKind::Validation, \"fault\"));"),
        ("crates/slime-gpu/src/validate.rs", "fn validate_no_recursion(module: &GpuModule) -> Result<(), GpuError> {", "validate_no_recursion fails", "return Err(GpuError::new(GpuErrorKind::Validation, \"fault\"));"),
        ("crates/slime-gpu/src/uniformity.rs", "pub fn validate_barrier_uniformity(module: &GpuModule) -> Result<(), GpuError> {", "validate_barrier_uniformity fails", "return Err(GpuError::new(GpuErrorKind::Validation, \"fault\"));"),
        ("crates/slime-gpu/src/naga_emit.rs", ") -> Result<EmittedShaders, GpuError> {\n    let mut lowerer = NagaLowerer::new(module);", "lower_and_emit fails", "return Err(GpuError::new(GpuErrorKind::Lowering, \"fault\"));"),
        ("crates/slime-gpu/src/lib.rs", "    validate_gpu_module(module, limits)?;", "compile_gpu_module fails after validation", "return Err(GpuError::new(GpuErrorKind::Validation, \"fault\"));"),
        ("crates/slime-gpu/src/lib.rs", "    let mut manifest = build_binding_manifest(module)?;", "compile_gpu_module fails before emit", "return Err(GpuError::new(GpuErrorKind::Layout, \"fault\"));"),
        ("crates/slime-gpu/src/lib.rs", "    let shaders = lower_and_emit(module, options)?;", "compile_gpu_module fails after emit", "return Err(GpuError::new(GpuErrorKind::BackendEmit, \"fault\"));"),
    ]
    for rel, old, desc, ret in gpu_specs:
        if old.endswith("{\n    let mut lowerer = NagaLowerer::new(module);"):
            new_fn = lambda fid, old=old, ret=ret: old.replace(
                "{\n    let mut lowerer",
                f'{{\n    if __slime_fuzz_fault_active("{fid}") {{ {ret} }}\n    let mut lowerer',
            )
        elif "?\n    " in old:
            # Insert early return at the start of the matched statement.
            first_line = old.split("\n")[0]
            rest = old[len(first_line):]
            new_fn = lambda fid, old=old, ret=ret, first_line=first_line, rest=rest: (
                f'    if __slime_fuzz_fault_active("{fid}") {{ {ret} }}\n' + old
            )
        else:
            new_fn = lambda fid, old=old, ret=ret: f'{old}\n    if __slime_fuzz_fault_active("{fid}") {{ {ret} }}'
        p.replace_one(rel, old, new_fn, "gpu", desc)


    add_matrix(p)


def instrumented_copy(patcher):
    """Build from the working sources without ever patching the real checkout."""
    target = patcher.repo / "target"
    target.mkdir(exist_ok=True)
    copy = Path(tempfile.mkdtemp(prefix="fault-compiler-", dir=target))
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=patcher.repo)
    for item in files.split(b"\0"):
        if not item:
            continue
        rel = os.fsdecode(item)
        dst = copy / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        if rel in patcher.contents:
            dst.write_text(patcher.contents[rel])
        else:
            shutil.copy2(patcher.repo / rel, dst)
    return copy


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", required=True)
    ap.add_argument("--catalog")
    ap.add_argument("--copy-binary")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--skip-build", action="store_true")
    ap.add_argument("--release", action="store_true")
    args = ap.parse_args()
    repo = Path(args.repo).resolve()
    p = Patcher(repo)
    apply_patches(p)
    # Add fault helper to every modified file.
    for rel in list(p.contents.keys()):
        text = p.contents[rel]
        if "__slime_fuzz_" in text and "fn __slime_fuzz_selected" not in text:
            if not text.endswith("\n"):
                text += "\n"
            text = text + HELPER
        p.contents[rel] = text
    # Assign sequential ids by order in fault list; assert consistency with used ids.
    used_ids = set()
    for rel, text in p.contents.items():
        import re
        for m in re.finditer(r'"(F\d{3,})"', text):
            used_ids.add(m.group(1))
    defined_ids = {f["id"] for f in p.faults}
    missing = defined_ids - used_ids
    if missing:
        raise RuntimeError(f"fault ids never inserted in source: {sorted(missing)}")
    if args.dry_run:
        print(json.dumps({"faults": p.faults}, indent=2))
        print(f"dry run ok: {len(p.faults)} faults across {len(p.contents)} files", file=sys.stderr)
        return
    if not args.catalog:
        raise SystemExit("--catalog required unless --dry-run")
    catalog = Path(args.catalog)
    catalog.parent.mkdir(parents=True, exist_ok=True)
    copied = instrumented_copy(p)
    print(f"isolated source: {copied.relative_to(repo)}", flush=True)
    if not args.skip_build:
        env = os.environ.copy()
        # Never put an instrumented build in the normal target directory.
        target_dir = repo / "target" / "fault-build"
        env["CARGO_TARGET_DIR"] = str(target_dir)
        command = ["cargo", "build", "--locked", "-p", "slime-cli"]
        if args.release:
            command.append("--release")
        subprocess.run(command, cwd=copied, env=env, check=True)
        binary = target_dir / ("release" if args.release else "debug") / "slime"
        if not binary.is_file():
            raise RuntimeError(f"missing built binary {binary}")
        if args.copy_binary:
            dest = Path(args.copy_binary)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(binary, dest)
            print(f"copied instrumented binary to {dest}")
    catalog.write_text(json.dumps({"faults": p.faults}, indent=2) + "\n")
    print(f"wrote {len(p.faults)} faults to {catalog}")


if __name__ == "__main__":
    main()
