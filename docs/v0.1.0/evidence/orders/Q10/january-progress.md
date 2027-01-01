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
