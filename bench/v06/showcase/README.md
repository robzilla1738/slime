# Slime showcase measurements

Build the seven clients with Python 3.10+, Node 24.2 or newer, the pinned Rust toolchain and LLVM 23 with LLD on PATH. All commands start at the repository root.

```fish
cargo build --locked --release -p slime-cli
node tools/build_showcase.mjs
node bench/v06/showcase/offline.mjs
node bench/v06/showcase/race.mjs
```

The first Node command builds five standalone HTML files in `target/showcase` and compiles the client modules for [Relay](../../../apps/relay/) and the [editor](../../../apps/slime_editor/). Each row in `sizes.json` includes source artifact digests and per-file gzip level 9 and Brotli totals. The local servers run on Node. The editor invokes the release CLI. Service traffic is measured separately. The build does not start a service or publish any files.

To compare two compilers on the same application sources, run `node tools/build_showcase.mjs --compiler PATH` for each. The command prints a separate output directory and keeps its Relay and Editor builds isolated. Compare the two generated `sizes.json` files using `python3 -B bench/v06/showcase/compare.py`. This checks byte identity, the expected inventory and transfer limits. Preserve historical results for earlier application sources separately. The [alias regression run](../../../docs/v0.6-report.md#higher-order-aliases-capability-inference-and-agent-diagnostics) includes the three manifests, a browser recording and two races.

## Share the five offline pages

The build writes `target/showcase/Slime-offline-demos.zip`. The archive includes controls and SHA-256 checksums. Extract it first, then open any HTML file in Chrome. Apex Vela requires WebGPU. The ZIP is a convenience download. The budgets apply to the individual delivered pages.

Use the CLI to measure any final asset including scripts, embedded images and shaders. It streams the input and counts level-9 gzip output without writing a compressed copy. Equality with a limit passes. Going over either limit returns status 1 and sets `passed` to false. A dash reads stdin.

```fish
target/release/slime size --asset target/showcase/Undertow.html --gzip-budget-bytes 30000 --json
target/release/slime size --asset - --json < target/showcase/Undertow.html
python3 -B bench/v06/showcase/compare.py target/showcase/sizes.json bench/v06/linux-x64/sizes.json
python3 -B bench/v06/showcase/test_compare.py
```

The last comparison assumes the reference application revision. CI compares freshly compiled Linux and macOS manifests. Both builds must include the expected client and service files and meet the original client budgets with both compressors. The raw file hashes and portable gzip counts must match across hosts. The host zlib counts can differ. The check covers static files. It excludes the installed toolchain, service traffic, project inputs and HTTP headers.

## Disconnected browser

The [offline test](offline.mjs) uses Chrome’s debugging pipe. Set `CHROME` to the binary if needed. Chrome must provide WebGPU, worklet tracing and playback statistics. It runs headless with audio output muted, disables network access before navigation and records the requests. The downloaded files are loaded directly. The harness observes the racer’s exported state and the existing audio context. Startup includes compilation and the wait for a usable frame.

[Chrome 159 measurements](apple-m5-max-offline.json) on one M5 Max recorded just the two HTML requests. Time to the observed ready state was 6.42 s for Apex Vela and 120 ms for Studio. The race loading screen is excluded from the ready state. The heap samples are browser counters. They do not include all video memory or peak process residency.

The Studio test changes waveform and gain every two seconds and checks activity. Chrome reported zero underruns over 6.9875 s of playback statistics. The trace captured 2,992 worklet callbacks. At 48 kHz the 128-sample block allows 2,666.67 µs. The 99th percentile took 27 µs and the longest took 338 µs. Render margin here describes the worklet callback alone. Audio device latency, long-session reliability and other browser implementations are separate questions. The existing [web test](../../../apps/slime_studio/web/verify_web.mjs) checks bitwise block-size parity, distortion, rendering, preset corruption, shared-memory and port modes.

## Rendered replay

[Race verification](race.mjs) requires the same Node WebGPU implementation as the existing Apex tests. Make the `webgpu` module resolvable or set `WEBGPU` to its entry module. The test uses a simulated DOM and a fixed 60 Hz clock, with actual GPU submissions, texture readbacks, full audio generation, seed 7 and the built-in demonstration driver. Every frame awaits queue completion. Timing in this harness cannot establish interactive frame rates. Human input is covered separately by the existing touch and keyboard scenarios.

[Two local runs](apple-m5-max-race.jsonl) covered 11,620 frames each, with a best lap of 61.243 s and a finish from 11th to first. They match on the byte digests of the 16 observed state values per frame, every recorded rise in the hit signal, 18,591,744 individual stereo channel samples and four PNGs. A rise is a sample of the contact response, not a count of discrete collisions. The Wasm memory at the end of each race was 42,270,720 bytes. The simulation call took 4.55 and 4.58 ms at p95. The host, rendering and audio are outside that timer.

A [fresh pair of races](apple-m5-max-race-retest.jsonl) also matched the original state, audio and four reference images on this Mac. The script prints the temporary capture directory. A mismatch fails the command. Matching a deterministic replay detects drift but cannot independently validate the physics.


The [race contract](race-contract.mjs) compares each pass to the recorded reference as well as to its partner. It pins the seed, clock, frame count, observed state digest, hit sequence, outcome, peak amplitude, sample count and PCM digest. Final Wasm memory may fall but cannot rise above 42,270,720 bytes. The four capture dimensions are fixed. PNG bytes must agree between passes on the current machine. PNG encoders and GPU drivers can vary across machines, so cross-machine image quality needs separate review. Run `node --test bench/v06/showcase/race-contract.test.mjs` to exercise the rejection cases without a GPU. The full rendered replay remains a separate test.
