# Diagnostics after adding required parameters

Development measurements from 26 December 2026 on the [F100 fixture](../README.md). The Apple M5 Max and eight-vCPU AMD EPYC VM were shared development machines. All times are milliseconds measured outside the compiler, from before the write until the client received the complete JSON line. The client then parsed it and compared its diagnostics, including labels and order, with a fresh check in another workspace.

| Operation | [Mac](mac.jsonl.gz) | [Linux](linux.jsonl.gz) |
|---|---:|---:|
| Start the watcher, one observation | 616.73 | 1,147.79 |
| Append a required scalar, 30 saves, p50 | 10.39 | 6.35 |
| Append a required scalar, p95 | 12.07 | 58.88 |
| Append a required scalar, maximum | 28.36 | 100.49 |
| Undo, 30 saves, p95 | 19.28 | 15.25 |
| Same edit with a function value reference, one full check | 324.50 | 1,044.91 |

Each repeated edit uses a distinct parameter name on the same function. All 25 callers reported the missing argument on every save. The two hosts met 150 ms for this edit. Linux missed 30 ms at p95. Broader changes still need qualification. The runs also cover adding two parameters at once, nested calls, UTF-8 line shifts, a second broken edit, a body error, a type change, a default and a first-class reference. The small CI fixture adds a private u64 function with differently ordered named arguments and calls before and after its declaration.

## Frozen trace

| Operation | [Mac](mac-check.jsonl.gz) | [Linux](linux-check.jsonl.gz) |
|---|---:|---:|
| Startup | 672.79 | 1,294.49 |
| Comment, 101 saves, p95 | 66.24 | 9.82 |
| Private edit, 100 saves, p95 | 62.97 | 10.39 |
| Signature break, once | 17.54 | 6.67 |
| Repair 18 files, once | 825.17 | 1,289.67 |

The [previous run](../width/README.md) took 335 ms and 1,221 ms for the signature break. Single observations do not establish a speedup distribution. Repair requires compiling the new callers and remains expensive. The Mac missed both comment and private edit deadlines. The writes alone took 54.65 and 52.51 ms at p95, respectively, and are included in the totals.

## Reuse rules

The [watcher](../../../../crates/slime-cli/src/watch_signature.rs) retains resolved direct calls from a successful package check and excludes functions used as values. The old and new bodies must lower independently as closed scalar expressions. The old body must match linked MIR. Existing parameters and the return type must stay fixed. Each previously valid call then lacks exactly the appended required parameters. The checker supplies the same diagnostic constructor for both paths.

The resident program remains at the last good revision. An invalid draft supplies source locations for error reporting only. Before publishing, the watcher rechecks all inputs. Undo restores the verified snapshot. An edit outside these conditions falls back to normal checking. This optimization applies to package diagnostics in watch mode. It gives no authority to skip tests or execute an invalid draft.

## Reproduction

```fish
cargo build --locked --release -p slime-cli
node bench/v06/watch-signature.mjs target/release/slime 1000 30
node bench/v06/check-watch.mjs target/release/slime 1000 100
node bench/v06/watch-signature.mjs target/release/slime 40 3
```

Both timed development builds report version 0.5.0. They preceded a change to spelling suggestions for capability members.

- Mac SHA-256 `edc76f707103a335ad21e9fd134e9468a91779ef19306a19beecdee49e7c8b5a`
- Linux SHA-256 `06be59ae2b7e6c3cb517c7b16013e14767d50a3e342ee68ae8c026dd655016c0`

## Application output after the diagnostic changes

The subsequent [Mac](mac-sizes.json) and [Linux](linux-sizes.json) release compilers produced identical artifacts across seven clients and two services. The [comparison](../../showcase/compare.py) checked all 19 entries against the earlier [Mac reference](../../showcase/apple-m5-max-sizes.json), including SHA-256, raw bytes, portable gzip counts, the delivery file list and the individual client budgets. The Mac compiler itself grew by 44,560 bytes from the local pre-index build (25,245,696 to 25,290,256). The Editor service requires that compiler separately.

```fish
node tools/build_showcase.mjs
python3 -B bench/v06/showcase/compare.py bench/v06/showcase/apple-m5-max-sizes.json target/showcase/sizes.json
```

## Cost of keeping call sites

[Six alternating pairs](mac-footprint.jsonl) launched fresh Mac watchers against the same source tree. After each successful first response, the [driver](../../watch-footprint.mjs) checked that the revision matched, sampled process RSS with `ps` and stopped that watcher before launching its partner. The prior executable was `ae54c2b413334c82fa887fda87be16e9815e31ebbab367e5d43cda8a3ff7fc3c`. The candidate includes the spelling help fix.

| Mac measurement | Previous | Candidate |
|---|---:|---:|
| Median startup | 609.83 ms | 606.07 ms |
| Median RSS after first response | 552,776 KiB | 554,424 KiB |

The median within-pair increase was 1,816 KiB. RSS includes compiler allocations retained by the system allocator. This experiment does not measure peak memory, long-session growth or the exact heap size of the index.

```fish
node bench/v06/watch-footprint.mjs target/arity06/base target/release/slime
```

## Checking workspace inputs in parallel

On a package graph with at least eight patchable sources and 1 MiB of source, the watcher can now read and hash files on up to four threads including its caller. Every path is still checked. Each file descriptor has one reader, the asset pass stays serial and the watcher still walks every package for changes in membership. On Unix the existing 96-descriptor limit also covers manifests and lockfiles. Replacing a watched file forces a read through the new path. [The regression](../../../../crates/slime-cli/src/source_watch.rs) checks the exact snapshot under one to four workers, including same-size writes, atomic replacements, a manifest edit and a newly discovered source.

[Four pairs on the Mac](mac-scans.jsonl.gz) alternated build order while native library qualification ran concurrently. Both builds retained manifest handles. Each ran the original check driver with fresh diagnostic references. Across the four rounds, each build checked 108 comment saves and 104 private saves. All eight within-pair comparisons favored parallel verification on median scan time.

| Operation in milliseconds | Serial | Parallel |
|---|---:|---:|
| Comment, median verification | 4.25 | 3.12 |
| Private, median verification | 4.34 | 3.18 |
| Comment, p95 after write | 10.61 | 9.11 |
| Private, p95 after write | 14.64 | 10.07 |
| Comment, p95 including write | 111.24 | 100.82 |
| Private, p95 including write | 139.56 | 106.81 |

**Both save deadlines failed.** The write alone took 92.59 ms and 99.15 ms at p95 in the parallel runs. The [earlier build](mac-busy-before.jsonl.gz) also missed both deadlines. The experiment supports a reduction in verification time. The variation in write time prevents attributing the entire difference to Slime.

The parallel CLI grew by 14,208 bytes. In [six separate pairs](mac-scan-memory.jsonl), median RSS after the first response rose from 347,128 to 365,304 KiB. Serial measurements ranged from 344,416 to 367,296 KiB. Median startup went from 468.78 to 462.82 ms. Continue measuring memory over long sessions. A separate [seeded test run](../width/mac-scans.jsonl.gz) matched 109,000 verdicts with 44.46 ms p95 including the write.

```fish
node bench/v06/f100/signature/compare-scans.mjs
node bench/v06/f100/width/compare-sequence.mjs bench/v06/f100/width/mac-scans.jsonl.gz
# To collect a new pair of builds
node bench/v06/f100/signature/compare-scans.mjs $serial $parallel > target/scans.jsonl
node bench/v06/f100/signature/compare-scans.mjs target/scans.jsonl
```

## Nested workspace scans and positional reads

The [watcher](../../../../crates/slime-cli/src/source_watch.rs) now hashes the entire file with a bounded streaming reader. Unix reads use their own offsets. A scan verifies the path's device and inode against the open descriptor before and after reading. A replacement falls back to the current path. A length hint can reserve capacity when loading the full text, but it never determines how many bytes to verify.

The [package walker](../../../../crates/slime-pkg/src/graph.rs) collects a union of source paths. When a successful outer traversal visits a dependency directory, that directory has already been checked for additions. The watcher still scans explicit roots hidden by directory filters and roots the first traversal could not cover. A failed walk cannot suppress an independent check. [Membership tests](../../../../crates/slime-pkg/tests/source_roots.rs) compare both the complete path set and failing roots with the original separate walks.

Four pairs ran in both orders on the M5 Max. The frozen and updated executables are the same as those in the [language-server comparison](../../conformance/mac-lsp-index.json). Each compiler received 108 comment and 104 private edits. The [archive](mac-indexed.jsonl.gz) includes all samples and compiler hashes. Each percentile is computed on its own observations, so the component percentiles do not add up to the total.

| p95 in ms | Comment before | Comment after | Private before | Private after |
|---|---:|---:|---:|---:|
| Writing the file | 30.46 | 32.41 | 29.54 | 30.31 |
| Input verification | 6.03 | 4.70 | 5.94 | 4.62 |
| From end of write through reply | 12.05 | 10.94 | 12.87 | 14.16 |
| Complete save | 40.56 | 41.38 | 40.64 | 41.36 |

**Both save gates remain open.** The complete p95 rose 0.82 ms for comments and 0.71 ms for private edits, even though verification improved. The update touches multiple compiler components. These timings do not isolate the effect of any single change. All four updated signature breaks reported 25 callers in 8.85–9.52 ms. The 18-file repairs required a full check and took 434.48–444.83 ms.

```fish
node bench/v06/f100/signature/compare-scans.mjs bench/v06/f100/signature/mac-indexed.jsonl.gz
cargo test --locked -p slime-pkg --test source_roots
cargo test --locked -p slime-cli --bin slime source_watch::
```

## Repairing callers across packages

The [repair driver](../../watch-repairs.mjs) changes a function signature and its 25 direct callers across 18 files. It then reverses both edits, repeats the migration in smaller pieces, introduces a wrong type, repairs it and reverses the edits in the opposite order. Each step gets a fresh check in another directory with an independent cache. The driver also derives expected error codes and byte spans from the caller sources and checks that repeated revisions retain the same identity.

On the M5 Max, both the [before](mac-repairs-before.jsonl.gz) and [after](mac-repairs-after.jsonl.gz) traces matched all 380 diagnostics over 29 generations and 16 distinct revisions. Incremental responses increased from 4 to 14. Each cell lists the two observations in milliseconds, measured from before the write through JSON decoding. These runs were on a shared machine with other compiler work in progress. They establish coverage and illustrate latency rather than estimating a percentile.

| Step | Before | After |
|---|---:|---:|
| Repair all callers | 463.76, 439.18 | 51.20, 48.00 |
| Undo all caller changes | 272.70, 480.64 | 18.99, 20.95 |
| Restore the original signature | 408.22, 410.63 | 7.64, 8.20 |
| Repair one of two calls in a file | 246.01, 245.95 | 64.31, 67.10 |
| Supply the wrong type | 240.80, 243.98 | 291.87, 281.69 |
| Finish after correcting that type | 440.86, 456.94 | 529.32, 519.89 |

The wrong-type and subsequent completion measurements got slower on this build. See [the follow-up](#named-arguments-and-type-errors) for the subsequent change. The first unsupported change discards the overlay. Later edits require full compilation until a successful revision establishes a new baseline.

### What the initial repair implementation verified

* The signature change must meet the [existing reuse rules](#reuse-rules). The watch session retains the original verified program and indexes the resolved call spans by source file.
* The [validator](../../../../crates/slime-cli/src/watch_repair.rs) requires every changed byte to belong to an insertion at a resolved call. It checks token boundaries in the original file and compiles the appended literal tuples against the new scalar parameter types. Named literals qualify when they preserve existing bindings. Nested calls are processed in closing-parenthesis order. An insertion shifts the end of each enclosing call and both boundaries of later siblings. New variables, expressions with effects and unrelated body edits require normal compilation.
* Up to four workers validate independent files. Each file is compared against its original source, including when a previous repair is revised or undone. After validation, the watcher shifts the remaining spans in source order and emits diagnostics in checker order.
* A verified partial repair across files can wait for more writes within a 50 ms batching window. The patch time includes that wait. The watcher reconciles the workspace before publishing. This is a bounded wait, so saves separated by a longer pause can produce separate generations.
* This state belongs exclusively to `check --watch`. Execution, test selection and artifact generation receive no permission to reuse the old executable.

```fish
cargo test --locked -p slime-cli --bin slime --test watch_repair
cargo build --locked --release -p slime-cli
node bench/v06/watch-repairs.mjs target/release/slime 1000 2
```

### Alternating comparison on the frozen trace

The [four pairs](mac-repairs-pairs.jsonl.gz) alternate the execution order of the previous and current compiler on the same M5 Max. The [unchanged driver](../../check-watch.mjs) includes writes and checks the returned JSON against an independent compiler process. The repair median uses the midpoint of the middle two observations. Four samples per compiler are insufficient for a tail latency claim.

| Complete save in ms | Before | After |
|---|---:|---:|
| Repair, pair 1 | 465.18 | 44.70 |
| Repair, pair 2 | 438.65 | 57.35 |
| Repair, pair 3 | 447.42 | 38.15 |
| Repair, pair 4 | 441.42 | 45.00 |
| **Repair median** | **444.42** | **44.85** |
| Comment p95, 108 saves | 40.86 | 41.04 |
| Private edit p95, 104 saves | 40.40 | 41.45 |

All four new repairs were incremental. The median improvement was 9.9× on this particular edit. Both ordinary save deadlines remain open. Private edit p95 after the write rose from 12.14 to 14.62 ms. The compiler grew by 109,424 bytes (0.42%). The run does not measure generated program size or peak memory.

```fish
node bench/v06/f100/signature/compare-scans.mjs bench/v06/f100/signature/mac-repairs-pairs.jsonl.gz
```

## Named arguments and type errors

The [latest results](#results-with-snapshot-retries) include retries when files change during validation. The interrupted migration and frozen trace below both use that build.

The [watcher](../../../../crates/slime-cli/src/watch_signature.rs) now distinguishes a call that still needs arguments from a call that supplies arguments of the wrong type. The [validator](../../../../crates/slime-cli/src/watch_repair.rs) checks each distinct added literal tuple against the actual parameter names and scalar types. It accepts reordered labels and partial additions. A type error must have a single primary label entirely inside the inserted arguments. Missing-argument diagnostics must match the checker's own constructor. The watcher relocates labels into the edited source, including earlier insertions, and emits diagnostics in checker order.

Calls before and after the definition in the same file use the source with the updated signature as their baseline. Undo restores the original verified source. When callers live in separate files, undoing the signature first checks the added arguments again without expected types. Qualified reverse-call names, ambiguous bindings, overlapping sites, arbitrary expressions and edits outside the verified ranges still require normal compilation.

For an edit inside an individual call, the watcher skips the extra batching delay. A bulk repair or undo can span several writes. When whole files change in one direction and some files remain to be updated, large workspaces wait up to 75 ms of quiet between writes. A 120 ms deadline bounds the wait across the batch. A save separated by a longer pause can produce a distinct generation. All inputs are checked again before publication.

### Interrupted migration on F100

The lexer reads from the beginning of a changed caller file through the final resolved closing parenthesis. This preserves the context of comments, strings and labels. The remaining suffix must still match byte for byte.

The same [driver](../../watch-repairs.mjs) ran three rounds each on the [previous](mac-typed-before.jsonl.gz) and [new](mac-typed-retry.jsonl.gz) compiler on the shared M5 Max. Both matched 570 diagnostics from fresh checks, including source locations and order, over 43 generations with 23 distinct inputs. Incremental replies increased from 21 to **42 of 42 edits**. The sum of the 42 save-to-reply intervals fell from **7,564.22 to 454.93 ms**. Startup and the independent checks are excluded from that sum. These runs were sequential and some new-compiler observations overlapped local tests. Each row gives the median of three observations in milliseconds.

| Edit | Before | After |
|---|---:|---:|
| Repair 18 files together | 43.77 | 21.21 |
| Undo the callers together | 19.45 | 17.97 |
| Repair one of two calls in a file | 61.66 | 7.60 |
| Pass a wrong type while other calls are incomplete | 252.55 | 7.61 |
| Fix that argument | 245.47 | 7.63 |
| Finish the other files | 442.45 | 19.53 |
| Pass a wrong type after all callers passed | 262.51 | 7.69 |
| Correct that error | 439.74 | 7.50 |
| Undo the signature before the callers | 216.04 | 7.27 |
| Restore the remaining callers | 441.46 | 18.22 |

The compiler grew from 26,352,688 to 26,376,208 bytes (0.09%). These results cover diagnostics only. Test execution, emitted program size and peak memory were outside this measurement.

### Why the watcher retries

The [first implementation](mac-typed-after.jsonl.gz) kept every edit incremental but scanned entire caller files. Its [paired trace](mac-typed-pairs.jsonl.gz) took a median of 50.07 ms for bulk repair. Restricting lexing to the prefix cut time on the [interrupted trace](mac-typed-prefix.jsonl.gz), but one of the [four paired repairs](mac-typed-prefix-pairs.jsonl.gz) triggered a full check and took 467.72 ms.

A file can be truncated when the watcher hashes it and complete when a worker reads it. The watcher now validates a whole batch before changing the source map. If validation fails, it compares another complete snapshot and tries again only for changed inputs within the batching deadline. A stable rejection requires full compilation. A [deterministic test](../../../../crates/slime-cli/src/watch_signature.rs) supplies an empty-file digest followed by a completed write and checks that a subsequent stable, unrelated edit is rejected.

### Named arguments on a small package

The [three-package driver](../../watch-named.mjs) uses three aliases, reordered arguments, UTF-8 source shifts, two parameter orders, one missing argument, type errors, corrections and undo. The [previous](mac-named-before.jsonl.gz) and [current](mac-named-retry.jsonl.gz) compiler agreed on 54 diagnostics and 20 distinct revisions. Incremental replies increased from 6 to all 28 edits.

The first measured watcher launch for each newly built binary was slow. The [initial](mac-named-after.jsonl.gz), [prefix](mac-named-prefix.jsonl.gz) and [current](mac-named-retry.jsonl.gz) builds took 427.39, 555.46 and 395.63 ms respectively. The previously used baseline took 5.77 ms. An independent cold-start study is still needed. These numbers cannot establish the cause. Repeats of the [initial](mac-named-repeat.jsonl.gz) and [prefix](mac-named-prefix-repeat.jsonl.gz) builds reached startup medians of 6.00 and 5.57 ms respectively.

In [four further pairs](mac-named-retry-repeat.jsonl.gz) alternating launch order, startup medians were 6.44 ms before and 6.81 ms after. Across 112 edits per compiler, median response changed from 5.17 to 5.08 ms and p95 from 7.16 to 5.24 ms. The total time across these edits increased from 515.26 to 564.05 ms. Some errors had previously been delivered in about 2 ms during full-check retries. Resident updates use the usual settle interval.

### Results with snapshot retries

The [paired results](mac-typed-retry-pairs.jsonl.gz) include writes, with the same four alternating pairs as the earlier frozen trace. Each of the four repairs on the new build stayed incremental. The four measurements demonstrate the result on these inputs and do not establish tail performance for arbitrary workspace saves.

| Save to diagnostics in ms | Before | After |
|---|---:|---:|
| Repair 18 files, median of four | 43.41 | 21.06 |
| Slowest repair observed | 53.36 | 21.77 |
| Comment p95, 108 edits | 40.27 | 41.21 |
| Private edit p95, 104 edits | 40.58 | 41.07 |

Both ordinary save deadlines remain open. Comment p95 after the write changed from 11.04 to 11.00 ms. Private edit p95 after the write increased from 13.13 to 14.88 ms. Linux qualification of these changes remains open.

```fish
cargo test --locked -p slime-cli --bin slime --test watch_repair
cargo build --locked -p slime-cli --release
node bench/v06/watch-named.mjs target/release/slime
node bench/v06/watch-repairs.mjs target/release/slime 1000 3
node bench/v06/f100/signature/compare-scans.mjs bench/v06/f100/signature/mac-typed-retry-pairs.jsonl.gz
```

## Editor saves on F100

The [20-round Mac trace](mac-editor-save.jsonl.gz) missed both [diagnostic deadlines](../../../../docs/v0.6-roadmap.md). All 80 changed saves woke the watcher by notification and stayed incremental. The [driver](../../editor-save.mjs) verified 81 generations including startup against fresh offline checks. The 20 identical saves produced no extra generations. A separate stale request returned HTTP 409 and left the source unchanged.

| Save | Samples | p50 ms | p95 ms | Maximum ms | p95 target |
|---|---:|---:|---:|---:|---:|
| Add or remove a comment | 40 | 34.69 | 53.37 | 55.13 | 20 ms |
| Change or restore a private integer | 40 | 53.61 | 80.25 | 96.06 | 30 ms |
| Identical content, HTTP only | 20 | 7.30 | 9.36 | 16.46 | — |

The timer starts before the editor HTTP request. For changed saves it stops once both the response and the separate CLI watch event have been decoded. Identical saves still flush and atomically replace the file. The driver waits only for the HTTP reply on those saves. Startup took 481.74 ms and is excluded. This was one fixed sequence on one ARM64 Mac. It does not measure browser rendering, test execution or Linux performance.

Each round changes the private integer immediately after the identical save, except for the first round's stale request and 500 ms wait. In a separate diagnostic probe, we timed the first `openSync` in the editor's `readSource` after an identical save. Across rounds 2–9 the median was 31.49 ms with the watcher and 16.62 ms without it. The latter run allowed 28 ms after changed saves. With no watcher and no added delay, the first open took a median of 18–32 ms across all five positions in the sequence. This points to the cost of reopening a recently replaced file on this host. The probes used instrumented scratch copies and are excluded from the table.

The trace header records SHA-256 of the exact executable (`target/lens006/slime`), [editor server](../../../../apps/slime_editor/server.mjs) and [driver](../../editor-save.mjs). The [fixture pins](../pins.json) cover [fixture.mjs](../fixture.mjs) and [trace.mjs](../trace.mjs). Each row's `source` hashes the sorted workspace path and content pairs serialized as JSON. Its `version` hashes the bytes of `carrier_1/src/lib.slime`. Both use SHA-256. The watcher's `observed` value is a separate BLAKE3 revision that includes absolute paths, so the driver compares repeat visits within the same workspace.

To repeat with a local build, run `node bench/v06/editor-save.mjs target/release/slime 1000 20` from the repository root.

### Saving and checking the active buffer

The [driver](../../editor-buffer.mjs) sends `/save`, waits for its response, then sends `/check` with the same text. Timing ends after decoding the second HTTP response. Startup runs from launching the editor service through opening the file and checking the first buffer. Both measurements exclude browser rendering and downstream workspace checks.

Each of 20 rounds saves a comment, saves the same bytes, changes and restores a private integer, introduces and repairs a type error, then restores the original text. The 140 timed pairs per run exclude startup. The driver compares all diagnostics and outline entries with a fresh editor session for each distinct revision. The valid revisions must have no diagnostics. The invalid one must identify exactly the four characters of `true` with E0301. The SHA-256 digests of submitted text, saved bytes and checked text must agree.

Both versions keep a language server running. The earlier version checked the owning package on each request. The resident version uses `slime/checkBuffer` and can reuse a previous [package check](../../../../crates/slime-pkg/src/compile/buffer.rs) after resolving current inputs. It reported reuse on 140 of 140 updates at each size, including all type errors and repairs. Each run's four fresh sessions and initial live check reported no reuse.

| macOS ARM64 | Routes | Startup (ms) | Save and check median (ms) | p95 (ms) | Maximum (ms) |
|---|---:|---:|---:|---:|---:|
| [Earlier](mac-editor-buffer-40.jsonl.gz) | 40 | 113.61 | 13.38 | 18.85 | 48.83 |
| [Resident](mac-editor-resident-40.jsonl.gz) | 40 | 80.64 | 13.49 | 25.71 | 44.42 |
| [Earlier](mac-editor-buffer-1000.jsonl.gz) | 1,000 | 167.50 | 60.65 | 89.21 | 103.68 |
| [Resident](mac-editor-resident-1000.jsonl.gz) | 1,000 | 99.56 | 37.99 | 71.03 | 94.53 |

At 1,000 routes the resident run recorded a lower overall p95. Comment saves went from 86.26 to 67.40 ms at p95 and private changes went from 89.47 to 91.40 ms. Both still missed their respective 20 and 30 ms targets. At 40 routes the overall p95 rose from 18.85 to 25.71 ms. These were separate runs on a shared Apple M5 Max. The heavy compiler build had finished before the resident runs, but Clippy, unrelated tests and endpoint protection were active. The comparison cannot isolate the effect of reuse.

The archives record the compiler, editor server, driver and fixture hashes. Compiler SHA-256 prefixes were `b53aca65` for the earlier runs and `cf2b581a` for the resident runs. To measure a local checkout, run the following from the repository root with Node 24 or later and LLVM with `wasm-ld`. The driver verifies the supplied binary matches the editor's `target/release/slime`.

```fish
cargo build --locked --release -p slime-cli
target/release/slime build apps/slime_editor/highlight.slime --release --lib --target web --out target/slime_editor
node --test apps/slime_editor/save.test.mjs apps/slime_editor/diagnostics.test.mjs
node bench/v06/editor-buffer.mjs target/release/slime 40 20
node bench/v06/editor-buffer.mjs target/release/slime 1000 20
```

### Loading the active overlay directly

The editor supplies the active file's text with each check. Earlier, the [package graph loader](../../../../crates/slime-pkg/src/graph.rs) reread the newly replaced file during the source snapshot and then replaced its text with the editor buffer. The [snapshot reader](../../../../crates/slime-pkg/src/hash.rs) now uses the submitted bytes for both the package digest and the parser. Each check still resolves a fresh graph, enumerates files and reads the other sources from disk.

The table preserves run order on the shared Apple M5 Max. Each row covers 20 rounds of the same sequential HTTP trace above. All times are milliseconds. Startup is separate from the 140 save and check pairs. The last two columns each cover 40 of those pairs.

| Run | Routes | Startup | Median | p95 | Maximum | Comment p95 | Private edit p95 |
|---|---:|---:|---:|---:|---:|---:|---:|
| [First](mac-editor-overlay-1000.jsonl.gz) | 1,000 | 108.70 | 14.00 | 17.03 | 19.46 | 16.98 | 16.78 |
| [First](mac-editor-overlay-40.jsonl.gz) | 40 | 385.18 | 15.61 | 58.03 | 384.01 | 58.03 | 51.23 |
| [Repeat](mac-editor-repeat-40.jsonl.gz) | 40 | 78.71 | 7.07 | 9.44 | 11.88 | 9.82 | 9.07 |
| [Repeat](mac-editor-repeat-1000.jsonl.gz) | 1,000 | 163.67 | 13.06 | 16.29 | 17.31 | 16.11 | 15.40 |

Both 1,000-route runs met the 20 ms comment and 30 ms private edit targets at p95. The first 40-route run missed both targets. An unrelated `rustc` process used about 1,289% CPU during that run and about 100% by the repeat. The repeat met both targets. Host load varied across these observations, so the timing differences cannot be attributed solely to the loader change.

All four runs used compiler SHA-256 `a489b749d940a80df29b29731810da1b9076e7d54dc2045ae1702cfa55291ce9`. The editor, driver and fixture hashes match the resident runs. Every timed update reported reuse, including all 80 type errors and 80 repairs. The 16 fresh checks and four initial live checks reported no reuse. Independent verification reproduced the source revisions, buffer digests, diagnostic and outline hashes, reuse counts and timing percentiles from the fixture and logs.

To repeat the run order after the build and tests above, run the following from the repository root.

```fish
for routes in 1000 40 40 1000
    node bench/v06/editor-buffer.mjs target/release/slime $routes 20
end
```

### Saving and checking in one request

All five runs used compiler `c311dfdf` after the package directory alias and diagnostic fixes. Each checked the 1,000-route fixture for 20 rounds. All 700 measured updates matched a fresh report, with 100 deliberate E0301 failures at the expected location. Each run verified the saved digest and 504 outline entries. Times are milliseconds in chronological order.

| Run | Startup | Median | p95 | Comment p95 | Private p95 | Worst |
|---|---:|---:|---:|---:|---:|---:|
| [final-1000](mac-save-final-1000.jsonl.gz) | 97.16 | 14.58 | 23.01 | 23.16 | 20.85 | 30.41 |
| [combined](mac-save-combined.jsonl.gz) | 105.82 | 12.77 | 15.63 | 15.50 | 16.64 | 17.54 |
| [sequential](mac-save-sequential.jsonl.gz) | 124.89 | 14.21 | 27.31 | 27.31 | 17.80 | 95.11 |
| [sequential2](mac-save-sequential2.jsonl.gz) | 416.84 | 17.80 | 58.87 | 59.43 | 68.87 | 188.41 |
| [combined2](mac-save-combined2.jsonl.gz) | 106.34 | 13.70 | 79.46 | 81.14 | 79.15 | 213.47 |

The first row records the two-request driver before the combined operation was introduced. The following four runs alternate the order of the same two modes. The combined request saves first, then checks the same in-memory text after the write has committed. The response distinguishes the saved disk version from the checked LF buffer digest. Upload and request count decrease, while the caller still waits for both operations. Only the sequential mode has separate HTTP timings for save and check.

A concurrent compiler reached about 1,515% CPU during the second sequential run. Load varied substantially. The first combined run cleared both p95 goals and the second missed both. These observations do not establish a reliable latency advantage or qualify the release. Repeat the four runs on isolated hosts.

```fish
node bench/v06/editor-buffer.mjs target/release/slime 1000 20 --combined
node bench/v06/editor-buffer.mjs target/release/slime 1000 20
node bench/v06/editor-buffer.mjs target/release/slime 1000 20
node bench/v06/editor-buffer.mjs target/release/slime 1000 20 --combined
```
