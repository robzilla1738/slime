# Q10 Provisional C Runtime Fixes (`helium2-prov-rt`)

- **Author:** `prov-rt`
- **Branch:** `v0.1.0/fix/helium2-prov-rt` (pushed for independent review; not merged)
- **Base:** `64783de04ca17ac8e088f3db6b5e6654b0c8f2bc` (`origin/v0.1.0/integration`)
- **macOS host:** macOS ARM64 (`Darwin`, LLVM/Clang 23, LLD 23, Python 3)
- **Linux host (E2B, auto-killed, `ACTIVE=0/6`):** `slime-linux-x64-v2` (`Linux 6.1.190+ x86_64`, Ubuntu clang `23.1.8`, GCC `13.3.0`, Python `3.12`)
- **Line ratchet (`FULL_RUNTIME_RATCHET_LINES = 46_397`):** base `46,390 / 46,397` (`7` headroom) -> after **`46,380 / 46,397`** (`17` headroom, **`-10` lines** net; `slime-rt-c 4151 / 8000` unchanged)
- **Scope:** strictly `runtime/slime-rt-tasks/`, `runtime/slime-rt-record/`, `runtime/slime-rt-io/`, `runtime/slime-rt-desktop/`, `runtime/contracts/run_sanitizers.py`, and this evidence file. Zero personal home paths, zero stubs, zero nerfs.

## Atomic Commits

| Commit | Items | Summary |
| --- | --- | --- |
| `8151bd06` | **S04, V04, S06, R12** | All four C runtime fixes, regenerated amalgamations (`amalgamate.py --write`), four new TDD sanitizer tests registered in `runtime/contracts/run_sanitizers.py`, and clean formatting compaction of `note_peak_*` and two wrapped signatures to stay `-10` lines below base. |
| `66428745` | **S06 test update** | Update `runtime/slime-rt-io/tests/c7_review_epoll.c` expectations from `{4, 3, 2, 1, 0, INT_MAX}` (`6` calls) to `{0, 4, 3, 2, 1, 0, 0, INT_MAX}` (`8` calls) for the S06 `timeout=0` fast-poll before blocking `epoll_wait`, keeping all EINTR deadline-retry, timer preservation, and `UINT64_MAX -> INT_MAX/EBADF` checks intact. |

## Defects Fixed

1. **P0 · S04 (`runtime/slime-rt-tasks/parts/slime_tasks/05a_channels_queue_wait.inc`):**
   - Added `remove_send_clear_locked(chan, tid)` (called with `chan->mu` held; locks `chan->pool->mu` internally for consistent `chan->mu -> pool->mu` order matching `slime_chan_poll_recv_wait_seq`).
   - Unlinks any parked sender from `send_waiters`/`sw_map`/`sw_heap`, frees `sn->item`, and clears `waiting_chan` / wait-graph state on both `cancelled` (`-3`) and expired-deadline (`-2`) paths in `slime_chan_poll_send_wait`.
   - TDD proof: `runtime/slime-rt-tasks/tests/s04_poll_send_cleanup.c`.
2. **P1 · V04 (`runtime/slime-rt-record/parts/slime_runtime_record/04_snapshots_frames.inc`):**
   - Added `mm_ring_emit_meta()` emitting uncompressed `REC_TAG_META` (tag `4`, flags `0`, `ev_cnt=0`) carrying `{"target_triple":"<SLIME_TARGET_TRIPLE>"}` (when defined, non-empty, `<= 256` B) on `mm_ring_open` (immediately flushed into the A/B header so even zero-event rings carry provenance) and re-emitted in `mm_ring_flush` whenever wrap eviction clears `s_mm_has_meta`.
   - Added `mm_first_fseq()` so `s_mm_fseq` skips leading `fseq == 0` metadata entries and points to the first real event.
   - TDD proof: `runtime/slime-rt-record/tests/v04_ring_target_triple.c`, plus cross-language decode of the Linux-emitted `v04_linux.slimering` (`4,352 B`, sha256 `9ae4e693f436e5689944ffcefe8ab8885e57800fabf000baf1d586bef04ed8d8`) through Rust `slime_replay::recover_ring()`.
3. **P2 · S06 (`runtime/slime-rt-io/parts/slime_io/02_os_provider.inc`, `runtime/slime-rt-tasks/parts/slime_tasks/07_timers_io_poll.inc`):**
   - Added non-blocking `timeout=0` `epoll_wait` fast-poll before blocking waits on Linux (skipping the extra poll when timeout is already `0`), matching `slime_net_v1.c`.
   - TDD proof: `runtime/slime-rt-tasks/tests/s06_epoll_fast_poll.c` (explicit `SLIME_IO_DRIVER_EPOLL`, Linux-only with `-Wl,--wrap=epoll_wait`) and updated `runtime/slime-rt-io/tests/c7_review_epoll.c`.
4. **P2 · R12 (`runtime/slime-rt-desktop/slime_cap_desktop.c`, `runtime/slime-rt-desktop/parts/slime_desktop_v1/08_picker_files.inc`):**
   - Replaced single clipboard retry with a bounded 4-retry loop (`cap = got + 1u`) on `SLIME_IO_ERR_LIMIT_EXCEEDED`, initialized `display_len = 0u` in `dialog_common`, initialized `*out_written = 0u` and checked `len > (uint64_t)SIZE_MAX` in `slime_cap_desktop_file_write`, and changed `sync_parent_dir` to return `slime_io_err_t` checking `open`, `fsync(dfd)`, and `close(dfd)` (returning `SLIME_IO_OK` only on success or `EINVAL`/`ENOTSUP`) and propagating errors from `commit_real_save` and `write_file_atomic`.
   - TDD proof: `runtime/slime-rt-desktop/tests/r12_cap_desktop_edges.c`.

## TDD Before-Fix Failures (RED)

- `s04_poll_send_cleanup` (macOS ASan/UBSan): `Assertion failed: (slime_chan_waiter_count(ch) == 0u), line 44.`
- `v04_ring_target_triple` (macOS ASan/UBSan): `Assertion failed: (find_meta_triple(s_mm_base, 4096u, meta, sizeof(meta), &evs) == 1), line 79.`
- `r12_cap_desktop_edges` (macOS ASan): `Assertion failed: (slime_cap_desktop_clipboard_get(1u, &out, &out_len) == SLIME_IO_OK), line 78.`
- `s06_epoll_fast_poll` (E2B Linux x86-64 vs `64783de0` `slime_tasks.c`, `SLIME_IO_DRIVER_EPOLL`): `Assertion atomic_load(&g_zero_calls) >= 1 failed.` (`rc=134`).
- Original `c7_review_epoll.c` (E2B Linux x86-64 vs patched `slime_io.c`): `Assertion cap == 1 && ms == expected[calls] failed.` (`rc=134`, confirming leading `ms=0` fast-poll).

## Verification Results (GREEN)

### Contracts & Amalgamations

```sh
python3 runtime/tools/amalgamate.py --check
python3 runtime/contracts/gen_slime_binding.py --check
python3 -B runtime/contracts/check_contracts.py
```

- `runtime amalgamations fresh: 10 files`
- `Slime binding fresh: 719 functions`
- `contracts OK: 721 exported functions across 11 services; slime-rt-c 4151 / 8000 lines; ownership/errors/threads complete; C declarations compile; amalgamations, Slime binding, inventory and wrappers fresh`
- `FULL_RUNTIME=46380 / 46397 (headroom 17)`

### macOS ARM64 Sanitizers (`ASan+LSan+TSan+UBSan`)

```sh
python3 runtime/contracts/run_sanitizers.py --sanitizers address,thread,undefined \
  --test s04_poll_send_cleanup --test v04_ring_target_triple --test r12_cap_desktop_edges
python3 runtime/contracts/run_sanitizers.py --sanitizers address,undefined \
  --test test_slime_tasks_v007 --test test_slime_tasks_queue --test s04_review_tasks_adversarial \
  --test s04_complete_apis --test t02_review_record_adversarial --test t02_compact_batch_test \
  --test test_slime_io --test test_slime_io_v1 --test test_slime_desktop_v1 \
  --test test_desktop_lossless --test c01_cap_desktop_proof
```

- New tests (`address,thread,undefined`): **`9 passed, 0 failed`**.
- Existing regressions (`address,undefined`): **`22 passed, 0 failed`**.

### E2B Linux x86-64 (`slime-linux-x64-v2`, `ACTIVE=0/6`)

```sh
gcc -std=c11 -O2 -Wall -Wextra -Werror -c -DSLIME_TARGET_TRIPLE='"x86_64-unknown-linux-gnu"' \
  runtime/slime-rt-record/slime_runtime_record.c -o /tmp/rec.o
gcc -std=c11 -O2 -Wall -Wextra -Werror -c runtime/slime-rt-io/slime_io.c -o /tmp/io.o
gcc -std=c11 -O2 -Wall -Wextra -Werror -c runtime/slime-rt-desktop/slime_cap_desktop.c -o /tmp/cap_desk.o
gcc -std=c11 -O2 -Wall -Wextra -Werror -c runtime/slime-rt-desktop/slime_desktop_v1.c -o /tmp/desk.o
gcc -std=c11 -O2 -Wall -Wextra -Werror -Wno-dangling-pointer -Wno-misleading-indentation \
  -c runtime/slime-rt-tasks/slime_tasks.c -o /tmp/tasks.o
python3 runtime/contracts/run_sanitizers.py --sanitizers address,thread,undefined \
  --test s04_poll_send_cleanup --test s06_epoll_fast_poll --test c7_review_epoll \
  --test v04_ring_target_triple --test r12_cap_desktop_edges \
  --test test_slime_tasks_v007 --test test_slime_tasks_queue --test s04_review_tasks_adversarial \
  --test s04_complete_apis --test t02_review_record_adversarial --test t02_compact_batch_test \
  --test test_slime_io --test test_slime_io_v1 --test test_slime_desktop_v1 \
  --test test_desktop_lossless --test c01_cap_desktop_proof
```

- GCC 13 strict compile check: **`GCC13_STRICT_OK`** (zero warnings in any edited file; `slime_tasks.c` needed `-Wno-dangling-pointer -Wno-misleading-indentation` only for pre-existing untouched lines `1698` and `6738`).
- Full Linux sanitizer matrix (`address,thread,undefined`): **`45/45 passed`** (first E2B run, before forcing `SLIME_IO_DRIVER_EPOLL` on `s06_epoll_fast_poll` because Linux 6.1 defaults to `io_uring`) + **`3/3 passed`** (second E2B run for `s06_epoll_fast_poll` with `SLIME_IO_DRIVER_EPOLL`), **`48 / 48` total passed, `0` failed**.
- Both E2B sandboxes auto-killed; `ACTIVE=0/6`.

### Cross-Language Rust `slime_replay::recover_ring()` Verification

- Emitted `v04_linux.slimering` (`4,352 B`, sha256 `9ae4e693f436e5689944ffcefe8ab8885e57800fabf000baf1d586bef04ed8d8`) from Linux C `slime_runtime_record.c` compiled with `-DSLIME_TARGET_TRIPLE="x86_64-unknown-linux-gnu"`.
- Verified framing/FNV-1a64 in Python (`flags=0x2`, `pos=0` `tag=4` `{"target_triple":"x86_64-unknown-linux-gnu"}`, `pos=60` `tag=1` batch, `fseq=1 lseq=1`).
- Decoded with `slime_replay::recover_ring(&bytes)` (workspace crate built with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`; scratch target deleted):
  `SLIME_REPLAY_RECOVER_V04_OK triple=x86_64-unknown-linux-gnu events=1 first_seq=1 last_seq=1` (`complete == true`, `corrupt_tail_bytes == 0`).

## Open / Disclosed Items

- `crates/slime-llvm/src/profile/pgo.rs:70-83` wildcard handling for `""` / `"local"` triples is outside this slice's file ownership and was left untouched.
- Pre-existing GCC 13 warnings in untouched lines of `runtime/slime-rt-tasks/slime_tasks.c` (`1698` `-Wdangling-pointer=`, `6738` `-Wmisleading-indentation`) were left untouched.
- `s06_epoll_fast_poll` tests `SLIME_IO_DRIVER_EPOLL` specifically; Linux 6.1 `AUTO` prefers `io_uring`. `apps/slime_shop/server/main.slime` and S05 cross-layer `AdmissionBudget` remain outside this slice's scope.
- Quiet-host timing/size campaigns, Windows/Linux ARM64 CI, 32-bit `len > SIZE_MAX` runtime execution, and physical hardware checks remain open.
