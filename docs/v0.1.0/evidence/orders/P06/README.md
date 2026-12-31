# P06 · Blood module migration

[Brief](../../../work/P06.md) · [Guide](../../../../book/from-blood.md) · [Implementation](https://github.com/robzilla1738/slime/commit/044a6dbf81e7579e13a6907d2b7247fa64d024c8)

The proof started at `1cd09810`, service boundaries at `df691921`, and tooling at `044a6dbf` on `6788a5b2`. On macOS 27.3.1 arm64 the toolchains were Python 3.15.3, Rust 1.100.1, Homebrew Clang 23.1.8 and [Blood v0.0.22](https://github.com/anomalyco/blood/releases/tag/v0.0.22). The Slime executable SHA-256 was `347415042b7e2e1c8460ee33fe7b438d1887cb0da97e13714562bcd1fb5ec4b6`. No install, new package dependency or global configuration is needed.

## Reproduce

Use an empty worktree build directory and the repository's LLVM 23 environment. The archive hash comes from the original comparator record and matches the GitHub release asset. The tool checks the extracted executable against the lock before use on this host.

```sh
mkdir -p target/p06/oracle
gh api -H 'Accept: application/octet-stream' repos/anomalyco/blood/releases/assets/932567815 > target/p06/blood-0.0.22-macos-arm64.tar.gz
echo 'c25990eff1787df0a1be04a66173f5f46c32d0c9c90766ec3b28a70d6f17d5c4  target/p06/blood-0.0.22-macos-arm64.tar.gz' | shasum -a 256 -c -
tar -xzf target/p06/blood-0.0.22-macos-arm64.tar.gz -C target/p06/oracle blood std-store share
echo 'ebe937efe9b4639d2767c8978a81a69ca41f9a3b7ffab14624a953df24d551c4  target/p06/oracle/blood' | shasum -a 256 -c -
env CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo build --offline --locked -p slime-cli --bin slime
python3 -B tools/blood/tests/test_migration.py
/usr/bin/time -l python3 -B tools/blood/migrate.py replay --slime target/debug/slime --blood target/p06/oracle/blood
python3 -B tools/blood/migrate.py inspect bench/v03/blood/w4_order_policy/main.blood --port bench/v03/slime/w4_order_policy.slime
```

## Results

Prior to implementation three inventory tests failed because there was no tool. The newer local Blood 0.0.27 rejects the borrowed SoA views in W2 and W3. The pinned original compiles all three unchanged. Six inspector and pin tests passed. An incorrect compiler identity fails before a package is loaded. The runner builds a fresh database, compiles the actual generated headers and checks foreign traps in a separate executable per pair. A call uses a direct native ABI without per-request serialization or process creation.

| Program | Paired cases | Source → port functions | Unchanged | Source lines removed / added | Original archive / port object bytes | Replay wall ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| W2 stable filter | 360 | 27 → 14 | 0 | 465 / 225 | 496680 / 13904 | 65.13 |
| W3 particles | 96 | 21 → 11 | 0 | 370 / 143 | 490168 / 6408 | 55.23 |
| W4 order policy | 102 | 12 → 9 | 0 | 254 / 310 | 459648 / 10168 | 44.01 |
| Bounded quote service | 6567 | 3 → 2 | 0 | 30 / 62 | 448120 / 1496 | 78.39 |

The original archive includes runtime code and the Slime number is an object. These are separate costs, unsuitable for a relative size claim. Wall times include paired process startup and both implementations. The complete command took 5.46 s and reported 387,891,200 bytes maximum resident size. The JSON captures hashes for each original, port and harness. No performance claim follows from this run.

The W2 and W3 native checks cover three storage implementations each. W4 checks 24 seeded batches and 78 parser inputs across snapshot lengths including invalid fields, CRLF, integer bounds and overflow. The batch test independently computes status and every price, all cancellation and invalid positions through 65 orders, untouched tails and admission limits. An additional case checks quantities 10,000 and 10,001. The ownership property passed. The joined worker returned 625. The original three ports match **0 of 60** function signatures and bodies unchanged after tokenization. [Z02](../../../work/Z02.md) retains the 85% translation target.

## Manual decisions and remaining proof

Independent review returned the inventory at `dfa39b5b`. The W1 source has a braced error set after a braced capability set. Changing the broken-pipe policy incorrectly reported eight unchanged functions. Reviewer control `c49c0b79` now counts seven, as required. The reviewer also checked all 4,225 combinations of the first invalid order and the cancellation index for full batches. Use the service build directory from a successful replay as `SERVICE`.

```sh
python3 -B -m unittest discover -s tools/blood/tests
clang -std=c11 -Wall -Wextra -Werror -I "$SERVICE" tools/blood/tests/review_orders.c "$SERVICE/original.a" "$SERVICE/liborders.o" -lm -lpthread -ldl -o "$SERVICE/review-orders"
"$SERVICE/review-orders"
```

Retain W2 stable order and W3 exact checksums through Slime tables. Map W4 spans and accumulator flags field by field. The host retains separate input and output buffers. Use the native boundary because both compilers emit validated headers for these pairs. The quote port consumes linear tickets, makes cancellation precede validation, maps typed failures to stable status values, and keeps clocks outside the pure kernel. The original package and Slime manifest use no third-party dependencies. Resumable handlers require explicit migration review. The inspector does not translate or certify source. No live service was switched.

This is focused implementation evidence. Independent review and release-wide A01, A02, A03, A15, A16, A19, A21, A24, A25, A26 and A42 qualification remain separate. Other operating systems, all-engine matrices, hardware trials and public package translations are unverified.
