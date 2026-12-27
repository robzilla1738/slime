# Slime Shop

Start with 10 units of SKU 101 at 1,500 cents each. A buys three, the server dies after commit and B buys two after restart. A retries. The expected balance is five available, zero reserved and 7,500 cents paid. A gets the **original** receipt with seven units left. The current balance stays at five.

## Reproduce from the repository root

Use a current Slime compiler with native LLVM support, a C linker and Python 3.10+ with SQLite. The integration tests bind to loopback on ephemeral ports. The commands below use fish syntax.

```fish
cargo build --locked -p slime-cli --release
target/release/slime test apps/slime_shop --locked --offline
bash apps/slime_shop/build.sh target/shop
python3 -B apps/slime_shop/verify_recovery.py target/shop/shop.so
python3 -B apps/slime_shop/verify_retry.py target/release/slime
python3 -B apps/slime_shop/measure.py target/shop/shop.so
```

To run an interactive session, start the server, then submit the request from a second shell. Restarting with the same database preserves receipts.

```fish
python3 -B apps/slime_shop/host.py target/shop/shop.so target/shop/demo.db --port 8083
curl --json '{"id":1,"sku":101,"qty":3}' http://127.0.0.1:8083/checkout
```

The successful response is HTTP 201 with the following body.

```json
{"order":{"id":1,"sku":101,"qty":3},"amount":4500,"balance":{"stock":7,"reserved":0,"ledger":4500}}
```

## Contract and host boundary

- [Slime](src/lib.slime) routes `POST /checkout`, decodes the strict JSON object with `std.serde`, validates the order, reserves inventory, commits or cancels linear transaction tokens and serializes the nested receipt or error. The [catalog](catalog/src/lib.slime) sets opening stock and price. The [payment simulation](payments/src/lib.slime) checks overflow and chooses a fresh charge, replay or conflict. It never contacts an external processor.
- The required fields are unsigned 32-bit integers. ID and quantity must be positive. A stored ID with the same SKU and quantity returns HTTP 201 and the exact stored bytes even after later orders. Whitespace and field order do not change identity. Changing either field conflicts with HTTP 409. Unknown SKU or insufficient stock also returns 409. Malformed input returns 400. Rejections do not consume IDs.
- [Python](host.py) owns loopback sockets, HTTP framing, a 4 KiB body limit, UTF-8 transport validation, time and connection state. The demo uses HTTP without TLS or authentication. Keep it on loopback. A deployment would need external TLS termination and access control. The native adapter uses the C signatures generated in `slime_shop.h`. Python sends headers and the response bytes Slime produced.
- SQLite runs in WAL mode with `synchronous=FULL`. A request starts `BEGIN IMMEDIATE` before reading the prior receipt and balance. Slime returns an internal replay code 200 to send the original 201 response. A fresh 201 inserts the ID, decoded payload identity and response blob, updates stock, reservations and ledger, then commits once before sending bytes. Concurrent writers serialize at the database. Receipts have **no expiry** for the lifetime of that database. With no replenishment and positive quantities, at most ten orders can commit.
- The default deadline is three seconds from connection handling. Slime checks deadline and observed disconnect after acquiring the transaction and immediately before committing. An observed input half-close counts as cancellation and yields 499. An expired deadline yields 504. Either rolls the write set back. After commit starts a lost reply is ambiguous to the client. Retry with the same ID. The service demonstrates process recovery, with no physical power-loss or external payment guarantee.
- The allocation-free v0.5 `Shop` and `handle_checkout` retain their original layout, public fields and immediate duplicate rejection. [The C compatibility test](tests/v05_caller.c) runs during the native build. For full in-memory history, use `ReceiptBook.checkout`. It wraps the same linear checkout, records successful purchases in a map and replays the stored price. The HTTP service keeps this history in SQLite instead. The new `shop_*` symbols are additive.

## Verification

[Recovery](verify_recovery.py) starts fresh OS processes on real databases. It kills the process before and after transaction start, after the receipt insert, after the balance update and after commit before a response. A separate model computes balances from committed quantities. It checks SQLite integrity, every receipt row, exact JSON bytes and every committed prefix after restart. The suite also races 48 submissions in three waves, checks malformed and conflicting payloads, then interrupts pending transactions by half-close and deadline. Its printed directory retains the databases.

[Retry mutation](verify_retry.py) stages a private dependency edit outside the working tree. A warm `slime test --plan --json --no-record` identifies the changed helper and executes the affected test. The script records the scalar failure, repairs the package and runs `prove` and `keep` with an independent expectation of 200. It runs the emitted test alone against the crashing source, a wrong nontrapping charge and the repair. The CLI regression covers the decision function. The independent process test covers persistence and transport.

## Local timing

[One macOS arm64 run](results/macos-arm64.json) used Python 3.15.3 and SQLite 3.55.0. Every sample includes a new TCP connection, a new database connection, strict Slime decoding and checked response bytes. Ten fresh databases each received ten one-unit purchases followed by ten retries. The launch sample includes worker startup, database initialization and the first durable purchase. File and OS caches were left intact. Warm replay reads the saved receipt without a write. No cross-language performance conclusion follows from these numbers.

| Path | Samples | Median | p95 |
| --- | ---: | ---: | ---: |
| Launch and first commit | 10 | 58.634 ms | 66.008 ms |
| Warm durable purchase | 90 | 2.360 ms | 4.077 ms |
| Warm receipt replay | 100 | 0.933 ms | 1.866 ms |

## Standalone native checkout diagnostics

The [native HTTP server](server/main.slime) prepares its four checkout
statements once per SQLite connection. Every checkout rebinds all arguments
and checks each bind before executing. Both native HTTP and TLS require
one inserted receipt and one updated balance before committing. A trigger
that skips either write causes a rollback. WAL, synchronous FULL and the
existing kill barriers remain in force.

```fish
target/release/slime build apps/slime_shop/server/main.slime --backend native --release -o target/shop-http
target/release/slime build apps/slime_shop/server/main_tls.slime --backend native --release -o target/shop-tls
python3 -B apps/slime_shop/tests/checkout_reuse.py target/shop-http/main
python3 -B apps/slime_shop/tests/checkout_reuse.py target/shop-tls/main_tls --tls
python3 -B apps/slime_shop/tests/checkout_phases.py --slime target/release/slime
```

The [rollback check](tests/checkout_reuse.py) changes the schema on a
second connection, forces ignored writes and a database error, then
checks replay, conflicts, a subsequent purchase and the reopened ledger.
The TLS mode uses OpenSSL for a temporary local certificate.

The [phase probe](tests/checkout_phases.py) adds clocks to a private build
and reports timing after the response. It verifies 15 fresh databases
with 10 purchases each, retaining every sample in `phases.json`. The warm
summary excludes the first request on each database. Client and server
intervals overlap. Compare their distributions separately. The official
[scorecard](../../bench/v007/shop/scorecard.py) still determines the gate.
