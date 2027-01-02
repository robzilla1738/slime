# X03 Evidence · Linux E2B `.deb` Verifier & Rehearsal Closures (`helium-dist-e2b`)

- **Branch:** `v0.1.0/fix/helium-dist-e2b` (base `ff3f0ad0`, head `21e6254e`)
- **Environment (E2B Linux x86-64):** `slime-linux-x64-v2`, `Linux 6.1.190+ x86_64`, `Python 3.12.3`, `Debian dpkg-deb 1.22.6 (amd64)`, `clang 23.1.8`, no `zstd` CLI installed
- **Environment (macOS ARM64):** `Darwin arm64`, `Python 3.15.3` (stdlib `compression.zstd` + `zstd` CLI)
- **Scope:** `tools/dist/desktop_installers.py` and `tools/dist/tests/test_helium_dist_closures.py` (no `crates/`, `std/`, or `runtime/` changes; no nerfs).

## Defects Caught and Fixed (TDD Order)

1. **`382aac47` -> `83113ebd` (`tools/dist/desktop_installers.py`):**
   - **Tar path traversal on Python `< 3.14`:** `_rehearse_linux_deb` called `dt.extractall(install_root)` without `filter="data"`, allowing `../escaped.txt` to escape `install_root` on Linux Python `3.12.3` (verified RED on E2B `task-242`). Fixed with `dt.extractall(install_root, filter="data")`.
   - **Stale `LD_LIBRARY_PATH` during `0.1.0 -> 0.1.1` upgrade rehearsal:** `_rehearse_linux_deb` ran the `0.1.1` binary with `offline_env` still pointing `LD_LIBRARY_PATH` at `0.1.0`'s `usr/lib/<slug>`, loading stale `0.1.0` `libver.so.1` instead of `0.1.1`'s library (verified RED on E2B `task-242`: `upgrade_ok: False`). Fixed by building `up_env` removing the old `lib_dir` and prepending `upgrade_root/usr/lib/<slug>`.
   - **Non-deterministic Linux `so_syms` archive:** `cmd_package` used raw `tarfile.open(tar_out, "w:gz")` (embedding timestamps/uid/gid). Extracted `_write_deterministic_tar_gz_entries` (reused by `_write_deterministic_tar_gz`) and routed `so_syms` through it.
2. **`9288f2ca` -> `eec091bc` -> `21e6254e` (`tools/dist/desktop_installers.py`):**
   - **Ubuntu 24.04 default `.tar.zst` (and `.tar.xz`) `.deb` archives rejected/unreadable:** `verify_deb` hardcoded `names[:3] != ["debian-binary", "control.tar.gz", "data.tar.gz"]` and `_open_deb_tar` failed on `.zst` (and lacked explicit `.xz` handling). Live `dpkg-deb --build` on `slime-linux-x64-v2` emits `['debian-binary', 'control.tar.zst', 'data.tar.zst']` with **no `zstd` CLI** installed (`task-338`, `task-383`).
   - Fixed by allowing `control.tar.{gz,xz,zst}` and `data.tar.{gz,xz,zst}` (still rejecting `.tar.bz2`, missing members, and wrong order), adding explicit `lzma.decompress` for `.xz`, using stdlib `compression.zstd` / `zstd -dc` for `.zst` in `_open_deb_tar`, and falling back to `dpkg-deb --ctrl-tarfile` / `--fsys-tarfile` via `_open_deb_member_tar` when neither `compression.zstd` nor the `zstd` CLI is installed.

## Commands

```sh
# macOS ARM64 unit & compatibility suite
python3 -B -m unittest -v \
  tools/dist/tests/test_helium_dist_closures.py \
  tools/dist/test_x03_desktop_installers.py \
  tools/dist/test_p08_dist.py \
  tools/dist/test_pack_archive.py \
  tools/dist/tests/test_review_maple_x03_adversarial.py \
  tools/dist/tests/test_x03_review_adversarial.py \
  tools/dist/tests/test_sdk_compatibility.py

# E2B Linux x86-64 unit suite (Python 3.12.3, dpkg-deb 1.22.6, NO_ZSTD_CLI)
python3 -B -m unittest -v \
  tools/dist/tests/test_helium_dist_closures.py \
  tools/dist/test_x03_desktop_installers.py \
  tools/dist/test_p08_dist.py \
  tools/dist/test_pack_archive.py \
  tools/dist/tests/test_review_maple_x03_adversarial.py \
  tools/dist/tests/test_x03_review_adversarial.py
```

## Results Before and After

- **TDD red on E2B Linux Python `3.12.3` (`382aac47`, `task-242`):** `test_helium_dist_closures.py` -> **`1` passed, `3` failed** (`test_rehearse_linux_deb_blocks_tar_path_traversal`, `test_rehearse_linux_deb_upgrade_uses_new_lib_dir`, `test_so_syms_archive_is_deterministic_helper_used`).
- **TDD red on macOS Python `3.15.3` (`9288f2ca`):** `test_verify_and_rehearse_deb_accept_xz_and_zst_and_reject_bz2` -> **`1` failed** (`unexpected ar members: ['debian-binary', 'control.tar.xz', 'data.tar.xz']`).
- **Live Ubuntu `dpkg-deb --build` red (`task-338`, `task-383`):** `tarfile.ReadError` on `data.tar.zst` and missing `zstd` CLI on `slime-linux-x64-v2`.
- **After (`21e6254e`):**
  - macOS ARM64 (`task-370` + `task-395`): **35/35 OK (`1` Linux-only skip)** (`test_helium_dist_closures.py` `5/5` incl. `xz`, `zst`, and `bz2` rejection; `61.213s`).
  - E2B Linux x86-64 (`task-395`, auto-killed `icpr293mp6ujsjgi06bcx`): **34/34 OK (`1` macOS-only skip, `5.657s`)**.
  - **Live Ubuntu 24.04 `dpkg-deb --build` (default `.zst`, `NO_ZSTD_CLI`) on E2B Linux:**
    - `DEB_0.1.0_MEMBERS= ['debian-binary', 'control.tar.zst', 'data.tar.zst']` -> `verify_deb`: `ok: True`, `errors: []`, `dpkg_deb_verified: True`, `libraries: ['libver.so.1']`, `has_app_id_header: True`.
    - `DEB_0.1.1_MEMBERS= ['debian-binary', 'control.tar.zst', 'data.tar.zst']` -> `verify_deb`: `ok: True`, `errors: []`, `dpkg_deb_verified: True`, `libraries: ['libver.so.1']`, `has_app_id_header: True`.
    - `_rehearse_linux_deb` (`0.1.0 -> 0.1.1` upgrade + anti-downgrade + rollback + uninstall): `startup.median_ms: 1.33` (`< 150 ms`), `offline_restart_ok: True`, `permission_revocation_ok: True`, `upgrade_ok: True`, `anti_downgrade_rejected: True`, `rollback_ok: True`, `uninstall_ok: True`, `user_docs_intact: True`.
    - Deterministic `so_syms` helper across reversed input order and distinct mtimes: byte-identical (`135` bytes).

## Still Open

- `X03.external`: clean physical Linux (Debian + AppImage, X11 + Wayland), macOS, and Windows desktops with real input/window/HiDPI/drag-and-drop remain open (never simulated as passed).
- Full `slime package apps/notes` / `apps/dispatch/desktop/linux` live `.deb` packaging with SDL3/AccessKit on Linux was not re-run in this script-scoped order (`crates/` untouched).
- Signing keys (GPG/debsig, Developer ID, Authenticode) remain opt-in external inputs.
