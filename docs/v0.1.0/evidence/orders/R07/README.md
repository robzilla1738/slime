# R07 — Make failed SQLite rows disposable

**Agent:** amber  
**Base:** `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008`  
**Work branch:** `v0.1.0/work/R07-make-failed-sqlite-rows-disposable`  
**Code revision tested:** `b6c7e83e8a1392bbdb640c5a88d4c5f1206b5690`  
**Failing regression commit:** `32d86f590352fdf0cced1bf572bcc5d7fc320552`  
**Original fix commit:** `e59778864b2f0039e2cd18246032f184812be0c4`  
**Review fix commit:** `b6c7e83e8a1392bbdb640c5a88d4c5f1206b5690`

## Machine and tools

- macOS 27.3 on ARM64 (Apple silicon), Darwin 27.3.0
- Homebrew LLVM/Clang/LLD 23.1.8 (used for focused C builds)
- Apple `cc` (Clang 21.0.0) for the bench `cc` compile check
- Rust 1.99.1, Cargo 1.99.1, Node 25.6.1, Python 3.14.6
- AddressSanitizer + UndefinedBehaviorSanitizer + LeakSanitizer enabled for C checks

## What changed

`runtime/slime-rt-store/slime_store.c`:

- Each result row's cells are initialized before any cleanup can observe them.
  The owning `v1_rows_t` is zero-allocated and the inline cells are explicitly
  initialized; heap rows use `row_cells_init` immediately after allocation.
- `row_cells_destroy` / `row_destroy` define partial-row destruction for both
  inline storage and allocated rows. Each `owned_cell_t` records its
  TEXT/BLOB buffer ownership; cleanup frees only that recorded buffer and
  clears the cell so a second pass cannot double-free it.
- `slime_store_v1_query_owned` now initializes locals at declaration, checks
  every allocation and SQLite call exit, and publishes a row only after all
  columns are built. All error paths converge on one `cleanup:` label.
- SQLite result calls are checked for failure, including returned column
  counts/names, OOM from `sqlite3_column_text` / `sqlite3_column_blob`,
  step errors, and `sqlite3_reset` errors. The statement is reset on row-loop
  failures so the connection/statement remains usable.
- `SLIME_STORE_FAULT_INJECT` gains deterministic test hooks for the Nth store
  allocation, Nth result-row SQLite call, and next result-handle allocation.
  Hooks compile out of normal builds.
- No limit, tolerance, platform list or existing test was removed or relaxed:
  `SLIME_MAX_RESULT_BYTES = 64 MiB`, `SLIME_MAX_RESULT_ROWS = 1,000,000`,
  `SLIME_ROWS_INLINE_COLS = 4`.

`runtime/slime-rt-store/test_slime_store.c` adds the disposable-row regression
test; `runtime/slime-rt-store/test_slime_store_faults.c` adds the fault sweeps.

### Review fix (`b6c7e83e`)

Independent review returned the submission because `slime_store.c` defined
`malloc` / `calloc` / `realloc` macros, colliding with
`bench/v008/cases/snapshot_capacity.c`'s own `#define realloc counted_realloc`
before it includes `slime_store.c` (`-Werror,-Wmacro-redefined` at old
`slime_store.c:67`). The store now routes its allocations through explicit
static helpers `slime_store_malloc` / `slime_store_calloc` /
`slime_store_realloc` (no standard-name macro definitions). The helper bodies
still call the standard allocation functions, so an including translation
unit's interposition macro continues to work; the fault-injection sweep still
intercepts every store allocation through the helpers.

The exact previously-failing command now compiles cleanly with
`-Wall -Wextra -Werror` and runs:

```sh
tmp=$(mktemp -d)
cc -std=c11 -O2 -Wall -Wextra -Werror -pthread \
  -DSLIME_STORE_FAULT_INJECT -DSLIME_STORE_RECORDING \
  -I runtime/slime-rt-store bench/v008/cases/snapshot_capacity.c \
  -lsqlite3 -o "$tmp/snap"
"$tmp/snap"
```

Observed (exit 0):

```
Verified fresh SQLite snapshot bytes, growth, fallback and limits.
```

The same snapshot case also passed under ASan+UBSan with
`ASAN_OPTIONS=detect_leaks=1`. The adjacent bench `check-store` compile/run and
all evidence commands below were rerun after the review fix and pass.

## Expected result

- A first or later result row just below / at / above the 64 MiB result byte
  ceiling, with additional columns, returns `SLIME_DB_ERR_RANGE` with
  `SQLITE_TOOBIG` and `"result byte limit exceeded"`, leaves `*out_rows`
  invalid, performs no partial result or double cleanup, and leaves the
  connection usable for a subsequent query.
- The supplied-scale 70 MB case (70,000,000 bytes, first and later row paths)
  behaves the same way.
- Forcing every store allocation and every result-row SQLite call to fail
  produces a clean error with no sanitizer/leak report, and a subsequent
  control query succeeds.

## Before the fix (failing control)

Compile the base `slime_store.c` (`be386d0b`) with the new regression test and
run with ASan+UBSan:

```sh
tmp=$(mktemp -d)
git show be386d0b:runtime/slime-rt-store/slime_store.c > "$tmp/base_store.c"
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread \
  -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all \
  -I runtime/slime-rt-store "$tmp/base_store.c" runtime/slime-rt-store/test_slime_store.c \
  -lsqlite3 -o "$tmp/base_test"
ASAN_OPTIONS=detect_leaks=1 "$tmp/base_test"
```

Observed (exit 134):

```
ERROR: AddressSanitizer: attempting free on address which was not malloc()-ed
    #0 free
    #1 col_meta_release slime_store.c:464
    #2 finalize_stmt_inner slime_store.c:2264
    #3 slime_store_v1_finalize slime_store.c:3298
    #4 expect_query_range test_slime_store.c
    #5 test_rejected_rows_are_disposable test_slime_store.c
SUMMARY: AddressSanitizer: bad-free slime_store.c:464
```

The 64 MiB-above first-row query freed a stale inline TEXT pointer that the
old `malloc`-backed `v1_rows_t` had left uninitialized in `inline_cells`.
A separate minimal reproduction under `ASAN_OPTIONS=malloc_fill_byte=3` also
aborted in `rows_free_inner` at the old line 2288 (exit 134). The control
query in the new test passes; the failure is only from the rejected row path.

## After the fix (passing controls)

All commands below were run from the repository root after
`e5977886`. Focused builds use the worktree's claim files only.

### 1. Regression + boundary + 70 MB case (ASan/UBSan/LSan)

```sh
tmp=$(mktemp -d)
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread \
  -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all \
  -I runtime/slime-rt-store runtime/slime-rt-store/slime_store.c \
  runtime/slime-rt-store/test_slime_store.c -lsqlite3 -o "$tmp/store_san"
ASAN_OPTIONS=detect_leaks=1 "$tmp/store_san"
```

Observed: PASS (exit 0, no sanitizer report, 0 leaks). Also PASS with
`ASAN_OPTIONS=detect_leaks=1:malloc_fill_byte=3`.

The regression test primes freed inline storage, then checks:

- first inline row, 3 columns (`a TEXT`, `b BLOB`, `c TEXT`): below / at / above
  64 MiB (n = 64 MiB − 11 − 1, −11, −10);
- later row (first inline + second allocated): below / at / above
  (n = 64 MiB − 19 − 1, −19, −18);
- first allocated row with 5 columns, above ceiling;
- 70,000,000-byte BLOB on first row and on a later row with extra columns;
- after every rejection: `query_owned == SLIME_DB_ERR_RANGE`,
  `*out_rows == SLIME_STORE_HANDLE_INVALID`, `last_error` is
  `(SLIME_DB_ERR_RANGE, SQLITE_TOOBIG, "result byte limit exceeded")`, then a
  subsequent `SELECT 42 AS answer, 'still alive' AS state` query succeeds and
  frees cleanly; `rows_free` twice returns stale-handle without double cleanup.

### 2. Fault sweep (ASan/UBSan/LSan, `SLIME_STORE_FAULT_INJECT` + recording)

```sh
tmp=$(mktemp -d)
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread \
  -fsanitize=address,undefined -fno-omit-frame-pointer -fno-sanitize-recover=all \
  -DSLIME_STORE_FAULT_INJECT -DSLIME_STORE_RECORDING \
  -I runtime/slime-rt-store runtime/slime-rt-store/slime_store.c \
  runtime/slime-rt-store/test_slime_store_faults.c -lsqlite3 -o "$tmp/faults_san"
ASAN_OPTIONS=detect_leaks=1 "$tmp/faults_san"
```

Observed: PASS (exit 0, no sanitizer or leak report). The sweep covers two
result queries (4-column inline-first-row and 5-column allocated-first-row),
each with fresh and cached column metadata:

- Allocation points: 13 + 6 + 17 + 9 = 45, plus one forced
  `handle_alloc` failure point; every failure produced a clean
  `SLIME_DB_ERR_OTHER` / `SQLITE_NOMEM`, invalid `*out_rows`, no leak, and the
  same statement's next control query returned the full two-row result.
- SQLite API points: 27 + 27 + 34 + 34 = 122, covering column count, column
  names, step, every column type/value/existence call, and reset; every forced
  failure produced a clean error and the same statement's next control query
  succeeded.
- Control with no fault armed succeeds and verifies two rows, all four/five
  columns, I64, F64, TEXT, BLOB, NULL and inline/allocated row storage.

### 3. Bench `record_policy` check-store form (non-sanitized `cc`, `-O2`)

```sh
tmp=$(mktemp -d)
cc -std=c11 -O2 -pthread -DSLIME_STORE_FAULT_INJECT -DSLIME_STORE_RECORDING \
  -I runtime/slime-rt-store runtime/slime-rt-store/slime_store.c \
  runtime/slime-rt-store/test_slime_store_faults.c -lsqlite3 -o "$tmp/check-store"
"$tmp/check-store"
```

Observed: PASS, exit 0, 0.18 s wall time.

### 4. Other focused checks

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread \
  -I runtime/slime-rt-store runtime/slime-rt-store/slime_store.c \
  runtime/slime-rt-store/test_slime_store.c -lsqlite3 -o "$tmp/store_o2" && "$tmp/store_o2"
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread \
  -DSLIME_STORE_FAULT_INJECT -I runtime/slime-rt-store \
  runtime/slime-rt-store/slime_store.c runtime/slime-rt-store/test_slime_store.c \
  -lsqlite3 -o "$tmp/store_fault_o2" && "$tmp/store_fault_o2"
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -pthread \
  -fsanitize=address,undefined -fno-omit-frame-pointer \
  runtime/slime-rt-store/slime_store.c runtime/slime-rt-store/slime_cap_db.c \
  runtime/slime-rt-store/test_slime_cap_db.c -lsqlite3 -o "$tmp/cap_db" && \
  ASAN_OPTIONS=detect_leaks=1 "$tmp/cap_db"
cargo test --locked -p slime-store
```

Observed: all PASS. `cargo test -p slime-store` passed 3 embedded tests, 5
`t20_store_sql` tests, and 0-test suites; no Rust files were changed.

## Measurement and cost

- `runtime/slime-rt-store/slime_store.c` production `-O2` object:
  `__TEXT` 34,329 → 34,948 bytes (+619 B, +1.80% of this object only);
  `size -dec` 37,333 → 37,984 bytes (+651 B). Test hooks compile out when
  `SLIME_STORE_FAULT_INJECT` is not defined.
- ASan/UBSan store regression binary (including the 64 MiB boundary and 70 MB
  cases): ~1.1 s wall time on this host.
- Fault sweep executable: ~0.18 s wall time without sanitizers; ASan/UBSan
  run completed with no report.
- No result limits changed; stricter inherited limits remain.

## Applicable scorecard rows

- **A01 (Correctness):** known invalid-free/double-free on rejected rows is
  removed; regression, boundary, 70 MB, subsequent-query and sanitizer controls
  pass.
- **A08 (Shop and storage):** forced failure sweep on the store result-row
  path is clean and leaves the store reusable; full W5 service latency/RSS
  benchmarks were not re-measured here.
- **A16 (Installation and growth):** production store object text grew 619 B
  (+1.80% of that object); no release binary/service total was measured.
- **A02, A04, A05, A06, A13, A17:** no source path or limit in those rows was
  changed by this order; not re-measured.

## Still not true / open checks

- The original crash was Linux-reported; this run used macOS ARM64 ASan/UBSan
  (plus deterministic allocator/fault injection). A Linux clang ASan+UBSan run
  and the bench `record_policy` gate on Linux remain for CI/reviewer.
- A standalone "supplied 70 MB" fixture file was not present in the checkout;
  the regression constructs the equivalent 70,000,000-byte SQLite BLOB with
  additional columns on first and later rows.
- The full `bash tools/ci.sh` workspace gate and release service/order-service
  W5 load measurements were not run in this worktree; no limits or tests were
  removed or weakened, and focused C plus `slime-store` Rust checks pass.
- No VM/JIT/Wasm/GPU engine path is changed by this C store runtime fix.

## Reproduce

From the repository root at `e59778864b2f0039e2cd18246032f184812be0c4` (or the
branch head containing this evidence), run the four focused command blocks
above. Store the optional sanitizer output outside Git if it is large; this
evidence records the expected summaries and the failing-control excerpt.
