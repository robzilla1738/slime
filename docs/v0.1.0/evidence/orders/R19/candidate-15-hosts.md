# R19 host checks during the Candidate 15 and 16 builds

The [Candidate 15 checkpoint](https://github.com/robzilla1738/slime/commit/594c262b7530b1763660686bc8f3f5c54bb787d4) is a verification branch. The following runs isolate specific failures. Full CI, independent acceptance and the release decision remain open.

## Windows child tasks

| Windows x86-64 MSVC diagnostic | Suites | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: | ---: |
| [Before, `a0e527f7`](https://github.com/robzilla1738/slime/actions/runs/53013920135/job/164150257121) | 15 | 72 | 11 | 0 |
| [After, `52a8e0f9`](https://github.com/robzilla1738/slime/actions/runs/53014321953/job/164151612368) | 16 | 85 | 0 | 0 |

The first run instrumented task stack admission. The Windows fiber reserved 262,144 bytes. Only 258,352 bytes remained in one recorded call before the 262,144-byte safety margin. Even a 1,152-byte frame was refused with zero available bytes. Nine failing cases covered network round trips, concurrent weak references, two loopback scenarios, a bounded crawler, captured views, channel transfers, channel statistics and select.

The second run removed instrumentation and included [the shared 8 MiB task stack reservation](https://github.com/robzilla1738/slime/pull/466). Windows commits pages on demand. The 6 MiB JIT cap and runtime margin stayed fixed. Both new cases passed. A spawned task returned repeatedly with a 512 KiB frame, and a task over the JIT limit reported out of memory. The original nine failures passed. The COFF two-archive final link also passed.

The remaining two first-run failures were both map proofs. Solver code was unchanged between these diagnostics. The first proof timed out after 9,095 ms, then succeeded in 6,561 ms under its original 9,000 ms budget. All eight faulty versions timed out on the second run. The passing result does not show reliable timing or a concrete counterexample for any mutation.

## Linux sanitizer coverage

[The Linux diagnostic on `df7b3659`](https://github.com/robzilla1738/slime/actions/runs/53016343280/job/164158355423) used Ubuntu 24.04 and Clang 18.1.3. All eight provider audits passed with the [explicit workspace member](https://github.com/robzilla1738/slime/pull/470). [Both newly registered C tests](https://github.com/robzilla1738/slime/pull/472) compiled and executed under address, thread and undefined behavior sanitizers. Six executions passed with zero compile-only results. The full release workflow uses LLVM 23 and additional tests.

## Reproduce the diagnostics

The isolated [Windows workflow](https://github.com/robzilla1738/slime/blob/52a8e0f9703cab30e976e5291f9f45206dddbbb5/.github/workflows/c14-windows-pool.yml) installs the full LLVM 23.1.3 archive and the locked Z3 wheel. Run the following in its MSVC shell at the after revision.

```powershell
cargo test --locked --no-fail-fast -p slime-cranelift --test c03_limits_parity --test c03_review_cranelift_adversarial --test c03_frame_entry -p slime-lower --test s07_deadline_race --test s07_review_chan_stat_adversarial --test s07_select --test c03_task_stack -p slime-cli --test fix_spawn_jit_chan --test l03_review_adversarial --test s02_loopback_and_cli --test s02_review_cli_blind --test s07_task_composition --test t26_compiler_ergonomics --test native_handles -p slime-verify --test c05_verification_suite --test c05_closure_rev_adversarial -- --nocapture --test-threads=1
```

On Linux at the diagnostic revision, run the provider checks and then the two tests from the manifest.

```sh
python3 -B bench/v008/ci/test_audit.py
python3 -B runtime/contracts/run_sanitizers.py --selftest
python3 -B runtime/contracts/run_sanitizers.py --test c7_review_epoll --test c8_nested_reduce
```

While the logs are retained, use GitHub CLI and Python to compare the three recorded jobs.

```sh
python3 - <<'PY'
import collections
import re
import subprocess

def log(job):
    url = f"repos/robzilla1738/slime/actions/jobs/{job}/logs"
    data = subprocess.check_output(["gh", "api", url, "--allow-escape-sequences"])
    return data.decode("utf-8-sig", "replace")

before = log(164150257121)
after = log(164151612368)
host = log(164158355423)
def summary(text):
    rows = re.findall(r"test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored;", text)
    return (len(rows), *(sum(map(int, col)) for col in zip(*rows)))

assert summary(before) == (15, 72, 11, 0), summary(before)
assert summary(after) == (16, 85, 0, 0), summary(after)
failed = re.findall(r"\btest (\w+) \.\.\. FAILED", before)
passed = re.findall(r"\btest (\w+) \.\.\. ok", after)
assert len(failed) == len(set(failed)) == 11 and set(failed) <= set(passed)
assert "C15 child status=7 charge=1152 limit=0 available=0" in before
assert "real map.erase_index => Timeout" in before
assert "real map.erase_index => Proved" in after
assert len(re.findall(r"map mutation .*?=> Timeout", after)) == 8
assert "Ran 8 tests" in host and "sanitizer summary: 6 passed" in host
rows = re.findall(r"PASS\s+(address|thread|undefined)\s+\S+/tests/(c7_review_epoll|c8_nested_reduce)", host)
assert collections.Counter(rows) == collections.Counter(
    (san, case) for san in ("address", "thread", "undefined")
    for case in ("c7_review_epoll", "c8_nested_reduce")
)
print(summary(before), summary(after), len(rows))
PY
```
