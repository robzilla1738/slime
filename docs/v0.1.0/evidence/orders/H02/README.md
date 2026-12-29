# H02 · Agree twelve shared interfaces first — evidence

## Exact revision measured

- Measured implementation build: `7f2f36cd7c47697b3fcb39efbc7aae9f5f6ebe53` (`v0.1.0/work/H02-agree-twelve-shared-interfaces-first`).
- Failing regression tests added first (commit `770063b2`, before the fixes): `extra_cases` for schema-valid positive wires and hex-fixture negative frames in `join.py`/`example.json`. On that commit the four new cases failed for the reported reasons (see below).
- Review fix commit: `7f2f36cd` (fixes plus complete README/`$defs.result` specs).
- Earlier submission commits: `aba22166` (failing join harness before contracts), `9a1c5ed5` (contracts 01–06), `4a888d5a` (contracts 07–12), `8c51be45` (diagnostics fence), `02646a5a` (first evidence). Independent reviewer `mint` returned the first submission with the findings fixed below.
- This evidence file is added in the immediate child commit; `git diff --stat 7f2f36cd..HEAD -- docs/v0.1.0/contracts` is empty, so the contract, schema, fixture and stub bytes measured below match `7f2f36cd`.

Machine and tools: Apple Silicon macOS ARM64, Darwin 27.3, Python 3.14.6, Node.js v25.6.1. No packages were installed; both sides use standard libraries only, and no Rust/C files or binaries were built or changed.

## What was delivered

Twelve contracts under `docs/v0.1.0/contracts/`, each with `README.md` (short contract, types, Side A input, Side B result shape, invariants, example, stub, negative controls), `schema.json` (JSON Schema 2020-12: top-level wire envelope plus `$defs.result` for Side B's result where it is not the envelope), `example.json` (canonical input, expected answer, extra positive cases, negative controls), `contract.json` (id/version/encoding/flow/converters), and two separately built sides that share no code: `sides/a.py` (Python producer) and `sides/b.mjs` (Node.js consumer). Shared wire/version/error rules are in `docs/v0.1.0/contracts/VERSIONING.md`; the index and run instructions are in `docs/v0.1.0/contracts/README.md`.

| # | Contract | ID / version | Encoding | Pair (A → B) | Controls | Converter fixture |
| --- | --- | --- | --- | --- | ---: | --- |
| 01 | MIR 2 | `slime.mir` v2 | canonical JSON | lowerer → verifier/evaluator | 10 | v1 → v2 JSON, decoded value 42 |
| 02 | Effect rows and providers | `slime.effects` v1 | canonical JSON | checker → resolver | 9 | — |
| 03 | Trait identity | `slime.traits` v1 | canonical JSON | declarer → coherence/resolver | 9 | — |
| 04 | Compile-time reflection | `slime.reflect` v1 | canonical JSON | emitter → bounded evaluator | 10 | — |
| 05 | Record format 2 | `slime.record` v2 | binary `SLMREC02` | recorder → replayer | 9 | v1 → v2 bytes equal Side A wire |
| 06 | Snapshot format | `slime.snapshot` v1 | binary `SLMSNP01` | writer → restorer | 7 | — |
| 07 | Kernel IR | `slime.kernel` v1 | canonical JSON | lowerer → GPU backend stub | 13 | — |
| 08 | Task runtime | `slime.tasks` v1 | canonical JSON | trace emitter → reference state machine | 11 | — |
| 09 | Diagnostics | `slime.diagnostics` v1 | canonical JSON | builder → validator/renderer | 11 | — |
| 10 | Package manifest and grants | `slime.package` v1 | canonical JSON | manifest resolver → grant enforcer | 13 | — |
| 11 | Platform host | `slime.host` v1 | canonical JSON | requester + verifier → host (handshake) | 14 | — |
| 12 | Compiler queries | `slime.queries` v1 | canonical JSON | query engine → LSP/consumer verifier | 13 | — |

`join.py` checks metadata and schema constants, requires contiguous registered converters for every version above 1, runs each pair once with no retries, validates the wire against `schema.json`, validates Side B's result against `$defs.result` when present, compares with the expected answer, runs `extra_cases` (schema-valid positive wire variants), and executes every negative control (including hex-frame fixtures).

## Fixes for the returned review

1. **`10-package-grants` unreachable edge:** Side B now validates grants and trusted closure on **every** edge, including edges whose parent is not reachable from `root`; cycle detection now runs over the whole package graph. A new wire control replaces packages/edges with an unreachable `extra->helper` edge (`capabilities:[]`, `grants:[]`) where `helper` requires `Fs` and expects `E_PACKAGE_CAPABILITY`. README rules 3–4 and result shape now explicitly cover all edges and define `edge_grants`/`grants[].edge` key as `parent + "->" + alias` (never `child`); an extra positive wire case has alias `doc_files` ≠ child `files` and expects key `app->doc_files`. `grants` result ordering is defined as `(edge, canonical_json(grant))`.
2. **`05-record-format-2` float payload:** Side B's payload validator now rejects any payload number that is not an exact safe JSON integer (and recursively validates arrays/objects) with `E_RECORD_PAYLOAD`; Side A and the v1→v2 converter enforce the same exact integer range `[-2^53+1, 2^53-1]` and reject floats. The new `fixture.float_payload.hex` is a valid `SLMREC02` frame with payload `{"x":1.5}` and valid checksum; Side B rejects it with `E_RECORD_PAYLOAD`. README documents the integer range and float rule.
3. **`07-kernel-ir` uniform binding crash and empty params/body:** Side B now renders all schema binding spaces (storage, uniform, handle) in the shader and manifest without assuming `.elem`; it accepts **zero** params and an empty body (the undocumented "compute kernel needs gid" rule is gone), fixes let-id density to count lets (not body index), and compares binding slots numerically by `(group, binding)`. New positive wire cases add a `uniform gain: f32` binding (`@group(0) @binding(3) var<uniform> gain: f32;`) and empty `params`/`body` (`fn add_arrays() {\n}`). README now defines the complete result shape, typeName/expression/binding/shader rendering rules, input template, and stub stage limit.
4. **`01-mir-2` schema-valid `nop`:** Side B now validates every schema statement kind (`assign`, `write_global`, `drop`, `print`, `assert`, `nop`), skips `nop` during evaluation, and returns `value:null` rather than rejecting for non-evaluable schema-valid values/expressions. New positive wire case replaces statements with `[lhs=40, rhs=2, nop, r=lhs+rhs]` and expects `value:42, instruction_count:5`. README now defines Side A input, result shape/format, evaluation limits and all error codes.
5. **Spec sufficiency and rule conflict:** All ten JSON contracts now have `$defs.result` in `schema.json` validated by `join.py`; README documents Side A input normalization, exact Side B result types, error codes and deterministic text rendering (notably 07 shader rules, 09 human report bytes/carets/JSON-quoted help line, 11 virtual host state/precedence/verify outcomes). `08-task-runtime` README now resolves the trap rule: cancellation is immediate, so a valid v1 trace has at most one `trap`; later events on cancelled tasks fail `E_TASK_STATE`, and `failure_selector` is that trapped task's id (or null). `schema.json` `$defs.result` restricts `task_states` to terminal states.

## Commands, expected and observed results

1. **Failing regression tests first (commit `770063b2`).**

   ```sh
   python3 docs/v0.1.0/contracts/join.py --only 01-mir-2
   python3 docs/v0.1.0/contracts/join.py --only 05-record-format-2
   python3 docs/v0.1.0/contracts/join.py --only 07-kernel-ir
   python3 docs/v0.1.0/contracts/join.py --only 10-package-grants
   ```

   Observed on `770063b2` (before fixes):

   ```text
   01-mir-2: FAIL case nop_statement side B: E_MIR_STRUCTURE ("block 0 statement 2 keys must be kind, place, rvalue, span")
   05-record-format-2: FAIL control float_event_payload: expected rejection E_RECORD_PAYLOAD, got exit 0
   07-kernel-ir: FAIL case uniform_binding side B: exit 1 (uncaught TypeError)
   10-package-grants: FAIL control unreachable_edge_missing_grant: expected rejection E_PACKAGE_CAPABILITY, got exit 0
   ```

2. **Full join proof on `7f2f36cd`.**

   ```sh
   python3 docs/v0.1.0/contracts/join.py
   ```

   Expected: 12/12 pairs connect on the first join, all controls rejected, exit 0. Observed (exit 0):

   ```text
   PASS 01-mir-2 ... controls=10
   PASS 02-effect-rows ... controls=9
   PASS 03-trait-identity ... controls=9
   PASS 04-comptime-reflection ... controls=10
   PASS 05-record-format-2 ... controls=9
   PASS 06-snapshot-format ... controls=7
   PASS 07-kernel-ir ... controls=13
   PASS 08-task-runtime ... controls=11
   PASS 09-diagnostics ... controls=11
   PASS 10-package-grants ... controls=13
   PASS 11-platform-host ... controls=14
   PASS 12-compiler-queries ... controls=13
   PASS 12/12 contracts joined on the first join; 129 negative controls rejected; ...
   ```

   Machine-readable summary on the same build:

   ```sh
   python3 docs/v0.1.0/contracts/join.py --json
   ```

   `ok=true`, `passed=12`, `failed=0`, `expected=12`, `positive_joins=12`, `negative_controls=129`, `all_on_first_join=true`, internal `seconds=26.973`; external `/usr/bin/time -p` `real 27.09` s (`user 10.14`, `sys 2.60`). Summary log hash (kept outside Git): `sha256:4844409c767a686db516a1ba3b9b14b9bcc159981768d292bb733dcace619de6`.

3. **Passing control for the independent-side replacement protocol.**

   ```sh
   python3 docs/v0.1.0/contracts/join.py --only 01-mir-2 --replace-b docs/v0.1.0/contracts/01-mir-2/sides/b.mjs
   ```

   Observed: `PASS 01-mir-2 ... controls=10 first_join=ok`, exit 0. `--replace-a`/`--replace-b` let a reviewer supply a freshly written side for any contract without importing the existing ones.

4. **Failing control for version policy (`--self-test`).**

   ```sh
   python3 docs/v0.1.0/contracts/join.py --self-test
   ```

   Observed:

   ```text
   PASS self-test: version bump without a converter rejected (mir: version 3 changed the contract but has no converter from 1 to 2 (bump needs a converter))
   exit=0
   ```

## Negative and conversion controls proved

- Every JSON contract rejects bumped version (`E_CONTRACT_VERSION`), wrong contract id (`E_CONTRACT_ID`), wrong encoding (`E_CONTRACT_ENCODING`) and non-canonical JSON bytes (`E_CONTRACT_NONCANONICAL`). Every binary contract rejects bad magic (`E_CONTRACT_ID`), bumped version (`E_CONTRACT_VERSION`), truncated length (`E_CONTRACT_TRUNCATED`) and flipped checksum byte (`E_CONTRACT_CHECKSUM`).
- Contract-specific wire/positive controls include: MIR dangling local/block/type and `nop` statement; effect provider miss/duplicate atom/target mismatch; trait hash tamper/unresolved query/unnormalized parameter; reflection wrong kind/fuel/unknown type; record float payload + sequence/kind/run-id controls; snapshot input controls; kernel read-only store/duplicate slot/type mismatch/oversized workgroup plus uniform binding and empty params/body; task channel/state/capacity controls; diagnostics span/code/file/label-order controls; package transactional trust/capability/missing-child/cycle controls plus unreachable edge and alias-key case; host unknown op/request shape/duplicate env name plus verify controls; query tampered hash/invalidation/cache/hover/diagnostics and input controls.
- Conversion fixtures: MIR 1 → 2 via `convert_v1_to_v2.py` decodes to the expected value 42; record 1 → 2 via `convert_v1_to_v2.py` produces bytes identical to Side A's `SLMREC02` wire and decodes to the same run/events; converters reject non-source versions with `E_CONTRACT_VERSION`.
- Handshake verify controls: response id mismatch (`E_HOST_RESPONSE_MISMATCH`), denied request answered as ok (`E_HOST_DENIED_ACCEPTED`), malformed clock value (`E_HOST_RESPONSE_MISMATCH`).
- Every Side B result for a JSON contract validates against that contract's `$defs.result`; every binary decoded envelope validates against the top-level schema.

## Scorecard rows and engines

- Selected review gates for H02 are **A01 (Correctness)** and **A03 (Language conformance)**. H02 adds no language feature and changes no compiler, runtime or test expectation; A03's accepted/rejected program corpus is untouched. For A01, every contract has a literal expected answer, deterministic canonical ordering and named diagnostic/error codes, with positive and negative controls proving malformed, non-canonical, version-mismatched and reviewer-reported edge-case input is rejected rather than silently accepted.
- **Engines reachable by this change: none.** Only files under `docs/v0.1.0/contracts/` and this evidence file changed; no VM, JIT, native, Wasm or GPU code or shipped program is touched, so no engine comparison applies.

## Cost

- 80 files under `docs/v0.1.0/contracts/`: 470,453 bytes (648 KiB allocated), 974 Markdown lines, 3,273 Python lines, 2,889 JavaScript lines.
- Full join proof: 27.09 s wall clock on the machine above (12 positive joins + 10 extra positive wire cases + 129 negative controls + 2 converter runs).
- No Cargo build, binary growth, RSS measurement or timing-gate comparison applies because no Rust/C code or shipped artifact changed.

## What is still not true / remaining checks

- **Separate-author check:** mint noted the builder wrote both sides of all 12 contracts in one session rather than two non-communicating agents. The sides are separate implementations in different languages with no shared imports; the coordinator will address the literal two-agent rebuild separately after these fixes. The reviewer can still run `join.py --only <dir> --replace-b <path>` / `--replace-a` with a fresh side.
- **Tiny stubs, by design:** documented limits: MIR evaluator interprets only a linear entry block of `assign`/`nop` with const/copy/integer binary operations (other schema-valid statements/rvalues are structurally validated but yield `value:null`); kernel backend stub supports `stage:"compute"` only and `load` only from storage arrays (uniform/handle bindings are declared but not readable through the v1 Expr set); diagnostics v1 labels are single-line spans; task stub handles all listed events while the positive fixture exercises spawn/admit/park/wake/channel/trap/scope_exit; host stub uses virtual files/env/clipboard and no real OS; query engine hashes definition strings rather than parsing Slime or using `slime-db`; package resolver models dependency grants, not full `slime.toml` TOML parsing or lockfiles.
- **No full gate:** `bash tools/ci.sh`, Cargo workspace tests, clippy and `check_docs_codeblocks.sh` were not run because this order owns only `docs/v0.1.0/contracts/` and changes no Rust, C or runtime source; `check_docs_codeblocks.sh` scans `skills/slime/SKILL.md` and `docs/spec/*.md` only. The relevant gate for this order is `python3 docs/v0.1.0/contracts/join.py` (exit 0 above).
- **Future contract changes:** any future change to a contract's types, order or encoding must bump `version` and add a registered `convert_vN_to_vN+1.py`; `join.py` refuses a version above 1 without a contiguous converter chain (proved by `--self-test`).
