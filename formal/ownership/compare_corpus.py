#!/usr/bin/env python3
"""Differential comparison harness for the extracted Lean 4 ownership checker.

Compares `formal/ownership/.lake/build/bin/slime-ownership-checker` against:
1. H03 `formal/semantics/tests/hand/*.core` and `tests/reject/*.core`
   alongside `formal/semantics/core_check.py`.
2. H03 generated Core Slime programs (both accept and reject modes).
3. E05's 86 fixtures (43 reconstructed unsafe + 43 paired valid twins) and
   4 regression fixtures translated via `experiments/v010/e05/model/translate.py`.
   Optionally runs `$SLIME check` on the E05 corpus to compare against the
   live compiler (check-only; never executes unsafe fixtures).
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import subprocess
import sys
import time
from concurrent.futures import ProcessPoolExecutor

REPO = pathlib.Path(__file__).resolve().parents[2]
HERE = pathlib.Path(__file__).resolve().parent
DEFAULT_BIN = HERE / ".lake" / "build" / "bin" / "slime-ownership-checker"

sys.path.insert(0, str(REPO / "formal" / "semantics"))
sys.path.insert(0, str(REPO / "experiments" / "v010" / "e05" / "model"))

from core_ast import parse_file as parse_core_file, render_program as render_core  # noqa: E402
from core_check import check_program as py_check_core  # noqa: E402
from generate import generate as gen_core  # noqa: E402
import translate as e05_translate  # noqa: E402


def run_batch(bin_path: pathlib.Path, mode: str, lines: list[str]) -> dict[str, tuple[str, str]]:
    if not lines:
        return {}
    payload = "\n".join(lines) + "\n"
    cp = subprocess.run(
        [str(bin_path), mode],
        input=payload,
        text=True,
        capture_output=True,
        check=True,
    )
    out: dict[str, tuple[str, str]] = {}
    for raw in cp.stdout.splitlines():
        if not raw:
            continue
        parts = raw.split("\t")
        if len(parts) >= 2:
            out[parts[0]] = (parts[1], parts[2] if len(parts) > 2 else "")
    return out


def compare_h03_fixtures(bin_path: pathlib.Path) -> dict:
    hand_dir = REPO / "formal" / "semantics" / "tests" / "hand"
    rej_dir = REPO / "formal" / "semantics" / "tests" / "reject"
    manifest = json.loads((REPO / "formal" / "semantics" / "tests" / "manifest.json").read_text())

    batch: list[str] = []
    meta: list[tuple[str, str, list[str], list[str]]] = []
    for kind, d in [("hand", hand_dir), ("reject", rej_dir)]:
        for p in sorted(d.glob("*.core")):
            name = f"{kind}/{p.stem}"
            text = p.read_text(encoding="utf-8")
            single = " ".join(
                line.split(";", 1)[0].strip() for line in text.splitlines() if line.split(";", 1)[0].strip()
            )
            prog = parse_core_file(str(p))
            py_errs = [err.code for err in py_check_core(prog)]
            exp_codes = manifest["reject"].get(p.stem, {}).get("core_codes", []) if kind == "reject" else []
            batch.append(f"{name}\t{single}")
            meta.append((name, kind, py_errs, exp_codes))

    lean_out = run_batch(bin_path, "core-batch", batch)
    mismatches = []
    code_mismatches = []
    parse_errors = []
    for name, kind, py_errs, exp_codes in meta:
        status, detail = lean_out.get(name, ("MISSING", ""))
        if status == "PARSE_ERROR":
            parse_errors.append(name)
            continue
        py_ok = len(py_errs) == 0
        lean_ok = status == "OK"
        lean_codes = [c for c in detail.split(",") if c]
        if py_ok != lean_ok:
            mismatches.append({
                "case": name,
                "kind": kind,
                "python_codes": py_errs,
                "lean_status": status,
                "lean_codes": lean_codes,
                "expected_codes": exp_codes,
            })
        elif not py_ok and sorted(set(py_errs)) != sorted(set(lean_codes)):
            code_mismatches.append({
                "case": name,
                "kind": kind,
                "python_codes": sorted(set(py_errs)),
                "lean_codes": sorted(set(lean_codes)),
                "expected_codes": exp_codes,
            })
    return {
        "total": len(meta),
        "hand": sum(1 for _, k, _, _ in meta if k == "hand"),
        "reject": sum(1 for _, k, _, _ in meta if k == "reject"),
        "parse_errors": parse_errors,
        "disagreements": len(mismatches),
        "code_disagreements": len(code_mismatches),
        "mismatch_details": mismatches,
        "code_mismatch_details": code_mismatches,
    }


def _gen_chunk(args: tuple[int, int, str, str]) -> tuple[int, int, int, int, int, list[dict]]:
    start, count, mode, bin_str = args
    bin_path = pathlib.Path(bin_str)
    batch: list[str] = []
    py_ok_map: dict[str, bool] = {}
    parse_errs = 0
    lean_acc = 0
    lean_rej = 0
    for i in range(start, start + count):
        g = gen_core(i, mode=mode)
        key = f"{mode}:{i}"
        single = " ".join(render_core(g.program).splitlines())
        batch.append(f"{key}\t{single}")
        py_ok_map[key] = len(py_check_core(g.program)) == 0
    lean_out = run_batch(bin_path, "core-batch", batch)
    mismatches: list[dict] = []
    for key, py_ok in py_ok_map.items():
        status, detail = lean_out.get(key, ("MISSING", ""))
        if status == "PARSE_ERROR":
            parse_errs += 1
            continue
        lean_ok = status == "OK"
        if lean_ok:
            lean_acc += 1
        else:
            lean_rej += 1
        if py_ok != lean_ok:
            mismatches.append({"case": key, "python_ok": py_ok, "lean_status": status, "lean_codes": detail})
    return count, parse_errs, len(mismatches), lean_acc, lean_rej, mismatches[:5]


def compare_h03_generated(bin_path: pathlib.Path, count: int, mode: str, workers: int, chunk: int = 5000) -> dict:
    if count <= 0:
        return {"mode": mode, "count": 0, "parse_errors": 0, "disagreements": 0, "lean_accepted": 0, "lean_rejected": 0, "elapsed_s": 0.0}
    t0 = time.monotonic()
    tasks = []
    for start in range(0, count, chunk):
        n = min(chunk, count - start)
        tasks.append((start, n, mode, str(bin_path)))
    total = 0
    parse_errs = 0
    disagree = 0
    lean_acc = 0
    lean_rej = 0
    samples: list[dict] = []
    if workers <= 1 or len(tasks) == 1:
        for t in tasks:
            c, pe, d, la, lr, s = _gen_chunk(t)
            total += c
            parse_errs += pe
            disagree += d
            lean_acc += la
            lean_rej += lr
            samples.extend(s)
    else:
        with ProcessPoolExecutor(max_workers=workers) as ex:
            for c, pe, d, la, lr, s in ex.map(_gen_chunk, tasks):
                total += c
                parse_errs += pe
                disagree += d
                lean_acc += la
                lean_rej += lr
                samples.extend(s)
    elapsed = time.monotonic() - t0
    return {
        "mode": mode,
        "count": total,
        "parse_errors": parse_errs,
        "disagreements": disagree,
        "lean_accepted": lean_acc,
        "lean_rejected": lean_rej,
        "samples": samples[:10],
        "elapsed_s": round(elapsed, 3),
        "rate_per_s": round(total / elapsed, 1) if elapsed > 0 else 0.0,
    }


def translate_e05_to_stmts(core_stmts: list[dict]) -> tuple[int, list[str]]:
    """Map E05 translated dict IR (`experiments/v010/e05/model/translate.py`)
    to proved `Safety.Stmt` commands with exact last-use NLL drops for views
    and view-holding containers."""
    var_ids: dict[str, int] = {}
    reg_ids: dict[str, int] = {}
    kinds: dict[str, str] = {}  # "owned" | "view" | "scalar"
    container_kinds = {"viewvec", "string", "vec_owner", "map_owner", "viewstruct", "owner"}
    next_var = 0
    next_reg = 0

    def fresh_var(prefix: str) -> str:
        nonlocal next_var
        name = f"__tmp_{prefix}_{next_var}"
        var_ids[name] = next_var
        next_var += 1
        return name

    def vid(name: str) -> int:
        nonlocal next_var
        if name not in var_ids:
            var_ids[name] = next_var
            next_var += 1
        return var_ids[name]

    def rid(name: str) -> int:
        nonlocal next_reg
        if name not in reg_ids:
            reg_ids[name] = next_reg
            next_reg += 1
        return reg_ids[name]

    # Flatten `loop` bodies once for straight-line `Safety.Stmt` checking (note:
    # loop-carried view invalidation is checked separately via `Safety.checkWhile_safe`).
    flat: list[dict] = []
    def flatten(ss: list[dict]) -> None:
        for s in ss:
            if s.get("op") == "loop":
                flatten(s.get("body", []))
            else:
                flat.append(s)
    flatten(core_stmts)

    # Collect last direct use index of every binding (for faithful NLL view/container drop).
    def expr_places(e: dict | None) -> list[str]:
        if not isinstance(e, dict):
            return []
        ek = e.get("e")
        if ek in ("borrow", "element", "move", "sliceviews"):
            p = e.get("place")
            return [p] if isinstance(p, str) else []
        if ek == "loopbreak":
            return expr_places(e.get("expr"))
        return []

    last_use: dict[str, int] = {}
    for idx, s in enumerate(flat):
        op = s.get("op")
        refs: list[str] = []
        if op == "store":
            refs.append(s["container"])
            refs.extend(expr_places(s.get("expr")))
        elif op in ("let", "assign"):
            refs.extend(expr_places(s.get("expr")))
            if op == "assign":
                refs.append(s["name"])
        elif op == "mutate":
            refs.append(s["name"])
        elif op == "use":
            refs.extend(expr_places(s.get("expr")))
        for r in refs:
            last_use[r] = idx

    out: list[str] = []
    live_views: set[str] = set()
    live_view_containers: set[str] = set()
    parent_of: dict[str, str] = {}
    moved_out: set[str] = set()

    def unwrap_expr(e: dict) -> dict:
        while isinstance(e, dict) and e.get("e") == "loopbreak":
            e = e["expr"]
        return e

    def eval_to_var(e: dict, target: str | None = None) -> tuple[str | None, str]:
        """Emit commands producing `e`. Returns `(var_name_or_None, kind)`."""
        e = unwrap_expr(e)
        ek = e.get("e")
        if ek in ("scalar", "static"):
            return None, "scalar"
        if ek in ("borrow", "sliceviews"):
            place = e["place"]
            if place not in kinds or kinds[place] == "scalar":
                return None, "scalar"
            dst = target if target is not None else fresh_var("vw")
            if dst in var_ids and kinds.get(dst) == "view" and dst in live_views:
                out.append(f"drop {vid(dst)}")
                live_views.discard(dst)
                parent_of.pop(dst, None)
            if kinds[place] == "owned":
                out.append(f"borrow {vid(dst)} {vid(place)} - 0 - -")
                parent_of.pop(dst, None)
            else:
                out.append(f"reborrow {vid(dst)} {vid(place)} 0 -")
                parent_of[dst] = place
            kinds[dst] = "view"
            live_views.add(dst)
            return dst, "view"
        if ek == "element":
            place = e["place"]
            if place not in kinds or kinds[place] == "scalar":
                return None, "scalar"
            dst = target if target is not None else fresh_var("el")
            if dst in var_ids and kinds.get(dst) == "view" and dst in live_views:
                out.append(f"drop {vid(dst)}")
                live_views.discard(dst)
                parent_of.pop(dst, None)
            if kinds[place] == "owned":
                out.append(f"load {vid(dst)} {vid(place)}")
                parent_of.pop(dst, None)
            else:
                out.append(f"reborrow {vid(dst)} {vid(place)} 0 -")
                parent_of[dst] = place
            kinds[dst] = "view"
            live_views.add(dst)
            return dst, "view"
        if ek == "move":
            place = e["place"]
            if place not in kinds or kinds[place] == "scalar":
                return None, "scalar"
            if target is None:
                return place, kinds[place]
            if target in kinds and kinds[target] == "owned" and target not in moved_out:
                out.append(f"drop {vid(target)}")
                live_view_containers.discard(target)
            elif target in live_views:
                out.append(f"drop {vid(target)}")
                live_views.discard(target)
                parent_of.pop(target, None)
            out.append(f"move {vid(place)} {vid(target)}")
            moved_out.add(place)
            moved_out.discard(target)
            kinds[target] = kinds[place]
            if place in live_view_containers:
                live_view_containers.discard(place)
                live_view_containers.add(target)
            return target, kinds[target]
        raise ValueError(f"unsupported E05 expr: {e}")

    for idx, s in enumerate(flat):
        op = s.get("op")
        if op == "alloc":
            name = s["name"]
            kind = s.get("kind", "owned")
            out.append(f"alloc {vid(name)} {rid(name)} 0")
            kinds[name] = "owned"
            if kind in ("viewvec", "viewstruct"):
                live_view_containers.add(name)
        elif op == "let":
            name = s["name"]
            v, k = eval_to_var(s["expr"], target=name)
            if v is None:
                kinds[name] = "scalar"
            else:
                kinds[name] = k
        elif op == "assign":
            name = s["name"]
            eval_to_var(s["expr"], target=name)
        elif op == "store":
            cont = s["container"]
            expr = unwrap_expr(s["expr"])
            ek = expr.get("e")
            if ek == "move":
                place = expr["place"]
                # Moving an owner into a collection invalidates any live view borrowing `place`.
                out.append(f"drop {vid(place)}")
                moved_out.add(place)
                live_view_containers.discard(place)
            elif ek in ("scalar", "static"):
                pass
            else:
                v, k = eval_to_var(expr)
                if v is not None and k == "view":
                    out.append(f"store {vid(cont)} {vid(v)}")
                    live_view_containers.add(cont)
                    if v.startswith("__tmp_"):
                        out.append(f"drop {vid(v)}")
                        live_views.discard(v)
                        parent_of.pop(v, None)
        elif op == "mutate":
            name = s["name"]
            if name in kinds and kinds[name] == "owned":
                out.append(f"write {vid(name)} -")
            elif name in kinds and kinds[name] == "view":
                out.append(f"writeView {vid(name)}")
        elif op == "use":
            expr = unwrap_expr(s["expr"])
            ek = expr.get("e")
            if ek in ("borrow", "element", "move", "sliceviews"):
                place = expr["place"]
                if place in kinds and kinds[place] != "scalar":
                    out.append(f"read {vid(place)}")
        else:
            raise ValueError(f"unsupported E05 op: {s}")

        # NLL: drop dead views in child-before-parent order (respecting active child loans).
        changed = True
        while changed:
            changed = False
            active_parents = {parent_of[c] for c in live_views if c in parent_of}
            for vname in list(live_views):
                if last_use.get(vname, -1) <= idx and vname not in active_parents:
                    out.append(f"drop {vid(vname)}")
                    live_views.discard(vname)
                    parent_of.pop(vname, None)
                    changed = True
        for cname in list(live_view_containers):
            if cname not in moved_out and last_use.get(cname, -1) <= idx:
                out.append(f"drop {vid(cname)}")
                live_view_containers.discard(cname)

    return 0, out


def compare_e05_corpus(bin_path: pathlib.Path, slime_bin: pathlib.Path | None) -> dict:
    e05_root = REPO / "experiments" / "v010" / "e05"
    cases: list[tuple[str, str, pathlib.Path]] = []
    for p in sorted((e05_root / "programs" / "unsafe").glob("*.slime")):
        cases.append((f"unsafe/{p.name}", "unsafe", p))
    for p in sorted((e05_root / "programs" / "valid").glob("*.slime")):
        cases.append((f"valid/{p.name}", "valid", p))
    for name in ["n13.slime", "helper_return.slime", "helper_return_interp.slime", "helper_return_valid.slime"]:
        p = e05_root / "tests" / "fixtures" / name
        if p.exists():
            kind = "valid" if "valid" in name else "unsafe"
            cases.append((f"reg/{name}", kind, p))

    batch: list[str] = []
    expected_kind: dict[str, str] = {}
    slime_accepted: dict[str, bool] = {}
    translate_errors: list[str] = []

    for key, kind, path in cases:
        try:
            stmts = e05_translate.translate_source(path.read_text(encoding="utf-8"))
            pr, cmd_list = translate_e05_to_stmts(stmts)
        except Exception as exc:
            translate_errors.append(f"{key}: {exc}")
            continue
        batch.append(f"{key}\t{pr}\t{';'.join(cmd_list)}")
        expected_kind[key] = kind
        if slime_bin is not None:
            cp = subprocess.run([str(slime_bin), "check", str(path)], capture_output=True, text=True)
            slime_accepted[key] = cp.returncode == 0

    lean_out = run_batch(bin_path, "stmt-batch", batch)
    unsafe_total = unsafe_rejected = 0
    valid_total = valid_accepted = 0
    bad_cases: list[dict] = []
    slime_unsafe_accepted = 0
    slime_valid_accepted = 0
    for key, kind in expected_kind.items():
        status, detail = lean_out.get(key, ("MISSING", ""))
        lean_ok = status == "OK"
        if kind == "unsafe":
            unsafe_total += 1
            if not lean_ok:
                unsafe_rejected += 1
            else:
                bad_cases.append({"case": key, "expected": "REJECT", "actual": status, "detail": detail})
            if slime_accepted.get(key):
                slime_unsafe_accepted += 1
        else:
            valid_total += 1
            if lean_ok:
                valid_accepted += 1
            else:
                bad_cases.append({"case": key, "expected": "OK", "actual": status, "detail": detail})
            if slime_accepted.get(key):
                slime_valid_accepted += 1
    res = {
        "unsafe_total": unsafe_total,
        "unsafe_rejected": unsafe_rejected,
        "valid_total": valid_total,
        "valid_accepted": valid_accepted,
        "translate_errors": translate_errors,
        "bad_cases": bad_cases,
    }
    if slime_bin is not None:
        res["slime_check_unsafe_accepted"] = slime_unsafe_accepted
        res["slime_check_valid_accepted"] = slime_valid_accepted
    return res


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", type=pathlib.Path, default=DEFAULT_BIN)
    ap.add_argument("--generated", type=int, default=10000)
    ap.add_argument("--workers", type=int, default=4)
    ap.add_argument("--chunk", type=int, default=5000)
    ap.add_argument("--slime", type=pathlib.Path, default=None)
    ap.add_argument("--json-out", type=pathlib.Path, default=None)
    args = ap.parse_args()

    if not args.bin.exists():
        print(f"ERROR: extracted binary not found at {args.bin}", file=sys.stderr)
        return 2

    report = {
        "h03_fixtures": compare_h03_fixtures(args.bin),
        "h03_generated_accept": compare_h03_generated(args.bin, args.generated, "accept", args.workers, args.chunk),
        "h03_generated_reject": compare_h03_generated(args.bin, args.generated, "reject", args.workers, args.chunk),
        "e05_corpus": compare_e05_corpus(args.bin, args.slime),
    }
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    hf = report["h03_fixtures"]
    ha = report["h03_generated_accept"]
    hr = report["h03_generated_reject"]
    e5 = report["e05_corpus"]
    ok = (
        not hf["parse_errors"]
        and hf["disagreements"] == 0
        and hf["code_disagreements"] == 0
        and ha["parse_errors"] == 0
        and ha["disagreements"] == 0
        and ha["lean_rejected"] == 0
        and hr["parse_errors"] == 0
        and hr["disagreements"] == 0
        and hr["lean_accepted"] == 0
        and not e5["translate_errors"]
        and not e5["bad_cases"]
    )
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
