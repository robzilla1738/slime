# Z03 · Floating-point intrinsic calls

Darwin 27.3 arm64, Clang 23.1.8, Slime 0.0.10 seed from 34fcce2f, Python 3.15. Reproduction 72191627 on ed01af7c accepted all four malformed scalar calls, reported E0401 on reuse in a cosine recurrence and rejected sin at execution in the interpreter. The native compiler emitted zero for several calls. Copying an ordinary float passed. Additional checker cases in 1240d176 exposed missing arity and operand validation for dot.

At 7c2bfe55 all five focused tests passed in 0.89 seconds, including 17 functions at both widths, the recurrence and seven invalid expressions. The 25 generated programs matched, including three traps. Stages two and three produced identical C and identical binaries (SHA-256 9c90efbcf181df7c87de75d38a1fd790a48bea97697d2ed666a5886500137f7a). The executable grew from 526,360 to 527,592 bytes. The two native compilations took 3.24 and 2.93 seconds.

Set SLIME to the absolute path of the seed executable. Use a fresh relative Z03_WORK inside the checkout for bootstrap file grants. Run the last Python command on the combined tree at 0655596d with Z03_SLIMEC still pointing to this build.

```sh
export SLIMEC_CC="$(command -v clang)"
export Z03_WORK=target/float3
bash compiler/tests/stage_bootstrap.sh
export Z03_SLIMEC="$PWD/$Z03_WORK/s2/slimec"
python3 -B compiler/tests/math_calls.py -v
python3 -B - <<'PY'
import glob, os, subprocess
for pattern in ('std/*.slime', 'packages/*/src/*.slime', 'examples/*.slime'):
    files = sorted(glob.glob(pattern))
    bad = [f for f in files if subprocess.run([os.environ['Z03_SLIMEC'], 'check', f], capture_output=True).returncode]
    print(pattern, len(files) - len(bad), len(files), bad)
PY
```

File checks passed for 57 standard library, 185 package and eight example sources. Previously 17 paths into the Opus decoder failed. Inferring dot as f32 also prevented a false f64 mismatch in five graphics checks. This tests vector type checking only. Vector execution, half precision, the remaining intrinsics, full stage equivalence, other hosts and qualified performance remain open.

## Review correction at d3bceb91

An independent two-module program exposed an unrelated private cosine being called by both engines. Additional controls at 1d6fbaee and 0e9c0031 exposed missing floating and integer absolute values. Removing the unconditional free-function search across modules also revealed a lost module path for imported generic calls. MIR now carries that path through specialization.

```sh
export Z03_WORK=target/float5
SLIMEC_CC="$(command -v clang)" bash compiler/tests/stage_bootstrap.sh
export Z03_SLIMEC="$PWD/$Z03_WORK/s2/slimec"
python3 -B compiler/tests/math_calls.py -v
python3 -B compiler/tests/generic_calls.py -v
```

Seven math tests took 1.43 seconds. All 14 generic controls passed in 1.94 seconds. Both 527,592-byte stages match at SHA-256 02bcc4bf911650f93cb2f819a55ab14cf8ba4bd72e6b0bdeb07b3e82335755b1. All 25 generated programs matched. The combined source checks above also passed after the lookup and abs correction, before the final MIR path fix.
