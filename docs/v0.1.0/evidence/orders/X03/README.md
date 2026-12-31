# X03 — Deliver complete desktop installers

**Agent:** `x03-builder`
**Base commit:** `caa3d2efe3ebc1f19d9a3bf689b97832816fbfa2` (`origin/v0.1.0/integration` at claim; checked for clean 0-conflict merge against latest `8a1a7627617b088f92d16481465bca5bd284e21f` after `V04` + `D06`)
**Work branch:** `v0.1.0/work/X03-deliver-complete-desktop-installers` (PR #185, R2)
**Status:** R1 verified on Linux x86-64 (E2B) and macOS ARM64 (Slots #36/#37); R2 fixes for `#1620` verified on Linux x86-64 (E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `clang 23.1.8`) and macOS Python suite (`12/12`). Submitted for independent R2 review (`X03.external` hardware requirement and honestly disclosed missed targets remain open). No publication.

## Root-cause gaps fixed (R1 + R2 `#1620`)

1. **Shallow Linux & Windows dependency resolution (`crates/slime-cli/src/package/dependencies.rs`):**
   - Only direct `NEEDED` entries matching `libSDL3*` or `libaccesskit.*` were collected, missing transitive runtime dependencies (`libSDL3_ttf.so.0` -> `libharfbuzz.so.0`, `libfreetype.so.6`, `libgraphite2.so.3`, `libpng16.so.16`, `libbrotli*`, `libbz2*`, `libglib-2.0*`, `libpcre2-8*`, etc.), `RPATH`/`RUNPATH` (`$ORIGIN`), multiarch libdirs, and transitive non-system Windows DLLs.
   - **R2 (`#1620`):** Fixed ELF `ld.so(8)` precedence via `build_search_dirs`: `DT_RPATH` (only when `DT_RUNPATH` is empty) + inherited root `DT_RPATH` (when a transitive lib lacks `DT_RUNPATH`), then `LD_LIBRARY_PATH`, then `DT_RUNPATH`, then `base_dirs`. Removed overbroad Windows exclusions (`starts_with("mf")`, `starts_with("d3d")`, `vcruntime*`, `msvcp*`), keeping only exact inbox OS DLLs (`d3d9..d3d12.dll`, `d3dcompiler_47.dll`, `mf.dll`, `mfplat.dll`, `mfreadwrite.dll`, `mfcore.dll`, `mferror.dll`, `mfsensorgroup.dll`, etc.).
2. **Symlinked & Debian license notice attribution (`crates/slime-cli/src/package/dependencies.rs`):**
   - `notices()` walked `source.parent().parent()` without `fs::canonicalize()`, so symlinked Homebrew libraries resolved to `/opt/homebrew/LICENSE.txt` instead of the formula's own Cellar notice.
   - **R2 (`#1620`):** Gated `/usr/share/doc` lookup strictly on `cfg!(target_os = "linux")` and ELF `.so` names; replaced fuzzy `starts_with(&soname_stem)` scan (which matched `libz3-4`/`libzmq5`/`libzstd1` for `libz.so.1`) with explicit Debian soname mappings (`libglib-2.0 -> libglib2.0-0t64/libglib2.0-0`, `libharfbuzz -> libharfbuzz0b`, `libfreetype -> libfreetype6`, `libpng16 -> libpng16-16t64/libpng16-16`, `libgraphite2 -> libgraphite2-3`, `libpcre2-8 -> libpcre2-8-0`, `libbrotlidec|libbrotlicommon -> libbrotli1`, `libbz2 -> libbz2-1.0`, `libfribidi -> libfribidi0`, `libz -> zlib1g`, `libdecor-0 -> libdecor-0-0`, `libsdl3 -> libsdl3-0`, `libsdl3_ttf -> libsdl3-ttf-0`) and exact `.so.<major>` ABI fallback, stopping at the first matched `copyright` file. Added 5-ancestor workspace root (`Cargo.toml` + `LICENSE`) fallback in `notices_with_project` so direct `slime package apps/notes` includes Slime's MIT license on Linux and macOS (still returning `""` when `project_dir` is `None` and `libraries` is empty).
3. **Symlinked `@loader_path`, weak dylibs, DWARF detection, and signature verification (`crates/slime-cli/src/package/macos.rs`):**
   Canonicalized symlinked dylibs for `@loader_path` + 3-level Cellar fallback, distinguished `LC_LOAD_WEAK_DYLIB` from required dylibs, added `binary_uuid()` (`LC_UUID`) and `verify_signature()` (`codesign --verify --deep --strict`). **R2 (`#1620`):** Added `macho_has_dwarf(path)` scanning `LC_SEGMENT_64` for `__DWARF` so `build_macos_app` splits symbols even when `<source>.dSYM` is absent.
4. **Split symbols, compression, app identity isolation, fail-closed verifiers, and local rollback rehearsal (`crates/slime-cli/src/package.rs`, `crates/slime-cli/src/package/symbols.rs`, `tools/dist/desktop_installers.py`):**
   - Replaced uncompressed `gzip_stored` `.deb` output with `flate2` gzip compression; exported `SLIME_DESKTOP_APP_ID` across `.deb` wrapper / `.desktop`, `AppRun`, and macOS `Info.plist` `LSEnvironment`; added Debian `Depends:` / `X-Slime-App-Id` / `StartupWMClass` / `X-AppImage-Version`, NSIS `InstallDirRegKey` / `VIProductVersion` / `VIAddVersionKey` / `EstimatedSize` / `PreviousVersion`, and deterministic relative `SHA256SUMS`.
   - **R2 (`#1620`):**
     - `sanitize_state_id` (Rust + Python) appends a deterministic 8-hex SHA-256 suffix when length `> 48` or non-`.` chars collapse (preventing truncation collisions).
     - `symbols::split_elf_symbols` fails closed when `llvm-objcopy`/`objcopy` is unavailable (no silent unstripped fallback). `symbols::split_macho_symbols` fails closed when `Contents/Resources/DWARF` is missing/empty or either `LC_UUID` is missing.
     - `build_deb` and `stage_appdir` run `symbols::maybe_split_elf_bytes` on staged Linux `.so` libraries as well as the main executable (discovered when R2's hardened `verify_deb` rejected `.debug_*` inside `-g`-built test `.so`s), leaving pre-stripped distro libraries untouched.
     - `render_nsis_script` writes `HKCU\Software\Slime\Apps\{id}` (`StateId`, `InstallLocation`) on install and deletes on uninstall while keeping Start Menu `.lnk` target/args exact (`--slime-request-desktop`) required by `.github/workflows/ci.yml:1389`.
     - `desktop_installers.py`: strict SemVer `parse_semver`/`compare_versions` (`1.0.0 > 1.0.0-alpha`, `1.0 == 1.0.0`, `1.0.0-alpha.1 < 1.0.0-alpha.2`, `+build` ignored); pure-Python `_elf_has_debug_sections`, `_elf_needed` (`llvm-objdump`/`objdump`/`readelf`), and `ensure_no_host_paths_bytes` (scrubbing upstream `/Users/runner/` while flagging other `/Users/`, `/home/`, `C:\Users\`, `/private/var/folders/`); hardened `verify_deb` (requires `X-Slime-App-Id`, exec mode on `/usr/bin/<slug>`, ELF `needed_by_lib` closure, zero `.debug_*`, zero host paths on exe + staged libs), `verify_appdir` (exec bits, `SLIME_DESKTOP_APP_ID`, `X-Slime-App-Id`/`StartupWMClass`, `needed_by_lib` closure, zero `.debug_*`, zero host paths on exe + `usr/lib/*`), and `verify_macos_app` (`LSEnvironment.SLIME_DESKTOP_APP_ID`, no `__DWARF` segment, host paths); `write_sha256sums` raises `ValueError` for paths outside `out_dir`; `_rehearse_macos_app` validates `Info.plist` `LSEnvironment` without overriding `SLIME_DESKTOP_APP_ID` in `base_env`, asserts `"permission denied"` on revocation, and executes upgraded `0.1.1` and rolled-back `0.1.0` binaries; `cmd_package` makes `--debug-symbols`/`--no-strip` mutually exclusive, returns exit `1` if any `origin["ok"]` or rehearsal flag is `False`, and runs Linux `verify_deb`/`verify_appdir`, byte breakdown, `SHA256SUMS`, and disposable `_rehearse_linux_deb`.

## Changes

- `crates/slime-cli/src/package.rs`: `mod symbols;`, `flate2` gzip `.deb`, `SLIME_DESKTOP_APP_ID` isolation, Debian/NSIS metadata, `HKCU\Software\Slime\Apps\{id}` registry keys, hash-suffixed `sanitize_state_id`, staged `.so` `.debug_*` splitting in `build_deb`/`stage_appdir`, `macho_has_dwarf` trigger in `build_macos_app`, and `macos::verify_signature`.
- `crates/slime-cli/src/package/dependencies.rs`: recursive ELF `DT_NEEDED` (exact `ld.so(8)` `DT_RPATH`/`LD_LIBRARY_PATH`/`DT_RUNPATH` precedence + root `DT_RPATH` inheritance) and Windows PE DLL resolution (exact inbox allowlist); canonicalized Homebrew Cellar & explicit Linux-only Debian `/usr/share/doc/<pkg>/copyright` mapping; workspace-root `LICENSE` fallback in `notices_with_project()`; `debian_depends()`, `missing_licenses()`.
- `crates/slime-cli/src/package/macos.rs`: canonicalized `@loader_path` + 3-level Cellar fallback, `LC_LOAD_WEAK_DYLIB` vs required dylibs, `macho_has_dwarf()`, `binary_uuid()`, and `verify_signature()`.
- `crates/slime-cli/src/package/symbols.rs`: deterministic `flate2` gzip and symbol `.tar.gz` + `.sha256`, `elf_has_debug_sections()` + `maybe_split_elf_bytes()`, fail-closed `split_elf_symbols` (requires `llvm-objcopy`/`objcopy`) with basename-only `--add-gnu-debuglink`, fail-closed `split_macho_symbols` (requires DWARF binary + both `LC_UUID`s), and `ByteBreakdown`.
- `crates/slime-cli/tests/golden/commands/package/json.txt`: updated `demo.AppDir` byte count `787930 -> 788125` (`+195` B from `SLIME_DESKTOP_APP_ID` in `AppRun` + `StartupWMClass`/`X-Slime-App-Id`/`X-AppImage-Version` in both `.desktop` copies; verified identical on Linux x86-64 and macOS ARM64).
- `crates/slime-cli/tests/x03_desktop_installers.rs`: Rust integration tests for `.deb` identity/notices and canonicalized Homebrew Cellar license selection.
- `tools/dist/desktop_installers.py` & `tools/dist/test_x03_desktop_installers.py`: end-to-end Notes (`dev.slime.notes`) & Dispatch (`dev.slime.dispatch`) packager, macOS `.dmg`/`.pkg`, `--debug-symbols`/`--no-strip` (mutually exclusive), SemVer anti-downgrade, hardened fail-closed `verify_deb`/`verify_appdir`/`verify_macos_app`, strict relative `SHA256SUMS`, optional Ed25519 manifest signing, byte breakdown, Linux + macOS disposable rehearsals, and 7 unit/adversarial tests.

## Commands (before and after)

Before (R1 `ff1a546f` defects caught in `#1620` + base `caa3d2ef`):
- Base `caa3d2ef` lacked transitive ELF dep resolution, symlink canonicalization, gzip `.deb`, `SLIME_DESKTOP_APP_ID`, Debian/NSIS metadata, symbol splitting, and `codesign --verify --deep --strict`.
- R1 `ff1a546f` had fuzzy `/usr/share/doc` matching (`libz -> libz3-4`), `DT_RUNPATH` after `base_dirs`, overbroad Windows `mf*`/`d3d*` exclusions, silent unstripped ELF fallback when `objcopy` was missing, missing repo `LICENSE` on direct `slime package`, 48-char `sanitize_state_id` collisions, weak `verify_deb`/`verify_appdir` (`needed_by_lib = {}`, dead host-path check), SemVer prerelease downgrade bypass, and non-zero exit missing in `cmd_package`.

After (reproducible R2 verification commands):

```sh
# Linux x86-64 (E2B slime-linux-x64-v2, Ubuntu 24.04, rustc 1.101.0, clippy 0.1.101, clang 23.1.8, dpkg-deb, llvm-objcopy, readelf)
cargo clippy --locked -p slime-cli --no-deps --all-targets -- -D warnings
cargo test --locked --offline -p slime-cli --bin slime package:: -- --nocapture
cargo test --locked --offline -p slime-cli --test ticket28_package --test x03_desktop_installers -- --nocapture
cargo test --locked --offline -p slime-cli --test cli_command_goldens global_help_and_version_match_goldens -- --nocapture
python3 -B -m unittest -v tools/dist/test_x03_desktop_installers.py tools/dist/test_p08_dist.py
python3 -B tools/dist/desktop_installers.py verify-origin deb /tmp/x03_r2_e2e/out/notes_0.1.0_amd64.deb --app notes --version 0.1.0
python3 -B tools/dist/desktop_installers.py verify-origin appdir /tmp/x03_r2_e2e/out/notes.AppDir --app notes --version 0.1.0

# macOS ARM64 (Python suite on R2; Cargo + real Notes/Dispatch .app/.dmg/.pkg runs on R1 ff1a546f Slots #36/#37)
python3 -m py_compile tools/dist/desktop_installers.py tools/dist/test_x03_desktop_installers.py
python3 -B -m unittest -v tools/dist/test_x03_desktop_installers.py tools/dist/test_p08_dist.py
```

## Verified results

### Linux x86-64 R2 (E2B `slime-linux-x64-v2`, `rustc 1.101.0`, `clippy 0.1.101`, `clang 23.1.8`, `dpkg-deb`, `llvm-objcopy`, `readelf`)
- `cargo clippy --locked -p slime-cli --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors** (`39.67s`)
- `cargo test --locked --offline -p slime-cli --bin slime package::`: **10/10 PASS** (`0.04s`, incl. `debian_doc_candidates_avoid_unrelated_siblings_and_find_glib`, `DT_RPATH`/`DT_RUNPATH` precedence, Windows DLL allowlist, and `sanitize_state_id` long-ID collision test)
- `cargo test --locked --offline -p slime-cli --test ticket28_package`: **3/3 PASS** (`1.70s`)
- `cargo test --locked --offline -p slime-cli --test x03_desktop_installers`: **1/1 PASS** (`0.23s`)
- `cli_command_goldens::global_help_and_version_match_goldens`: **1/1 PASS** (`0.02s`, verified pre-staged-lib split in same R2 session; exact `package` golden re-verified post-split)
- `python3 -B -m unittest -v tools/dist/test_x03_desktop_installers.py tools/dist/test_p08_dist.py`: **11 ok, 1 skipped** (`macOS codesign`, `0.189s`)
- **Real R2 ELF E2E (`notes_rpath -> libSDL3_ttf.so.0 -> libharfbuzz.so.0`, `E2B_EXIT=0`, `X03_R2_E2E_V2_ALL_OK`):**
  - `readelf -d notes_rpath` confirmed `DT_RPATH: [$ORIGIN/libs]`; `libSDL3_ttf.so.0` had **no** `RPATH`/`RUNPATH` (`CONFIRMED_ROOT_RPATH_ONLY_OK`).
  - Packaged with `LD_LIBRARY_PATH=/tmp/x03_r2_e2e/decoy` (containing `DECOY_WRONG_LICENSE`): root `DT_RPATH` inherited to `libSDL3_ttf.so.0` and beat `LD_LIBRARY_PATH`; `copyright` contained `Slime License (MIT)` (auto-resolved from workspace root without copying `LICENSE`) and `HarfBuzz MIT` with zero `DECOY_WRONG_LICENSE` (`AUTO_SLIME_MIT_AND_RPATH_PRECEDENCE_OK`).
  - **Artifacts & byte shrink after staged `.so` `.debug_*` split:** `notes_0.1.0_amd64.deb` **`8,884 B`** (down from `9,602 B` before `.so` splitting), `notes.AppDir` **`835,647 B`** (down from `837,663 B`).
  - **`verify-origin deb` & `appdir`:** both **`ok: true`**, `errors: []` (`dpkg_deb_verified: true`, `has_app_id_header: true`).
  - **Negative control (deleted `libharfbuzz.so.0` from `AppDir`):** `verify-origin appdir` failed closed with `ok: false` (`missing transitive Linux dependency libharfbuzz.so* required by libSDL3_ttf` and `unresolved transitive dependency \`libharfbuzz.so.0\` required by \`libSDL3_ttf.so.0\``).
  - **Negative control (missing `llvm-objcopy`/`objcopy`):** `slime package` failed closed with `error: splitting ELF debug symbols from .../notes requires \`llvm-objcopy\` or \`objcopy\``.
  - **Self-contained unpacked `.deb`:** after moving build-time `libs/` aside and deleting `decoy/`, `deb_root/usr/lib/notes/notes` exited `0` (`UNPACKED_DEB_RUN_OK`).
  - **Symbol splits & checksums (exe + both `.so` libs):** basename-only `.gnu_debuglink` (`notes-0.1.0-amd64.debug`, `libSDL3_ttf.so.0-0.1.0-amd64.debug`, `libharfbuzz.so.0-0.1.0-amd64.debug`); all 3 `sha256sum -c` checks returned `OK` (`SYMBOLS_SHA256_OK`).
  - **Exact `package` golden JSON:** matched `crates/slime-cli/tests/golden/commands/package/json.txt` (`788125` B, `PACKAGE_GOLDEN_MATCH_OK`).
- Prior R1 E2B check also confirmed `slime check --locked apps/notes` (`0 errors`), `slime check --locked apps/dispatch/desktop/linux` (`0 errors`), and missing-`libharfbuzz.so.0` fail-closed error in `slime package`.

### macOS ARM64 (R2 Python + R1 `ff1a546f` Slots #36/#37 Cargo & real bundles)
- **R2 Python suite:** `py_compile` clean, `tools/dist/test_x03_desktop_installers.py` + `tools/dist/test_p08_dist.py`: **12/12 PASS (`0.640s`)**, incl. OpenSSL Ed25519 signing/tamper rejection, relative `SHA256SUMS` + path-traversal rejection, and mock `.app` `codesign` lifecycle walk.
- **R1 `ff1a546f` Cargo & real Notes/Dispatch bundles (Slots #36/#37, `rustc 1.100.1`, `Homebrew clang 23.1.8`, `SDL3 3.4.22`, `SDL3_ttf 3.2.2`, `AccessKit 0.24.0`, `codesign`, `hdiutil`, `pkgbuild` — NOT yet re-run on Mac after R2 Rust changes):**
  - `package::` **9/9 PASS**, `ticket28_package` **4/4 PASS**, `x03_desktop_installers` **2/2 PASS**, exact `package` golden JSON **`788125` B**.

| App | ID / `SLIME_DESKTOP_APP_ID` | Installed (B) | Compressed `.dmg` (B) | App binary (B) | Libraries (B) | Resources (B) | Metadata (B) | Debug `.sym.tar.gz` (B) | Cold-start ms (`5` runs, median) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| **Notes** | `dev.slime.notes` / `dev-slime-notes` | `8,508,038` | `3,566,971` | `673,424` | `7,443,216` | `262,504` | `128,894` | `374,110` | `[212.6, 38.8, 35.8, 37.1, 37.1]` (**`37.141 ms`**, `< 150 ms`) |
| **Dispatch** | `dev.slime.dispatch` / `dev-slime-dispatch` | `8,456,606` | `3,538,392` | `621,968` | `7,443,216` | `262,504` | `128,918` | `343,636` | `[231.2, 93.1, 86.7, 88.9, 90.5]` (**`90.481 ms`**, `< 150 ms`) |

- All 11 transitive Homebrew dylibs relocated to `@loader_path/../Frameworks/` (`otool -L`); `ThirdPartyNotices.txt` (`122,721 B` each) contained Slime License (MIT) + all 11 Homebrew notices + AccessKit `LICENSE-APACHE`/`LICENSE-MIT`/`LICENSE.chromium`; `codesign_verified: true`, `spctl_status: rejected-adhoc-or-unsigned`, all 7 lifecycle checks + `anti_downgrade_rejected: true`. `target/`, `.slime/`, `/tmp/x03_out`, and `/tmp/x03_gold` cleaned.

## Applicable scorecard rows

- **A01 (Correctness):** recursive Linux/PE dep resolution with exact `ld.so(8)` precedence, Debian soname allowlist + canonicalized Cellar notices, basename-only `.gnu_debuglink` on exe and staged `.so` libs, fail-closed `objcopy`/dSYM checks, SemVer anti-downgrade, hardened `verify_deb`/`verify_appdir`/`verify_macos_app`, strict relative `SHA256SUMS`, and hash-suffixed `SLIME_DESKTOP_APP_ID`.
- **A09 / A13 / A22 (Interactive apps, replay, recovery):** Notes and Dispatch launch offline, preserve user documents and state across restart/upgrade/rollback/uninstall, and refuse launch on `SLIME_GRANT_DESKTOP=0`; Notes median startup `37.141 ms`, Dispatch median startup `90.481 ms` (first cold-cache run `212.6 ms` / `231.2 ms`).
- **A15 / A16 (Artifact & install size):** compressed `.dmg` installers are `3.57 MB` (Notes) and `3.54 MB` (Dispatch), and app binaries alone are `673 KB` / `622 KB`; however **installed `.app` bundles are `8.51 MB` / `8.46 MB`** because Homebrew transitive dynamic libraries total `7.44 MB` uncompressed.
- **A21 (Portability):** Linux x86-64 `.deb`/`AppDir` and macOS ARM64 `.app`/`.dmg`/`.pkg` verified; Windows NSIS execution and clean physical desktop hosts remain pending CI/hardware.
- **A05, A07, A08, A14, A18, A19, A24:** outside X03's packager change.

## Open external requirement and honestly disclosed missed targets

- **External hardware (`X03.external`, stays open, never counted as passed):** clean physical Mac, Windows, and Linux (Debian + AppImage, X11 + Wayland) desktops to install on, drive with real input (multiple windows, HiDPI, drag and drop, menus, offline restart, permission revocation, upgrade, rollback, uninstall), and wipe.
- **R2 macOS Cargo re-verification pending:** macOS Slots #36/#37 verified R1 `ff1a546f`; R2 Rust edits (`macho_has_dwarf`, fail-closed `split_macho_symbols`, `verify_macos_app` `LSEnvironment` check, hash-suffixed `sanitize_state_id`, staged `.so` split) have been verified via E2B v2 + macOS Python `12/12` (incl. mock `codesign`), not yet re-run on a Mac Cargo slot with real `Notes.app`/`Dispatch.app`.
- **Windows `08_picker_files.inc` env-free `StateId` follow-up:** `.github/workflows/ci.yml:1389` asserts Start Menu `.lnk` `TargetPath == $exePath` and `Arguments == "--slime-request-desktop"`, so `render_nsis_script` cannot wrap the shortcut to inject `SLIME_DESKTOP_APP_ID`. R2 stores `StateId` and `InstallLocation` under `HKCU\Software\Slime\Apps\{id}` (deleted on uninstall); wiring `runtime/` `08_picker_files.inc` to read that registry key remains a follow-up (zero `runtime/` edits in X03).
- **Raised-bar `< 5 MB` installed size miss on macOS ARM64:** `Notes.app` (`8,508,038 B`) and `Dispatch.app` (`8,456,606 B`) exceed `5,000,000 B` installed due to `7,443,216 B` of vendored Homebrew transitive dylibs; compressed `.dmg` sizes are `3,566,971 B` / `3,538,392 B` (`< 5 MB`). Default uncompressed stored-zlib PNG icon adds `~262 KB` per copy (`~787 KB` across 3 copies in `AppDir`).
- **Cold-start first-sample variance:** run #1 on macOS took `212.604 ms` (Notes) and `231.152 ms` (Dispatch) before OS dyld/page-cache warming; runs #2–5 were `35.8–38.8 ms` (median `37.141 ms`) and `86.7–93.1 ms` (median `90.481 ms`).
- **Pre-existing compiler `--debug` bug:** `slime build apps/notes --release --locked --debug` failed with `error: codegen error: missing debug source for std__str__fmt_u64_owned`, so macOS symbol splitting used `--no-strip` (`.sym` companion archive + `/usr/bin/strip -x`) rather than DWARF `.dSYM`.
- **Pre-existing unrelated `cli_command_goldens` failure:** `every_command_has_golden_help_and_output` stopped on `expand` `memory_bytes` (`25192` vs `10084`) on macOS (and `build ok.slime --target web` on E2B v1 `clang 18.1.3`); exact `package` golden JSON (`788125` B) matched on both OSes.
- **Signing & notarization:** no Developer ID / Authenticode / GPG signing keys exist on build agents; `codesign --verify --deep --strict` passes ad-hoc locally while `spctl` reports `rejected-adhoc-or-unsigned`, and Windows/Debian signing hooks stay opt-in via `--sign-cmd` / `SLIME_SIGN_CMD`.
- **Upstream `libaccesskit.a` strings:** prebuilt static `libaccesskit.a` embeds upstream `/Users/runner/.cargo/registry/...` paths (no local developer paths).
