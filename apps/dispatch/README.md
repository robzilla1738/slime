# Dispatch

Find a pickup point, reserve the last slot and recover the same receipt after a lost response. Slime owns scoring, ranking, request handling and SQLite transactions. Node serves static files and starts the native process. The browser uses JavaScript for display and device scheduling. Use synthetic data on a trusted machine only.

## Start from an installed CLI

With the extracted bin directory on PATH, create a writable copy. Run this in a new directory, with Python 3, clang and the SQLite CLI installed. No GPU is required.

```fish
slime new routing --template dispatch
cd routing
python3 apps/dispatch/replay/reproduce.py --slime (command -v slime)
bash apps/dispatch/start.sh
```

The first check builds three real servers. Expect a failure for the deliberately broken server, a correct but over-budget result for the map copy and a pass for the original. All three end at the same version. Only the intermediate write exposes the error. See [the incident](replay/README.md) and [the retained assertions](replay/dispatch.contract).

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
