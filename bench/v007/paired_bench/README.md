# Reproducible Paired Rust vs Slime Benchmarks (v0.0.7)

Three zero-dependency runners implementing the `docs/v0.0.7-roadmap.md` scorecard and W5 protocols:

1. **`run_shop_paired.py`** — Interleaved paired Shop comparison (`slime_shop`, `rust_shop`, optional `python_ref`):
   - Cold & single-line-edit warm builds (in isolated temp copies)
   - Footprint (`raw`, `stripped`, `gzip-9`, SHA-256, `otool -L` / `ldd`)
   - Cold launch -> first durable WAL+FULL commit (default `100` pairs)
   - Warm durable commit & warm retry (default `1,000` pairs)
   - Concurrent `1, 4, 16, 32` client throughput, p50/p95/p99, peak RSS, FDs (`concurrent_receipt_retries` on committed orders 1..10 of `OPENING_STOCK=10`, explicitly separate from `fresh_durable_commits_summary`; defaults to `--trials 5 --conc-warmup-s 5 --conc-duration-s 30` and persistent `--out target/v007-paired/shop_paired.json`)
   - Paired differences + deterministic 95% Student-t and bootstrap CIs
   - Architecture disclosure & binary `artifacts_sha256` recorded in JSON (`slime_shop`: serial accept loop; `rust_shop`: thread per admitted connection up to 64; both hold a persistent WAL+`synchronous=FULL` SQLite connection)

2. **`run_w5_paired.mjs`** — Exact Roadmap W5 protocol (`1, 4, 16, 32` clients × `5 × 30s` steady-state after `5s` warmup), interleaved across `slime_native`, `rust_native`, `node_slime_wasm`, and `node_rust_wasm`:
   - Full DB integrity & SHA-256 payload verification after every cell
   - `unexpected_errors == 0`, `p99 <= 100 ms`, peak RSS, FDs, artifact inventories, top-level `artifacts_sha256`, persistent `--out target/v007-paired/w5_paired.json`
   - Paired differences + 95% Student-t and bootstrap CIs across matched trials
   - Use `--quick` for a fast smoke run (`1 × 2s` at `1, 4` clients)

3. **`run_endurance_2h.mjs`** — Full 2-hour (`--duration-sec 7200`, `--warmup-sec 60`) sustained mixed-load endurance test on `slime_order` (with optional periodic `slime_shop` durable checks):
   - Repeated synchronized overload bursts (`429 queue_full`), SQLite writer locks (`503 storage_unavailable`), abrupt client disconnects, and `/health` + durable `POST /import` recovery checks
   - 10s sampling of active connections, OS threads, open FDs, resident/peak RSS, DB/WAL/SHM disk bytes (separate from memory), throughput, p50/p95/p99, and errors; missing/null telemetry returns `verdict: "inconclusive"` (never passes)
   - Uniform Algorithm R reservoir sampling (`20,000` receipts) with per-window coverage checks; requires observed `429 > 0`, `503 > 0`, `disconnect_probes > 0`, `recovery_checks_passed > 0 && recovery_checks_failed == 0`, and non-zero sampled receipts across every measured window
   - Streaming persistent `--jsonl` and `--out` (defaulting to `target/v007-endurance/` outside the auto-cleaned temp workdir) plus `artifacts_sha256`
   - Negative self-test: `node bench/v007/paired_bench/test_endurance_negatives.mjs`
   - Note: unpaced 16-client traffic on fast hardware can write ~25–30 GiB over 2 hours; set `TMPDIR` to a roomy volume.

## Example Commands

```sh
# Shop paired (full)
python3 -B bench/v007/paired_bench/run_shop_paired.py \
  --slime-bin target/shop_native/slime_shop \
  --rust-bin target/rust_shop/rust_shop \
  --slime-compiler target/release/slime \
  --out target/paired/shop_paired.json

# W5 paired (full Roadmap 5x30s)
node bench/v007/paired_bench/run_w5_paired.mjs \
  --slime-bin apps/order_service/slime_native/out/slime_order \
  --rust-bin target/rust_order/rust_order \
  --slime-wasm target/w5/importer/slime_importer.wasm \
  --rust-wasm target/w5/importer/rust_importer.wasm \
  --out target/paired/w5_paired.json

# 2-hour endurance test
node bench/v007/paired_bench/run_endurance_2h.mjs \
  --slime-order apps/order_service/slime_native/out/slime_order \
  --slime-shop target/shop_native/slime_shop \
  --jsonl target/paired/endurance_2h.jsonl \
  --out target/paired/endurance_2h.json
```
