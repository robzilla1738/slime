# Reproducible Paired Rust vs Slime Benchmarks (v0.0.7)

Three zero-dependency runners implementing the `docs/v0.0.7-roadmap.md` scorecard and W5 protocols:

1. **`run_shop_paired.py`** — Interleaved paired Shop comparison (`slime_shop`, `rust_shop`, optional `python_ref`):
   - Cold & single-line-edit warm builds (in isolated temp copies)
   - Footprint (`raw`, `stripped`, `gzip-9`, SHA-256, `otool -L` / `ldd`)
   - Cold launch -> first durable WAL+FULL commit (default `100` pairs)
   - Warm durable commit & warm retry (default `1,000` pairs)
   - Concurrent `1, 4, 16, 32` client throughput, p50/p95/p99, peak RSS, FDs (retrying committed orders 1..10 on `OPENING_STOCK=10`)
   - Paired differences + deterministic 95% Student-t and bootstrap CIs

2. **`run_w5_paired.mjs`** — Exact Roadmap W5 protocol (`1, 4, 16, 32` clients × `5 × 30s` steady-state after `5s` warmup), interleaved across `slime_native`, `rust_native`, `node_slime_wasm`, and `node_rust_wasm`:
   - Full DB integrity & SHA-256 payload verification after every cell
   - `unexpected_errors == 0`, `p99 <= 100 ms`, peak RSS, FDs, artifact inventories
   - Paired differences + 95% Student-t and bootstrap CIs across matched trials
   - Use `--quick` for a fast smoke run (`1 × 2s` at `1, 4` clients)

3. **`run_endurance_2h.mjs`** — Full 2-hour (`--duration-sec 7200`, `--warmup-sec 60`) sustained mixed-load endurance test on `slime_order` (with optional periodic `slime_shop` durable checks):
   - Repeated overload bursts (`429`/`503`/`504`), abrupt client disconnects, and `/health` recovery checks
   - 10s sampling of active connections, OS threads, open FDs, resident/peak RSS, DB/WAL/SHM disk bytes (separate from memory), throughput, p50/p95/p99, and errors
   - Streaming `--jsonl` log plus final window comparison (`< 10%` retained RSS growth, zero net live FD/thread/connection leaks, full DB invariant & sampled receipt verification)
   - Note: unpaced 16-client traffic on fast hardware can write ~25–30 GiB over 2 hours; set `TMPDIR` to a roomy volume.
   - Note on `run_shop_paired.py`: `slime_shop` logs JSON events to `stderr` (drained by the runner to avoid 64 KiB pipe deadlock) and holds a persistent SQLite connection; the existing `bench/v007/rust_shop/` opens/closes SQLite per request and logs errors only. Both differences are disclosed in the report metadata.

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
