#!/usr/bin/env python3
"""Compute E09 function survival and edit metrics from the pinned inputs.

Counts are derived from the source tree, the deterministic mechanical output
(`baseline/mech/`) and the final Slime port (`translated/slime/`). No hand
typed totals. Optionally runs the Slime CLI to collect module/test status.
"""
from __future__ import annotations

import collections
import json
import pathlib
import re
import sys

HERE = pathlib.Path(__file__).resolve().parent
E09 = HERE.parent
ROOT = E09.parents[2]
sys.path.insert(0, str(HERE))
import corpus  # noqa: E402
import translate  # noqa: E402

CRATE = ROOT / "crates" / "slime-syntax"
MECH = E09 / "baseline" / "mech"
FINAL = E09 / "translated" / "slime" / "src"

FILE_MAP = {
    "ast.rs": "ast.slime",
    "fmt_spec.rs": "fmt_spec.slime",
    "format.rs": "format.slime",
    "incremental.rs": "incremental.slime",
    "incremental/relocate.rs": "incremental_relocate.slime",
    "lexer.rs": "lexer.slime",
    "lib.rs": "lib.slime",
    "parser.rs": "parser.slime",
    "token.rs": "token.slime",
}

# Final working package only carries these modules (plus hand-written diag).
FINAL_FILES = {"ast.rs", "fmt_spec.rs", "lexer.rs", "lib.rs", "token.rs"}


def line_at(toks: list[translate.Tok], idx: int, src: str) -> int:
    return src.count("\n", 0, sum(len(t.text) for t in toks[:idx])) + 1


def annotate_slime_fns(path: pathlib.Path) -> list[dict]:
    src = path.read_text()
    toks = translate.tokenize(src)
    fns = []
    for i, t in enumerate(toks):
        if t.kind == "ident" and t.text == "fn":
            name_i = translate.sig(toks, i)
            if name_i is None or toks[name_i].kind != "ident":
                continue
            start_i = i
            p = translate.sig(toks, i, -1)
            if p is not None and toks[p].text == "pub":
                start_i = p
            j = translate.sig(toks, name_i)
            while j is not None and toks[j].text not in ("{", ";"):
                j = translate.sig(toks, j)
            if j is None:
                continue
            end_i = j if toks[j].text == ";" else translate.matching(toks, j)
            fns.append({
                "name": toks[name_i].text,
                "text": translate.text_of(toks, start_i, end_i + 1),
                "start_line": line_at(toks, start_i, src),
                "end_line": line_at(toks, end_i, src),
            })
    return fns


def slime_tests(path: pathlib.Path) -> list[str]:
    src = path.read_text()
    toks = translate.tokenize(src)
    out = []
    for i, t in enumerate(toks):
        if t.kind == "ident" and t.text == "test":
            k = translate.sig(toks, i)
            if k is not None and toks[k].kind == "string":
                out.append(toks[k].text[1:-1])
    return out


def rust_functions_with_context() -> tuple[list[dict], list[dict], list[dict], list[dict]]:
    """Return (production, tests, test_helpers) with spans and cfg test info."""
    prod, tests, helpers, templates = [], [], [], []
    for path in sorted((CRATE / "src").rglob("*.rs")):
        rel = str(path.relative_to(CRATE / "src"))
        src = path.read_text()
        # Ranges of #[cfg(test)] mod tests { ... } blocks
        masked = corpus.strip_noncode(src)
        test_mod_ranges = []
        for m in re.finditer(r"mod\s+tests\s*\{", masked):
            b = m.end() - 1
            e = corpus.match_brace(masked, b)
            test_mod_ranges.append((corpus.line_of(src, m.start()), corpus.line_of(src, e)))
        macro_ranges = []
        for m in re.finditer(r"macro_rules!\s*\w+\s*\{", masked):
            b = m.end() - 1
            e = corpus.match_brace(masked, b)
            macro_ranges.append((corpus.line_of(src, m.start()), corpus.line_of(src, e)))
        for fn in corpus.extract_functions(src):
            rec = {
                "file": rel,
                "name": fn["name"],
                "line": fn["line"],
                "is_test": fn["is_test"],
                "text": fn["text"],
                "constructs": corpus.census(fn),
            }
            in_test_mod = any(a <= fn["line"] <= b for a, b in test_mod_ranges)
            in_macro = any(a <= fn["line"] <= b for a, b in macro_ranges)
            if fn["is_test"]:
                tests.append(rec)
            elif in_test_mod:
                helpers.append(rec)
            elif in_macro:
                templates.append(rec)
            else:
                prod.append(rec)
    return prod, tests, helpers, templates


def generated_functions() -> dict:
    src = (CRATE / "src" / "incremental" / "relocate.rs").read_text()
    fields = src.split("fields! {", 1)[1].split("\n}\n", 1)[0]
    fcount = len([l for l in fields.splitlines() if re.match(r"^\s+[A-Z]\w* \{", l)])
    variants = src.split("variants! {", 1)[1]
    vcount = len([l for l in variants.splitlines() if re.match(r"^    [A-Z]\w* \{", l)])
    return {"fields_impls": fcount, "variants_impls": vcount, "total": fcount + vcount}


def integration_tests() -> list[dict]:
    out = []
    for path in sorted((CRATE / "tests").rglob("*.rs")):
        for fn in corpus.extract_functions(path.read_text()):
            if fn["is_test"]:
                out.append({
                    "file": str(path.relative_to(ROOT)),
                    "name": fn["name"],
                    "line": fn["line"],
                })
    return out


def match_by_occurrence(rust_fns: list[dict], slime_fns: list[dict]) -> dict[int, dict]:
    """Match Rust fn records (index) to Slime fn record by name+occurrence."""
    by_name: dict[str, list[dict]] = collections.defaultdict(list)
    for f in slime_fns:
        by_name[f["name"]].append(f)
    seen = collections.Counter()
    pairing = {}
    for i, rf in enumerate(rust_fns):
        occ = seen[rf["name"]]
        seen[rf["name"]] += 1
        lst = by_name.get(rf["name"], [])
        if occ < len(lst):
            pairing[i] = lst[occ]
    return pairing


def stable_text(text: str) -> str:
    return text.replace("\r\n", "\n").strip()


def main() -> int:
    prod, inline_tests, helpers, templates = rust_functions_with_context()
    generated = generated_functions()
    itests = integration_tests()
    total_tests = len(inline_tests) + len(itests)

    per_file = collections.defaultdict(lambda: {
        "production_rust": 0, "mechanical_present": 0, "final_present": 0,
        "final_identical": 0, "final_edited": 0, "not_in_final": 0,
        "edited_names": [],
    })
    final_by_file = {}
    mech_by_file = {}

    for rel, slime in FILE_MAP.items():
        mpath = MECH / slime
        if mpath.exists():
            mech_by_file[rel] = annotate_slime_fns(mpath)
        fpath = FINAL / slime
        if fpath.exists():
            final_by_file[rel] = annotate_slime_fns(fpath)

    # Pair production fns per source file.
    for rel in FILE_MAP:
        rfs = [f for f in prod if f["file"] == rel]
        p = per_file[rel]
        p["production_rust"] = len(rfs)
        mf = match_by_occurrence(rfs, mech_by_file.get(rel, []))
        final_sl = final_by_file.get(rel, [])
        ff = match_by_occurrence(rfs, final_sl)
        for i, rf in enumerate(rfs):
            if i in mf:
                p["mechanical_present"] += 1
            if i in ff:
                p["final_present"] += 1
                if stable_text(ff[i]["text"]) == stable_text(mf[i]["text"]) if i in mf else False:
                    p["final_identical"] += 1
                else:
                    p["final_edited"] += 1
                    p["edited_names"].append(rf["name"])
            else:
                p["not_in_final"] += 1

    # Test inventory and translated test names.
    final_tests = []
    for rel in FINAL_FILES:
        slime = FILE_MAP[rel]
        fpath = FINAL / slime
        if fpath.exists():
            for name in slime_tests(fpath):
                final_tests.append({"file": rel, "name": name})
    rust_test_names = sorted([t["name"] for t in inline_tests] + [t["name"] for t in itests])
    translated_names = sorted(t["name"] for t in final_tests)
    matched_tests = sorted(set(rust_test_names) & set(translated_names))
    unmatched_rust_tests = sorted(set(rust_test_names) - set(translated_names))

    summary = {
        "source_functions_raw": len(prod) + len(inline_tests) + len(helpers) + len(templates),
        "production_source_functions": len(prod),
        "macro_templates_excluded": len(templates),
        "macro_generated_functions": generated,
        "effective_production_functions": len(prod) + generated["total"],
        "inline_test_functions": len(inline_tests),
        "integration_test_functions": len(itests),
        "test_functions_total": total_tests,
        "test_helpers_in_cfg_test": [h["name"] for h in helpers],
        "per_file": dict(sorted(per_file.items())),
        "production_mechanical_present": sum(v["mechanical_present"] for v in per_file.values()),
        "production_final_present": sum(v["final_present"] for v in per_file.values()),
        "production_final_identical": sum(v["final_identical"] for v in per_file.values()),
        "production_final_edited": sum(v["final_edited"] for v in per_file.values()),
        "production_not_in_final": sum(v["not_in_final"] for v in per_file.values()),
        "tests": {
            "rust_total": total_tests,
            "translated_names_present": len(final_tests),
            "matched_by_name": len(matched_tests),
            "matched_names": matched_tests,
            "unmatched_rust_tests": unmatched_rust_tests,
        },
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
