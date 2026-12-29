# E08 post-hoc supplementary analysis

Primary pre-registered results are in `summary.md` / `summary.json`. This file only adds sensitivity and exploratory checks from the same saved raw trials.

## Fixed choices against per-cell oracle (primary holdout, median)

| Backend | Winner acc | <=1.10 | Geo ratio | Max ratio | Total ns |
| --- | ---: | ---: | ---: | ---: | ---: |
| scalar | 0.077 | 0.231 | 2.1554 | 21.870 | 856504685.4 |
| simd | 0.769 | 0.808 | 1.1176 | 5.923 | 267253766.6 |
| cores | 0.096 | 0.154 | 17.1727 | 4651.293 | 144832846.9 |
| gpu | 0.058 | 0.058 | 53.6625 | 26214.109 | 235309426.1 |

Pre-registered rule total = 148989890.6 ns; minimum-total fixed backend is `cores` (144832846.9 ns), ratio 1.0287.

## Fallback selection against median oracle (primary holdout)

| Fallback | Winner acc | <=1.10 | Geo ratio | Max ratio | Picks |
| --- | ---: | ---: | ---: | ---: | --- |
| `trial1_sample_vs_median_oracle` | 0.577 | 0.635 | 1.2676 | 5.923 | {'scalar': 8, 'simd': 31, 'cores': 9, 'gpu': 4} |
| `trial1_median_vs_median_oracle` | 1.000 | 1.000 | 1.0000 | 1.000 | {'simd': 40, 'cores': 5, 'scalar': 4, 'gpu': 3} |

## Minimum-statistic sensitivity (primary holdout)

| Analysis | Winner acc | <=1.10 | Geo ratio | Max ratio |
| --- | ---: | ---: | ---: | ---: |
| `preregistered_rule_vs_min_oracle` | 0.788 | 0.846 | 1.0474 | 1.762 |
| `posthoc_min_refit_vs_min_oracle` | 0.731 | 0.788 | 1.1151 | 4.849 |
| `posthoc_min_refit_vs_median_oracle` | 0.462 | 0.558 | 1.3580 | 3.519 |

## Host noise: minimum / median ratio per backend across 300 cells

| Backend | Median min/median | p10 min/median |
| --- | ---: | ---: |
| scalar | 0.621 | 0.247 |
| simd | 0.527 | 0.218 |
| cores | 0.379 | 0.203 |
| gpu | 0.602 | 0.316 |

## Exploratory simple rules trained only on the training split

- `median` threshold grid best on train: `gpu if n >= 262144 and ops >= 20 else simd`; train cells within10=0.892, geo=1.0671; holdout within10=0.769, geo=1.1260, max=2.973.
- `median` size-majority from train: size-majority from train kernels: {"16": "simd", "64": "simd", "256": "simd", "1024": "simd", "4096": "simd", "16384": "simd", "65536": "simd", "262144": "simd", "1048576": "simd", "8388608": "simd"}; holdout within10=0.808, geo=1.1176, max=5.923.
- `min` threshold grid best on train: `cores if n >= 262144 and ops >= 1 else simd`; train cells within10=0.931, geo=1.0332; holdout within10=0.827, geo=1.0530, max=1.762.
- `min` size-majority from train: size-majority from train kernels: {"16": "simd", "64": "simd", "256": "simd", "1024": "simd", "4096": "simd", "16384": "simd", "65536": "simd", "262144": "cores", "1048576": "cores", "8388608": "cores"}; holdout within10=0.827, geo=1.0530, max=1.762.

## Ten largest pre-registered rule misses on primary holdout

| Kernel | Size | Winner | Rule pick | Ratio | Scalar ns | SIMD ns | Cores ns | GPU ns |
| --- | ---: | --- | --- | ---: | ---: | ---: | ---: | ---: |
| smooth | 262144 | simd | cores | 3.518 | 97917 | 53041 | 186625 | 1451708 |
| quadratic | 262144 | simd | cores | 3.202 | 365125 | 48416 | 155041 | 1167708 |
| heavy_sel24 | 262144 | simd | cores | 3.004 | 1531250 | 366167 | 1099792 | 861375 |
| heavy_chain40 | 262144 | simd | cores | 2.960 | 1864334 | 455541 | 1348375 | 1354166 |
| cond_chain | 8388608 | simd | cores | 2.890 | 19722833 | 2373250 | 6859166 | 17299833 |
| absdiff | 8388608 | simd | cores | 2.511 | 3856000 | 2326750 | 5841625 | 12309542 |
| gather_reverse | 8388608 | simd | cores | 2.202 | 5230500 | 2285375 | 5032708 | 7061041 |
| sub | 8388608 | simd | cores | 2.069 | 3141541 | 1984542 | 4105583 | 8395875 |
| quadratic | 8388608 | simd | cores | 1.823 | 8458042 | 2212250 | 4033625 | 15584750 |
| gather_stride7 | 8388608 | simd | cores | 1.598 | 7439166 | 7061083 | 11285291 | 20746458 |

## Primary holdout oracle winners by size

| Size | Scalar | SIMD | Cores | GPU |
| ---: | ---: | ---: | ---: | ---: |
| 64 | 1 | 12 | 0 | 0 |
| 4096 | 2 | 11 | 0 | 0 |
| 262144 | 1 | 10 | 2 | 0 |
| 8388608 | 0 | 7 | 3 | 3 |

