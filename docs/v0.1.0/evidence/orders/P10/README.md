# P10 · Slime bootstrap tools

Measured revision [adb5b66e](https://github.com/robzilla1738/slime/commit/adb5b66e7e42708c292a0d3f3e5e9f5fd8877337) on integration `6788a5b2`. [Build recipe and executable examples](../../../../../tools/bootstrap/README.md) · [Slime implementation](../../../../../packages/bootstrap_tools/src/lib.slime) · [Rust verifier](../../../../../crates/slime-cli/tests/p10_bootstrap.rs).

## Decision

The four allocation-free Slime exports run through generated WebAssembly and native interfaces. Production dispatch stays unchanged. The formatter normalizes layout while preserving source tokens. It does not yet print the same canonical AST spelling as the Rust pretty-printer. Package resolution, dependency policy and full semantic version validation stay with the package manager. The CFG artifact is independently usable without switching the production AD pass.

## Reproduce

Apple M5 Max, macOS 27.3.1, arm64, rustc 1.100.1, Homebrew LLVM 23.1.8, Node 26.15.1. Use the pinned Rust toolchain and LLVM 23 on PATH. Run from a fresh checkout. The Rust seed has no dependency on an installed Slime. On this host the locked Cargo dependencies were cached, and the first seed was built with an empty Cargo target. Fetching the locked dependencies first permits the same offline run on another machine.

```sh
set -e
export CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
unset CARGO_TARGET_DIR
cargo fetch --locked
export CARGO_NET_OFFLINE=true
node tools/bootstrap/build.mjs
cargo test --locked --offline -p slime-cli --test p10_bootstrap -- --nocapture
cargo clippy --locked --offline -p slime-cli --test p10_bootstrap --no-deps -- -D warnings
node tools/bootstrap/tests/million.mjs
target/release/slime build packages/bootstrap_tools --locked --offline --lib --release --target native --out target/p10-native
clang -std=c11 -Wall -Wextra -Werror -Itarget/p10-native tools/bootstrap/tests/native.c target/p10-native/libbootstrap.a -o target/p10-native/probe
target/p10-native/probe
node tools/bootstrap/main.mjs fmt packages/bootstrap_tools/src/lib.slime | cmp - packages/bootstrap_tools/src/lib.slime
node tools/bootstrap/main.mjs profile packages/bootstrap_tools/slime.toml
printf '%s\n' '{"step":"example","message":"invalid entry"}' | node tools/bootstrap/report.mjs || test "$?" = 1
```

The initial standalone control retained the literal and both comments. Three tool contracts failed at `80fc1c99` because the tools were absent. The first corpus run on the formatter caught an introduced E0101 in matrix subtraction. Commit `7fd67c96` freezes that failure. Before `5a49039e`, aligning a leading minus with its left expression changed subtraction into a new statement. Preserving relative columns for indentation-sensitive operators fixes both minus and logical-or continuations.

```sh
git worktree add --detach ../p10-original-controls 80fc1c99
git worktree add --detach ../p10-continuation-red 7fd67c96
(cd ../p10-original-controls && node --test tools/bootstrap/tests/contract.mjs)
(cd ../p10-continuation-red && cargo test --locked -p slime-cli --test p10_bootstrap -- --nocapture)
```

## Observed results

- All seven Node contracts, the Rust parity verifier, focused strict Clippy and native header probe passed. Invalid successor and entry controls both produced E_BAD_CFG. A duplicate key failed on line three, and an undersized formatting buffer reported no result. The standalone reporter printed the provided failure and exited with status 1.
- All 2,635 tracked Slime files formatted twice in memory. The first pass changed 314, the second changed zero. The Rust parser compared token kinds, newline boundaries, all comment trivia, diagnostic codes, severities and messages. All 2,619 initially valid files also produced identical canonical AST renderings. The remaining 16 retained their diagnostics. No corpus file was executed or edited.
- 128 generated arithmetic and branching programs ran before and after layout changes for five inputs each. All 1,280 VM results matched independently computed integers.
- All 396 tracked manifests matched the Rust TOML tree and package profile, including edition, targets and trust declarations. Nested arrays, repeated tables, keys containing dots, invalid types and signed integer limits have separate controls.
- The Slime CFG analysis deletes each candidate dominator and computes reachability. Rust intersects predecessor sets. Their serialized predecessor, reachability, dominator and loop data matched on 384 generated graphs twice and four real lowered revisions. Cache invalidation followed changed entry and ordered successor lists. Statement-only edits reused the same immutable artifact, and inserting and removing a branch forced recomputation. The comparison covers pass artifacts, not final machine-code parity after a production substitution.

## Measurements and remaining checks

| Measurement | This arm64 host |
| --- | --- |
| Initial Rust seed, locked release, one worker | 384.02 s, 34,675,288 B |
| Seed rebuild with cached dependencies | 132.945 s, 30,897,392 B |
| First and second tool builds from the latter seed | 1.364 s and 0.345 s |
| All six generated files | 111,970 B, byte-identical between builds |
| Raw Wasm / native static library | 20,239 B / 41,104 B |
| One million lines in one file, including UTF-8 and JS boundary | 287.68 ms, 13,088,890 input bytes and 15,488,890 output bytes, stable second pass |

The first build logged a failed debug-strip helper lookup for libLLVM.dylib. The first seed was larger than the second. No size improvement is attributed to P10. The two compared Slime builds used the same release seed SHA-256 `0f4ccfd17b023e9a0b66574391cc4711381a73f53dfac1100cdd75037044c8fe`. Wasm SHA-256 `19bfdbb215ecede37c0ba85e1b694f7cab00a0a491e5eee54b64140551efb943`. Native archive SHA-256 `2d251381625e77af284563d2bdfe91152196d42f864f82b33aff770c0d61cf75`. The generated module has no non-memory imports.

These measurements establish this order's tools and a focused check toward Y09. A41 requires a Slime-written compiler rebuilding itself to identical second and third stages. The Rust seed is still required. Full self-hosting, other host installations, release bundle limits, full language qualification, JIT/GPU checks and the full release gate remain open. No shipped binary or production command changed. No publication.

Local log SHA-256 values follow. Paths and raw build logs are excluded from Git.

| Log | SHA-256 |
| --- | --- |
| Fresh seed | `154acd247d09bfdc58ec2cd870b385c3a7d1562abf8c27901c2687e40b9a692d` |
| Reproducible builds | `874273a22986dc844550ffaeb9dcd19562ddc4b6a5e282877e13f7622f8f980f` |
| Rust parity | `e249f4dee30cdd404f16daebb0b3009ddb678dbc42eb253663c5592b5ed62be2` |
| Clippy | `4afdf7dff052167dd9d0aa53c5beca0bd79a9b35381068a41d5f7021af30031c` |
| Million lines | `fed1bdf4d49544d05a653ea90f443efb26896fa37d8e295a0fcedf964d9a4a13` |
