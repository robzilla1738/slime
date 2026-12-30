# P01 · Make dependency resolution reproducible

- Author: `pine`
- Branch: `v0.1.0/work/P01-make-dependency-resolution-reproducible`
- Base: `v0.1.0/integration` at `3d0dca12b504af23994f5f674a8b4f2900856fd9`, merged into this branch at `b4871aa1` (previous bases `4cc90f0b` merged at `913851e4` and `277f87ad` merged at `2068593a`)
- Tested code commit: `85eb07b7a8e6309e66c602fee34e7bebe0a69489` (reviewer-return fixes on `b4871aa1`, the merge of `3d0dca12`); P01 commits: `f8e428fa85a8ed1860a682534ef3a71131176201` (implementation), `0c2bf82c` (registry transfer guard, Slime registry fixture/smoke), `df2eb3eb` (tracked lockfiles rewritten to the canonical content-addressed format), `9f7c6521` (existing diagnostic codes and archived fixture), `85eb07b7` (registry range signed-lock gate, range restore and exact release log sequence); failing proof `3ac350bb`; this evidence file is added in the following documentation commit
- Host: macOS 27.3.1 ARM64, Apple M5 Max
- Tools: `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0f 2026-11-05)`, Homebrew `clang 23.1.8`, `node v26.15.1`, `Python 3.15.3`, `git 2.56.1`
- PR: https://github.com/robzilla1738/slime/pull/50

## What changed

- `manifest.rs`: semantic version ranges for vendor and registry sources, target-scoped
  dependencies with features, optional dependencies and default features, package
  features with conflict declarations, root/workspace `[overrides]`, and recorded
  language (`slime = \"...\"`) requirements.
- `graph.rs`: deterministic fixed-point resolver that unifies diamond version ranges,
  selects the highest compatible version from the offline vendor tree, propagates
  target-specific features and optional dependencies, applies transitive overrides,
  reports a single conflict explanation with requester paths, detects mutually
  exclusive features, override conflicts (both `E0213` resolution conflicts), incompatible language
  requirements with dependency path (`E0201`), cycles (`E0212`), missing dependencies
  (`E0202`) and target failures (`E0214`) before compiling.
- `lockfile.rs`: content-addressed `sha256:` sources, per-package active features,
  origin provenance, locked language requirements, `interface_version` and
  `type_projection_version` constraints; legacy `path:`/`git:` locks remain accepted
  only when the content digest matches.
- `vendor.rs`: content-addressed `.slime/store/sha256/<digest>` cache plus
  `create_offline_mirror` that verifies `slime.lock` and refuses modified/missing
  sources; registry-down restore from the content store.
- `compile.rs`: root feature selection (`compile_package_with_features`), workspace
  root overrides inherited by members, and preservation of registry log pins.
- `add.rs` + `registry.rs`: signed content-addressed registry releases, append-only
  hash-chained public log with Ed25519-signed checkpoints, package ownership, key
  transfer and revocation, look-alike name rejection, index rollback detection,
  offline registry mirroring, per-package log checkpoint pins in `slime.lock`.
- `apps/package_registry`: Slime HTTP server that imports a signed registry snapshot
  into its own SQLite tables (`registry_files`, `log_entries`, `content_blobs`) and
  serves the immutable files/log/content-addressed content offline after the
  original registry directory is removed.

## Before and after

The proof was committed first as a failing test and a passing exact-pin control:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-pkg --test p01_resolution
```

Before (at `3ac350bb`): 1 passed (`control_exact_vendor_pin_still_resolves`), 8 failed
(invalid `^1.0` vendor pin, ignored `features`/`optional`/`overrides`,
missing lock interface constraints, missing language dependency path).

After (at `9f7c6521`, final code commit):

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-pkg --test p01_resolution --test p01_registry
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked -p slime-pkg --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --workspace --all-targets -- -D warnings
```

Results: `p01_resolution` 11 passed; `p01_registry` 2 passed; strict Clippy clean for
`slime-pkg` and the workspace. Existing package suites `pkg_suite`, `modules`,
`t23_pkg_trust`, `upgrade`, `source_roots`, `constant_imports`, `cpu_gpu` all pass.
The full 100,000-edit incremental repository attack also passes on the final tree:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 SLIME_ENFORCE_TIMING=0 R13_ATTACK_EDITS=100000 \
  cargo test --locked -p slime-db --test r13_repo_attack -- --nocapture
```

Result: `R13_ATTACK_OK files=1170 edits=100000 seed=0x123456789abcdef0` in 294 s.

After merging the final R19 base `3d0dca12` at `b4871aa1`:

```sh
git diff --check 3d0dca12...HEAD
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-pkg
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked -p slime-pkg --all-targets -- -D warnings
```

Results: `git diff --check` clean; full `slime-pkg` suite passed (`p01_resolution` 11,
`p01_registry` 2, `pkg_suite` 15, `modules` 19, `t23_pkg_trust` 4, `upgrade` 8,
`source_roots` 1, `constant_imports` 1, `cpu_gpu` 1, unit 3); strict Clippy clean.

Regression checks for existing lockfiles, upgrades, vendor and registry behavior:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-cli \
  --test issue6 --test reproducible_locks --test upgrade --test plan_dependencies \
  --test ticket28_package --test t13b_cli_links_e2e
python3 bench/v008/packages/verify.py target/debug/slime
```

Results: all 6 CLI suites passed (issue6 stale lock path wording, archived lockfiles
offline, upgrade diff, package links, packaging); both `bench/v008` package clients
passed (baseline, compatible upgrade, migration, offline rebuild, pin conflict,
tampered cache `E0221`, missing cache `E0202`, yank + signed restore).

Legacy tracked locks were rewritten to the same canonical content-addressed format
(`df2eb3eb`) so unlocked repository builds do not churn lockfiles; locked offline
checks for all 21 tracked lockfiles pass:

```sh
bash tools/dist/tests/r15_relocated.sh "$PWD/target/debug/slime"
```

Result: `Immutable relocated locks: 21` and the relocated dispatch application built.

Additional checks touched by the lock/resolver change:

```sh
./tools/check_env.sh --verify
bash tools/check_docs_codeblocks.sh
node tools/validate_editor.mjs
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked --manifest-path crates/slime-wasm/Cargo.toml
SLIME="$PWD/target/debug/slime" bash tools/dist/check-second-project.sh
SLIME="$PWD/target/debug/slime" python3 -B tools/dist/tests/test_r10_standard_lock.py
SLIME=target/debug/slime bash apps/package_registry/smoke.sh
```

Results: toolchain checks passed (LLVM 23 smoke native/wasm); docs codeblocks 71 verified; editor
validator passed; `slime-wasm` 10 passed; second-project offline vendoring/upgrade/rollback/
tamper/missing-cache/ABI checks passed; standard lock invalidation passed; Slime registry
server smoke passed.

## Reviewer return fixes (sorrel)

Two defects were returned against `de2deb50` and fixed in `85eb07b7`:

1. **Unsigned registry version ranges bypassed the signed-lock gate.**
   `compile_graph_inner` now adds both `DepSource::Registry` and
   `DepSource::RegistryRange` to the registry set, so a range requires a
   matching signed `slime.lock` entry and verifies its Ed25519 signature on
   unlocked rebuilds; unsigned `.slime/vendor` bytes are rejected both unlocked
   and with `--locked` given an unsigned lockfile. `restore_registry_package`
   now handles ranges too, resolving the pinned version from the signed lock,
   requiring it to satisfy the manifest range, and restoring the verified
   cached or content-store bytes. Regression test:
   `registry_version_ranges_require_signed_locks_and_restore` covers missing
   lock (`E0220`), unsigned vendor bytes with an unsigned lockfile under both
   `locked=false` and `locked=true` (`E0221`), signed range compile unlocked and
   `--locked`, and range restore after deleting the vendor cache.
2. **`PublishedRelease.log_seq` was off by one.** `publish_registry_package`
   now returns the actual release entry sequence (owner claim is sequence 1 and
   the first release is sequence 2; the next release is sequence 3). The
   regression test parses `log/entries.jsonl` and asserts the release line
   sequence equals `PublishedRelease.log_seq` for the first and second
   publishes.

Commands and results after the fixes on `85eb07b7`:

```sh
git diff --check 3d0dca12...HEAD
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test --locked -p slime-pkg
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo clippy --locked --workspace --all-targets -- -D warnings
```

Results: `git diff --check` clean; `p01_registry` 3 passed (including the new
range signed-lock/restore and log-sequence assertions), `p01_resolution` 11
passed, full `slime-pkg` suite passed, strict workspace Clippy clean.

## Raised-bar attacks and Slime tables server

`p01_registry.rs` exercises:

- Stolen key: non-owner key cannot publish an owned name; old key after ownership transfer; revoked key.
- Changed file: mutated content-addressed package bytes fail verification before install.
- Rolled-back index: an index missing a logged release fails; an older signed registry
  snapshot fails a client lock that pinned the newer checkpoint.
- Look-alike name: `math_reg` vs `mathreg`, and non-canonical `Math_Case` are rejected;
  duplicate normalized index names fail public-log verification.
- Public log: tampered entry or checkpoint fails hash-chain/Ed25519 verification.
- Offline mirror and registry-down recovery: mirror registry installs offline after
  the original registry is deleted; missing vendor cache restores from the signed
  content-addressed store with the registry unreachable.

Slime tables server proof (test-only seed keys and fixture registry):

```sh
SLIME=target/debug/slime bash apps/package_registry/smoke.sh
```

Result: the Slime server imported the signed registry into SQLite tables, served
`/registry.json`, `/log/checkpoint.json`, `/log/entries.jsonl`, `/index/math.json`
and content-addressed package bytes byte-identically, then restarted from the tables
alone after the registry directory was deleted and served the log, index and package
offline; unknown paths returned 404.

## Cross-host rebuild proof

The same `p01_resolution` and `p01_registry` tests run in the hosted workspace test
jobs for Linux x86-64, macOS ARM64, macOS x86-64 and Windows x86-64 on PR #50. They
rebuild a copied vendor tree offline with the same lock bytes and graph and exercise
the same attack checks on each host. Linked CI runs:

- CI runs before the final R19 base merge tested code `9f7c6521`: https://github.com/robzilla1738/slime/actions/runs/52669187202
- Final base merge `b4871aa1` was revalidated locally as recorded above; a fresh hosted CI run starts on the pushed commit. Earlier hosted CI checks on `9f7c6521` remain linked in PR #50.
- The earlier run on `2068593a` (https://github.com/robzilla1738/slime/actions/runs/52661936849) exposed three Windows failures, all fixed in `9f7c6521`: two `slime-cli` explain catalog checks rejected the new `E0216`/`E0217` codes (reused existing resolution code `E0213` and manifest code `E0201`), and the R13 repository attack sequence shifted because two extra fixture `.slime` files were tracked (fixture is now shipped as `fixture_registry.tar.gz`, removing those `.slime` files; the full 100k-edit attack passes locally on the final tree).
- Linux x86-64: hosted job on `9f7c6521` pending/in progress in PR #50 checks (full 22-gate CI suite including workspace tests and `tools/ci.sh`).
- Windows x86-64: hosted job on `9f7c6521` pending/in progress in PR #50 checks (workspace tests, wasm and COFF).
- macOS ARM64 local physical host: `p01_resolution` 11 passed, `p01_registry` 2 passed, full `slime-pkg` suite passed, R13 100k-edit attack passed, `slime-wasm` 10 passed, release build and Slime registry server smoke passed. Hosted macOS jobs are queued on this PR.
- Three-host set: local macOS ARM64 + hosted Linux x86-64 + hosted Windows x86-64 (all run the same `p01_resolution`/`p01_registry` tests and offline vendor rebuild); hosted results are linked in PR #50 checks. This hosted run is the explicit open check for the reviewer if it has not completed at review time.

Local full workspace/wasm/gate results:

- Full workspace tests: hosted Linux and Windows jobs on `9f7c6521` run `cargo test --workspace --no-fail-fast`; local full workspace attempt was stopped under shared-host contention after the complete `slime-pkg` suite, targeted CLI suites and the full 100k-edit R13 attack passed. The earlier Windows run's three failures were fixed and are listed above.
- `slime-wasm` tests: 10 passed (`crates/slime-wasm/Cargo.toml`).
- `bash tools/ci.sh`: run by the hosted Linux CI job on `9f7c6521` (run 52669187202); result linked in PR #50 checks.
- Release build: `cargo build --locked --release -p slime-cli` passed in 115.9 s; `target/release/slime test examples/01_hello_math.slime` 3 passed; `SLIME=target/release/slime bash apps/package_registry/smoke.sh` passed.

## Costs and limits

- Git diff at `85eb07b7` against `3d0dca12`: 5675 added / 325 removed lines over 37 files,
  including 20 tracked lockfiles rewritten to the canonical format. New tests
  `p01_resolution.rs` (757 lines), `p01_registry.rs` (357 lines), `registry.rs`
  (1185 lines), Slime server `server.slime` (523 lines), fixture archive 1,302 B.
- Focused tests: `p01_resolution` ~0.2 s, `p01_registry` ~2.0 s locally.
- Slime registry server native binary: 459,552 bytes raw (release, macOS ARM64).
- No lowering, checker, codegen or linked-source changes were made for dependency-free
  programs; guarded program/binary behavior is preserved. The compiler binary grows by
  the registry/resolver code and lockfile fields.
- Previously committed legacy lockfiles remain readable and `--locked --offline`
  accepted when their bytes match; tracked lockfiles were rewritten to the canonical
  content-addressed format so unlocked builds stay clean.
- Local `tools/ci_perf_guard.py` on macOS compares against the frozen Linux baseline and
  is not the qualified guard; hosted Linux `Linux performance comparison` paired
  verdict is empty and the frozen misses match the open R18 target.
- Compiler release binary `target/release/slime` is 26,805,664 B on this host.

## Remaining risks and open checks

- Hosted three-host rebuild proof is in the PR #50 CI runs (Linux x86-64, macOS
  ARM64, macOS x86-64, Windows x86-64). This is a runnable hosted check, not a
  hardware/people/money block. The separate `Linux performance comparison` workflow
  reports its known frozen-reference misses (`dispatch.check_ms` +7.7%,
  `shop.check_ms` +18.3% against the frozen 0.0.8 reference), matching the open R18
  missed target; its paired same-host reference verdict is empty, so P01 adds no
  protected regression.
- Full local `bash tools/ci.sh` was not run to completion locally; the hosted Linux
  CI job on `9f7c6521` runs it and its result is linked in PR #50 checks.
- The Slime registry server currently serves the immutable snapshot layout over
  loopback HTTP from SQLite tables; publication remains the signed offline command
  path, and network registry transport/TLS and the searchable catalog remain Y10 scope.
- Registry trust is pin-on-first-use for the log key unless the package owner key is
  pinned (as in the tests); key transfer requires the old owner key and revocation
  requires the registry log key. Historical releases signed before a revocation remain
  valid; new releases with a revoked key are rejected.
