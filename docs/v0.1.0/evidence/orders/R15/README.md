# R15 evidence: Restore reproducible kits and locked builds

See [the full Linux and macOS kit results](combined.md) for the R06 merge,
[private replay](replay.md) for the original measurement failure and
[earlier measurements](resume.md) for previous revisions. No release
or publication occurred.

## Latest integration smoke checks

I fetched and merged integration `1ddd91fb4ebc151a02834556e4befe423dd05ad1`
into the author branch as `639cbc89d0756c0088f6be1e9fb34fc02024b7bd`.
This brings in the R09 compiler and runtime changes. The full sizes and
rollback results linked above refer to the earlier kit revision. On
macOS 27.3.1 arm64 I checked the merged compiler and runtime as follows.

```sh
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS=2
for run in 1 2 3; do
  cargo test --offline --locked -p slime-cli --test reproducible_locks --test specializations
done
for suite in test_stage_compiler test_pack_archive test_compare_toolchains; do
  python3 -B tools/dist/"$suite".py
done
export CARGO_BUILD_JOBS=1
stage=$(mktemp -d)
bash tools/dist/stage-runtime.sh "$stage/share/slime"
python3 -B tools/dist/test_kit_runtime.py "$stage/share/slime/runtime"
python3 -B tools/dist/test_replay_peers.py "$PWD/target/debug/slime"
```

All three checks of the 62 archived projects passed in 6.93, 5.42 and
5.61 s. Specializations passed in 0.97, 1.23 and 0.99 s. All 12 packaging
tests passed. The staged runtime matched all 39 required files byte for
byte and excluded the 24 local test drivers. The ordinary, recorded,
other-listener and private Dispatch controls passed on the merged build.

| Merged local log | SHA-256 |
| --- | --- |
| Lock and specialization run 1 | `dc04b43f4fe7d5d26e9988ce049b1033e83e424959ff22aaccc1bf9f28210f27` |
| Lock and specialization run 2 | `f93dee4df3a34bbf8f402e8ec8a2bf2a61138a80bb512e49e2e7bf2b64a76f26` |
| Lock and specialization run 3 | `ba7323edbb83b91f7113ccd56b085fc537d4082e17c3541f9a1e15ca37d88277` |
| Four peer controls | `09c64a895c2b39c17d21a513757838a285a7a142d6079ac14cf51caade06ae94` |

## Previous measurements

The following record covers the earlier submission.

- Original base: `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008`.
- Return-merge base: `v0.1.0/integration` at `f9400fcb6681b41ddc2864521274280e43cb8ff8`
  (`f9400fcb`), merged into the work branch at
  `9b33c8a14c16c40838f0ae660102a1e0e0f28396`.
- Work branch: `v0.1.0/work/R15-restore-reproducible-kits-and-locked-bui`.

## Commits

| Commit | Change |
| --- | --- |
| `97874acf85c876292d9b7770760b81e1a8ff88e9` | Added failing regression test `crates/slime-cli/tests/reproducible_locks.rs` (verified failing before the lock refresh). |
| `0891f55933def0461eb324fc2954b5d90aded8f6` | Regenerated the four originally stale `slime.lock` files with the candidate compiler. |
| `b2d26bc50249d0fdc2e3562f46121d1addd391d7` | Applied the Linux x86-64 size profile to the macOS ARM64 SDK compiler and removed the duplicate full `std` copy from the standalone `stream_parser` package. |
| `ec02d4b9c06dd2b2643283a178ba3abe935b83a4` | Formatted the new regression test (one line only; not part of kit payloads). |
| `1722cc65e26850338ea0ce978aa11355805229e3` | Recorded the original R15 evidence. |
| `9b33c8a14c16c40838f0ae660102a1e0e0f28396` | Merged `origin/v0.1.0/integration` (`f9400fcb`, including R06/R12/R17) into the work branch. |
| `0c26526e2acd73ae08957fa8d07ec00015c53031` | Refreshed `packages/stream_parser/slime.lock` for the merged tree; both final kits measured from this revision. |
| The commit containing this file | Refreshed evidence only. |

## Machine and tool versions

macOS 27.3, ARM64 (Apple M1 Pro), 2 build jobs, SSD target directory.
rustc 1.99.1, cargo 1.99.1, LLVM/Clang/LLD 23.1.8 (Homebrew),
Node v25.6.1, Python 3.14.6, git 2.53.0, Apple gzip 487.60.2.
`tools/check_env.sh --verify` passed all required checks.

## Failure ledger (no test skipped, muted or loosened)

| Failure | Cause | Fixing commit | Test / proof |
| --- | --- | --- | --- |
| `slime-cli tests/specializations.rs` failed on original base | `packages/stream_parser --locked` failed E0221: locked `json` hash `10ea54d8…` vs `11b7002d…` | `0891f559` | `specializations` passed 3/3 after refresh |
| Archived projects `apps/life_of_jesus/{globe,pedestal,story}` locked check failed E0221 | Their locks pinned old lock toolchain `slime-0.4.0` instead of `slime-0.0.10` | `0891f559` | `reproducible_locks` passed 3/3; manual 62/62 check passed |
| Archived project `packages/stream_parser` locked check failed E0221 on original base | Stale `json` content hash | `0891f559` | `reproducible_locks` passed 3/3; `node packages/stream_parser/check.mjs` passed |
| `tools/dist/package-kit.sh` rejected the offline SDK at `10,301,940 B` | macOS compact profile left dependencies/crates at `opt-level=3` and staged the entire `std` twice (once under `stream_parser`) | `b2d26bc5` | `package-kit.sh` exit 0; sizes below |
| Returned merge: `reproducible_locks` and `specializations` failed E0221 3/3 on merged base | Base R06 (`4ed81b95`) and R12 (`72c91e55`) changed `std/http.slime` and `std/ui.slime` after R15 branched, so `json` package hash became `90d6818e…` instead of `11b7002d…` | `0c26526e` | Both tests passed 3/3 after refresh; all 20 tracked locks pass locked checks |

No test was skipped, ignored, deleted or had an expectation loosened. Lock
regeneration changed only expected fields: three `toolchain` lines from
`slime-0.4.0` to `slime-0.0.10` (package versions `0.4.0` remain package
versions), `packages/stream_parser`'s `json` `sha256` to `11b7002d…` on the
original base, and to `90d6818e4385ca65f476a8417b7f6268ddf0d1c557a47cfb0b6a1e236d5ca6ae`
after merging `f9400fcb`.

## Lock proof (merged tree)

Commands (from the repository root; candidate binary was built from the merged
tree with `cargo build --locked -p slime-cli --bin slime`):

```sh
SLIME=target/debug/slime
cargo test --locked -p slime-cli --test reproducible_locks -- --nocapture
cargo test --locked -p slime-cli --test specializations -- --nocapture
# Refresh packages/stream_parser after the merge:
"$SLIME" build packages/stream_parser --offline --lib --target web --out "$TMP/sp"
# Repeat both named checks three times:
for i in 1 2 3; do
  cargo test --locked -p slime-cli --test reproducible_locks
  cargo test --locked -p slime-cli --test specializations
done
```

Before the merged refresh:
- `reproducible_locks`: FAILED, `packages/stream_parser (locked=true)` E0221
  `json` hash mismatch: lock expects `11b7002d…`, current `90d6818e…`.
- `specializations`: FAILED, node build of `packages/stream_parser --locked`
  emitted the same E0221.
- Diff of the refreshed lock is one line: `json` `sha256` ->
  `90d6818e4385ca65f476a8417b7f6268ddf0d1c557a47cfb0b6a1e236d5ca6ae`.

After (macOS ARM64, merged tree, three runs each):
- `reproducible_locks`: 3/3 passed (18.79 s, 20.82 s, 16.30 s); this test
  checks all 62 archived projects from
  `docs/v0.1.0/evidence/0.0.10/projects.txt` offline with `--locked` where the
  list marks `locked`, and verifies lock presence matches that marker.
- `specializations`: 3/3 passed (5.40 s, 4.81 s, 7.01 s).
- Manual check of all 62 archived projects with the extracted final SDK release
  binary: `TOTAL 62 PASS 62 FAILS 0`.
- All 20 tracked `slime.lock` files checked with the candidate binary
  (`check <dir> --offline --locked`): `LOCKFILES_FAILS=0`.
- `SLIME=<debug candidate> node packages/stream_parser/check.mjs`: passed
  (debug + release + unused-dependency control).

Original-base proof (before the merge) is retained in the logs listed below:
- `reproducible_locks` failed with the four original stale locks; after
  `0891f559` both named tests passed 3/3 and all 62 archived projects passed
  with the extracted SDK binary.

Linux-host repetition of the named tests was not run on this Mac; see
"What remains not true".

## Kit size proof and compressed contributions

The exact original base build (`bash tools/dist/package-kit.sh` at
`be386d0b`) was rejected by `pack_archive.py`:

```text
Built …/slime-0.0.10-be386d0b9dad-macos-arm64.tar.gz (10301940 bytes, sha256=0d1ea591e0fa19cc8840fbfbd0bb7ce5cde67cbfeb92f41c966ee2b1c695e2df)
ERROR: offline kit exceeds 10 MB decimal budget: 10301940 bytes
```

The earlier audit observed `10,361,714 B` at `cdc18ee3`. Against the exact base
build here, `10,000,000 - 10,301,940` required at least `301,940 B` saved.
The merged-base build at `0c26526e` remains under budget.

Compressed contributions (individual gzip -9 of each file, reconstructed from
the same clean revisions; full archive is one gzip stream):

| Component | Before `be386d0b` | After `0c26526e` (merged) | Saved |
| --- | ---: | ---: | ---: |
| `bin/slime` raw | 20,329,664 | 14,893,280 | 5,436,384 |
| `bin/slime` gzip -9 | 8,907,854 | 7,226,335 | 1,681,519 |
| `share/slime` raw (files) | 4,977,822 | 4,561,763 | 416,059 |
| `share/slime` gzip -9 (sum of files) | 1,422,498 | 1,331,663 | 90,835 |
| `share/slime/lib/libslime_net_ffi.a` raw / gzip -9 | 734,120 / 221,005 | 734,224 / 221,005 | kept, not duplicated |
| `DejaVuSans.ttf` raw / gzip -9 | 759,720 / 381,847 | 759,720 / 381,847 | kept |
| `NOTICES.txt` raw / gzip -9 | 883,237 / 33,634 | 883,237 / 33,634 | kept |
| `files.sha256` raw / gzip -9 | 35,801 / 13,538 | 32,250 / 13,444 | 3,551 / 94 |
| Final SDK archive | 10,301,940 | 8,567,715 | 1,734,225 |

The pre-merge R15 build at `b2d26bc5` was `8,546,090 B`; merging `f9400fcb`
added `21,625 B` from base compiler/std changes and the refreshed lock, still
`1,432,285 B` under the limit.

Changes:
- `tools/dist/macos-kit.toml` mirrors the Linux x86-64 size profile: global
  `opt-level = "z"` for the distribution compiler and dependencies while
  `slime-vm`, `slime-tasks` and `slime-math` stay at `opt-level = 3`,
  `slime-syntax/check/lower/mir/db` at `"s"`, and CLI/tool crates at `"z"`.
  Generated Slime programs keep their existing target/optimization settings and
  every compiler backend remains enabled.
- `tools/dist/build-compiler.sh` applies that profile only to the compact
  (offline kit/toolchain) compiler build on `macos-arm64`.
- `tools/dist/package-kit.sh` stages only `std/slime.toml` and `std/json.slime`
  inside the standalone `share/slime/packages/stream_parser/std`. The full
  standard library remains at `share/slime/std`; the standalone package's only
  dependency is the self-contained JSON parser (`json.slime` has no imports).
  This alone saved 63,486 B in the archive when tested against the base binary.
  All other examples, runtime C sources, desktop font, CLAP headers, Dispatch
  files, contracts, skill, notices and the native network archive are retained.

Final SDK build (`bash tools/dist/package-kit.sh`, commit `0c26526e`, clean
HEAD, macOS ARM64, 16m02s wall on the loaded host, exit 0):

- Archive: `slime-0.0.10-0c26526e2acd-macos-arm64.tar.gz`
  - `8,567,715 B` (budget `10,000,000 B`; headroom `1,432,285 B`)
  - sha256 `5eb5891ac3e2f9a61dd0024e041ca57eac417da841701a65861bc6c18c72e8aa`
  - revision recorded in kit: `0c26526e2acd73ae08957fa8d07ec00015c53031`
  - compiler sha256 `708035f22f2031020e99d505910d01c7ec8a25f8edb920812a518cffd99c67a0`
  - manifest sha256 `e0d6c58d9df3b7507c2f4a50d8984871b09d3253fca905176a8db5fedf9dd433`
  - 276 files, 69 CLAP headers.
- Built-in extraction check passed: `Installed toolchain smoke test passed`
  (includes generated projects, native/web/C builds, locked offline dependency,
  read-only fixture, `dsp_cartridge`, `priority_queue`, `owned_index`,
  `stream_parser` including standalone copy, POSIX stream runtime,
  `slime-check-upgrade` offline upgrade/downgrade/relocation/tamper rollback).
- `verify-dispatch.sh` on the extracted kit passed:
  `ISOLATED_DISPATCH: PASS` (offline Dispatch project test and context lookup,
  compute build, replay reproduction, bundle).
- `python3 -B bench/v06/w8/check-kit.py <archive>` passed and reported the
  manifest/revision/clap header checks above.
- Full shipped example set checked and tested offline from the extracted kit:
  `ALL_EXAMPLES_OFFLINE: PASS` (all 7 single-file examples and both package
  examples: `cartridge_demo`, `dsp_cartridge`).
- `check-second-project.sh` against the extracted kit binary passed:
  `Second-project offline vendoring, upgrade, downgrade, rollback, reproducible
  rebuild, tamper, missing-cache, and incompatible-ABI checks passed`.

Development kit at merged commit `0c26526e`:

- `SLIME_DIST_OUT=dist/toolchain bash tools/dist/package_toolchain.sh --verify`:
  exit 0, `ISOLATED_VERIFY: PASS`, archive
  `slime-0.0.10-macos-arm64.tar.gz`, `12,210,492 B` (11.64 MiB; budget
  `15,728,640 B`), sha256
  `b89333ceea0ed5855786f6b493e3a1365e27647250bcdd74ce3d84febecf1f5e`.
- The same build with `--verify-preview` produced the same `12,210,492 B`
  archive and passed `ISOLATED_DISPATCH: PASS`, then failed in `verify_w7.mjs`
  with `W7 source or fixture changed after pinning`: merged base commit
  `80fb946e` (R17) added 8 lines to `apps/slime_importer/src/main.slime`
  (`actual_source_lines` 2707 vs pinned 2699 in
  `bench/v03/w7/public-pin.json`). That base pin drift is outside R15's allowed
  files and is reported below; it does not affect the R15 locks or kit size.
- Extracted retained development archive and ran independently:
  - `tools/dist/verify-dispatch.sh` -> `ISOLATED_DISPATCH: PASS`.
  - `tools/dist/check-upgrade.sh` -> offline install, upgrade, downgrade,
    relocation and tamper/rollback controls passed (exit 0).
  - `tools/dist/check-second-project.sh` -> passed (exit 0).
  - All 9 examples plus the two example packages checked and tested offline
    from a copy with a Cargo-blocking guard on `PATH`:
    `DEVKIT_ALL_EXAMPLES_OFFLINE: PASS`.

## Controls, costs and logs

- Failing controls: base locks fail E0221 in both named tests and in the 62
  project sweep; merged-base `packages/stream_parser` failed E0221 in both named
  tests before `0c26526e`; base `package-kit.sh` rejects `10,301,940 B`;
  intentional stale/tampered-lock controls in `check-upgrade.sh` and
  `check-second-project.sh` still reject with E0221 (those scripts passed).
- Passing controls: 58 of the 62 archived projects passed before the original
  lock refresh and all 62 pass after both refreshes; `test_pack_archive.py` (2)
  and `test_compare_toolchains.py` (8) pass; formatting of the new test passes
  `rustfmt --check`; `cargo clippy --locked -p slime-cli --test
  reproducible_locks --no-deps -- -D warnings` passes. A full closed-world
  Clippy run is blocked by pre-existing `slime-mir` `needless_range_loop`
  warnings owned by strict-lint repair (R18), not by this change.
- `cargo test --locked -p slime-pkg`: modules 19/19, pkg_suite 15/15,
  source_roots 1/1; `t23_pkg_trust` 3/4 with
  `add_package_from_pinned_git_repo_and_signed_static_registry` blocked by this
  machine's global git author-guard hook (the test commits as `Slime CI
  <ci@slime.dev>`); the hook was not bypassed and no test was changed.
- Costs: SDK archive −1,734,225 B (−16.8%) vs the original base build;
  compiler raw −5,436,384 B, compressed −1,681,519 B. Merged base added
  +21,625 B vs the pre-merge R15 SDK. Build times above include shared-host
  load; no guarded program or generated binary size changed (compiler-only
  profile).
- Large logs are kept outside Git. SHA-256 of the logs cited here:

```text
89bc68196f9130308e3c5066207b5251d40350163e3968429af1528c07f79401  baseline-package-kit.log
d3f55e8a08e3172b189c6627c091e1b339594d48a59d614432049d2c80069994  final-package-kit.log
aa21197d9db103ca775fa152bb3b65add277b9035d61c9f85162b957c9200a0d  final-package-toolchain.log
a91c1f05f5c49546a47d0f1009ae6d5f2e59120d79383ee2bef1280bc302aedd  baseline-projects.log
224939bd0941bca5f1a68bad21d2323551048437b3c0539cad65db864a269070  final-projects-62.log
e3f8f5a4e629e9d33a6f68897ea8fb5db0b8adf0863d5fb50981c0fce9898399  reproducible-locks-before.log
3e40068d02e313a0440f865b10ab0af79c295be5ef7cad82e4bd9221b2430b14  specializations-before.log
52a60ca2ea76dfaff9148589a9c6cf01878bece8d72ea550cf865966b63aef86  after-locks-3x.log
39ef73fdeb6d441e3ff9f390071295ae325298b745943c2ae06d363572180378  stream-parser-check.log
d244c3700e7e5e28d3fd4b37d40deaa7dc3647ba8d81daa5623b93546e204547  final-check-kit.json
fdf7669c272df7845042a23717e1095adf053f78ec80b1a2ef149350b577cdcb  final-kit-contributions.json
a7b4765515b0a2b116af3870c193e81ba706ca6c34a2db19e88037a4a8bd0649  final-sdk-examples.log
cb4f8b5cf567ad3439de6f5dc4a20e6620bff3e518820aadd2d443f889e4dd7d  final-sdk-second-project.log
dbd6ce22d689cedebb912f0cd026c1fa53f92310b4eb3df088ae051d457726ba  final-devkit-rollback.log
608f8f162273795706ac7002833bcafed55916bf83cf9f9995db333f1e3a5bbc  final-devkit-second-project.log
7a237147d5d1d6a5b3765c8044fec9f8ec1bb11b700e760b42daa8cb6b55ebcc  final-devkit-examples.log
1c4167057a4b24095284820ecb2a7d4755de4bd51324ce81849dbf38d5bd1392  final-slime-pkg-tests.log
7b96211a4d35cb3fd3fddfe5ca21e3a092f9a2d415a8ed9369eb49e052dd6167  r15-return-build.log
af147a3c04cdc388536308d8837835e366a9ab9df8385855735d9769ec711f8f  r15-return-before.log
88d815decdb793d5b865ac0ea35694e074117de28afa361f92ed6b74b5d0dfbf  r15-return-regen.log
3f4099dd671f55ae5041123e6cb61876faed76091780d030d4e1613de7fae824  r15-return-after-3x.log
4328e2a4165cf8873d3a1b95329196664f66655a47606c41fa996af31c907c1d  r15-return-package-kit.log
29c0b33c04a386abf8d9992af72b78c79c0cb87fe965ec43264168bd8eb8127c  r15-return-package-toolchain.log
8c5ac84e23da60bddd329419760ffc95ac76620237904cca0972e6ae12af873f  r15-return-devkit-verify.log
3c58c70f130a56ed74b3f72e24e1d83387b3aa93e443fbc237242748054e6cc5  r15-return-devkit-dispatch.log
50292a9a1ea067ed3f6dc27d347cbeab4f628eb3bb29fc397fba402eca1782a9  r15-return-devkit-rollback.log
a990c25d8f7761d57952767161865410110de9ae4d0a9535f7743018cd03d718  r15-return-devkit-second-project.log
7a237147d5d1d6a5b3765c8044fec9f8ec1bb11b700e760b42daa8cb6b55ebcc  r15-return-devkit-examples.log
224939bd0941bca5f1a68bad21d2323551048437b3c0539cad65db864a269070  r15-return-projects-62.log
7e19732f8771fb3d2c873811a594527c532fb0b732bd0dc64f5db0300248d046  r15-return-check-kit.json
c3e4bd59f72793a7c135130505bd1bb54033e8112241be5ec356b004b8b98971  r15-return-kit-contributions.json
0b7615e3e2119fedc1590c9fe0b73ee703d0979e2e4c51bc4f1b7ff77e5463c4  r15-return-stream-parser-check.log
```

## What remains not true / open checks

- Linux x86-64 SDK and development kits were not built or verified here
  (macOS ARM64 host). The Linux x86-64 size profile is unchanged; Linux
  extraction, Dispatch offline and rollback need a Linux host for A16/R19.
- Windows, Linux ARM64 and other target profiles were not built or installed.
- Linux desktop installer details shared with X03 (HarfBuzz, debug-symbol split,
  permission prompts, text renderer) need Linux hardware and were not attempted.
- Merged base has a W7 pin drift outside R15: commit `80fb946e` (R17) added
  8 lines to `apps/slime_importer/src/main.slime` but
  `bench/v03/w7/public-pin.json` still pins `actual_source_lines: 2699`
  (actual 2707). `package_toolchain.sh --verify-preview` therefore fails at its
  `verify_w7.mjs` stage on the merged base; R15 did not change those files and
  did not edit the pin. The R15-specific development-kit proof was rerun with
  `--verify` plus independent Dispatch, rollback, second-project and full
  example offline checks, all passing.
- The full `bash tools/ci.sh` gate was not run on this branch; other stage-1
  repairs are landing concurrently and the base has known failures assigned to
  other orders. Focused checks above cover the R15 changes.
- The separate `--compact` standalone toolchain archive was not packaged
  independently; its compiler build profile is exercised by the SDK kit build
  and the archive writer by `test_pack_archive.py`/`test_compare_toolchains.py`.
- Machine-specific: `cargo test -p slime-pkg`'s `t23_pkg_trust` git fixture is
  blocked by this host's global commit-author hook as noted above.
- W8 Lens SDK member embedding is skipped on macOS by existing packager design
  (Linux-only archive).
- No publication, tag, release, deployment or push to `main` was performed.
