# Native repair qualification

Run from the repository root after building the release CLI. Use a normal Python 3 interpreter with assertions enabled. These tests also need the native compiler, the SQLite CLI and local loopback. They build and launch trusted local candidates.

```sh
python3 -B bench/v008/cases/dispatch.py
python3 -B bench/v008/cases/shop.py
python3 -B bench/v008/cases/w5.py
```

Each script captures a real faulty native server, retains that capture with an independent contract and tests the same binary via both `slime prove` and `slime test --offline`. The two reports must agree on verdict, expected and actual values, missing evidence, candidate digest and first divergence. Negative contract controls change individual receipts, statuses, per-request values and the validation probe. Additional controls with missing identities, unknown request selectors and wrong schemas must be inconclusive.

| Service | Fault | Independent check |
| --- | --- | --- |
| Dispatch | Reservation increments version twice and cancellation masks the error. | The test checks the intermediate version using SQLite, then checks the final rows and client receipts. |
| Shop | An identical retry causes another debit. A cosmetic fix restores the response but leaves the extra charge. | Both binaries must fail on the retry with 12,000 cents recorded against 7,500 expected. |
| W5 | Each stored order costs an extra cent. | Both client receipts and the ledger are correct. SQLite finds 20 cents of orders against an 18-cent ledger. |

A retained synthetic Dispatch incident and two-build demo are available in [apps/dispatch/replay](../../../apps/dispatch/replay/README.md).

## Generated source campaign

The default campaign draws a fresh seed after the service and contract are chosen. Each run builds 102 distinct Slime sources for **one** service. The generator edits a real prepared SQL statement in each program. It uses five equivalent integer transformations, validates their behavior against SQLite independently, and compares the first wrong request and value against the generated expectation. All compilation and replay occurs in fresh temporary directories. Each report includes the seed, input and compiler digests, and every source and binary digest.

```sh
python3 -B bench/v008/cases/campaign.py dispatch --jobs 2 --out target/v008-campaign-dispatch.json
python3 -B bench/v008/cases/campaign.py shop --jobs 2 --out target/v008-campaign-shop.json
python3 -B bench/v008/cases/campaign.py w5 --jobs 2 --out target/v008-campaign-w5.json
```

- 34 valid changes preserve the stored value and must pass.
- 34 invalid changes corrupt it by a known amount and must fail on the correct request.
- 34 incomplete changes preserve it but lack runtime recording. Each must be inconclusive for missing lifecycle evidence.

Use `--groups 1` for a three-build smoke run, `--seed N` to repeat a source set or `--capture FILE` to reuse an existing faulty recording for the service. Reports require a new output path. A smoke run does not satisfy the full campaign.

The campaign covers generated arithmetic and recording availability. It does not establish behavior for arbitrary algorithms, crash schedules, external services, distributed transactions or hostile executables. HTTP replay uses temporary SQLite state and local loopback. Candidate execution is not an operating-system sandbox.

Use the exact compiler binary from the run to audit all reports together. The audit checks that each service used its own incident, all source and binary digests are distinct within each service, the checked-in contracts still match, and the first observed mismatch agrees with an independent prediction for every negative case.

```sh
python3 -B bench/v008/cases/audit.py --slime target/release/slime target/v008-campaign-dispatch.json target/v008-campaign-shop.json target/v008-campaign-w5.json
```

## Exchange a Dispatch recording

On the recording machine, use the same source tree to generate a synthetic incident.

```fish
python3 -B bench/v008/cases/dispatch.py --export target/origin.slimecase
slime open target/origin.slimecase --json
```

Review and transfer only the case to the second host. Put it at the same relative location or adjust the path. The receiving host must use its own compiler and locally built executables.

```fish
python3 -B apps/dispatch/replay/reproduce.py --case target/origin.slimecase --report target/replayed.json
```

Compare the case SHA-256 before interpreting the results. Local executable hashes can differ across operating systems. Check the request, row, column, expected and actual values, and measured cleanup. Repeat in the opposite direction.
