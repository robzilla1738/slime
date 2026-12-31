#!/usr/bin/env python3
"""End-to-end automated verifier for Y11 (Give contributors a language they can extend).

Proves:
1. Every crate/docs/tools path referenced in `docs/contributing/*.md` and `docs/rfcs/*.md` exists.
2. Stability matrix counts in `docs/contributing/governance.md` match `docs/spec/generated/facts.json`.
3. Sample contributor extensions pass on both VM and JIT with zero compiler edits:
   - `cap_meter` (ordinary library capability)
   - `platform_adapter` (interchangeable adapters, fail-closed unsupported op)
   - `custom_diag/check_rule.py` (flags violations with exact code/line/col; ignores comments/strings)
   - `dep_graph` (old consumer on v1, upgraded v1->v2 with old+new consumers, reversible rollback v2->v1,
     plus negative control proving new consumer fails cleanly against v1).
4. `tools/spec_facts.py --check` and `tools/check_docs_codeblocks.sh` pass.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SAMPLE = ROOT / "tools" / "y11" / "sample_ext"
DOC_PATHS = sorted((ROOT / "docs" / "contributing").glob("*.md")) + sorted((ROOT / "docs" / "rfcs").glob("*.md"))
PATH_RE = re.compile(r"`((?:crates|docs|tools|packages|formal|conformance|compiler)/[A-Za-z0-9_./-]+)`")


def run(cmd: list[str], cwd: Path = ROOT, env: dict[str, str] | None = None, check: bool = True) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd, env=env, text=True, capture_output=True, check=check)


def verify_doc_paths_and_facts() -> tuple[int, int]:
    checked_paths = 0
    for doc in DOC_PATHS:
        text = doc.read_text(encoding="utf-8")
        for m in PATH_RE.finditer(text):
            rel = m.group(1).rstrip(".,;:")
            if "*" in rel or "NNNN" in rel or "SL-" in rel or rel.endswith("<") or "repro" in rel or "000" in rel:
                continue
            target = ROOT / rel
            assert target.exists(), f"{doc.relative_to(ROOT)} references missing path `{rel}`"
            checked_paths += 1

    # Verify all 32 Cargo workspace crates exist and stability matrix matches facts.json
    cargo = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    members = cargo["workspace"]["members"]
    arch = (ROOT / "docs" / "contributing" / "architecture.md").read_text(encoding="utf-8")
    assert f"`{len(members)}` workspace crates" in arch, f"architecture.md crate count drift (expected {len(members)})"
    for member in members:
        assert member in arch, f"architecture.md omits workspace member `{member}`"

    facts = json.loads((ROOT / "docs" / "spec" / "generated" / "facts.json").read_text(encoding="utf-8"))
    gov = (ROOT / "docs" / "contributing" / "governance.md").read_text(encoding="utf-8")
    expected_tokens = [
        f"| Compiler & workspace | `{facts['cargo']['compiler_version']}` |",
        f"| CLI subcommands | `{len(facts['cli_commands'])}` |",
        f"| Standard library (`std.*`) | `{len(facts['stdlib_modules'])}` |",
        f"| Workspace packages | `{len(facts['packages'])}` |",
        f"| Registered targets | `{len(facts['targets'])}` |",
        f"| Diagnostic catalog | `{len(facts['diagnostics'])}` |",
        f"| Core Slime rules | `{len(facts['core_slime_rules'])}` |",
    ]
    for tok in expected_tokens:
        assert tok in gov, f"governance.md stability matrix missing `{tok}`"
    return checked_paths, len(members)


def verify_sample_extensions(slime_bin: Path) -> None:
    # 1. Ordinary library capability & platform adapter on VM + JIT
    for pkg in ("cap_meter", "platform_adapter"):
        pdir = SAMPLE / pkg
        run([str(slime_bin), "check", str(pdir), "--offline"])
        run([str(slime_bin), "test", str(pdir), "--backend", "vm", "--offline"])
        run([str(slime_bin), "test", str(pdir), "--backend", "jit", "--offline"])
    print("ext: cap_meter + platform_adapter passed VM and JIT")

    # 2. Custom diagnostic rule (positive violation + clean control + comment/string ignore)
    diag_py = SAMPLE / "custom_diag" / "check_rule.py"
    with tempfile.TemporaryDirectory(prefix="slime-y11-diag-") as td:
        tdir = Path(td)
        bad = tdir / "bad.slime"
        bad.write_text('pub fn f() -> i32 {\n    unsafe { 1 }\n}\n', encoding="utf-8")
        r_bad = run([sys.executable, "-B", str(diag_py), str(bad)], check=False)
        assert r_bad.returncode == 1, f"expected violation rc=1, got {r_bad.returncode}"
        dj = json.loads(r_bad.stdout)
        assert dj["diagnostics"][0]["code"] == "Y11_NO_UNSAFE" and dj["diagnostics"][0]["line"] == 2

        good = tdir / "good.slime"
        good.write_text(
            '// unsafe in comment\n'
            '/*\n * outer /* nested unsafe { x } */\n * still block comment TODO(x)\n */\n'
            'pub fn f() -> str {\n    "line1\nunsafe line2\nTODO(ignored)"\n}\n',
            encoding="utf-8",
        )
        r_good = run([sys.executable, "-B", str(diag_py), str(good)], check=False)
        assert r_good.returncode == 0 and json.loads(r_good.stdout)["diagnostics"] == []

        r_miss = run([sys.executable, "-B", str(diag_py), str(tdir / "missing.slime")], check=False)
        assert r_miss.returncode == 2 and "Traceback" not in r_miss.stderr
    print("ext: custom_diag flagged bad.slime (Y11_NO_UNSAFE line 2), ignored comments/strings, rejected missing file")

    # 3. Single dependency graph: old consumer (v1), upgrade to v2 (old + new pass), rollback v2 -> v1, negative control
    v1_dir = SAMPLE / "dep_graph" / "ext_lib_v1"
    v2_dir = SAMPLE / "dep_graph" / "ext_lib_v2"
    with tempfile.TemporaryDirectory(prefix="slime-y11-graph-") as td:
        tdir = Path(td)
        old_dir = tdir / "old_consumer"
        new_dir = tdir / "new_consumer"
        (old_dir / "src").mkdir(parents=True)
        (new_dir / "src").mkdir(parents=True)
        old_src = (
            "use ext_lib.{score_v1}\n"
            "test \"old consumer\" { assert score_v1(20) == 41 }\n"
        )
        new_src = (
            "use ext_lib.{score_v1, score_v2}\n"
            "test \"new consumer\" { assert score_v1(20) == 41 && score_v2(20, 3) == 61 }\n"
        )
        (old_dir / "src" / "lib.slime").write_text(old_src, encoding="utf-8")
        (new_dir / "src" / "lib.slime").write_text(new_src, encoding="utf-8")

        def write_toml(pkg_dir: Path, name: str, dep: Path) -> None:
            (pkg_dir / "slime.toml").write_text(
                f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2026"\n\n'
                f'[lib]\npath = "src/lib.slime"\n\n'
                f'[dependencies]\next_lib = {{ path = "{dep}", capabilities = [] }}\n',
                encoding="utf-8",
            )

        # Stage A: old consumer on v1
        write_toml(old_dir, "old_consumer", v1_dir)
        run([str(slime_bin), "test", str(old_dir), "--backend", "vm", "--offline"])
        run([str(slime_bin), "test", str(old_dir), "--backend", "jit", "--offline"])

        # Negative control: new consumer on v1 MUST fail closed
        write_toml(new_dir, "new_consumer", v1_dir)
        r_neg = run([str(slime_bin), "check", str(new_dir), "--offline"], check=False)
        assert r_neg.returncode != 0, "expected new_consumer to fail against ext_lib_v1"

        # Stage B: upgrade graph to v2 -> BOTH old and new consumers pass
        write_toml(old_dir, "old_consumer", v2_dir)
        write_toml(new_dir, "new_consumer", v2_dir)
        run([str(slime_bin), "test", str(old_dir), "--backend", "vm", "--offline"])
        run([str(slime_bin), "test", str(old_dir), "--backend", "jit", "--offline"])
        run([str(slime_bin), "test", str(new_dir), "--backend", "vm", "--offline"])
        run([str(slime_bin), "test", str(new_dir), "--backend", "jit", "--offline"])

        # Stage C: reversible rollback of old consumer back to v1
        write_toml(old_dir, "old_consumer", v1_dir)
        shutil.rmtree(old_dir / ".slime", ignore_errors=True)
        run([str(slime_bin), "test", str(old_dir), "--backend", "vm", "--offline"])
        run([str(slime_bin), "test", str(old_dir), "--backend", "jit", "--offline"])
    print("ext: dep_graph v1 -> v2 -> v1 reversible migration + negative control passed")


def main() -> int:
    slime_bin = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target" / "debug" / "slime"
    assert slime_bin.is_file(), f"missing slime binary: {slime_bin}"

    checked_paths, crate_count = verify_doc_paths_and_facts()
    print(f"docs: verified {checked_paths} repo paths and all {crate_count} workspace crates + facts.json matrix")

    verify_sample_extensions(slime_bin)

    sf = run([sys.executable, "-B", "tools/spec_facts.py", "--check"])
    print("spec_facts:", sf.stdout.strip().splitlines()[-1])

    cb_env = dict(os.environ)
    cb_env["SLIME_BIN"] = str(slime_bin)
    cb_env["SLIME_BIN_PREBUILT"] = "1"
    cb = run(["bash", "tools/check_docs_codeblocks.sh"], env=cb_env)
    print("codeblocks:", cb.stdout.strip().splitlines()[-1])

    print("Y11 verify OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
