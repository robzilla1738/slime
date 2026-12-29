# Slime v0.1.0 shared interfaces (H02)

Twelve short contracts written before the stage 2 splits and language work build on them. Each contract has:

- `README.md` — the short contract: types, invariants, example and the tiny stub.
- `schema.json` — JSON Schema 2020-12 for the contract's types (top-level wire envelope, plus `$defs.result` for Side B's result where it is not the envelope).
- `example.json` — canonical input, expected result, negative controls and (where relevant) conversion fixture.
- `sides/a.py` and `sides/b.mjs` — two independently built halves: a Python producer and a Node.js consumer that share no code.
- `contract.json` — identity, version, encoding, sides and converter registry.
- optional `convert_vN_to_vN+1.py` and `fixture.vN.*` — the converter required when a version changes.

The shared wire format, version rule and two-side protocol are in [VERSIONING.md](VERSIONING.md). Changes to a contract require a version bump and a converter; `join.py` enforces that rule.

## The twelve contracts

| Directory | Interface | Contract ID | Version | Encoding | Side A (producer) | Side B (consumer) | Unblocks |
| --- | --- | --- | ---: | --- | --- | --- | --- |
| `01-mir-2` | MIR 2 | `slime.mir` | 2 | canonical JSON | tiny lowerer (`lowerer`) | MIR verifier/evaluator (`verifier`) | H09, V01 |
| `02-effect-rows` | Effect rows and providers | `slime.effects` | 1 | canonical JSON | effect row builder (`checker`) | provider resolver (`resolver`) | H08, L01, L06 |
| `03-trait-identity` | Trait identity | `slime.traits` | 1 | canonical JSON | canonical trait/impl declarer (`declarer`) | coherence + use-site resolver (`resolver`) | H08, L04 |
| `04-comptime-reflection` | Compile-time reflection | `slime.reflect` | 1 | canonical JSON | descriptor emitter (`emitter`) | comptime query evaluator (`evaluator`) | H08, L08 |
| `05-record-format-2` | Record format 2 | `slime.record` | 2 | binary `SLMREC02` | recorder (`recorder`) | replayer (`replayer`) | S01, T02, W01 |
| `06-snapshot-format` | Snapshot format | `slime.snapshot` | 1 | binary `SLMSNP01` | snapshot writer (`writer`) | snapshot restorer (`restorer`) | W01, T01 |
| `07-kernel-ir` | Kernel IR | `slime.kernel` | 1 | canonical JSON | kernel lowerer (`lowerer`) | GPU backend (`backend`) | G01, M01, V01 |
| `08-task-runtime` | Task runtime | `slime.tasks` | 1 | canonical JSON | runtime trace emitter (`emitter`) | reference state machine (`machine`) | S01, H11 |
| `09-diagnostics` | Diagnostics | `slime.diagnostics` | 1 | canonical JSON | diagnostic builder (`builder`) | validator + renderer (`renderer`) | H08, H13 |
| `10-package-grants` | Package manifest and grants | `slime.package` | 1 | canonical JSON | manifest resolver (`resolver`) | grant enforcer (`enforcer`) | L01, P01, P02 |
| `11-platform-host` | Platform host | `slime.host` | 1 | canonical JSON | requester + verifier (`client`) | host responder (`host`) | H14, X03, X08 |
| `12-compiler-queries` | Compiler queries | `slime.queries` | 1 | canonical JSON | query engine (`engine`) | consumer/LSP (`consumer`) | H13, B01 |

`05-record-format-2` and `06-snapshot-format` carry their payloads in the common binary frame from [VERSIONING.md](VERSIONING.md); all other contracts carry the logical envelope as canonical JSON.

## Run the join proof

Requires Python 3.9+ and Node.js. No packages are installed.

```sh
python3 docs/v0.1.0/contracts/join.py
python3 docs/v0.1.0/contracts/join.py --only 01-mir-2
python3 docs/v0.1.0/contracts/join.py --self-test
python3 docs/v0.1.0/contracts/join.py --json
```

`join.py` runs each pair **once**: Side A on the fixture input, Side B on those exact bytes. A contract passes only if the first join produces the expected result, the wire validates against `schema.json`, and every negative control is rejected with its named code. It also checks that every version above 1 has a contiguous converter chain registered in `contract.json` and runs the conversion fixture. `--replace-a` / `--replace-b` let an independent reviewer drop in a freshly written side for one contract.

## Type conventions used by the twelve schemas

- Identifiers in payloads are stable strings or dense integers as each contract specifies; no source-file paths, local absolute paths or timestamps appear in any wire message.
- Byte offsets and spans are UTF-8 byte offsets, half-open `[start, end)`.
- Hashes are lowercase SHA-256 hex strings unless a contract names another checksum.
- Bit-exact floats use `0x` + 8 or 16 lowercase hex digits (`f32` or `f64`) so no decimal conversion can alter a bit.
- Lists that are sets in the contract are sorted canonical lists; a receiver rejects an unsorted or duplicated list with the contract's non-canonical error code.
- Unknown enum tags, unknown top-level fields and unknown nested fields are rejected; new tags require a version bump.

## Status

Contract versions: MIR 2 and record format 2 start at version 2 with a checked v1 converter; the other ten start at version 1. All twelve pairs join with both sides built independently, and every contract has passing and failing controls. The concrete evidence, commands and remaining limits are in `docs/v0.1.0/evidence/orders/H02/README.md`.
