# Offline upgrade and replay compatibility

Run this check with trusted local Slime toolchains on their matching host.
It executes those compilers and the native programs they build. It uses the
current installer with local files and a new temporary home. It leaves the
work directory printed on the first line available for inspection. The host
needs Python 3.11+, Clang, the platform SDK, SQLite, shasum and curl.

```fish
python3 -Bu bench/v008/upgrade/verify.py \
  /path/to/installed-0.0.6 \
  /path/to/slime-0.0.7-macos-arm64.tar.gz \
  /path/to/slime-0.0.8-macos-arm64.tar.gz
```

Each argument accepts a toolchain tarball with its adjacent `.sha256` file
or an extracted prefix containing `bin/slime`, `share`, `LICENSE` and
`SHA256SUMS`. The harness checks every file under `share/slime` plus
`bin/slime` and `LICENSE` against the original manifest. It rejects missing,
unlisted, changed or linked payload files. Unrelated tools and user links
outside those paths stay in the source prefix.
A copied prefix exercises installed contents only. It cannot verify the
original compressed archive or its installer.

The same client must return 42 under all three compilers. Each newer
compiler must reject a stale locked check with E0221, preserve the lock,
then regenerate it on an explicit offline build. The test compares the
package records across versions and checks the original compiler against
each relocated snapshot.

For the original 0.0.7 archive gate, add `--require-v007-release`. This
requires the matching macOS ARM64 or Linux x86-64 tarball and checks the
download, installed compiler and manifest against the
[recorded release](../../v007/packaging_audit.json). A fresh local rebuild
with the same version can exercise compatibility without that flag.
`matches_v007_archive` is null for a copied prefix. Other versions still
need independent artifact provenance. An adjacent checksum alone cannot
identify a published release.

Run `python3 -B bench/v008/upgrade/test_install.py` for the small local
fixtures. They test the actual shell installer with synthetic files and
a version-printing script. They provide no compiler compatibility result.

## Recording provenance

- **SLMRUN01** comes from a fresh 0.0.6 unsigned subtraction trap. The
  installed 0.0.7 and 0.0.8 readers must agree. Version 0.0.8 must reject
  both the original code and a constant 999, then accept the bounds check.
- **SLMRUN02 Shop** comes from the macOS ARM64 0.0.7 recorder built for
  revision `6346d06ea879`. Its executable SHA-256 was
  `c9e0a3b4b12f0875745312dfdcf7ddc59b0a783fae502fe871722b1eb0980eb9`.
  The saved [synthetic recording](shop-v007.slimerun) used requests A, B
  and A_retry from the [Shop demo](../../v007/shop_demo/run_demo.py). The
  recorder redacted the synthetic Authorization header. The retry reads
  the original receipt, rolls back and leaves the ledger at 7,500 cents.
  Both readers must reconstruct the same complete report, except for the
  documented `0.0.7 → 0.0.8` row-version fix (commit `f181e70a`): `0.0.7`
  skipped bootstrap prestate and re-upserted full `SLMP v1` snapshots via
  `MemDb::stage`, emitting `balance["1"].version = 4` and
  `receipts["1"].version = 2`, whereas `0.0.8` restores the authoritative
  `SLMP v1` snapshot version `1` for both rows. `verify.py` pins both
  sides explicitly and requires exact equality on every other field
  (including `receipts["2"].version = 1`, `pk`, `cols`, and `outcome`).
  The 0.0.7 Mac
  toolchain omits the static HTTP library and its original build directory
  is unavailable. The fixture came from the preserved native recorder.
- **SLMRUN02 W5** tests the reverse direction. The installed 0.0.8 compiler
  builds a real W5 service with a planted one-cent error per order. On Linux,
  `0.0.8` emits `SLMP v2` row-delta snapshots (`delta_version: 1`), which
  predate `0.0.7`: the `0.0.7` reader must still agree on every header,
  request, scope and outcome field while returning `"db_state": {}`, and
  `0.0.8` must reconstruct the ledger of 18, two wrong orders worth 8 and 12,
  and receipts `A` and `B`. This check makes no claim about a 0.0.7 W5 writer.

For both services the installed 0.0.8 CLI builds candidates, proves them
against the recording, retains a case and tests it offline over loopback and
private SQLite state. Broken candidates must fail at the specified request
and value. Repaired candidates must pass with complete handle accounting.
Each recording is also truncated in a private copy to test rejection.

## Verified Linux result at `dff72063`

Strict `--require-v007-release` (`0.0.6 → original 0.0.7 → 0.0.8`) **PASSED (`exit 0`)** on exact frozen `dff720638aa560f9c1ffd439f069a47becc9ad0e` inside a Rosetta 2 `linux/amd64` Ubuntu 24.04 container (`Clang 23.1.8`, `SQLite 3.45.1`; not physical x86-64 hardware):

- **`0.0.6`:** `slime-0.0.6-linux-x86_64.tar.gz` (`11,130,964 B`, SHA-256 `8447c24605a332cb1a3a4090b9fb8d1b5203af40b5a0a12467f24d2a4b7bb1ae`, `110` members, installed `c38c9f4f...`, manifest `e2a52367...`).
- **Original `0.0.7`:** `slime-0.0.7-linux-x86_64.tar.gz` (`12,029,151 B`, SHA-256 `0f7a9723a92c5d08c81f4fe08df6d75f56cab3a5083db87dff5cf1cbb50c34e2`, `129` members, installed `6771c393...`, manifest `b0ad68b6...`) — **`matches_v007_archive: true`, `matches_v007_install: true`**.
- **`0.0.8` (`dff72063`):** `slime-0.0.8-linux-x86_64.tar.gz` (`13,426,044 B`, `12.80 MiB`, SHA-256 `37ccd2dcfb980e6ed924e36426bba120ce28ae03ebb94586fe22f5741ddccefc`, `159` members, installed `52e94f9e...`, manifest `357e5654...`).
- Verified native builds, stale lock refusal (`E0221`), explicit regeneration/rollback, `debit.slimerun` (`0.0.6` underflow/decoy/repair), `shop-v007.slimerun` (with the documented `f181e70a` row-version fix pinned above), and `orders.slimerun` (`SLMP v2` reverse rewind pinning `0.0.7` empty `db_state`, broken `8` vs `7` fail, good pass).
