<!-- Keep it short. A reader should know what changed without opening the diff. Agents: read AGENTS.md first. -->

**Before:**

**After:**

**How:**

## Work order

- Order: <!-- for example R05 -->
- Base branch: <!-- the one swarm.py printed, never main -->
- Evidence: <!-- docs/v0.1.0/evidence/orders/ID/README.md -->

## Proof

- [ ] The failing case failed before this change and passes now
- [ ] A control that must pass still passes, and a control that must fail still fails
- [ ] Every engine this change can reach was compared: VM, JIT, native, Wasm, GPU
- [ ] `bash tools/ci.sh` result, with every failure explained:
- [ ] Time, memory and binary size against the last qualified result:

## No nerfs

- [ ] No feature, limit, platform, tolerance or target was removed or lowered
- [ ] No test was skipped, ignored, weakened or deleted
- [ ] Nothing here is a stub, a mock or a silent fallback counted as finished
- [ ] Anything still not true, or still needing people, hardware or money, is listed here:

## Review

- [ ] The reviewer has a different name from the author, reran the proof from a clean clone and tried at least one new case
