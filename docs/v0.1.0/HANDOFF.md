# Slime 0.1.0 handoff · January 1, 2027

**Consolidated candidate frozen on `v0.1.0/integration` and `v0.1.0/development` at [`b93a3c689b2a251d895d5649764e6c43c6e95ec5`](https://github.com/robzilla1738/slime/commit/b93a3c689b2a251d895d5649764e6c43c6e95ec5).** Internal `Q10` decision: **`HOLD`**. Publication authorized: `false`. Do not merge to `main`, tag, or release without explicit owner authorization.

## Current consolidated state

- **41 independently reviewed Helium branches merged** into `v0.1.0/fix/jan-progress` (`1ebe028b`) and consolidated via normal `--no-ff` merge into `v0.1.0/integration` (`b93a3c68`). `v0.1.0/development` fast-forwarded to `b93a3c68`.
- **GitHub PR hygiene:** reduced from `114` open PRs down to `1` (`#609` draft on `v0.1.0/work/Q10-decide-v0-1-0-on-one-immutable-candidate`, updated in place for this `Q10` submission).
- **Ledger snapshot [`3358f988ec0c`](https://github.com/robzilla1738/slime/commit/3358f988ec0c0b677318f8e8249f5a8f872025c6):** `94` accepted, `82` provisional (`56` missed targets), `1` building (`Q10` held by `helium-candidate`), `0` in review, `0` held, `0` unclaimed.
- **Feature tracker ([FEATURES.md](FEATURES.md)):** **`172 of 177` confirmed implementations** (`Q06`, `S04`, `S05`, `W03`, and `P07` flipped to `Implemented`). Four orders remain honestly **`Missing functionality`**:
  - `D09`: excluded codec profiles (AV1 12-bit/super-res/film grain, HEVC tiles/dependent slices/LTR/12-bit, H.264 LTR/transform bypass/B direct 4x4, VP9 profiles), `1B` fuzz/format, and `1.2x` C decoder speed parity (`PNG 2.36–2.68x`, `JPEG 3.40–4.92x`, `Opus 11.47x`).
  - `Z01`: `SLIME-26` at `11,063/14,704` clean prod fns (`75.24%`, `slime_check_ok=0/26` vs `90%`); `OnceLock<T>` / module-level mutable `static` storage (`56` hits), final `slime-mir` cross-dir cycle, and `OPEN-100`.
  - `Z02`: `17/20` pinned Blood packages passing (`jsonrpc 40/40`, `math 74/74`); `jwt`/`kv`/`log` blocked by upstream Blood `0.0.27` / missing `crypto`/`verify`/`std.log.OwnedField`; `open20_{c,go,ts}_summary.json` unregenerated (external repos uncached offline).
  - `Z03`: standalone `slimec` Wasm32 + `542/543` corpus `check` + `6/6` cross-OS DDC fixed point (`4,403,923 B`, `ff4da6f0...`); `examples/04_landing_flight.slime` (`Tape.generate` VM / `sl_t_uint8_95_t` native), non-C/Wasm backends (Cranelift/LLVM/GPU/LSP/incremental DB), latent `let _ = ctx` drop-on-borrow, and full Rust compiler replacement.
- **Pre-freeze verification (details in [Q10/README.md](evidence/orders/Q10/README.md)):** `0w/0e` workspace Clippy, `check_contracts.py` (`721` exports, `4,151/8,000` `slime-rt-c`, `46,390/46,397` full runtime), `321/321` E2B Linux ASan+LSan/TSan/UBSan (`112` entries, `unlisted=[]`), `tools/perf_gate.sh` `6/6`, `g08_hardware_matrix` `1/1` (`900` cells, `0` mismatches), `ecosystem_audit.py --strict-trusted` `308/308` (`631` tests, `0` failed), `6/6` cross-OS DDC `slimec.c` byte-identical, `tools/dist/tests` `60/60` on E2B Linux, and `bench/v010/q09/tests` `12/12`.
- **Owner decisions & remaining external work:** release `slime-cli` size (`+21.21%` vs `cdc18ee3`), Linux x86-64 compact SDK kit (`12,849,908 B >= 10,000,000 B` cap), all 45 scorecard rows (`A01`–`A45`) unqualified on one frozen commit across Windows/Linux ARM64/macOS x86-64/devices/people/money ([OWNER-LIST.md](OWNER-LIST.md)).

## Prior paused transfer point (January 1, 2027 — historical)

Work continued on [jan-progress](https://github.com/robzilla1738/slime/tree/v0.1.0/fix/jan-progress) through `11a4596d` (264 follow-ups) before the 41 Helium merges consolidated above.

The coordinator paused after 264 independently checked staging merges. The combined implementation is on `v0.1.0/fix/jan-progress`; no final candidate, formal acceptance, integration merge or release has occurred. The official `v0.1.0/integration` remains the assigned base. Resume through `swarm.py`, keep implementation progress separate from qualification and use focused proof until a major milestone.

- Review before staging: `v0.1.0/fix/jan-tuple-structs` at `14099b42` (tuple HIR, incremental hash and four-engine cases); `v0.1.0/fix/jan-first-item-inference` at `efa06346` (chained text iterator `map_or`; independent failing control preserved on `v0.1.0/review/first-item-map-or` at `9ce6d5a5`); and `v0.1.0/fix/jan-port25` at `3dd7559d` (partial JSON-RPC, 231/235 production functions clean, 130 checker diagnostics). None of these three branches has independent acceptance.
- Fifteen of 20 pinned Blood packages have linked implementation proof after Merkle. JSON-RPC, JWT, KV, log and math remain open. The bundled crypto package's existing Ed25519/X25519 tests exceed the default VM step budget. S04 network waits and million-task qualification, Rust `OnceLock` storage and static slice lifetime/ownership gaps, cross-platform and release qualification remain open.
- The ledger had 94 accepted and 82 provisional orders at this pause. Q10 is unfinished. The next coordinator should claim it using the ledger after the current lease is released, review the three branches independently and continue the remaining functionality. No roadmap target was reduced.

## Current status

The [tracker](FEATURES.md) separates implementation from acceptance. The ledger has 94 accepted, 82 provisional and Q10 active. Nine provisional orders have identified implementation gaps. Further review may find more. No acceptance targets changed.

- Continue D09 media decoding, Q06 external trials and package coverage, Z01 Rust migration, Z02 other migrations and Z03 self-hosting. [January evidence](evidence/orders/Q10/january-progress.md) records staged changes and focused checks.
- S04 now parks nested JIT scopes. Network waits, discard paths and other backends remain. W03 now isolates steps and dispatches plain worlds and read-only slices in parallel. Owned state, column layout and GPU work remain. D09 now decodes Adobe YCCK JPEG scans with independent codec comparisons. S05 has encrypted HTTP/3 with Net grants on VM, JIT and native Slime. The installed SDK passed on macOS arm64. Other targets and qualification remain open. P07 stages Clang on macOS and still needs other platforms and SDK independence. See the [backlog](QUALIFICATION-BACKLOG.md).
- Run local equivalents when hosted CI would stall work. [Combined checks](evidence/orders/Q10/combined-checks.md) record which checks ran and on what revision. Recheck the consolidated candidate before qualification.
- Keep the [roadmap](ROADMAP.md), [scorecard](SCORECARD.md), [briefs](INDEX.md) and [review rules](../../AGENTS.md). Use the [start page](START-HERE.md) and swarm ledger to allocate work. Reserve broad testing for consolidated milestones. Get independent review and CI before landing anything on integration.

## Completed waves & milestones (all merged onto `c0506c6e7800`)

- **10 / 10 Wave 1 PRs merged:** `1A` (#565), `1B` (#566), `1C` (#561), `1D` (#559), `1E` (#560), `1F` (#558), `1G` (#564), `1H` (#574), `1I` (#563), `1J` (#562).
- **7 / 7 Wave 2 PRs merged:** `2A` (#570), `2B` (#568), `2C` (#567), `2D` (#572), `2E` (#573), `2F` (#571), `2G` (#576).
- **5 / 5 Wave 3 PRs merged:** `3A` (#579), `3B` (#578), `3C` (#583), `3D` (#580), `3E` (#581).
- **9 / 9 Wave 4 PRs merged:** `4A` `Z03` (#590 `fcd427de`), `4A-2` `Z03` (#597 `c0506c6e`), `4B` `Z01` (#596 `a527e79f`), `4C` `Z02` (#589 `261577a6`), `4D` `M04` (#594 `fae8121a`), `4E` `Y07+G07+G01` (#595 `a625d69c`), `4F` `X04` (#591 `262f50c5`), `4G` `D09` (#593 `6ec73d1f`), `4H` `Q06` (#592 `9b4a15e9`).
- **Stabilization & rehearsal merges:** `Z06` (#557), tracker refreshes (#569, #577, #588), lockfiles (#575), `Chan.bounded(1)` deadlock + runtime polish (#582), `wasm-ld` `--icf=safe` guard (#584), post-Wave-3E `spec_facts` sync (#585), Linux Vulkan 1.3 Lavapipe + GCC 12 `-Werror=sign-compare` + cross-OS DDC fixed point (#586), and **`Q09`** local release rehearsal (#587 `965616a1`).

## Check commands

```sh
git fetch origin
python3 -B docs/v0.1.0/swarm.py status
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B runtime/contracts/check_contracts.py
```

## Rules & continuity

- Never merge to `main`, tag, publish, release, force-push, or weaken `plan.json` / `SCORECARD.md` / `FULL_RUNTIME_RATCHET_LINES = 46_397`.
- Keep one isolated worktree and `CARGO_TARGET_DIR` per order under `.slime-local/`; set `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`.
- Always update `feature-evidence.json`, `FEATURES.md` (via `feature_progress.py`), `QUALIFICATION-BACKLOG.md`, and `HANDOFF.md` together.
- Historical stabilization notes remain in [STABILIZATION.md](STABILIZATION.md).
