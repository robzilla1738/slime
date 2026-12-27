# Slime editor

Open a local Slime package in Chrome, edit a source file and jump from a diagnostic to the expression that produced it. A small [Slime program](highlight.slime) compiled to Wasm colors the source in the browser. The browser hosts the text area, line numbers, undo history and outline. A [loopback Node service](server.mjs) reads and saves the selected file and reuses a Slime language server while the same file stays open. All three parts work without internet access.

## Run

From the repository root, use a current Rust toolchain, LLVM with wasm-ld, Node 24 or later and Chrome. No npm packages are needed.

```fish
cargo build --release --locked -p slime-cli
target/release/slime test apps/slime_editor/highlight.slime
target/release/slime build apps/slime_editor/highlight.slime --release --lib --target web --out target/slime_editor
node apps/slime_editor/server.mjs packages/rate_limiter
```

Open the loopback URL printed in the terminal. The directory in the last command chooses a trusted project with a `slime.toml`. Stop the service with Ctrl+C.

In `TokenBucket.try_take`, change `now_ms > self.last_ms` to `now_ms > true`. Select the resulting E0301 diagnostic. Undo to restore the original expression. Type a comment, save and reopen the file to see the change persist. **Save changes the selected project on disk.** To try this workflow on an isolated copy, run the verifier below.

- Use Cmd or Ctrl with Z to undo, Shift+Z to redo, S to save, and Enter to check immediately. The editor also checks 48 ms after typing stops.
- The outline and diagnostics refer to the active buffer. Slime LSP checks it against the project loaded from disk. The results cover that file and do not run tests or certify the entire package.
- Opening a different file or reopening the current one asks before discarding edits. The browser keeps up to 200 undo steps in memory for a single open file.

### External saves and competing edits

The editor keeps one file descriptor for the last source read or saved. It checks the path and read permission before reusing it, then reads the bytes again. Replacing the file from another editor changes the descriptor on the next read. Saving a stale version still returns HTTP 409.

The service checks the original and staged file metadata again after reading the staged bytes. A detected change stops the save before rename. This narrows the race with another writer. The checks and rename are separate filesystem operations, so use a single writer when coordinating edits.

After building the web bindings, run `node --test apps/slime_editor/save.test.mjs` to exercise replacement, descriptor reuse and conflicts during the final read. The [standalone disk benchmark](../../bench/v008/editor/README.md#f100-disk-saves) includes the time spent by a separate watcher opening the replacement.

## Pair the editor with a disk watcher on macOS

For a trusted local package, you can run the editor and an independent
`slime check --watch` together. Build the compiler and web bindings above
first. Use Node 24 with its development headers and a C compiler.

```fish
node apps/slime_editor/build-descriptor.mjs
node apps/slime_editor/watch.mjs packages/rate_limiter
```

The launcher prints the editor URL to stderr and newline-delimited disk
check results to stdout. Open the URL, save an edit and look for
`vnode_refresh.adopted` in the next check. One means the watcher used an
open file from the editor. Zero means it did not. An unchanged save
doesn't require another disk generation. Ctrl+C stops both processes.
An optional second argument selects a trusted compiler for both processes.

The editor offers an open file over a private Unix socket immediately
before atomic rename. No filenames, bytes or check results are sent over
that socket. The watcher accepts only a matching, readable, single-link
regular file for a known source. It reads from offset zero without moving
the editor's cursor, checks the path again and reconciles the project.
If an offer is stale, missing or unusable, normal disk checks continue.

The watcher receives a duplicate of the editor's read/write descriptor
and uses it only for positional reads and notifications. Run both
processes as the same user with a trusted compiler. The browser never
receives this descriptor. The normal server and other editors require
no native add-on. Their independent disk checks still reopen changed files.
See the [F100 comparison](../../bench/v008/editor/README.md#compare-macos-descriptor-handoff)
for the workload and limitations.

## Verify

```fish
node --test apps/slime_editor/save.test.mjs apps/slime_editor/diagnostics.test.mjs
node apps/slime_editor/verify.mjs
```

Set `CHROME` to the Chrome executable if the default paths do not match. [The verifier](verify.mjs) copies the real rate limiter into a fresh directory under `target/slime_editor`. It launches the service and a fresh Chrome profile with external host resolution disabled. It checks the source, triggers E0301 on an unsaved edit, verifies the selected range, undoes and redoes the edit, saves a comment, reads the resulting bytes from disk and reopens the file. A separate writer then changes the file. The editor must refuse a stale save and reopen the second writer's copy. The verifier checks the original package again and rejects external page requests or browser exceptions.

The output directory contains `evidence.json`, desktop and mobile screenshots, a 640 × 420 CSS viewport rendered at 2× density with a long project name, and the diagnostic, discard and save-conflict states. This is a viewport simulation. Physical mobile, other operating systems and other browser engines remain untested.

## Local measurements

The [original run](evidence.json) used Chrome 159 and Node 26.15.1 on macOS ARM64. The tables and timings below are from that run. Sizes are HTTP body bytes. Each response was served with gzip and independently measured raw and with Brotli. The totals are cumulative through the indicated step. Request uploads are uncompressed JSON. HTTP headers and transport overhead are excluded.

| Step | Raw download | Gzip download | Brotli download | Upload |
|---|---:|---:|---:|---:|
| Entire static client, including generated host, bindings and 8,925-byte Wasm | 77,010 | 23,830 | 20,580 | 0 |
| Cold open, including project metadata, source and diagnostics | 79,695 | 24,878 | 21,531 | 2,266 |
| Through edit, diagnosis, undo, redo, undo, comment, save and reopen | 84,116 | 27,057 | 23,447 | 18,265 |
| Including the concurrent-writer control | 87,098 | 28,304 | 24,567 | 25,253 |

The gate charges both the gzip download and raw upload through reopen against the 300,000-byte target. Every check uploads the whole active buffer. Larger projects, larger files and longer sessions cost more. This demo opens a 2,158-byte source file. No assets, third-party fonts or external services are fetched in the background. There is no per-frame network traffic.

The instrumented service reached listening state in 85.0 ms. The page made the first file editable 83.9 ms after navigation started. Seven check requests took 17.7 ms median and 38.0 ms p95/p99 from fetch through rendering the result in the DOM. The two typed changes took 63.5 and 87.4 ms including the 48 ms delay. Seven synchronous highlight callbacks took 1.0 ms median and 6.8 ms p95/p99. This small sample shows the workflow and its costs on one machine. It cannot establish sustained editor latency.

| Component | Local dependencies and working memory |
|---|---|
| Browser | Three Wasm pages (196,608 bytes). The generated bindings used up to 17,632 bytes of input, output and slice descriptors during a call and released those slabs for reuse afterward. The JS heap reached 1,101,580 bytes at screenshot samples. Chrome's sampled process RSS sum reached 1,258,553,344 bytes including all browser processes and shared pages counted more than once. |
| Node service | The 10,851-byte server script runs on Node. The installed executable and 66 measurable loaded objects occupied 116,813,640 bytes on disk. Another 390 reported paths had no individually measurable file. Peak service RSS was 65,339,392 bytes and sampled heap reached 10,114,408 bytes. This includes request logging and compression measurements. |
| Slime LSP | `target/release/slime` occupied 25,167,296 bytes on disk. The largest child peak RSS was 11,059,200 bytes, measured by macOS `/usr/bin/time -l`. Each check's duration and stdin/stdout bytes are recorded separately. |

The service and compiler are preinstalled local dependencies. They are excluded from the browser download. Unique browser RSS, browser compositor memory, Wasm virtual address reservation and allocation rates remain unknown. The editor allocates no application GPU resources.

The [save protocol follow-up](save-evidence.json) ran the same Chrome verifier on macOS ARM64 with Node 26.15.1, the current local Slime release build and the existing web bindings. It passed diagnosis and range selection, undo and redo, save and reopen, and preservation of a concurrent writer's change. The server grew from 10,851 to 12,048 bytes (+1,197 bytes). The compiler grew from 25,167,296 to 26,513,488 bytes across compiler revisions, and the measurable Node files stayed at 116,813,640 bytes. The static client remained 23,830 bytes gzip, cold open remained 24,878 bytes gzip, and download through reopen went from 27,057 to 27,055 bytes gzip. These are single-run workflow measurements.

## Package checks in 0.0.6

The [resident run](resident-evidence.json) used one language server for ten checks. The first took 9.97 ms inside the service and the remaining nine took 0.71–3.69 ms. The highest RSS sample after a reply was 11,747,328 bytes. Sampling can miss peaks. The two timed edits took 51.8 and 55.2 ms from input to visible result, including the typing delay. This small project does not establish large-project latency.

The [overlay run](overlay-evidence.json) used the dedicated `slime/checkBuffer` request. On this run, seven of ten requests reused the last clean package check. The first request took 6.91 ms inside the service. The next nine took 0.35–1.04 ms. The largest language server RSS sample was 8,732,672 bytes and the two timed edits took 51.2 and 52.6 ms including the typing delay.

The service requests diagnostics and symbols together. It resolves the owning package, using the active buffer directly for the source snapshot and digest. Each request verifies package membership, manifests and other source bytes. The response field `reused` tells whether it reused a clean package check. Eligible edits include complete leading comment lines and changes within a function that uses only local scalar values. The compiler checks a changed function again, including the types of its expressions. A rejected edit never replaces the clean snapshot. Calls, changed signatures, embedded files and edits whose effects cannot be isolated take the full checking path.

[Large project results](../../bench/v06/f100/signature/README.md#loading-the-active-overlay-directly) include sequential HTTP save and check timings. They exclude browser input delay and rendering.

The outline comes from the selected file. Diagnostics from other files include their location when available and never use their byte offsets in the current document. Loose files and files outside the module graph use file-local diagnostics. This check does not run code generation or check downstream consumers.

Checks are serialized with a limit of eight outstanding requests. Switching files starts a new server, so the previous unsaved text cannot leak into the next check. The next request after a process exit starts a fresh server. Each reply includes a SHA-256 digest of the checked LF text. Save conflict detection separately hashes the original bytes on disk.

## Saving while editing

The browser sends the text once with `check: true` on `/save`. The service commits the atomic save before checking the submitted buffer. The response contains the saved byte version and a separate report. If the compiler stops after the write, the response contains the saved version and `checkError`. Retry the check without overwriting the saved file. A stale write still returns HTTP 409 and never runs a compiler check.

Typing can continue during a save. The saved version advances, but the older reply cannot clear a newer diagnostic or mark the latest edit as saved. [Chrome verification](combined-evidence.json) recorded 16.5 ms from invoking Save to updating the diagnostic display in one rate limiter trial. Upload through reopen fell from 20,567 to 18,278 bytes. The test also typed an error before another save returned, checked that only the intended text reached disk and undid the new edit. [The large fixture](../../bench/v06/f100/signature/README.md#saving-and-checking-in-one-request) shows substantial variation under load.

## Scope

This is a single-user editor for trusted source trees. The service binds to IPv4 loopback on a random port, requires the matching origin for project operations and enumerates regular `.slime` files at startup. It accepts file indexes and text, with no user-supplied command arguments. The language server resolves the project's own manifests and dependencies. The page receives package diagnostics and the selected file's top-level symbols. The browser receives relative source names and the selected project's base name.

The editor accepts UTF-8 source files up to 256 KiB with consistent LF or CRLF endings. Symbolic links, hard-linked files and hidden directories are excluded from editing. Save checks the client's version against the first full read, stages the new bytes with the existing line endings and ordinary permission bits, and fsyncs the staging file. A second full read checks the original bytes, device, inode and mode. Immediately before atomic replacement, the service checks that the staging path still names the open staging file with one link. Identical saves go through the same protocol. Failed saves attempt to remove the staging entry only after checking that it still names the file the service created.

The checks, rename and cleanup use separate filesystem operations. A concurrent change can still occur in the window between verification and the filesystem operation. The service fsyncs the staging file and does not fsync the containing directory after rename. The service is for a trusted local machine with a single editor user. Do not expose it over a public network.
