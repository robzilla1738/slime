# WebSocket frame capture across network calls

On macOS 27.3 arm64 with LLVM 23.1.8, Rust 1.100.1 and Python 3.15.3, the whole-message control at `a5af994f` recorded all three frames. Interleaving single-byte writes and reads after a coalesced upgrade produced only one frame and a false truncation report.

Implementation `2e2b862c` keeps two bounded header cursors. Each counts the mask and payload without copying them into parser state or the archive. An incomplete frame is reported at EOF, close or recorder flush. An invalid length or over-limit call disables decoding in that direction so later payload bytes cannot be treated as headers. The reverse direction remains independent. Commit `6af7d2dc` adjusts the private field references in the heap harness to the new buffer structure without changing any assertion.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
python3 -B runtime/contracts/check_contracts.py
python3 -B runtime/slime-rt-record/tests/test_ws_stream.py -v
cargo test --locked --offline -p slime-cli --test w2g_s05_r12_y05_e2e y05_ws_frame_recording_valid_and_invalid_controls
mkdir -p target/policy && clang -std=c11 -O2 -pthread -DSLIME_RECORD_HEAP -DSLIME_CAP_DB_ACTIVE -DSLIME_STORE_RECORDING -Iruntime/slime-rt-store runtime/slime-rt-record/test_runtime_policy.c runtime/slime-rt-store/slime_store.c -lsqlite3 -o target/policy/check && (cd target/policy && for m in whole splits fifo fifo-store keepalive pipeline; do ./check "$m.slimerun" || exit 1; done)
git show a5af994f:runtime/slime-rt-record/slime_runtime_record.c > target/before.c
for src in target/before.c runtime/slime-rt-record/slime_runtime_record.c; do
  clang -O2 -std=c11 -DSLIME_STORE_RECORDING -Iruntime/slime-rt-record -Iruntime/slime-rt-c -c "$src" -o target/rec.o && size target/rec.o
done
```

All five stream tests passed in 0.33 seconds including compilation. The extended length case delivers 65,536 masked bytes in eight chunks. Both complete streams record all three markers and no private binary content. The existing CLI case passed in 0.24 seconds after a 37.91 second test build. All six HTTP modes with heap and database recording passed, including splits, keepalive and FIFO. All 710 runtime contracts passed.

Optimized object text grew from 64,536 to 64,945 bytes. Static data grew from 174,763 to 183,979 bytes for the per-connection state. The existing 64 KiB capture limit per call remains. This records metadata at frame completion and does not validate WebSocket application messages or negotiated extensions. Other upgrade protocols, cross-platform checks and the quiet-host overhead target remain open.

## Independent review follow-up

Review caught a one-byte close body and a continuation without an initial frame. Both could produce valid-looking metadata. The follow-up tracks fragmented data separately for each direction, leaves control frames independent, and checks close lengths and mask direction. The commands above passed again (0.30 seconds for stream tests and 0.28 seconds for the CLI case). Final object text measured 65,113 bytes with unchanged static data.
