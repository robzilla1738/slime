# T25 Phase A Baseline Corpus Metrics

- **Node:** `v26.15.1` (`tsc` installed: `false`)
- **Main oracle cells:** `180/180` PASS
- **Pre-fix / pre-refactor starters failing hidden acceptance:** `120/120`
- **Held-out blind T24 Slime oracles:** `10/10` PASS

## Per-Language Oracle Engineering Metrics (60 Tasks Each)

| Language | Passed | Check+Test p50 (ms) | p95 (ms) | Total LOC | Total Bytes | Est. Tokens (`bytes/3.5`) | Lexical Tokens |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `slime` | 60/60 | 15 | 48.56 | 463 | 12808 | 3684 | 4093 |
| `rust` | 60/60 | 265.54 | 692.8 | 299 | 14619 | 4205 | 5242 |
| `ts` | 60/60 | 174.19 | 278.16 | 307 | 16173 | 4646 | 5436 |

## Bug-Fix Diagnostic / Provenance Payload (`B01..B20`)

- Avg plain failure output est. tokens (Slime no-run): `59`
- Avg `crash.slimerun.json` provenance est. tokens: `93`

*Note: Phase A reports verified baseline corpus engineering metrics. Rust/TS reference oracles use compact 1-2 line style while Slime oracles are formatted across multiple lines (explaining higher Slime LOC despite fewer bytes/tokens). Live frontier-model completion rates (`--agent-cmd`) and `tsc --strict` checks run in Phase B.*
