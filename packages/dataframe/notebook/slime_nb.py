#!/usr/bin/env python3
"""Single-compiler Slime notebook (`.slime-nb.json`) and script runner.

Shares the exact same `slime` binary for every cell and script execution,
emitting a deterministic executed notebook JSON + optional SVG chart files.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path


def run_slime(slime_bin: str, work_dir: Path, slime_file: Path, extra_args: list[str] | None = None, df_pkg_dir: Path | None = None) -> tuple[int, str, str]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(work_dir)
    if df_pkg_dir is not None:
        with tempfile.TemporaryDirectory(prefix="slime_scr_") as td:
            tmp = Path(td)
            (tmp / "slime.toml").write_text(
                '[package]\nname = "script_session"\nversion = "0.1.0"\nedition = "2026"\n\n'
                '[[bin]]\nname = "script_main"\npath = "src/main.slime"\n\n'
                '[dependencies]\n'
                f'dataframe = {{ path = "{df_pkg_dir.resolve()}", capabilities = [] }}\n'
                f'orders_pkg = {{ path = "{(df_pkg_dir / "examples/orders_pkg").resolve()}", capabilities = [] }}\n',
                encoding="utf-8",
            )
            (tmp / "src").mkdir()
            (tmp / "src/main.slime").write_text(slime_file.read_text(encoding="utf-8"), encoding="utf-8")
            cmd = [slime_bin, "run", str(tmp)]
            if extra_args:
                cmd.extend(extra_args)
            proc = subprocess.run(cmd, cwd=work_dir, env=env, capture_output=True, text=True)
            return proc.returncode, proc.stdout, proc.stderr
    cmd = [slime_bin, "run", str(slime_file)]
    if extra_args:
        cmd.extend(extra_args)
    proc = subprocess.run(cmd, cwd=work_dir, env=env, capture_output=True, text=True)
    return proc.returncode, proc.stdout, proc.stderr


def execute_notebook(slime_bin: str, nb_path: Path, out_path: Path, df_pkg_dir: Path) -> dict:
    nb = json.loads(nb_path.read_text(encoding="utf-8"))
    if nb.get("format") != "slime-notebook-v1":
        raise ValueError(f"unsupported notebook format: {nb.get('format')!r}")
    results = []
    with tempfile.TemporaryDirectory(prefix="slime_nb_") as td:
        tmp = Path(td)
        toml = tmp / "slime.toml"
        toml.write_text(
            '[package]\nname = "nb_session"\nversion = "0.1.0"\nedition = "2026"\n\n'
            '[[bin]]\nname = "nb_cell"\npath = "src/main.slime"\n\n'
            '[dependencies]\n'
            f'dataframe = {{ path = "{df_pkg_dir.resolve()}", capabilities = [] }}\n'
            f'orders_pkg = {{ path = "{(df_pkg_dir / "examples/orders_pkg").resolve()}", capabilities = [] }}\n',
            encoding="utf-8",
        )
        src_dir = tmp / "src"
        src_dir.mkdir()
        preamble = []
        for idx, cell in enumerate(nb.get("cells", [])):
            ctype = cell.get("type")
            if ctype == "markdown":
                results.append({"id": cell.get("id", f"c{idx}"), "type": "markdown", "source": cell.get("source", "")})
                continue
            if ctype != "code":
                raise ValueError(f"unknown cell type: {ctype!r}")
            code = cell.get("source", "")
            if cell.get("persist_preamble"):
                preamble.append(code)
                main_src = "\n".join(preamble)
            else:
                main_src = "\n".join(preamble) + ("\n" if preamble else "") + code
            main_file = src_dir / "main.slime"
            main_file.write_text(main_src, encoding="utf-8")
            env = os.environ.copy()
            env["SLIME_GRANT_FS_ROOT"] = str(nb_path.parent.resolve())
            proc = subprocess.run(
                [slime_bin, "run", str(tmp)],
                cwd=nb_path.parent.resolve(),
                env=env,
                capture_output=True,
                text=True,
            )
            results.append(
                {
                    "id": cell.get("id", f"c{idx}"),
                    "type": "code",
                    "exit_code": proc.returncode,
                    "stdout": proc.stdout,
                    "stderr": proc.stderr,
                }
            )
            if proc.returncode != 0:
                break
    executed = {"format": "slime-notebook-v1", "compiler": Path(slime_bin).name, "cells": results}
    out_path.write_text(json.dumps(executed, indent=2) + "\n", encoding="utf-8")
    return executed


def main() -> int:
    if len(sys.argv) < 4:
        print("usage: slime_nb.py <slime-bin> notebook <in.slime-nb.json> <out.json> <df-pkg-dir>", file=sys.stderr)
        print("       slime_nb.py <slime-bin> script <in.slime> [args...]", file=sys.stderr)
        return 2
    slime_bin = sys.argv[1]
    mode = sys.argv[2]
    if mode == "notebook":
        if len(sys.argv) != 6:
            return 2
        res = execute_notebook(slime_bin, Path(sys.argv[3]), Path(sys.argv[4]), Path(sys.argv[5]))
        bad = [c for c in res["cells"] if c["type"] == "code" and c["exit_code"] != 0]
        return 1 if bad else 0
    if mode == "script":
        script = Path(sys.argv[3]).resolve()
        df_pkg = Path(sys.argv[4]).resolve() if len(sys.argv) >= 5 else None
        extra = sys.argv[5:] if len(sys.argv) >= 6 else []
        rc, out, err = run_slime(slime_bin, script.parent, script, extra, df_pkg)
        sys.stdout.write(out)
        sys.stderr.write(err)
        return rc
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
