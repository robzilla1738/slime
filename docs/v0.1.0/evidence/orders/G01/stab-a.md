# Stab-A · GPU race checking, pipeline reductions and MIR verification

The code at `894a5136` was tested after merging integration `68a02adc` at `27472a8a0ef863c770c45988d9ebe2d0b78c71ef`. Tests landed first at `8a4c2cd8` and `f9088165`. This is focused evidence for a stabilization repair. It makes no new acceptance or release claim.

## Before

The interrupted run on `5e616e42` reported a false CopyRemoval trap-order mismatch in the physics widget for both B03 app tests, missing output from a direct tail reduction in G02, and 1,510 lines in the K02 bounds analyzer, over H09's 1,500 limit. It also reported a separate G01 inactive-branch capability error. The standard library GPU sweep took 490.89 seconds in that earlier run. Its recorded SHA-256 was `4ab78b39010740df644be60052f370d94544ef6ae3710e8e31d0787467cd41e4`. The failing run's log hash was `447b21e80488db3c45bc363eb77f802e6c2191d04cd463219d8f3d09a80e0984`.

The resumed worktree had a partial reduction fix. Testing that implementation with the new controls passed the valid initializer case and failed the invalid `i64` combiner on `i32` data. The local log hash was `3b92ff9e7d8fa4bc261d0616ef3519898dd63fd425f6d4e337d0c56328bc76bc`.

## Reproduction

Apple M5 Max, macOS 27.3.1 arm64, Rust and Cargo 1.100.1, Homebrew LLVM 23.1.8, Z3 5.5.0. Use the prior base for the original tests, the proof commit for the added cases and the merged commit for the fixed behavior. The following commands use fish and an isolated Cargo target directory.

```fish
set -gx PATH /opt/homebrew/opt/llvm@23/bin (rustup which rustc | xargs dirname) $PATH
set -gx DYLD_FALLBACK_LIBRARY_PATH (rustc --print sysroot)/lib:/usr/local/lib:/usr/lib
set -gx CARGO_TARGET_DIR (pwd)/target
set -gx CARGO_BUILD_JOBS 4
set -gx CARGO_PROFILE_DEV_DEBUG 0
set -gx CARGO_INCREMENTAL 0
cargo test --locked --no-fail-fast -p slime-gpu --test stab_a_race_check_scaling --test workgroup_and_exclusivity -p slime-lower --test b03_apps_equiv --test b03_review_adversarial --test g01_compute_graph --test g02_review_graph_layout_adversarial --test g02_reduce_combiners --test g07_w2b_fusion --test h09_split_guard -p slime-mir --test k02_bounds --test b03_planted_faults --test b03_opt_passes
cargo clippy --locked -p slime-gpu -p slime-mir -p slime-lower --lib --test stab_a_race_check_scaling --test g02_reduce_combiners -- -D warnings
cargo test --locked -p slime-lower --no-fail-fast --test g01_check_gpu_source --test g01_std_56_gpu_sweep
```

## Results

- All 47 tests in the first command passed in 30.08 seconds including compilation. Strict Clippy passed in 6.38 seconds. Log hashes were `0ee855dd495fd0169a62b78074004777ee4be9e0af8556c7b0f6bfb24f8847b9` and `944a7cbe5b0b17aa7a8288421d828d2ae60b874a11d911c8d71c3997dd718caf`.
- Five GPU race cases passed in under 0.01 seconds, including 30 nested loops, 15 helpers, a missing barrier, a colliding write and a repeated helper with a changed argument. The cache compares every input state field before reusing the resulting epoch and locals. It keeps both loop iterations.
- G02 retains a typed nonzero initializer and correctly promotes the direct reduction output. Incorrect types, unsupported callbacks and nonliteral seeds do not emit a reduction. The G07 graph and VM fusion controls passed.
- Both B03 app checks passed with the copied integer's symbolic value carrying the strict bound. The 300 planted optimizer faults were caught. H09 and all nine K02 bound tests passed. The machine stack parser is in its own module, retaining both public import paths.
- The standard library GPU sweep passed in 98.85 seconds. Its earlier time and this one were collected under different load, so they are observations only. Additional G01 log SHA-256 was `27ae132be3940cbf8258fa6c5aa52a485987d4101868c64f81d1bf4cc49ae32f`.
- The additional G01 command still exits with a failure on `rejects_all_hir_expr_variants_root_inferred_caps_and_view_receivers`. The inactive branch incorrectly requires Console on the base and this branch. [PR #603](https://github.com/robzilla1738/slime/pull/603) addresses this separate checker issue. Retest that case on the combined revision before integration.

The production diff spans six files with 345 insertions and 177 deletions, including the stack module extraction. No qualified size, memory or timing comparison was made. Cross-platform CI, physical-device qualification and the full gate remain open.

## Review return · implicit identities

The independent reviewer found that multiplying without an explicit initial value started from zero. Regression `81707774` reproduced the wrong scalar VM result of 0 for 2 × 3 × 5. The two explicit-seed and refusal controls passed.

```fish
cargo test --locked -p slime-lower --test g02_reduce_combiners
cargo test --locked -p slime-lower --test g02_reduce_combiners --test g01_compute_graph --test g01_round2_regressions --test g01_review_graph_adversarial --test g02_review_graph_layout_adversarial --test g07_w2b_fusion --test g07_review_spruce_w2b_adversarial --no-fail-fast
cargo clippy --locked -p slime-gpu -p slime-mir -p slime-lower --lib --test stab_a_race_check_scaling --test g02_reduce_combiners -- -D warnings
```

With `592a0c48` the 23 graph tests passed, including multiplication returning 30, an explicit zero returning 0, positive minima, negative maxima, bit masks, prefix products and a negative seed. Floating bitwise operations fail with and without a seed. The test build took 7.38 seconds and scoped Clippy passed in 4.51 seconds. SHA-256 log hashes were `1e35c73b00de1837f075305db004b145374c48cbf4caa042a98562e934975945` before and `78ef92ab0a44205ad1397e38b4f5ddf32331bcea7a5768cef361051a1035b0ad` after. The revised production diff contains 402 insertions and 216 deletions. The open qualification work above still applies.
