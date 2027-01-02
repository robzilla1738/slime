# Combined branch CI checks

On 325ac398, the unchanged runtime counter measured 46,402 full runtime C lines against the maximum of 46,397. The same failure reproduced at 0ae6ca28. Workspace Clippy rejected two bare unwraps in the clock review fixture. The independent Wasm package passed Clippy, the wasm32 check and all 15 tests. The editor check passed. Keep the existing assertions and thresholds.

```sh
python3 -B runtime/contracts/check_contracts.py
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo clippy --offline --locked --manifest-path crates/slime-wasm/Cargo.toml --all-targets -- -D warnings
cargo check --offline --locked --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown
cargo test --offline --locked --manifest-path crates/slime-wasm/Cargo.toml
node tools/validate_editor.mjs
```

At 1b867b67 the two setup operations report their failure contexts and keep all assertions. At 391a57d3 the recorder stores the three wide counter snapshots directly as rec_u128_t and the request parser writes its flags directly to the connection. This removes seven runtime lines, with no limit or policy changes.

macOS 27.3 arm64, Rust 1.100.1, Clang 23.1.8 and Python 3.15.3. Run with the same target directory for the CLI build and documentation checks.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
python3 -B runtime/tools/amalgamate.py --write &&
python3 -B runtime/contracts/check_contracts.py &&
python3 -B runtime/slime-rt-record/tests/test_ws_stream.py &&
python3 -B runtime/slime-rt-record/tests/test_ws_review_stream.py &&
mkdir -p target/policy && clang -std=c11 -O2 -pthread -DSLIME_RECORD_HEAP -DSLIME_CAP_DB_ACTIVE -DSLIME_STORE_RECORDING -Iruntime/slime-rt-store runtime/slime-rt-record/test_runtime_policy.c runtime/slime-rt-store/slime_store.c -lsqlite3 -o target/policy/check && (cd target/policy && for m in whole splits fifo fifo-store keepalive pipeline; do ./check "$m.slimerun" || exit 1; done)
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
cargo test --offline --locked -p slime-cli --test clock_review_replay --test w2g_s05_r12_y05_e2e
cargo check --locked --offline -p slime-lower --target wasm32-unknown-unknown
SLIME_BIN_PREBUILT=1 SLIME_BIN="${CARGO_TARGET_DIR:-target}/debug/slime" bash tools/check_docs_codeblocks.sh
```

All 710 contracts passed, plus six WebSocket checks and all six HTTP recorder modes. Strict workspace Clippy passed in 55.65 seconds. Four CLI integration tests passed in 5.92 seconds. The lowerer compiled for wasm32 and all 106 documentation blocks passed, none ignored. No complete platform or performance qualification is claimed.

## Combined check at a629dcc1

The merged CLI ran the four-engine allocation driver and the new wire consumers, including independent documentation and adversarial clients. All passed. The separate Wasm crate checked for wasm32. Thirteen MIR tests and five owned fallback tests passed.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --locked --offline -p slime-cli
python3 -B crates/slime-cli/tests/heap_allocs.py
python3 -B bench/v008/packages/tests/test_wire_formats.py
python3 -B bench/v008/packages/tests/test_review_wire_formats_docs.py
python3 -B bench/v008/packages/tests/test_review_wire_formats_edges.py
cargo check --locked --offline --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown
cargo test --offline --locked -p slime-mir --test heap_allocs --test v01_op_table --test review_v01_op_table_adversarial -p slime-lower --test eager_owned_fallback
```

## Combined local checks at eca23efd

The combined debug compiler and reader built in 28.23 seconds. All four engines passed the capacity and UTF-8 checks. Sixteen linked Blood cases passed. Strict workspace Clippy took 48.96 seconds, wasm32 checked in 5.95 seconds, 710 runtime declarations passed, and all generated documents were current. The 28 selected conformance cells include 16 successful executions and 12 declared runtime refusals. No platform or release qualification inferred.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --offline --locked -p slime-cli -p slime-port
python3 -B crates/slime-cli/tests/utf8_view.py
python3 -B crates/slime-cli/tests/vec_capacity.py
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
cargo check --locked --offline --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown
python3 -B runtime/contracts/check_contracts.py
python3 -B conformance/verify.py --slime target/debug/slime --jobs 3 --row str.view_utf8 --row PickedFile.display_name --row Net.resolve_host --row Gpu.readback --row Gpu.map_read --row DesktopWindow.open_file_dialog --row DesktopWindow.save_file_dialog
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B tools/gen_v007_api_docs.py --check
```

## 100 staged changes at 779fee4e

Darwin arm64, Rust 1.100.1, LLVM 23.1.8 and Python 3.15.3.
Local debug build 23.22 s and workspace lint 47.11 s. Four CLI
tests, two checker tests and 16 linked Blood migration checks
passed. All three compression suites passed, including independent
docs and edge cases. Both generated documentation checks passed.
This is a focused integration milestone. The platform matrix and
quiet-host qualification are still open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --offline --locked -p slime-cli -p slime-port
cargo test --offline --locked -p slime-cli --test enum_places --test explicit_slice --test packed_swap
cargo test --offline --locked -p slime-check --test let_else_moves
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
python3 -B bench/v008/packages/tests/test_compression_consumers.py
python3 -B bench/v008/packages/tests/test_review_transforms_edges.py
python3 -B bench/v008/packages/tests/test_review_transforms_docs.py
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
```

## 120 changes at 8e71951f

Darwin 27.3 arm64, Rust 1.100.1, LLVM 23, Python 3.15.3. Local milestone
checks passed. The CLI and reader built in 29.78 seconds. Fifteen MIR and
VM cases passed, including the unchanged dense-buffer capacity invariant.
Five statistics clients, reverse indexing, nested fields, conditional
source aliases and three relational suites passed. The 710 runtime
contracts, manual, specification and API reference checked cleanly.
The wasm32 check took 6.03 seconds. Strict workspace Clippy passed in
54.60 seconds. Hosted platform jobs and final qualification remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --offline --locked -p slime-cli -p slime-port
cargo test --offline --locked -p slime-mir --test buffer_capacity --test table_metrics --test v01_op_table --test shared_header -p slime-vm --test table_stats_snapshot --test reserved_slots
python3 -B crates/slime-lower/tests/table_stats.py
python3 -B crates/slime-mir/tests/review_mirror_rows.py
python3 -B crates/slime-check/tests/review_nested_rows.py
python3 -B crates/slime-check/tests/review_bound_side.py
python3 -B bench/v008/packages/tests/test_relations_consumers.py
python3 -B bench/v008/packages/tests/test_review_relations_docs.py
python3 -B bench/v008/packages/tests/test_review_relations_edges.py
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B tools/gen_v007_api_docs.py --check
python3 -B runtime/contracts/check_contracts.py
cargo check --locked --offline --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
```

## 136 reviewed follow-ups

At 4200e17c on Darwin 27.3 arm64 with LLVM 23, Rust 1.100.1 and Python
3.15.3, 28 focused Rust tests, ownership and four-engine clients, three
sequence consumer suites, generated references, 710 exported runtime
contracts, the Wasm32 check and strict all-target workspace Clippy passed.
Clippy took 52.10 s. The local log SHA-256 was
`4e64d02a8311facdbd165dd728b796172911e0871dee8620765494c84a01c9a8`.
This run leaves platform, hardware, timing and qualification work open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --offline --locked -p slime-cli -p slime-port
cargo test --offline --locked -p slime-mir --test heap_bytes --test v01_op_table -p slime-replay --test heap_byte_state -p slime-lower --test slice_views -p slime-cranelift --test z02_heap_bytes -p slime-migrate --test z01_named_text --test review_text_bound --test review_text_impl
python3 -B crates/slime-lower/tests/window_permissions.py
python3 -B crates/slime-cli/tests/review_cumulative_bytes.py
python3 -B crates/slime-cli/tests/box_and_row_reads.py
python3 -B bench/v008/packages/tests/test_sequences_consumers.py
python3 -B bench/v008/packages/tests/test_review_sequences_docs.py
python3 -B bench/v008/packages/tests/test_review_sequences_edges.py
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B tools/gen_v007_api_docs.py --check
python3 -B runtime/contracts/check_contracts.py
cargo check --locked --offline --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
```

## Local milestone at 8aa223a4

The combined Darwin arm64 tree built with Rust 1.100.1, LLVM 23.1.8
and Python 3.15.3. All 22 targeted Rust tests, 13 cursor rejection
cases, direct-return review, nested moves, four cursor programs and two
recursive comparison programs passed. VM, JIT, native and Wasm returned
zero. The three geometry suites, generated references, offline manual and
strict workspace all-target Clippy passed. Build time 25.22 seconds,
lint 50.17 seconds. This leaves the other platforms and performance open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --offline --locked -p slime-cli
cargo test --offline --locked -p slime-check --test loop_move_join --test let_else_moves -p slime-lower --test review_fork_offsets --test t05_views_parity -p slime-mir --test l02_mir_borrow
python3 -B crates/slime-lower/tests/cursor_owners.py
python3 -B crates/slime-lower/tests/cursor_engines.py
python3 -B crates/slime-lower/tests/review_token_origins.py "$SLIME_BIN"
python3 -B crates/slime-check/tests/review_nested_break.py
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for case in ["tree_eq", "review_recursive_siblings"]:
    check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/" + case + ".slime").read_text()
    check()
PY
python3 -B bench/v008/packages/tests/test_geometry_consumers.py
python3 -B bench/v008/packages/tests/test_review_geometry_docs.py
python3 -B bench/v008/packages/tests/test_review_geometry_edges.py
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
```

## Ownership and sequence milestone

At 2fe420a5 the compaction regression balanced 26/26 on VM and only
22/26 on JIT. The 23 other Rust checks and five programs below passed. The three
row_owners cases also passed at 7b409b49.
The debug CLI measured 167356592 bytes on macOS arm64, rustc 1.100.1,
LLVM 23.1.8. At 24156ca6 the original reviewer case balanced 26/26 on
both engines and four column cases passed. Workspace Clippy identified
a bare unwrap in the author's test. At 0394c42f the invocation carries
a diagnostic and strict workspace Clippy passed. No assertions changed.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --offline --locked -q -p slime-cli
cargo test -q --offline --locked -p slime-lower --test row_owners --test review_transfer_compaction --test scoped_collections --test review_owned_variant --test aggregate_drop --test empty_collection_accounting
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for path in ("slime-lower/tests/review_owned_variant","slime-check/tests/review_take_nested","slime-lower/tests/review_let_counted","slime-check/tests/review_bound_nested_clone","slime-check/tests/review_generic_tail"):
    check.__globals__["PROGRAM"] = Path("crates/"+path+".slime").read_text()
    check()
PY
wc -c "$SLIME_BIN"
cargo test --locked --offline -p slime-lower -q --test review_nested_retain --test review_owned_column_drop --test review_transfer_compaction -- --nocapture
cargo clippy --locked --offline --workspace --all-targets -q -- -D warnings
```

These are local checks. Hardware, other operating systems and full timing
and size qualification remain separate.

## Compact buffer milestone

At a78460aa the reviewed descriptor layout and observer ran together.
Six Rust cases passed, including the previous compaction leak, along
with four clients on VM, JIT, native and Wasm. Debug CLI 167131456 bytes.
Same macOS arm64 setup as above. This check does not qualify performance.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
export SLIME_BIN="$PWD/target/debug/slime"
cargo build --locked --offline -q -p slime-cli
cargo test -q --locked --offline -p slime-lower --test review_count_identity --test review_nested_retain --test row_owners --test review_transfer_compaction
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ["slime-cli/tests/buffer_copies","slime-lower/tests/dense_budget","slime-lower/tests/review_compact_relocate","slime-lower/tests/recursive_snapshot"]:
    check.__globals__["PROGRAM"] = Path(f"crates/{name}.slime").read_text()
    check()
PY
wc -c "$SLIME_BIN"
```

## Handles and call budgets

At 1c9dd188 the CLI measured 167,435,504 debug bytes. Both typed
slot clients, deferred return checks and function limits passed.
Six Rust cases including the independent 257-key registry chain,
caption owner and reduction tests passed. The two math parity
tests could not compile until 94ae3f84 supplied the new optional
field to every existing explicit MIR Function constructor. Both
then passed in 1.67 s. No test logic or thresholds changed.
The broader lint also caught ten unlabeled unwraps in the handle
tests. The author returned c57e9378 and scoped lint passed.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --offline --locked -q -p slime-cli
export SLIME_BIN="${CARGO_TARGET_DIR:-target}/debug/slime"
wc -c "$SLIME_BIN"
python3 -B crates/slime-cli/tests/typed_slots.py
python3 -B crates/slime-cli/tests/function_steps.py
python3 -B crates/slime-cli/tests/review_deferred_steps.py "$SLIME_BIN"
cargo test --offline --locked -q -p slime-lower --test function_limits --test review_handle_chain --test review_caption --test review_signed_rows -- --test-threads=1
cargo test --offline --locked -q -p slime-lower --test math_parity
cargo clippy --offline --locked --workspace --all-targets -q -- -D warnings
```

At fd81838d strict local workspace Clippy passed on arm64 macOS,
including all targets. This covers the workspace lint job on this host.
The separate Wasm manifest, platform jobs, timing and full qualification
are outside that result.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo clippy --offline --locked --workspace --all-targets --keep-going -q -- -D warnings
```
