"""Additional pass-local operator, type, diagnostic and literal mutations.

The first catalog is left in place. Its IDs and any surviving faults remain
replayable. Generate substitutions from compiler dispatch tables, leaving the
default arm unchanged. Each extra fault has a route to an independent probe.
"""

from itertools import permutations
import re


def substitute(patcher, stage, path, anchor, original, alternatives, route):
    """Change just one dispatch value at one checked source location."""
    source = patcher.read(path)
    if source.count(anchor) != 1:
        raise ValueError(f"{path}: expected one occurrence of {anchor!r}")
    replacements = []
    for replacement in alternatives:
        if original == replacement:
            continue
        description = f"{route} {original} -> {replacement}"
        fault = patcher.alloc(stage, path, description, patcher.line_of(path, anchor))
        replacements.append(f'"{fault}" => {replacement},')
    match = 'match __slime_fuzz_selected() { ' + ' '.join(replacements) + f' _ => {original} }}'
    patcher.contents[path] = source.replace(anchor, anchor.replace(original, match, 1), 1)


def operators(patcher):
    # Compose with the historical single-arm mutations without duplicating them.
    parser = "crates/slime-syntax/src/forms/expression/mod.rs"
    hir = "crates/slime-hir/src/forms/expression/mod.rs"
    for stage, path, pattern in [
        ("syntax", parser, r'if __slime_fuzz_fault_active\("F\d+"\) \{ BinaryOp::(\w+) \} else \{ BinaryOp::(\w+) \},'),
        ("hir", hir, r'__slime_fuzz_fault_active\("F\d+"\) && __fault_op == BinaryOp::(\w+) \{ BinaryOp::(\w+) \}'),
    ]:
        entries = list(re.finditer(pattern, patcher.read(path)))
        if len(entries) != 18:
            raise ValueError(f"{stage} binary operator inventory changed")
        names = {entry.group(1) for entry in entries}
        names.update(entry.group(2) for entry in entries)
        hir_arms = []
        for entry in entries:
            left, right = entry.groups()
            old, previous = (right, left) if stage == "syntax" else (left, right)
            anchor = entry.group(0)
            alternatives = sorted(names - {old, previous})
            if stage == "syntax":
                substitute(patcher, stage, path, anchor, f"BinaryOp::{old}",
                           [f"BinaryOp::{op}" for op in alternatives], "operators")
            else:
                for op in alternatives:
                    fault = patcher.alloc(stage, path, f"operators {old} -> {op}",
                                          patcher.line_of(path, anchor))
                    hir_arms.append(f'("{fault}", BinaryOp::{old}) => BinaryOp::{op},')
        if hir_arms:
            anchor = "let __fault_op = *op;"
            if patcher.read(path).count(anchor) != 1:
                raise ValueError("HIR binary lowering changed")
            patcher.contents[path] = patcher.read(path).replace(
                anchor, "let __fault_op = match (__slime_fuzz_selected(), *op) { "
                + " ".join(hir_arms) + " _ => *op };"
            )


def diagnostic_codes(patcher):
    path = "crates/slime-diagnostics/src/diagnostic.rs"
    anchor = "self.code = Some(ErrorCode(mapped));"
    codes = [
        "E0404", "E0405", "E0407", "E0409", "E0403", "E0421", "E_LINEAR_UNCONSUMED",
        "E_ALLOC_IN_NO_ALLOC", "E_GPU_DIVERGENT_BARRIER", "E_GPU_BINDING_ALIAS",
        "E0310", "E0315", "E0301", "E0319",
    ]
    # Wrong-code mutants preserve severity and source spans.
    arms = []
    for before in codes:
        for after in codes + ["E0302", "E0303"]:
            if before == after:
                continue
            fault = patcher.alloc("diagnostics", path, f"diagnostic {before} -> {after}",
                                  patcher.line_of(path, anchor))
            arms.append(f'("{fault}", "{before}") => "{after}",')
    source = patcher.read(path)
    if source.count(anchor) != 1:
        raise ValueError("diagnostic dispatch changed")
    patcher.contents[path] = source.replace(anchor, 'let mapped = match (__slime_fuzz_selected(), mapped) { '
                                            + ' '.join(arms) + ' _ => mapped };\n        ' + anchor)


def builtin_types(patcher):
    path = "crates/slime-check/src/ty.rs"
    anchor = "pub fn from_builtin(sym: BuiltinSym, args: Vec<Ty>) -> Option<Self> {"
    names = "I8 I16 I32 I64 Isize U8 U16 U32 U64 Usize Bool F32 F64 Char String Str".split()
    source = patcher.read(path)
    if source.count(anchor) != 1:
        raise ValueError("builtin type dispatch changed")
    arms = []
    for before, after in permutations(names, 2):
        fault = patcher.alloc("checker", path, f"builtin {before} -> {after}", patcher.line_of(path, anchor))
        arms.append(f'("{fault}", BuiltinSym::{before}) => BuiltinSym::{after},')
    patcher.contents[path] = source.replace(anchor, anchor + '\n        let sym = match (__slime_fuzz_selected(), sym) { '
                                            + ' '.join(arms) + ' _ => sym };')


def shader_operators(patcher):
    path = "crates/slime-gpu/src/naga_emit.rs"
    entries = re.findall(r"GpuBinaryOp::(\w+) => BinaryOperator::(\w+),", patcher.read(path))
    if len(entries) != 18:
        raise ValueError("GPU operator inventory changed")
    for gpu, backend in entries:
        # Short-circuit operators lower through control flow, never this dispatch.
        if gpu not in {"And", "Or"}:
            substitute(patcher, "gpu", path, f"GpuBinaryOp::{gpu} => BinaryOperator::{backend},",
                       f"BinaryOperator::{backend}", [f"BinaryOperator::{op}" for _, op in entries], "shader")


def scalar_literals(patcher):
    # Corrupt one value bit at a time, independently in each representation.
    # Float faults cover the sign, exponent and significand.
    entry_points = {
        "lower": ("crates/slime-lower/src/core/expr.rs", ["    pub(crate) fn lower_literal("]),
        "mir": ("crates/slime-mir/src/lib.rs", ["    verify_module(module)?;", "    verify::verify_module_reusing(module, reused)?;"]),
        "vm": ("crates/slime-vm/src/patterns/value.rs", ["pub fn const_to_value("]),
        "llvm": ("crates/slime-llvm/src/facts/layout.rs", ["pub(crate) fn llvm_const("]),
        "cranelift": ("crates/slime-cranelift/src/lower.rs", ["fn const_to_cl_scalar(", "fn write_const_ir("]),
    }
    for stage, (path, anchors) in entry_points.items():
        source = patcher.read(path)
        arms = []
        for kind in ["I32", "I64", "U32", "U64", "F32", "F64"]:
            for bit in range(int(kind[1:])):
                fault = patcher.alloc(stage, path, f"literal {kind} bit {bit}",
                                      patcher.line_of(path, anchors[0]))
                value = f"{kind.lower()}::from_bits(x.to_bits() ^ (1 << {bit}))" if kind.startswith("F") else f"*x ^ (1 << {bit})"
                arms.append(f'("{fault}", ConstValue::{kind}(x)) => ConstValue::{kind}({value}),')
        for anchor in anchors:
            if source.count(anchor) != 1:
                raise ValueError(f"{path}: expected one {anchor!r}")
            start = source.index(anchor)
            if stage == "lower":
                end = source.index("\n    }", start)
                signature_end = source.index("{", start)
                body = source[signature_end + 1:end]
                source = (source[:signature_end + 1] + "\n        let original = (|| {"
                          + body + "\n        })();\n        __slime_fuzz_literal(&original)" + source[end:])
            elif stage == "mir":
                source = source.replace(anchor, """
    for function in &mut module.functions {
        for block in &mut function.blocks {
            for statement in &mut block.stmts {
                if let Statement::Assign { rvalue: Rvalue::Use(Operand::Const(value)), .. } = statement {
                    *value = __slime_fuzz_literal(value);
                }
            }
        }
    }
""" + anchor)
            else:
                offset = source.index("{", start) + 1
                source = source[:offset] + "\n    let c = &__slime_fuzz_literal(c);" + source[offset:]
        patcher.contents[path] = source + """
fn __slime_fuzz_literal(c: &ConstValue) -> ConstValue {
    match (__slime_fuzz_selected(), c) {
""" + "\n".join(arms) + """
        _ => c.clone(),
    }
}
"""


def add_matrix(patcher):
    start = len(patcher.faults)
    operators(patcher)
    diagnostic_codes(patcher)
    builtin_types(patcher)
    shader_operators(patcher)
    scalar_literals(patcher)
    for fault in patcher.faults[start:]:
        route, value, *_ = fault["description"].split()
        fault["probe"] = value if route == "diagnostic" else route
