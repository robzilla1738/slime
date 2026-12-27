# Dispatch first-use measurements

For a single lookup, `searchOnce` returned the first answer **4.365 ms after module import** on this host. The previous scalar scheduler took 6.650 ms. For a series of queries, reuse a prepared map. Automatic selection always started with a scalar query here. It made no other backend run before delivering that first answer.

## What a caller waited for

Medians in milliseconds over five fresh Chrome profiles per row on an Apple Silicon Mac running other workloads. Each profile ran 38 queries on the same 100,003 points. The first eight include cold initialization and any early calibration. The warm column takes the median of the remaining 30 calls within each profile, then the median across profiles.

| Path | First, including import | First, after import | First eight total | Warm call | All 38 total | Extra calls to recover |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| One-shot scalar | 15.460 | 4.365 | 28.200 | 1.142 | 65.330 | No savings |
| Prepared scalar | 19.230 | 4.585 | 22.160 | 0.405 | 35.860 | Reference |
| Four workers | 49.765 | 36.435 | 51.705 | 0.215 | 58.430 | 156 |
| WebGPU | 22.805 | 10.605 | 30.050 | 0.357 | 42.630 | 167 |
| Automatic, scalar and GPU | 24.200 | 4.675 | 34.525 | 0.400 | 45.700 | 2,473 |
| Automatic, workers included | 16.335 | 4.790 | 58.725 | 0.178 | 65.695 | 161 |
| Previous prepared scalar | 19.930 | 6.650 | 23.455 | 0.500 | 39.505 | No savings |

The fastest warm path still took longer than prepared scalar over this 38-query run. Repeating the one-shot API repacks the input each time. Prepared paths pack it once. Median packing for prepared scalar fell from 4.470 to 2.595 ms with a bounded bitmap for dense IDs and exact duplicate checks for sparse IDs. Scalar score and reduction kernels now share compiled code and keep separate execution memory.

**Extra calls** project how many more queries after the first eight would repay the difference versus prepared scalar. Divide the excess at eight by the per-query warm saving and round up. Small differences near the timer resolution make the projection highly uncertain, particularly the 0.005 ms automatic saving. This experiment did not observe a crossover after 38 queries. Calls classified as calibration took 10.320 ms in total for automatic mode and 43.765 ms with workers eligible, including useful work. They are already included in the totals.

## Scope and reproduction

Chrome 159 loaded the module over loopback. Import time varied substantially. Each column is a separate median, so differences of medians need not equal median differences. The dataset was already in memory. The clock excludes launching Chrome, fetching the dataset, rendering and tearing down the scheduler. The after-import measurement covers setup, packing and the first query. Each sample includes a synchronized result. An independent integer scan checked all 1,330 results after timing. The run used seed `0x6982327f` to randomize path order in each block.

From a checkout with generated compute assets and Chrome installed, use new output paths. The optional baseline uses the old scheduler with the exact same generated Wasm and shader module.

```fish
git show 2fe4b9fc4abfb51ab5879cb62e18b982dee91173:apps/dispatch/compute/index.mjs > target/previous-dispatch.mjs
node apps/dispatch/compute/first-use.mjs target/dispatch-cold.json --baseline=target/previous-dispatch.mjs
```

The JSON retains the inputs, selected path, winner, component timings and cumulative latency for each request. Check these SHA-256 identities before comparing results.

| Module | SHA-256 |
| --- | --- |
| Current selector | `945407fb799f502b03986abfe925d70c65eba92afc7035071ade5bc6088c7128` |
| Slime-generated kernels | `10b48d4b5ab88de09d2630cfcda46fa5b702b4c45faa24fde30cee38180d7e11` |
| Previous scheduler | `b4e1366878c3f9431eeaeba3bb014a9468d716289a19ee472d028c9ebed98b5a` |

The separate randomized warm comparison retained its original 0.025 ms timing floor, 30 blocks and 10% median target. The default scalar/GPU comparison met the target in six of six measurable cells. The worker-enabled run met it in four of five. At 4,096 resident points, both automatic and forced modes ran scalar on all measured queries, with 0.030 ms versus 0.025 ms medians. A different worker seed, `1761452194`, passed four of four measurable cells with both 4,096-point cells below the floor. The mixed results preclude a general three-path speed claim.
