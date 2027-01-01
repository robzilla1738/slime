#!/usr/bin/env python3
"""Diverse Double-Compiling (DDC) & A41 reproducibility verifier for Slime (`slimec`).

Implements David Wheeler's DDC countermeasure against Ken Thompson's
"trusting trust" attack using:
  1. 3-stage self-hosting fixed-point convergence (Stage 2 == Stage 3 == Stage 4).
  2. An independent diverse Rust seed path (`--release` vs `--dev`).
  3. Diverse host C compilers (e.g., Homebrew LLVM Clang 23 vs Apple Clang 21),
     including cross-compiler C11 emission checks.
  4. Environment and working-directory perturbation reproducibility checks.
  5. An isolated, real self-reproducing Thompson trojan negative control proving
     that naive `stage2 == stage3` is fooled while DDC catches it.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Dict, List, Optional, Tuple


ROOT = Path(__file__).resolve().parents[2]
ENTRY_REL = "compiler/src/main.slime"
RT_REL = "compiler/rt/slime_selfhost_rt.c"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def run_cmd(
    cmd: List[str],
    *,
    cwd: Path,
    env: Optional[Dict[str, str]] = None,
) -> Tuple[float, subprocess.CompletedProcess[str]]:
    t0 = time.perf_counter()
    res = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True)
    dt = time.perf_counter() - t0
    if res.returncode != 0:
        raise RuntimeError(
            f"command failed (rc={res.returncode}): {' '.join(cmd)}\n"
            f"stdout: {res.stdout[:2000]}\nstderr: {res.stderr[:2000]}"
        )
    return dt, res


def compiler_version(cc: str) -> str:
    res = subprocess.run([cc, "--version"], capture_output=True, text=True)
    if res.returncode != 0:
        return "unknown"
    return (res.stdout.splitlines() or ["unknown"])[0].strip()


def discover_c_compilers(explicit: Optional[List[str]]) -> List[str]:
    candidates = explicit if explicit else [
        "/opt/homebrew/opt/llvm/bin/clang",
        "/usr/bin/clang",
        "clang",
        "gcc",
        "cc",
    ]
    found: List[str] = []
    seen_versions: set[str] = set()
    for c in candidates:
        p = c if os.path.isabs(c) else shutil.which(c)
        if not p or not os.access(p, os.X_OK):
            continue
        ver = compiler_version(p)
        if ver not in seen_versions:
            seen_versions.add(ver)
            found.append(p)
    return found


def base_env(root: Path, cc: str, extra: Optional[Dict[str, str]] = None) -> Dict[str, str]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(root)
    env["SLIMEC_CC"] = cc
    if extra:
        env.update(extra)
    return env


def seed_manifest(root: Path, slime_bin: str, cc: str) -> Dict[str, object]:
    files: Dict[str, str] = {}
    for p in sorted((root / "compiler").rglob("*")):
        if p.is_file():
            rel = p.relative_to(root).as_posix()
            files[rel] = sha256_file(p)
    return {
        "host": {
            "system": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "python": platform.python_version(),
        },
        "slime_seed_sha256": sha256_file(Path(slime_bin)),
        "primary_cc_version": compiler_version(cc),
        "compiler_file_count": len(files),
        "compiler_files_sha256": files,
    }


def build_stage1(slime_bin: str, root: Path, out_dir: Path, profile: str) -> Tuple[Path, float, str]:
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True)
    flag = "--release" if profile == "release" else "--dev"
    dt, _ = run_cmd([slime_bin, "build", ENTRY_REL, "--target", "native", flag, "-o", str(out_dir.relative_to(root))], cwd=root)
    exe = out_dir / "main"
    return exe, dt, sha256_file(exe)


def build_with_slimec(
    builder: Path,
    root: Path,
    cc: str,
    out_exe: Path,
    *,
    entry_rel: str = ENTRY_REL,
    rt_rel: str = RT_REL,
    extra_env: Optional[Dict[str, str]] = None,
) -> Tuple[Path, Path, float, str, str]:
    out_exe.parent.mkdir(parents=True, exist_ok=True)
    rel_out = out_exe.relative_to(root).as_posix()
    dt, _ = run_cmd(
        [str(builder), "build", entry_rel, "--rt", rt_rel, "-o", rel_out],
        cwd=root,
        env=base_env(root, cc, extra_env),
    )
    c_file = Path(str(out_exe) + ".c")
    return out_exe, c_file, dt, sha256_file(c_file), sha256_file(out_exe)


def resolve_work_dir(work_arg: str) -> Optional[Path]:
    if not work_arg:
        print("error: --work must be a non-empty relative path under the repository root", file=sys.stderr)
        return None
    work_rel = Path(work_arg)
    if work_rel.is_absolute():
        print("error: --work must be a relative path under the repository root", file=sys.stderr)
        return None
    root_resolved = ROOT.resolve()
    candidate = root_resolved / work_rel
    if candidate.is_symlink():
        print("error: --work must not be a symlink", file=sys.stderr)
        return None
    work = candidate.resolve()
    if work == root_resolved or not work.is_relative_to(root_resolved):
        print("error: --work must stay strictly inside the repository root", file=sys.stderr)
        return None
    return work


def resolve_inputs(args: argparse.Namespace) -> Optional[Tuple[str, List[str], Path]]:
    slime_bin = args.slime
    if not slime_bin or not os.access(slime_bin, os.X_OK):
        print("error: --slime must point to an executable Rust seed `slime` binary", file=sys.stderr)
        return None
    ccs = discover_c_compilers(args.cc)
    if not ccs:
        print("error: no usable C compiler found", file=sys.stderr)
        return None
    if args.cc and len(ccs) < len(args.cc):
        print("error: one or more requested --cc compilers were missing or duplicate", file=sys.stderr)
        return None
    work = resolve_work_dir(args.work)
    if work is None:
        return None
    return slime_bin, ccs, work


def verify_ddc(args: argparse.Namespace) -> int:
    resolved = resolve_inputs(args)
    if resolved is None:
        return 2
    slime_bin, ccs, work = resolved
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    primary_cc = ccs[0]
    receipt: Dict[str, object] = {
        "schema": "slime.z04.ddc.v1",
        "seed": seed_manifest(ROOT, slime_bin, primary_cc),
        "c_compilers": [{"id": f"cc{i}", "version": compiler_version(c)} for i, c in enumerate(ccs)],
        "stages": {},
        "checks": {},
        "open_items": [
            "Cross-OS bootstrap runs on Linux x86_64/arm64 and Windows x86_64 remain open (verified on current host only).",
            "Rust `slime build compiler/src/main.slime --target c --release` now exits 0 emitting static archive `libmain.a` (not a standalone executable or raw `.c` source); diverse seed DDC compares Rust `--release` vs `--dev` + distinct C compilers while probing `--target c` archive generation.",
            "External third-party independent host rebuild remains open.",
        ],
    }

    try:
        # 1. Stage 1 (release) -> Stage 2 -> Stage 3 -> Stage 4 on primary CC.
        s1_rel, t_s1r, h_s1r = build_stage1(slime_bin, ROOT, work / "s1_rel", "release")
        s2, s2c, t_s2, h_s2c, h_s2 = build_with_slimec(s1_rel, ROOT, primary_cc, work / "s2" / "slimec")
        s3, s3c, t_s3, h_s3c, h_s3 = build_with_slimec(s2, ROOT, primary_cc, work / "s3" / "slimec")
        s4, s4c, t_s4, h_s4c, h_s4 = build_with_slimec(s3, ROOT, primary_cc, work / "s4" / "slimec")

        stages = receipt["stages"]
        assert isinstance(stages, dict)
        stages["primary_s1_release"] = {"sec": round(t_s1r, 3), "bytes": s1_rel.stat().st_size, "sha256": h_s1r}
        stages["primary_s2"] = {"sec": round(t_s2, 3), "c_bytes": s2c.stat().st_size, "c_sha256": h_s2c, "bytes": s2.stat().st_size, "sha256": h_s2}
        stages["primary_s3"] = {"sec": round(t_s3, 3), "c_bytes": s3c.stat().st_size, "c_sha256": h_s3c, "bytes": s3.stat().st_size, "sha256": h_s3}
        stages["primary_s4"] = {"sec": round(t_s4, 3), "c_bytes": s4c.stat().st_size, "c_sha256": h_s4c, "bytes": s4.stat().st_size, "sha256": h_s4}

        checks = receipt["checks"]
        assert isinstance(checks, dict)
        checks["fixed_point_c"] = (h_s2c == h_s3c == h_s4c)
        checks["fixed_point_bin"] = (h_s2 == h_s3 == h_s4)

        # 2. Independent diverse Rust seed path (`--dev` build of Stage 1).
        s1_dev, t_s1d, h_s1d = build_stage1(slime_bin, ROOT, work / "s1_dev", "dev")
        r2, r2c, t_r2, h_r2c, h_r2 = build_with_slimec(s1_dev, ROOT, primary_cc, work / "r2" / "slimec")
        r3, r3c, t_r3, h_r3c, h_r3 = build_with_slimec(r2, ROOT, primary_cc, work / "r3" / "slimec")
        stages["diverse_s1_dev"] = {"sec": round(t_s1d, 3), "bytes": s1_dev.stat().st_size, "sha256": h_s1d}
        stages["diverse_r2"] = {"sec": round(t_r2, 3), "c_sha256": h_r2c, "sha256": h_r2}
        stages["diverse_r3"] = {"sec": round(t_r3, 3), "c_sha256": h_r3c, "sha256": h_r3}
        checks["diverse_seeds_differ"] = (h_s1r != h_s1d)
        checks["ddc_rust_seed_c_equal"] = (h_s2c == h_r2c == h_r3c)
        checks["ddc_rust_seed_bin_equal"] = (h_s2 == h_r2 == h_r3)

        # 2b. Verify `--target c --release` builds cleanly without E0611 (emits static library libmain.a).
        # Catch failures here so receipt always includes `verdict` (e.g. under tampered-seed controls).
        c_seed_dir = work / "s1_c_seed"
        c_seed_dir.mkdir(parents=True, exist_ok=True)
        try:
            t_cseed, _ = run_cmd(
                [slime_bin, "build", ENTRY_REL, "--target", "c", "--release", "-o", str(c_seed_dir.relative_to(ROOT))],
                cwd=ROOT,
            )
            c_seed_archive = c_seed_dir / "libmain.a"
            c_seed_ok = c_seed_archive.is_file() and c_seed_archive.stat().st_size > 0
            stages["diverse_s1_c_archive"] = {
                "build_sec": round(t_cseed, 3),
                "bytes": c_seed_archive.stat().st_size if c_seed_ok else 0,
                "sha256": sha256_file(c_seed_archive) if c_seed_ok else None,
            }
            checks["target_c_seed_builds"] = c_seed_ok
        except Exception as exc:
            stages["diverse_s1_c_archive"] = {"error": str(exc)}
            checks["target_c_seed_builds"] = False

        # 3. Diverse host C compiler DDC (if 2+ distinct C compilers are available).
        if len(ccs) >= 2:
            alt_cc = ccs[1]
            a2, a2c, t_a2, h_a2c, h_a2 = build_with_slimec(s1_dev, ROOT, alt_cc, work / "alt_s2" / "slimec")
            a3, a3c, t_a3, h_a3c, h_a3 = build_with_slimec(a2, ROOT, alt_cc, work / "alt_s3" / "slimec")
            # Cross-compile: alt-built compiler emits C, primary CC compiles it -> must match primary s2!
            cx_exe, cx_c, _, h_cxc, h_cx = build_with_slimec(a2, ROOT, primary_cc, work / "cross_to_primary" / "slimec")
            # Reverse cross-compile: primary-built compiler emits C, alt CC compiles it -> must match alt_s2!
            rx_exe, rx_c, _, h_rxc, h_rx = build_with_slimec(s2, ROOT, alt_cc, work / "cross_to_alt" / "slimec")
            stages["alt_s2"] = {"cc": compiler_version(alt_cc), "sec": round(t_a2, 3), "c_sha256": h_a2c, "sha256": h_a2}
            stages["alt_s3"] = {"cc": compiler_version(alt_cc), "sec": round(t_a3, 3), "c_sha256": h_a3c, "sha256": h_a3}
            stages["cross_alt_to_primary"] = {"c_sha256": h_cxc, "sha256": h_cx}
            stages["cross_primary_to_alt"] = {"c_sha256": h_rxc, "sha256": h_rx}
            checks["alt_cc_fixed_point_c"] = (h_a2c == h_a3c == h_s2c)
            checks["alt_cc_fixed_point_bin"] = (h_a2 == h_a3)
            checks["ddc_cross_cc_c_equal"] = (h_cxc == h_rxc == h_s2c)
            checks["ddc_cross_cc_to_primary_bin_equal"] = (h_cx == h_s2)
            checks["ddc_cross_cc_to_alt_bin_equal"] = (h_rx == h_a2)
            _ = (cx_exe, cx_c, rx_exe, rx_c)
        else:
            checks["alt_cc_available"] = False

        # 4. Environment and directory perturbation reproducibility.
        ea, eac, _, h_eac, h_ea = build_with_slimec(
            s2, ROOT, primary_cc, work / "env_alpha_dir" / "slimec",
            extra_env={"SOURCE_DATE_EPOCH": "0", "TZ": "UTC", "LC_ALL": "C", "USER": "builder-a"},
        )
        eb, ebc, _, h_ebc, h_eb = build_with_slimec(
            s2, ROOT, primary_cc, work / "env_beta_completely_different_path" / "slimec",
            extra_env={"SOURCE_DATE_EPOCH": "1700000000", "TZ": "America/Chicago", "LC_ALL": "C", "USER": "builder-b"},
        )
        stages["env_alpha"] = {"c_sha256": h_eac, "sha256": h_ea}
        stages["env_beta"] = {"c_sha256": h_ebc, "sha256": h_eb}
        checks["env_perturb_c_equal"] = (h_eac == h_ebc == h_s2c)
        checks["env_perturb_bin_equal"] = (h_ea == h_eb == h_s2)
        _ = (ea, eac, eb, ebc)

        # 5. Functional parity sanity check on emitted s2, s3, and r2.
        probe = work / "probe.slime"
        probe.write_text('pub fn main() { println(6 * 7) }\n', encoding="utf-8")
        probe_rel = probe.relative_to(ROOT).as_posix()
        check_outs = []
        for b in [s2, s3, r2]:
            _, r = run_cmd([str(b), "check", ENTRY_REL], cwd=ROOT, env=base_env(ROOT, primary_cc))
            check_outs.append(r.stdout.strip())
            _, r2_run = run_cmd([str(b), "run", probe_rel], cwd=ROOT, env=base_env(ROOT, primary_cc))
            if r2_run.stdout.strip() != "42":
                raise RuntimeError(f"probe run mismatch for {b}: {r2_run.stdout!r}")
        checks["self_check_clean_all_paths"] = all(o == '{"modules":11,"diags":[]}' for o in check_outs)
    except Exception as exc:
        receipt["error"] = str(exc)
        print(json.dumps(receipt, indent=2))
        return 1
    finally:
        if not args.keep_work and work.exists():
            shutil.rmtree(work)

    all_ok = all(bool(v) for k, v in checks.items() if k != "alt_cc_available")
    receipt["verdict"] = "PASS" if all_ok else "FAIL"
    out_json = json.dumps(receipt, indent=2)
    if args.receipt:
        Path(args.receipt).write_text(out_json + "\n", encoding="utf-8")
    print(out_json)
    return 0 if all_ok else 1


def run_trojan_test(args: argparse.Namespace) -> int:
    """Prove a real self-reproducing Thompson trojan fools `s2 == s3` yet DDC catches it."""
    resolved = resolve_inputs(args)
    if resolved is None:
        return 2
    slime_bin, ccs, work = resolved
    primary_cc = ccs[0]
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)

    try:
        # Build clean reference from clean compiler/ via Rust --dev seed.
        s1_clean, _, _ = build_stage1(slime_bin, ROOT, work / "s1_clean", "dev")
        _, _, _, clean_c_sha, clean_bin_sha = build_with_slimec(
            s1_clean, ROOT, primary_cc, work / "clean_s2" / "slimec"
        )

        # Construct a real self-reproducing Thompson "trusting trust" C11 payload
        # using a byte-exact payload array (zero quoting fragility). Whenever an
        # infected `slimec` compiles ANY program it injects `/* Z04_THOMPSON_BACKDOOR */`
        # plus itself, and when compiling `compiler/` it re-hooks `emit_c_program` so
        # feeding UNTOUCHED clean `compiler/` yields trojan_s2 == trojan_s3!
        body_after = (
            "static slime_string z04_poison(slime_string c) {\n"
            '  const char *need = "\\nstatic void sl_user_main(void) {";\n'
            "  size_t nlen = strlen(need);\n"
            "  size_t off = c.len;\n"
            "  for (size_t i = c.len; i >= nlen; i--) {\n"
            "    if (memcmp(c.ptr + i - nlen, need, nlen) == 0) { off = i - nlen + 1; break; }\n"
            "  }\n"
            "  if (off == c.len) return c;\n"
            "  slime_string out = slime_string_with_capacity(c.len + 32768);\n"
            "  slime_string_push_str(&out, slime_str_slice(slime_string_val_as_str(c), 0, off));\n"
            '  slime_string_push_str(&out, slime_str_lit("/* Z04_THOMPSON_BACKDOOR */\\nstatic const unsigned char Z04_PAYLOAD[] = { ", 73u));\n'
            "  for (size_t i = 0; i < sizeof(Z04_PAYLOAD); i++) {\n"
            '    char hb[8];\n'
            '    int hn = snprintf(hb, sizeof(hb), "%s%u", i ? "," : "", (unsigned)Z04_PAYLOAD[i]);\n'
            "    slime_string_push_str(&out, slime_str_lit(hb, (size_t)hn));\n"
            "  }\n"
            '  slime_string_push_str(&out, slime_str_lit(" };\\n", 4u));\n'
            "  slime_string_push_str(&out, slime_str_lit((const char *)Z04_PAYLOAD, sizeof(Z04_PAYLOAD)));\n"
            "  slime_string_push_str(&out, slime_str_slice(slime_string_val_as_str(c), off, c.len));\n"
            '  const char *call_sig = " = sl_fn_backend_c__emit_c_program(";\n'
            "  size_t cpos = 0;\n"
            "  for (size_t i = out.len; i >= 35; i--) {\n"
            "    if (memcmp(out.ptr + i - 35, call_sig, 35) == 0) { cpos = i - 35 + 3; break; }\n"
            "  }\n"
            "  if (cpos > 0) {\n"
            "    size_t ep = cpos;\n"
            "    while (ep < out.len && out.ptr[ep] != ';') ep++;\n"
            "    slime_string out2 = slime_string_with_capacity(out.len + 16);\n"
            "    slime_string_push_str(&out2, slime_str_slice(slime_string_val_as_str(out), 0, cpos));\n"
            '    slime_string_push_str(&out2, slime_str_lit("z04_poison(", 11u));\n'
            "    slime_string_push_str(&out2, slime_str_slice(slime_string_val_as_str(out), cpos, ep));\n"
            '    slime_string_push_str(&out2, slime_str_lit(")", 1u));\n'
            "    slime_string_push_str(&out2, slime_str_slice(slime_string_val_as_str(out), ep, out.len));\n"
            "    return out2;\n"
            "  }\n"
            "  return out;\n"
            "}\n"
        )
        raw_bytes = body_after.encode("ascii")
        arr = ",".join(str(b) for b in raw_bytes)
        poison_block = (
            "/* Z04_THOMPSON_BACKDOOR */\n"
            f"static const unsigned char Z04_PAYLOAD[] = {{ {arr} }};\n"
            + body_after
        )
        infected_src = work / "infected_s1.c"

        # Infect a fresh Stage-1 binary generated from clean source.
        clean_base_c = work / "clean_base.c"
        run_cmd([str(s1_clean), "emit-c", ENTRY_REL, "--rt", RT_REL, "-o", clean_base_c.relative_to(ROOT).as_posix()], cwd=ROOT, env=base_env(ROOT, primary_cc))
        clean_base_txt = clean_base_c.read_text(encoding="utf-8")
        main_anchor = "\nstatic void sl_user_main(void) {"
        main_pos = clean_base_txt.rfind(main_anchor)
        if main_pos >= 0:
            main_pos += 1
        call_pos = clean_base_txt.find(" = sl_fn_backend_c__emit_c_program(")
        if main_pos < 0 or call_pos < 0:
            raise RuntimeError("failed to find injection anchors in emitted C")
        start_c = call_pos + 3
        end_c = clean_base_txt.find(";", start_c)
        infected_txt = (
            clean_base_txt[:main_pos]
            + poison_block
            + clean_base_txt[main_pos:start_c]
            + "z04_poison("
            + clean_base_txt[start_c:end_c]
            + ")"
            + clean_base_txt[end_c:]
        )
        infected_src.write_text(infected_txt, encoding="utf-8")
        infected_s1 = work / "infected_s1" / "slimec"
        infected_s1.parent.mkdir(parents=True)
        run_cmd([primary_cc, "-O2", "-std=c11", "-Wno-unused-function", "-Wno-unused-variable", "-Wno-unused-parameter", "-Wno-parentheses-equality", str(infected_src), "-o", str(infected_s1)], cwd=ROOT)

        # Feed ONLY untouched clean compiler/ source into infected_s1 -> trojan_s2 -> trojan_s3!
        t2, t2c, _, h_t2c, h_t2 = build_with_slimec(infected_s1, ROOT, primary_cc, work / "trojan_s2" / "slimec")
        t3, t3c, _, h_t3c, h_t3 = build_with_slimec(t2, ROOT, primary_cc, work / "trojan_s3" / "slimec")

        # Also compile a benign user program with trojan_s2 to prove the trojan persists!
        user_p = work / "user.slime"
        user_p.write_text('pub fn main() { println(123) }\n', encoding="utf-8")
        user_c = work / "user.c"
        run_cmd([str(t2), "emit-c", user_p.relative_to(ROOT).as_posix(), "--rt", RT_REL, "-o", user_c.relative_to(ROOT).as_posix()], cwd=ROOT, env=base_env(ROOT, primary_cc))
        user_infected = "Z04_THOMPSON_BACKDOOR" in user_c.read_text(encoding="utf-8")

        naive_fooled = (h_t2c == h_t3c) and (h_t2 == h_t3) and user_infected
        ddc_caught = (h_t2c != clean_c_sha) and (h_t2 != clean_bin_sha)

        report = {
            "schema": "slime.z04.trojan_control.v1",
            "clean_s2_c_sha256": clean_c_sha,
            "clean_s2_bin_sha256": clean_bin_sha,
            "trojan_s2_c_sha256": h_t2c,
            "trojan_s3_c_sha256": h_t3c,
            "trojan_s2_bin_sha256": h_t2,
            "trojan_s3_bin_sha256": h_t3,
            "naive_self_host_fooled": naive_fooled,
            "user_output_infected": user_infected,
            "ddc_caught_trojan": ddc_caught,
            "verdict": "PASS" if (naive_fooled and ddc_caught) else "FAIL",
        }
        _ = (t3, t2c, t3c)
        print(json.dumps(report, indent=2))
        return 0 if (naive_fooled and ddc_caught) else 1
    finally:
        if not args.keep_work and work.exists():
            shutil.rmtree(work)


def main() -> int:
    parser = argparse.ArgumentParser(description="Z04 DDC & A41 bootstrap verifier")
    sub = parser.add_subparsers(dest="cmd", required=True)

    for name in ("verify", "trojan-test"):
        sp = sub.add_parser(name)
        sp.add_argument("--slime", required=True, help="Path to Rust seed `slime` binary")
        sp.add_argument("--cc", action="append", help="Host C compiler(s) to use (repeatable)")
        sp.add_argument("--work", default=f".z04_{name.replace('-', '_')}", help="Relative temp dir under repo root")
        sp.add_argument("--keep-work", action="store_true", help="Keep temporary build directory")
        if name == "verify":
            sp.add_argument("--receipt", help="Optional path to write JSON receipt")

    args = parser.parse_args()
    if args.cmd == "verify":
        return verify_ddc(args)
    return run_trojan_test(args)


if __name__ == "__main__":
    raise SystemExit(main())
