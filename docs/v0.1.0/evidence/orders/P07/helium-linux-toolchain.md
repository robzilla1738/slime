# P07 · Linux x86-64 Clang companion and Landlock+seccomp bindgen sandbox

- **Order:** P07 (`docs/v0.1.0/work/P07.md`)
- **Author:** `helium-s05-h3`
- **Branch:** `v0.1.0/fix/helium-p07-linux-tc` (based on `origin/v0.1.0/fix/jan-progress` @ `ff3f0ad067ddc20d6fbc7cc9f714b87a54e4e4a6`)
- **Commits:**
  - `6eb03edc` — proof-first tests (`tools/toolchain/tests/test_linux_toolchain.py`)
  - `09f7710b` — implementation (`tools/toolchain/slime_bindgen_sandbox.c`, `compiler.rs`, `stage.py`, `README.md`, and placing `probe.py` inside `--ro` in `test_linux_toolchain.py`)
  - `4bbda0cf` — initial evidence (`docs/v0.1.0/evidence/orders/P07/helium-linux-toolchain.md`)
  - `c9aa91b8` — fast-forwarded independent review tests (`tools/toolchain/tests/test_review_helium_linux_tc.py`) exposing `SYS_truncate` escape on Landlock ABI `< 3`
  - Rework commit (HEAD) — `apply_landlock` returns `abi` and `apply_seccomp(long landlock_abi)` denies `SYS_truncate` (and `SYS_truncate64` when defined) with `EPERM` when `abi < 3`

## Environment & Tool Versions

- **Linux x86-64 E2B sandbox (`slime-linux-x64-v2`, auto-killed after run):** `Linux 6.1.190+ x86_64`, Landlock ABI `2`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, Ubuntu `clang 23.1.8`, Ubuntu `LLD 23.1.8`, `Python 3.12.3`.
- **macOS ARM64 host (regression check):** `rustc 1.100.1`, Homebrew `clang 23.1.8`, Homebrew `LLD 23.1.8`.

## Summary of Changes (Strictly Within Owned Paths)

Zero edits outside `tools/toolchain/` and this evidence file (`tools/dist/`, `crates/slime-interop/`, `runtime/`, and root checkout untouched):

1. **`tools/toolchain/stage.py`:** Added Linux x86-64/arm64 staging alongside unchanged Darwin staging (`write_inventory` shared):
   - Requires matching Clang and `ld.lld` 23.x.
   - Parses `ldd`, copies unmodified LLVM/Clang/LLD binaries plus `libLLVM.so.*`, `libclang-cpp.so.*`, `libLTO.so.*`, `libz3.so.*`, and `libzstd.so.*`, refusing unrecognized or unresolved non-system dependencies.
   - Copies copyright notices from `LICENSE.TXT` or `/usr/share/doc/<pkg>/copyright` (`llvm.txt`, `lld.txt`, `llvm-support.txt`, `z3.txt`, `zstd.txt`, `slime.txt`, `CHANGES.txt`).
   - Writes `bin/ld` selecting `ld.lld`, copies Clang 23 resource headers and `lib/linux/{libclang_rt.builtins-<arch>.a,clang_rt.crtbegin-<arch>.o,clang_rt.crtend-<arch>.o}` (plus `include/c++/v1` when present, otherwise noting host C++ stdlib in `CHANGES.txt`).
   - Compiles `tools/toolchain/slime_bindgen_sandbox.c` into `bin/slime-bindgen-sandbox` with `-std=c11 -O2 -Wall -Wextra -Werror` and `-ffile-prefix-map` path remapping.
   - Writes final `slime-clang-v1` SHA-256 inventory last.
2. **`tools/toolchain/compiler.rs`:**
   - Made shared-library and platform-runtime validation target-aware (`.dylib`/`libLTO.dylib`/`libclang_rt.osx.a`/`include/c++/v1/vector` on macOS; `lib/*.so*`/`libLTO.so*`/`libclang_rt.builtins-<arch>.a` on Linux).
   - On Linux, `bundled_command` prepends `<bundle>/lib` to `LD_LIBRARY_PATH` (without modifying `PATH`), so relocated `slime-cc` works with unmodified upstream ELF binaries even when invoked via a symlink with empty `PATH` and `LD_LIBRARY_PATH`.
3. **`tools/toolchain/slime_bindgen_sandbox.c`:** Standalone zero-dependency C11 launcher:
   - `slime-bindgen-sandbox [--ro PATH]... [--rw PATH]... -- PROGRAM [ARGS...]`
   - Calls `PR_SET_NO_NEW_PRIVS`, requires Landlock ABI `>= 1` (exits `126` fail-closed if unavailable or rejected), handles `EXECUTE`/`READ_*`/`WRITE_FILE`/`REMOVE_*`/`MAKE_*` (+ `REFER` on ABI `>= 2`, `TRUNCATE` on ABI `>= 3`).
   - Allows read/exec on `--ro`, read/write/create/remove/truncate (no `MAKE_CHAR`/`MAKE_BLOCK`/`MAKE_FIFO`/`MAKE_SOCK`) on `--rw`, and denies both reads and writes outside `--ro`/`--rw` with `EACCES`.
   - Installs a seccomp-bpf filter (`AUDIT_ARCH_X86_64` / `AUDIT_ARCH_AARCH64`; kills mismatched arch; rejects x32 `nr >= 0x40000000`) denying `ptrace`, `io_uring_setup`, all socket/network syscalls, and (when Landlock ABI `< 3`) `SYS_truncate`/`SYS_truncate64` with `EPERM`, while keeping `execve`/`execveat` allowed so `clang`/`clang++`/`ld.lld` run confined across `exec`.
4. **`tools/toolchain/README.md` & `tools/toolchain/tests/test_linux_toolchain.py`:** Documented Linux companion and launcher usage and added 3 end-to-end Linux tests.

## Reproducible Commands

### Linux x86-64 E2B (`slime-linux-x64-v2`)

Staged from a tarball of `LICENSE`, `runtime/slime-rt-abi/slime_abi_v1.{h,c}`, and `tools/toolchain`:

```sh
rustc --edition=2021 -Copt-level=s -Cstrip=symbols -D warnings tools/toolchain/driver.rs -o /tmp/slime-cc-check
clang -std=c11 -O2 -Wall -Wextra -Werror tools/toolchain/slime_bindgen_sandbox.c -o /tmp/sbx-check
python3 -B tools/toolchain/tests/test_linux_toolchain.py -v
python3 -B tools/toolchain/stage.py /tmp/p07-linux-prefix
python3 -B tools/toolchain/tests/review_mixed_objects.py /tmp/p07-linux-prefix
(cd /tmp/p07-linux-prefix/libexec/slime/llvm && sha256sum -c --quiet slime-clang-v1)
# Negative control: default /tmp (outside --rw) fails closed
env -i HOME="$SBX_WORK" PATH="" LD_LIBRARY_PATH="" \
  /tmp/p07-linux-prefix/bin/slime-bindgen-sandbox \
  --ro /usr --ro /lib --ro /lib64 --ro /etc --ro /proc \
  --ro /tmp/p07-linux-prefix --ro "$SBX_WORK/src" \
  --rw "$SBX_WORK/out" --rw /dev/null -- \
  /tmp/p07-linux-prefix/bin/slime-cc clang++ -std=c++20 "$SBX_WORK/src/hello.cc" -o "$SBX_WORK/out/hello"
# Positive control: TMPDIR inside --rw compiles, links, and runs C++20 std::span
env -i HOME="$SBX_WORK" PATH="" LD_LIBRARY_PATH="" TMPDIR="$SBX_WORK/out" \
  /tmp/p07-linux-prefix/bin/slime-bindgen-sandbox \
  --ro /usr --ro /lib --ro /lib64 --ro /etc --ro /proc \
  --ro /tmp/p07-linux-prefix --ro "$SBX_WORK/src" \
  --rw "$SBX_WORK/out" --rw /dev/null -- \
  /tmp/p07-linux-prefix/bin/slime-cc clang++ -std=c++20 "$SBX_WORK/src/hello.cc" -o "$SBX_WORK/out/hello"
"$SBX_WORK/out/hello"
```

### macOS ARM64 Regression Check

```sh
python3 -B -m py_compile tools/toolchain/stage.py tools/toolchain/tests/test_linux_toolchain.py
rustc --edition=2021 -Copt-level=s -Cstrip=symbols -D warnings tools/toolchain/driver.rs -o "$TMP_MAC/slime-cc-check"
python3 -B tools/toolchain/stage.py "$TMP_MAC/prefix"
python3 -B tools/toolchain/tests/review_mixed_objects.py "$TMP_MAC/prefix"
```

## Results & Footprint

- **Linux x86-64 (`slime-linux-x64-v2`):**
  - `rustc -D warnings` (`driver.rs`) and `clang -std=c11 -O2 -Wall -Wextra -Werror` (`slime_bindgen_sandbox.c`): PASS (0 warnings).
  - `test_linux_toolchain.py`: **3/3 OK (`4.717s`)** — manifest/notices/no-home-leaks, symlinked empty-`PATH` empty-`LD_LIBRARY_PATH` mixed C + C++20 (`std::span`) compile/link/run + `-print-resource-dir`, and `slime-bindgen-sandbox` invalid-arg refusal + allowed header preprocessing + `EACCES`/`EPERM` denial for out-of-scope write, out-of-scope read, TCP `bind()`, and TCP `connect()`.
  - `review_mixed_objects.py`: **PASS** (symlinked `slime-cc`, empty `PATH`).
  - Manifest integrity: **348/348 files verified** (`sha256sum -c --quiet slime-clang-v1`).
  - Negative control: `clang++` without `TMPDIR` inside `--rw` failed with `Permission denied`.
  - Positive control: confined `slime-cc clang++ -std=c++20` with `env -i PATH="" LD_LIBRARY_PATH="" TMPDIR="$SBX_WORK/out"` compiled, linked, and returned `0`.
  - Entry-point sizes & leaks (`HOME_LEAKS=0` across `slime-cc`, `slime-bindgen-sandbox`, `slime-clang-v1`):
    - `bin/slime-cc`: `396,848 B`
    - `bin/slime-bindgen-sandbox`: `16,816 B`
    - `libexec/slime/llvm`: `275,728,343 B` (`265M` disk; `libLLVM.so.23.1` `153,496,200 B`, `libclang-cpp.so.23.1` `64,211,744 B`, `libz3.so.4` `16,106,752 B`, `libzstd.so.1` `755,864 B`, `libLTO.so.23.1` `77,664 B`)
- **macOS ARM64 regression check:** `py_compile`, `rustc -D warnings`, `stage.py` (`2,047` files staged), and `review_mixed_objects.py`: **PASS** (`MAC_COMPANION_OK`).

## Review Rework: Landlock ABI `< 3` `truncate` Escape

Independent review (`origin/v0.1.0/review/helium-p07-linux-tc` @ `c9aa91b8`) reproduced a real escape on `Linux 6.1.190+` (Landlock ABI `2`): `os.truncate` wiped `--ro` and out-of-scope files to 0 bytes because `LANDLOCK_ACCESS_FS_TRUNCATE` requires Landlock ABI `>= 3` (Linux 6.2+).

- **Fix (`tools/toolchain/slime_bindgen_sandbox.c`):** `apply_landlock` now returns the queried Landlock ABI (`long`), and `apply_seccomp(long landlock_abi)` denies `SYS_truncate` (and `SYS_truncate64` when defined) with `SECCOMP_RET_ERRNO | EPERM` whenever `landlock_abi < 3`. `ftruncate` remains permitted for already-open writable descriptors inside `--rw` (needed by `clang`/`ld.lld`), while Landlock continues blocking write opens outside `--rw`.
- **Reviewer test file (`tools/toolchain/tests/test_review_helium_linux_tc.py`):** Kept unmodified as fast-forwarded from `c9aa91b8`.

Re-verification on Linux x86-64 E2B (`slime-linux-x64-v2`, `Linux 6.1.190+ x86_64`, Landlock ABI `2`, auto-killed):

```sh
clang -std=c11 -O2 -Wall -Wextra -Werror tools/toolchain/slime_bindgen_sandbox.c -o /tmp/sbx-check
python3 -B tools/toolchain/tests/test_review_helium_linux_tc.py -v
python3 -B tools/toolchain/tests/test_linux_toolchain.py -v
python3 -B tools/toolchain/stage.py /tmp/p07-linux-prefix
python3 -B tools/toolchain/tests/review_mixed_objects.py /tmp/p07-linux-prefix
env -i HOME="$SBX_WORK" PATH="" LD_LIBRARY_PATH="" TMPDIR="$SBX_WORK/out" \
  /tmp/p07-linux-prefix/bin/slime-bindgen-sandbox \
  --ro /usr --ro /lib --ro /lib64 --ro /etc --ro /proc \
  --ro /tmp/p07-linux-prefix --ro "$SBX_WORK/src" \
  --rw "$SBX_WORK/out" --rw /dev/null -- \
  /tmp/p07-linux-prefix/bin/slime-cc clang++ -std=c++20 "$SBX_WORK/src/hello.cc" -o "$SBX_WORK/out/hello"
"$SBX_WORK/out/hello"
```

- `clang -std=c11 -O2 -Wall -Wextra -Werror`: PASS (0 warnings).
- `test_review_helium_linux_tc.py`: **3/3 OK (`10.346s`)** (`test_relocated_spaces_symlink_chain_manifest_and_ld_library_path`, `test_sandbox_cli_edges_many_rules_and_exit_propagation`, `test_sandbox_fs_seccomp_and_inherited_socket_escapes`).
- `test_linux_toolchain.py`: **3/3 OK (`1.585s`)**.
- `stage.py` + `review_mixed_objects.py`: **Staged 348 files**, exit `0`; `bin/slime-bindgen-sandbox` unchanged at `16,816 B`.
- Confined C++20 `std::span` compile/link/run: **`PASS CONFINED_CPP20_COMPILE_LINK_RUN`**.

## Open Items & Honest Disclosures

- **System libraries:** Just as the macOS companion relies on the Apple SDK/system libs, the Linux companion relies on host glibc, GCC C++ headers/runtime (`libstdc++` when `include/c++/v1` is not present in LLVM), and standard system libs (`libffi`, `libedit`, `libz`, `libxml2`, `libtinfo`, `libbsd`, `libicu`, `liblzma`, `libmd`).
- **Integration with `crates/slime-interop` and `tools/dist/package_toolchain.sh`:** Wiring `slime-bindgen-sandbox` into `crates/slime-interop/src/c_sandbox.rs` and packaging the Linux companion archive in `tools/dist/` were outside this PR's `tools/toolchain/` write scope.
- **Unverified hosts:** Linux ARM64, Windows x86-64 companion, non-dev clean Linux container without `/usr/lib/llvm-23` installed, and `slime-cli` full-prefix `installed.py` check remain open.
