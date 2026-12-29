# R14 · Resolve conflicting language and codegen checks

- Author: `nix`
- Branch: `v0.1.0/work/R14-resolve-conflicting-language-and-codegen`
- Base: `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
- Final code commit: `76e9a2be` (after merging `v0.1.0/integration` at `c2c3718c` in `4cb25c31`); the evidence commit follows
- Host: macOS 27.3 ARM64, Apple M1 Pro
- Tools: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)`, Homebrew `clang 23.1.8`, `lld/ld64.lld/ld.lld 23.1.8`, `node v25.6.1`, `python 3.14.6`
- `bash tools/check_env.sh --verify`: passed (native and wasm32 LLVM smoke checks).

## Contracts recorded before changing obsolete assertions

The first commit (`7a84db54`) added independent proof tests only. `117f097a` added
independent codegen proof tests before any existing assertion was changed.

1. **Net.wait contract** (`contracts/v007_ops.toml`, `Net.wait`):
   `Net.wait(listener: TcpListener, conns: Vec<TcpStream>, replies: Chan<T>, deadline_ns: u64) -> WaitEvent<T>`.
   `Chan` is a built-in channel handle created with `Chan.bounded`, not a capability
   effect for `uses`. `WaitEvent` is consumed by an exhaustive `match`. For `main`,
   only `Net` and `Clock` are required for loopback listen/readiness. A live
   loopback program works with `--grant-net loopback` on VM, JIT and native and is
   denied by default without the grant.
2. **Interpolation contract** (`docs/spec/01-grammar-and-types.md`):
   standalone files default to Edition 0.5; double-quoted strings interpolate
   `{expr}` and need `{{`/`}}` for literal braces. Undefined interpolation names
   produce `E0211`. Edition 0.4 packages keep literal braces and warn `W0101` when
   a brace name matches an in-scope binding. Valid compiling code is unchanged by
   `slime fix` and repeated fixes are idempotent.
3. **vec length contract** (`contracts/v007_ops.toml`, `vec2/3/4` `.len`/`.length`):
   `.length()` is an alias of `.len()` and returns `f32`; the free function
   `length(v)` accepts floating-point vectors only. Collections, slices and text
   use `.len()`. The runtime oracle uses exact Pythagorean lengths on VM, JIT and
   native.
4. **Fast trig contract** (`@fast_math`):
   LLVM has no `@llvm.asin.*`/`@llvm.acos.*` intrinsics. `@fast_math` emits
   `call fast` to the linked correctly-rounded helper
   (`__slime_cr_{asin,acos}{f,}`), declares the helper, links with both the host
   clang linker and `lld`, produces bit-identical outputs to the exact twin and
   VM, leaves no unresolved host libm `asin`/`acos` symbols, and stays within 1%
   of the exact twin's binary size. Fast wasm32 also links and runs.
5. **Print/trap contract**:
   unused `print`/`println` emits no `__slime_print`, `.slime.p.` payload, or
   `@write`. Checked arithmetic overflow uses `__slime_trap_report`, whose only
   `@write` targets stderr (fd 2); the native trap is readable
   (`trap IntegerOverflow (1): ...:<line>:<col>`) and exits 101. Trap-free
   binaries contain no trap-report or `write` symbols.

## Failing-test ledger

| Test | Cause | Fixing commit |
| --- | --- | --- |
| `crates/slime-cli/tests/builtins_table_verify.rs::every_builtin_example_runs_on_every_claimed_target` (Net.wait) | Contract example listed `Chan` as an effect, treated a channel as a tuple, and used `if let Ok(l)` with a linear result wildcard. | `b8d2006c` |
| `crates/slime-cli/tests/city_diagnostics.rs::contextual_hints_are_consistent` | Expected `vec3.length()` to be rejected; the contract defines `.length()` as an alias of `.len()`. | `d0969b30` |
| `crates/slime-llvm/tests/t18_asin_acos_parity.rs::t18_asin_acos_four_backend_bit_exact_and_fast_math_and_zero_bytes` | Expected nonexistent `@llvm.asin`/`@llvm.acos` fast-math intrinsics; lowering now links the CR helper with `fast` call flags. | `d0969b30` |
| `crates/slime-lower/tests/print_parity.rs::unused_print_emits_zero_helpers_or_imports` | Treated trap-reporting `@write` as a print helper; trap reporting is separate from unused print. | `d0969b30` |
| `crates/slime-cli/src/fix.rs::fix::tests::fix_never_modifies_compiling_programs_and_edition_05_is_idempotent` | Compiling fixture interpolated undefined `world` under standalone Edition 0.5. | `76e9a2be` |

Additional regression proof: `crates/slime-cli/tests/r14_contracts.rs` and
`crates/slime-diagnostics/src/fix.rs::fix::tests::unavailable_capability_does_not_suggest_adding_the_declared_effect`
cover the circular E0315 advice ("add `Chan`/`Input` to `uses` on `main`" when
that effect was already declared) fixed in `b8d2006c`.

## Before and after results

- Net.wait contract example:
  - Before: `every_builtin_example_runs_on_every_claimed_target` failed with
    `1 module example(s) failed: Net.wait check`, `E0315` unavailable `Chan`,
    `E0320 expected a tuple`, and `E_LINEAR_UNCONSUMED` on the linear `Result`.
  - After: contract example checks and runs on VM, JIT and native; the live
    permission-scoped loopback test returns `11\n0\n` on all three backends and
    `10\n` without the grant. `builtins_table_verify` passes.
- Fix fixture:
  - Before: `fixture 3 should compile (left: 1, right: 0)`.
  - After: all compiling fixtures are untouched and the Edition 0.5 migration
    remains idempotent.
- vec3.length:
  - Before: `city_diagnostics::contextual_hints_are_consistent` failed because
    `check case.slime` succeeded (`0 errors, 0 warnings`) while the test expected
    failure and the old hint.
  - After: the test accepts `vec3.length()` and checks the recorded contract;
    `r14_contracts` returns exact lengths `5,5,5,5,3,7,13` on VM, JIT and native.
- Fast trig:
  - Before: `missing 'call fast float @llvm.asin.f32(float %p0)' in fast-math IR`.
  - After: old test and new contract test pass; native helper/exact binaries both
    run bit-exact; LLD link succeeds; WAsm32 fast build runs.
- Unused print / trap reporting:
  - Before: `unexpected @write decl in Native` because trap reporting emitted the
    declaration.
  - After: trap-free IR/artifacts have no print or write symbols; checked `add`
    keeps one stderr-only trap report `write`, readable overflow trap, and passes
    all print parity tests.

## Commands and results

All commands ran with `CARGO_BUILD_JOBS=2`, `SLIME_ENFORCE_TIMING=0` and LLVM 23
first on `PATH`.

- `cargo clippy --locked -p slime-diagnostics --all-targets -- -D warnings`: passed.
- `cargo test --locked -p slime-diagnostics`: 16 passed, 0 failed.
- `cargo test --locked -p slime-cli --test fix_cli`: 4 passed.
- `cargo test --locked -p slime-cli --test ticket27_net_wait`: 2 passed.
- `cargo test --locked -p slime-cli --test contracts_v007_sync`: 4 passed.
- `cargo test --locked -p slime-cli --test builtins_table_verify`: 1 passed
  (422.85 s).
- Three rounds each of:
  - `cargo test --locked -p slime-llvm --test t18_asin_acos_parity`
  - `cargo test --locked -p slime-lower --test print_parity`
  - `cargo test --locked -p slime-cli --test city_diagnostics`
  - `cargo test --locked -p slime-cli --test r14_contracts -- --test-threads=1`
- `cargo test --locked -p slime-cli --bin slime` (final tree): 61 passed, 0 failed
  in 18.92 s.
- Three final-tree rounds each of the five named failing tests plus the new
  contract suite:
  - `fix::tests::fix_never_modifies_compiling_programs_and_edition_05_is_idempotent`: passed each round
  - `city_diagnostics::contextual_hints_are_consistent`: passed each round
  - `t18_asin_acos_parity`: 2 passed each round
  - `print_parity`: 4 passed each round
  - `r14_contracts`: 6 passed each round
- `builtins_table_verify::every_builtin_example_runs_on_every_claimed_target`
  on the final tree: built once with
  `cargo test --locked -p slime-cli --test builtins_table_verify --no-run`,
  then three independent concurrent runs of the compiled test binary passed
  (471.58 s, 477.39 s, 476.52 s; separate PIDs and temp directories). The same
  test passed once via `cargo test` earlier (422.85 s).

Large logs kept outside Git (SHA-256):
- Final 3-round named-test run log: `8d96eb336d391dd1ebf61ef8b6aaff483c90d1ca10633a8b72ba508f68af2cc5`
- Final support suite log (`slime-diagnostics` 17 passed, `contracts_v007_sync`
  4 passed, strict diagnostics Clippy passed):
  `f66f425e53ad2d2269603f022c921affd4c17194ea00ebd580d6417404028bbe`
- Builtins final runs:
  `832fbdd4ab1afbd8ff0f7d48fc497d678707629f96f5a54377a1068c8337315e`,
  `c08a58de009a6e7742281237bdf4762cb11f7aecbbf0872e97f3393f7cc0cd5e`,
  `a675f238099c4506a934ec6ef4ffd60268d1c0bf359fca5aa8ba7550c9eddd21`
- Final `slime-cli` binary unit-test log:
  `a7d6bc44ef3f9ae825d305675de260469245342296e60620ad7ef27fa3b6b002`
- Post-merge `fix_cli` (4) and `ticket27_net_wait` (2) log:
  `359598a3580a98d2f33ef82c2bc2792e98a5a7b4ec1855be071458a9d54007e3`
- Environment verification log:
  `47d962d3f662fd0d4d71b9ba57dd0ee07ea080032a7294052d10ac4d178f08c6`

## Cost

- Production changes: one contract example string, plus a three-line guard in
  `slime-diagnostics` fix synthesis (plus its unit test). No engine lowering or
  runtime code changed.
- Fast helper vs exact twin native binaries: both `136,040 B` in the measured
  dev build (0 B growth; test asserts <=1%).
- Trap-free vs checked-overflow native test binaries stay within 4 KiB; trap
  reporting is retained for actionable native traps.

## What is still not true

- Linux x86-64 repeats of the named tests were not run on this macOS ARM64
  host; the failures were reproduced and fixed on macOS. A Linux runner should
  repeat the same commands.
- The full `bash tools/ci.sh` gate and the nine-run R19 qualification were not
  run here; focused affected-crate and CLI suites were run instead.
- No physical GPU was exercised; the `vecN.length()` contract targets GPU as
  well, and GPU lowering already maps `len`/`length` to `GpuMathFn::Length`.
- Full strict workspace Clippy is still owned by the repair/R19 queue (it fails
  on pre-existing `slime-mir` lints held by another order); the changed
  diagnostics crate passes strict Clippy.
- The stale inline comment in `crates/slime-mir/src/ir.rs` that still mentions
  `llvm.asin`/`llvm.acos` under `@fast_math` was not edited because order R11
  holds that file; the authoritative contract, proof test and evidence here
  describe the linked `__slime_cr_*` helper behavior.
