# Dispatch

Find a pickup point, reserve the last slot and recover the same receipt after a lost response. Slime owns scoring, ranking, request handling and SQLite transactions. Node serves static files and starts the native process. The browser uses JavaScript for display and device scheduling. Use synthetic data on a trusted machine only.

## First result from an installed CLI

Slime 0.0.8 is a very early preview. Use synthetic inputs on a trusted machine.
Put the extracted `bin` directory on PATH. From an empty directory in bash or
fish, run the following commands. This first exercise uses the CPU and works
offline without a GPU, browser or database server.

```sh
slime --version
slime new routing --template dispatch
cd routing
slime test packages/dispatch_score --offline
slime context dispatch_score.score --path packages/dispatch_score --target native --json
```

Look for the passing test named `full point excluded and ties prefer lower IDs`.
Point 3 is full. Points 7 and 11 tie, so 7 wins regardless of input order.
The query shows the signature, the `@cpu_gpu` attribute and the source of
that test under `api.example`. To see a failure, change the expected ID in
the first assertion in `packages/dispatch_score/src/lib.slime` from `7u32`
to `11u32` and rerun the test. Restore `7u32` and check that it passes again.

## Dispatch Live flagship contract

The v0.1.0 Dispatch Live contract lives in [live/CONTRACT.md](live/CONTRACT.md)
with pinned constants in [live/contract.toml](live/contract.toml). Its separate
wide-integer scalar oracle, independent receipt checker, frozen public seeds
and sealed holdouts live under `bench/v008/oracle/` and import no production
kernels. Run their acceptance checks from the repository root:

```sh
python3 -B bench/v008/oracle/test_live_oracle.py -v
```

The old Dispatch application, `packages/dispatch_score` and its replay remain
unchanged for the historical 100,003-point workload.

## Reproduce the incident

Stay in `routing`. For the native exercise, install Python 3, clang and
SQLite with its development headers and CLI. The interactive app also
uses Node 24 or later. Check `slime --version`, `clang --version`,
`sqlite3 --version`, `python3 --version` and `node --version` if setup
fails. When multiple Slime versions are on PATH, `command -v slime` should
resolve to the extracted CLI.

```sh
python3 apps/dispatch/replay/reproduce.py --slime "$(command -v slime)"
bash apps/dispatch/start.sh
```

The incident check builds three real servers. Expect a failure for the deliberately broken server, a correct but over-budget result for the map copy and a pass for the original. All three end at the same version. Only the intermediate write exposes the error. See [the incident](replay/README.md) and [the retained assertions](replay/dispatch.contract).

## Try it

Use an extracted, writable SDK or a checkout with a release CLI. The example needs Node 24+, clang, SQLite headers and the Slime native and web build prerequisites. From the repository root, or from the installed share/slime directory, run the following in fish.

```fish
bash apps/dispatch/start.sh
```

Open [Dispatch](http://127.0.0.1:8790). Search at (10, 10) with a radius of 1. Point 3 is full. Points 7 and 11 tie, so the lower ID wins. Reserve 7. Reload and the next search should select 11. Cancel your reservation to restore 7. A pending request retains its identity across reloads. Retry it before starting another reservation.

Stop the launcher with Ctrl+C. For 100,003 locations backed by SQLite, run the same command with `--large`. This uses a separate database. Finish pending requests before switching datasets. The small and large databases live under `target/dispatch/` unless you set `DISPATCH_DATA`. The browser and service use loopback ports 8790 and 8791.

For a self-contained demo, open `target/dispatch/index.html` from disk. No server is needed. The synthetic dataset is read-only. Try CPU and GPU on the same query. Automatic mode can fall back to the CPU. Forced GPU mode reports unavailable hardware. The measured elapsed time covers the compute request, not rendering. The list provides coordinates and availability without using the map. Filter by ID or show more locations.

## Reproduce the claims in a checkout

From a clean checkout with the release CLI, run the commands below. The browser integration test requires Playwright and sandboxed Chrome. Set `SLIME_TEST_CHROME` to an absolute Chrome or Chromium executable path to override the default Chrome channel. Leave loopback ports 8790 and 8791 free. The device checks require real WebGPU. The database inspector uses Python 3.11+ and the standard library.

```fish
bash apps/dispatch/server/build.sh
bash apps/dispatch/compute/build.sh
node apps/dispatch/bundle.mjs
node --test apps/dispatch/web/runner.test.cjs
node apps/dispatch/web/test.cjs
python3 -B apps/dispatch/server/verify.py
python3 -B bench/v008/cases/dispatch.py --slime target/release/slime
node apps/dispatch/compute/verify.mjs --gpu
```

The browser test drops the first reply after the real server answered, reloads the page, retries, cancels and opens the offline bundle without a network. The server test races two processes, checks durable rows and terminates the service at five points. The replay test catches an intermediate state error even after a later operation masks it. These tests cover process termination, not physical power loss. A receipt and a local outbox entry do not establish external delivery.
