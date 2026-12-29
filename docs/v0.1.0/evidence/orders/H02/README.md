# H02 · Agree twelve shared interfaces first — evidence

## Exact revision measured

- Measured implementation build: `8c51be454c08e6f252c0f99afb335af5494ae5d4` (`v0.1.0/work/H02-agree-twelve-shared-interfaces-first`).
- Proof-first commit (failing harness): `aba22166` (`H02: add the twelve-interface join proof before writing the contracts`).
- Implementation commits: `9a1c5ed5` (contracts 01–06), `4a888d5a` (contracts 07–12 and full join), `8c51be45` (diagnostics snippet labelled as source text, no contract bytes changed).
- This evidence file is added in the immediate child commit; `git diff --stat 8c51be45..HEAD -- docs/v0.1.0/contracts` is empty, so the contract, schema, fixture and stub bytes measured below are identical to `8c51be45`.

Machine and tools: Apple Silicon macOS ARM64, Darwin 27.3, Python 3.14.6, Node.js v25.6.1. No packages were installed; both sides use standard libraries only, and no Rust/C files or binaries were built or changed.

## What was delivered

Twelve contracts under `docs/v0.1.0/contracts/`, each with `README.md` (short contract, types, invariant, example, stub, negative controls), `schema.json` (JSON Schema 2020-12 types), `example.json` (canonical input, expected answer, negative controls), `contract.json` (id/version/encoding/flow/converters), and two separately built sides that share no code: `sides/a.py` (Python producer) and `sides/b.mjs` (Node.js consumer). Shared wire/version/error rules are in `docs/v0.1.0/contracts/VERSIONING.md`; the index and run instructions are in `docs/v0.1.0/contracts/README.md`.

| # | Contract | ID / version | Encoding | Pair (A → B) | Controls | Converter fixture |
| --- | --- | --- | --- | --- | ---: | --- |
| 01 | MIR 2 | `slime.mir` v2 | canonical JSON | lowerer → verifier/evaluator | 9 | v1 → v2 JSON, decoded value 42 |
| 02 | Effect rows and providers | `slime.effects` v1 | canonical JSON | checker → resolver | 9 | — |
| 03 | Trait identity | `slime.traits` v1 | canonical JSON | declarer → coherence/resolver | 9 | — |
| 04 | Compile-time reflection | `slime.reflect` v1 | canonical JSON | emitter → bounded evaluator | 10 | — |
| 05 | Record format 2 | `slime.record` v2 | binary `SLMREC02` | recorder → replayer | 8 | v1 → v2 bytes equal Side A wire |
| 06 | Snapshot format | `slime.snapshot` v1 | binary `SLMSNP01` | writer → restorer | 7 | — |
| 07 | Kernel IR | `slime.kernel` v1 | canonical JSON | lowerer → GPU backend stub | 11 | — |
| 08 | Task runtime | `slime.tasks` v1 | canonical JSON | trace emitter → reference state machine | 11 | — |
| 09 | Diagnostics | `slime.diagnostics` v1 | canonical JSON | builder → validator/renderer | 11 | — |
| 10 | Package manifest and grants | `slime.package` v1 | canonical JSON | manifest resolver → grant enforcer | 11 | — |
| 11 | Platform host | `slime.host` v1 | canonical JSON | requester + verifier → host (handshake) | 13 | — |
| 12 | Compiler queries | `slime.queries` v1 | canonical JSON | query engine → LSP/consumer verifier | 13 | — |

`join.py` checks metadata and schema constants, requires contiguous registered converters for every version above 1, runs each pair once with no retries, validates the wire against `schema.json` (and canonical JSON byte form / binary frame header), compares Side B's result with the expected answer, and executes every negative control.

## Commands, expected and observed results

1. **Before writing contracts (proof first, commit `aba22166`).**

   ```sh
   python3 docs/v0.1.0/contracts/join.py
   ```

   Expected: fail because the twelve contracts and their two sides do not exist. Observed:

   ```text
   FAIL: expected 12 contracts, found 0
   exit=1
   ```

2. **Full join proof on `8c51be45`.**

   ```sh
   python3 docs/v0.1.0/contracts/join.py
   ```

   Expected: 12/12 pairs connect on the first join, all negative controls rejected, exit 0. Observed (exit 0):

   ```text
   PASS 01-mir-2  slime.mir v2 (json, oneway)  controls=9  first_join=ok
   PASS 02-effect-rows  slime.effects v1 (json, oneway)  controls=9  first_join=ok
   PASS 03-trait-identity  slime.traits v1 (json, oneway)  controls=9  first_join=ok
   PASS 04-comptime-reflection  slime.reflect v1 (json, oneway)  controls=10  first_join=ok
   PASS 05-record-format-2  slime.record v2 (binary, oneway)  controls=8  first_join=ok
   PASS 06-snapshot-format  slime.snapshot v1 (binary, oneway)  controls=7  first_join=ok
   PASS 07-kernel-ir  slime.kernel v1 (json, oneway)  controls=11  first_join=ok
   PASS 08-task-runtime  slime.tasks v1 (json, oneway)  controls=11  first_join=ok
   PASS 09-diagnostics  slime.diagnostics v1 (json, oneway)  controls=11  first_join=ok
   PASS 10-package-grants  slime.package v1 (json, oneway)  controls=11  first_join=ok
   PASS 11-platform-host  slime.host v1 (json, handshake)  controls=13  first_join=ok
   PASS 12-compiler-queries  slime.queries v1 (json, oneway)  controls=13  first_join=ok
   PASS 12/12 contracts joined on the first join; 122 negative controls rejected; ...
   ```

   Machine-readable summary on the same build:

   ```sh
   python3 docs/v0.1.0/contracts/join.py --json
   ```

   `ok=true`, `passed=12`, `failed=0`, `expected=12`, `positive_joins=12`, `negative_controls=122`, `all_on_first_join=true`, internal `seconds=24.431`, external `/usr/bin/time -p` `real 24.53` s (`user 9.37`, `sys 2.31`). Summary log hash (kept outside Git): `sha256:5f6dd041be519772c4e83d8b48cee167124b897d696aa7412b5c75848176b7d7`.

3. **Passing control for the independent-side replacement protocol.**

   ```sh
   python3 docs/v0.1.0/contracts/join.py --only 01-mir-2 --replace-b docs/v0.1.0/contracts/01-mir-2/sides/b.mjs
   ```

   Observed: `PASS 01-mir-2 ... controls=9 first_join=ok`, exit 0. `--replace-a`/`--replace-b` let a reviewer supply a freshly written side for any contract without importing the existing ones.

4. **Failing control for version policy (`--self-test`).**

   ```sh
   python3 docs/v0.1.0/contracts/join.py --self-test
   ```

   Expected: a synthetic version bump without a converter is rejected. Observed:

   ```text
   PASS self-test: version bump without a converter rejected (mir: version 3 changed the contract but has no converter from 1 to 2 (bump needs a converter))
   exit=0
   ```

## Negative and conversion controls proved

- Every JSON contract rejects a bumped version (`E_CONTRACT_VERSION`), wrong contract id (`E_CONTRACT_ID`), wrong encoding (`E_CONTRACT_ENCODING`) and non-canonical JSON bytes (`E_CONTRACT_NONCANONICAL`). Every binary contract rejects bad magic (`E_CONTRACT_ID`), bumped version (`E_CONTRACT_VERSION`), truncated length (`E_CONTRACT_TRUNCATED`) and flipped checksum byte (`E_CONTRACT_CHECKSUM`).
- Contract-specific wire controls (all rejected): MIR dangling local/block and type mismatch (`E_MIR_LOCAL`, `E_MIR_BLOCK`, `E_MIR_TYPE`); effect provider miss, non-canonical duplicate atom, target mismatch (`E_EFFECT_UNHANDLED`, `E_EFFECT_NONCANONICAL`, `E_EFFECT_PROVIDER_TARGET`); trait hash tamper, unresolved query, unnormalized parameter (`E_TRAIT_ID`, `E_TRAIT_UNRESOLVED`, `E_TRAIT_STRUCTURE`); reflection wrong kind, fuel exceeded, unknown type (`E_REFLECT_KIND`, `E_REFLECT_FUEL`, `E_REFLECT_UNKNOWN_TYPE`); kernel read-only store, duplicate slot, type mismatch, oversized workgroup (`E_KERNEL_BINDING_ACCESS`, `E_KERNEL_BINDING_DUP`, `E_KERNEL_TYPE`, `E_KERNEL_WORKGROUP`); task channel mutation, state violation, capacity overrun (`E_TASK_CHANNEL`, `E_TASK_STATE`, `E_TASK_CAPACITY`); diagnostics out-of-bounds span, bad code, missing file, label order (`E_DIAG_SPAN`, `E_DIAG_CODE`, `E_DIAG_FILE`, `E_DIAG_NONCANONICAL`); package trusted/capability denial, missing child, cycle (`E_PACKAGE_TRUSTED`, `E_PACKAGE_CAPABILITY`, `E_PACKAGE_UNKNOWN`, `E_PACKAGE_CYCLE`); host unknown op, malformed request (`E_HOST_UNKNOWN_OP`, `E_HOST_STRUCTURE`); query tampered hash, invalidation, cache hit, hover, diagnostics (`E_QUERY_HASH`, `E_QUERY_INVALIDATION`, `E_QUERY_CACHE`, `E_QUERY_DIAGNOSTICS`).
- Scenario/input controls reject malformed source inputs (`E_MIR_LOWER`, `E_EFFECT_UNKNOWN_CALL`, `E_TRAIT_COHERENCE`, `E_REFLECT_STRUCTURE`, `E_RECORD_SEQUENCE`, `E_SNAPSHOT_CANONICAL`, `E_KERNEL_LOWER`, `E_TASK_STRUCTURE`, `E_DIAG_NEEDLE`, `E_PACKAGE_GRANT`, `E_HOST_INPUT`, `E_QUERY_UNKNOWN_DEF`, and others).
- Conversion fixtures: MIR 1 → 2 via `convert_v1_to_v2.py` decodes to the expected value 42; record 1 → 2 via `convert_v1_to_v2.py` produces bytes identical to Side A's `SLMREC02` wire and decodes to the same run/events. Converting a non-source version fails with `E_CONTRACT_VERSION` (implemented in both converters).
- Handshake verify controls: response id mismatch (`E_HOST_RESPONSE_MISMATCH`), denied request answered as ok (`E_HOST_DENIED_ACCEPTED`), malformed clock value (`E_HOST_RESPONSE_MISMATCH`).

## Scorecard rows and engines

- Selected review gates for H02 are **A01 (Correctness)** and **A03 (Language conformance)**. H02 adds no language feature and changes no compiler, runtime or test expectation; A03's accepted/rejected program corpus is untouched. For A01, every contract has a literal expected answer, deterministic canonical ordering and named diagnostic/error codes, with positive and negative controls proving malformed, non-canonical and version-mismatched input is rejected rather than silently accepted.
- **Engines reachable by this change: none.** Only files under `docs/v0.1.0/contracts/` and this evidence file changed; no VM, JIT, native, Wasm or GPU code or shipped program is touched, so no engine comparison applies. The proof is the twelve cross-language wire joins above.

## Cost

- 79 files under `docs/v0.1.0/contracts/`: 411,060 bytes (584 KiB allocated), 842 Markdown lines, 3,202 Python lines, 2,822 JavaScript lines.
- Full join proof: 24.53 s wall clock on the machine above (12 positive joins + 122 negative controls + 2 converter runs). Each contract pair is ~2–3 s, dominated by Node process start.
- No Cargo build, binary growth, RSS measurement or timing-gate comparison applies because no Rust/C code or shipped artifact changed.

## What is still not true / remaining checks

- **Separate-author check:** the two sides of every contract were written independently in different languages and processes with no shared code or imports (Python A vs Node.js B), and each contract's wire types come only from its `README.md`/`schema.json`. Literal authorship by two different agents could not be arranged inside one builder session with subagents disabled (the dispatch forbids spawning subagents). The independent reviewer should satisfy that check by writing a fresh side from one contract's `README.md` + `schema.json` and running `join.py --only <dir> --replace-b <path>` (or `--replace-a`) once.
- **Tiny stubs, by design:** each side is a tiny stub, not a finished compiler/runtime. Documented limits: MIR evaluator interprets only a linear entry block of constant/copy/binary statements; kernel backend stub supports `stage:"compute"` only with scalar elementwise templates; diagnostics v1 labels are single-line spans (multi-line labels are deferred to a future version); task stub fixture covers spawn/admit/park/wake/channel/trap/scope_exit (cancel/chan_close are implemented in the side but not in the positive fixture); host stub uses virtual files/env/clipboard and no real OS; query engine hashes definition strings rather than parsing Slime or using `slime-db`; package resolver models dependency grants, not full `slime.toml` TOML parsing or lockfiles.
- **No full gate:** `bash tools/ci.sh`, Cargo workspace tests, clippy and `check_docs_codeblocks.sh` were not run because this order owns only `docs/v0.1.0/contracts/` and changes no Rust, C or runtime source; `check_docs_codeblocks.sh` scans `skills/slime/SKILL.md` and `docs/spec/*.md` only. The relevant gate for this order is `python3 docs/v0.1.0/contracts/join.py` (exit 0 above).
- **Future contract changes:** any future change to a contract's types, order or encoding must bump `version` and add a registered `convert_vN_to_vN+1.py`; `join.py` refuses a version above 1 without a contiguous converter chain (proved by `--self-test`).
