# Slime 0.0.8 · Slime3D issue verification

**Development branch** `codex/v0.0.8` · **Issue verification revision** `48b2b0f` · **Host** shared Linux x86-64, four CPU equivalents, LLVM 23

The [large-project guide](../v0.0.8-slime3d.md) maps the compiler
changes and CLI options to [issue #2](https://github.com/robzilla1738/slime/issues/2)
and [issue #3](https://github.com/robzilla1738/slime/issues/3). GitHub still
shows both issues open. The fixes are in [draft PR #4](https://github.com/robzilla1738/slime/pull/4). No Slime3D source, binaries or
benchmarks have been added to Slime. The following checks use Slime3D
`a97b582`, the revision named in #2. The later UI report gives the Slime
compiler revision and reduced examples.

## Compatibility and regression coverage

| Check | Result |
|---|---|
| Package graph | `slime check crates/agent` accepted 18 packages and 138,851 lines with zero errors. This caught 18 alias method conflicts and two ownership regressions during development. |
| Formatter | All 115 files from those libraries and the separate fuzz package passed a second formatting check on copies. An earlier syntax check also found stable output for 853 parseable Slime files. |
| Renderer | Two real tests passed together with verified JIT and two jobs, covering BVH intersection and shadow occlusion, then GPU vertex and uniform packing. |
| Native build | A separate five-package probe built a default scene, checked one light and returned 12 triangles. A cold three-unit release build reused zero objects. Repeating it reused all three and produced the same result. The probe exposed a missing nested-vector destructor dependency, now covered by a five-line regression case. |
| Cross-backend IO | VM, JIT, native run and a built release executable preserved a text header followed by two complete byte ranges in short chunks. The test checks EOF and limit handling. |
| Ownership | New tests compare VM and verified JIT release traces across exchange, collection payloads and failed workers. Native runs and three-unit executables also returned 231 for exchange and 2 for string shortening. |
| Combined tests | 108 top-level Rust tests and seven nested Slime checks passed with zero failures or skips, including real and memory file access, 100,000 parked tasks, shader validation, generated API agreement, package tests and a native X11 window under Xvfb. |
| Static checks | Strict Clippy passed for all workspace targets. API documentation regeneration agreed with the checked-in contract. The semantic suite passed 109 checks on 33 sources, including the source-level allocation call path. |

These results come from the issue worktree and incremental development builds.
The combined suite used `aae2141`. Subsequent work updated the
qualification assertion for user-facing names and added reachability
analysis before JIT code generation. A release build also checked the
17-package fuzz graph and 18-package agent graph with zero errors. All
89 optimized CLI tests passed with reachability selection enabled.
The last commit improves fixture assertion messages. The release CLI
from that commit and the one used for the final Slime3D comparisons
both have SHA-256 `53d304d995035dff50382a80d95b84d6b45310ea53063e3d3b855e8e19dacb52`.

## JIT performance

Measured three separate invocations per case in alternating order. Each
invocation ran in a fresh process with recording disabled and JSON output.
All selected tests passed on every run. CPU is the sum of user and system
seconds for the child processes. Wall time includes scheduling delays from
other builds and is particularly noisy. The table gives median CPU seconds. The middle column isolates the first
improvement, sharing compiled code among tests. The final column includes
the second improvement, eliminating unrelated code before JIT compilation.

| Slime3D math package | Earlier 9f9c1ce | Shared image 017bd2f | Selected code 2aedc3b |
|---|---:|---:|---:|
| One test, verified JIT | 7.40 s | 7.81 s | 0.65 s |
| All eight, verified JIT | 57.44 s | 7.14 s | 5.44 s |
| All eight, verified JIT, four jobs | unavailable | 7.53 s | 5.48 s |
| All eight, regular JIT | 7.91 s | 1.45 s | 0.90 s |

The verified eight-test suite used about **90.5% less CPU time**.
Wall-clock medians fell from 111.84 s to 7.81 s for eight verified tests
and from 13.86 s to 1.05 s for the single quaternion test. No result from
this shared host is a release performance guarantee.

The original `analyze_scene_render` four-thread test ran with
`--jit-verify` before and after reachability selection. Both invocations
passed with empty stderr. The CLI reported 551.33 s before and 180.99 s
after, including JIT preparation. The bodies took 277 and 238 ms.
The paired renderer tests took 127.93 s and 9.64 s respectively.
These are individual observations with varying contention. The large
cold compilation time still matters even after the reduction.

Repeat `--filter` to combine queries. Separate invocations still compile
independently. Slime checks the entire package before choosing which
functions to compile, then verifies the smaller module as well.
Independent compilation units are
opt-in because splitting can cost more on small programs. The probe does
not establish a cold or incremental build time for the whole application.

```sh
slime check crates/agent
slime test crates/math --backend jit --jit-verify --no-record --json
slime test crates/math --backend jit --jit-verify --no-record --json --jobs 4
slime test crates/render --backend jit --jit-verify --jobs 2 --no-record --json --filter "RenderScene SAH" --filter "GPU batch packing"
slime test crates/ops --backend jit --jit-verify --filter analyze_scene_render --no-record --json
```

## Timing and workspace caveats

The first two workspace sweeps overlapped the changes. The first found six
failing targets. Those included the generated Rust consumer, the API
contract, the Asteroids window build, pattern ownership, the DSP callback
budget and the LSP warm edit budget. Each affected check subsequently
passed. The second sweep recorded 1,173 passed, four failed and ten
ignored. Its four affected targets passed all 24 tests together on rerun. The virtual X display needed X11 headers and Xvfb. One simultaneous
compiler rebuild coincided with a cache miss. The fixed-binary test passed.

* With other builds running, the original 20 ms callback hot-swap budget
  was missed at 43.19 and 38.77 ms. The same debug test later passed
  three consecutive invocations at 9.66, 9.85 and 9.09 ms.
* A loaded DSP run missed three deadlines in 900 callbacks. A warm LSP
  edit took 54.29 ms against a 30 ms limit. Both tests passed on rerun.
  All 15 Cranelift differential tests and both DSP tests passed in an
  optimized build with timing assertions enabled.
* An uninterrupted run of the frozen issue worktree recorded another
  two missed 64-frame deadlines in 900 callbacks. The worst took 2.52 ms
  against a 1.33 ms budget. Both tests in the same debug binary then
  passed three consecutive serial reruns with default limits.
* These are shared-host observations. They cannot establish a worst-case
  guarantee. No thresholds were raised to obtain a passing result.

The frozen issue run reported 1,177 passes, one failed timing test and
10 ignored across its test summaries. The later `48b2b0f` Linux smoke
qualification passed independent evidence verification with receipt
`3853ea795a8b1c9417cd43d3d49241ef7153f1b9345906bef17a8830ab6f6aa6`.

## 3D city findings in issue #5

[Compiler change b75f602](https://github.com/robzilla1738/slime/commit/b75f60270b472f1b5cf0a946ca91fc89bfba8508) addresses [the 3D city report](https://github.com/robzilla1738/slime/issues/5). Verification used the supplied reproductions, Slime's own shader suites and Apex Vela. The original city application was not available.

| Item | Change and verification |
|---|---|
| 1. Numeric methods | Integer and floating-point `min`, `max` and `clamp` share lowering with the free functions. Tests cover evaluation order, signed and unsigned bounds, f64 precision and chained calls. |
| 2. Vector arithmetic | The checker accepts broadcast through a match on either side of multiplication and on the scalar side of division. Tests still reject mismatched shapes and element types. |
| 3. Unconstrained integers | Method lookup uses the default integer type while preserving later constraints. The range variable and incremented counter work in VM, JIT, native and WebAssembly runs. |
| 4. Check and build | Both report `E_GPU_VALIDATION` on the missing `@copy` at line 1, column 1. Standalone and package tests cover human output, JSON and the corrected code. |
| 5. Entry points | Each entry can reuse a slot under another name. Shared names keep a consistent layout. The checker rejects collisions within one entry and validation follows helper calls. The manifest and WebGPU host distinguish entries, including aliased combined descriptors for SPIR-V. |
| 6. Source ranges | The exact failing sample in the report is highlighted at line 5, column 13, bytes 215 through 236 inclusive. Derivative tests also cover helper calls. |
| 7. Hints | Check, build and test suggest `len` and `const` for the reported cases. Only float-to-i32 attempts receive the truncation hint. Binding conflicts name the first declaration. The explanation for E0323 includes unsupported methods. |
| 8. WebGL2 | [GLSL ES output and host bindings](../v0.0.8-webgl2.md) are opt-in with `--emit-shaders --emit-glsl-es`. Chromium returned all 16 expected RGBA bytes for a 2×2 draw. It also compiled 25 Apex Vela shaders and linked 18 programs. The manifest resolved 22 uniform blocks and 31 textures. |
| WebAssembly help | Build help explains read-only and mutable slice conventions and links the [trap code and memory guide](../v0.3-wasm-memory.md). |

WebGL2 supports vertex and fragment stages. The translator supports one sampler per texture per entry. The SPIR-V tests passed Vulkan 1.1 and 1.2 binary validation. Those checks do not establish parity on physical GPUs. The issue remains open for review.

## Release limits

The original [release plan](SLIME-v0.0.8-PLAN.md) remains active. See the
[Linux development results](../v0.0.8-linux-development.md) for the
revision-specific recording, service recovery, editor and resource evidence.
The pre-delta eight-cell recording matrix had zero passing cells.
The static Linux Dispatch resource check passed on `5556ba0`. The [Linux verification report](SLIME-0.0.8-FIX-LIST-VERIFICATION.md) distinguishes the latest measured revision from prior results. Physical Vulkan and Metal
parity, quiet-host platform measurements and independent operator trials
remain outstanding. The two-hour endurance run remains deferred.
