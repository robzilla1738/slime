# audio_graph

Reusable zero-allocation `@realtime` DSP graph compiler and executor. Graph validation and topological sorting (`compile_graph`) run off-callback during initialization or hot replacement; `step_graph_frame` walks the flat compiled plan with zero recursion, zero allocation, zero locks, and zero I/O.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `audio_biquad`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 3 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`MAX_GRAPH_NODES`, `MAX_GRAPH_EDGES`, `MAX_BIQUADS`, `MAX_DELAYS`, `DELAY_BUF_LEN`, `DELAY_BUF_MASK`, `NO_SRC`, `NO_PARAM`, `NODE_INPUT_L`, `NODE_INPUT_R`, `NODE_OSC`, `NODE_GAIN`, `NODE_BIQUAD_LP`, `NODE_SATURATOR`, `NODE_DELAY`, `NODE_SUM` (+36 more)

## Usage

```sh
slime check packages/audio_graph --offline
slime verify packages/audio_graph --json
slime test packages/audio_graph --offline --no-record --json
```
