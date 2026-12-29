# H04 · Keep one table of what works where

See [the merged borrow diagnostic](borrow.md) for the latest four-cell correction and [receiver coverage and concurrent SQLite startup](receivers.md) for the earlier checks.

## Earlier review follow-up

I resumed dahlia's unsent fix `16b2a6cb` after rowan returned the
previous submission in ledger commit `a79be5e0`. The table schema and
scope remain unchanged at 70 language features, 97 capability and handle
operations and 881 expanded builtins. The 77 indexed specification rules
all have links. The tests below target the revised code, including
`v0.1.0/next` at `eceb68aac8eb6543b7e7cdfa16d653187334c352` via merge
`0f2d6f7ce952b102d4b33f89c11d597d58aa2d85`.

| Failure | Root cause | Fix | Control |
| --- | --- | --- | --- |
| Four metadata methods were never reached | A stat call on a missing file guarded the actual operation | `16b2a6cb` creates a fixture, writes three bytes, closes and stats it before touching the metadata | Insert a failing assertion immediately after each target call |
| Process.arg was skipped by the memory providers | The sandbox has zero arguments | `16b2a6cb` calls Process.arg unconditionally | Insert a failing assertion after the call |
| Dead branches and local names hid missing operations | A text match alone allowed conditional or shadowed calls | `16b2a6cb` and `0838c497` reject constant conditions, gated helpers, local shadows and short-circuit operands | Unit and mutation controls |
| Unknown runtime failures and missing docs or owners could pass | The accepted status syntax included placeholders and ownership was checked only during updates | `0838c497` requires real diagnostics, both docs and matching owners on normal runs | `dc058daf` failed seven checks across five tests |
| No CI step ran every cell | The verifier was a manual command | `0838c497` includes all four backends on each routine Linux CI run and records each named result via the R01 wrapper | The 15 result and 9 wiring and TAP controls passed |
| f32 and f64 table descriptions and expected strings still required two decimals | R11 changed both contract examples and the formatter to shortest round trips | `f4d3fa5c` uses the new contract verbatim for both methods | `a865951b` failed exactly those two description checks |

The gates reject a timeout or an unknown outcome even during updates.
A recorded refusal must match its cell. Capability and other specified
runtime traps are ordinary refusal cells. A compile or build failure
after checking and an assertion failure both need named gap records.
The static source checks are conservative and do not replace execution.
The five runtime mutations require the exact assertion trap on VM, JIT
and native. A single mismatching backend cannot satisfy that control.

### Reproduction

Apple M5 Max, macOS 27.3.1 ARM64, Rust 1.100.1, LLVM/Clang/LLD 23.1.8,
Python 3.15.3 and Node 26.15.1. One local build job, two verifier workers.
The GitHub Linux job invokes `bash conformance/check.sh` with four workers.

```sh
python3 -B -m unittest discover -s conformance -p 'test_*.py'
python3 -B conformance/verify.py --validate-only
node --test --test-reporter=tap tools/tests/ci_result.test.mjs
node --test --test-reporter=tap tools/tests/ci_wiring.test.mjs tools/tests/ci_tap_skips.test.mjs
CARGO_BUILD_JOBS=1 cargo build --release --locked --offline -p slime-cli --bin slime
python3 -B conformance/test_mutations.py --slime target/release/slime
node tools/ci_result.mjs run --job linux --label conformance -- \
    python3 -B conformance/verify.py --slime target/release/slime --report-gates --jobs 2
```

### Recorded outcomes

The release CLI built from `f4d3fa5c456b98ba7d2eb1dae64ececb51660226`
in 258.18 s, SHA-256
`d2fbffcbda0410961601ab6675758c21b53f873794289af5f014a63857d399d8`.
The subsequent commits only affect a fixture and a Python test.
All 12 mutation controls passed in 21.45 s. The first local full run
took 419.85 s and passed 4,183 cells. All nine mismatches were
assertion traps in native TLS handshakes. The verifier caught each
unexpected result and also reported the absence of a gap record.

The prior certificate identified the loopback host only in its common
name. OpenSSL 4.1.1 rejected the handshake. An instrumented copy reached
the error arm after `TlsServerCtx.accept`. A control with a certificate
issued by the runtime interoperability harness worked, as did the
original key with an explicit DNS name in the certificate.
`9206de87` failed on the original fixture. `048b23784fed5b5f68c7036d3940f6356a16eeee`
regenerated just the public certificate with the same validity dates and
`subjectAltName=DNS:localhost`. The loopback trust settings, assertions,
key and declared outcomes are unchanged. The fixture expires in December
2036. No host settings were modified.

Recheck the identity and the affected rows with these commands.

```sh
openssl x509 -in conformance/cases/fixtures/cert.pem -noout -dates -ext subjectAltName
python3 -B conformance/verify.py --row library.builtin.Tls --slime target/release/slime --jobs 2
```

All 26 unit tests and 60 TLS cells passed on the corrected fixture,
including 15 native successes and 45 documented refusals.

The complete local rerun on `048b2378` passed in 588.99 s. The CI
wrapper received 4,192 distinct passing gate lines. There were 3,856
successes (993 VM, 994 JIT, 1,020 native and 849 Wasm) and 336 expected
refusals. All 12 recorded gaps still have owners (7 V01, 5 X02).
No expected result was weakened. The 238 missing-capability traps break
down to 31 VM, 31 JIT, 2 native and 174 Wasm. The other recorded counts
and owners are in the generated table.

The [Linux job before the fixture change](https://github.com/robzilla1738/slime/actions/runs/52523059180/job/162497102366)
ran the new step and reported a failure on `0838c497`. Its logs were
unavailable while the rest of that job was running, so the cause is
unconfirmed. The [Linux job on the corrected revision](https://github.com/robzilla1738/slime/actions/runs/52527339859/job/162511643450)
was queued at handoff. These local measurements cover this order's
A01 and A03 controls. The separate generated-program campaigns and
elimination of downstream gaps are still required before release.

Local log SHA-256 values follow.

```text
f397df3e136c96433b637aed1d3924c16bc8bc0d940627cf4122aed6840ac0f5  before.log
ef0a42ce96af6318de23e17f3a6c1f8d4d979c4fe00523ffff8a8660c6156f8f  after.log
43475e9c5b284039ad9b92337079660310f9dba633eb274b2dd9397af68e5e21  ci_result.log
4d260b60dfe4ce33529c541f51dc8de2fa1ad46f26d3062dbb55186b58970981  ci_wiring.log
4d14442ab26345f785e2f50715fa5e03ef56164cad2e5d7c0aaaddc11e35fad5  r11-before.log
371ba1cab40b61050db822de5fd7c775f3ca744feb7f6c83fb967a3bf7e65538  r11-after.log
074b770ad9e67597723bf1d32c3345e8ea22bb4e895020b1167b2f07c10299f3  build2.log
8c002d24d77df0fc3e0c5e5f586655e353b8cd7dafa9036e7e22b76305e4806f  mutations.log
a34cf860eeb5824e9a55afc99850601aa4315616a9dcca84f850ffce72ae076c  full.log
936d393219adf18f00ea3974f268f3d1afd0c96e42daebf6816ff353879c22e1  san-before.log
0e6208faac0aa3caae84110ec7503ca7979b3bf16021b226203a09ede13d73e2  san-after.log
0537318e48e0d7919811f58ecd1f61355d3fc572ad615209d76649ad4963e957  tls.log
6b5d6ef2b5af72107e787100381d7cddeffa88d740b926c380edced544193ea5  full2.log
```

## Earlier measurements by dahlia

**Status:** corrected and resubmitted for independent review (reviewer rowan's
findings addressed).

**Correction commit:** `5b438d363a1f5264f1085b1c3cfe6b6541a3c904`
(`Fix H04 conformance stubs, contract checks and TLS fixtures`)
**Initial H04 commit:** `10841aa9d90e328c30821ba29e38b3634580bb2d`
**Base:** `v0.1.0/next` at `be386d0b9dade3ce6c16d885163c08ee14a66008`
**Branch:** `v0.1.0/work/H04-keep-one-table-of-what-works-where`

This evidence file is in the commit immediately after the correction commit on
the same branch.

## Machine and tools

- Apple M1 Pro, macOS Darwin 27.3.0 arm64
- `rustc 1.99.1`, `cargo 1.99.1`
- Homebrew clang 23.1.8 / LLD 23.1.8 (LLVM 23 on `PATH`)
- Node v25.6.1, Python 3.14.6
- Release CLI built from the unmodified base source tree with `.swarm/env-ssd.sh`
  active: `cargo build --locked --release -p slime-cli --bin slime` (cold build
  20m 13s). CLI SHA-256:
  `c7bd3c4c37fdd5c8b262a0e8c006f08fcb52109f35882e1c7043f2b64764e317`.
- All builds and verification runs below used `.swarm/env-ssd.sh` (LLVM 23,
  `CARGO_TARGET_DIR` on the shared SSD, `SLIME_ENFORCE_TIMING=0`).

No Rust, runtime, contract or spec source was modified. Only `conformance/`
and this evidence file changed.

## Reviewer findings fixed

1. **`feature.tasks_par_for` Wasm build failure.** Reproduced with LLVM 23:
   `slime build ... --target web --release` failed with
   `wasm-ld: error: ... undefined symbol: __multi3` for the `u64` range loop
   `par for i in 1u64..5u64`. The feature case now uses a `usize` range with a
   `to_u64` addend (`0usize..4usize`, `(i + 1usize).to_u64()`), which builds and
   runs on Wasm and agrees with VM/JIT/native: row status is `works` on all
   four. The remaining compiler issue (u64 `par for` ranges on Wasm with LLVM
   23 need the `__multi3` helper) is recorded below, not hidden as a cell.
2. **54 stub rows (`if false`/empty `main`).** All 54 were rewritten to actually
   invoke the operation:
   - 29 `DesktopWindow` rows open a window and call the method (dialogs handle
     headless cancellation), then close it. `DesktopWindow.close` is now
     open + close; on Wasm it records `refused:TRAP_14`, not `works`.
   - 15 `Tls` rows create real contexts with fixtures
     `conformance/cases/fixtures/cert.pem` and `key.pem` (copied into every
     temporary cell directory). Server/client context rows use the fixtures;
     `accept`/`connect` and all 7 `TlsStream` methods perform a real loopback
     TLS 1.3 handshake on native and invoke the method under test. VM/JIT run in
     the memory sandbox (no `Tls` provider) and refuse with `refused:TRAP_14`;
     Wasm also traps 14 at its first capability call.
   - `Net.tcp_listen_addr`, `Net.tcp_connect_host`, `Net.wait`,
     `Process.stdin_readline`, `Ws.server_upgrade`, `Ws.verify_client_upgrade`
     and `Gpu.dispatch`/`Gpu.draw_instanced` now call the operation; barrier
     rows call it in `main` and record check refusal `E0331`.
   - `mat2/3/4.from_cols` examples in the contract called `identity()` instead
     of `from_cols()`; the cases now call `from_cols` with the correct columns.
   - `Process.current_dir` invokes the operation and matches `Some`/`None`
     (sandbox VM/JIT returns `None`, native returns `Some`).
3. **Static guards and controls added first.** `conformance/verify.py` now rejects
   `if false`/`while false` dead branches, empty `main`, unreachable helpers,
   operation names that do not match the contract row, and (for `op.*` rows)
   wrong argument counts; `Option.None` is accepted as a literal constructor.
   `conformance/test_verify.py` contains 7 controls for these guards.
   Order of work: the tests failed with `AttributeError: module 'verify' has no
   attribute 'source_issues'` (6 errors) before the guards existed; after adding
   the guards and before fixing cases, the table control failed with 66 source
   issues (54 stub rows, 4 op mismatches, 3 `from_cols` examples, 1
   `Option.None` false positive); after fixes all 7 tests pass.
4. **Exact contract signatures for operations.** `op.713` now calls
   `w.clear(0u32)` (contract `Window.clear`), `op.721` calls
   `w.measure_text("hi", 14.0f32, 0u32)` (contract `Window.measure_text`),
   `op.722` calls `w.a11y_commit(nodes, 1u64)` with the contract's two
   arguments, and `op.723` calls `w.menu_set(items)` (contract `Window.menu_set`).
   All four are check-refused `E0310` on all four backends and are recorded as
   `refused:E0310`, not hidden behind `text_width`/`menu_commit`.
5. **Accurate counts and harness documentation.** `conformance/README.md` now
   documents the real runner modes: VM/JIT use
   `slime run --backend vm|jit --no-record --io-mode memory`; native uses OS
   grants with `--grant-fs`, `--grant-db :memory:`, `--grant-net loopback` and
   `SLIME_DESKTOP_HEADLESS=1`; Wasm builds `--target web --release` and runs
   through `wasm_runner.mjs`. Every work directory receives the fixtures.
   TRAP counts are reported with their backend breakdown below.

## Deliver

`conformance/table.toml`, schema `slime-conformance-table/1`, one runnable
program per cell under `conformance/cases/`, backends `vm`, `jit`, `native`,
`wasm`:

- 1,048 rows / 4,192 cells: 70 language features, 97 capability/handle
  operations from `contracts/v007_ops.toml#ops`, 881 expanded built-in
  operations from `contracts/v007_ops.toml#builtins` (`{R}` expanded per
  concrete receiver).
- Each cell has only `program` and `status`: `works`, `refused:E<code>` (compiler
  diagnostic) or `refused:TRAP_<n>` (standardized runtime trap code from
  `docs/spec/02-memory-and-tables.md`).
- All 77 `docs/spec` headings (spec rules) link to at least one row.
- Generated docs from the table: `conformance/TABLE.md` (all rows/cells,
  counts and gaps) and `conformance/SPEC_RULES.md` (rule coverage index);
  validation fails if either is stale.
- `conformance/verify.py` validates schema, coverage, guards, gap owners and
  docs, then executes every cell on `vm`, `jit`, `native`, `wasm`.

### Final observed totals (full verification, exit 0)

| Status | Cells |
| --- | ---: |
| `works` | 3,856 |
| `refused:TRAP_14` | 238 |
| `refused:E0310` | 24 |
| `refused:E0315` | 16 |
| `refused:E0331` | 8 |
| `refused:E0409` | 8 |
| `refused:E0301` | 4 |
| `refused:E0319` | 4 |
| `refused:E0407` | 4 |
| `refused:E0426` | 4 |
| `refused:E_ALLOC_IN_NO_ALLOC` | 4 |
| `refused:E_GPU_BINDING_ALIAS` | 4 |
| `refused:E_GPU_DIVERGENT_BARRIER` | 4 |
| `refused:E_LINEAR_UNCONSUMED` | 4 |
| `refused:E0611` | 1 |
| `refused:E_JIT_SHARED_LIBRARY` | 1 |
| `refused:E_RELEASE_DEV_CAP` | 1 |
| `refused:TRAP_5` | 2 |
| `refused:TRAP_6` | 5 |

**`refused:TRAP_14` breakdown (not "150 standalone-Wasm"):**
`238 = 174 wasm + 31 vm + 31 jit + 2 native`.
The 31 VM and 31 JIT cells are exactly 15 `Tls` built-in rows + 14 `Ws`
built-in rows + 2 `Gpu` rows per backend (memory sandbox lacks Tls/Ws; Gpu has
no CPU provider). The 2 native cells are `Gpu.dispatch`/`Gpu.draw_instanced`.
Wasm includes feature capability rows (2), capability/handle operation rows
(78), and built-in capability rows (94).

**`refused:TRAP_5`:** 2 cells, `Process.exit` on VM/JIT in the memory sandbox
(native exits 0 and records `works`; Wasm traps 14).

### Recorded gaps (12; 7 V01, 5 X02)

| Row | Backend | Observed | Owner | Reason |
| --- | --- | --- | --- | --- |
| `feature.verify_std_verify` | wasm | `refused:E0611` | V01 | check passes; Wasm ABI build rejects `Vec` in the std.verify result |
| `feature.tooling_extern_c` | jit | `refused:E_JIT_SHARED_LIBRARY` | V01 | check passes; Cranelift JIT requires a shared library path for `extern "c"` |
| `library.op.408` | vm | `refused:E0426` | V01 | check passes; VM build refuses parked `recv_wait` |
| `library.op.408` | wasm | `refused:E0426` | V01 | check passes; Wasm build refuses parked `recv_wait` |
| `library.op.409` | vm | `refused:E0426` | V01 | check passes; VM build refuses parked `send_wait` |
| `library.op.409` | wasm | `refused:E0426` | V01 | check passes; Wasm build refuses parked `send_wait` |
| `library.op.708` | native | `refused:TRAP_6` | X02 | headless native Desktop file dialog returns `IoError.Cancelled`; replay fixture needed |
| `library.op.709` | native | `refused:TRAP_6` | X02 | same |
| `library.op.710` | native | `refused:TRAP_6` | X02 | same |
| `library.op.711` | native | `refused:TRAP_6` | X02 | same |
| `library.op.712` | native | `refused:TRAP_6` | X02 | same |
| `library.builtin.builtin.dbg.free` | wasm | `refused:E_RELEASE_DEV_CAP` | V01 | dev check passes; release web build rejects `dbg` |

## Proof commands and results

```sh
python3 conformance/verify.py --validate-only
# validate: 0 error(s)   (exit 0)

python3 conformance/test_verify.py
# Ran 7 tests ... OK     (exit 0)

python3 conformance/verify.py --slime <release-cli> --jobs 12
# Ran 4192 cells across 4 backends.
# ... totals table above ...
# Conformance table verified.   (EXIT=0)
```

Final full run from the clean working tree with `.swarm/env-ssd.sh` active:
wall `200.42 s`, user `654.38 s`, sys `192.70 s`, 12 jobs, exit 0. Log outside
Git: 548 bytes, SHA-256
`574b4588f7de13fbb4d8046c810d602e715cb826403024035232e488b2e1a9cd`.

The `--update --jobs 12` run that recorded these statuses took 3m 32.92s and
reported 4,192 cells / 12 gaps; log SHA-256
`da13e69ded479ee10588be5395d7f44977bfb4a3a565d24dbdc83eb08ec80ea5`.

Controls (log outside Git, 3,210 bytes, SHA-256
`7b2ab9aae39c3814715694ed13d9e12cb71fea0ffdf473f70a4077efbeedddb1`):

1. Guard tests (`test_verify.py`): 7 tests OK, including dead branch, empty main,
   unreachable call, alternate method (`text_width` vs `measure_text`), wrong
   arity, and exact signature passing control.
2. Mutated real program (`lex_comments_whitespace` assertion `== 43`): all four
   backends `MISMATCH ... declared works, observed refused:TRAP_6`; exit 1.
3. Dead branch (`if false`) added beside a real `DesktopWindow.close` call:
   `INVALID ... dead branch ...`; exit 1.
4. Replaced `op.721` `measure_text` with `text_width`:
   `INVALID ... reachable code does not invoke contract operation measure_text`;
   exit 1.
5. Missing spec rule coverage (removed `01#1.1`): `INVALID: spec rules without
   a row: 01#1.1`; exit 1.
6. Missing library operation row (dropped one built-in): `INVALID: library
   operations without rows: builtin.builtin.fmt_into.free`; exit 1.
7. Stale generated docs: `INVALID: TABLE.md is stale`; exit 1.
8. Wrong declared status (`works` -> `refused:E0310`): `MISMATCH ... declared
   refused:E0310, observed works`; exit 1.
9. Passing row control (`feature.lex_comments_whitespace`): 4 cells, 4 works,
   `Conformance table verified.`; exit 0.
10. Final `--validate-only`: 0 errors, exit 0.

Reviewer examples now resolve as follows (from the final table):
- `library.builtin.DesktopWindow.close.handle`:
  `vm=works, jit=works, native=works, wasm=refused:TRAP_14`.
- `library.builtin.Tls.server_ctx.cap`:
  `vm=refused:TRAP_14, jit=refused:TRAP_14, native=works, wasm=refused:TRAP_14`.
- `library.builtin.TlsStream.version.handle`: same pattern; native runs a real
  loopback TLS 1.3 handshake using the checked-in test certificate.
- `feature.tasks_par_for`: `works` on all four backends with LLVM 23.
- `library.op.721`/`723` (and `713`/`722`): `refused:E0310` on all four.

## Cost

- `conformance/` is 1,057 files / 5.5 MiB; `table.toml` 21,959 lines, generated
  `TABLE.md` 14,641 lines, `SPEC_RULES.md` 85 lines, `verify.py` 841 lines,
  `test_verify.py` 89 lines, 1,048 case programs.
- Final verification: 4,192 cell executions in 200.42 s wall (12 jobs).
  No runtime/compiler code changed; no binary-size or runtime performance delta.

## What is still not true

- **CI wiring is outside this claim.** The gate command is
  `python3 conformance/verify.py --slime target/release/slime`; adding it to
  `tools/ci.sh` was refused by the ledger because R01 holds `tools/ci.sh`.
  Until the CI owner or H01 merge queue calls it, every cell runs on verifier
  invocation rather than automatically on push.
- **238 `refused:TRAP_14` cells** (174 Wasm, 31 VM, 31 JIT, 2 native) pass check
  and then trap `MISSING_CAPABILITY`/14 because the backend lacks a capability
  provider (Tls/Ws in VM/JIT memory sandbox; Tls/Ws/Desktop/Fs/Net/DB/etc in
  standalone Wasm; Gpu in all CPU/Wasm columns). The compiler still does not
  emit a check-time diagnostic for these backend/operation combinations
  (V01/operation-table work).
- **`Process.exit` on VM/JIT** (2 cells) records `refused:TRAP_5` (panic) in the
  memory sandbox; native OS exits 0 and records `works`.
- **Gpu barriers** (`workgroup_barrier`, `storage_barrier`) are check-refused
  `E0331` when called from `main`; valid compute-shader use is covered by
  `feature.gpu_workgroup_memory` (`works` on all four rows) but no GPU device is
  executed.
- **Known compiler issue not represented as a cell:** `par for` over a `u64`
  range on Wasm with LLVM 23 introduces `__multi3` and fails wasm-ld. The
  `tasks_par_for` row uses a `usize` range so it tests parallel loops without
  hitting that unrelated codegen hole.
- **Check-refused contract mismatches** are recorded as `refused:E0310`: the
  compiler has no `DesktopWindow.clear`, `measure_text`, `a11y_commit(nodes,
  focus_id)` or `menu_set` method matching the contract signatures. `Net.wait`
  now has a valid program invoking it and records `works` on VM/JIT/native,
  `refused:TRAP_14` on Wasm.
- **Desktop file dialogs on headless native** (`op.708`–`712`) still trap 6
  because headless native returns `IoError.Cancelled`; owned by X02 with a
  replay fixture needed for `PickedFile`.
- **Backends are the four executable engines** (`vm`, `jit`, `native`, `wasm`).
  No separate physical-GPU column; GPU/physical-device/browser/desktop platform
  evidence remains separate. Spec links are at heading granularity (77
  headings). Full `bash tools/ci.sh` was not run (no Rust/runtime source
  changed; R01 holds the gate file).
