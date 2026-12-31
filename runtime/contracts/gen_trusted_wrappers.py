#!/usr/bin/env python3
"""Generate checked C11/C++17 and safe Slime boundary wrappers for slime-rt-c.

Reads runtime/slime_runtime_contracts.h, runtime/slime-rt-c/slime_rt.h, and
runtime/slime-rt-c/slime_primitives.h so every core trusted C function gets a
generated wrapper that validates pointers, sizes, alignment, overflow, and
ownership rules at the boundary.
"""
from __future__ import annotations

import argparse
import pathlib
import re
import sys

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from contract_parser import parse_contracts, strip_comments  # noqa: E402

# Parameters documented as explicitly nullable (optional sinks, zero-size buffers,
# or NULL-safe free/realloc/handler setters).
OPTIONAL_PTR_PARAMS: dict[str, set[str]] = {
    "slime_arena_alloc": {"out_status"},
    "slime_arena_defer": {"fn", "ctx"},
    "slime_arena_init_fixed": {"backing"},
    "slime_assert": {"msg", "file"},
    "slime_buf_try_push": {"elem"},
    "slime_bump_init": {"backing"},
    "slime_fixed_init": {"backing"},
    "slime_free": {"ptr"},
    "slime_panic": {"msg", "file"},
    "slime_pin_arena": {"ptr"},
    "slime_pool_alloc": {"out_status"},
    "slime_pool_free": {"ptr"},
    "slime_pool_init_fixed": {"backing"},
    "slime_realloc": {"ptr"},
    "slime_res_alloc": {"out_status"},
    "slime_res_free": {"ptr"},
    "slime_res_realloc": {"ptr", "out_status"},
    "slime_rt_swap_frame_tls": {"save_to", "load_from"},
    "slime_set_trap_handler": {"fn"},
    "slime_set_trap_table_json": {"json"},
    "slime_try_realloc": {"ptr"},
    "slime_prim_copy_disjoint": {"dst", "src"},
    "slime_prim_dma_cancel": {"tbl"},
    "slime_prim_dma_complete": {"tbl"},
    "slime_prim_dma_cpu_access": {"tbl"},
    "slime_prim_dma_prepare": {"tbl", "buf"},
    "slime_prim_dma_reclaim": {"tbl", "pin_opt"},
    "slime_prim_dma_submit": {"tbl", "pin_opt"},
    "slime_prim_init_begin": {"ptr"},
    "slime_prim_init_drop": {"drop_fn", "ctx"},
    "slime_prim_init_write": {"src"},
    "slime_prim_mmio_init": {"base"},
    "slime_prim_prov_check": {"ptr"},
    "slime_prim_prov_register": {"base"},
    "slime_prim_prov_table_init": {"backing"},
    "slime_prim_range_valid": {"base"},
    "slime_prim_union_init": {"storage"},
    "slime_prim_union_read": {"dst"},
    "slime_prim_union_write": {"src"},
}

# (ptr_param, len_param) pairs that must be non-NULL when len > 0 and never wrap.
RANGE_CHECKS: dict[str, list[tuple[str, str]]] = {
    "slime_arena_init_fixed": [("backing", "cap")],
    "slime_bump_init": [("backing", "cap")],
    "slime_fixed_init": [("backing", "cap")],
    "slime_pin_arena": [("ptr", "len")],
    "slime_pool_init_fixed": [("backing", "cap")],
    "slime_prim_copy_disjoint": [("dst", "len"), ("src", "len")],
    "slime_prim_dma_prepare": [("buf", "len")],
    "slime_prim_init_begin": [("ptr", "size")],
    "slime_prim_init_write": [("src", "len")],
    "slime_prim_mmio_init": [("base", "len")],
    "slime_prim_prov_check": [("ptr", "len")],
    "slime_prim_prov_register": [("base", "len")],
    "slime_prim_range_valid": [("base", "len")],
    "slime_prim_union_init": [("storage", "cap")],
    "slime_prim_union_read": [("dst", "len")],
    "slime_prim_union_write": [("src", "len")],
}

# Parameters that must be 0 or a power of two (unless strict_nz).
ALIGN_PARAMS = {"align", "slot_align", "elem_align"}
STRICT_NZ_ALIGN_FUNCS = {
    "slime_prim_align_check",
    "slime_prim_align_up",
    "slime_prim_dma_prepare",
    "slime_prim_init_begin",
    "slime_prim_prov_check",
    "slime_prim_prov_register",
    "slime_prim_prov_sub",
}
FREESTANDING_EXCLUDED = {"slime_default_allocator", "slime_rt_swap_frame_tls"}
FORWARD_DECLS: dict[str, str] = {
    "slime_rt_swap_frame_tls": "void slime_rt_swap_frame_tls(void **save_to, void **load_from);",
}


def _split_params(params: str) -> list[str]:
    inner = params.strip()
    if inner.startswith("(") and inner.endswith(")"):
        inner = inner[1:-1].strip()
    if not inner or inner == "void":
        return []
    parts: list[str] = []
    cur: list[str] = []
    depth = 0
    for ch in inner:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        elif ch == "," and depth == 0:
            parts.append("".join(cur).strip())
            cur = []
            continue
        cur.append(ch)
    if cur:
        parts.append("".join(cur).strip())
    return parts


def _param_info(decl: str, idx: int) -> tuple[str, str, bool]:
    """Return (full_decl, param_name, is_pointer)."""
    decl = " ".join(decl.split())
    fn_ptr = re.search(r"\(\s*\*\s*([A-Za-z_]\w*)\s*\)", decl)
    if fn_ptr:
        return decl, fn_ptr.group(1), True
    m = re.search(r"([A-Za-z_]\w*)\s*$", decl)
    name = m.group(1) if m else f"arg{idx}"
    is_ptr = "*" in decl or name == "fn" and "Fn" in decl
    return decl, name, is_ptr


def parse_prim_decls(header_text: str) -> list[dict]:
    """Parse non-inline exported slime_prim_* function declarations."""
    clean = strip_comments(header_text)
    out: list[dict] = []
    seen: set[str] = set()
    # Skip preprocessor lines and inline definitions.
    for m in re.finditer(
        r"(?m)^[ \t]*(?!SLIME_PRIM_INLINE\b|typedef\b|static\b|return\b|if\b|else\b|case\b|#)"
        r"((?:const\s+)?(?:SlimePrimStatus|SlimeTrapCode|SlimePrimObligation|char|int|size_t|void|uint\d+_t)(?:\s*\*+|\s+))"
        r"(slime_prim_[A-Za-z0-9_]+)\s*\(([^;{}]*?)\)\s*;",
        clean,
    ):
        ret = " ".join(m.group(1).split())
        sym = m.group(2)
        params = "(" + " ".join(m.group(3).split()) + ")"
        if sym in seen:
            continue
        seen.add(sym)
        out.append({"service": "slime-rt-c", "ret": ret, "symbol": sym, "params": params})
    return sorted(out, key=lambda e: e["symbol"])


def _fail_stmt(ret: str, sym: str, kind: str) -> str:
    if ret == "SlimePrimStatus":
        code = {
            "null": "SLIME_PRIM_ERR_NULL_PTR",
            "align": "SLIME_PRIM_ERR_INVALID_ALIGN",
            "overflow": "SLIME_PRIM_ERR_OVERFLOW",
            "arg": "SLIME_PRIM_ERR_INVALID_ARG",
        }[kind]
        return f"return {code};"
    if ret == "SlimeAllocStatus":
        code = {
            "null": "SLIME_ALLOC_INVALID_ARG",
            "align": "SLIME_ALLOC_INVALID_ALIGN",
            "overflow": "SLIME_ALLOC_OVERFLOW",
            "arg": "SLIME_ALLOC_INVALID_ARG",
        }[kind]
        return f"return {code};"
    if sym in ("slime_try_alloc", "slime_try_realloc", "slime_res_alloc", "slime_res_realloc", "slime_arena_alloc", "slime_pool_alloc"):
        return "return 0;"
    if sym in ("slime_prim_order_valid_load", "slime_prim_order_valid_store", "slime_prim_order_valid_rmw", "slime_prim_order_valid_cas"):
        return "return 0;"
    trap = {
        "null": "SLIME_TRAP_PANIC",
        "align": "SLIME_TRAP_ALIGNMENT",
        "overflow": "SLIME_TRAP_OVERFLOW",
        "arg": "SLIME_TRAP_PANIC",
    }[kind]
    return f"slime_trap({trap});"


def _emit_wrapper_c(entry: dict) -> list[str]:
    sym = entry["symbol"]
    ret = entry["ret"]
    raw_params = _split_params(entry["params"])
    params = [_param_info(p, i) for i, p in enumerate(raw_params)]
    opt = OPTIONAL_PTR_PARAMS.get(sym, set())
    names = [n for _, n, _ in params]
    call_args = ", ".join(names)
    wrap_name = "slime_wrap_" + sym.removeprefix("slime_")
    noreturn = "SLIME_NORETURN " if sym in ("slime_trap", "slime_trap_site", "slime_panic") else ""
    sig_params = ", ".join(d for d, _, _ in params) if params else "void"
    lines: list[str] = []
    if sym in FREESTANDING_EXCLUDED:
        lines.append("#ifndef SLIME_FREESTANDING")
    if sym in FORWARD_DECLS:
        lines.append(FORWARD_DECLS[sym])
    lines.append(f"{noreturn}SLIME_WRAP_INLINE {ret} {wrap_name}({sig_params}) {{")

    # 1. Non-null checks for every required pointer parameter.
    for _, name, is_ptr in params:
        if is_ptr and name not in opt:
            lines.append(f"    if (!{name}) {{ {_fail_stmt(ret, sym, 'null')} }}")

    # 2. Range non-null & pointer-arithmetic overflow checks.
    for ptr_name, len_name in RANGE_CHECKS.get(sym, []):
        if ptr_name in names and len_name in names:
            lines.append(f"    if ({len_name} > 0u && !{ptr_name}) {{ {_fail_stmt(ret, sym, 'null')} }}")
            lines.append(
                f"    if ({len_name} > 0u && slime_wrap_addr_overflows((uintptr_t){ptr_name}, {len_name})) "
                f"{{ {_fail_stmt(ret, sym, 'overflow')} }}"
            )

    # 3. Alignment power-of-two checks.
    for _, name, _ in params:
        if name in ALIGN_PARAMS:
            if sym in STRICT_NZ_ALIGN_FUNCS:
                lines.append(f"    if (!slime_wrap_is_pow2({name})) {{ {_fail_stmt(ret, sym, 'align')} }}")
            else:
                lines.append(f"    if ({name} != 0u && !slime_wrap_is_pow2({name})) {{ {_fail_stmt(ret, sym, 'align')} }}")

    # 4. Multiplication / cap overflow checks.
    if sym in ("slime_pool_init", "slime_pool_init_fixed"):
        lines.append(f"    if (slot_count > 0u && slot_size > ((size_t)-1) / slot_count) {{ {_fail_stmt(ret, sym, 'overflow')} }}")
    elif sym == "slime_prim_prov_table_init":
        lines.append(f"    if (cap > 0u && !backing) {{ {_fail_stmt(ret, sym, 'null')} }}")
        lines.append(f"    if (cap > (size_t)UINT32_MAX) {{ {_fail_stmt(ret, sym, 'overflow')} }}")

    # 5. Delegate and verify postconditions where the contract guarantees them.
    if sym == "slime_trap_name":
        lines.append(f"    const char *_r = {sym}({call_args});")
        lines.append("    if (!_r) { slime_trap(SLIME_TRAP_PANIC); }")
        lines.append("    return _r;")
    elif sym in ("slime_alloc", "slime_try_alloc", "slime_res_alloc"):
        lines.append(f"    void *_r = {sym}({call_args});")
        lines.append("    if (_r && size > 0u && align > 1u && (((uintptr_t)_r & (align - 1u)) != 0u)) { slime_trap(SLIME_TRAP_ALIGNMENT); }")
        lines.append("    return _r;")
    elif sym in ("slime_realloc", "slime_try_realloc", "slime_res_realloc"):
        lines.append(f"    void *_r = {sym}({call_args});")
        lines.append("    if (_r && new_size > 0u && align > 1u && (((uintptr_t)_r & (align - 1u)) != 0u)) { slime_trap(SLIME_TRAP_ALIGNMENT); }")
        lines.append("    return _r;")
    elif ret == "void":
        lines.append(f"    {sym}({call_args});")
    else:
        lines.append(f"    return {sym}({call_args});")
    lines.append("}")
    if sym in FREESTANDING_EXCLUDED:
        lines.append("#endif")
    return lines


def generate_c_header(root: pathlib.Path) -> str:
    contracts = [
        e for e in parse_contracts((root / "runtime/slime_runtime_contracts.h").read_text(encoding="utf-8"))
        if e["service"] == "slime-rt-c"
    ]
    prims = parse_prim_decls((root / "runtime/slime-rt-c/slime_primitives.h").read_text(encoding="utf-8"))
    all_entries = sorted(contracts, key=lambda e: e["symbol"]) + prims
    lines = [
        "/* Auto-generated by runtime/contracts/gen_trusted_wrappers.py.",
        " * Do not edit by hand; regenerate after changing slime_rt.h,",
        " * slime_primitives.h, or runtime/slime_runtime_contracts.h.",
        " *",
        f" * Wraps {len(all_entries)} slime-rt-c functions ({len(contracts)} runtime + {len(prims)} primitives)",
        " * with deterministic non-null, bounds, size-overflow, alignment, and",
        " * postcondition checks (C11 / C++17 / freestanding clean).",
        " */",
        "#ifndef SLIME_TRUSTED_WRAPPERS_H",
        "#define SLIME_TRUSTED_WRAPPERS_H",
        "",
        '#include "slime_primitives.h"',
        "",
        "#ifdef __cplusplus",
        'extern "C" {',
        "#endif",
        "",
        "#if defined(__GNUC__) || defined(__clang__)",
        "#define SLIME_WRAP_INLINE static inline __attribute__((unused))",
        "#else",
        "#define SLIME_WRAP_INLINE static inline",
        "#endif",
        "",
        "SLIME_WRAP_INLINE int slime_wrap_is_pow2(size_t align) {",
        "    return align != 0u && (align & (align - 1u)) == 0u;",
        "}",
        "",
        "SLIME_WRAP_INLINE int slime_wrap_addr_overflows(uintptr_t base, size_t len) {",
        "    return len > ((uintptr_t)-1) - base;",
        "}",
        "",
    ]
    for entry in all_entries:
        lines.extend(_emit_wrapper_c(entry))
        lines.append("")
    lines.extend(["#ifdef __cplusplus", "}", "#endif", "", "#endif /* SLIME_TRUSTED_WRAPPERS_H */", ""])
    return "\n".join(lines)


def generate_slime_wrappers(root: pathlib.Path) -> str:
    contracts = [
        e for e in parse_contracts((root / "runtime/slime_runtime_contracts.h").read_text(encoding="utf-8"))
        if e["service"] == "slime-rt-c"
    ]
    prims = parse_prim_decls((root / "runtime/slime-rt-c/slime_primitives.h").read_text(encoding="utf-8"))
    lines = [
        "@!trusted",
        "// Auto-generated by runtime/contracts/gen_trusted_wrappers.py.",
        "// Do not edit by hand; regenerate after changing slime-rt-c contracts.",
        f"// Checked Slime boundary guards paired with slime_trusted_wrappers.h ({len(contracts)} runtime + {len(prims)} primitives).",
        "// Note: slime_trusted_wrappers.h is the active C boundary wrapper layer; this file holds Slime-side",
        "// pure validation predicates and minimal extern declarations.",
        "",
        "pub fn slime_wrap_check_pow2(align: u64) -> bool {",
        "    return align != 0u64 && (align & (align - 1u64)) == 0u64",
        "}",
        "",
        "pub fn slime_wrap_check_alloc_layout(count: u64, elem_size: u64, align: u64) -> Option<u64> {",
        "    if align != 0u64 && !slime_wrap_check_pow2(align) {",
        "        return None",
        "    }",
        "    if count == 0u64 || elem_size == 0u64 {",
        "        return Some(0u64)",
        "    }",
        "    let max_u64 = 18446744073709551615u64",
        "    if elem_size > max_u64 / count {",
        "        return None",
        "    }",
        "    return Some(count * elem_size)",
        "}",
        "",
        "pub fn slime_wrap_check_range(base: u64, len: u64, align: u64) -> bool {",
        "    if len > 0u64 && base == 0u64 {",
        "        return false",
        "    }",
        "    if align != 0u64 && !slime_wrap_check_pow2(align) {",
        "        return false",
        "    }",
        "    if len > 0u64 && align > 1u64 && (base & (align - 1u64)) != 0u64 {",
        "        return false",
        "    }",
        "    let max_u64 = 18446744073709551615u64",
        "    return len <= max_u64 - base",
        "}",
        "",
        "pub fn slime_wrap_check_slice(offset: u64, len: u64, total_len: u64) -> bool {",
        "    return offset <= total_len && len <= total_len - offset",
        "}",
        "",
        "pub fn slime_wrap_check_mmio(base: u64, total_len: u64, offset: u64, width: u64) -> bool {",
        "    if !slime_wrap_check_pow2(width) || !slime_wrap_check_slice(offset, width, total_len) {",
        "        return false",
        "    }",
        "    return slime_wrap_check_range(base, total_len, 1u64) && ((base + offset) & (width - 1u64)) == 0u64",
        "}",
        "",
        "pub fn slime_wrap_check_bitfield(shift: u32, width: u32) -> bool {",
        "    return width > 0u32 && width <= 64u32 && shift <= 64u32 - width",
        "}",
        "",
        "pub fn slime_wrap_check_union_read(has_value: bool, active_tag: u32, expected_tag: u32, active_len: u64, req_len: u64) -> bool {",
        "    return has_value && active_tag == expected_tag && active_len == req_len",
        "}",
        "",
        "extern \"c\" {",
        "    pub fn slime_alloc_count() -> u64",
        "    pub fn slime_live_bytes() -> u64",
        "    pub fn slime_reset_alloc_stats()",
        "    pub fn slime_prim_obligation_count() -> usize",
        "}",
        "",
        "test \"generated wrapper checks\" {",
        "    assert(slime_wrap_check_alloc_layout(4u64, 8u64, 16u64) == Some(32u64))",
        "    assert(slime_wrap_check_alloc_layout(4u64, 8u64, 3u64) == None)",
        "    assert(slime_wrap_check_alloc_layout(18446744073709551615u64, 2u64, 8u64) == None)",
        "    assert(slime_wrap_check_range(64u64, 16u64, 16u64))",
        "    assert(!slime_wrap_check_range(65u64, 16u64, 16u64))",
        "    assert(!slime_wrap_check_range(0u64, 1u64, 1u64))",
        "    assert(slime_wrap_check_mmio(4096u64, 64u64, 8u64, 4u64))",
        "    assert(!slime_wrap_check_mmio(4096u64, 64u64, 6u64, 4u64))",
        "    assert(slime_wrap_check_bitfield(4u32, 8u32))",
        "    assert(!slime_wrap_check_bitfield(60u32, 8u32))",
        "    assert(slime_wrap_check_union_read(true, 2u32, 2u32, 8u64, 8u64))",
        "    assert(!slime_wrap_check_union_read(true, 1u32, 2u32, 8u64, 8u64))",
        "}",
        "",
    ]
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--root", type=pathlib.Path, default=HERE.parents[1])
    args = parser.parse_args()
    if not args.write and not args.check:
        parser.error("pass --write or --check")
    root = args.root.resolve()
    wanted = {
        root / "runtime/slime-rt-c/slime_trusted_wrappers.h": generate_c_header(root),
        root / "runtime/slime-rt-c/slime_trusted_wrappers.slime": generate_slime_wrappers(root),
    }
    stale: list[str] = []
    for path, content in wanted.items():
        if args.write:
            path.write_text(content, encoding="utf-8")
        elif not path.is_file() or path.read_text(encoding="utf-8") != content:
            stale.append(path.relative_to(root).as_posix())
    if stale:
        print("stale generated trusted wrappers:", ", ".join(stale), file=sys.stderr)
        print("run: python3 runtime/contracts/gen_trusted_wrappers.py --write", file=sys.stderr)
        return 1
    if args.check:
        print("trusted wrappers fresh: slime_trusted_wrappers.h, slime_trusted_wrappers.slime")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
