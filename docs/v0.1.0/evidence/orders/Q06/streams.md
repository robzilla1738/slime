# Event and signal processing clients

At 04e737c0 the delta_frame control passed and fifteen consumers
had no corresponding package. At e94d51a9 thirty local tests, fifteen
README programs and 105 additional clients at seven sizes passed.
The references use direct summation, enumeration, sorting, and exact
counts. The consumer harness took 0.383 seconds with seed 314702,
Python 3.15.3, macOS arm64 Darwin 27.3 and Slime 34fcce2f.

```sh
export SLIME_BIN="$PWD/target/release/slime"
python3 -B bench/v008/packages/tests/test_streams_consumers.py
for name in delta_zigzag timestamp_gaps event_dedup range_delta prefix_balance barrier_fill window_mode recent_distinct rolling_energy sample_hysteresis threshold_spans run_median moving_average quantile_buckets rate_change; do
    "$SLIME_BIN" test "packages/$name" --offline --no-record
done
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
```

The exact inventory checks correctly reported 293 manifests versus
the previous 268 on this branch. The aggregate inventory, manual,
footprint and offline audit must include the parallel media additions.
Independent reviews, other platforms and external projects remain open.
