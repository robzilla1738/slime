# R06 independent review

**Pass on 24ec03379357207eccbd651a8a96a0cf603dc86d.** I am larch. I did
not author this repair. I used a fresh detached worktree and a fresh build on
2026-12-29, macOS arm64, rustc 1.100.1, Clang 23.1.8 and Node v26.15.1.
The debug CLI SHA-256 was
`00d3a89840cf96660660ad898d7210ab80f3cce58f8bc163fd4027ce5fe4636b`.

Before reading the author's tests, I wrote
`crates/slime-db/tests/r06_edition_roundtrip.rs`. It keeps the path and buffer
unchanged while switching an importer of `std.http` between 0.4 and 0.5
twice. The literal opening brace is legal under 0.4. Both 0.5 visits report
an unterminated format string on the correct byte range and file. Both
returns to 0.4 clear the diagnostic. This exercises both directions of
cache invalidation, including recovery from a bad tree.

```sh
export CARGO_BUILD_JOBS=1
nice -n 16 cargo test --locked -p slime-db --test r06_edition_roundtrip
nice -n 16 cargo test --locked -p slime-cli --test r06_http_imports -- --test-threads=1
nice -n 12 cargo test --locked -p slime-stdlib -- --test-threads=1
nice -n 12 cargo test --locked -p slime-cli --test fix_http_run_and_empty_replies --test ticket21_http --test main_result_return -- --test-threads=1
set -eu
review="$PWD/target/r06-review"
export SLIME_BIN="$PWD/target/debug/slime"
nice -n 12 "$SLIME_BIN" build apps/slime_shop/server/main.slime --backend native --release -o "$review/native"
nice -n 12 bash apps/slime_shop/build.sh "$review/lib"
nice -n 12 "$SLIME_BIN" build docs/v0.1.0/evidence/orders/R06/empty-buffer.slime --target web --lib --release --out "$review/wasm"
node docs/v0.1.0/evidence/orders/R06/empty-buffer.mjs "$review/wasm"
```

- The independent editor test passed in 0.20 s after 73 s of compilation.
  The 16 R06 tests passed in 29.05 s after another 122 s of compilation.
  This includes all 31 standard modules imported by both binary and library
  packages in each edition, both partial-write cases, the negative privilege
  test, source identities, empty storage and runtime literal braces.
- All 13 standard-library tests passed. The CLI suites passed 3, 5 and 2
  respectively, including all affected Mac cases. The pre-existing live HTTPS
  parity test remained ignored, as it requires an external network.
- The Shop native server was 390,200 B and the C object was 59,792 B. The
  v0.5 C caller passed. The independent build of the WebAssembly fixture was
  1,764 B and its generated binding passed 10,000 calls alternating empty
  and first-write cases.

I checked the original scoped HTTP write, offsets and retry loop, embedded
item provenance, explicit and implicit standard editions and the allocation
analysis. The HTTP write borrows directly from the slot without an owned
copy. The new exemption requires a dense buffer and a statically zero
capacity. A nonzero or variable capacity and a later insertion retain
allocation checks. Native and WebAssembly initialization branch around the
allocator. The copy loop tests zero length before dereferencing and the
free helpers accept a null pointer. The import matrix now covers seven
formerly excluded modules and preserves the executable entry check.
The queue owns full CI and quiet performance gates. No workspace timing or
release qualification follows from this review.

Local log SHA-256 values in command order through the CLI suites follow.

```text
dceaf3930c829bf7758e9535163d875a8f9b96779d7ef0628590fc371dcf6d5e  own.log
937c232673eba5f18fee6c8e4c7946dd18913cb92c41a197f814895a1b9ca5c6  r06.log
c8f8f2351002fd55357a106ba4c9ffe41546f870ece6896a8da84644db1d75c3  stdlib.log
1e93c718ec318d75e042cc8121e14a5b5550404bfb4c8eada0534889f5d14ec2  http.log
```
