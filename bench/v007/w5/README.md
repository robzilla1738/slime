# W5 Order Service v0.0.7 Black-Box Harness

Frozen W5 contract, protocol harness, split-transaction mutation control, and interleaved paired benchmark runner separating server launch from assertions.

## Files

- `contract.json` — frozen W5 limits (128 connections, 64 admitted jobs, 1 writer, 4 KiB headers, 16 KiB body, 256 rows, 2s deadline, WAL+FULL), benchmark ladder, and SHA-256 digests of immutable reference files.
- `launcher.mjs` — process launcher supporting both the Node reference (`apps/order_service/main.mjs`, with `apps/order_service/test/faults.mjs` for fault boundaries) and any standalone native Order Service binary via `--server-cmd`.
- `harness.mjs` — black-box protocol suite, independent model check (`apps/order_service/test/model.mjs`), SQLite conservation/integrity inspector, overload (`429`/`503`) and deadline (`504`) checks, A/B lost-reply SIGKILL recovery (7-cent receipt / 18 total), pre-COMMIT SIGKILL rollback, and split-transaction negative control.
- `bench.mjs` — interleaved paired benchmark driver (`smoke`, `pilot`, or `full` profile) comparing any reference/candidate pair with identical pooled HTTP clients, DB verification, and external process-tree RSS polling.

## Usage

```sh
node bench/v007/w5/harness.mjs --wasm target/w5/importer/slime_importer.wasm --also-controls
node bench/v007/w5/harness.mjs --wasm target/w5/importer/slime_importer.wasm --mode controls
node bench/v007/w5/harness.mjs --server-cmd "/path/to/slime-order --db {db} --port {port} --fault {fault}" --mode protocol
node bench/v007/w5/bench.mjs --ref-wasm target/w5/importer/slime_importer.wasm --cand-wasm target/w5/importer/rust_importer.wasm --profile pilot --out pilot.jsonl
```

## Adapter Contract

`--server-cmd` substitutes `{db}`, `{port}`, `{wasm}`, `{fault}` and passes `SLIME_W5_DB`, `SLIME_W5_PORT`, `SLIME_W5_WASM`, `SLIME_W5_FAULT`.
- Once bound, stdout must emit `{"port": <int>}` (or `<int>`).
- For `--mode full` fault tests, `fault` is `none`, `full` (SQLITE_FULL), `pause` (pause at `BEGIN IMMEDIATE`), `uncommitted` (pause before `COMMIT`), or `lost` (pause immediately after `COMMIT`). Paused servers write `<db>.paused` and wait until `<db>.resume` exists (or SIGKILL).
