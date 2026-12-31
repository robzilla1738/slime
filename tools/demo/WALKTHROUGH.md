# F04 Clean-Room Operator Walkthrough

This kit is completely self-contained and offline. You do not need the Slime repository, network access, or any third-party packages.

## Requirements

- Node.js 22+ (`node --version`)
- Python 3.11+ (`python3 --version`)
- Rust (`rustc --version`, for the matched Rust competitor project)
- Optional: Google Chrome / Chromium (for opening `demo.html` interactively)

## 1. Run the clean baseline verification

From inside `dispatch-live-demo-kit/`:

```sh
node verify.mjs
```

Expected: exits `0` and prints `F04_KIT_VERIFIED` covering:
- SHA-256 manifest integrity and zero host-path leakage
- All 4 outcome classifications (`CORRECT`, `WRONG`, `OVER_BUDGET`, `INSUFFICIENT_EVIDENCE`)
- One-action hardware mode switching (`auto`, `forced_gpu`, `unavailable`)
- Rejection of a silent CPU route inside a forced GPU trial (`E_SILENT_FALLBACK_DETECTED`)
- Rejection of a hidden changed tie rule (`TIE_ORDER`)
- Independent ledger trace check (`python3 -B ledger/live_receipt.py`) and intermediate-state tamper detection (`INTERMEDIATE_STATE_MISMATCH`)
- Exact `(distance_squared, id)` parity across candidate, Rust, Python, and Node matched competitors

## 2. Reproduce a real failure and locate the earliest bad decision

Open `src/candidate.mjs` and flip the tie-break comparison inside `betterRank`:

```js
// Change: (b.distanceSquared === a.distanceSquared && b.id < a.id)
// To:     (b.distanceSquared === a.distanceSquared && b.id > a.id)
```

Rerun:

```sh
node verify.mjs --skip-manifest
```

Expected: exits non-zero with `TIE_ORDER` and prints the exact earliest bad decision (`stageIndex`, `globalLane`, `tileIndex`, `laneInTile`, `isOddTileTail`, `expected`, `actual`).

## 3. Repair and rerun as a normal test

Restore `<` in `src/candidate.mjs` and run:

```sh
node verify.mjs --skip-manifest
```

Expected: exits `0` with `F04_KIT_VERIFIED`.

## 4. Inspect the offline browser demonstration

Open `demo.html` directly from disk (`file:///.../dispatch-live-demo-kit/demo.html`).
Use the one-action buttons to switch between:
- **Automatic**
- **Forced GPU**
- **Unavailable Hardware**

All four outcomes (`CORRECT`, `WRONG`, `OVER_BUDGET`, `INSUFFICIENT_EVIDENCE`) are displayed with their exact diagnostic evidence and zero external network requests.

## 5. Run on a second real GPU machine (external check)

Repeat steps 1–4 on a second physical GPU machine and record the GPU model, driver, Node/Python/rustc versions, and raw output alongside `raw/results.json`.
