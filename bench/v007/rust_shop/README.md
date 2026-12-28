# Standalone Native Rust Shop Reference

Independent Rust comparator for Slime Shop v0.0.7 using only `std` and system `libsqlite3` (zero external crates, offline build).

## Build

```sh
bash bench/v007/rust_shop/build.sh target/rust_shop
```

## Verify and Benchmark

```sh
python3 -B bench/v007/shop/verify.py \
  --server-cmd "target/rust_shop/rust_shop --db {db} --port {port} --timeout {timeout} --stop {stop} --recovery-stop {recovery_stop}" \
  --mode full

python3 -B bench/v007/shop/scorecard.py \
  --server-cmd "target/rust_shop/rust_shop --db {db} --port {port} --timeout {timeout} --stop {stop} --recovery-stop {recovery_stop}" \
  --inventory target/rust_shop/rust_shop \
  --launches 100 --warm-requests 1000 \
  --out bench/v007/shop/scorecard_rust_ref.json
```

Implements the exact Shop contract: WAL + `synchronous=FULL`, 4 KiB body limit, 3 s deadline, strict UTF-8 JSON decoding rejecting duplicate keys/bad types, idempotent single-transaction receipts, 409 conflicts, 499 half-close rollback, 504 deadline rollback, bounded worker concurrency (64), graceful `SIGINT`/`SIGTERM` drain, and all five `--stop` barriers plus `--recovery-stop recovery_before_commit`.
