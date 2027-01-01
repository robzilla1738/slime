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
