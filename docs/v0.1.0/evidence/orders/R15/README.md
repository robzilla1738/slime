# R15 evidence: Restore reproducible kits and locked builds

Status: submitted for independent review. No publication or release.

Base: `v0.1.0/integration` at `be386d0b9dade3ce6c16d885163c08ee14a66008` (`be386d0b`).
Work branch: `v0.1.0/work/R15-restore-reproducible-kits-and-locked-bui`.

## Commits

| Commit | Change |
| --- | --- |
| `97874acf85c876292d9b7770760b81e1a8ff88e9` | Added failing regression test `crates/slime-cli/tests/reproducible_locks.rs` (verified failing before the lock refresh). |
| `0891f55933def0461eb324fc2954b5d90aded8f6` | Regenerated the four stale `slime.lock` files with the candidate compiler. |
| `b2d26bc50249d0fdc2e3562f46121d1addd391d7` | Applied the Linux x86-64 size profile to the macOS ARM64 SDK compiler and removed the duplicate full `std` copy from the standalone `stream_parser` package. Both measured kits were built from this clean revision. |
| `ec02d4b9c06dd2b2643283a178ba3abe935b83a4` | Formatted the new regression test (one line only; not part of kit payloads). |
| The commit containing this file | Evidence only. |

## Machine and tool versions

macOS 27.3, ARM64 (Apple M1 Pro), 2 build jobs, SSD target directory.
rustc 1.99.1, cargo 1.99.1, LLVM/Clang/LLD 23.1.8 (Homebrew),
Node v25.6.1, Python 3.14.6, git 2.53.0, Apple gzip 487.60.2.
`tools/check_env.sh --verify` passed all required checks.

## Failure ledger (no test skipped, muted or loosened)

| Failure | Cause | Fixing commit | Test / proof |
| --- | --- | --- | --- |
| `slime-cli tests/specializations.rs` failed | `packages/stream_parser --locked` failed E0221: locked `json` hash `10ea54d8…` vs current `11b7002d…` | `0891f559` | `specializations` passed 3/3 after refresh |
| Archived projects `apps/life_of_jesus/{globe,pedestal,story}` locked check failed E0221 | Their locks pinned old lock toolchain `slime-0.4.0` instead of `slime-0.0.10` | `0891f559` | `reproducible_locks` passed 3/3; manual 62/62 check passed |
| Archived project `packages/stream_parser` locked check failed E0221 | Same stale `json` content hash as above | `0891f559` | `reproducible_locks` passed 3/3; `node packages/stream_parser/check.mjs` passed |
| `tools/dist/package-kit.sh` rejected the offline SDK at `10,301,940 B` | macOS compact profile left dependencies/crates at `opt-level=3` and staged the entire `std` twice (once under `stream_parser`) | `b2d26bc5` | `package-kit.sh` exit 0 at `8,546,090 B`; `check-kit.py`, smoke, Dispatch and full examples passed |

No test was skipped, ignored, deleted or had an expectation loosened. The new
`reproducible_locks` test failed before the lock refresh with the four E0221
errors above and passes after it. The lock regeneration changed only expected
fields: three `toolchain` lines from `slime-0.4.0` to `slime-0.0.10` (package
versions `0.4.0` remain package versions), and `packages/stream_parser`'s
`json` `sha256` to `11b7002d…`.

## Lock proof

Commands (from the repository root; candidate binary built from the branch):

```sh
SLIME=target/debug/slime
cargo test --locked -p slime-cli --test reproducible_locks -- --nocapture
cargo test --locked -p slime-cli --test specializations -- --nocapture
# Regenerate the four stale locks:
for p in apps/life_of_jesus/globe apps/life_of_jesus/pedestal \
         apps/life_of_jesus/story packages/stream_parser; do
  "$SLIME" build "$p" --offline --lib --target web --out "$TMP/$(basename "$p")"
done
# Repeat both named checks three times:
for i in 1 2 3; do
  cargo test --locked -p slime-cli --test reproducible_locks
  cargo test --locked -p slime-cli --test specializations
done
```

Before:
- `reproducible_locks`: FAILED, 4 archived projects failed: globe/pedestal/story
  E0221 toolchain `slime-0.4.0` vs `slime-0.0.10`; stream_parser E0221 `json`
  hash mismatch.
- `specializations`: FAILED, node `execFileSync` saw E0221 from the locked
  stream_parser build.
- Manual check of all 62 projects from
  `docs/v0.1.0/evidence/0.0.10/projects.txt` (offline, `--locked` where the list
  marks `locked`): `TOTAL 62 PASS 58 FAILS 4`.

After (macOS ARM64, three runs each):
- `reproducible_locks`: 3/3 passed (9.37 s, 7.98 s, 7.78 s; final run 17.82 s
  under host load).
- `specializations`: 3/3 passed (3.27 s, 3.42 s, 3.66 s).
- `SLIME=<extracted SDK binary> node packages/stream_parser/check.mjs`: passed
  (debug + release + unused-dependency control).
- Manual check of all 62 archived projects with the extracted SDK release
  binary: `TOTAL 62 PASS 62 FAILS 0`.
- `python3 -B tools/dist/test_pack_archive.py`: 2 tests OK;
  `python3 -B tools/dist/test_compare_toolchains.py`: 8 tests OK.

Linux-host repetition of the named tests was not run on this Mac; see
"What remains not true".

## Kit size proof and compressed contributions

The exact base build (`bash tools/dist/package-kit.sh` at `be386d0b`) was
rejected by `pack_archive.py`:

```text
Built …/slime-0.0.10-be386d0b9dad-macos-arm64.tar.gz (10301940 bytes, sha256=0d1ea591e0fa19cc8840fbfbd0bb7ce5cde67cbfeb92f41c966ee2b1c695e2df)
ERROR: offline kit exceeds 10 MB decimal budget: 10301940 bytes
```

The earlier audit observed `10,361,714 B` at `cdc18ee3`. Against the exact base
build here, `10,000,000 - 10,301,940` required at least `301,940 B` saved.

Compressed contributions (individual gzip -9 of each file, reconstructed from
the same clean revision; full archive is one gzip stream):

| Component | Before `be386d0b` | After `b2d26bc5` | Saved |
| --- | ---: | ---: | ---: |
| `bin/slime` raw | 20,329,664 | 14,843,952 | 5,485,712 |
| `bin/slime` gzip -9 | 8,907,854 | 7,210,316 | 1,697,538 |
| `share/slime` raw (files) | 4,977,822 | 4,502,383 | 475,439 |
| `share/slime` gzip -9 (sum of files) | 1,422,498 | 1,321,341 | 101,157 |
| `share/slime/lib/libslime_net_ffi.a` raw / gzip -9 | 734,120 / 221,005 | 734,288 / 221,054 | kept, not duplicated |
| `DejaVuSans.ttf` raw / gzip -9 | 759,720 / 381,847 | 759,720 / 381,847 | kept |
| `NOTICES.txt` raw / gzip -9 | 883,237 / 33,634 | 883,237 / 33,634 | kept |
| `files.sha256` raw / gzip -9 | 35,801 / 13,538 | 32,250 / 13,432 | 106 |
| Final SDK archive | 10,301,940 | 8,546,090 | 1,755,850 |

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

Final SDK build (`bash tools/dist/package-kit.sh`, commit `b2d26bc5`, macOS
ARM64, 19m46s wall on the loaded host, exit 0):

- Archive: `slime-0.0.10-b2d26bc50249-macos-arm64.tar.gz`
  - `8,546,090 B` (budget `10,000,000 B`; headroom `1,453,910 B`)
  - sha256 `3f542c20abc25fbeca7cdafa6bff2386acba4f652bd3ff0c03a3d7b0f924b38d`
  - revision recorded in kit: `b2d26bc50249d0fdc2e3562f46121d1addd391d7`
  - compiler sha256 `0a1dcf4929a96757dbcbdd83a69fe02a9258556936dcb4f96e8d6dc7bbec1782`
  - manifest sha256 `598455684fdb3aecbdece383048899077c3d1672bf5247dfe1c9676729fda408`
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

Development kit (`SLIME_DIST_OUT=dist/toolchain bash
tools/dist/package_toolchain.sh --verify-preview`, commit `b2d26bc5`, exit 0,
24m46s wall on loaded host):

- Archive: `slime-0.0.10-macos-arm64.tar.gz`, `12,150,650 B` (11.59 MiB; budget
  `15,728,640 B`), sha256
  `401b448299f062576dcdb62af2b7f4f6cb394e3405d264a3446ca4b27e2151d8`.
- `ISOLATED_VERIFY: PASS`, `ISOLATED_DISPATCH: PASS`, `ISOLATED_PREVIEW: PASS`
  (installed compiler identity, Dispatch offline, editions, replay, W7, Chrome
  audio worklet test).
- Extracted retained archive and ran `tools/dist/check-upgrade.sh` with its
  binary: offline install, upgrade, downgrade, relocation and tamper/rollback
  controls passed (exit 0).
- `tools/dist/check-second-project.sh` against the extracted binary passed
  (exit 0).
- All 9 examples plus the two example packages checked and tested offline from
  a copy with a Cargo-blocking guard on `PATH`: `DEVKIT_ALL_EXAMPLES_OFFLINE:
  PASS`.

## Controls, costs and logs

- Failing controls: base locks fail E0221 in both named tests and in the 62
  project sweep; base `package-kit.sh` rejects `10,301,940 B`; intentional
  stale/tampered-lock controls in `check-upgrade.sh` and
  `check-second-project.sh` still reject with E0221 (those scripts passed).
- Passing controls: 58 of the 62 archived projects passed before the lock
  refresh and all 62 pass after; `test_pack_archive.py` and
  `test_compare_toolchains.py` pass; formatting of the new test passes
  `rustfmt --check`; `cargo clippy --locked -p slime-cli --test
  reproducible_locks --no-deps -- -D warnings` passes. A full closed-world
  Clippy run is blocked by pre-existing `slime-mir` `needless_range_loop`
  warnings owned by strict-lint repair (R18), not by this change.
- `cargo test --locked -p slime-pkg`: modules 19/19, pkg_suite 15/15,
  source_roots 1/1; `t23_pkg_trust` 3/4 with
  `add_package_from_pinned_git_repo_and_signed_static_registry` blocked by this
  machine's global git author-guard hook (the test commits as `Slime CI
  <ci@slime.dev>`); the hook was not bypassed and no test was changed.
- Costs: SDK archive −1,755,850 B (−17.0%); compiler raw −5,485,712 B,
  compressed −1,697,538 B. Build times above include heavy shared-host load;
  no guarded program or generated binary size changed (compiler-only profile).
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
```

## What remains not true / open checks

- Linux x86-64 SDK and development kits were not built or verified here
  (macOS ARM64 host). The Linux x86-64 size profile is unchanged; Linux
  extraction, Dispatch offline and rollback need a Linux host for A16/R19.
- Windows, Linux ARM64 and other target profiles were not built or installed.
- Linux desktop installer details shared with X03 (HarfBuzz, debug-symbol split,
  permission prompts, text renderer) need Linux hardware and were not attempted.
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
