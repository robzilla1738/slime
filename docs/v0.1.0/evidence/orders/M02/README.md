# M02 · Gradients of any function

## M02 fixed-window replay on candidate 14

**45 of 50 programs meet the 3× VM step limit.** The four projectile programs now pass this check. Five scalar cases still miss. All 50 passed the VM, JIT and native O3 correctness checks. The performance gate remains open.

| Case | Primal | #448 | C14 | Square root | Fixed window | Final ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `u11_abs` | 2 | 7 | 7 | 7 | 7 | 3.500× |
| `u12_asin` | 2 | 8 | 8 | 8 | 8 | 4.000× |
| `u13_acos` | 2 | 8 | 8 | 8 | 8 | 4.000× |
| `b05_pow` | 2 | 11 | 11 | 11 | 11 | 5.500× |
| `b06_atan2` | 2 | 14 | 13 | 13 | 13 | 6.500× |
| `lp01_proj5_unlim` | 119 | 345 | 345 | 335 | 335 | 2.815× |
| `lp02_proj15_cp512` | 329 | 1,264 | 1,264 | 1,234 | 957 | 2.909× |
| `lp03_proj30_cp1024` | 644 | 2,286 | 2,286 | 2,226 | 1,827 | 2.837× |
| `lp04_proj50_unlim` | 1,064 | 2,865 | 2,865 | 2,765 | 2,765 | 2.599× |

The four reverse columns give VM steps. No primal counts changed. The other 41 programs kept their [earlier counts](#m02-checkpoint-execution-through-448). Each tiny case allows six steps. The [operation counts](#m02-checkpoint-execution-through-448) still apply except that candidate 14 removes one literal absolute value from the scaled atan2 derivative. The remaining atan2 absolute value, scaling, accumulation and ordered operations keep its measured cost at 13 steps.

- Candidate 14 `cb9873ae` includes #447 and #454. The latter folds proven finite literal magnitudes. Reviewer `6e3f7ea6` checked 84 seeded f32 cases including negative zero, subnormal, maximum finite value, infinity and signaling NaN.
- #464 (`b1646dc2`) saves two reverse steps per nonzero square-root derivative by reading a saved struct field in the multiply and assigning the division directly to the result. Both zero seed signs still produce positive zero, and an invalid array index still traps before the branch. The new 17-trip test drops from 354 to 337 JVP steps and 1,000 to 966 VJP steps at 184/192 bytes. Reviewer `f4a5029a` checked 108 seeded f32 results.
- #467 (`c84b3352`) reconstructs one literal multiplication from its original saved value when doing so lets a proven counted loop fit in the replay window. The product keeps its original operand order and precision. A complete window no longer needs wraparound or a refill check. Dynamic bounds, branches and intervening overwrites retain their saved state. The 10-trip test went from 546 to 383 steps and from 256 to 224 bytes. At a 223-byte limit it falls back to three frames and 216 retained bytes.
- [Hosted Windows proof for #459](https://github.com/robzilla1738/slime/actions/runs/53012798380/job/164146558718) at `d9e6de27` passed all 50 programs and the original 2,114→5,665 VM step check. Its VM, JIT and native ratios were 2.83×, 1.65× and 1.945×. This run covers the Windows counter correction before the square-root and fixed-window changes.

Both fixed windows contain a single checkpoint. LP02 now stores 15 complete rows at 464/512 B, up from nine at 496 B. LP03 stores 30 rows at 824/1,024 B, up from 22 at 1,016 B. The measured sizes include the two scalar frames, array storage and fixed tape. Both loops now have 12 blocks and 83 locals. Reviewer `da275319` confirmed 105 f32 comparisons for 17 and 18 unsigned trips, including copies followed by overwrites, signed zero, subnormal and signaling NaN. Its two windows used 92/128 B and 96/128 B.

### Candidate 14 elapsed measurements

The three trees are C14 (`5c8ef6675e13286f3a5b7c0d7ad37cd55d657ccd`), Roots (`77b1c1d0e4f13d2f4368dd486c861cf1042cf12d`) and Window (`00cac5ec65c7d367e1b6f0a6b7d04f9e7a84e4fd`). The broader debug comparison passed 82 checks in 42 suites at `53b45ca91a889923bf5d3ab514ee81c507452ca7` before tightening the new square-root bound. Both new tests then passed again with the tighter bound. Window passed 84 checks across 43 suites. Both passed strict focused Clippy. Each release tree passed ten baseline tests and five repeated runs of the two timing tests.

Measurements use elapsed reverse/primal ratios on a shared Apple Silicon host. The first Roots release build reused a stale library and still reported 5,665 steps. Its measurements are excluded. Recompiling slime-mir gave the expected 5,465 steps, matching debug. The following timing figures include misses and run-to-run variation.

| Build and workload | Debug | Release | Warm median | Warm maximum |
| --- | ---: | ---: | ---: | ---: |
| C14 poly | 2.37× | 2.28× | 2.29× | 2.51× |
| C14 50 trips | 3.05× | 2.92× | 3.03× | 3.37× |
| C14 100 trips | 2.93× | 3.10× | 3.07× | 3.23× |
| C14 backend VM | 2.85× | 3.08× | 2.98× | 3.23× |
| C14 backend JIT | 1.77× | 2.16× | 2.18× | 2.36× |
| C14 native O3 | 2.020× | 1.913× | 2.097× | 2.297× |
| Roots poly | 2.15× | 2.09× | 2.34× | 2.44× |
| Roots 50 trips | 2.87× | 3.03× | 2.73× | 3.13× |
| Roots 100 trips | 2.83× | 2.71× | 3.11× | 3.15× |
| Roots backend VM | 2.74× | 2.92× | 3.00× | 3.32× |
| Roots backend JIT | 1.86× | 2.32× | 2.26× | 2.35× |
| Roots native O3 | 2.194× | 2.206× | 2.115× | 2.231× |
| Window poly | 2.59× | 3.63× | 2.39× | 3.67× |
| Window 50 trips | 3.14× | 3.89× | 3.00× | 3.06× |
| Window 100 trips | 2.87× | 2.71× | 2.90× | 3.33× |
| Window backend VM | 2.83× | 2.89× | 3.20× | 3.65× |
| Window backend JIT | 1.89× | 2.11× | 2.27× | 4.14× |
| Window native O3 | 2.238× | 2.216× | 2.053× | 2.409× |

The paired release probes alternate primal and reverse execution order, using 200 calls per sample across five rounds. Each column reports its own median. The elapsed ratios show which step gains carried through to wall time.

| Build and case | Primal ns | Reverse ns | Ratio median | Ratio maximum |
| --- | ---: | ---: | ---: | ---: |
| C14 LP02 | 27,329.0 | 141,863.1 | 4.846× | 5.689× |
| C14 LP03 | 54,702.7 | 270,249.4 | 5.224× | 5.356× |
| Roots LP02 | 27,345.0 | 118,544.2 | 4.429× | 4.583× |
| Roots LP03 | 57,327.1 | 219,640.2 | 3.916× | 4.095× |
| Window LP02 | 23,864.2 | 79,304.0 | 3.305× | 3.371× |
| Window LP03 | 41,680.0 | 136,407.5 | 3.255× | 3.433× |

### Reproducing the fixed-window comparison

Use the pinned LLVM toolchain and a separate Cargo target directory in each worktree. C14 uses the two baseline suites. The other two trees add the remaining focused suites and strict Clippy. Check that both debug and release runs report 5,665 reverse steps for C14 and 5,465 in both later trees.

```sh
set -e
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=1
for stage in base roots scaled
do
  git worktree add --detach "../m02-c14-$stage" cb9873ae
  (
    cd "../m02-c14-$stage"
    case "$stage" in
      roots) git merge --no-edit b1646dc2 ;;
      scaled) git merge --no-edit c84b3352 ;;
    esac
    git rev-parse 'HEAD^{tree}'
    if [ "$stage" = base ]; then
      cargo test --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1
    else
      set -- --test m02_sqrt_frame
      if [ "$stage" = scaled ]; then set -- "$@" --test m02_scale_replay; fi
      cargo clippy --locked --offline -p slime-mir -p slime-vm -p slime-lower --lib "$@" --test m02_literal_abs --test c7_vm_place_read --test m02_checkpoint_latch --test m02_checkpoint_pinned --test c7_review_loop_join --test m02_checkpoint_jumps --test m02_checkpoint_invariant --test c7_review_post_loop_branch --test c7_review_entry_scalar --test c7_review_two_gains --test m02_replay_multi_overwrite --test c7_review_descending_checkpoint --test c7_review_frame_fields --test m02_checkpoint_compaction --test m02_checkpoint_frames --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_constant_extrema --test m02_scalar_paths --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --no-deps -- -D warnings
      cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape "$@" --test m02_literal_abs --test c7_vm_place_read --test m02_checkpoint_latch --test m02_checkpoint_pinned --test c7_review_loop_join --test m02_checkpoint_jumps --test m02_checkpoint_invariant --test c7_review_post_loop_branch --test c7_review_entry_scalar --test c7_review_two_gains --test m02_replay_multi_overwrite --test c7_review_descending_checkpoint --test c7_review_frame_fields --test m02_checkpoint_compaction --test m02_checkpoint_frames --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_scalar_paths --test m02_constant_extrema --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
    fi
    cargo test --locked --offline --release -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1
    for trial in 1 2 3 4 5
    do
      cargo test --locked --offline --release -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1 fifty_programs_match_richardson_fd reverse_pass_cost_ratio_report_and_budget
    done
  )
done
```

Run the [50-case step probe](#reproduction) and [paired loop probe](#reproduction-through-448) in each worktree. In the fixed-window tree, this additional probe sums the ABI sizes of the actual retained locals and compares them with the planner.

```sh
python3 - <<'PY'
from pathlib import Path
import subprocess
p=Path('target')
src=Path("target/step_audit.rs").read_text().replace('    let fwd = build_forward_jvp(','''
    if name.starts_with("lp02") || name.starts_with("lp03") {
        let f=&m.functions[rev.func_id.index()];
        let kept:usize=f.locals.iter().filter(|l|
            ["__ad_sv_","__ad_pr_","__ad_cp_buf","__ad_win_buf","__ad_exit_fr","__ad_cur_fr","__ad_ret_sv"].iter().any(|n|l.name.starts_with(n))
        ).map(|l|slime_mir::layout::type_size_align(m,&l.ty,slime_mir::LayoutRule::Abi).expect("ABI").0 as usize).sum();
        assert_eq!(kept,rev.stats.estimated_tape_bytes);
        println!("{name} {} slots {} frames {} bytes {} blocks {} locals",rev.stats.checkpoint_slots,rev.stats.window_iters,kept,f.blocks.len(),f.locals.len());
    }
    let fwd = build_forward_jvp(''',1)
Path("target/check_abi.rs").write_text(src)
cmd=['rustc','--edition=2021','-A','unused-imports','-A','dead-code','target/check_abi.rs','-o','target/check_abi']
for out in (p/'debug/build').glob('*/*/out'):
    cmd += ['-L', f'dependency={out}']
for name in ['slime_mir','slime_vm','slime_cranelift','slime_llvm']:
    lib=max((p/'debug/build').glob(f'*/*/out/lib{name}-*.rlib'), key=lambda f:f.stat().st_mtime)
    cmd+=['--extern',f'{name}={lib}']
subprocess.run(cmd,check=True)
subprocess.run(['target/check_abi'],check=True)
PY
```

The Windows diagnostic used this command at the linked revision.

```sh
cargo test --locked --no-fail-fast -p slime-lower --test s07_pool_shutdown --test s07_shutdown_phases --test s07_early_pool_exit --test c7_pool_object --test m02_fifty_backend_parity -- --nocapture --test-threads=1
```

## M02 checkpoint execution through #448

**M02 remains open.** All 50 cases pass the VM, JIT and native O3 correctness comparisons. The combined VM step check passes for **43 of 50**. Every primal count matches [#427](#m02-cost-update-through-427). Only two reverse counts changed.

| Case | Primal | Reverse #427 | Reverse #437 | Reverse #440 | Reverse #448 | Ratio | 3× |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `lp02_proj15_cp512` | 329 | 1,691 | 1,576 | 1,370 | 1,264 | 3.842× | Miss |
| `lp03_proj30_cp1024` | 644 | 3,133 | 2,917 | 2,486 | 2,286 | 3.550× | Miss |

- #437 (`4b45d86e`) joins straight jumps without reordering checked operations. Both loops went from 63 blocks to 43. On a separate 65-trip branch, steps fell from 5,634 to 4,903 and blocks from 81 to 51. The combined tree `237154409e3612b7c2ce46b90bac7b8d441891c7` passed 72 checks. Reviewer `190aa2b7` covered 30 f32 seeded cases and a checked overflow.
- #440 (`8401e79b`) spends more of the original budget on the frame window when one checkpoint and at most one prefix replay cover the proven trip count. LP02 went from 3 slots and 7 frames to 1 slot and 9 frames, using 496/512 B. LP03 went from 7 slots and 15 frames to 1 slot and 22 frames, using 1,016/1,024 B. Both loops now have 38 blocks and 115 locals. Reviewer `e0666f9a` checked unsigned boundaries including 256, 512, 513 and a plan-only u32 maximum. Zero-trip, descending, non-unit stride and unknown bounds retain the online policy.
- #448 (`f2f73c57`) skips redundant markers on complete iterations and avoids retesting the pinned checkpoint on each trip. Both loops now have 30 blocks and 101 locals with unchanged ABI sizes. The 65-trip straight-line control fell from 5,105 steps to 4,578, and its branch control stayed at 6,888. Reviewer `3020bdc9` checked 20 additional f32 seeded cases with an active header, skipped loops and final partial frames.

The five tiny misses each have a 2-step primal, so the 3× allowance is 6 steps including the return. These counts are lower bounds for the current formulas and emitted operations on the measured paths. They do not imply a universal lower bound for all possible derivative algorithms.

| Case | Current steps | Operations |
| --- | ---: | --- |
| `u11_abs` | 7 | Absolute value, two ordered comparisons and branches, then tuple and return. Ordered tests keep signed zero and NaN handling distinct. |
| `u12_asin`, `u13_acos` | 8 each | Intrinsic, square, subtract, square root, divide, +0 accumulation, tuple and return. Even without the accumulation the other operations take 7 steps. |
| `b05_pow` | 11 | Power, five operations for nonzero and finite guards including the branch, divide, multiply, +0 accumulation, tuple and return. |
| `b06_atan2` | 14 | Intrinsic, two absolute values, max, two divisions, two squares, sum, two divisions, +0 accumulation, tuple and return. Scaling keeps extreme inputs safe. |

The guard checks, accumulation order, signed-zero behavior and step accounting remain in force.

### Elapsed ratios through #448

The #440 combined tree `015c376fa917f307d5d244f3e9d17f77d41bbd99` passed 75 debug checks across 38 suites and 16 release checks across four suites. The #448 combined tree `c8029fbdbccfc1f31a71d8ffea760e85b968fe16` passed 77 debug checks across 39 suites and 18 release checks across five suites. Both trees passed focused strict Clippy. Warm medians and maxima include all five repeats on a shared Mac. Separate debug builder native O3 timings were 4.750× and 4.759× respectively.

| Tree and workload | Debug | Release first | Warm release median | Warm release worst |
| --- | ---: | ---: | ---: | ---: |
| #440 VM polynomial, degree 6 | 2.29× | 2.61× | 2.43× | 2.52× |
| #440 VM projectile 50 | 2.90× | 2.56× | 3.15× | 3.51× |
| #440 VM projectile 100 | 2.93× | 3.24× | 3.01× | 3.71× |
| #440 Backend projectile 100, VM | 4.24× | 3.14× | 3.03× | 4.06× |
| #440 Backend projectile 100, JIT | 1.84× | 2.17× | 2.16× | 2.34× |
| #440 Backend projectile 100, native O3 | 2.128× | 2.511× | 2.138× | 2.207× |
| #448 VM polynomial, degree 6 | 2.05× | 2.50× | 2.40× | 2.45× |
| #448 VM projectile 50 | 2.76× | 3.10× | 3.16× | 4.04× |
| #448 VM projectile 100 | 3.06× | 3.99× | 3.07× | 3.50× |
| #448 Backend projectile 100, VM | 3.00× | 3.19× | 3.02× | 3.10× |
| #448 Backend projectile 100, JIT | 1.91× | 2.26× | 2.10× | 2.14× |
| #448 Backend projectile 100, native O3 | 2.024× | 2.584× | 2.201× | 2.211× |

The standard warm VM projectile medians still exceed 3× on both trees. The worst of these warm measurements was 4.06× for #440 backend VM. JIT and native O3 stayed below 3× in the warm series. The standard timing workload uses an unlimited budget, so it does not specifically exercise the checkpoint changes.

An additional release probe timed each bounded VM call for 200 iterations after a warm-up. The five rounds alternated primal and reverse order. The ratios below use the two original fixture inputs. They supplement the standard checks above.

| Case | #440 median | #440 worst | #448 median | #448 worst |
| --- | ---: | ---: | ---: | ---: |
| LP02 | 5.033× | 5.075× | 4.457× | 4.494× |
| LP03 | 4.705× | 4.721× | 4.285× | 4.950× |

### Reproduction through #448

Start at the repository root with the pinned toolchain. Run the [50-case step probe](#reproduction) after each debug build. For #440 omit the final merge and both instances of the extra latch test selector in the debug commands, plus its selector in the release run. For #437 run only the debug commands, stop at `6a528885` and also omit the pinned and reviewer loop-join tests. Both timing series use the corresponding combined tree. They predate the separate VM optimization in [#447](https://github.com/robzilla1738/slime/pull/447).

```sh
git worktree add --detach ../m02-verify-latch d917908b
cd ../m02-verify-latch
for revision in 8ba261ab 2d6413b3 e1b54115 c0dcfb13 c0644575 da23c883 e5b6110b 960a40f7 1c472957 9da574d7 72874ac2 7a2cf088 ab7031fc 53acdff9 96d50479 ce142de2 452a6944 12c78fcb b96406f5 81a5976d a084f471 4b45d86e 9c9a37ba 09a327e9 883bea25 2fb1311b ca2e98be 6a528885 8401e79b 190aa2b7 f2f73c57
do
  git merge --no-edit "$revision" || exit 1
done
git rev-parse 'HEAD^{tree}'
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=1
cargo clippy --locked --offline -p slime-mir -p slime-vm -p slime-lower --lib --test m02_checkpoint_latch --test m02_checkpoint_pinned --test c7_review_loop_join --test m02_checkpoint_jumps --test m02_checkpoint_invariant --test c7_review_post_loop_branch --test c7_review_entry_scalar --test c7_review_two_gains --test m02_replay_multi_overwrite --test c7_review_descending_checkpoint --test c7_review_frame_fields --test m02_checkpoint_compaction --test m02_checkpoint_frames --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_constant_extrema --test m02_scalar_paths --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --no-deps -- -D warnings
cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_checkpoint_latch --test m02_checkpoint_pinned --test c7_review_loop_join --test m02_checkpoint_jumps --test m02_checkpoint_invariant --test c7_review_post_loop_branch --test c7_review_entry_scalar --test c7_review_two_gains --test m02_replay_multi_overwrite --test c7_review_descending_checkpoint --test c7_review_frame_fields --test m02_checkpoint_compaction --test m02_checkpoint_frames --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_scalar_paths --test m02_constant_extrema --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_checkpoint_latch --test m02_checkpoint_pinned --test m02_fifty_backend_parity --test m02_autodiff --test m02_review_adversarial -- --nocapture --test-threads=1 > target/m02-checkpoint-release.log 2>&1
(
for run in 1 2 3 4 5
do
  cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1 fifty_programs_match_richardson_fd reverse_pass_cost_ratio_report_and_budget
done
) > target/m02-checkpoint-warm.log 2>&1
rg 'M02_|test result' target/m02-checkpoint-release.log
tail -4 target/m02-checkpoint-warm.log
```

The [50-case probe](#reproduction) writes `target/step_audit.rs`. Run the following in the same worktree after the release suite and that probe. The final three columns are primal nanoseconds per call, reverse nanoseconds per call and their ratio.

```sh
python3 - <<'PY'
from pathlib import Path
import subprocess
src=Path("target/step_audit.rs").read_text().split("        let count = |n:&str|")[0]
src+=r'''
        if !matches!(name.as_str(),"lp02_proj15_cp512"|"lp03_proj30_cp1024") { continue; }
        let rev=format!("{name}_rev");
        let sample=|key:&str| {
            let mut vm=Vm::new(&m);
            let _ = vm.call_by_name(key,vec![Value::F64(x)]).expect("warm");
            let now=Instant::now();
            for _ in 0..200 {
                std::hint::black_box(vm.call_by_name(key,vec![Value::F64(x)]).expect("call"));
            }
            now.elapsed().as_secs_f64()*5e6
        };
        for round in 0..5 {
            let (p,r);
            if round%2==0 {p=sample(&name);r=sample(&rev);}else{r=sample(&rev);p=sample(&name);}
            println!("{name} {round} {p:.1} {r:.1} {:.3}",r/p);
        }
    }
}
'''
p=Path('target')
(p/'pairs.rs').write_text(src)
cmd=['rustc','-Copt-level=3','-Clto=fat','-Ccodegen-units=1','--edition=2021','-A','unused-imports','-A','dead-code','target/pairs.rs','-o','target/pairs']
for out in (p/'release/build').glob('*/*/out'):
    cmd += ['-L',f'dependency={out}']
for name in ['slime_mir','slime_vm','slime_cranelift','slime_llvm']:
    lib=max((p/'release/build').glob(f'*/*/out/lib{name}-*.rlib'),key=lambda f:f.stat().st_mtime)
    cmd+=['--extern',f'{name}={lib}']
subprocess.run(cmd,check=True)
subprocess.run(['target/pairs'],check=True)
PY
```

## M02 cost update through #427

**M02 remains open.** All 50 programs pass the VM, JIT and native O3 correctness comparisons. The 3× whole-call VM step target still passes for **43 of 50**. All primal counts match [#416](#m02-cost-update-through-416). Only two reverse counts changed.

| Case | Primal | Reverse #416 | Reverse #424 | Reverse #427 | Latest ratio | 3× |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `lp02_proj15_cp512` | 329 | 1,906 | 1,810 | 1,691 | 5.140× | Miss |
| `lp03_proj30_cp1024` | 644 | 3,552 | 3,372 | 3,133 | 4.865× | Miss |

The other five misses are `u11_abs` (2→7), `u12_asin` and `u13_acos` (2→8 each), `b05_pow` (2→11), and `b06_atan2` (2→14), the largest ratio at 7.000×.

- #424 (`81a5976d`) groups stable fields into a single frame write. Reads with a later overwrite before the grouped write remain separate. Against `a6301774`, the 57-trip stable case fell from 4,905 to 4,683 steps. The overwritten control stayed at 4,961. Both retained the 512-byte limit. Independent reviewer `6a528885` checked 36 inputs with earlier fields and intervening writes.
- #427 (`a084f471`) shares one insertion routine between single and multiple loops. Slot zero remains pinned. A buffer of capacity C with stride S fills before iteration C·S. Compaction retains even indices and doubles the stride. C·S is therefore aligned exactly when C is even. The code avoids a second alignment test and writes checked counter arithmetic directly to the local. The generated loops stay shared, with no extra slots or unrolling.

The 33-trip controls at `fd84b59b` had correct results but failed all four cost comparisons. At #427 all 192 primal and derivative pairs pass and every measured loop uses fewer blocks and steps. Independent `ca2e98be` passed 120 seeded f32 comparisons across one to five slots and descending nonunit trip counts.

| Workload | Budget B | Slots | Steps before | Steps after | Blocks before | Blocks after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 33 trips | 96 | 1 | 7,533 | 7,103 | 54 | 51 |
| 33 trips | 256 | 3 | 2,466 | 2,235 | 60 | 57 |
| 33 trips | 320 | 4 | 2,390 | 2,155 | 60 | 57 |
| 3 × 33 trips | 832 | 3, 2 | 15,525 | 14,608 | 193 | 184 |

For the separate 73-trip controls, #424 retained the #416 counts. At #427 pinned, three-slot and four-slot cases measured 59,677, 7,271 and 6,503 steps respectively. The 57-trip stable and overwritten cases took 4,271 and 4,549 steps at the same 512-byte charge.

### Elapsed ratios through #427

Both combined trees passed focused strict Clippy. The #424 tree `6b4582c0c8fe692734b9438b44aa39cb12107109` passed 58 debug checks across 27 suites and 16 release checks across four suites. The #427 tree `4bb124d46c5be30607e877aee730ea0de63d008c` passed 62 debug checks across 28 suites and 20 release checks across five suites. Runs used a shared machine. Warm medians and maxima cover five repeats per tree. The separate uncombined #427 builder run at `47b9f0a1` recorded 4.527× for native O3 in debug.

| Tree and workload | Debug | Release first | Warm release median | Warm release worst |
| --- | ---: | ---: | ---: | ---: |
| #424 VM polynomial, degree 6 | 2.31× | 2.42× | 2.38× | 2.46× |
| #424 VM projectile 50 | 2.89× | 3.20× | 3.20× | 3.28× |
| #424 VM projectile 100 | 2.96× | 3.17× | 3.13× | 3.16× |
| #424 Backend projectile 100, VM | 2.87× | 3.07× | 3.03× | 3.24× |
| #424 Backend projectile 100, JIT | 1.84× | 2.13× | 2.07× | 2.21× |
| #424 Backend projectile 100, native O3 | 2.281× | 2.139× | 2.227× | 2.252× |
| #427 VM polynomial, degree 6 | 2.30× | 2.41× | 2.42× | 2.51× |
| #427 VM projectile 50 | 3.01× | 3.15× | 3.14× | 3.27× |
| #427 VM projectile 100 | 3.06× | 3.33× | 3.15× | 3.43× |
| #427 Backend projectile 100, VM | 3.03× | 3.05× | 3.17× | 3.82× |
| #427 Backend projectile 100, JIT | 1.81× | 2.26× | 2.12× | 2.55× |
| #427 Backend projectile 100, native O3 | 2.231× | 2.162× | 2.242× | 2.392× |

Both trees exceeded the limit for all three VM projectile warm medians. The worst warm ratio was 3.82× on the #427 VM backend. Warm JIT and native O3 measurements stayed below 3×.

### Reproduction through #427

Run from the repository root with the pinned toolchain. Use the [50-case step probe](#reproduction) after the debug build. To check #424 separately, omit the last merge, omit `--test m02_checkpoint_compaction`, and set the job count to two.

```sh
git worktree add --detach ../m02-verify-compaction d917908b
cd ../m02-verify-compaction
for revision in 8ba261ab 2d6413b3 e1b54115 c0dcfb13 c0644575 da23c883 e5b6110b 960a40f7 1c472957 9da574d7 72874ac2 7a2cf088 ab7031fc 53acdff9 96d50479 ce142de2 452a6944 12c78fcb b96406f5 81a5976d a084f471
do
  git merge --no-edit "$revision" || exit 1
done
git rev-parse 'HEAD^{tree}'
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=1
cargo clippy --locked --offline -p slime-mir -p slime-vm -p slime-lower --lib --test m02_checkpoint_compaction --test m02_checkpoint_frames --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_constant_extrema --test m02_scalar_paths --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --no-deps -- -D warnings
cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_checkpoint_compaction --test m02_checkpoint_frames --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_scalar_paths --test m02_constant_extrema --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_checkpoint_compaction --test m02_checkpoint_frames --test m02_fifty_backend_parity --test m02_autodiff --test m02_review_adversarial -- --nocapture --test-threads=1
for run in 1 2 3 4 5
do
  cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1 fifty_programs_match_richardson_fd reverse_pass_cost_ratio_report_and_budget
done
```

Use independent worktrees from the repository root to check the two original failing controls followed by the two reviewer cases.

```sh
git worktree add --detach ../m02-red-frame a6301774
git worktree add --detach ../m02-red-checkpoint fd84b59b
git worktree add --detach ../m02-review-frame 6a528885
git worktree add --detach ../m02-review-checkpoint ca2e98be
(cd ../m02-red-frame && cargo test --locked --offline -p slime-lower --test m02_checkpoint_frames -- --test-threads=1 --nocapture)
(cd ../m02-red-checkpoint && cargo test --locked --offline -p slime-lower --test m02_checkpoint_compaction -- --test-threads=1 --nocapture)
(cd ../m02-review-frame && cargo test --locked --offline -p slime-vm --test c7_review_frame_fields -- --test-threads=1 --nocapture)
(cd ../m02-review-checkpoint && cargo test --locked --offline -p slime-lower --test c7_review_descending_checkpoint -- --test-threads=1 --nocapture)
```

### Replay after a post-loop assignment

The 50 programs missed a separate correctness defect. At x = −0.25 and 33 trips, a loop repeatedly evaluated `y = y * gain + 0.125` with an initial `gain = x * x + 0.25`. Assigning `gain = x + 1` after exit and returning `y + gain` left the primal at 0.9318181818181818 but corrupted replay. The #427 combined tree returned a derivative of 0.8677681080254998.

The first red case `7c3ce2ed` accumulated the two contributions of the square separately. Corrected test `47714040` follows the compiler's existing `t + t` rule for `x * x` before accumulating the result. Its exact reference is `(1 + dy) + (dg * x + dg * x)`, where dy and dg accumulate derivatives of the loop relative to its initial y and gain. At the failing input this gives 0.8677685950413229. The same defect remained after correcting the grouping.

#428 (`ef8574c4`) includes values overwritten after exit when determining the checkpoint layout. At 512 bytes, 70 exact result pairs passed. The overwritten case charged 504 bytes. Its smallest working budget is 112 bytes, comprising three 24-byte frames, 32 bytes of state and an 8-byte return value. A limit of 111 failed with `E_AD_BUDGET_EXCEEDED`. Independent `9c9a37ba` checked 10 f32 VJPs with a conditional write and seed 1.5.

#430 (`47ef56fc`) omits a frame field for an entry-only float that cannot be mutated through a borrow. The red case `889c0cc5` retained a 24-byte frame. The overwritten case kept its exact result and storage checks. Independent `09a327e9` compared 20 f32 VJPs at seed −1.5 and verified that only the unmodified scalar has a smaller frame.

| 512-byte case, 73 trips | Frame B | Window | Charge B | Reverse steps |
| --- | ---: | ---: | ---: | ---: |
| Entry only, #428 | 24 | 12 | 512 | 4,874 |
| Entry only, #430 | 16 | 19 | 512 | 4,507 |
| Overwritten after exit, both | 24 | 12 | 504 | 4,850 |

These two builder branches each passed 35 debug tests across 13 suites and strict Clippy on the affected tests. Their 50 step rows matched the separate #427 builder branch. These measurements are separate from the combined trees above. VM, JIT and native O3 debug elapsed ratios were 2.99×, 1.90× and 4.684× for #428, then 3.09×, 1.65× and 5.260× for #430.

#433 (`883bea25`) verified 120 exact pairs for nested and sequential loops over 0, 1, 2, 7, 33 and 65 trips. The multiple-loop planner already retains all read values that may be changed. At limits of 1,024 and 1,536 bytes, sequential loops charged 1,021 and 1,533 bytes. Nested loops charged 955 and 1,515 bytes.

### Reproduction for the overwrite controls

Start at the repository root. Both red revisions are expected to fail one case. The remaining commands check the fixes and review cases.

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=1
git worktree add --detach ../m02-red-replay-state 47714040
git worktree add --detach ../m02-red-entry-scalar 889c0cc5
(cd ../m02-red-replay-state && cargo test --locked --offline -p slime-lower --test m02_checkpoint_invariant -- --nocapture)
(cd ../m02-red-entry-scalar && cargo test --locked --offline -p slime-lower --test m02_checkpoint_invariant -- --nocapture)
for revision in ef8574c4 47ef56fc
do
  git worktree add --detach "../m02-verify-$revision" "$revision" || exit 1
  (
    cd "../m02-verify-$revision" || exit 1
    cargo test --locked --offline -p slime-lower -p slime-vm -p slime-mir --test m02_checkpoint_invariant --test m02_checkpoint_compaction --test m02_checkpoint_frames --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_ad_alias_and_adj --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_review_adversarial --test m02_autodiff --test m02_fifty_backend_parity --no-fail-fast -- --test-threads=1 --nocapture || exit 1
    cargo clippy --offline --locked -p slime-lower --test m02_checkpoint_invariant --test m02_checkpoint_compaction --test m02_checkpoint_frames --no-deps -- -D warnings
  ) || exit 1
done
git worktree add --detach ../m02-verify-nested 883bea25
(cd ../m02-verify-nested && cargo test --locked --offline -p slime-lower --test m02_replay_multi_overwrite -- --nocapture)
git worktree add --detach ../m02-verify-entry-review 09a327e9
(cd ../m02-verify-entry-review && cargo test --locked --offline -p slime-lower --test c7_review_entry_scalar -- --nocapture)
git worktree add --detach ../m02-verify-exit-branch 9c9a37ba
(cd ../m02-verify-exit-branch && cargo test --locked --offline -p slime-lower --test c7_review_post_loop_branch -- --nocapture)
```

## M02 cost update through #416

**M02 remains open.** All 50 programs still agree with the correctness oracle on VM, JIT and native O3. **43 of 50** now satisfy the 3× whole-call VM step target. All primal counts are unchanged. The table shows all three changes from [#407](#m02-cost-update-through-407).

| Case | Primal | Reverse #407 | Reverse #412 | Reverse #416 | Latest ratio | 3× |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `ag05_borrow_loop_cp` | 41 | 469 | 109 | 109 | 2.659× | Pass |
| `lp02_proj15_cp512` | 329 | 2,070 | 2,070 | 1,906 | 5.793× | Miss |
| `lp03_proj30_cp1024` | 644 | 3,891 | 3,891 | 3,552 | 5.516× | Miss |

The remaining five misses are `u11_abs` (2→7), `u12_asin` and `u13_acos` (2→8 each), `b05_pow` (2→11) and `b06_atan2` (2→14), now the largest ratio at 7.000×.

- #412 (`12c78fcb`) resolves plain local references only inside the block where the borrow was created. The f32 control from `883be372` improved from 543 to 128 reverse steps against 48 primal. Independent `8b43b593` passed 42 seeded combinations, including an intervening write. This extra workload takes 112 steps for 36 primal (3.111×) with 763 bytes charged. It remains over target outside the 50-program matrix.
- #416 (`b96406f5`) computes checkpoint indices from uniform stride after compaction, keeps slot zero pinned and computes the lower window bound once on reverse entry. It preserves the checked arithmetic, replay arrays and memory limits. The generated loop bodies stay shared. Independent `1950dbb3` covered 80 f32 seeded derivatives with one to five checkpoint slots and runtime limits from −1 to 65.

The separate 73-trip series compared with `6090999c` exercises zero trips and boundaries around the checkpoint capacity and replay window.

| Checkpoint slots | Window | Reverse steps before | Reverse steps after | MIR blocks before | MIR blocks after |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 63,763 | 62,679 | 60 | 54 |
| 3 | 7 | 8,781 | 7,825 | 66 | 60 |
| 4 | 9 | 7,921 | 7,033 | 66 | 60 |

### Elapsed ratios through #416

The #412 combined tree `f0bf6f3143aa5c10679b80ef3134d2d39db1554d` passed 53 debug checks across 25 suites. Tree `f7cebd28a48e2f04088d83229e00281a9fc941d1` through #416 passed 56 debug checks across 26 suites and 31 release checks across 11 suites. Both passed strict focused Clippy. These shared-machine measurements include five warm repetitions and use the same workloads as #407. All three VM projectile medians exceeded 3×. The JIT median met the limit but its worst run exceeded 3×.

| Workload | Debug | Release first | Warm release median | Warm release worst |
| --- | ---: | ---: | ---: | ---: |
| VM polynomial, degree 6 | 2.83× | 2.98× | 2.47× | 2.61× |
| VM projectile 50 | 2.93× | 3.31× | 3.08× | 3.35× |
| VM projectile 100 | 3.31× | 3.32× | 3.12× | 3.28× |
| Backend projectile 100, VM | 2.78× | 3.07× | 3.12× | 3.25× |
| Backend projectile 100, JIT | 1.83× | 2.29× | 2.27× | 3.11× |
| Backend projectile 100, native O3 | 2.556× | 2.141× | 2.180× | 2.445× |

### Reproduction through #416

Use the same host and pinned toolchain. Start in the repository root. Run the [50-case step probe](#reproduction) after the debug build. To check #412 separately, omit the last merge and the `m02_checkpoint_lookup` test in the debug commands.

```sh
git worktree add --detach ../m02-verify-replay d917908b
cd ../m02-verify-replay
for revision in 8ba261ab 2d6413b3 e1b54115 c0dcfb13 c0644575 da23c883 e5b6110b 960a40f7 1c472957 9da574d7 72874ac2 7a2cf088 ab7031fc 53acdff9 96d50479 ce142de2 452a6944 12c78fcb b96406f5
do
  git merge --no-edit "$revision" || exit 1
done
git rev-parse 'HEAD^{tree}'
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
cargo clippy --locked --offline -p slime-mir -p slime-vm -p slime-lower --lib --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_constant_extrema --test m02_scalar_paths --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --no-deps -- -D warnings
cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_scalar_paths --test m02_constant_extrema --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff --test m02_checkpoint_lookup --test m02_borrow_schedule --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_fields --test m02_static_series --test c7_review_mixed_tape --test m02_review_adversarial -- --nocapture --test-threads=1
for run in 1 2 3 4 5
do
  cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1 fifty_programs_match_richardson_fd reverse_pass_cost_ratio_report_and_budget
done
```

Run the independent controls starting from the repository root.

```sh
git worktree add --detach ../m02-review-reference 8b43b593
git worktree add --detach ../m02-review-window 1950dbb3
(cd ../m02-review-reference && cargo test --locked --offline -p slime-vm --test c7_review_repeated_references -- --test-threads=1 --nocapture)
(cd ../m02-review-window && cargo test --locked --offline -p slime-vm --test c7_review_window_boundaries -- --test-threads=1 --nocapture)
```

## M02 cost update through #407

**M02 remains open.** The combined tree passes all 50 correctness cases on VM, JIT and native O3. **42 of 50** now meet the whole-call 3× VM step limit. No primal count changed. The table lists every changed reverse count since #401.

| Case | Primal | Reverse through #401 | Reverse through #407 | Latest ratio | 3× |
| --- | ---: | ---: | ---: | ---: | --- |
| `lp06_two_cp1024` | 48 | 717 | 136 | 2.833× | Pass |
| `lp08_nest_cp1536` | 84 | 1,182 | 229 | 2.726× | Pass |
| `ag05_borrow_loop_cp` | 41 | 476 | 469 | 11.439× | Miss |

The borrowed loop remains the largest miss. The other seven are `lp02_proj15_cp512` (329→2,070), `lp03_proj30_cp1024` (644→3,891), `u11_abs` (2→7), `u12_asin` and `u13_acos` (2→8 each), `b05_pow` (2→11) and `b06_atan2` (2→14).

At `8f1aad74`, two new source-level controls took 685 reverse steps for 58 primal and 1,038 for 81. #407 (`452a6944`) computes proven short replay schedules after the bounded planner assigns storage. It writes snapshots directly to their destinations. The same controls now take 129 and 198 reverse steps. Physical storage still totals 1,533 and 1,459 bytes against a 1,536-byte budget. Both refuse eight bytes. The original online replay handles unknown runtime decisions.

Combined tree `6904197756e8190cf222cf2455f85bf16bb98da0` passed focused strict Clippy, 51 debug checks across 24 suites and 26 release checks across nine suites. Independent reviewer `2c23cede` verified 96 f32 seeded calls against a separate recurrence, runtime trip counts, checked overflow in the second loop and four physical arrays with 505 bytes charged under a 512-byte limit.

### Elapsed ratios through #407

The timed workloads retain their earlier step counts. These shared-machine measurements include five warm repetitions. The three VM projectile medians exceed 3×. JIT, native O3 and the VM polynomial stayed below 3× in every warm repetition.

| Workload | Debug | Release first | Warm release median | Warm release worst |
| --- | ---: | ---: | ---: | ---: |
| VM polynomial, degree 6 | 2.36× | 2.82× | 2.49× | 2.72× |
| VM projectile 50 | 2.87× | 3.07× | 3.23× | 3.32× |
| VM projectile 100 | 2.91× | 3.22× | 3.18× | 3.29× |
| Backend projectile 100, VM | 2.98× | 3.10× | 3.17× | 3.24× |
| Backend projectile 100, JIT | 1.84× | 1.57× | 1.92× | 2.82× |
| Backend projectile 100, native O3 | 2.072× | 1.844× | 2.084× | 2.197× |

### Reproduction through #407

Start in the main repository with the pinned toolchain and the commits below. Run the [50-case step probe](#reproduction) from the new worktree after its debug build. Compare the output against the [previous build](#reproduction-through-401).

```sh
git worktree add --detach ../m02-verify-schedule d917908b
cd ../m02-verify-schedule
for revision in 8ba261ab 2d6413b3 e1b54115 c0dcfb13 c0644575 da23c883 e5b6110b 960a40f7 1c472957 9da574d7 72874ac2 7a2cf088 ab7031fc 53acdff9 96d50479 ce142de2 452a6944
do
  git merge --no-edit "$revision" || exit 1
done
git rev-parse 'HEAD^{tree}'
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
cargo clippy --locked --offline -p slime-mir -p slime-vm -p slime-lower --lib --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_constant_extrema --test m02_scalar_paths --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --no-deps -- -D warnings
cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_scalar_paths --test m02_constant_extrema --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff --test m02_checkpoint_schedule --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_fields --test m02_static_series --test c7_review_mixed_tape --test m02_review_adversarial -- --nocapture --test-threads=1
for run in 1 2 3 4 5
do
  cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1 fifty_programs_match_richardson_fd reverse_pass_cost_ratio_report_and_budget
done
```

The following commands reproduce the independent controls from the repository root.

```sh
git worktree add --detach ../m02-review-schedule 2c23cede
cd ../m02-review-schedule
cargo test --locked --offline -p slime-vm --test c7_review_checkpoint_schedule -- --test-threads=1 --nocapture
```

## M02 cost update through #401

**M02 remains open.** All 50 parity programs still pass on VM, JIT and native O3. Thirteen reverse step counts improved. The other 37 stayed unchanged. **40 of 50** meet the 3× whole-call VM step ceiling. The largest miss is now the bounded two-loop case at 717 reverse steps for 48 primal, or 14.938×.

Tree `a07e39bc675dce284c1e0eef349074dcde1f9fb0` adds #400 (`96d50479`) to the #393 build below. It reduces literal guards using IEEE comparisons and keeps runtime Boolean operations. Tree `dbd1a167811aa09e91fe77c861b10a6194baaad7` adds #401 (`ce142de2`), retaining pure asin and acos calls while resolving their arguments before an overwrite. The latter tree passed 49 debug tests in 23 suites, 20 release tests in seven suites and focused strict Clippy. Independent f32 tests in `a2955ce8` match the bounded path bitwise across 315 VJPs with repeated inverse calls and literal powers. Their four-step primal required 17–25 reverse steps.

| Changed case | Primal | Reverse #393 | Reverse #400 | Reverse #401 | #401 / primal | 3× |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `u11_abs` | 2 | 9 | 7 | 7 | 3.500× | Miss |
| `u12_asin` | 2 | 16 | 16 | 8 | 4.000× | Miss |
| `u13_acos` | 2 | 17 | 17 | 8 | 4.000× | Miss |
| `b01_add` | 2 | 4 | 3 | 3 | 1.500× | Pass |
| `b02_sub` | 2 | 4 | 3 | 3 | 1.500× | Pass |
| `b03_mul` | 2 | 4 | 3 | 3 | 1.500× | Pass |
| `b05_pow` | 2 | 31 | 11 | 11 | 5.500× | Miss |
| `b07_frem` | 2 | 4 | 3 | 3 | 1.500× | Pass |
| `b08_fmin` | 2 | 6 | 5 | 5 | 2.500× | Pass |
| `b09_fmax` | 2 | 6 | 5 | 5 | 2.500× | Pass |
| `ag01_struct` | 3 | 5 | 3 | 3 | 1.000× | Pass |
| `ag02_tuple` | 3 | 5 | 3 | 3 | 1.000× | Pass |
| `ag03_array_swap` | 6 | 5 | 3 | 3 | 0.500× | Pass |

All five checkpointed misses in the [earlier 50-case table](#whole-call-vm-steps-through-390) also remain. Four scalar math cases in the table above miss the ceiling. The fifth scalar miss, `b06_atan2`, stayed at 2 primal steps and 14 reverse steps (7.000×) through all three builds. Compare integer counts before rounding.

### Elapsed ratios through #401

The timed workloads have the same step counts as [#390](#instrumented-workloads-through-390). These are separate wall-time measurements on the same shared machine. Part of the five-run series overlapped a build in a second worktree. The first release JIT result exceeded 3×, and all three VM projectile medians exceeded 3×.

| Workload | Debug | Release first | Warm release median | Warm release worst |
| --- | ---: | ---: | ---: | ---: |
| VM polynomial, degree 6 | 1.76× | 2.33× | 2.37× | 2.48× |
| VM projectile 50 | 2.99× | 3.09× | 3.11× | 3.16× |
| VM projectile 100 | 3.59× | 3.17× | 3.16× | 3.41× |
| Backend projectile 100, VM | 3.03× | 3.17× | 3.18× | 3.36× |
| Backend projectile 100, JIT | 1.65× | 3.06× | 2.13× | 2.78× |
| Backend projectile 100, native O3 | 2.165× | 2.211× | 2.141× | 2.198× |

### Reproduction through #401

Start from the [#393 verification tree](#m02-cost-update-through-393). Run the same [50-case step probe](#reproduction) after the debug build. To reproduce the intermediate #400 column, stop after the first merge and use the same debug command without the inverse intrinsic suite.

```sh
git merge --no-edit 96d50479
git merge --no-edit ce142de2
git rev-parse 'HEAD^{tree}'
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
cargo clippy --locked --offline -p slime-mir -p slime-vm --lib --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_constant_extrema --test m02_scalar_paths --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --no-deps -- -D warnings
cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_math --test m02_scalar_fields --test m02_scalar_paths --test m02_constant_extrema --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff --test m02_scalar_intrinsics --test m02_scalar_guards --test m02_scalar_fields --test m02_static_series --test c7_review_mixed_tape -- --nocapture --test-threads=1
for run in 1 2 3 4 5
do
  cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1 fifty_programs_match_richardson_fd reverse_pass_cost_ratio_report_and_budget
done
```

To repeat the independent check on its original branch, start at the repository root.

```sh
git worktree add --detach ../m02-review-intrinsics a2955ce8
cd ../m02-review-intrinsics
cargo test --locked --offline -p slime-vm --test c7_review_intrinsic_powers -- --test-threads=1 --nocapture
```

## M02 cost update through #393

**M02 remains open.** The latest combined tree passes all 50 correctness cases across VM, JIT and native O3. **40 of 50** programs meet the 3× VM step limit. The five scalar math and five checkpointed loop misses in the full table below remain. Power is still the largest ratio at 15.5×.

#393 (`53acdff9`) adds a bounded compile-time trace for small scalar loops under an unlimited memory budget. It keeps each floating-point statement in order. An unknown comparison, overflowing update or excessive trace size selects the original path. The two rows below are the only changes to the preceding 50-case step audit. The other 48 rows and all primal counts are identical.

| Case | Primal | Reverse through #390 | Reverse through #393 | Latest ratio | 3× |
| --- | ---: | ---: | ---: | ---: | --- |
| `lp05_two_unlim` | 48 | 182 | 32 | 0.667× | Pass |
| `lp07_nest_unlim` | 84 | 242 | 45 | 0.536× | Pass |

Tree `fed3e9ad636a1f3ccbe7c6534391ff131034341e` passed strict focused Clippy and 46 debug tests across 21 suites, including exact gradient, runtime bound and checked overflow controls. The additional two-loop polynomial ran in 22 reverse steps for 48 primal. The release and warm timings below apply to the earlier tree through #390.

To reproduce, start from the completed [#390 verification worktree](#reproduction-through-390), run the following and repeat the [step probe](#reproduction). Compare both 50-row outputs.

```sh
git merge --no-edit 53acdff9
git rev-parse 'HEAD^{tree}'
cargo clippy --locked --offline -p slime-mir -p slime-vm --lib --test m02_scalar_math --test m02_scalar_fields --test m02_constant_extrema --test m02_scalar_paths --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --no-deps -- -D warnings
cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_scalar_math --test m02_scalar_fields --test m02_scalar_paths --test m02_constant_extrema --test m02_static_series --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
```

## M02 cost audit through #390

**M02 remains open.** All 50 programs passed the unchanged correctness checks on VM, JIT and native O3. **39 of 50** now run within the 3× whole-call VM step limit. The other 11 include five scalar math cases, five checkpointed loops and one unlimited loop. The largest ratio is 15.5× for power. The slowest warm VM elapsed ratio was 3.35×.

The [order](../../../work/M02.md), [roadmap](../../../ROADMAP.md) and [plan](../../../plan.json) give a 3× cost ceiling without a unit. The original test assertions compare VM steps for a complete reverse call to those for a complete primal call. The same comparison below covers each parity input. Wall time is a separate measurement on the workloads the suite times. No tolerance, operation cost, input or memory budget changed.

### Correctness and storage

Tree `684feabad838865bbc5b8f466e00274f517ebde7` combines the earlier build documented below with #379, #381, #383, #384, #385, #387 and #390 and three independent review commits. On the same M5 Max and toolchain, 44 debug tests in 20 suites and 15 targeted release tests in four suites passed. Focused strict Clippy passed. These are local results on a combined tree.

- #379 reuses scalar intermediates and removes provably redundant operations. #381 reduces proven zero and one trip loops before reverse analysis. The mixed series with signed and unsigned counters improved from 7 → 36 to 7 → 8 steps for zero trips and from 14 → 48 to 14 → 12 for one.
- The first combination of #379 and #381 reported 8 and 16 bytes for the zero and one trip power controls while the actual saved locals occupied zero. Independent three-square controls showed the same mismatch for f32 and f64 at 12 and 24 bytes. #383 charges the remaining snapshots after compaction. #384 checks that the zero-trip mixed case has no loop frames, no tape array and a byte count matching the remaining snapshot copies. Both short mixed cases now report zero bytes. Controls for bounded snapshots and the 256 → 257 transition still pass.
- #385 specializes small scalar branches while retaining checked selector traps. #387 reduces eligible minimum and maximum from 33 to 6 steps for two primal steps. #390 tracks copied fields and static array updates while preserving checked dynamic accesses. The existing array swap now uses 5 reverse steps for 6 primal steps.

### Instrumented workloads through #390

The first three rows are direct VM calls. The other rows use the backend suite's separate 100-trip fixture. JIT and native time the gradient projection wrapper. Measurements were serial on a shared machine. The isolated projectile module still occupies 788 bytes of Mach-O `__TEXT`.

| Workload | Primal → reverse | Step ratio | Debug wall | Release wall first | Five warm release runs, median / worst |
| --- | ---: | ---: | ---: | ---: | ---: |
| VM polynomial, degree 6 | 13 → 30 | 2.31× | 2.20× | 2.43× | 2.41× / 2.43× |
| VM projectile 50 | 1,066 → 2,871 | 2.69× | 3.01× | 3.05× | 3.20× / 3.31× |
| VM projectile 100 | 2,116 → 5,671 | 2.68× | 3.09× | 3.22× | 3.11× / 3.21× |
| Backend projectile 100, VM | 2,114 → 5,665 | 2.68× | 2.99× | 3.03× | 3.05× / 3.35× |
| Backend projectile 100, JIT | — | — | 1.88× | 2.11× | 2.10× / 2.19× |
| Backend projectile 100, native O3 | — | — | 2.150× | 2.282× | 2.189× / 2.292× |

### Whole-call VM steps through #390

The baseline missed 45 cases. The four reverse columns below missed 33, 23, 15 and 11 respectively. All primal counts stayed unchanged. Each column adds the changes through the indicated PR to the previous build. The final decision uses integer counts before rounding.

| Case | Primal | #374 | #384 | #387 | #390 | #390 / primal | 3× |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `u01_neg` | 2 | 4 | 4 | 4 | 4 | 2.000× | Pass |
| `u02_sin` | 2 | 12 | 5 | 5 | 5 | 2.500× | Pass |
| `u03_cos` | 2 | 13 | 6 | 6 | 6 | 3.000× | Pass |
| `u04_tan` | 2 | 15 | 6 | 6 | 6 | 3.000× | Pass |
| `u05_exp` | 2 | 13 | 4 | 4 | 4 | 2.000× | Pass |
| `u07_log` | 2 | 11 | 5 | 5 | 5 | 2.500× | Pass |
| `u08_log2` | 2 | 12 | 6 | 6 | 6 | 3.000× | Pass |
| `u10_sqrt` | 2 | 18 | 6 | 6 | 6 | 3.000× | Pass |
| `u11_abs` | 2 | 19 | 19 | 9 | 9 | 4.500× | Miss |
| `u06_exp2_eq` | 3 | 16 | 6 | 6 | 6 | 2.000× | Pass |
| `u09_log10_eq` | 3 | 14 | 7 | 7 | 7 | 2.333× | Pass |
| `u12_asin` | 2 | 16 | 16 | 16 | 16 | 8.000× | Miss |
| `u13_acos` | 2 | 17 | 17 | 17 | 17 | 8.500× | Miss |
| `b01_add` | 2 | 4 | 4 | 4 | 4 | 2.000× | Pass |
| `b02_sub` | 2 | 4 | 4 | 4 | 4 | 2.000× | Pass |
| `b03_mul` | 2 | 5 | 4 | 4 | 4 | 2.000× | Pass |
| `b04_div` | 2 | 5 | 5 | 5 | 5 | 2.500× | Pass |
| `b05_pow` | 2 | 31 | 31 | 31 | 31 | 15.500× | Miss |
| `b06_atan2` | 2 | 25 | 14 | 14 | 14 | 7.000× | Miss |
| `b07_frem` | 2 | 10 | 4 | 4 | 4 | 2.000× | Pass |
| `b08_fmin` | 2 | 33 | 33 | 6 | 6 | 3.000× | Pass |
| `b09_fmax` | 2 | 33 | 33 | 6 | 6 | 3.000× | Pass |
| `p_poly_1` | 3 | 7 | 6 | 6 | 6 | 2.000× | Pass |
| `p_poly_2` | 5 | 12 | 10 | 10 | 10 | 2.000× | Pass |
| `p_poly_3` | 7 | 17 | 15 | 15 | 15 | 2.143× | Pass |
| `p_poly_4` | 9 | 22 | 20 | 20 | 20 | 2.222× | Pass |
| `p_poly_5` | 11 | 27 | 25 | 25 | 25 | 2.273× | Pass |
| `p_poly_6` | 13 | 32 | 30 | 30 | 30 | 2.308× | Pass |
| `p_poly_7` | 15 | 37 | 35 | 35 | 35 | 2.333× | Pass |
| `p_poly_8` | 17 | 42 | 40 | 40 | 40 | 2.353× | Pass |
| `br01_pos` | 5 | 18 | 18 | 7 | 7 | 1.400× | Pass |
| `br02_neg` | 5 | 18 | 18 | 7 | 7 | 1.400× | Pass |
| `br03_lo` | 5 | 18 | 18 | 7 | 7 | 1.400× | Pass |
| `br04_hi` | 5 | 18 | 18 | 7 | 7 | 1.400× | Pass |
| `br05_switch` | 5 | 19 | 19 | 6 | 6 | 1.200× | Pass |
| `br06_early_ret` | 4 | 22 | 22 | 7 | 7 | 1.750× | Pass |
| `lp01_proj5_unlim` | 119 | 345 | 345 | 345 | 345 | 2.899× | Pass |
| `lp02_proj15_cp512` | 329 | 2070 | 2070 | 2070 | 2070 | 6.292× | Miss |
| `lp03_proj30_cp1024` | 644 | 3891 | 3891 | 3891 | 3891 | 6.042× | Miss |
| `lp04_proj50_unlim` | 1064 | 2865 | 2865 | 2865 | 2865 | 2.693× | Pass |
| `lp05_two_unlim` | 48 | 182 | 182 | 182 | 182 | 3.792× | Miss |
| `lp06_two_cp1024` | 48 | 717 | 717 | 717 | 717 | 14.938× | Miss |
| `lp07_nest_unlim` | 84 | 242 | 242 | 242 | 242 | 2.881× | Pass |
| `lp08_nest_cp1536` | 84 | 1182 | 1182 | 1182 | 1182 | 14.071× | Miss |
| `ag01_struct` | 3 | 26 | 26 | 26 | 5 | 1.667× | Pass |
| `ag02_tuple` | 3 | 20 | 20 | 20 | 5 | 1.667× | Pass |
| `ag03_array_swap` | 6 | 31 | 31 | 31 | 5 | 0.833× | Pass |
| `ag04_imm_alias` | 4 | 25 | 25 | 25 | 6 | 1.500× | Pass |
| `ag05_borrow_loop_cp` | 41 | 476 | 476 | 476 | 476 | 11.610× | Miss |
| `ag06_rosen1d` | 8 | 19 | 17 | 17 | 17 | 2.125× | Pass |

### Reproduction through #390

Start from the repository root with LLVM 23 tools and Rust on the path and the locked dependencies available locally. For the intermediate step columns, stop after `9da574d7` or `7a2cf088` in a separate clean worktree, build the debug parity suite and run the same step probe. The [earlier reproduction](#reproduction) includes the full probe that produces all 50 counts and the isolated object size. Run it in the verification worktree after building the debug suites.

```sh
git worktree add --detach ../m02-verify d917908b
cd ../m02-verify
for revision in 8ba261ab 2d6413b3 e1b54115 c0dcfb13 c0644575 da23c883 e5b6110b 960a40f7 1c472957 9da574d7 72874ac2 7a2cf088 ab7031fc
do
  git merge --no-edit "$revision" || exit 1
done
git rev-parse 'HEAD^{tree}'
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_BUILD_JOBS=2
cargo clippy --locked --offline -p slime-mir -p slime-vm --lib --test m02_scalar_math --test m02_scalar_fields --test m02_constant_extrema --test m02_scalar_paths --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --no-deps -- -D warnings
cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_scalar_math --test m02_scalar_fields --test m02_scalar_paths --test m02_constant_extrema --test m02_short_loop --test m02_scalar_storage --test c7_review_compact_tape --test c7_review_mixed_tape --test c7_review_scalar_seed --test c7_review_trip_boundaries --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff --test m02_scalar_fields --test c7_review_mixed_tape -- --nocapture --test-threads=1
for run in 1 2 3 4 5
do
  cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1 fifty_programs_match_richardson_fd reverse_pass_cost_ratio_report_and_budget
done
```

## Earlier combined build through #374

**Historical result.** All 50 programs agree with the Richardson finite-difference reference on VM, JIT and native O3. The complete reverse function still exceeds three times the primal VM step count on **33 of 50 programs**. The worst ratio is **16.5×** for minimum and maximum. VM elapsed times also exceed 3× on some instrumented workloads.

The [order](../../../work/M02.md), [roadmap](../../../ROADMAP.md) and [plan](../../../plan.json) specify a 3× cost ceiling without specifying a unit. The existing cost tests compare whole-call VM steps. This page preserves that count and reports elapsed ratios separately. The three VM benchmark assertions and the backend projectile assertion pass. They do not cover the cost of every parity case.

### Builds and correctness

The baseline is #370 (`6dbc9389`), including #317 (`dbf49b66`). The combined tree `31ccdb5166075115e5925eea1a565ee88fc63433` adds #374 (`d917908b`), #373 (`8ba261ab`), #371 (`2d6413b3`) and the lint fixes in `e1b54115`. This is a local combination of review branches. The measurements do not assert integration, CI completion or a release decision.

- Apple M5 Max, macOS 27.3.1, Rust 1.100.1, LLVM 23.1.8. Shared machine, serial test threads. All 26 tests across ten suites passed in debug and release. Strict Clippy passed for the focused MIR and VM targets below.
- The 50-case backend suite compares primal values, forward derivatives and reverse derivatives to the VM primal and its Richardson estimate. Each comparison uses the original bound `tol × (1 + max(abs(got), abs(want)))`. Tolerances run from `1e-8` to `1e-5` depending on the case. The separate VM suite covers math operations, IEEE edge cases, negative controls and its own 50 programs.
- #373 versions overwritten scalar values. The independent twelve-square case improved from 115 to 38 reverse steps for 13 primal steps. The linear control fell from 19 to 14 for 13. The shifted recurrence in `7280714e` takes 66 for 33 and agrees bitwise with the bounded path, including signed-zero controls.
- #374 uses fixed stack storage for a proven induction variable with 1–256 trips and at most 16 KiB of frames. Unknown counts and extra counter writes retain the general implementation. Independent case `a0a69eb3` verified exact results for signed and unsigned counters at 0, 1, 7, 255, 256 and 257. The mixed series measured 707 → 1,533 steps at 100, 1,799 → 3,873 at 256 and 1,806 → 4,662 at 257. Short cases miss the ceiling at **7 → 36** for zero and **14 → 48** for one.
- #371 defers redundant NaN checks to the tuple result only for proven arithmetic producers. A raw payload must still survive a direct return. The isolated projectile module's Mach-O `__TEXT` size declined from 2,321 to 788 bytes with the combined changes.

### Tape accounting

The controls at `336fcbdc` exposed five failures before #370. A 512-byte plan reported 462 bytes while omitting 320 bytes of saved values and 13 bytes for control and the saved result. Additional checks exposed a 56-byte estimate for a 64-byte loop peak, acceptance of an 11-byte budget for 12 bytes, an acyclic 16-byte estimate for 20 bytes and a 504-byte estimate for 512 bytes with a saved return.

#370 reserves the saved values, return and branch history before allocating checkpoint storage. The 512-byte request now fails closed. A 1,024-byte request uses 937 bytes comprising 604 bytes of frames, 320 bytes of saved values and 13 bytes of control and return storage. The tests cover exact and one-byte-short budgets, triangular nesting, sequential loops, aliases and immutable projections. Unsupported mutable borrowed replay remains rejected.

### Instrumented workloads

Each entry shows whole-call steps. Wall columns are reverse elapsed time divided by primal elapsed time. The first three rows are VM benchmarks. The backend suite uses a separate projectile fixture with two fewer primal steps. JIT and native measure its gradient projection wrapper, while VM measures the direct tuple result. No elapsed measurements were taken per row of the 50-case table.

| Workload | Primal | Reverse before → after | Steps after | Debug wall before → after | Release wall first | Five warm release runs, median / worst |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| VM polynomial, degree 6 | 13 | 39 → 32 | 2.46× | 2.38× → 2.42× | 2.57× | 2.54× / 2.62× |
| VM projectile 50 | 1,066 | 3,074 → 2,871 | 2.69× | 2.98× → 2.95× | 3.06× | 3.12× / 3.22× |
| VM projectile 100 | 2,116 | 6,074 → 5,671 | 2.68× | 3.11× → 2.96× | 2.95× | 3.10× / 3.14× |
| Backend projectile 100, VM | 2,114 | 6,068 → 5,665 | 2.68× | 3.44× → 2.92× | 3.02× | 3.11× / 3.13× |
| Backend projectile 100, JIT | — | — | — | 104.14× → 1.70× | 2.14× | 2.10× / 2.19× |
| Backend projectile 100, native O3 | — | — | — | 5.278× → 2.447× | 2.159× | 2.194× / 2.219× |

### All 50 programs by VM steps

The baseline missed 45 of 50. The combined build misses 33. All primal counts stayed unchanged. Each call uses a fresh VM at the same input as the parity suite and includes every operation through return. Pass requires reverse ≤ 3 × primal, evaluated before rounding. This column describes performance only.

| Case | Primal | Reverse before | Reverse after | After / primal | 3× |
| --- | ---: | ---: | ---: | ---: | --- |
| `u01_neg` | 2 | 10 | 4 | 2.000× | Pass |
| `u02_sin` | 2 | 12 | 12 | 6.000× | Miss |
| `u03_cos` | 2 | 13 | 13 | 6.500× | Miss |
| `u04_tan` | 2 | 15 | 15 | 7.500× | Miss |
| `u05_exp` | 2 | 13 | 13 | 6.500× | Miss |
| `u07_log` | 2 | 11 | 11 | 5.500× | Miss |
| `u08_log2` | 2 | 12 | 12 | 6.000× | Miss |
| `u10_sqrt` | 2 | 18 | 18 | 9.000× | Miss |
| `u11_abs` | 2 | 19 | 19 | 9.500× | Miss |
| `u06_exp2_eq` | 3 | 16 | 16 | 5.333× | Miss |
| `u09_log10_eq` | 3 | 14 | 14 | 4.667× | Miss |
| `u12_asin` | 2 | 16 | 16 | 8.000× | Miss |
| `u13_acos` | 2 | 17 | 17 | 8.500× | Miss |
| `b01_add` | 2 | 10 | 4 | 2.000× | Pass |
| `b02_sub` | 2 | 10 | 4 | 2.000× | Pass |
| `b03_mul` | 2 | 11 | 5 | 2.500× | Pass |
| `b04_div` | 2 | 11 | 5 | 2.500× | Pass |
| `b05_pow` | 2 | 31 | 31 | 15.500× | Miss |
| `b06_atan2` | 2 | 25 | 25 | 12.500× | Miss |
| `b07_frem` | 2 | 10 | 10 | 5.000× | Miss |
| `b08_fmin` | 2 | 33 | 33 | 16.500× | Miss |
| `b09_fmax` | 2 | 33 | 33 | 16.500× | Miss |
| `p_poly_1` | 3 | 14 | 7 | 2.333× | Pass |
| `p_poly_2` | 5 | 19 | 12 | 2.400× | Pass |
| `p_poly_3` | 7 | 24 | 17 | 2.429× | Pass |
| `p_poly_4` | 9 | 29 | 22 | 2.444× | Pass |
| `p_poly_5` | 11 | 34 | 27 | 2.455× | Pass |
| `p_poly_6` | 13 | 39 | 32 | 2.462× | Pass |
| `p_poly_7` | 15 | 44 | 37 | 2.467× | Pass |
| `p_poly_8` | 17 | 49 | 42 | 2.471× | Pass |
| `br01_pos` | 5 | 18 | 18 | 3.600× | Miss |
| `br02_neg` | 5 | 18 | 18 | 3.600× | Miss |
| `br03_lo` | 5 | 18 | 18 | 3.600× | Miss |
| `br04_hi` | 5 | 18 | 18 | 3.600× | Miss |
| `br05_switch` | 5 | 19 | 19 | 3.800× | Miss |
| `br06_early_ret` | 4 | 22 | 22 | 5.500× | Miss |
| `lp01_proj5_unlim` | 119 | 368 | 345 | 2.899× | Pass |
| `lp02_proj15_cp512` | 329 | 2070 | 2070 | 6.292× | Miss |
| `lp03_proj30_cp1024` | 644 | 3891 | 3891 | 6.042× | Miss |
| `lp04_proj50_unlim` | 1064 | 3068 | 2865 | 2.693× | Pass |
| `lp05_two_unlim` | 48 | 182 | 182 | 3.792× | Miss |
| `lp06_two_cp1024` | 48 | 717 | 717 | 14.938× | Miss |
| `lp07_nest_unlim` | 84 | 242 | 242 | 2.881× | Pass |
| `lp08_nest_cp1536` | 84 | 1182 | 1182 | 14.071× | Miss |
| `ag01_struct` | 3 | 26 | 26 | 8.667× | Miss |
| `ag02_tuple` | 3 | 20 | 20 | 6.667× | Miss |
| `ag03_array_swap` | 6 | 31 | 31 | 5.167× | Miss |
| `ag04_imm_alias` | 4 | 25 | 25 | 6.250× | Miss |
| `ag05_borrow_loop_cp` | 41 | 476 | 476 | 11.610× | Miss |
| `ag06_rosen1d` | 8 | 27 | 19 | 2.375× | Pass |

### Reproduction

Use Rust and LLVM 23 tools on the path, cached locked dependencies and separate clean target directories. The following commands start at the repository root.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
git worktree add --detach ../m02-before 6dbc9389
git worktree add --detach ../m02-combined d917908b
cd ../m02-combined
git merge --no-edit 8ba261ab
git merge --no-edit 2d6413b3
git merge --no-edit e1b54115
git rev-parse 'HEAD^{tree}'
cargo test --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
cargo test --release --locked --offline -p slime-lower -p slime-mir -p slime-vm --test c7_review_m02_tape --test c7_review_m02_cost --test c7_m02_budget --test c7_m02_triangular --test m02_saved_tape --test m02_counted_tape --test m02_autodiff --test m02_review_adversarial --test m02_fifty_backend_parity --test m02_ad_alias_and_adj --no-fail-fast -- --test-threads=1 --nocapture
cargo clippy --locked --offline -p slime-mir -p slime-vm --lib --test m02_counted_tape --test c7_review_m02_cost --test c7_review_m02_tape --no-deps -- -D warnings
for run in 1 2 3 4 5
do
  cargo test --release --locked --offline -p slime-lower -p slime-vm --test m02_fifty_backend_parity --test m02_autodiff -- --nocapture --test-threads=1 fifty_programs_match_richardson_fd reverse_pass_cost_ratio_report_and_budget
done
(
  cd ../m02-before
  cargo test --locked --offline -p slime-lower -p slime-vm --test c7_m02_budget --test m02_autodiff --test m02_fifty_backend_parity -- --test-threads=1 --nocapture
)
```

Run this in each of the two worktrees after the debug builds. The helper copies the suite's case builder into the target directory. It measures both entry points and emits the isolated projectile module for the size comparison.

```sh
python3 - <<'PY'
from pathlib import Path
import subprocess
src=Path("crates/slime-lower/tests/m02_fifty_backend_parity.rs").read_text()
projectile=src[src.index("    let proj100_fid ="):src.index('    verify_all(&mut m).unwrap_or_else', src.index('    let proj100_fid ='))]
src = src[:src.index("    let mut vm = Vm::new(&m);")]
start=src.index("#[test]")
src=src[:start]+"fn main() {" + src[src.index("{",start)+1:] + """
    for (name, x, _, _, _, _, _) in cases {
        let count = |n:&str| {
            let mut vm=Vm::new(&m);
            vm.call_by_name(n,vec![Value::F64(x)]).expect("valid call");
            vm.steps
        };
        let p=count(&name);
        let r=count(&format!("{name}_rev"));
        println!("{name} {p} {r} {:.3}",r as f64/p as f64);
    }
    let mut m=Module::new("bench");
""" + projectile + """
    verify_all(&mut m).expect("valid benchmark");
    let opts=CodegenOptions{target:Target::Native,opt_level:OptLevel::O3,..Default::default()};
    fs::write("target/projectile.ll",emit_module(&m,&opts).expect("emit").llvm_ir).expect("write");
}
"""
p=Path("target")
(p/"step_audit.rs").write_text(src)
cmd=['rustc','--edition=2021','-A','unused-imports','-A','dead-code','target/step_audit.rs','-o','target/step_audit']
for out in (p/'debug/build').glob('*/*/out'):
    cmd += ['-L', f'dependency={out}']
for name in ['slime_mir','slime_vm','slime_cranelift','slime_llvm']:
    lib=max((p/'debug/build').glob(f'*/*/out/lib{name}-*.rlib'), key=lambda f:f.stat().st_mtime)
    cmd+=['--extern',f'{name}={lib}']
subprocess.run(cmd,check=True)
subprocess.run(['target/step_audit'],check=True)
PY
clang -Wno-override-module -O3 -c target/projectile.ll -o target/projectile.o
llvm-size target/projectile.o
```

Run the tape breakdown at the baseline.

```sh
python3 - <<'PY'
from pathlib import Path
import subprocess
src=Path("crates/slime-lower/tests/c7_m02_budget.rs").read_text()
src=src[src.index("use slime_lower"):src.index("#[test]")]+src[src.index("fn saved_nonlinear_values"):].replace("fn saved_nonlinear_values_between_loops_are_also_tape()", "fn probe(limit: usize)").replace("    let limit = 512;","")
src=src.replace('            return;', '            println!("limit={limit} rejected: {err}"); return;')
src=src.replace('    assert!(\n        frames', '''    let control = bytes("__ad_tb_") + bytes("__ad_tl_") + bytes("__ad_ret_sv");
    println!("limit={limit}: frames={frames}, saved={saved}, control={control}, total={estimated}");
    assert_eq!(frames + saved + control, estimated);
    assert!(
        frames''')
src+='\nfn main(){for limit in [256, 384, 512, 1024, 4096] {probe(limit);}}\n'
p=Path("target")
(p/"tape_measure.rs").write_text(src)
cmd=['rustc','--edition=2021','-A','unused-imports','target/tape_measure.rs','-o','target/tape_measure']
for out in (p/'debug/build').glob('*/*/out'):
    cmd += ['-L', f'dependency={out}']
for name in ['slime_lower','slime_mir']:
    lib=max((p/'debug/build').glob(f'*/*/out/lib{name}-*.rlib'), key=lambda f:f.stat().st_mtime)
    cmd+=['--extern',f'{name}={lib}']
subprocess.run(cmd,check=True)
subprocess.run(['target/tape_measure'],check=True)
PY
```

Run the following from the repository root to reproduce the earlier accounting failures and the two independent post-change checks. The first test command should fail on five cases.

```sh
git worktree add --detach ../m02-red 336fcbdc
git worktree add --detach ../m02-review-scalar 7280714e
git worktree add --detach ../m02-review-mixed a0a69eb3
(cd ../m02-red && cargo test --locked --offline -p slime-lower -p slime-vm --test c7_m02_budget --test m02_saved_tape --test m02_autodiff --no-fail-fast)
(cd ../m02-review-scalar && cargo test --locked --offline -p slime-vm --test c7_review_scalar_bits -- --nocapture)
(cd ../m02-review-mixed && cargo test --locked --offline -p slime-vm --test c7_review_mixed_tape -- --nocapture)
```

---

## Historical R1, R2 and closure evidence

These earlier results apply to the revisions named below. The candidate measurements above supersede the earlier scope and cost statements.

Earlier status — **PR #183 (`f6591a3c`) merged into `v0.1.0/integration`; post-Candidate #2 (`dcf92ece`) closure fixes verified on E2B Linux x86-64 (`rustc 1.101.0` / `clippy 0.1.101`)**.

- Base branch commit: `30925b19` (`origin/v0.1.0/integration` moved to `40822126` post-PR #184; clean `merge-tree` verified before R2 submission).
- R1 implementation commit: `5ea6eeb689ce906ff95f0116348bd29dac338bca` / R1 submitted commit: `6f5ea0b56269ce75602380510091ff080a54f19e` (returned for 8 concrete defects).
- Machines / toolchains:
  - R1: Apple Silicon macOS (serialized Mac Slot #33), `rustc 1.100.1 (20ddd0171 2026-11-25)`.
  - R2: E2B Linux x86-64 (`slime-linux-x64-v2`, auto-killed), `rustc 1.101.0 (4fe83d837 2026-12-22)`, `clippy 0.1.101 (4fe83d837d 2026-12-22)`.
- Zero `boat.dev` calls; main checkout untouched.

## Scope delivered

1. **MIR automatic differentiation engine** (`crates/slime-mir/src/autodiff/`, exposed via `pub mod autodiff;` in `crates/slime-mir/src/lib.rs`):
   - `mod.rs`: public API (`differentiate_function`, `differentiate_module_fn`, `build_forward_jvp`, `build_reverse_vjp`, `build_reverse_grad`), `DiffMode`, `MemoryBudget`, `AutodiffOptions`, `AutodiffError` (`E_AD_*`), `AutodiffStats`, `AutodiffReport`.
   - `types.rs`: tangent/cotangent type mapping, shadow `@copy` struct synthesis skipping non-differentiable integer/bool metadata fields, mixed-tuple mapping, direct plain-local `emit_accum_into`, `Mat4` index-projection `emit_tangent_add`, and zero-value helpers.
   - `effects.rs`: effect-based safety gating reusing `slime_mir::semantics::infer_mir_contracts` and `slime_mir::ops::table`, call-graph acyclicity/recursion checks, `@fast_math` rejection under `strict_ieee`, forward activity fixpoint, mutable `ColumnsView` rejection, and piecewise/bitcast rejection checks.
   - `cfg.rs`: predecessors, reachability, dominators, natural loops, upward-exposed `loop_entry_live_locals`, single-exit normalization, and bounded direct-callee inlining.
   - `derivatives.rs`: strict IEEE-754 forward and reverse rules for all differentiable `BinOp`, `UnOp`, `CastKind`, and math `MirIntrinsic` (`FAsinF32`, `FAcosF32`, `FAsinF64`, `FAcosF64`) ops, including overflow/underflow-safe `atan2` scaling, `fdiv` quotient rule without `b*b`, `pow(-2, 3)` without calling `log(-2)`, `sqrt(0)` zero-seed guard, `frem` truncation derivative, signed-zero/NaN-aware `fmin`/`fmax` matching `slime_mir::semantics`, and `Mat4` index projections matching `verify/function.rs`.
   - `budget.rs`: `binomial_saturating`, Griewank-Walther `revolve_split`, ABI byte sizing via `slime_mir::layout::type_size_align`, and `plan_loop_budget`.
   - `forward.rs`: forward-mode JVP transformer handling loops, branches, `SwitchInt`, structs, tuples, arrays, vectors, matrices, direct scoped-borrow (`Ref`/`Slice`/`ColumnsView`) bindings without non-`@copy` temps, immutable `ColumnsView` projections (via parallel per-column tangent slice params), and non-recursive direct calls.
   - `reverse.rs`: reverse-mode VJP/`grad` transformer using pure stack locals for acyclic functions, bundled per-block `Columns<Frame>` tapes + minimal multi-pred `pred_tape` (with inlined `Goto` predecessor pushes) for cyclic `MemoryBudget::Unlimited` functions (including entry self-loops), and fixed-size stack checkpoint/window arrays with online stride-doubling compaction for single-loop `MemoryBudget::Bytes` functions. Initializes `scalar_saved` locals in `init_bb`, scopes single-block non-loop shadow borrows inside `rev_blocks[b]` so mutable loans never overlap `exit_bb` (`adj_ret = seed`) or `epilogue`, deduplicates per-block saved plain locals, elides redundant `__ad_svt` copies for unmutated locals, tracks block-local logically-zero adjoints, emits direct plain-local accumulations (`x * x` via exact IEEE-754 `(g * x) + (g * x)`), handles self-updates (`a = a +/- b`, `a = b - a`), and uses path-compressed refcounted single-def/single-use adjoint aliases (`preserve_on_release`).
2. **Standard library module** (`std/grad.slime`):
   - Registered as `StdLayer::Freestanding` slot 55 in `crates/slime-stdlib/src/lib.rs` (updated `ALL_MODULES` assertions `55 -> 56` and `Freestanding` count `11 -> 12` in `crates/slime-stdlib/tests/stdlib_check.rs`, `source_no_tests.rs`, `stdlib_dedup_review.rs`).
   - Provides `@no_alloc` `Dual`/`Dual64`/`DualVec2`/`DualVec3`, `GradResult`/`GradResult64`, `binomial_saturating`, `revolve_split`, `fits_memory_budget`, `central_diff_f64`, `richardson_diff_f64`, `grad_close_f64`, `grad_close_f32`, and 3 inline tests.
3. **Tests added**:
   - `crates/slime-stdlib/tests/m02_grad_runtime.rs`: executes `std/grad.slime` inline tests on `slime-vm` at W32 and W64.
   - `crates/slime-vm/tests/m02_autodiff.rs`: every math op (`f32`/`f64`/`asin`/`acos`/casts) + IEEE-754 edge cases + 50 distinct MIR programs (`p01..p50`, plus `vec_add_sub_div_neg_len` and `mat4_matmul_id` adjoint identity checks) + 10 effect/safety gating negative controls + checkpointing vs unlimited parity + `E_AD_BUDGET_EXCEEDED` + reverse-pass cost ratio assertion (`step_ratio <= 3.0`).

## Round 2 fixes (addressing all 8 review defects)

1. **`reverse.rs` + `cfg.rs` (`Call { dst }` & indirect `&mut` writes):** `record_term_defs` added to `written_in_block`, `written_anywhere`, `may_overwrite`, and `check_written_after`; `collect_indirectly_mutated_locals` forces saving and invalidates `last_snap` across `*r = ...`, `s[i] = ...`, and `Swap` through scoped borrows.
2. **`reverse.rs` (`emit_rev_intrinsic_call` reused slots):** switched from `n.slots.first()` to `SavedBundle::from_need(need, load_saved).unary`.
3. **`reverse.rs` + `cfg.rs` + `budget.rs` (checkpointing soundness & ABI budget):** added `saved_ret` snapshot copied at `exit_bb` before any replay; computed `post_blocks` forward from `lp.body` (rejecting re-entry into `lp.header` or non-post `exit_bb`) and routed bypass edges via `rev_post_targets`; rejected `ColumnsView`/`Borrow`/`Subslice` aliases in checkpoint mode; updated `loop_entry_live_locals` to `record_stmt_plain_defs`/`record_term_plain_defs`; updated `loop_mutates_borrowed_state` to check `Terminator::Call`; added `struct_abi_bytes` + actual array ABI size check against `MemoryBudget::Bytes`; re-checked `cur_iter % cp_stride == 0` after compaction doubles `cp_stride`.
4. **`reverse.rs` (mixed-tuple borrow, loop `Subslice`, scoped-borrow lifetime):** handled all `Projection::{Deref, Field, Index, Downcast}` variants while tracking `cur_ty` (pushing tuple `Field` only when `cnt > 1`); rejected loop-internal `Subslice` with `E_AD_ALIASED_VIEW`; propagated `Rvalue::Use` scoped-borrow aliases; scheduled single-block non-loop shadow borrows right before their first reverse use (`rev_stmt_shadows[(b, last_use_si)]`) so exclusive loans never overlap root reads/writes between `def_si` and `last_use_si`, `exit_bb`, or `epilogue`.
5. **`forward.rs` (callee `ColumnsView` arity & inactive borrow arg):** introduced `CalleeTanSpec` (`Vec<(usize, Option<u32>)>`) forwarding per-column tangent slices by position; rejected inactive scoped-borrow callee arguments instead of emitting `ConstValue::Unit`.
6. **`effects.rs` (`compute_activity` backward propagation):** propagated activity backward through mutable `Subslice`, `ColumnsProject`, `BufferView`, `Use` of mutable `Ref`/`Slice`/`ColumnsView`, and `Terminator::Call` mutable borrow args.
7. **`effects.rs` (effect-gating gaps):** rejected `Rvalue::TableGetMut` (`E_AD_EFFECTFUL`) and checked `ColumnsView { mutable: true }` on all root and callee params (`E_AD_ALIASED_VIEW`).
8. **`std/grad.slime` (IEEE-754 `Dual::min`/`max` + `Dual64`):** matched `extrema_selector` on `NaN` and `-0.0`/`+0.0` (via `1.0 / x < 0.0`); added `abs`/`min`/`max`/`floor`/`ceil`/`round` to `Dual64`. Added `r2_review_defect_regressions` (7 cases) in `crates/slime-vm/tests/m02_autodiff.rs` and `dual min max preserve ieee754 nan and signed zero` in `std/grad.slime`.

## Empirical verification results (R2, E2B Linux x86-64 `slime-linux-x64-v2`)

```sh
cargo test --locked -p slime-mir --lib
cargo test --locked -p slime-vm --test m02_autodiff -- --nocapture
cargo test --locked -p slime-stdlib --test m02_grad_runtime --test stdlib_check --test source_no_tests --test stdlib_dedup_review
cargo clippy --locked -p slime-mir -p slime-stdlib -p slime-vm --no-deps --all-targets -- -D warnings
```

```sh
bash tools/check_docs_codeblocks.sh
```

| Suite | R2 Result (`rustc 1.101.0`, Linux x86-64) |
| --- | --- |
| MIR library | **PASS** (`23 passed; 0 failed`, `0.19s`, 0 warnings) |
| VM autodiff | **PASS** (`7 passed; 0 failed`, `0.69s`, 0 warnings; incl. `r2_review_defect_regressions`) |
| Grad runtime | **PASS** (`1 passed; 0 failed`, `0.07s`) |
| Standard library sources | **PASS** (`2 passed; 0 failed`, `0.59s`) |
| Standard library validation | **PASS** (`5 passed; 0 failed`, `3.40s`; formatter round-trip + all bundled tests) |
| Standard library duplication | **PASS** (`3 passed; 0 failed`, `0.54s`) |
| Strict Clippy | **PASS** (0 warnings, 0 errors, `13.23s`) |
| Documentation blocks | **PASS in R1** (`95 slime code blocks: check=11, run=47, compile_fail=37, ignore=0`, zero `.slime` doc blocks modified in R2). Inside E2B v2 its internal `--offline` cargo call stopped on uncached `allocator-api2 v0.2.22`. |

### Reverse-pass cost ratio before vs after optimization (`reverse_pass_cost_ratio_report_and_budget`)

| Program | Before (initial Mac Slot #33 run) | R1 (Mac Slot #33) | R2 (E2B Linux x86-64) | Primal steps | Reverse steps | Step ratio | Bound (`<= 3.00x`) |
| --- | --- | --- | --- | ---: | ---: | ---: | --- |
| `poly_deg6` (degree-6 polynomial) | `103` steps (`7.92x`), wall `4.51x` | `39` (`3.00x`), wall `2.44x` | **`39` (`3.00x`), wall `2.34x`** | `13` | `39` | **`3.00x`** | PASS |
| `projectile_50` (50-step 2D Euler ODE w/ drag + `sqrt`) | `7411` steps (`6.95x`), wall `5.93x` | `3074` (`2.88x`), wall `2.72x` | **`3074` (`2.88x`), wall `2.45x`** | `1066` | `3074` | **`2.88x`** | PASS |

### Earlier R1 Mac Slot #33 notes

- R1 also ran `v03_review_simd_adversarial`, `v03_simd_runtime`, and `module_editions` (all PASS). Pre-existing unrelated failure: `v05_stdlib::v05_std_modules_check_clean_and_pass_tests_zero_alloc` failed on untouched `std/http.slime` W32 lowering (`E0319`: integer literal out of range for `usize` at byte offset `36684..36709`).

### Checkpointing parity (`memory_budget_checkpointing_matches_unlimited_exactly`)

- Tested `projectile` at `steps = 5, 20, 60` under `MemoryBudget::Bytes(512 | 1024 | 2048)` vs `MemoryBudget::Unlimited`:
  - Exact bit-identical primal output (`to_bits()` equality).
  - Reverse gradient matches `Unlimited` within `1e-12` abs/rel tolerance.
  - `estimated_tape_bytes <= budget`, `checkpointed_loops == 1`, `tape_is_stack_only == true`.
  - `MemoryBudget::Bytes(8)` returns `E_AD_BUDGET_EXCEEDED`.

## Review gates (`A01`, `A24`)

| Gate | Applicable rows / evidence |
| --- | --- |
| `A01` (MIR soundness, borrow/ownership, verification) | Every generated forward/reverse function in `m02_autodiff.rs` (math ops, 50 programs incl. branches/`SwitchInt`/loops/nested loops/structs/tuples/`Swap`/arrays/refs/`ColumnsView`/`Vec*`/`Mat4`/calls, and checkpointed loops) passes `slime_mir::verify_all` with zero diagnostics. Negative controls confirm `E_AD_EFFECTFUL`, `E_AD_FAST_MATH`, `E_AD_RECURSION`, `E_AD_NON_DIFF_OP`, `E_AD_UNSUPPORTED_TYPE`, `E_AD_ALIASED_VIEW`, and `E_AD_BUDGET_EXCEEDED`. |
| `A24` (Strict IEEE-754 & determinism) | Zero `@fast_math` emission; `@fast_math` inputs rejected under `strict_ieee`; `pow(-2, 3) == 12.0`, `pow(0, 1) == 1.0`, `pow(0, 2) == 0.0`, `pow(0, 0) == 0.0`, `atan2` safe at `1e200`/`1e-200`, `sqrt(0)` with zero seed gives `0.0`, `fmin`/`fmax` preserve signed-zero tie-breaking and canonical qNaN, `x * x` reverse uses exact IEEE-754 `(g * x) + (g * x)`. |

## Closure fixes (branch `v0.1.0/fix/m02-closure` off `dcf92ece`)

1. **`reverse.rs` (`last_use_si` terminator scan + reborrow alias tracking):** extended single-block non-loop shadow borrow scheduling to scan `bb.terminator` via `record_term_reads`/`record_term_defs` (emitting `rev_term_shadows[b]` before `emit_rev_intrinsic_call`), and to follow `Rvalue::Borrow`/`Rvalue::Subslice` chains (falling back to `shadow_by_pos` if a derived alias escapes the block). Added regressions `term_only_borrow_shadow` and `term_chained_reborrow_shadow` in `closure_regressions_terminator_shadow_and_budget_frames`.
2. **`m02_autodiff.rs` (`p40` / `p41` VM execution):** replaced verify-only checks with VM wrapper execution (`run_p40_fwd`/`run_p40_rev` for immutable `&f64` param, `run_p41_fwd`/`run_p41_rev` for immutable `ColumnsView` projection param using `ColumnsNew`/`ColumnsPush`/`ColumnsProject`/`Subslice`), verifying bit-identical primal outputs and `1e-12` gradient match for both forward JVP and reverse `grad`.
3. **`budget.rs` + `reverse.rs` (`MemoryBudget::Bytes` scalar frames & multi-loop accounting):** reserved `2 * eff_frame` bytes for scalar `iter_frame` (`__ad_cur_fr`) and `exit_frame` (`__ad_exit_fr`) inside `plan_loop_budget`, included both locals in `actual_peak_bytes` in `build_checkpointed_reverse`, extracted `loop_frame_and_state_bytes` using `topo_sort_subset` (matching `build_checkpointed_reverse`'s exact field order/padding), and updated the multi-loop/nested `E_AD_BUDGET_EXCEEDED` path to sum per-loop ABI frame, state, and scalar frame bytes instead of hardcoding `8 B`. Added assertions in `memory_budget_checkpointing_matches_unlimited_exactly` and `closure_regressions_terminator_shadow_and_budget_frames`.
4. **`m02_autodiff.rs` (`projectile_100` cost assertion):** extended `reverse_pass_cost_ratio_report_and_budget` with `projectile_100` (`step_ratio <= 3.00x`) and recorded both debug and release wall-clock ratios below.
5. **R2 review fixes (addressing PR #219 R1 `#1942`):**
   - `reverse.rs`: added `shadow_captures` + `shadow_capture_locals` (zero-initialized in `init_bb`, assigned at `si` in `fwd_blocks[b]`) to snapshot non-const `Projection::Index(il)` locals in `Rvalue::Borrow` and non-const `start`/`end` operands in `Rvalue::Subslice` before deferred terminator/reverse shadow borrows run; forced `Type::Ref { mutable: true, inner }` on local immutable `&T` shadow adjoint refs (fixing pre-existing `E_TYPE_MISMATCH`/`E_MUTABILITY`); aligned multi-loop `E_AD_BUDGET_EXCEEDED` accounting with `fb.max(4)` / `sb.max(4)`; emitted `rev_term_shadows` using `bb.terminator.span()`.
   - `budget.rs`: replaced saturating arithmetic and `loop_buf_limit * 2 / 5` with `checked_mul(2)` / `checked_add` (`E_AD_BUDGET_EXCEEDED` on overflow), `limit - scalar_frame_bytes`, and `((loop_buf_limit as u128) * 2 / 5) as usize`.
   - `m02_autodiff.rs`: added `term_borrow_index_overwritten`, `term_subslice_start_overwritten`, `term_two_imm_aliases`, and `plan_loop_budget` `usize::MAX` overflow/underflow checks.

### Closure verification results (E2B Linux x86-64 `slime-linux-x64-v2`, `rustc 1.101.0`, `clippy 0.1.101`)

```sh
cargo test --locked -p slime-mir --lib
cargo test --locked -p slime-vm --test m02_autodiff -- --nocapture
cargo test --locked -p slime-vm --test m02_review_adversarial -- --nocapture
cargo test --locked --release -p slime-vm --test m02_autodiff reverse_pass_cost_ratio_report_and_budget -- --nocapture
cargo clippy --locked -p slime-mir -p slime-vm --no-deps --all-targets -- -D warnings
```

| Suite | Result |
| --- | --- |
| MIR library | **PASS** (`24 passed; 0 failed`, `0.20s`) |
| VM autodiff | **PASS** (`8 passed; 0 failed`, `2.00s`; `p40`/`p41` executed in VM + closure regressions) |
| VM adversarial review | **PASS** (`4 passed; 0 failed`, `0.01s`) |
| VM release cost | **PASS** (`1 passed; 0 failed`, `0.37s`) |
| Strict Clippy | **PASS** (`0 warnings, 0 errors`, `8.94s`) |

| Program (closure run `iqiq4g6qa1h7gmy4ogm4x`) | Primal steps | Reverse steps | Step ratio (`<= 3.00x`) | Debug wall ratio | Release wall ratio |
| --- | ---: | ---: | ---: | ---: | ---: |
| `poly_deg6` | `13` | `39` | **`3.00x`** | `2.43x` | `2.56x` |
| `projectile_50` | `1066` | `3074` | **`2.88x`** | `3.06x` | `2.96x` |
| `projectile_100` | `2116` | `6074` | **`2.87x`** | `3.42x` | `3.02x` |

Note: E2B sandboxes `ix24njtwr9xh1xj0ck64j` (initial run caught `E_COPY_NON_COPY` on `r_adj` in the new `p40` test wrapper; fixed via `Operand::Move`) and `iqiq4g6qa1h7gmy4ogm4x` (R1 all green) were both auto-killed (`E2B_KILLED`). R2 verification (`ij6dxfhtjei1hmqwl2w6z`, auto-killed, `E2B_EXIT=0`): `slime-mir --lib` **24/24** (`0.19s`), `m02_autodiff` **8/8** (`2.15s`, debug cost ratios `poly_deg6` `3.00x / 1.80x wall`, `projectile_50` `2.88x / 2.43x wall`, `projectile_100` `2.87x / 3.17x wall`), `m02_review_adversarial` **4/4** (`0.02s`), strict Clippy **0w/0e** (`10.22s`). No `.md` files scanned by `tools/check_docs_codeblocks.sh` (`skills/slime/SKILL.md`, `docs/spec/**`, `docs/book/**`) were modified.

## Historical closure limits before PR #317

- **Surface syntax wired (`v0.1.0/fix/m02-grad-syntax` off Cand #3 `f5646d35`):** Proposed syntax `let (loss, slope) = grad(simulate)(launch_angle)` is now wired end-to-end across `slime-hir` (`BuiltinSym::FnGrad`), `slime-check` (`calls/mod.rs`, `checker/access.rs`), and `slime-lower` (`grad.rs`, `mir_lower.rs`, `core/types.rs`, `calls/direct.rs`) onto `slime_mir::autodiff::build_reverse_grad` (user `fn grad` / locals still shadow `BuiltinSym::FnGrad` via `paths.rs`). Active ref/view/struct/mixed-tuple/generic/method targets are explicitly rejected with `E_AD_*` diagnostics. E2E testing also uncovered and fixed two real bugs in `crates/slime-mir/src/autodiff/reverse.rs`: pre-write `SavedExpr::{Lhs, Rhs, Unary}` snapshots now copy (`copy_saved_operand`), acyclic non-entry locals are saved to `init_bb`-initialized slots (preventing `MaybeMoved` at reverse joins), and `remap_stmt_basic` converts `Operand::Move` to `Operand::Copy` on `Copy` types (`map_primal_operand`). Verified on E2B `slime-linux-x64-v2` (`i99qq76xp068ohbpdqq3f`): `clippy` 5 crates **0w/0e**, `m02_grad_syntax` **2/2** (check + VM + JIT + native `--release` + 12 diagnostics), `m02_autodiff` **8/8**, `m02_review_adversarial` **4/4**, `m02_grad_runtime` **1/1**, `stdlib_check` **5/5**, `map_explain_e2e` **3/3**. Note: `docs/spec` refresh awaits post-freeze regeneration.
- **Bounded memory mode scope:** `MemoryBudget::Bytes` checkpointing targets single-loop value-state functions (now accounting for scalar `iter_frame` + `exit_frame` alongside `cp_buf` + `win_buf`); nested loops, multi-loop CFGs, and loops mutating borrowed `Ref`/`Slice` state honestly fail with `E_AD_BUDGET_EXCEEDED` reporting per-loop ABI frame/state/scalar-frame byte totals instead of exceeding the memory budget.
- **Cost-ratio scope:** Step ratios stay at or below `3.00x` (`poly_deg6` `3.00x`, `projectile_50` `2.88x`, `projectile_100` `2.87x`). Wall-clock ratios depend on `ColumnsPush`/`ColumnsPop` frame overhead vs scalar ALU cost in `slime-vm`: release builds measured `2.56x` (`poly_deg6`), `2.96x` (`projectile_50`), and `3.02x` (`projectile_100`), while unoptimized debug builds measured `2.43x` / `3.06x` / `3.42x` (previous R2 run measured `2.45x` on `projectile_50`). Wall-clock ratio is therefore reported rather than gated as a hard `<= 3.0x` debug assertion. Programs dominated by expensive reverse guards (e.g., `FPow`, `FMin`/`FMax` tie-breaks) or dynamic `Columns` resizing can exceed `3x`.
- **Prior `v05_stdlib` failure resolved:** PR #196 (`56efc0ef`, `ci-platform-team PR-B`) fixed the unrelated W32 `E0319` failure in `std/http.slime` on `v0.1.0/integration` (`dcf92ece`). `M02` makes zero edits to `std/http.slime` or `v05_stdlib.rs`.
- **Test-file hygiene note:** Earlier `slime-vm` test `m02_autodiff.rs` `.unwrap_err()` calls were replaced with `.expect_err(...)` so `clippy -D warnings` passes cleanly across `slime-mir`, `slime-stdlib`, and `slime-vm`.

## Addendum — Wave 1D (`v0.1.0/feat/w1d-backend-m02-v04-t07-v02-b05`)

- **Nested `grad(...)` DAG lowering (`crates/slime-lower/src/grad.rs`):** replaced the blanket `calls_any_grad_stub` rejection with topological bottom-up differentiation via `reachable_grad_stubs` (innermost `grad` callee first; recursive/mutually recursive cycles still fail closed with `E_AD_UNSUPPORTED_OP`). Verified MSRV-1.80-safe (`map_or` instead of `is_none_or`).
- **Stale ledger notes confirmed resolved on base:** `rev_term_shadows` already handles terminator-position borrows in both `checkpoint_borrow.rs:342-355` and `general.rs:516-547`; `p40_ref_param` and `p41_columns_view` already execute on `slime-vm` (`crates/slime-vm/tests/m02_autodiff.rs:1309-1310,1410-1411`).
- **Verified (`Darwin arm64`):** `cargo test --locked --offline -p slime-lower --test m02_nested_grad` **1/1 ok** (`0.01s`), `clippy --no-deps -p slime-lower --lib --test m02_nested_grad -- -D warnings` **0w/0e**.
- **Still open:** `MemoryBudget::Bytes` loops mutating borrowed `Ref`/`Slice` projections, enum/recursive-struct `grad` params, and higher-order autodiff through generated reverse-pass ops where MIR autodiff returns `E_AD_*`.
