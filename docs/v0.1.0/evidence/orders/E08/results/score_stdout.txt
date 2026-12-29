# E08 held-out scoring summary

Build: `e8ad4a5199444104dbb438b076c63d1f2884a703-178aabaddc22`; host: `darwin-arm64`; raw rows: 37200; trials per cell: 31

## Rule weights (nonnegative least squares on 17 train kernels x 6 train sizes = 102 cells)

Features: `1`, `n/1e6`, `n*ops/1e8`, `n*loads/1e8`, `n*strided/1e8`, `n*log2(n)/1e8`

| Backend | w0 | w1 | w2 | w3 | w4 | w5 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| scalar | 0 | 0 | 1.6347e+08 | 0 | 0 | 0 |
| simd | 0 | 0 | 3.68703e+07 | 0 | 8.60893e+06 | 0 |
| cores | 54003.6 | 0 | 1.33385e+07 | 2.87839e+06 | 3.11384e+07 | 0 |
| gpu | 326428 | 745559 | 1.16755e+07 | 0 | 3.63675e+07 | 0 |

## Evaluation subsets

| Subset | Cells | Winner acc | <=1.10 | Geo ratio vs cell oracle | Max ratio | Total vs best fixed total | Fixed choice |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `train_in_sample` | 102 | 0.598 | 0.716 | 1.2299 | 6.946 | 0.5502 | simd |
| `primary_holdout_unseen_kernel_and_size` | 52 | 0.558 | 0.654 | 1.2446 | 3.519 | 0.5575 | simd |
| `holdout_kernels_seen_sizes` | 78 | 0.628 | 0.756 | 1.1615 | 6.740 | 1.2818 | simd |
| `seen_kernels_holdout_sizes` | 68 | 0.515 | 0.632 | 1.2486 | 4.775 | 0.3598 | simd |
| `holdout_kernels_all_sizes` | 130 | 0.600 | 0.715 | 1.1941 | 6.740 | 0.5961 | simd |
| `all_cells_including_train` | 300 | 0.580 | 0.697 | 1.2184 | 6.946 | 0.4468 | simd |

## Fixed-choice controls on primary holdout (13 unseen kernels x 4 unseen sizes = 52 cells)

| Backend | Geomean ns | Total ns |
| --- | ---: | ---: |
| scalar | 42254.0 | 856504685.4 |
| simd | 21908.3 | 267253766.6 |
| cores | 336648.6 | 144832846.9 |
| gpu | 1051986.8 | 235309426.1 |

Best fixed choice by geometric mean: `simd`; global best fixed backend for 1000-call comparator: `simd`.

## A11 burst ratios on primary holdout (cold includes setup once and all trial calls; warm has no setup)

| Mode | Burst | Temp | Aggregate ratio | Bootstrap upper 95% | Worst cell | p95 cell | <=1.10 frac |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| rule | 1 | cold | 0.3796 | 0.7625 | 2.613 | 1.526 | 0.808 |
| rule | 1 | warm | 0.1740 | 0.7493 | 1.906 | 1.515 | 0.885 |
| rule | 8 | cold | 0.1997 | 0.7505 | 1.994 | 1.517 | 0.846 |
| rule | 8 | warm | 0.1740 | 0.7493 | 1.906 | 1.515 | 0.885 |
| rule | 38 | cold | 0.1794 | 0.7495 | 1.925 | 1.515 | 0.885 |
| rule | 38 | warm | 0.1740 | 0.7493 | 1.906 | 1.515 | 0.885 |
| rule | 1000 | cold | 1.2780 | 1.4869 | 3.520 | 3.004 | 0.654 |
| rule | 1000 | warm | 1.2822 | 1.4910 | 3.519 | 3.004 | 0.654 |
| trial1_sample | 1 | cold | 12.8698 | 81.2589 | 4215306.589 | 3977486.000 | 0.000 |
| trial1_sample | 1 | warm | 2.2192 | 7.8044 | 38160.667 | 24826.961 | 0.019 |
| trial1_sample | 8 | cold | 1.8491 | 10.8014 | 526913.598 | 497186.625 | 0.038 |
| trial1_sample | 8 | warm | 0.5178 | 1.6157 | 4770.958 | 3104.047 | 0.231 |
| trial1_sample | 38 | cold | 0.6062 | 2.8375 | 110929.426 | 104671.658 | 0.096 |
| trial1_sample | 38 | warm | 0.3259 | 0.9171 | 1005.202 | 654.094 | 0.346 |
| trial1_sample | 1000 | cold | 2.1083 | 3.3539 | 13454.352 | 8425.081 | 0.077 |
| trial1_sample | 1000 | warm | 2.0393 | 3.2798 | 100.581 | 34.956 | 0.288 |
| trial1_median | 1 | cold | 12.4064 | 77.8382 | 4204674.104 | 3953229.299 | 0.000 |
| trial1_median | 1 | warm | 1.7559 | 3.8250 | 11481.657 | 9672.295 | 0.000 |
| trial1_median | 8 | cold | 1.6695 | 10.1565 | 525584.700 | 494154.126 | 0.038 |
| trial1_median | 8 | warm | 0.3382 | 0.9480 | 1435.884 | 1209.311 | 0.231 |
| trial1_median | 38 | cold | 0.4586 | 2.5533 | 110649.805 | 104032.866 | 0.115 |
| trial1_median | 38 | warm | 0.1783 | 0.6231 | 302.902 | 254.839 | 0.519 |
| trial1_median | 1000 | cold | 1.0856 | 1.1641 | 13401.851 | 8410.549 | 0.231 |
| trial1_median | 1000 | warm | 1.0119 | 1.0173 | 31.869 | 24.038 | 0.615 |

