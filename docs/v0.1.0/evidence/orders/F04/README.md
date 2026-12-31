# F04 Evidence — Make the demonstration independently repeatable

## Summary

Packaged a self-contained, zero-network, 224 KB clean-room demonstration kit (`tools/demo/build_f04_kit.mjs`) with an operator walkthrough (`tools/demo/WALKTHROUGH.md`), standalone offline verifier (`verify.mjs`), single-file browser demo (`demo.html`), matched zero-dependency competitor projects (`competitors/{python,node,rust}`), independent oracle and receipt checker (`ledger/{live_oracle.py,live_receipt.py,contract.toml,examples.json,trace.json}`), editable source (`src/candidate.mjs`, `src/dispatch_live/`, `src/live-graph.mjs`, `src/device-replay-check.mjs`), honest CPU-oracle replay sample (`raw/device_replay_sample.json`), public fixture (`raw/fixture.json`), raw baseline output (`raw/results.json`), and a bijective SHA-256 integrity manifest (`manifest.json`).

End-to-end verification (`bench/v010/f04/verify_f04.mjs`) copies the built kit into a separate temporary clean-room directory simulating Operator 2, verifies the baseline with full manifest integrity and concrete host-path checks, injects a hidden changed tie rule (`b.id < a.id` → `b.id > a.id`) to reproduce `TIE_ORDER` with exact earliest-decision coordinates, repairs the code and reruns `verify.mjs --skip-manifest` to green, rejects tampered manifests and unmanifested stray files, and exercises `demo.html` in headless Google Chrome across all three hardware modes (`auto`, `forced_gpu`, `unavailable`) with all four outcome badges visible.

No files under `crates/`, `runtime/`, `packages/`, or `Cargo.*` were modified.

## Environment

- Base commit: `81bf1ac57ee18c7d7c3ac1ddbd111f2e9e09c51f` (`origin/v0.1.0/integration`, fast-forwarded before final verification)
- Branch: `v0.1.0/work/F04-make-the-demonstration-independently-rep`
- Machine / OS: macOS `27.3.1` (`26C91`), `arm64` (Apple M5 Max host)
- Node.js: `v26.15.1`
- Python: `3.15.3`
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)` (standalone `--edition 2021 -O` for `competitors/rust/main.rs`)
- Browser: Google Chrome headless (`--headless=new --disable-gpu --disable-background-networking --dump-dom`)

## Files added

- `tools/demo/build_f04_kit.mjs` — builds the self-contained offline kit (20 manifest-sealed files + `manifest.json`, 224 KB total)
- `tools/demo/WALKTHROUGH.md` — concise 5-step clean-room operator guide
- `bench/v010/f04/verify_f04.mjs` — end-to-end clean-room repeatability, negative-control, and Chrome harness
- `docs/v0.1.0/evidence/orders/F04/README.md` — this evidence record

### Generated kit contents (20 sealed files + `manifest.json`, 224 KB)

- `WALKTHROUGH.md`
- `demo.html` (zero external `http://`/`https://` URLs verified by `verify.mjs`)
- `verify.mjs`
- `manifest.json` (`slime.f04.kit-manifest.v1`, SHA-256 of every kit file)
- `src/candidate.mjs`, `src/live-graph.mjs`, `src/device-replay-check.mjs`, `src/dispatch_live/{slime.toml,src/lib.slime,src/wire.slime}`
- `competitors/{node/main.mjs,python/main.py,rust/main.rs}` (`#![forbid(unsafe_code)]`, checked `u64` arithmetic)
- `ledger/{contract.toml,examples.json,live_oracle.py,live_receipt.py,trace.json}` (uses public `examples.json` trace; zero `bench/v008/oracle/live_holdouts/` access)
- `raw/{device_replay_sample.json,fixture.json,results.json}`

## Commands run

```sh
git merge --no-edit origin/v0.1.0/integration
/usr/bin/time -p node bench/v010/f04/verify_f04.mjs
node tools/demo/build_f04_kit.mjs <tmp_kit_dir>
du -sk <tmp_kit_dir>
grep -rn -E '/Users/[A-Za-z0-9._-]+|/home/[A-Za-z0-9._-]+' tools/demo bench/v010/f04
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Results before and after

### Intermediate failures fixed during development

1. Initial `verify.mjs` substring check (`!text.includes("/Users/")`) false-positived on `src/device-replay-check.mjs:28`, which itself contains the host-path guard literals `"/Users/"` and `"/home/"`. Replaced with concrete-path regex `/\/Users\/[A-Za-z0-9._-]+|\/home\/[A-Za-z0-9._-]+|[A-Za-z]:\\Users\\[A-Za-z0-9._-]+/i`.
2. Initial `competitors/rust/main.rs` called `u32::try_from` without `std::convert::TryFrom` under standalone `rustc` default edition 2015. Added `use std::convert::TryFrom;` and compiled with `--edition 2021 -O`.
3. Initial `demo.html` replaced the `CORRECT` card with `INSUFFICIENT_EVIDENCE` when `?mode=unavailable`, hiding the `CORRECT` badge in that mode. Updated `cards` to always render all four reference outcomes while `#active-status` displays the active mode's primary outcome (`INSUFFICIENT_EVIDENCE` in `unavailable` mode).

### Final observed output (`81bf1ac5` + F04 files, exit 0)

```json
{
  "status": "F04_ALL_PROOFS_PASSED",
  "kitFiles": 20,
  "cleanRoomBaseline": "F04_KIT_VERIFIED",
  "tieRuleReproduced": true,
  "repairedRerun": "F04_KIT_VERIFIED",
  "manifestTamperRejected": true,
  "strayFileRejected": true,
  "chromeModes": {
    "auto": "CORRECT",
    "forced_gpu": "CORRECT",
    "unavailable": "INSUFFICIENT_EVIDENCE"
  },
  "chromeDemo": {
    "schema": "slime.f04.demo.v1",
    "mode": "auto",
    "primaryOutcome": "CORRECT",
    "outcomesDisplayed": [
      "CORRECT",
      "WRONG",
      "OVER_BUDGET",
      "INSUFFICIENT_EVIDENCE"
    ],
    "expectedIds": [0, 7, 11, 1, 2, 4, 9, 14],
    "actualIds": [0, 7, 11, 1, 2, 4, 9, 14]
  }
}
```

### Build-time `raw/results.json`

```json
{
  "status": "F04_KIT_VERIFIED",
  "tieIds": [0, 7, 11, 1, 2, 4, 9, 14],
  "seed17Ids": [4, 7, 3, 13, 16, 11, 1, 8],
  "outcomesChecked": ["correct", "wrong", "over_budget", "insufficient_evidence"],
  "competitorsMatched": ["python", "node", "rust"],
  "liveGraphVerified": true,
  "deviceReplayVerified": true,
  "deviceReplayIsRealGpu": false,
  "ledgerVerified": true,
  "silentFallbackRejected": true,
  "manifestChecked": false
}
```

(When Operator 2 runs `node verify.mjs` against the sealed kit, `manifestChecked` is `true` and verified by `verify_f04.mjs`.)

### Checks covered

- **Passing controls:** exact `(distance_squared, id)` parity across `src/candidate.mjs`, `src/live-graph.mjs`, Python, Node, and Rust competitors on both `tie_case` and `seed17`; `live_receipt.check_trace` passes on `ledger/trace.json`; `verifyDeviceReplayEnvelope` validates canonical `SLMDEVR1` sample; Chrome renders all 4 outcome badges and activates the matching button in all 3 modes (`auto`, `forced_gpu`, `unavailable`); `swarm.py verify --against origin/v0.1.0/integration` reports nothing dropped or reworded.
- **Failing controls:** hidden changed tie rule fails with `TIE_ORDER` and `stageIndex=1 globalLane=...`; silent CPU route (`cpu_scalar`) in a forced GPU trial returns `outcome: "wrong"` with `E_SILENT_FALLBACK_DETECTED`; invalid mode/limits throw `E_INVALID_MODE` / `E_INVALID_LIMIT`; `live-graph.mjs` rejects unavailable forced GPU (`E_ROUTE_UNAVAILABLE`), over-budget forced GPU (`E_BUDGET_EXCEEDED`), completion loss (`E_GPU_ABANDONED_GENERATION`), and publish loss (`E_PUBLISH_FAILED`), and `inspectFirstDivergence` pinpoints `(stageIndex=3, globalLane=0, tileIndex=0, laneInTile=0)`; `live_receipt.py` rejects mutated intermediate observation with `exc.code == "INTERMEDIATE_STATE_MISMATCH"`; tampered `SLMDEVR1` envelope, tampered `manifest.json`, and unmanifested stray file all fail closed.
- **Cost & size:** zero Rust workspace rebuild required; generated kit is `224 KB` across 21 files (20 manifest-sealed + `manifest.json`); full `verify_f04.mjs` run including kit build, 3 `verify.mjs` invocations, Rust competitor compilation, and 3 headless Chrome launches completes in ~12–15 s; `grep` reports `NO_HOST_PATHS`.

## Round 2 review fix (`reviewer-birch`, PR #550)

- Fixed symlink escape in generated `verify.mjs` (`tools/demo/build_f04_kit.mjs`): replaced `statSync` with `lstatSync` in `listKitFiles()` and `collectFiles()`, rejected symlinks and non-regular files in `listKitFiles()`, `manifest.json` itself, and the manifest verification loop, and rejected absolute/`..`/backslash manifest paths.
- Added negative control `6c` (`symlinkRejected: true`) in `bench/v010/f04/verify_f04.mjs` replacing `WALKTHROUGH.md` with a symlink pointing outside the kit to identical content and asserting `symlink rejected`.
- Merged latest `origin/v0.1.0/integration` (includes `X06` PR #546 at `5ac80c96`). Re-verified `node bench/v010/f04/verify_f04.mjs` (`F04_ALL_PROOFS_PASSED`, `symlinkRejected: true`) and `swarm.py verify --against origin/v0.1.0/integration`.

## What is still not true / open checks

External checks that remain open (from `docs/v0.1.0/work/F04.md` and `plan.json`):

- **People:** one person who has not worked on Slime must repeat the demonstration using the clean kit.
- **Hardware:** a second machine with a real GPU must repeat the demonstration.

Additional honest scope notes:

- `raw/device_replay_sample.json` is an honest `cpu_oracle` (`device_class: "CPU"`) `SLMDEVR1` sample so `verifyDeviceReplayEnvelope` reports `isRealGpu: false`. Real Metal 4 hardware replay execution lives in F03 (`bench/v010/f03/live_metal_and_parallel.m`, merged in PR #542) and is not compiled into the portable 224 KB offline kit.
- `demo.html` runs standalone JavaScript against the embedded public fixture with zero network requests and simulates the mode outcomes cleanly in-browser rather than driving a live Metal/WebGPU device queue.
- `raw/results.json` records `manifestChecked: false` because it is captured before `manifest.json` seals the kit; Operator 2's clean-room `node verify.mjs` run checks the full manifest (`manifestChecked: true`).
- Verification ran on a single macOS `arm64` host only (no Linux/Windows run for this script yet).
