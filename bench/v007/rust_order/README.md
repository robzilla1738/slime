# Native Rust W5 Order Service Reference

Zero-crate standalone Rust implementation (`std` + system `libsqlite3`) matching `bench/v007/w5/contract.json` and `apps/order_service/slime_native/` for apples-to-apples paired benchmarking.

## Architecture

- One nonblocking `poll()` HTTP/1.0+1.1 thread (`max_connections=128`, `4 KiB` header cap, `16 KiB` body cap, `256` keep-alive requests/conn, `30s` conn lifetime, `2s` deadline).
- Bounded job pool (`capacity=64` admitted jobs) feeding one serialized SQLite WAL + `synchronous=FULL` writer thread over `std::sync::mpsc::sync_channel`.
- Group commit with per-job `SAVEPOINT job` isolation in normal mode (`--fault none`).
- Self-pipe (`UnixStream::pair`) wakeup from writer to event loop and async-signal-safe shutdown wakeup on `SIGINT`/`SIGTERM`.
- `--fault` supports `none`, `pause`, `uncommitted`, `lost`, `full`, and `split` (negative control).

## Build and Verify

```sh
bash bench/v007/rust_order/build.sh
node bench/v007/w5/harness.mjs \
  --server-cmd "target/rust_order/rust_order --db {db} --port {port} --fault {fault} --capacity 64 --max-connections 128 --timeout-ms 2000" \
  --mode full
```
