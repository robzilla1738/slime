# Y09 — Helium closure pass on `6279f4db`

- **Branch:** `v0.1.0/fix/helium-y09-v02` (base `6279f4db`)
- **Host:** macOS `27.3.1` (`26C91`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`

## Root cause fixed

In `Y09/README.md`, 1M-line loaded `textDocument/completion` measured `53.63 ms` (vs `< 50 ms`). `slime-lsp`'s `on_completion` (`crates/slime-lsp/src/server.rs:832`) calls `SlimeDb::legal_next_calls` (`crates/slime-db/src/queries.rs:1033`), which unconditionally called `completions_cross_pkg` -> `completions_at` -> `dedup_completions`:

1. `completions_at` cloned every symbol name and detail in the file (200,001 functions in `million.slime`).
2. `dedup_completions` inserted cloned `String` keys into a `BTreeSet<String>`.
3. `completions_cross_pkg` cloned all 200,001 labels into a second `BTreeSet<String>`.
4. `legal_next_calls` then discarded 199,745 items via `truncate(256)`.

## Fix

Added a lazy, zero-clone `CompletionCollector<'a>` (`crates/slime-db/src/index.rs`) using `HashSet<&'a str>`, `label_starts_with_ci`, and lazy `detail` closures, wired through `SlimeDb::collect_completions_into` (`crates/slime-db/src/db.rs`) and `SlimeDb::completions_cross_pkg_bounded` (`crates/slime-db/src/workspace.rs`) into `legal_next_calls` (`crates/slime-db/src/queries.rs`).

Exact semantics are preserved across all cases:
- `<= 256` unique candidates: returns every unique candidate unfiltered in first-seen order.
- `> 256` unique candidates without prefix: stops immediately at the 256th unique candidate.
- `> 256` unique candidates with prefix: switches on the 257th unique candidate, filters existing + subsequent candidates ASCII case-insensitively without cloning rejected labels or details, and stops at 256 matches.
- Dot-member completion stays scoped to the receiver type (no dependency free-function leakage into `p.`); `workspace.rs` doc comment updated to match. Unbounded non-member `completions_at` / `completions_cross_pkg` semantics stay intact.
- Fixed review finding `eaf5724a`: replaced eager `.then_some(&s[start..end])` in `crates/slime-db/src/queries.rs:1055` with lazy `.then(|| &s[start..end])` and snapped `end` back to a UTF-8 char boundary.

Added regression + 1M-line benchmark test `crates/slime-db/tests/y09_completion_bounded.rs` (small unfiltered, large prefix CI, large no-prefix exact equivalence, cross-package dependency overflow, and 200k-function single file).

## Before / After (`legal_next_calls` on 200,000-function / 1M-line file)

| Profile & query | Before (`6279f4db`) | After | Speedup |
| --- | ---: | ---: | ---: |
| Debug `no_prefix` | `265.42 ms` | **`65.79 ms`** | **`4.03×`** |
| Debug `prefix ("g19999")` | `256.66 ms` | **`72.81 ms`** | **`3.53×`** |
| Release `no_prefix` | (`53.63 ms` prior LSP run in `Y09/README.md`) | **`10.81 ms`** | well under `< 50 ms` |
| Release `prefix ("g19999")` | — | **`14.42 ms`** | well under `< 50 ms` |

Note: `prove_y09.py` full stdio LSP release run was not re-executed in this slice (only in-process `slime-db` release benchmark; full quiet-host LSP timing remains open).

## Verification

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/lld@23/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline -p slime-db --test y09_completion_bounded -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline --release -p slime-db --test y09_completion_bounded -- --nocapture
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline -p slime-db --test y09_proof_first --test y09_refactor_suite --test pkg_incremental
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline -p slime-lsp --test t06_proof --test lsp_e2e
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --offline --no-deps -p slime-db -p slime-lsp -p slime-llvm --all-targets -- -D warnings
```

- `slime-db`: `y09_completion_bounded` **2/2 ok** (debug `13.35s`, release `4.61s`), `pkg_incremental` **7/7 ok** (`3.58s`), `y09_proof_first` **4/4 ok** (`0.03s`), `y09_refactor_suite` **7/7 ok** (`2.32s`).
- `slime-lsp`: `lsp_e2e` **6/6 ok** (`0.63s`), `t06_proof` **9/9 ok** (`0.14s`).
- `cargo clippy --locked --offline --no-deps -p slime-db -p slime-lsp -p slime-llvm --all-targets -- -D warnings`: **exit 0** (0 warnings).
- Still open: full quiet-host `prove_y09.py` stdio LSP rerun (including `didChange_1m_ms`), GUI editors absent locally, cross-OS Linux/Windows measurements, and external developer trials.
