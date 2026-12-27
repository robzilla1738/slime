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
`SHA256SUMS`. The harness copies extracted prefixes without user links.
A copied prefix exercises installed contents only. It cannot verify the
original compressed archive or its installer.

The same client must return 42 under all three compilers. Each newer
compiler must reject a stale locked check with E0221, preserve the lock,
then regenerate it on an explicit offline build. The test compares the
package records across versions and checks the original compiler against
each relocated snapshot.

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
  Both readers must reconstruct the same complete report. The 0.0.7 Mac
  toolchain omits the static HTTP library and its original build directory
  is unavailable. The fixture came from the preserved native recorder.
- **SLMRUN02 W5** tests the reverse direction. The installed 0.0.8 compiler
  builds a real W5 service with a planted one-cent error per order. The
  0.0.7 reader must agree with 0.0.8 on a ledger of 18 and two wrong rows
  worth 8 and 12. This check makes no claim about a 0.0.7 W5 writer.

For both services the installed 0.0.8 CLI builds candidates, proves them
against the recording, retains a case and tests it offline over loopback and
private SQLite state. Broken candidates must fail at the specified request
and value. Repaired candidates must pass with complete handle accounting.
Each recording is also truncated in a private copy to test rejection.
