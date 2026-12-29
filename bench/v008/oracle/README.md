# Dispatch Live independent oracle and receipt checker

- `live_oracle.py` — independent wide-integer scalar oracle for the Dispatch
  Live flagship contract (`apps/dispatch/live/CONTRACT.md`). It checks inputs
  before arithmetic, ranks locations by `(distance_squared, id)`, applies
  deterministic ticks with triangular reflection, checks logical frames, and
  generates deterministic public-seed fixtures. It imports only Python's
  standard library and never imports production kernels.
- `live_receipt.py` — independent durable-receipt checker. It replays
  reservations, cancellations and ticks, compares exact canonical response
  bytes and every intermediate observation, and rejects double reservations,
  stale-generation acceptance and hidden wrong intermediate updates.
- `freeze_live_fixtures.py` — deterministic generator for
  `live_public_seeds.json`, `live_holdouts/` and
  `apps/dispatch/live/examples.json`.
- `test_live_oracle.py` — exhaustive zero-to-seven validation, mutation
  controls, seed and holdout verification, and the production-kernel import
  guard.

Run from the repository root:

```sh
python3 -B bench/v008/oracle/test_live_oracle.py -v
```

The historical `dispatch.py` file remains the independent reference for the
old 100,003-point Dispatch application and its separate replay contract.
