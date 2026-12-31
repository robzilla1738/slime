# X03 — Deliver complete desktop installers

**Agent:** `x03-builder`
**Base commit:** `caa3d2efe3ebc1f19d9a3bf689b97832816fbfa2` (`origin/v0.1.0/integration` at claim; checked against latest `e7567103` before PR)
**Work branch:** `v0.1.0/work/X03-deliver-complete-desktop-installers`
**Status:** Verified on Linux x86-64 (E2B) and macOS ARM64 (Slots #36/#37); submitted for independent review (`X03.external` hardware requirement and honestly disclosed missed targets remain open). No publication.

## Root-cause gaps fixed

1. **Shallow Linux & Windows dependency resolution (`crates/slime-cli/src/package/dependencies.rs`):**
   Only direct `NEEDED` entries matching `libSDL3*` or `libaccesskit.*` were collected, missing transitive runtime dependencies (`libSDL3_ttf.so.0` -> `libharfbuzz.so.0`, `libfreetype.so.6`, `libgraphite2.so.3`, `libpng16.so.16`, `libbrotli*`, `libbz2*`, `libglib-2.0*`, `libpcre2-8*`, etc.), `RPATH`/`RUNPATH` (`$ORIGIN`), multiarch libdirs, and transitive non-system Windows DLLs.
2. **Symlinked license notice misattribution (`crates/slime-cli/src/package/dependencies.rs`):**
   `notices()` walked `source.parent().parent()` without `fs::canonicalize()`, so symlinked Homebrew libraries (e.g. `/opt/homebrew/lib/libSDL3.0.dylib -> ../Cellar/sdl3/3.4.22/lib/libSDL3.0.dylib`) resolved to the shared `/opt/homebrew/LICENSE.txt` instead of the formula's own Cellar notice. Debian `/usr/share/doc/<pkg>/copyright` lookup was also missing.
3. **Symlinked `@loader_path`, weak dylibs, and missing signature verification (`crates/slime-cli/src/package/macos.rs`):**
   `stage_executable()` did not canonicalize symlinked dylibs for `@loader_path` or distinguish `LC_LOAD_WEAK_DYLIB` from required dylibs, and had no `codesign --verify --deep --strict` or `LC_UUID` verification helpers.
4. **Missing split symbols, compression, app identity isolation, and local rollback rehearsal (`crates/slime-cli/src/package.rs`, `crates/slime-cli/src/package/symbols.rs`, `tools/dist/desktop_installers.py`):**
   - `package.rs` previously emitted uncompressed stored-deflate `.deb` archives (`gzip_stored`), never passed `SLIME_DESKTOP_APP_ID` (causing Notes and Dispatch to share `Slime-slime-app` for `grants.slmg`/`recovery.slmr`), omitted Debian `Depends:`/`X-Slime-App-Id`/`StartupWMClass`/`X-AppImage-Version`, omitted NSIS `InstallDirRegKey`/`VIProductVersion`/`VIAddVersionKey`/`EstimatedSize`/`PreviousVersion`, and never split debug symbols or verified macOS signatures.
   - `write_sha256sums` in `desktop_installers.py` initially emitted bare filenames instead of `out_dir`-relative POSIX paths (caught by `shasum -a 256 -c SHA256SUMS` on Slot #37); fixed with safe relative path validation rejecting absolute paths and `..` traversal.

## Changes

- `crates/slime-cli/src/package.rs`: wired `mod symbols;`, `flate2` gzip compression for `.deb` (replacing `gzip_stored`), `SLIME_DESKTOP_APP_ID` isolation across `.deb` wrapper / `.desktop`, `AppRun`, and macOS `Info.plist` `LSEnvironment`, Debian `Depends:` / `X-Slime-App-Id` / `StartupWMClass` / `X-AppImage-Version`, automatic ELF `.debug_*` / macOS `.dSYM` splitting via `symbols::*`, NSIS `InstallDirRegKey` / `VIProductVersion` / `VIAddVersionKey` / `EstimatedSize` / `PreviousVersion`, and `macos::verify_signature` after signing (disjoint from `V04`'s 2-line `BuildRequest` addition).
- `crates/slime-cli/src/package/dependencies.rs`: recursive ELF `DT_NEEDED` and Windows PE DLL resolution (`RPATH`/`RUNPATH`/`$ORIGIN`, multiarch Linux dirs, core OS/display/GPU ABI exclusion lists, cycle guard, soname validation); canonicalized Homebrew Cellar & Debian `/usr/share/doc/<pkg>/copyright` lookup; `debian_depends()`, `missing_licenses()`, and `notices_with_project()`.
- `crates/slime-cli/src/package/macos.rs`: canonicalized `@loader_path` + 3-level Cellar fallback for Homebrew `@rpath`, `LC_LOAD_WEAK_DYLIB` vs required dylib handling, `binary_uuid()` (`LC_UUID`), and `verify_signature()` (`codesign --verify --deep --strict`).
- `crates/slime-cli/src/package/symbols.rs`: deterministic `flate2` gzip compression, deterministic symbol `.tar.gz` + `.sha256`, `elf_has_debug_sections()` + `maybe_split_elf_bytes()`, basename-only `--add-gnu-debuglink`, `dsymutil` + `/usr/bin/strip -S` + `LC_UUID` verified Mach-O splitter, and `ByteBreakdown` JSON reporting.
- `crates/slime-cli/tests/golden/commands/package/json.txt`: updated `demo.AppDir` byte count `787930 -> 788125` (`+195` B from `SLIME_DESKTOP_APP_ID` in `AppRun` + `StartupWMClass`/`X-Slime-App-Id`/`X-AppImage-Version` in both `.desktop` copies; verified byte-for-byte identical on both Linux x86-64 and macOS ARM64).
- `crates/slime-cli/tests/x03_desktop_installers.rs`: Rust integration tests verifying `.deb` identity/notices via `desktop_installers.py verify-origin deb` and canonicalized Homebrew Cellar license selection in macOS `.app` bundles.
- `tools/dist/desktop_installers.py` & `tools/dist/test_x03_desktop_installers.py`: end-to-end Notes (`dev.slime.notes`) & Dispatch (`dev.slime.dispatch`) packager, macOS `.dmg`/`.pkg`, `--debug-symbols` / `--no-strip` symbol companion archives, Slime MIT + transitive third-party notices, platform-standard origin verifier, relative `SHA256SUMS` + optional OpenSSL Ed25519 manifest signing, anti-downgrade check, separated byte breakdown, and disposable local lifecycle walk; 7 unit/adversarial tests.

## Commands (before and after)

Before (base commit `caa3d2ef`):
- `crates/slime-cli/src/package/dependencies.rs` skipped transitive ELF deps (`libharfbuzz.so.0` unresolved) and did not `fs::canonicalize()` symlinked Homebrew libraries (picking `/opt/homebrew/LICENSE.txt` instead of formula Cellar notices).
- `crates/slime-cli/src/package.rs` wrote uncompressed stored-deflate `.deb` archives (`gzip_stored`), omitted `SLIME_DESKTOP_APP_ID`, Debian `Depends:`/`X-Slime-App-Id`/`StartupWMClass`/`X-AppImage-Version`, NSIS `InstallDirRegKey`/`VIProductVersion`/`EstimatedSize`/`PreviousVersion`, macOS `codesign --verify --deep --strict`, and split debug symbols.
- `tools/dist/desktop_installers.py` `write_sha256sums` emitted bare filenames that failed `shasum -a 256 -c SHA256SUMS` on Slot #37.

After (reproducible verification commands):

```sh
# Linux x86-64 (E2B Ubuntu 24.04, rustc 1.101.0, clippy 0.1.101, dpkg-deb, llvm-objcopy, readelf)
cargo clippy --locked -p slime-cli --no-deps --all-targets -- -D warnings
cargo test --locked -p slime-cli --bin slime package:: -- --nocapture
cargo test --locked -p slime-cli --test ticket28_package --test x03_desktop_installers -- --nocapture
python3 -B -m unittest -v tools/dist/test_x03_desktop_installers.py tools/dist/test_p08_dist.py
python3 -B tools/dist/desktop_installers.py verify-origin deb /tmp/x03_e2e/out/notes_0.1.0_amd64.deb --app notes --version 0.1.0
python3 -B tools/dist/desktop_installers.py verify-origin appdir /tmp/x03_e2e/out/notes.AppDir --app notes --version 0.1.0

# macOS ARM64 (Slots #36/#37, rustc 1.100.1, Homebrew clang 23.1.8, codesign, hdiutil, pkgbuild)
cargo test --locked --offline -p slime-cli --bin slime package:: -- --nocapture
cargo test --locked --offline -p slime-cli --test x03_desktop_installers --test ticket28_package -- --nocapture
python3 -B tools/dist/desktop_installers.py package --slime target/debug/slime --out /tmp/x03_out --no-strip --rehearse
```

## Verified results

### Linux x86-64 (E2B `slime-linux-x64`, Ubuntu 24.04, `rustc 1.101.0`, `clippy 0.1.101`, `dpkg-deb`, `llvm-objcopy`, `readelf`)
- `cargo clippy --locked -p slime-cli --no-deps --all-targets -- -D warnings`: **0 warnings, 0 errors** (`35.98s`)
- `cargo test --locked -p slime-cli --bin slime package::`: **9/9 PASS** (`0.02s`)
- `cargo test --locked -p slime-cli --test ticket28_package`: **3/3 PASS** (`1.65s`)
- `cargo test --locked -p slime-cli --test x03_desktop_installers`: **1/1 PASS** (`0.13s`)
- `python3 -B -m unittest -v tools/dist/test_x03_desktop_installers.py tools/dist/test_p08_dist.py`: **11 ok, 1 skipped** (macOS `codesign` skipped on Linux; `0.190s`)
- `cli_command_goldens`: `global_help_and_version_match_goldens` **PASS**; `every_command_has_golden_help_and_output` stopped earlier on `build ok.slime --target web` (`clang 18.1.3` vs CI LLVM 23); direct `package` golden output matched `788125` B.
- **Real ELF recursive `DT_NEEDED` (`notes_elf -> libSDL3_ttf.so.0 -> libharfbuzz.so.0`) + split symbols + gzip `.deb` E2E (`E2B_EXIT=0`):**
  - Auto-resolved & bundled both `libSDL3_ttf.so.0` and transitive `libharfbuzz.so.0` with zero `--include` flags.
  - **Failing control (missing `libharfbuzz.so.0`):** failed closed with `error: cannot locate libharfbuzz.so.0 required by /tmp/x03_e2e/libs_no_hb/libSDL3_ttf.so.0, pass --include PATH/libharfbuzz.so.0`.
  - **Split symbols:** `readelf -p .gnu_debuglink` -> `notes-0.1.0-amd64.debug` (basename only, zero host paths); zero `.debug_*` left in shipped binary; `symbols/notes-0.1.0-amd64.debug` (`12,240 B`) retains `.debug_aranges`/`.debug_info`/`.debug_abbrev`/`.debug_line`/`.debug_str`; `symbols/notes-0.1.0-amd64-symbols.tar.gz` (`1,902 B`) passes `sha256sum -c`.
  - **Gzip `.deb` + `dpkg-deb`:** `9,628 B` compressed (vs `307 KiB` `Installed-Size`), `Depends: libc6`, `X-Slime-App-Id: dev.slime.notes`; `verify-origin deb` (`dpkg_deb_verified: true`, `has_app_id_header: true`) and `verify-origin appdir` both `ok: true`.
  - **Licenses & isolation:** `Application (LICENSE)` (Slime MIT) + `libSDL3_ttf.so.0` + `libharfbuzz.so.0` in `usr/share/doc/notes/copyright`; `AppRun` exports `SLIME_DESKTOP_PROMPT=1` and `SLIME_DESKTOP_APP_ID="dev-slime-notes"`.
  - **Self-contained execution:** after moving build-time `libs/` aside, both unpacked `.deb` payload and `notes.AppDir/AppRun` exited `0`.
  - **Dummy-ELF byte breakdown:** `installed_bytes=837,675` (`app_binary_bytes=15,920`, `library_bytes=32,440`, `resource_bytes=787,464` from 3 copies of uncompressed stored-zlib 262 KB default PNG icon, `metadata_bytes=1,851`), `compressed_bytes=9,628`, `debug_bytes=1,902` (`under_5mb_installed=true`).
  - `slime check --locked apps/notes` (`0 errors`) and `slime check --locked apps/dispatch/desktop/linux` (`0 errors`).

### macOS ARM64 (Slots #36/#37, `rustc 1.100.1`, `Homebrew clang 23.1.8`, `SDL3 3.4.22`, `SDL3_ttf 3.2.2`, `AccessKit 0.24.0`, `codesign`, `hdiutil`, `pkgbuild`)
- `cargo test --locked --offline -p slime-cli --bin slime package::`: **9/9 PASS** (`1.99s`)
- `cargo test --locked --offline -p slime-cli --test ticket28_package`: **4/4 PASS** (`2.59s`, incl. Mach-O transitive dylib relocation, `Info.plist: OK`, `codesign --verify --deep --strict`)
- `cargo test --locked --offline -p slime-cli --test x03_desktop_installers`: **2/2 PASS** (`0.44s`, incl. canonicalized Homebrew Cellar symlink notice test)
- `python3 -B -m unittest -v tools/dist/test_x03_desktop_installers.py tools/dist/test_p08_dist.py`: **12/12 PASS** (incl. OpenSSL 4.1.1 Ed25519 signing/tamper rejection, relative `SHA256SUMS` + path-traversal rejection, and mock `.app` `codesign` lifecycle walk)
- Direct `package` golden check on macOS: exact match **`788125`** B (matches Linux E2B).
- **Real Notes & Dispatch macOS packaging + disposable lifecycle rehearsal (`desktop_installers.py package --slime target/debug/slime --no-strip --rehearse`; app binaries compiled `--release --locked --no-strip`):**

| App | ID / `SLIME_DESKTOP_APP_ID` | Installed (B) | Compressed `.dmg` (B) | App binary (B) | Libraries (B) | Resources (B) | Metadata (B) | Debug `.sym.tar.gz` (B) | Cold-start ms (`5` runs, median) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| **Notes** | `dev.slime.notes` / `dev-slime-notes` | `8,508,038` | `3,566,971` | `673,424` | `7,443,216` | `262,504` | `128,894` | `374,110` | `[212.6, 38.8, 35.8, 37.1, 37.1]` (**`37.141 ms`**, `< 150 ms`) |
| **Dispatch** | `dev.slime.dispatch` / `dev-slime-dispatch` | `8,456,606` | `3,538,392` | `621,968` | `7,443,216` | `262,504` | `128,918` | `343,636` | `[231.2, 93.1, 86.7, 88.9, 90.5]` (**`90.481 ms`**, `< 150 ms`) |

- **All 11 transitive Homebrew dylibs relocated to `@loader_path/../Frameworks/`** (verified via `otool -L`): `libSDL3.0.dylib`, `libSDL3_ttf.0.dylib`, `libbrotlicommon.1.dylib`, `libbrotlidec.1.dylib`, `libfreetype.6.dylib`, `libglib-2.0.0.dylib`, `libgraphite2.3.dylib`, `libharfbuzz.0.dylib`, `libintl.8.dylib`, `libpcre2-8.0.dylib`, `libpng16.16.dylib`.
- **Licenses (`ThirdPartyNotices.txt`, `122,721 B` each):** Slime License (MIT) + all 11 Homebrew library notices + AccessKit `LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE.chromium`.
- **Origin & lifecycle walk (both Notes and Dispatch):** `codesign_verified: true`, `spctl_status: rejected-adhoc-or-unsigned` (expected locally without Apple Developer ID cert), `offline_restart_ok: true`, `permission_revocation_ok: true`, `upgrade_ok: true` (`0.1.0 -> 0.1.1`), `anti_downgrade_rejected: true`, `rollback_ok: true` (`0.1.1 -> 0.1.0`), `uninstall_ok: true`, `user_docs_intact: true`. Both `.dmg` (mounted via `hdiutil attach`) and `.pkg` (`pkgbuild`) produced locally.
- **Note on `strings` check:** zero local build-host paths (`/Users/<local>`, `/private/var/folders/`) appeared; upstream prebuilt `libaccesskit.a` carries its CI build paths (`/Users/runner/.cargo/registry/src/...`).
- **Disk cleanup:** `target/`, `.slime/`, `/tmp/x03_out`, and `/tmp/x03_gold` removed after Slot #37.

## Applicable scorecard rows

- **A01 (Correctness):** recursive Linux/PE dep resolution, canonicalized license lookup, basename-only `.gnu_debuglink`, safe relative `SHA256SUMS`, anti-downgrade guard, and `SLIME_DESKTOP_APP_ID` isolation.
- **A09 / A13 / A22 (Interactive apps, replay, recovery):** Notes and Dispatch launch offline, preserve user documents and state across restart/upgrade/rollback/uninstall, and refuse launch on `SLIME_GRANT_DESKTOP=0`; Notes median startup `37.141 ms`, Dispatch median startup `90.481 ms` (first cold-cache run `212.6 ms` / `231.2 ms`).
- **A15 / A16 (Artifact & install size):** compressed `.dmg` installers are `3.57 MB` (Notes) and `3.54 MB` (Dispatch), and app binaries alone are `673 KB` / `622 KB`; however **installed `.app` bundles are `8.51 MB` / `8.46 MB`** because Homebrew transitive dynamic libraries (`SDL3`, `SDL3_ttf`, `HarfBuzz`, `GLib`, `FreeType`, `PCRE2`, `intl`, `libpng`, `graphite2`, `brotli`) total `7.44 MB` uncompressed.
- **A21 (Portability):** Linux x86-64 `.deb`/`AppDir` and macOS ARM64 `.app`/`.dmg`/`.pkg` verified; Windows NSIS installer execution and clean physical desktop hosts remain pending CI/hardware.
- **A05, A07, A08, A14, A18, A19, A24:** outside X03's packager change.

## Open external requirement and honestly disclosed missed targets

- **External hardware (`X03.external`, stays open, never counted as passed):** clean physical Mac, Windows, and Linux (Debian + AppImage, X11 + Wayland) desktops to install on, drive with real input (multiple windows, HiDPI, drag and drop, menus, offline restart, permission revocation, upgrade, rollback, uninstall), and wipe.
- **Raised-bar `< 5 MB` installed size miss on macOS ARM64:** `Notes.app` (`8,508,038 B`) and `Dispatch.app` (`8,456,606 B`) exceed `5,000,000 B` installed due to `7,443,216 B` of vendored Homebrew transitive dylibs (`libSDL3`, `libharfbuzz`, `libglib-2.0`, `libfreetype`, `libpcre2-8`, etc.); compressed `.dmg` sizes are `3,566,971 B` / `3,538,392 B` (`< 5 MB`). Default uncompressed stored-zlib PNG icon also adds `~262 KB` per copy (`~787 KB` across 3 copies in `AppDir`).
- **Cold-start first-sample variance:** run #1 on macOS took `212.604 ms` (Notes) and `231.152 ms` (Dispatch) before OS dyld/page-cache warming; runs #2–5 were `35.8–38.8 ms` (median `37.141 ms`) and `86.7–93.1 ms` (median `90.481 ms`).
- **Pre-existing compiler `--debug` bug:** `slime build apps/notes --release --locked --debug` failed with `error: codegen error: missing debug source for std__str__fmt_u64_owned`, so macOS symbol splitting used `--no-strip` (`.sym` companion archive + `/usr/bin/strip -x` on shipped binary) rather than DWARF `.dSYM`.
- **Pre-existing unrelated `cli_command_goldens` failures:** `every_command_has_golden_help_and_output` stopped on `expand` `memory_bytes` (`25192` vs `10084`) on macOS (and `build ok.slime --target web` on E2B `clang 18.1.3` vs CI LLVM 23), leaving the full golden binary unable to reach `package` directly; exact `package` golden output (`788125` B) matched on both OSes.
- **Signing & notarization:** no Developer ID / Authenticode / GPG signing keys exist on build agents; `codesign --verify --deep --strict` passes ad-hoc locally while `spctl` honestly reports `rejected-adhoc-or-unsigned`, and Windows/Debian signing hooks stay opt-in via `--sign-cmd` / `SLIME_SIGN_CMD`.
- **Upstream `libaccesskit.a` strings:** prebuilt static `libaccesskit.a` embeds upstream `/Users/runner/.cargo/registry/...` paths (no local developer paths).
