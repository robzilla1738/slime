# Slime Shop v0.0.7 Reference & Black-Box Harness

Frozen Merge 1 harness separating **process launch** from **black-box HTTP/TCP and SQLite state assertions**, so the exact same suite drives both the Python reference (`apps/slime_shop/host.py`) and any standalone native Slime Shop binary.

## Files

- `manifest.json` — pinned starting commit, host profile, tool versions, limits, seeds, and SHA-256 digests of immutable fixtures.
- `baseline.json` — recorded output of the Merge 1 baseline commands on the starting checkout (including pre-existing failures).
- `model.py` — independent `LedgerModel` (derives balances solely from committed orders) and `inspect_db()` SQLite verifier.
- `http_client.py` — raw TCP HTTP/1.1 client supporting exact byte reads, 1-byte / header-split fragmentation, `SHUT_WR` half-close (499), timeouts (504), and concurrent submissions.
- `launcher.py` — `ServerSpec` command-template launcher and stdout barrier controller.
- `python_ref_server.py` — thin wrapper around unchanged `apps/slime_shop/host.py` implementing `--stop` and `--recovery-stop`.
- `mutants.py` — negative-control servers (`duplicate_charge` and `receipt_without_debit`) that emit byte-identical 201 receipts while corrupting SQLite state.
- `verify.py` — full black-box harness (5 kill boundaries, crash-during-recovery, 48 concurrent clients, fragmentation, validation, 499/504, negative controls).
- `scorecard.py` — bounded measurement driver (100+ cold launches, 1,000+ warm commits and retries, peak process-tree RSS at 32 clients, raw/stripped/compressed bytes and linked library inventory).

## Usage

Run against the Python reference:

```sh
python3 -B bench/v007/shop/verify.py --library target/shop/shop.so --also-controls
python3 -B bench/v007/shop/scorecard.py --library target/shop/shop.so --launches 100 --warm-requests 1000
```

Run negative controls alone:

```sh
python3 -B bench/v007/shop/verify.py --library target/shop/shop.so --mode controls
```

Run against a standalone native Slime Shop binary:

```sh
python3 -B bench/v007/shop/verify.py --server-cmd "/path/to/slime-shop --db {db} --port {port} --timeout {timeout} --stop {stop} --recovery-stop {recovery_stop}"
python3 -B bench/v007/shop/scorecard.py --server-cmd "/path/to/slime-shop --db {db} --port {port} --timeout {timeout} --stop {stop} --recovery-stop {recovery_stop}" --inventory /path/to/slime-shop
```

## Server Launch Adapter Contract

The launcher substitutes `{db}`, `{port}`, `{timeout}`, `{stop}`, `{recovery_stop}` in argv and also passes `SLIME_SHOP_DB`, `SLIME_SHOP_PORT`, `SLIME_SHOP_TIMEOUT`, `SLIME_SHOP_STOP`, `SLIME_SHOP_RECOVERY_STOP` in the environment.

Stdout protocol:
- When `recovery_stop != "none"`, print `recovery_before_commit` on stdout and block reading a line from stdin before completing recovery init/commit (the controller SIGKILLs here).
- Once bound, print the listening TCP port (integer line or `{"port": N}` JSON line) on stdout.
- When `stop != "none"`, print the exact barrier name (`before_begin`, `after_begin`, `after_receipt`, `before_commit`, `after_commit`) when reached and block reading a line from stdin until released or SIGKILLed.

Use `--mode protocol` only for early servers that do not yet implement kill-barrier hooks; `--mode full` (default) enforces every barrier and never silently skips one.
