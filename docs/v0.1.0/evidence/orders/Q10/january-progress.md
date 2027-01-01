# January 1 implementation checks

These staging merges include independent cases. No order is being accepted here. The combined branch starts from the code at `34fcce2f` in [#609](https://github.com/robzilla1738/slime/pull/609). Development and integration are still at `68a02adc`.

| Staged merge | Work | Focused proof and remaining scope |
| --- | --- | --- |
| 48023371 | [#610](https://github.com/robzilla1738/slime/pull/610) | [Operand snapshots](operand-order.md) preserve the value before the next side effect. Six failures fixed, seven cases green across VM, JIT and native. |
| 89e263b1, b6883c4e | [#611](https://github.com/robzilla1738/slime/pull/611), [#617](https://github.com/robzilla1738/slime/pull/617) | [20 caller-buffer libraries](../Q06/README.md). Review found a range sum that failed on an unrelated overflowing prefix. All 6,441 intervals of a 113-element input now agree with the oracle. |
| a2c0915d, e75c24b4, 13544acc | [#612](https://github.com/robzilla1738/slime/pull/612), [#616](https://github.com/robzilla1738/slime/pull/616), [#618](https://github.com/robzilla1738/slime/pull/618) | [VP8 inter pictures and H.264 I/P](../D09/README.md). The independent AVC client compared 17 additional cropped, two-slice frames with repeated IDR refresh against FFmpeg byte for byte. |
| 2665eaad, 92ace377 | [#613](https://github.com/robzilla1738/slime/pull/613), [#615](https://github.com/robzilla1738/slime/pull/615) | [Rust](../Z01/README.md) mutually recursive siblings and [other languages](../Z02/README.md) multi-file imports. Review caught Go grouped declarations and verified the fix. 10,812 of 14,390 production functions generate no migration diagnostics, up from 10,637. Whole-package validation remains outstanding. |
| 366e4e26 | [#614](https://github.com/robzilla1738/slime/pull/614) | [Self-hosting](../Z03/README.md) arithmetic, slices, generic copies and same-named sibling types. Independent review caught an incorrect copy of an owned value. The corrected checker emits E0403. |

## Reproduction

macOS 27.3 arm64, Rust 1.100.1, Python 3.15, LLVM 23, FFmpeg 9.1. The first group ran on 366e4e26 with the stage-two compiler built from b3c63e5d per the Z03 proof. Set Z03_SLIMEC to that executable.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --locked --offline -p slime-cli -p slime-migrate -p slime-port
cargo test --locked --offline -p slime-cli --test operand_order --test operand_order_review
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$PWD/target/debug/slime" --strict-trusted --json-out target/january-audit.json
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B - <<'PY'
import glob, os, subprocess
for pattern in ('std/*.slime', 'packages/*/src/*.slime', 'examples/*.slime'):
    files = sorted(glob.glob(pattern))
    bad = [f for f in files if subprocess.run([os.environ['Z03_SLIMEC'], 'check', f], capture_output=True).returncode]
    print(pattern, len(files) - len(bad), len(files), bad)
PY
```

Both operand tests passed. Package checks and verification passed on 101 manifests (previously 81), including 95 grant-free. All 100 library consumers passed. 98 packages ran 191 tests. Generated spec facts and offline help were current. The self-hosted checker passed 57/57 standard library, 159/172 package and 8/8 example files. The 13 failures span dataframe, dispatch_live, dsp_ring, game_sdk, media, scene_3d and tensor. File checks alone cannot establish executable parity.

The second group used the Slime 0.0.10 seed from 34fcce2f on the pulled 334a20e4 branch with the extra reviewer case included in 13544acc.

```sh
slime build packages/media/tests/cli --out target/media_cli --target native --offline
python3 -B packages/media/tests/test_review_avc_refresh.py target/media_cli/media_cli
python3 -B packages/media/tests/test_h264.py target/media_cli/media_cli
python3 -B packages/media/tests/test_h264_video.py target/media_cli/media_cli
```

All 16 intra and 54 video pictures matched, as did the extra 17. Twelve invalid or unsupported samples were rejected. Native development client size was 1,466,856 bytes, up 35,072 bytes. The author measured 12.17 seconds for an uncached build. See the [backlog](../../../QUALIFICATION-BACKLOG.md) for costs and unqualified targets.

## Combined implementation through bba8245a

The first nine submissions above and the following eleven are staged on [jan-progress](https://github.com/robzilla1738/slime/tree/v0.1.0/fix/jan-progress). A staging merge includes independent reviewer tests. It is separate from an acceptance merge. The public integration line has not been advanced by these changes.

| Staged merge | Follow-up | What the checks established |
| --- | --- | --- |
| 56749910 and ba44af31 | [#619](https://github.com/robzilla1738/slime/pull/619) and [#626](https://github.com/robzilla1738/slime/pull/626) | [Z02](../Z02/README.md) links shared types through diamond C includes and keeps nonassociative arithmetic grouping. Go indexes UTF-8 bytes. A real Go HTTP ASCII package passes unedited. Blood 0.0.27 supports the separately checked native fixture. Earlier grouped import syntax is an extension. Pinned match and ANSI sources still fail. |
| 808a9fda and 00fa3721 | [#620](https://github.com/robzilla1738/slime/pull/620) and [#625](https://github.com/robzilla1738/slime/pull/625) | S04 [array select](../S04/array-select.md) and [direct lock](../S04/ticket-lock.md) use compact JIT continuations. Repeated calls, disabled arms, bounded prefixes, timeouts, parent reacquisition and zero retained frame bytes passed. |
| 094ea4fb and 59fe06a8 | [#621](https://github.com/robzilla1738/slime/pull/621) and [#627](https://github.com/robzilla1738/slime/pull/627) | [Z03](../Z03/README.md) adds projected writes, concrete reflection and generic free functions. Returned for disjoint fields and missing scalar entry results. On resubmission indexed and sibling field updates returned 49 on all three paths. Repeated nested generic calls also matched the seed, interpreted and native paths. |
| 63d6feae | [#622](https://github.com/robzilla1738/slime/pull/622) | [Z01](../Z01/fixed-layout.md) preserves fixed array sizes. The reviewer caught late imports and wildcard primitive shadowing. All 15 focused checks passed after repair. |
| a65d8925 and 4261c322 | [#623](https://github.com/robzilla1738/slime/pull/623) and [#629](https://github.com/robzilla1738/slime/pull/629) | [D09](../D09/README.md) reconstructs SILK, CELT, Hybrid and mixed-mode Opus. Independent 13,761-sample SILK comparison reached 55.51 dB. Short stereo CELT frames retained 23,471 samples per channel at 63.23 and 79.85 dB. |
| 9f221ad4 | [#624](https://github.com/robzilla1738/slime/pull/624) | [Q06](../Q06/grayscale.md) adds ten caller-buffer imaging packages. Independent boundary checks and documentation-only consumers passed. |
| bba8245a | [#628](https://github.com/robzilla1738/slime/pull/628) | [S05](../S05/protected-h3.md) adds authenticated HTTP/3 and duplex streams on native Rust hosts. Independent HTTP/3-only curl sent and received 15 MiB byte for byte. Host applications must keep the session alive until their peer consumes the response. |

The stage-two compiler at ed01af7c passed all 183 package source checks on 9f221ad4. On 4261c322, 17 paths through the shared media tree report E0401 on the CELT cosine recurrence. Standard library checks remain 57/57 and examples 8/8. The Rust compiler's package audit on 4261c322 passed all 111 manifests and 110 library consumers, with 214 tests and 105 grant-free packages. Counts include fixtures only as specified by the auditor. Repeat the file sweep above with the corresponding Z03 compiler.

```sh
cargo fetch --locked
cargo build --locked --offline -p slime-cli -p slime-port -p slime-migrate
cargo test --offline --locked -p slime-net --test s05_secure_h3 --test h3_metadata_review
cargo test --locked --offline -p slime-cranelift --test s04_direct_lock --test s04_array_select --test s04_review_jan_select --test s04_review_january_reacquire
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$PWD/target/debug/slime" --strict-trusted --json-out target/package-summary.json
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
```

Both inventory checks passed after fetching the locked cross-target dependencies. The first offline run lacked js-sys in the Cargo cache.

## Combined implementation through 4811b083

| Staging merge | Reviewed change | Result |
| --- | --- | --- |
| 0655596d | [#630](https://github.com/robzilla1738/slime/pull/630) · [specialization growth](../Z03/generic-growth.md) | The Rust seed diagnoses growing generic recursion. A separate indirect array cycle failed safely while a concrete reset passed. |
| b872a4e7 | [#631](https://github.com/robzilla1738/slime/pull/631) · [scalar math](../Z03/math.md) | Returned for an unrelated private function overriding a builtin. After correction, both blind examples matched the seed. The CELT checker failures are resolved. |
| c3f32903 | [#632](https://github.com/robzilla1738/slime/pull/632) · [compiler packaging](../P07/compiler.md) | Returned for symlink discovery. The rebuilt companion linked C and C++ via a symlink on an empty PATH, passed four installation checks and imported six real headers. The measurements predate the final two repairs. |
| 2952c832 | [#633](https://github.com/robzilla1738/slime/pull/633) · [generic receivers](../Z03/README.md) | All 12 focused tests passed. Repeated integer and boolean receivers printed 42, false and 39 in all three paths. |
| 014f6f74 | [#634](https://github.com/robzilla1738/slime/pull/634) · [AV1 and AVIF](../D09/README.md) | Lossless still pictures passed all 24 plane comparisons. Three reference alpha cases and four independent narrow or uneven alpha planes matched. Truncated files were rejected without overwriting the previous output. |
| 4811b083 | [#635](https://github.com/robzilla1738/slime/pull/635) · [series libraries](../Q06/series.md) | Two independent clients covered each library, one from the README alone. Ten examples and 70 generated comparisons passed. |

The combined Darwin arm64 development build passed the following checks. Set Z03_SLIMEC to the stage-two compiler built from 7640dd56 using the Z03 instructions. Repeat the file sweep above with that compiler. It passed 57/57 standard library files, 196/196 package files and 8/8 examples. The independent package audit passed all 121 manifests and 120 library consumers, with 235 tests across 118 packages and 115 grant-free packages. The self-hosted file sweep checks source only. Qualification remains open.

```sh
cargo build --locked --offline -p slime-cli
cargo test --locked --offline -p slime-check --test review_array_growth --test generic_growth
cargo test --locked --offline -p slime-cli --test p07_closure_bind_cli
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$PWD/target/debug/slime" --strict-trusted --json-out ../jan26.json
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -k inventory
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

Additional independent commands on the respective pulled branches, with the test files from the staging merges. Set PREFIX to the rebuilt local compiler installation, MCLI to the native media test client, and SLIME and Z03_SLIMEC to the seed and stage-two compilers.

```sh
python3 -B tools/toolchain/tests/review_mixed_objects.py "$PREFIX"
python3 -B tools/toolchain/tests/installed.py "$PREFIX" -v
python3 -B compiler/tests/generic_receivers.py -v
"$SLIME" run compiler/tests/review_jan_nested_receiver.slime --no-record
"$Z03_SLIMEC" run compiler/tests/review_jan_nested_receiver.slime
"$Z03_SLIMEC" build compiler/tests/review_jan_nested_receiver.slime --rt compiler/rt/slime_selfhost_rt.c -o target/receiver
target/receiver
python3 -B packages/media/tests/test_review_avif_edges.py "$MCLI"
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_jan_series.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_series_docs_only.py
```

## Submissions 27 through 34

| Staging merge | Review | What passed |
| --- | --- | --- |
| 5c664e98 | [#636](https://github.com/robzilla1738/slime/pull/636) | [Applied receiver patterns](../Z03/impl-target.md) distinguish repeated parameters. Six checker and two lowering tests passed. |
| 0000ddd0 | [#637](https://github.com/robzilla1738/slime/pull/637) | [Pinned ANSI](../Z02/README.md) preserved 50 functions and 166 comments. All 14 tests passed, plus independent high-lane and offset checks. |
| 3c1c260a | [#638](https://github.com/robzilla1738/slime/pull/638) | [Suspending lock callbacks](../S04/lock-callback.md) completed timed receives and handled traps. The independent case reached 42 with two coroutines, zero fibers and no retained frame. |
| 75005f1e | [#639](https://github.com/robzilla1738/slime/pull/639) | [Explicit clock permission](../Z02/test-clock.md) did not override a replay fixture or leak into later test reuse. |
| 2b606c32 | [#640](https://github.com/robzilla1738/slime/pull/640) | [Quantized AVIF](../D09/README.md) and intra block copy matched libdav1d on 76 pictures and four extra luma patterns. |
| 6d5ec42b | [#642](https://github.com/robzilla1738/slime/pull/642) | [Go match](../Z02/README.md) passed all ten native tests on both sides. JIT missed the one-second depth bound. Independent byte-slicing cases passed. |
| 9269d45a | [#643](https://github.com/robzilla1738/slime/pull/643) | [Nominal identities](../Z03/README.md) passed after review found unsupported imported array widths. Both width forms now return 101 on the seed, VM and C paths. |
| e1e7d199 | [#641](https://github.com/robzilla1738/slime/pull/641) | [Split WebSocket metadata](../Y05/stream.md) passed five stream checks and all 18 review splits. Review caught an orphan continuation and impossible close length. Both now fail closed. |

Run on macOS arm64 with the tools above. Use the local seed for SLIME and the executables in the linked builds for MCLI and Z03_SLIMEC. The independent tests are included in the listed merges. The five CLI targets also passed together at e1e7d199 (9/9).

```sh
cargo test --locked --offline -p slime-check --test review_matching_pair --test impl_target
cargo test --locked --offline -p slime-lower --test generic_receiver_target --test s04_review_january_callback
cargo test --locked --offline -p slime-cli --test clock_review_replay --test clock_grant --test clock_grant_help --test cli_command_goldens --test w2g_s05_r12_y05_e2e
cargo build --locked --offline -p slime-port
(cd crates/slime-port/tests/review_lanes && BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2 blood test)
target/debug/slime-port pkg blood crates/slime-port/tests/review_lanes -o target/control2 --json
"$SLIME" test target/control2 --offline --no-record --backend jit
(cd crates/slime-port/tests/review_utf && GO111MODULE=off go test)
target/debug/slime-port pkg go crates/slime-port/tests/review_utf -o target/edge --json
"$SLIME" test target/edge --offline --no-record --backend jit
python3 -B packages/media/tests/review_quantized_neutral.py "$MCLI"
python3 -B compiler/tests/review_series_nominal.py "$SLIME" "$Z03_SLIMEC"
python3 -B runtime/slime-rt-record/tests/test_ws_review_stream.py
```

### W03 isolation defect before #644 and #647

The step below should be rejected. The VM and JIT produced 441 because each copy saw the previous copy's counter. At e1e7d199 the language body lowered to a loop in `crates/slime-lower/src/calls/direct.rs`. Existing standalone parallel dispatch proofs do not establish equivalent execution of that body.

```sh
cat >target/counter.slime <<'SLIME'
@copy
struct World { score: u64 }
pub fn capture() -> u64 {
    let mut count = 0u64
    let worlds = forks(World { score: 0u64 }, 4u64) |mut world, i| {
        count += 1u64
        world.score = count
    }
    worlds[0usize].score + worlds[3usize].score * 10u64 + count * 100u64
}
SLIME
"$SLIME" run target/counter.slime --fn capture --backend vm --no-record
"$SLIME" run target/counter.slime --fn capture --backend jit --no-record
```

## Changes 35 through 42

| Staged merge | Work | Focused proof and remaining scope |
| --- | --- | --- |
| 68336d5a, bc614c79 | #645, #650 [Z03](../Z03/README.md) | Generic named variants and reordered payload fields agree on 72 and 27 in the seed, self-hosted VM and C engine. Review caught a missed 256u8 pattern. The corrected compiler agrees on E0319 and passes the 42-case diagnostic grid. Stages two and three match at 579,720 bytes. |
| c66e78b6, f44e9357 | #644, #647 [W03 isolation](../W03/isolation.md) and [workers](../W03/worker-map.md) | Parent writes, moves and projected mutations are rejected. Checked ordered copies, nested arrays and empty vector accounting. The plain parallel path leaves borrowing and owned state serial. |
| 423ec131, 534b691e | #646, #652 [D09](../D09/README.md) | AV1 keyframe streams include multi-tile groups. Cropped 114×78 images with 130 bytes of padding agreed with libdav1d. VP9 profile 0 matched 33 reference pictures plus nine independent odd-sized inputs. Truncation preserves the previous output. Inter pictures remain open for both formats. |
| d9f9ad3f | #649 [Z02](../Z02/README.md) | Six C PCG functions matched 73 Clang answers on three engines. Two additional private records and a partial initializer matched after repeated calls. Linked suite passed 24/24. Three demo programs still fail to parse. |
| 4d6c02e7 | #648 [Q06](../Q06/text.md) | Ten new text libraries, 70 oracle comparisons and two independent sets of clients. The combined audit at 534b691e passed 131 manifests, 130 imports and 259 tests. There are 123 top-level packages and 125 grant-free manifests. Nested examples do not establish the 300-package target. |

These are the commands for independent cases, using the same tools and executable variables as above. Run the package audit and the four lowerer targets together at 534b691e. All eight lowerer tests passed. Run other checks with the corresponding branch and its reviewer test files.

```sh
cargo build --locked --offline -p slime-cli
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$PWD/target/debug/slime" --strict-trusted --json-out target/jan42.json
cargo test --offline --locked -p slime-lower --test w03_review_january_map --test forks_parallel --test empty_collection_accounting --test s04_review_january_callback
cargo test --locked --offline -p slime-check --test w03_review_january_scope --test fork_isolation --test s01_task_semantics
export SLIMEC_CC=clang SLIME_GRANT_FS_ROOT="$PWD" Z03_SLIMEC="$PWD/target/stage2/slimec"; input=compiler/tests/review_packet_filter.slime
"$SLIME" run "$input" --no-record
"$Z03_SLIMEC" run "$input"
"$Z03_SLIMEC" build "$input" --rt compiler/rt/slime_selfhost_rt.c -o target/probe && target/probe
python3 -B compiler/tests/review_enum_bounds.py "$SLIME" "$Z03_SLIMEC"
python3 -B packages/media/tests/test_av1_review_padding.py "$MCLI"
python3 -B packages/media/tests/review_vp9_ridges.py "$MCLI"
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_jan_text.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_text_docs_only.py
SLIME_BIN="$SLIME" cargo test --offline --locked -p slime-port --test z02_linked_packages
cargo build --offline --locked -p slime-port
clang -std=c11 -Wall -Werror -pedantic crates/slime-port/tests/review_counter/counter.c -o target/counter && target/counter
target/debug/slime-port pkg c crates/slime-port/tests/review_counter -o target/paired --json
for be in vm jit native; do "$SLIME" run target/paired --backend "$be" --no-record --json; done
```

## Changes 43 through 50

| Staged merge | Work | Focused proof and remaining scope |
| --- | --- | --- |
| 9d72460f | #651 [Z01](../Z01/slice-values.md) | Checked sequence reads agree with Rust on empty and populated inputs. Re-review passed all 23 cases after retaining diagnostics for trait overrides and ambiguous imports. The reviewer added descriptive failure messages at 055f9aa1. |
| 9e5cf0f4, 325ac398 | #653, #658 [Z03](../Z03/README.md) | Checked integer expressions, array widths, Option and Result propagation, and concrete error conversions. A local binding that shadows a module constant produced 51 and 7. Conditional propagation produced 34, 2 and 26 on seed, VM and C. Ten early-return cases passed. A separate Option.unwrap_or probe exposed an unsupported VM method. Stage two and three match at 613,512 bytes. |
| a16f6620, 82bdb80f | #654, #656 [D09](../D09/README.md) | VP9 single-reference prediction and WebM playback. Thirty extra scrolling pictures and 17 nonseekable live WebM frames matched FFmpeg. Compound references and more coding modes remain open. |
| 534c81dc | #655 [S05](../S05/grants.md) | The grant-aware provider passed the independent IPv6 binary echo, exact-port grants, clone lifetime and cancellation cases. All 11 tests and strict scoped Clippy passed. Language bindings and shared accounting with other transports remain open. |
| 337c3612 | #657 [Z02](../Z02/README.md) | TypeScript block shadowing was flattened incorrectly in the first submission. The correction passed the four independent cases and all 167 original Jest comparisons on the configured ms project. Other project inputs and translation coverage remain open. |
| 0ae6ca28 | #659 [Q06](../Q06/graphs.md) | Ten new graph libraries, 70 seeded cases, one independent client using only the README for each and an additional review of disconnected components, cycles, scratch contents and extreme weights. |

Run in the corresponding tree with the independent files from the merges. Use the tool setup above, and the pinned ms source and Slime engine in the Z02 proof for MS_PROJECT and TS_SLIME.

```sh
cargo test --locked --offline -p slime-migrate --test z01_review_checked_sequences --test z01_slice_values --test z01_review_cedar_wave5_adversarial --test z01_closure5_regressions --test z01_round2_regressions
export SLIMEC_CC=clang SLIME_GRANT_FS_ROOT="$PWD"
for input in compiler/tests/review_const_scope.slime compiler/tests/review_select_try.slime; do
  "$SLIME" run "$input" --no-record
  "$Z03_SLIMEC" run "$input"
  "$Z03_SLIMEC" build "$input" --rt compiler/rt/slime_selfhost_rt.c -o target/probe && target/probe
done
python3 -B compiler/tests/early_returns.py
python3 -B packages/media/tests/review_scrolling_vp9.py "$MCLI"
python3 -B packages/media/tests/review_webm_stream.py "$MCLI"
cargo test --offline --locked -p slime-net --test review_ipv6_granted_h3 --test s05_granted_h3 --test s05_secure_h3
cargo clippy --locked --offline -p slime-net --no-deps --lib --test s05_granted_h3 --test review_ipv6_granted_h3 -- -D warnings
cargo build --offline --locked -p slime-port
(cd crates/slime-port/tests/review_measure && node --input-type=module -e 'import {width,label} from "./src/index.ts"; console.log(width("hello"),width("é🟩"),width(-2.5),label("a"))')
target/debug/slime-port pkg ts crates/slime-port/tests/review_measure -o target/measure --json
SLIME_TEXT_DIR="$PWD/std/text" "$SLIME" test target/measure --backend jit --no-record
SLIME_TEXT_DIR="$PWD/std/text" python3 -B crates/slime-port/tests/compare_ts_project.py "$MS_PROJECT" "$PWD/target/debug/slime-port" "$TS_SLIME"
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_graph_docs.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_graph_edges.py
```

## Changes 51 through 57

| Staged merge | Work | Focused proof and remaining scope |
| --- | --- | --- |
| e769daa9, de63df2c | #660, #662 [D09](../D09/README.md) | Five cropped AV1 keyframes in IVF and remuxed WebM matched libdav1d. An audio-first MP4 with 15 fractional-rate AVC frames matched FFmpeg. MP4 sample indexing covers self-contained tracks with one description. Presentation timing, fragmented layouts and additional codecs remain open. |
| ec91ccaf, 18fc0a3f | #661, #664 [Z03](../Z03/README.md) | Lexical cleanup ran in the same order on success and error as the Rust seed. The previously unsupported conditional Option example now prints 34, 2 and 26. Eleven cleanup and thirteen wrapped-value checks passed. Owned fallback handling in the Rust seed still needs repair. |
| 53441cd2 | [Combined CI checks](combined-checks.md) | Fixed the cumulative recorder budget and clock fixture Clippy errors. Independent wide counter tests exercise carry, overflow and snapshot flags. Local evidence has its own revisions. Other OS and hardware jobs remain open. |
| 9a17a009 | #663 [Z02](../Z02/README.md) | Three C demo programs matched 15,036 bytes from Clang on 18 argument vectors for each engine. Five independent native CLI cases cover empty input, Unicode and braces. Opaque process salts are opt-in. The default keeps three address-dependent diagnostics. |
| c154b1de | [Z01 combined lookups](../Z01/combined-lookups.md) | An older rewrite bypassed the trait dispatch check after integration. Both paths now share one inference and dispatch rule. All 26 combined and two additional independent checks passed. |

Use the seed, stage-two compiler, pinned PCG input and native media client in the linked proofs. Run each independent case on the corresponding staged merge.

```sh
python3 -B packages/media/tests/review_av1_remux.py "$MCLI"
python3 -B packages/media/tests/review_mp4_clock.py "$MCLI"
export SLIMEC_CC=clang SLIME_GRANT_FS_ROOT="$PWD"
for input in compiler/tests/review_defer_exit.slime compiler/tests/review_option_branches.slime; do
  "$SLIME" run "$input" --no-record
  "$Z03_SLIMEC" run "$input"
  "$Z03_SLIMEC" build "$input" --rt compiler/rt/slime_selfhost_rt.c -o target/probe && target/probe
done
python3 -B compiler/tests/scoped_cleanup.py
python3 -B compiler/tests/wrapped_values.py
clang -std=c11 -DSLIME_STORE_RECORDING -DSLIME_RECORD_HEAP -Wall -Wextra -Werror -pthread runtime/slime-rt-record/tests/review_wide_snapshot.c runtime/slime-rt-record/slime_record.c -o target/wide && target/wide
SLIME_BIN="$SLIME" cargo test --locked --offline -p slime-migrate --test review_dispatch_boundaries --test z01_review_checked_sequences --test z01_dispatch_coherence
cargo build --locked --offline -p slime-port
python3 -B crates/slime-port/tests/compare_pcg_demos.py "$PCG" "$PWD/target/debug/slime-port" "$TS_SLIME"
clang -std=c11 -Wall -Werror -pedantic crates/slime-port/tests/review_argv/label.c -o target/ref_label
target/debug/slime-port pkg c crates/slime-port/tests/review_argv -o target/labels --json
"$SLIME" build target/labels --target native -o target/output --offline
python3 - <<'PY'
import subprocess
for args in [[], ['--label'], ['--label','slime','  -42x'], ['ß🎲','+0013'], ['{}','0']]:
    a,b = [subprocess.check_output([exe,*args]) for exe in ['target/ref_label','target/output/review_argv']]
    assert a == b
PY
```

## Staged follow-ups 58–64

- 9c75c5ac [Rust iteration](../Z01/mutable-iteration.md) preserves mutable places, including suffix writes. Ambiguous reversed extension calls still require review.
- af039691 [owned fallback](../Z03/eager-owned-fallback.md) corrected discarded errors. The nested review program returned 5513 on VM, JIT and native.
- 9418f88c [#665](https://github.com/robzilla1738/slime/pull/665) adds [ten planning libraries](../Q06/planning.md) with separate edge and documentation clients.
- 1234d9b6 [self-hosted test execution](../Z03/README.md) ran all three review tests, with two passing and the intended middle failure reported by both compilers. The eight runner checks passed.
- 8dab7de7 [#666](https://github.com/robzilla1738/slime/pull/666) and 10a356ae [#667](https://github.com/robzilla1738/slime/pull/667) add [HEVC IDR and MP4](../D09/README.md). The first seven-frame review had 31,174 wrong bytes. Per-unit quantizers fixed it. A separate 322×194 wavefront clip with six frames and interleaved audio matched FFmpeg.
- b655873e [binary64 references](../Z02/scalar64.md) passed 130 comparisons per engine and independent subnormal cases. Self-hosted unsigned 128-bit arithmetic remains open.

Same macOS arm64 environment and optimized seed as above. Use the indicated review checkout for each proof. The combined build at 8dab7de7 passed 31 tests across the selected targets. At b655873e all 151 manifests checked and verified, 145 required no grants and 304 package tests passed. The catalog and help checks passed. Strict Clippy reported 17 unwrap calls in the new owned fallback test, returned to its author. These runs cover the named revisions only.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --offline --locked -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" cargo test --offline --locked -p slime-migrate --test z01_mutable_iteration --test review_mutable_slots --test review_dispatch_boundaries --test z01_updates --test z01_review_checked_sequences --test z01_slice_values --test z01_dispatch_coherence -p slime-lower --test eager_owned_fallback
for be in vm jit native; do target/debug/slime run crates/slime-lower/tests/review_nested_eager.slime --backend "$be" --json --no-record; done
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_planning_edges.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_planning_docs.py
export SLIMEC_CC=clang SLIME_GRANT_FS_ROOT="$PWD" Z03_SLIMEC="$PWD/target/stage2/slimec"
"$SLIME" test compiler/tests/review_test_loop.slime --no-record --json
"$Z03_SLIMEC" test compiler/tests/review_test_loop.slime --json
python3 -B compiler/tests/stage_testing.py
"$SLIME" build packages/media/tests/cli --out target/media_cli --target native --offline
MCLI="$PWD/target/media_cli/media_cli"
python3 -B packages/media/tests/review_hevc_crops.py "$MCLI"
python3 -B packages/media/tests/test_hevc.py "$MCLI"
python3 -B packages/media/tests/review_hevc_mux.py "$MCLI"
python3 -B packages/media/tests/test_hevc_mp4.py "$MCLI"
for be in vm jit; do target/debug/slime test std/tests/review_subnormal_cubes.slime --no-record --backend "$be"; done
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-stdlib/tests/test_scalar64.py
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
python3 -B bench/v008/packages/ecosystem_audit.py --slime "$PWD/target/debug/slime" --strict-trusted --json-out ../j63.json
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
```

## Staged follow-ups 65–70

- bec4a4e5 and cfe8ea06 [self-hosted methods and wide integers](../Z03/README.md) passed independent signed saturation, full-width product, 128-bit quotient and remainder checks on the Rust seed, self-hosted VM and generated C. The 57 standard files now check, including the exact math library. That count describes checking, not execution of every test.
- 6ea5b455 resolves all 17 Clippy diagnostics in the new test. The five allocator and ownership cases passed again. The independent empty-string and multibyte result ran on VM, JIT and native. Strict workspace Clippy passed in 38.28 seconds.
- bdd33ff1 [#668](https://github.com/robzilla1738/slime/pull/668) adds [ten wire formats](../Q06/wire-formats.md). Ten independent documentation consumers and ten additional boundary clients passed. The branch inventory reached 161 manifests including 155 without grants.
- 60ee858c [heap activity](../Z02/heap-observation.md) passed four-engine observations and 13 MIR checks. Independent repeated vector allocations counted across returns on VM, JIT and native. Counts describe a backend execution context, with concurrent attribution open.
- a629dcc1 [#669](https://github.com/robzilla1738/slime/pull/669) adds [Main profile AVC CABAC](../D09/README.md). The 15-picture 214×122 three-slice clip with audio matched FFmpeg. The valid Main fixture now checks exact pixels and its truncated form remains a negative case. Existing AVC and HEVC checks passed.

Use each reviewed branch with its new review files and the same macOS arm64 toolchain. The self-hosted VM and generated C use a locally rebuilt stage two for each revision.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export SLIMEC_CC=clang SLIME_GRANT_FS_ROOT="$PWD" Z03_SLIMEC="$PWD/target/stage2/slimec"
mkdir -p target/seed target/stage2
"$SLIME" build compiler/src/main.slime --target native --release -o target/seed
target/seed/main build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o target/stage2/slimec
for input in compiler/tests/review_wrapping_signs.slime compiler/tests/review_wide_quotient.slime; do
  "$SLIME" run "$input" --no-record
  "$Z03_SLIMEC" run "$input"
  "$Z03_SLIMEC" build "$input" --rt compiler/rt/slime_selfhost_rt.c -o target/probe && target/probe
done
python3 -B compiler/tests/numeric_methods.py
python3 -B compiler/tests/wide_unsigned.py
cargo clippy --offline --locked --workspace --all-targets --keep-going -- -D warnings
cargo test --offline --locked -p slime-lower --test eager_owned_fallback
cargo build --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
for be in vm jit native; do
  "$SLIME_BIN" run crates/slime-lower/tests/review_eager_empty.slime --backend "$be" --no-record
  "$SLIME_BIN" run crates/slime-cli/tests/review_alloc_lifetime.slime --backend "$be" --no-record
done
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_wire_formats_docs.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_wire_formats_edges.py
python3 -B crates/slime-cli/tests/heap_allocs.py
cargo test --locked --offline -p slime-mir --test heap_allocs --test v01_op_table --test review_v01_op_table_adversarial
"$SLIME" build packages/media/tests/cli --out target/media_cli --target native --offline
MCLI="$PWD/target/media_cli/media_cli"
python3 -B packages/media/tests/review_cabac_interleave.py "$MCLI"
python3 -B packages/media/tests/test_h264_cabac.py "$MCLI"
python3 -B packages/media/tests/test_h264.py "$MCLI"
python3 -B packages/media/tests/test_hevc.py "$MCLI"
```

## Staged follow-ups 71–78

- 3385f93e and 801d43fc [self-hosted math and named calls](../Z03/README.md). A nonsymmetric matrix applied twice and noncommuting callbacks in both orders passed on the seed, stage VM and generated C. Six tests in each focused driver passed.
- 1506a7b2 [Blood color](../Z02/README.md). The migrated package passed all 50 tests on VM and JIT. Ten reader tests and four-engine decimal checks passed. Review forced decisive decimal digits more than 900 places beyond a midpoint and tested a strict grammar rejection. Only two of 20 Blood packages have demonstrated full test parity.
- 4afcb27c [Rust casts](../Z01/float-casts.md). Review exposed E0406 when a cast called a function with a mutable argument. The fix respects parameter modes. All seven review and author cases now pass, including NaNs, both sides of 128-bit boundaries and once-only side effects.
- 625f4bd2 [#670](https://github.com/robzilla1738/slime/pull/670) and 0cabaef8 [#671](https://github.com/robzilla1738/slime/pull/671) [predictive playback](../D09/README.md). Independent interleaved MP4 cases matched FFmpeg byte for byte, with 15 AVC High frames and 18 HEVC frames spanning a refresh.
- 608eb1c2 [allocation diagnostic](../Z02/heap-observation.md). The missing E_BAD_INTRINSIC explanation now appears in the generated catalog, including the expected signature. The ten focused catalog checks passed.
- cdc81598 [numerical packages](../Q06/numerics.md). All 12 documentation clients and 12 independent edge clients pass after fixing variance at a large coordinate offset. Independent tests caught this failure after all 84 seeded consumer cases passed.

Use the same arm64 host and prior stage build commands. For the Blood package, BLOOD_PKG points to the pinned source directory containing color and SLIME_BIN is the combined CLI described in the Blood reader evidence. The media driver uses each reviewed checkout.

```sh
export SLIMEC_CC=clang SLIME_GRANT_FS_ROOT="$PWD" Z03_SLIMEC="$PWD/target/stage2/slimec"
for input in compiler/tests/review_matrix_orientation.slime compiler/tests/review_function_composition.slime; do
  "$SLIME" run "$input" --no-record
  "$Z03_SLIMEC" run "$input"
  "$Z03_SLIMEC" build "$input" --rt compiler/rt/slime_selfhost_rt.c -o target/probe && target/probe
done
python3 -B compiler/tests/vector_math.py
python3 -B compiler/tests/callables.py
cargo build --offline --locked -p slime-port
target/debug/slime-port pkg blood "$BLOOD_PKG/color" -o target/color --json
for be in vm jit; do
  "$SLIME_BIN" test crates/slime-port/tests/review_decimal_sticky.slime --backend "$be" --no-record
  "$SLIME_BIN" test target/color --backend "$be" --offline --no-record
done
python3 -B crates/slime-port/tests/blood_decimal_reference.py
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
SLIME_BIN="$SLIME" cargo test --locked --offline -p slime-migrate --test review_wide_rounding --test z01_float_bounds --test z01_forward_mut
"$SLIME" build packages/media/tests/cli --out target/media_cli --target native --offline
MCLI="$PWD/target/media_cli/media_cli"
python3 -B packages/media/tests/review_high_interleave.py "$MCLI"
python3 -B packages/media/tests/test_h264_high.py "$MCLI"
python3 -B packages/media/tests/review_hevc_refresh.py "$MCLI"
python3 -B packages/media/tests/test_hevc_inter.py "$MCLI"
python3 -B -m unittest tools.tests.test_review_intrinsic_catalog tools.tests.test_spec_facts
python3 -B tools/spec_facts.py --check
python3 -B tools/q05/build_offline_help.py --check
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_numerics_docs.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_numerics_edges.py
```

## Follow-ups 79 through 83

These are implementation merges on the staging branch, without ledger acceptance. macOS 27.3 arm64. SLIME is the optimized seed at 34fcce2f. Use a development build of the capacity compiler at 5215abc2 as SLIME_BIN, and stage two from 71d2e30e as Z03_SLIMEC. Tool versions, initial failures, costs and focused author commands are in the linked evidence.

| Staged merge | Independent result |
| --- | --- |
| ff479162 | [Capacity](../Z02/buffer-capacity.md) including swapped buffers and UTF-8 growth returned zero on VM, JIT, native and Wasm, with no Wasm trap. |
| c523878a | [Closures](../Z03/README.md) returned 8, 23 and 54 with two mutations each on seed, self-hosted VM and C. All 12 callback tests passed. |
| c5751ae8 | [AV1](../D09/README.md) matched libdav1d on 38 spatial inter pictures and 14 pictures across a restart at SVT preset 11. Preset 10 enables temporal references and remains unsupported with code 2023. |
| 874ecf93 | [Developer tools](../Q06/devtools.md) passed 10 independent documentation clients and 10 separate edge clients. The count of 175 top-level packages excludes nested manifests. |
| c0f3eed5 | [Blood LZ4](../Z02/README.md) passed all 107 original tests plus an interior dictionary loan bounded by four guard bytes, in both runtimes. Slime JIT took 98.99 seconds. All 14 linked Blood checks passed. |

Use the native media driver at 4a1a08ac as MCLI. For LZ4, SRC is the pinned pkg/lz4 directory described in the Blood evidence, OUT is an empty scratch directory and BLOOD_BIN points to Blood 0.0.27. The last command reproduces the open AV1 case.

```sh
python3 -B crates/slime-cli/tests/vec_capacity.py
python3 -B - <<'PY'
import runpy
from pathlib import Path
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-cli/tests/review_capacity_swap.slime").read_text()
check()
PY
input=compiler/tests/review_repeated_capture.slime
"$SLIME" run "$input" --no-record
"$Z03_SLIMEC" run "$input"
"$Z03_SLIMEC" build "$input" --rt compiler/rt/slime_selfhost_rt.c -o target/probe && target/probe
python3 -B compiler/tests/anonymous.py
python3 -B packages/media/tests/test_av1_inter.py "$MCLI"
python3 -B packages/media/tests/review_av1_restart.py "$MCLI" 11
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_devtools_docs.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_devtools_edges.py
cargo build --offline --locked -p slime-port
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
mkdir -p "$OUT/source"
cp "$SRC"/*.blood "$OUT/source/"
cp crates/slime-port/tests/review_lz4.blood "$OUT/source/"
(cd "$OUT/source" && "$BLOOD_BIN" test --offline)
target/debug/slime-port pkg blood "$OUT/source" -o "$OUT/translated" --json
"$SLIME_BIN" test "$OUT/translated" --no-record --offline --backend jit --jobs 2
python3 -B packages/media/tests/review_av1_restart.py "$MCLI" 10
```

## Follow-ups 84 through 92

| Staged merge | Independent proof |
| --- | --- |
| 5821a7b5, 8239c936 | [VP9 serial and AV1 temporal](../D09/README.md) matched 30 odd-sized scrolling frames and ten gradient frames respectively. Both restart profiles now match, resolving the preset 10 limitation above. |
| 67eb21cd, eca23efd | [Self-hosted execution](../Z03/README.md) passed 107 and then 119 of 131 standard tests. The alternative field positions gave 16, -8, -23, 56 and 17 on seed, VM and generated C. The map case visited 60 keys in the expected order after removal and reinsertion on the seed and VM. |
| 6325a270 | [Borrowed UTF-8](../Z02/borrowed-utf8.md) preserves a subslice containing NUL and U+10FFFF on all four engines. Native virtual picker and default cancellation passed both sanitizer checks. |
| 9723556f, b1350eaf | [VP9](../D09/README.md) matched a two-pass serial stream with three hidden and 35 displayed pictures, then 22 cyclic refresh pictures. |
| aa4f292d | [SemVer](../Z02/README.md) matched all 16 supplied tests plus one independent inline and spilled storage boundary test on Blood, VM and JIT. |
| 4948c224 | [Display](../Z01/display.md) failed independent review on grouped aliases. After the fix, reordered fields and escaped braces matched both Rust outputs. |

See [local milestone checks](combined-checks.md) for compiler and reader results. Use each staged media driver as MCLI, its self-hosted compiler as Z03_SLIMEC, the debug build at 6325a270 as SLIME_BIN and the optimized seed as SLIME. For SemVer use the pinned package directory as SRC and an empty scratch OUT.

```sh
python3 -B packages/media/tests/review_vp9_serial_scroll.py "$MCLI"
python3 -B packages/media/tests/test_vp9_contexts.py "$MCLI"
python3 -B packages/media/tests/review_av1_temporal_scroll.py "$MCLI"
python3 -B packages/media/tests/test_av1_temporal.py "$MCLI"
for preset in 10 11; do python3 -B packages/media/tests/review_av1_restart.py "$MCLI" "$preset"; done
python3 -B packages/media/tests/review_vp9_twopass.py "$MCLI"
python3 -B packages/media/tests/test_vp9_superframes.py "$MCLI"
python3 -B packages/media/tests/test_vp9_altref.py "$MCLI"
python3 -B packages/media/tests/review_vp9_quantizer.py "$MCLI"
python3 -B packages/media/tests/test_vp9_segments.py "$MCLI"
python3 -B packages/media/tests/test_vp9_intra_refresh.py "$MCLI"
input=compiler/tests/review_alternate_fields.slime
"$SLIME" run "$input" --no-record
"$Z03_SLIMEC" run "$input"
"$Z03_SLIMEC" build "$input" --rt compiler/rt/slime_selfhost_rt.c -o target/probe && target/probe
python3 -B compiler/tests/std_runtime.py
"$SLIME" run compiler/tests/review_map_churn.slime --no-record
"$Z03_SLIMEC" run compiler/tests/review_map_churn.slime
python3 -B compiler/tests/associative.py
python3 -B - <<'PY'
from pathlib import Path
import runpy
case=runpy.run_path("crates/slime-cli/tests/utf8_view.py")["test_utf8"]
case.__globals__["PROGRAM"]=Path("crates/slime-cli/tests/review_utf8_edges.slime").read_text()
case()
PY
mkdir -p "$OUT/source"
cp "$SRC"/*.blood "$OUT/source/"
cp crates/slime-port/tests/review_semver.blood "$OUT/source/"
(cd "$OUT/source" && "$BLOOD_BIN" test --offline)
cargo build --offline --locked -p slime-port
target/debug/slime-port pkg blood "$OUT/source" -o "$OUT/translated" --json
"$SLIME_BIN" test "$OUT/translated" --no-record --offline --backend jit --jobs 2
"$SLIME_BIN" test "$OUT/translated" --no-record --offline --backend vm
SLIME_BIN="$SLIME" cargo test --offline --locked -p slime-migrate --test z01_display --test review_display_edges
```

## Changes 93 through 98

- a5856be5 and 18c1fe3c add [default Latin layout and AVC reference lists](../D09/README.md). An independent client checked a four-byte scalar, original byte clusters, a 127 versus 128 byte limit and empty text. A second compared 46 cropped frames with two refreshes per stream to FFmpeg.
- 1b1d9edb fixes [packed swaps](../Z02/packed-swap.md). edadb3ee isolates [returning mismatch paths](../Z02/let-else-moves.md). 38d3c951 preserves [annotated exclusive slices](../Z02/explicit-slice.md). Each had independent checks across VM, JIT, native and Wasm.
- b866c3f4 adds [borrowed UTF-8 and text parsing](../Z03/README.md). The first version let a view of a local array escape via an if expression. The corrected stage rejects it. Six text checks and two branch suites passed. The standard VM suite reached 121 of 131.

On macOS arm64 with Python 3.15.3, use the rebuilt CLI in SLIME_BIN, the native media test driver in MCLI and the second compiler stage in Z03_SLIMEC. Build commands are in the linked evidence. The font command uses a locally installed system font.

```sh
python3 -B packages/media/tests/review_font_budget.py "$MCLI" /System/Library/Fonts/Supplemental/Arial.ttf
python3 -B packages/media/tests/review_avc_refresh.py "$MCLI"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check=runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ("review_exchange_views", "review_else_pair", "review_explicit_fields"):
    check.__globals__["PROGRAM"]=Path(f"crates/slime-cli/tests/{name}.slime").read_text()
    check()
PY
export SLIME="$SLIME_BIN" SLIMEC_CC=clang SLIME_GRANT_FS_ROOT="$PWD"
input=compiler/tests/review_scalar_edges.slime
"$SLIME" run "$input" --no-record
"$Z03_SLIMEC" run "$input"
"$Z03_SLIMEC" build "$input" --rt compiler/rt/slime_selfhost_rt.c -o target/probe && target/probe
"$Z03_SLIMEC" check compiler/tests/review_joined_view.slime
python3 -B compiler/tests/text_views.py
python3 -B compiler/tests/text_joins.py
```

The joined-view check must report E_BORROW_ESCAPE. No cross-platform or release qualification is implied.

## Changes 99 and 100

4202e2eb adds [ten compression libraries](../Q06/transforms.md) with
20 independent clients. 779fee4e fixes [enum read and arm ownership](../Z02/enum-places.md).
A guarded match that rejects its first arm still transfers the original
value on the selected path. See [combined checks](combined-checks.md).

```sh
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B bench/v008/packages/tests/test_review_transforms_docs.py
python3 -B bench/v008/packages/tests/test_review_transforms_edges.py
python3 -B - <<'PY'
from pathlib import Path
import runpy
check=runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"]=Path("crates/slime-cli/tests/review_rejected_guards.slime").read_text()
check()
PY
```

## Changes 101 through 110

| Staging commits | Implementation and review |
| --- | --- |
| 1dec93e4 and 4c49ea38 | [Self-hosted table support and seed fixes](../Z03/README.md). The reviewer checked 80 cycles of handle reuse. Duplicate live IDs now trap. A reversed mutable pair after stable compaction passed on four engines and old IDs stayed invalid after clearing and reserving. VM standard tests reached 124 of 131. |
| 16bde91e and 02602cf2 | [Leaf lock callbacks](../S04/lock-leaf.md) and [nested scopes](../S04/nested.md). Independent two-level task admission returned 93 from eight writes with 14 compact roots and no fibers. The mixed scheduler test now covers two compact roots normally and preserves the previous one-root mix under discard. |
| 95a688a9 and 8779fd76 | [AVC and HEVC](../D09/README.md). Independent display order and crop comparisons against FFmpeg added 46 pictures per codec. |
| e21625c9 and 519289e6 | [Rational and Decimal](../Z02/README.md). Added large signed reciprocals and negative half-even rounding tests. Blood and Slime JIT passed 25 Rational and 17 Decimal tests including the extra cases. Focused VM cases passed. |
| b8ff3dd1 | [Shortest binary64 output](../Z02/shortest.md). All 189 oracle inputs matched across four engines. The reviewer exercised exact and one-byte-short windows. |
| 9b510311 | [Signal processing libraries](../Q06/signal.md). Twenty independent clients passed. 195 top-level packages, 203 manifests with nested packages included. |

Commands from the Darwin arm64 reviews use a debug SLIME_BIN, native media MCLI, self-hosted Z03_SLIMEC and offline pinned BLOOD_BIN as in the linked evidence. SRC points at the pinned Blood package directory and OUT is an empty build directory.

```sh
cargo test --offline --locked -p slime-cranelift --test s04_review_leaf_chain --test s04_review_nested_chain
"$Z03_SLIMEC" run compiler/tests/review_table_reuse.slime
python3 -B packages/media/tests/review_avc_b_order.py "$MCLI"
python3 -B packages/media/tests/review_hevc_order.py "$MCLI"
python3 -B bench/v008/packages/tests/test_review_signal_docs.py
python3 -B bench/v008/packages/tests/test_review_signal_edges.py
python3 -B - <<'PY'
from pathlib import Path
import runpy
check=runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for source in ("crates/slime-lower/tests/review_compacted_pair.slime",
               "crates/slime-cli/tests/review_shortest_window.slime"):
    check.__globals__["PROGRAM"]=Path(source).read_text()
    check()
PY
cargo build --offline --locked -p slime-port
for p in rational decimal; do
    mkdir -p "$OUT/source/$p"
    cp -R "$SRC/$p/." "$OUT/source/$p/"
    cp "crates/slime-port/tests/review_$p.blood" "$OUT/source/$p/"
    (cd "$OUT/source/$p" && "$BLOOD_BIN" test --offline)
    target/debug/slime-port pkg blood "$OUT/source/$p" -o "$OUT/$p" --json
    "$SLIME_BIN" test "$OUT/$p" --offline --no-record --backend jit --jobs 2
    "$SLIME_BIN" test "$OUT/$p" --offline --no-record --backend vm --filter review
done
```

## Changes 111 through 120

| Staged merge | Evidence | Independent check |
| --- | --- | --- |
| 1ebe2100 | [Unicode 18](../Z02/ucd18.md) | Matched all 12,132 native outputs plus 11 neighbor and boundary cases. |
| 2c1952b9 | [Low-rate MP3](../D09/README.md) | 8,640 samples per channel at 12 kHz. Both normalized RMS errors below 0.000001. |
| 0322a04e, 1deebce1, 8e71951f | [AVIF and AV1](../D09/README.md) | Off-center crop and rotation, filter stripe boundaries, 32-bit grid IDs with identical low bits and a clipped final row. |
| 6d4a472e, 478c9c7a | [Windows](../Z02/field-windows.md) and [outputs](../Z02/field-output.md) | Nested and conditional source fields pass while possible overlapping outputs fail. |
| f756d8d0 | [Ten data libraries](../Q06/relations.md) | Ten independent documentation clients and ten boundary clients. 205 top-level packages. |
| 0b6f735b | [Borrowed text](../Z02/text-rows.md) | Reverse indexing with no new allocations and rejection of mutation, truncation and escaping local storage. |
| 6a3f51db | [Table operations](../Z03/README.md) | Stable IDs, holes, growth accounting and reversed pair callback after removal and reserve on four engines. Dense-buffer capacity remains a separate operation. |

On Darwin 27.3 arm64 with Python 3.15.3, Rust 1.100.1, Node 26 and LLVM 23.
Each case was reviewed on its submitted revision. Use the corresponding
Slime CLI for SLIME_BIN and the native media client built per D09 for MCLI.
The follow-ups do not constitute acceptance of any order.

```sh
cat crates/slime-port/src/blood/emit/ucd18.slime crates/slime-port/tests/review_ucd_neighbors.slime >target/neighbors.slime
"$SLIME_BIN" run target/neighbors.slime --backend vm --no-record
for name in mp3_lsf_noise avif_offset av1_stripes grid_ids; do
    python3 -B "packages/media/tests/review_$name.py" "$MCLI"
done
python3 -B crates/slime-check/tests/review_nested_rows.py
python3 -B crates/slime-check/tests/review_bound_side.py
python3 -B crates/slime-mir/tests/review_mirror_rows.py
python3 -B bench/v008/packages/tests/test_review_relations_docs.py
python3 -B bench/v008/packages/tests/test_review_relations_edges.py
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/review_table_sparse.slime").read_text()
check()
PY
```

## Staged follow-ups 121–128

These are reviewed increments on the staging line. The candidate remains on hold.

| Merge | Work | Result |
| --- | --- | --- |
| 55ad7318 | [Evaluation order](../Z02/ordered-reads.md) | Reads before mutable loans and fields of temporary rows. Nested writes remain rejected. |
| 6880fac3 | [AV1](../D09/README.md) | Alternate references and affine motion on 78 displayed frames plus an independent pause case. |
| 9b0d2754 | [Blood migration](../Z02/README.md) | Seven pinned packages pass. All 58 Fuzzy tests and a separate case passed on Blood and JIT. The additional case also passed on VM. |
| 8ada80a2 | AV1 | Bidirectional temporal motion on 69 frames plus an independent reversal. |
| 5011edd3 | [Self-hosted VM](../Z03/README.md) | All 131 standard library tests passed. Stage two and three C sources and binaries matched. Native coverage is separate. |
| ab848b90 | AV1 | Compound blending on 68 frames and an independent reflected sequence. |
| ca193b7d | [Rust conversion](../Z01/into-string.md) | Mixed Unicode, empty and owned arguments passed. Named bounds still need work. |
| ed6e8628 | Ogg Opus | Independent five-channel noise, 10,006 frames per channel in Vorbis order. Relative RMS error below 0.0000004. Previous framing and transition cases and 21 VM controls passed. |

Darwin 27.3 arm64, Rust 1.100.1, Python 3.15.3, LLVM 23, FFmpeg 9.1.
Use the corresponding submitted revision for each proof. Set MCLI to the
native media driver, SRC to the pinned Fuzzy source, BLOOD_BIN to Blood
0.0.27 and SLIME_BIN and Z03_SLIMEC to the seed and stage two compilers
as in the linked evidence. Use a fresh OUT directory.

```sh
for name in av1_pause av1_bidir av1_blend opus_multistream; do
    python3 -B "packages/media/tests/review_$name.py" "$MCLI"
done
cargo test --offline --locked -p slime-migrate --test review_text_impl
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/review_field_flags.slime").read_text()
check()
PY
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
mkdir -p "$OUT/source"; cp -R "$SRC"/. "$OUT/source/"
cp crates/slime-port/tests/review_fuzzy.blood "$OUT/source/"
(cd "$OUT/source" && "$BLOOD_BIN" test --offline) >"$OUT/native.log" 2>&1 || { tail -16 "$OUT/native.log"; exit 1; }
tail -4 "$OUT/native.log"
cargo build --offline --locked -p slime-port >"$OUT/build.log" 2>&1
target/debug/slime-port pkg blood "$OUT/source" -o "$OUT/translated" --json >"$OUT/report.json"
"$SLIME_BIN" test "$OUT/translated" --no-record --offline --backend jit --jobs 2 >"$OUT/jit.log" 2>&1 || { tail -12 "$OUT/jit.log"; exit 1; }
tail -2 "$OUT/jit.log"
"$SLIME_BIN" test "$OUT/translated" --no-record --offline --backend vm --filter review >"$OUT/vm.log" 2>&1; tail -2 "$OUT/vm.log"
mkdir -p target/stage3
"$Z03_SLIMEC" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o target/stage3/slimec
cmp target/stage2/slimec.c target/stage3/slimec.c
cmp target/stage2/slimec target/stage3/slimec
for t in stdlib_execution reflection_checks generic_calls; do
    python3 -B "compiler/tests/$t.py" >"target/$t.log" 2>&1 || { tail -9 target/$t.log; exit 1; }
    tail -4 target/$t.log
done

export SLIME_GRANT_FS_ROOT="$PWD"
python3 -B - <<'PY'
from pathlib import Path
import json,os,subprocess
passed=total=0
for source in sorted(Path("std").glob("*.slime")):
    data=json.loads(subprocess.check_output([os.environ["Z03_SLIMEC"],"test",source,"--json","--no-record"],timeout=25))
    passed+=data["passed"]
    total+=data["executed"]
print("VM",passed,total)
assert passed == total == 131
PY
```

## Staged follow-ups 129–141

Darwin 27.3 arm64, LLVM 23, Rust 1.100.1, Python 3.15.3 and FFmpeg 9.1.
The [local integration run](combined-checks.md#136-reviewed-follow-ups)
covers 4200e17c. Subsequent changes have focused proofs on their individual
revisions. No order or performance target has been accepted by this checkpoint.

| Merge | Evidence | Independent result |
| --- | --- | --- |
| ef8f56d3 | [Read-only traversal](../Z02/box-reads.md) | Repeated tree walks from indexed records passed on four engines. |
| cf5f1182 | [Heap bytes](../Z02/heap-bytes.md) | Replacements, first allocations and retained storage checked. A 1,025-byte request used 4,100 bytes on Wasm32. |
| afcdb4cd | [Named Rust conversions](../Z01/named-into.md) | Mixed ownership, interior NUL, Unicode and empty inputs agreed on VM and JIT. |
| fef56e92 | [MP4](../D09/README.md) | Four fragments after an indexed start matched all 17 reference frames. |
| 5f2eb4ac | [Native tables](../Z03/README.md) | Reborrowed a row after a pair callback and stale handle check on VM and compiled C. |
| 7bc633ec | Arabic shaping | Six further Tahoma runs matched glyphs, advances, clusters and offsets. |
| 946666d4 | [Sequences](../Q06/sequences.md) | Ten clients based on documentation and ten independent boundary clients passed. |
| 4200e17c | [Exclusive ranges](../Z02/window-sort.md) | Captured ranks with nested offsets, singleton and empty input passed on four engines. |
| 9b0f2b3e | WebM Opus | Two 14,513-sample channels matched FFmpeg at the documented PCM bounds. Relative RMS error below 0.000003. |
| 036e4cf9 | [CBOR](../Z02/README.md) | 48 original cases plus a binary zero and split UTF-8 map passed Blood and JIT. The extra case and five original cases passed VM. |
| 59e3bb73 | Native tests | Independent repeated arrays and 35 native harness tests passed. Identical stage two and three C and binaries. 82/131 native standard cases pass. |
| 6b560f1c | Error patterns | Nested result and error namespaces passed nine VM, JIT and tiered paths. Three wrong namespaces rejected. |
| 2df46ac1 | AVI | Nine independent probes covering orientation, padding, limits, malformed input and Motion JPEG. |

Run at the corresponding reviewed revision with the CLI in SLIME_BIN, the
media test driver in MCLI and stage two in Z03_SLIMEC. For CBOR set SRC
to the pinned Blood package, BLOOD_BIN to Blood 0.0.27 and OUT to a fresh
work directory. See each order page for builds.

```sh
cargo test --locked --offline -p slime-migrate --test review_text_bound
python3 -B crates/slime-cli/tests/review_cumulative_bytes.py
python3 -B crates/slime-cli/tests/review_nested_error_namespace.py "$SLIME_BIN"
python3 -B bench/v008/packages/tests/test_review_sequences_docs.py
python3 -B bench/v008/packages/tests/test_review_sequences_edges.py
python3 -B packages/media/tests/review_frag_offsets.py "$MCLI"
python3 -B packages/media/tests/review_arabic_runs.py "$MCLI" /System/Library/Fonts/Supplemental/Tahoma.ttf
python3 -B packages/media/tests/review_webm_packet_lossless_remux.py "$MCLI"
python3 -B packages/media/tests/test_review_avi_layout.py "$MCLI"
"$Z03_SLIMEC" run compiler/tests/review_table_reborrow.slime
"$Z03_SLIMEC" build compiler/tests/review_table_reborrow.slime --rt compiler/rt/slime_selfhost_rt.c -o target/reborrow
target/reborrow
"$Z03_SLIMEC" test compiler/tests/review_native_checks.slime --backend native --json --no-record -o target/nativecheck
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for case in ["slime-lower/tests/review_owned_nodes", "slime-cli/tests/review_ranked_window"]:
    check.__globals__["PROGRAM"] = Path("crates", case+".slime").read_text()
    check()
PY
export BLOOD_NO_VERDICT_CACHE=1 BLOOD_JOBS=2
mkdir -p "$OUT/source"; cp -R "$SRC"/. "$OUT/source/"
cp crates/slime-port/tests/review_cbor.blood "$OUT/source/"
(cd "$OUT/source" && "$BLOOD_BIN" test --offline) >"$OUT/native.log" 2>&1 || { tail -16 "$OUT/native.log"; exit 1; }
tail -4 "$OUT/native.log"
cargo build --offline --locked -p slime-port >"$OUT/build.log" 2>&1
target/debug/slime-port pkg blood "$OUT/source" -o "$OUT/translated" --json >"$OUT/report.json"
"$SLIME_BIN" test "$OUT/translated" --no-record --offline --backend jit --jobs 2 >"$OUT/jit.log" 2>&1 || { tail -12 "$OUT/jit.log"; exit 1; }
tail -2 "$OUT/jit.log"
"$SLIME_BIN" test "$OUT/translated" --no-record --offline --backend vm --filter review >"$OUT/vm.log" 2>&1; tail -2 "$OUT/vm.log"
```

## Checkpoint at fb5f0204

These ten reviewed increments bring the staging total to 151. No order
changed acceptance state. These are local focused results at each merge.

- 6fee673a and 90dcc823 cover projected mutable callback fields and
  [fork inputs](../W03/borrowed-inputs.md). The independent fork probe
  checked a subrange and balanced three allocations and frees with one drop.
- 97be3289, 49fa7d45 and a4549de1 cover [media](../D09/README.md).
  A stereo comparison at 24 kHz matched 9,917 LAME and 10,446 Lavc frames
  with relative RMS error below 0.000001 on both channels. Packed palettes,
  partial frames, malformed images and WebP canvas limits passed.
- 2009c90d brings the [native standard tests](../Z03/README.md) to 98 of
  131. The new width conflict case first exposed an invalid C pointer
  conversion. The compiler now diagnoses it and still accepts shadowing.
- e1a376cd, 513ec815 and e1c4a85c cover [copied cursors](../Z02/copy-view.md),
  [loop exits](../Z02/loop-moves.md) and [recursive comparison](../Z02/tree-eq.md).
  The nested-loop reviewer rejected use of a moved parent. Recursive sibling
  tests checked unequal capacities, later mismatches and repeated reads on
  four engines. Full MessagePack translation remains open.
- fb5f0204 adds [ten geometry packages](../Q06/geometry.md). All ten new
  independent edge and ten docs-only clients passed. The 225 top-level
  packages leave 75 to build. External use remains unverified.

Run the linked author commands to build the media CLI and self-hosted
stage two. Use their absolute paths as MCLI and Z03_SLIMEC.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
cargo test --offline --locked -p slime-lower --test review_fork_offsets
python3 -B crates/slime-lower/tests/review_token_origins.py "$SLIME_BIN"
python3 -B crates/slime-check/tests/review_nested_break.py
python3 -B compiler/tests/review_float_shadow.py "$Z03_SLIMEC"
python3 -B packages/media/tests/review_mp3_gapless_short.py "$MCLI"
python3 -B packages/media/tests/test_review_apng_palette.py "$MCLI"
python3 -B packages/media/tests/test_review_webp_extremes.py "$MCLI"
python3 -B bench/v008/packages/tests/test_review_geometry_docs.py
python3 -B bench/v008/packages/tests/test_review_geometry_edges.py
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Checkpoint at e3376488

Eight more reviewed changes bring the staging total to 159. The
[combined local checks](combined-checks.md) at 8aa223a4 include strict
workspace lint and the geometry and ownership proofs. All 177 orders
and 45 gates are preserved.

- d058e76f and efa87ba3 add [chained Opus and timed AVIF](../D09/README.md).
  Mono, stereo and mono links of 1,447, 2,881 and 2,039 frames decoded
  exactly like the separate streams. Truncation failed without partial output.
  AVIF passed variable-duration 17 by 9 frames and rejected shifted alpha.
- 8aa223a4 and 6a8aa676 add [native map, set and metadata operations](../Z03/README.md).
  The native count reached 122 of 131. Independent tests covered offset
  swaps, moved keys, and short-circuit evaluation. Intermittent process
  failures and compiler size remain in the qualification backlog.
- 85a04ad8, 67ba924c and 5bfae0ee cover [slice widths](../Z02/slice-width.md),
  [array conversions](../Z02/enum-slices.md) and [captured writes](../Z02/cursor-flow.md).
  Independent tests covered a mismatch only in a high byte, reversed named
  fields, and a conditional method call inside a closure. The compiler
  rejected a competing mutation with E0404. This leaves the migration
  itself open pending translation and JIT frame fixes.
- e3376488 adds [ten calendar and timing libraries](../Q06/calendars.md).
  Independent clients passed for each. The 235 top-level packages leave 65.

Use the linked setup commands for the media and self-hosted tools.

```sh
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B packages/media/tests/review_opus_mixed.py "$MCLI"
python3 -B packages/media/tests/test_review_avif_timeline.py "$MCLI"
python3 -B compiler/tests/review_order_swap.py "$SLIME" "$Z03_SLIMEC"
python3 -B compiler/tests/review_metadata_predicates.py "$SLIME" "$Z03_SLIMEC"
python3 -B crates/slime-lower/tests/review_capture_branch.py "$SLIME_BIN"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ["review_reverse_fields", "review_high_bytes"]:
    check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/" + name + ".slime").read_text()
    check()
PY
python3 -B bench/v008/packages/tests/test_review_calendars_docs.py
python3 -B bench/v008/packages/tests/test_review_calendars_edges.py
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Through 167 staging merges at 1e489627

| Merge | Independent result |
| --- | --- |
| d2ade981 | [JIT frame reuse](../Z02/stack-slots.md) preserves a live borrowed slice over a loop on VM and JIT. |
| a9e99064, 33e28413 | [Process execution](../Z03/README.md) preserves both streams, a genuine status 127 and process groups with stdin closed. The native interner passed. |
| 71cd701f | [MessagePack](../Z02/README.md) brings Blood to 9/20. With an independent case the original Blood compiler, optimized Slime VM and JIT each passed 93/93. The debug VM overflowed on a nested value. A separate row transfer change is under review. |
| aaa143d5 | [Text shaping](../D09/README.md) matched HarfBuzz on 14 additional Hebrew cases including reordered marks. |
| 882afbc5, 800a7255 | Nested defaults, sibling writes and wide Option and Result payloads match the Rust VM. Cumulative native coverage rose to 125/131. |
| 1e489627 | [Delayed type inference](../Z02/trait-probes.md) passed 36 checker and three lowering cases. Two author programs and a nested receiver with two specializations returned zero on VM, JIT, native and Wasm. |

Use the optimized CLI and port tool from Z02, stage two from Z03,
the media driver and Arial font from D09. BLOOD_SRC is the pinned
source checkout and BLOOD_BIN is the 0.0.27 executable. Each check
ran at the corresponding submission plus its independent case.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
"$SLIME_BIN" run crates/slime-cranelift/tests/review_spanning_loans.slime --backend vm --no-record
"$SLIME_BIN" run crates/slime-cranelift/tests/review_spanning_loans.slime --backend jit --no-record
python3 -B compiler/tests/review_process_streams.py
python3 -B compiler/tests/review_spawn_group.py
python3 -B compiler/tests/review_defaults_nested.py "$SLIME_BIN" "$Z03_SLIMEC"
python3 -B compiler/tests/review_optional_wide.py "$SLIME_BIN" "$Z03_SLIMEC"
python3 -B packages/media/tests/test_review_hebrew_marks.py "$MCLI" "$FONT"
OUT=$(mktemp -d)
mkdir -p "$OUT/source"
git -C "$BLOOD_SRC" archive b3b3ac58df3326d9992321c99a4e23195970d8d3 pkg/msgpack | tar -xf - --strip-components=2 -C "$OUT/source"
cp crates/slime-port/tests/review_msgpack.blood "$OUT/source/"
(cd "$OUT/source" && "$BLOOD_BIN" test --offline)
"$PORT" pkg blood "$OUT/source" -o "$OUT/translated" --json
"$SLIME_BIN" test "$OUT/translated" --backend vm --offline --no-record
"$SLIME_BIN" test "$OUT/translated" --backend jit --jobs 2 --offline --no-record
cargo test --locked --offline -p slime-check --test deferred_trait_inputs --test l04_review_adversarial --test l04_trait_conformance_30 --test l04_traits_and_inference
cargo test --locked --offline -p slime-lower --test trait_generics --test l04_lowering_parity -- generic_trait static_trait_loop
export SLIME_BIN
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
for name in ("deferred_trait_dispatch", "deferred_trait_assoc", "review_jar"):
    check.__globals__["PROGRAM"] = Path(f"crates/slime-check/tests/{name}.slime").read_text()
    check()
PY
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Through 7b409b49

189 staged follow-ups. No change to the 177 orders or their acceptance.

* Media at abb216e5 and 68ca036e passed 102 and 99 picture comparisons
  with 26 and 20 additional independent frames. f1e6fc7f covers 80 timed
  frames and equal presentation times. 71b22336 passed independent timed
  AVC and HEVC comparisons on 26 cropped frames. 7e152750 passed 37 AV1
  pictures and 11 independent adaptive quantization frames. See
  [media commands](../D09/README.md) for building MCLI.
* 54f0a077, 6d17a59a and 76987dbf reached 131/131 native standard tests
  across 57 files without reuse. VM also passed 131/131. Stage two and
  three matched at 1019016 bytes. The initial package scan passed
  431/480 VM tests and timed out on media and mobile_core.
  [Bootstrap proof](../Z03/README.md) defines Z03_SLIMEC.
* 27ef3be3, 7aca0b76, dc380e60, f7729cd4, 425c52b0, 2af60c8d and
  db8dfcfe unblock [Blood Graph](../Z02/README.md). Its original 57
  tests plus the independent parallel edge, free detour and disconnected
  vertex case passed in Blood and Slime JIT. Four targeted VM tests and
  55 reader tests passed. The expanded JIT run took 7.28 seconds.
* 2fe420a5, 24156ca6 and 0394c42f cover [owned row snapshots](../Z02/row-owners.md),
  rejected writes, and [column transfers](../Z03/jit-row-handles.md).
  See [combined checks](combined-checks.md) for the failed and repaired
  allocation counts. ed4d75f5, c7ebeee7 and 42ca5137 cover
  [match control flow](../Z02/match-flow.md), [VM progress](../Z02/vm-steps.md)
  and [vector equality](../Z02/vector-eq.md), including negative controls.
* 7b409b49 adds [ten networking packages](../Q06/packets.md). At 234bd63b
  a complete VLAN word survives a truncated following type. All 20
  independent clients and the seeded consumers passed after the fix.
  Inventory now counts 245 top-level packages. The audit includes nested
  projects and is not a count of accepted libraries.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
python3 -B packages/media/tests/review_av1_crossing.py "$MCLI"
python3 -B packages/media/tests/review_obmc_rotation.py "$MCLI"
python3 -B packages/media/tests/review_mp4_equal_pts.py "$MCLI"
python3 -B packages/media/tests/review_mp4_matrix_timing.py "$MCLI"
python3 -B packages/media/tests/review_av1_region.py "$MCLI"
python3 -B compiler/tests/review_range_boundary.py
python3 -B compiler/tests/review_reachable_receivers.py "$SLIME_BIN" "$Z03_SLIMEC"
cargo test -q --locked --offline -p slime-lower --test wide_ranges --test ranges
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_packets_consumers.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_packets_docs.py
SLIME_BIN="$SLIME" python3 -B bench/v008/packages/tests/test_review_packets_edges.py
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Through d29cef04

200 reviewed implementation and test changes staged. Counts below describe
working subsets, not final acceptance. Same macOS arm64 tools as above.

* Live WebM at f0967b23 preserved 13 mixed-width clusters. At bac2490c
  27 full decoder or shaper selectors accepted 96 mutations and rejected
  228. 3da51e9d added HEVC matrices and 59417f12 separate slices. The
  independent cases checked 30 matrix pictures, nine uneven slice frames
  and four missing slices. [D09 proof and profile limits](../D09/README.md).
* 973bfa3c and a0ef8635 added numeric methods and continuation handling.
  54e49460 resolves local package paths. The independent diamond and
  transitive import denial passed on all three compiler paths. Stage two
  and three had identical C and executable output. Size grew 4.97% to
  1069928 bytes. [Self-host evidence](../Z03/README.md).
* At 43b4b3bd a [compact header](../Z02/buffer-layout.md) preserves the
  initial reservation while lowering the 1024-row case from 148 to
  52 KiB. At a78460aa [copy counts](../Z02/buffer-copies.md) survived
  snapshot round trips and the [combined checks](combined-checks.md)
  passed. 1a4ec290 adds [Bitmap](../Z02/README.md). Adding the independent
  cross-container flip case to the pinned package gave 27/27 in Blood
  and JIT, 3/3 focused VM tests and 62 linked importer tests. JIT took
  53.61 seconds including compilation.
* d29cef04 fixes [private forwarding and nested prelude aliases](../Z01/import-forwarding.md).
  The independent consumer printed 63 in both languages. The complete
  slime-hir translation still fails to import a parent's private names.

Use MCLI, Z03_SLIMEC and SLIME_BIN as built in the linked proofs. For
Bitmap set SOURCE to a fresh archive of pkg/bitmap from the pinned
revision, PORT to the port binary and OUT to a fresh directory.

```sh
python3 -B packages/media/tests/review_live_vint.py "$MCLI"
python3 -B packages/media/tests/test_review_pcm_campaign.py "$MCLI"
python3 -B packages/media/tests/review_hevc_weights.py "$MCLI"
python3 -B packages/media/tests/review_hevc_holes.py "$MCLI"
python3 -B compiler/tests/review_shared_library.py "$SLIME_BIN" "$Z03_SLIMEC"
python3 -B compiler/tests/review_shift_boundaries.py "$SLIME_BIN" "$Z03_SLIMEC"
python3 -B compiler/tests/review_indent_tabs.py "$SLIME_BIN" "$Z03_SLIMEC"
cp crates/slime-port/tests/review_bitmap.blood "$SOURCE/"
(cd "$SOURCE" && "$BLOOD_BIN" test --offline)
"$PORT" pkg blood "$SOURCE" -o "$OUT/translated" --json
"$SLIME_BIN" test "$OUT/translated" --backend jit --offline --no-record --jobs 2
"$SLIME_BIN" test "$OUT/translated" --backend vm --offline --no-record --filter 'Flip across containers' --filter 'caps preallocation' --filter 'golden portable byte'
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
cargo clippy --offline --locked -p slime-port --all-targets -- -D warnings
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## 300 top-level libraries and compiler checks

Through 1c6741bc the [inventory](../Q06/inventory300.md) covers 300
top-level libraries plus eight nested manifests. Two independent
runs agreed byte for byte on the strict audit. 1de230ff, f0151ddf,
9acd50da and 1c001f34 each include two external-client reviews.

- 740ea48f and d28bfea2 cover constant rows and the [Blood
  reader](../Z02/README.md). Independent review found a signed-byte
  range overflowing while computing capacity. The repaired translation
  produced all 240 bytes on VM and JIT. All 77 linked cases passed.
  [JIT limits](jit-step-budget.md) at 667934cf now cover tests, workers
  and lock callbacks. Function budgets are separate.
- [Media](../D09/README.md) at 27c69da1, 4fce9209 and 87935e40 includes
  paired weights, fractional movie timestamps, empty edits, companded
  WAV and two ADPCM formats. Independent tests include 25 seeks on
  30000/1001 video and padded telephony clips with known signed samples.
- c35a8f4c and 7f1ca47d add UTF-8 backing storage and local module
  lookup to the self-hosted compiler. cc520426 corrects narrow summation
  and packed strides. See [reduction proof](../Z03/reduction-seed.md).

Use the engine and media builds from the linked checks, the pinned
Blood 0.0.27 binary, and a fresh output directory. These local checks
supplement the earlier combined checks. No hosted platform result
or candidate qualification is asserted.

```sh
python3 -B bench/v008/packages/tests/test_review_inventory300_docs.py
python3 -B packages/media/tests/review_avc_paired.py "$MCLI"
python3 -B packages/media/tests/review_fractional_movie.py "$MCLI"
python3 -B packages/media/tests/review_wave_pause.py "$MCLI"
python3 -B compiler/tests/review_utf8_storage.py "$SLIME_BIN" "$Z03_SLIMEC"
python3 -B compiler/tests/review_sibling_call.py "$SLIME_BIN" "$Z03_SLIMEC"
python3 -B crates/slime-cli/tests/review_worker_limits.py "$SLIME_BIN"
cargo test --offline --locked -p slime-lower --test review_const_groups --test review_signed_rows --test reduction_width --test fork_packed -- --test-threads=1
cargo test --offline --locked -p slime-port --test z02_linked_packages blood_
mkdir -p "$OUT/ranges"
echo 'Package { name:"ranges", src:".", caps:[] }' >"$OUT/ranges/package.blood"
cp crates/slime-port/tests/review_ranges.blood "$OUT/ranges/"
(cd "$OUT/ranges" && "$BLOOD_BIN" test --offline)
"$PORT" pkg blood "$OUT/ranges" -o "$OUT/translated" --json
"$SLIME_BIN" test "$OUT/translated" --offline --no-record
"$SLIME_BIN" test "$OUT/translated" --offline --no-record --backend jit
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Compiler limits, high-depth decoding and migration

Through 3fc6c340 there are 227 staging merges. See the [combined
checks](combined-checks.md) for local strict lint and compiler tests.

- 02a2c15d, 204d1b02 and 1c9dd188 cover retained reader paths,
  [function budgets](../Z02/function-steps.md) and [typed handle
  storage](../Z02/typed-handles.md). 2590f944 and fd81838d repair
  lint and old MIR constructors. Tests distinguish a missing limit
  from zero. Asynchronous accounting remains a separate concern.
- 1e202081 and b505f67d add 10-bit HEVC and AV1. The [media
  comparisons](../D09/README.md) cover 2,622,156 and 2,419,956
  samples respectively, plus independent seven-frame moving ramps.
- 4b9cec3d, d508ba57, 1ae91aa5 and 31570944 cover [self-hosted
  compiler](../Z03/README.md) worker ranges, assignment arms, constant
  tables and indexed updates. Stage two and three executables and C
  match. Four mobile_core tests passed on the VM and native backend.
  Mobile memory consumption remains high.
- 810c4037 adds [Unicode records](../Z02/graphemes.md), with 11 extra
  cases checked across four engines. 3fc6c340 repairs [Rust imports](
  ../Z01/import-forwarding.md). The independent client exposed a glob
  shadowing issue, fixed at cc771c8b. The translated slime-hir package
  still has trait, constant and block item errors.

Use the builds in the linked proof pages on arm64 macOS. Additional
review commands follow.

```sh
cargo test --offline --locked -p slime-mir --test review_fixture_defaults
python3 -B packages/media/tests/review_hevc_ramp.py "$MCLI"
python3 -B packages/media/tests/review_av1_ramp.py "$MCLI"
python3 -B compiler/tests/review_worker_ranges.py "$SLIME" "$Z03_SLIMEC"
python3 -B compiler/tests/review_nested_arm.py
python3 -B compiler/tests/review_constant_grid.py
python3 -B compiler/tests/review_fixed_row_copy.py "$SLIME" "$Z03_SLIMEC"
OUT=$(mktemp -d)
cat crates/slime-port/src/blood/emit/grapheme18.slime crates/slime-port/tests/review_gcb.slime >"$OUT/records.slime"
for engine in vm jit native; do
    "$SLIME_BIN" run "$OUT/records.slime" --backend "$engine" --no-record
done
"$SLIME_BIN" build "$OUT/records.slime" --target wasm -o "$OUT/records-wasm"
node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports; if(api.main() || new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true)) process.exit(1)' "$OUT/records-wasm/records.wasm"
python3 -B crates/slime-migrate/tests/test_review_shadowed_import.py
python3 -B docs/v0.1.0/feature_progress.py --check
python3 -B docs/v0.1.0/swarm.py verify --against origin/v0.1.0/integration
```

## Slime HTTP/3, Diff and ownership

At 87b5b845 the combined branch has 237 implementation merges. These
are local checks on macOS arm64. All open hardware, optimization and
qualification items remain in the [backlog](../../../QUALIFICATION-BACKLOG.md).

- 0f6b9d5d exposes encrypted [HTTP/3](../S05/slime-h3.md) sessions and
  streaming through Net and std.http. Two simultaneous requests finished
  in reverse order during independent review. VM and JIT clients and
  servers exchanged binary fields, body chunks and trailers. Native
  Slime requires the subsequent archive and code generation changes.
- e122b530 includes [Diff](../Z02/README.md). The reviewer reproduced
  150/150 JIT Diff tests and 92/92 MessagePack tests. The translated
  align module matched SHA-256 in the author proof. The additional
  interior-window search covered 1,891 UTF-8 byte ranges. dd8e046e
  adds [fill](../Z02/window-fill.md) on exclusive mutable ranges. Two
  overlapping writes retained both sentinels across all four engines.
- a668a3e4 resolves distinct self-hosted layouts behind identical
  unqualified names. 007cab53 repairs buffer cleanup. 87b5b845 handles
  a tail loop that exits via break. Independent nested breaks and
  early returns passed. See [stage comparisons](../Z03/README.md).
- [Media](../D09/README.md) changes at 4faa2de3 and dc210a9e include
  AVIF at 10 bits and VP9 at 10 and 12 bits. An exact rational
  comparison found three wrong half-way green values. Integer matrix
  conversion fixed all three. 2bd787f5 and d28c0230 cover canonical
  font composition and local SVG references. UTF-8 clusters and glyph
  placement matched HarfBuzz on two fonts in NFC and NFD. Forward
  SVG references preserved both inherited fills.

Use the drivers from each linked proof. The Wasm programs are built
and run under Node. The CLI run command handles the other three engines.

```sh
python3 -B crates/slime-cli/tests/h3/review_multiplex.py "$SLIME_BIN"
python3 -B compiler/tests/review_owner_exit.py
python3 -B compiler/tests/review_loop_exits.py
p=compiler/tests/review_paired_types/main.slime
"$SLIME" run "$p" --no-record
"$Z03_SLIMEC" run "$p"
"$Z03_SLIMEC" build "$p" -o target/pairs
target/pairs
python3 -B packages/media/tests/review_avif_luma.py "$MCLI"
python3 -B packages/media/tests/review_vp9_twelve.py "$MCLI"
fonts=/System/Library/Fonts/Supplemental
python3 -B packages/media/tests/review_byte_clusters.py "$MCLI" "$fonts/Arial.ttf" "$fonts/Georgia.ttf"
python3 -B packages/media/tests/review_svg_scope.py "$MCLI"
OUT=$(mktemp -d)
cat crates/slime-port/src/blood/emit/scan.slime crates/slime-port/tests/review_multibyte_windows.slime >"$OUT/windows.slime"
for engine in vm jit native; do
    "$SLIME_BIN" run "$OUT/windows.slime" --backend "$engine" --no-record
    "$SLIME_BIN" run crates/slime-cli/tests/review_window_alias.slime --backend "$engine" --no-record
done
"$SLIME_BIN" build "$OUT/windows.slime" --target wasm -o "$OUT/windows-wasm"
node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports; if(api.main() || new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true)) process.exit(1)' "$OUT/windows-wasm/windows.wasm"
"$SLIME_BIN" build crates/slime-cli/tests/review_window_alias.slime --target wasm -o "$OUT/alias-wasm"
node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports; if(api.main() || new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true)) process.exit(1)' "$OUT/alias-wasm/review_window_alias.wasm"
```

## Staging merges 238–242

- 2cfa2f9b handles block-scoped Rust imports before use and within sibling
  blocks. The slime-hir translation went from 15 checker errors to 12.
- e6c60487 reborrows nested windows, including empty ranges. Conflicting
  ancestor writes remain errors.
- cf98d065 moves tagged payloads and nested owners in the bootstrap
  compiler. The independent repeated-pop and eager-default test balanced
  live allocations. Stages two and three matched at 1,341,096 bytes.
- 7bbf0bc3 links native HTTP/3 through the installed SDK. The independent
  C output checks passed on macOS arm64. See [native checks](../S05/native-h3.md)
  for trust, grants, install and archive commands.
- d4ad4cc8 selects concrete trait methods by element type. Independent
  u32 and u64 vector implementations gave distinct expected results on
  VM, JIT, native and Wasm.

These were separate focused checks. See the individual order pages for
toolchain setup and fixtures. No qualification or acceptance is implied.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -p slime-cli -p slime-migrate
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B crates/slime-migrate/tests/test_review_block_scope.py
python3 -B crates/slime-lower/tests/review_reborrow_chain.py
cargo test --offline --locked -p slime-net --test s05_provider_parallel --test s05_h3_provider --test s05_granted_h3
python3 -B crates/slime-lower/tests/vec_trait_direct.py
p=crates/slime-cli/tests/review_vec_element_dispatch.slime
for engine in vm jit native; do "$SLIME_BIN" run "$p" --backend "$engine" --no-record || exit 1; done
OUT=$(mktemp -d)
"$SLIME_BIN" build "$p" --target wasm -o "$OUT"
node -e 'const api=new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync(process.argv[1]))).exports; if(api.main() || new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value,true)) process.exit(1)' "$OUT/review_vec_element_dispatch.wasm"
```

## Staging merges 243–251

The Rust translator now handles fixed-width constant powers, scoped block imports, Display branches and FromStr adapters. Its full HIR check decreased from 15 errors to 9 through the reviewed FromStr checkpoint. The Blood CSV translation passed 74/74 JIT cases and 127 linked checks. VM aggregate dereferencing and field projection passed independent four-engine tests. Mutable calls on disjoint non-Copy rows passed independent long-array controls. The self-hosted compiler passed its consuming receiver lifetime tests with byte-identical second and third stages. A generic `Copy` bound now keeps the original local available, with an independent unbounded rejection control.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test -q --offline --locked -p slime-lower --test aggregate_refs --test aggregate_fields --test par_row_calls --test generic_copy_local
cargo clippy -q --offline --locked -p slime-check -p slime-lower --lib --no-deps -- -D warnings
cargo test -q --offline --locked -p slime-migrate --test z01_from_str --test z01_display --test review_display_edges
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-migrate/tests/test_review_block_scope.py
```

The exact worktree, tool versions, measured cost and open limits are in each order's evidence page. These checks target the changed behavior. Qualification and independent package-wide coverage remain open.

## Staging merges 252–254

- cbe2fa26 lets explicitly provided task capabilities reach the test MIR wrapper. An independent nested provider test confirmed calls outside the scope remain denied.
- 35eec71a decodes Adobe YCCK JPEG scans. Twelve independent codec comparisons and a separate restart challenge passed. The neutral chroma oracle was corrected using JPEG round trips while retaining exact equality. Physical GPU dispatch remains open.
- a4d79c18 adds streaming BLAKE3. Twenty-one vectors and four invalid-size controls passed across the relevant engines, with 19 independent boundary prefixes against locked Rust. The pinned Blood Merkle checks passed 28/28.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo test -q --offline --locked -p slime-lower --test test_provider_scope
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-cli/tests/review_dynamic_providers.py
slime build packages/media/tests/cli --out target/media_cli --target native --offline
python3 -B packages/media/tests/test_jpeg_ycck.py target/media_cli/media_cli
python3 -B crates/slime-port/tests/hash_vectors/review_prefix.py
```

The order evidence records exact setup, compiler revisions, checks and remaining limits. These are implementation checks, with formal qualification still open.

## Staging merges 255–256

- 473b5a08 checks package-qualified capability declarations against the local provider scope. The independent reviewer confirmed that an undeclared sibling capability and a call outside the scope remain rejected. The K-means package snapshot no longer reports E0315.
- 218bf467 advances the Rust translator with owning vector iterators, Hasher trait dispatch, nested item visibility and checked Cargo generated includes. A new independent Cargo crate generated Rust source, text and binary data. Rust and translated Slime each passed its test with zero conversion obligations. Four author suites and strict lint passed. Checked slime-hir translation reported three errors at this checkpoint, all related to remaining static storage.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-cli/tests/review_package_provider.py
cargo test -q --offline --locked -p slime-migrate --test z01_generated --test z01_block_visibility --test z01_owned_iteration --test z01_from_str
cargo clippy -q --offline --locked -p slime-migrate --lib --test z01_generated --test z01_block_visibility --test z01_owned_iteration --no-deps -- -D warnings
```

Package-wide migration, static storage and qualification remain open. The individual order evidence has the local command context and measured results.

## Staging merges 257–260

- cd1f9929 translates Rust text patterns, including UTF-8 character cases.
  The independent reviewer cases and source commands are in
  [Z01 text patterns](../Z01/text-patterns.md).
- e28b06f1 resolves generic static trait methods for concrete receiver types.
  The independent u32/u64 reviewer case passed VM, JIT, native and Wasm.
- ae986d86 translates inline Rust glob imports and Option callback patterns.
  The independent Rust and translated Slime cases passed; see
  [Z01 Option patterns](../Z01/option-patterns.md).
- ef6736b6 admits pollable S04 tasks with discard and cancellation hooks to
  compact JIT frames. A new reviewer case covered zero, one and seven parent
  scopes and a failed single parent. The existing discard and mixed-route
  cases passed. See [S04 discard](../S04/discard.md). Network waits and the
  million-task qualification remain open.

The S04 reviewer used these focused commands on macOS arm64 with Rust 1.100.1
and LLVM 23.1.8. The other order pages record their exact commands.

```sh
PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=../jan-dispatch/target cargo test --locked --offline -p slime-cranelift --test s04_review_discard_boundaries compact_discard_handles_empty_single_and_many_parents -- --nocapture
PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=../jan-dispatch/target cargo test --locked --offline -q -p slime-cranelift --test s04_discard
PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=../jan-dispatch/target cargo test --locked --offline -q -p slime-cranelift --test s04_review_aspen_jit_coro_adversarial mixed_coro_and_fiber_fallbacks_plus_verify_memory
PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=../jan-dispatch/target cargo clippy --locked --offline -q -p slime-cranelift --test s04_review_discard_boundaries --no-deps -- -D warnings
```

All four checks passed. These are staged implementation checks, not formal
acceptance or final candidate qualification.

## Staging merges 261–263

- 41b17761 shares lexical provider discovery across tests, function lowering
  and capability checking. Independent array-element providers passed VM and
  JIT, and the previously failing K-means reviewer case checked and passed.
  The checker still rejects a sibling call outside the provider body. See
  [provider expressions](../Z02/provider-expressions.md).
- 18896034 bundles the existing `std.crypto` source and adds an explicit
  SHA-256 context wipe/reset lifecycle. A reviewer interleaved two contexts,
  hashed 1,025 bytes across multiple blocks, and matched independent Python
  SHA-256 constants on VM, JIT, native and Wasm. The Rust differential and
  standard module check passed. Existing bundled Ed25519/X25519 cases exceed
  the default VM step budget; that qualification gap remains open. See
  [SHA context](../Z02/sha-context.md).
- 9f87f6cf translates the pinned K-means package with 218 production
  functions and all 78 tests, including an independent given-centers case.
  Blood passed 78/78; translated Slime JIT passed 78/78 with zero reuse in
  42.09 seconds. Six pinned package ports remain incomplete. See
  [linked package evidence](../Z02/README.md).

The reviewer used these focused commands in clean worktrees. The source
pages contain build setup and the rest of the author commands.

```sh
../jan-provider-expr/target/debug/slime test crates/slime-lower/tests/review_provider_array.slime --backend vm --no-record --json
../jan-provider-expr/target/debug/slime test crates/slime-lower/tests/review_provider_array.slime --backend jit --no-record --json
../jan-provider-expr/target/debug/slime check target/review-kmeans-slime --json
../jan-provider-expr/target/debug/slime test target/review-kmeans-slime --backend jit --no-record --json --jobs 2
../jan-sha-wipe/target/debug/slime check std/crypto/tests/review_interleaved_sha.slime --json
for b in vm jit native; do ../jan-sha-wipe/target/debug/slime run std/crypto/tests/review_interleaved_sha.slime --backend "$b" --no-record --json; done
../jan-sha-wipe/target/debug/slime build std/crypto/tests/review_interleaved_sha.slime --target wasm -o target/review-interleaved-wasm
PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=../jan-dispatch/target cargo test --locked --offline -q -p slime-pkg --test sha_context
PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/homebrew/opt/lld@23/bin:$PATH" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR=../jan-dispatch/target cargo test --locked --offline -q -p slime-stdlib --test stdlib_check all_std_modules_parse_format_roundtrip_and_type_check
```

The Wasm review called `main()` and checked both its result and trap code;
both were zero. Formal acceptance and cross-platform qualification remain
open.

## Staging merge 264 and pause

- 11a4596d advances the pinned Merkle port to 83 clean production functions,
  all 311 source comments and 28 translated tests. The reviewer added a
  three-leaf tree with UTF-8, an empty leaf and an uneven frontier. Its root
  matched an independently computed SHA-256/RFC 6962 constant. Blood and
  translated Slime JIT each passed 28/28 with zero skipped or reused tests.
  Five pinned package ports and final qualification remain open.

These are the review commands. They ran with the pinned Blood v0.0.27 toolchain
and the staged SHA-enabled compiler; see [Z02](../Z02/README.md) for the
immutable source pin and reader setup.

```sh
BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1 $HOME/.blood/toolchains/v0.0.27/blood test --offline
../../targets/jan-port24/release/slime-port pkg blood target/review-merkle-blood/pkg/merkle -o target/review-merkle-slime --json
../jan-sha-wipe/target/debug/slime check target/review-merkle-slime --json
../jan-sha-wipe/target/debug/slime test target/review-merkle-slime --backend jit --no-record --filter 'UTF8 empty and uneven leaves' --json
../jan-sha-wipe/target/debug/slime test target/review-merkle-slime --backend jit --no-record --json --jobs 2
```

This is staged implementation, not formal acceptance. The coordinator paused
here for transfer to another agent. Review of the tuple-struct, first-item
inference and partial JSON-RPC branches remains open; their hashes and
remaining work are in [HANDOFF.md](../../../HANDOFF.md).
