# Slime 0.0.8 · Linux fix list and release evidence

[Draft PR #4](https://github.com/robzilla1738/slime/pull/4) · [PR head f88c76d](https://github.com/robzilla1738/slime/commit/f88c76d73626eae541b02035bd25f92937e8e281) · [GitHub CI](https://github.com/robzilla1738/slime/actions/runs/52198726211) · [Hosted Linux campaign](https://github.com/robzilla1738/slime/actions/runs/52198721706)

**Release decision — hold.** The candidate targets Linux x86-64. The branch is open for review. No merge, release tag or publication has been performed.

[Current handoff and reproduction commands](README.md) · [Evidence index](evidence/README.md)

### Release candidate on `f88c76d`

The outstanding upgrade check needs the original `slime-0.0.7-linux-x86_64.tar.gz`, 12,029,151 bytes with SHA-256 `0f7a9723a92c5d08c81f4fe08df6d75f56cab3a5083db87dff5cf1cbb50c34e2`. The packaging audit records this locally produced artifact. No matching archive was present in the supplied files, GitHub releases or available Actions artifacts. The check rejected a rebuilt substitute.

### Latest editor corrections

The [hosted trace on 3f28d51](https://github.com/robzilla1738/slime/actions/runs/52180832671) returned correct verdicts but observed a cold compilation on one leaf edit. The compiler and service check passed separately on that revision with a verified receipt and 101,625 reconciled orders. Calibration rejected all 20 null and 20 delayed matrices.

A separate Linux diagnostic held an empty file open between truncation and the actual write on edit four in a 1,000-test suite. The earlier release build lost its resident program at 105 and 170 ms. In `d6fae6c` the test watcher waits for close on an active, empty leaf for at most one polling interval, including its initial settle delay. Ordinary writes retain the existing 75 ms close wait. Checks with an already closed source do not wait for this bound. The following observations are one diagnostic per pause and exclude startup.

| Pause | Before, ms | After, ms | After, tests executed | After, tests reused |
|---|---:|---:|---:|---:|
| 10 ms | 49.76 | 49.14 | 1 | 999 |
| 45 ms | 95.69 | 76.02 | 1 | 999 |
| 105 ms | 2,265.76 | 141.53 | 1 | 999 |
| 170 ms | 3,699.75 | 233.73 | 1 | 999 |

The [full local run on d6fae6c](evidence/d6fae6c/editor.json) passed its p95 limits. All 10,000 watch edits stayed incremental. Watch p95 was 47.69 ms and p99 was 101.01 ms. Seventeen edits took longer than 250 ms. The slowest took 460.85 ms at edit 1,657 with 380.74 ms spent in test execution. The watcher peaked at 236,824 KiB. Combined editor and watcher RSS rose 3.55%. Comment and leaf p95 measured 13.01 and 14.11 ms, with 50 and 33 outliers respectively. The [local review](evidence/d6fae6c/review.json) also verified growth and saturation at 0.7175 and 0.9821, Dispatch resources and the recording matrix. All eight strict comparisons missed in this run. It did not supply a full receipt or calibration.

The Mac writer timings on `bf6fef4` showed that requested 185 ms waits lasted 314 and 333 ms. Both exceeded the existing 250 ms quiet period. The timed Darwin fixture now yields to a monotonic deadline. This leaves the test delays and production batch limits unchanged. All 25 watcher unit tests, seven caller repair tests, five stdin integration tests and strict Clippy passed on Linux. `f88c76d` makes the existing 250 ms poll constant visible to macOS too.

### Complete local Linux review on `dd99826`

[The frozen review](evidence/dd99826/full-review.json) verified four areas successfully and failed recording. The [full compiler and service receipt](evidence/dd99826/receipt.json) was checked independently with SHA-256 `c1cb5eef0ef77722ed4ab203c6ec8a507f5fc86be820a3e1711a77db56de437f`. The 30-second workload reconciled 114,244 acknowledged orders, 3,436 overloads or aborts and zero unexpected results. During shutdown 71 acknowledgements matched 71 durable commits. All 102 test variants per service matched the expected outcomes, as did 34 cancellation groups and 816 proof responses.


The following results are specific to `dd99826`. The next commit, `bf6fef4`, changes only `crates/slime-cli/tests/watch_repair.rs`. Evidence stays attached to the commit on which it was collected. The original Linux 0.0.7 release archive remains unavailable. A rebuild does not meet the upgrade requirement.

The [Linux PR job](https://github.com/robzilla1738/slime/actions/runs/52186357023/job/161375516395) and Windows checks passed on `dd99826`. The [macOS test](https://github.com/robzilla1738/slime/actions/runs/52186357023/job/161375516712) returned a partial repair after four files for a whole-file save and two for a split save. The revised fixture prepares whole files before publication, writes split prefixes once and appends the remaining bytes after the same 185 ms hold. Linux retains both earlier open-descriptor schedules in an additional regression. The deadlines are unchanged. All seven tests and six extra repetitions of the three staggered tests passed against the release CLI on Linux.

The measured CLI SHA-256 was `011dfd611e950fc9d43a7435050013103deda48a534c3954494b0540b07b4a95`.

**Two of eight recording comparisons passed the strict limits.** The [paired matrix](evidence/dd99826/matrix.json) checked all 80 arms. A pass requires throughput lower bound ≥0.90 and p99 upper bound ≤1.00. The 1.10 column is conditional. Use full precision for decisions.

| Service | Clients | Median throughput | Throughput lower | Median p99 | p99 upper | Strict | At 1.10 |
|---|---:|---:|---:|---:|---:|---|---|
| Orders | 1 | 0.8032 | 0.7271 | 1.1353 | 1.4890 | Miss | Miss |
| Orders | 4 | 0.7259 | 0.6361 | 1.6090 | 3.0052 | Miss | Miss |
| Orders | 16 | 1.0629 | 0.9000 | 0.8732 | 1.2651 | Miss | Miss |
| Orders | 32 | 1.0968 | 0.9879 | 0.8575 | 0.9299 | Pass | Pass |
| Shop | 1 | 1.0069 | 0.5594 | 1.1656 | 2.1122 | Miss | Miss |
| Shop | 4 | 0.9348 | 0.8694 | 0.8791 | 2.3650 | Miss | Miss |
| Shop | 16 | 1.0963 | 0.9557 | 0.9684 | 1.0570 | Miss | Pass |
| Shop | 32 | 1.0325 | 1.0156 | 0.9600 | 0.9794 | Pass | Pass |

**Growth and recording saturation passed.** The [five-block comparison](evidence/dd99826/growth.json) measured 0.7127 for the ratio of final to initial 100-order median latency at 2,000 orders and 0.9493 for post-limit throughput relative to recording off. The independent policy verifier also passed.

**Sustained editing passed.** The [watch and save traces](evidence/dd99826/editor.json) cover 10,000 changed edits each. Every watch edit ran one test and reused 999. Watch p95 was 36.30 ms, p99 61.20 ms and maximum 158.78 ms. No watch edit exceeded 250 ms. At the slowest edit, 5,241, the write took 47.80 ms, settling 68.81 ms and execution 42.14 ms. These phases may overlap. Peak watcher RSS reached 236,356 KiB and late-window median RSS fell 0.08%. Comment and leaf save p95 measured 10.55 and 11.47 ms. There were 22 comment and 20 leaf outliers over the individual thresholds. The slowest save took 116.10 ms at generation 2,412. Recorded compiler phase times do not explain the entire delay. Combined RSS rose 4.04% with a peak of 323,164 KiB.

**Dispatch passed.** The [independently checked resource ledger](evidence/dd99826/dispatch.json) measured a 1,497,675-byte native package with SQLite, a 32,671-byte browser download and 4,837,376 bytes peak RSS across the process tree. All 100,003 point receipts matched. The optional 512 KiB native goal is still unmet.

**The control campaign failed.** The [raw evidence review](evidence/dd99826/calibrated.json) checked 3,208 arms. Both p99 rules rejected all 20 identical-program matrices and all 20 injected-delay matrices. Every row below includes 20 identical-program comparisons and 20 delayed comparisons. Misses use the alternative 1.10 p99 upper bound and 0.90 throughput lower bound. Median columns summarize the within-run medians.

| Null comparison | Clients | Speed misses | Tail misses | Both missed | Neither missed | Median speed | Median p99 | Delayed failures |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Orders | 1 | 7 | 18 | 7 | 2 | 1.012 | 0.971 | 20 |
| Orders | 4 | 13 | 17 | 12 | 2 | 1.004 | 0.929 | 20 |
| Orders | 16 | 10 | 16 | 9 | 3 | 1.026 | 0.961 | 20 |
| Orders | 32 | 8 | 14 | 8 | 6 | 1.016 | 1.009 | 19 |
| Shop | 1 | 18 | 19 | 17 | 0 | 1.021 | 0.916 | 20 |
| Shop | 4 | 19 | 19 | 19 | 1 | 0.972 | 1.007 | 20 |
| Shop | 16 | 7 | 15 | 7 | 5 | 0.999 | 0.979 | 20 |
| Shop | 32 | 3 | 16 | 3 | 4 | 0.992 | 1.000 | 19 |

**Why more samples alone are insufficient.** As a diagnostic, pooling all 100 paired observations for each service and client count in one campaign narrows the estimated median interval. Ranks 40 and 61 give a conservative 95% interval for an independent, continuous sample. All eight null comparisons fit the alternative limits on `dd99826`. Only five did on `3f28d51`. The shared runner may violate independence. The diagnostic calculation does not constitute 20 independent repetitions, and it changes no official result. A future measurement should isolate client and server scheduling and validate both controls on the target hardware.

### Earlier implementation checks

On `3f28d51`, the release workflow checks raw order growth and post-limit speed against the two actual Orders executables used in the eight-cell comparison. The verifier reproduced the prior pass on `5556ba0` and failure on `42fa51c`. It also rejects missing receipts, reused samples, impossible durations and inconsistent summaries. An incomplete control campaign blocks qualification. The watchdog records the first worker failure with its arm, phase, slot and request index. No retry or outlier removal is permitted.

The recorder now separates the buffer growth path, converts integers two digits at a time and uses bounded probes for previously approved labels. All 17 native test modes passed under address, leak and undefined-behavior sanitizers. On a pinned CPU, an isolated callback experiment with 20 rounds of 650 requests per variant measured median serializer time of 32.82 to 23.77 µs for Orders and 13.72 to 9.42 µs for Shop. Normalized event digests matched. This excludes SQLite, network traffic, allocator callbacks and flushing.

The Linux watcher on `dd99826` also handles a stale hint during an in-place save. A full scan checks changed paths for active writes, sharing a 75 ms bound. If the requested leaf finishes changing between hashing and patching, the watcher checks the graph once more before mutating any state. Two changed sources still require a full check. Strict Clippy, 25 watcher unit tests, 11 integration tests and the 40-route diagnostic trace passed locally.

### Control results on `3f28d51`

[The Linux PR job](https://github.com/robzilla1738/slime/actions/runs/52180837016/job/161357657074) passed all 22 core checks, Chrome, WebGL2, GTK, smoke qualification and packaging. Windows passed, while macOS was cancelled before testing.

[All 3,208 arms](evidence/3f28d51/calibrated.json) ran and the [independent review](evidence/3f28d51/review-controls.json) reproduced the calibration failure. Neither limit reached the minimum 19 of 20 identical-program passes. Both gave **0/20**, and both rejected all **20/20** deliberately delayed matrices. The conditional p99 allowance stays inactive. The table below counts failures at the proposed 1.10 p99 and unchanged 0.90 throughput bounds. Each row summarizes 20 comparisons per control. Median columns summarize the 20 within-run medians.

| Null comparison | Clients | Speed misses | Tail misses | Both missed | Neither missed | Median speed | Median p99 | Delayed failures |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Orders | 1 | 14 | 18 | 13 | 1 | 0.984 | 1.065 | 20 |
| Orders | 4 | 12 | 19 | 12 | 1 | 1.040 | 0.917 | 20 |
| Orders | 16 | 12 | 17 | 12 | 3 | 0.996 | 0.949 | 20 |
| Orders | 32 | 6 | 15 | 6 | 5 | 1.011 | 0.991 | 20 |
| Shop | 1 | 17 | 20 | 17 | 0 | 1.011 | 1.137 | 20 |
| Shop | 4 | 17 | 16 | 15 | 2 | 0.998 | 1.043 | 19 |
| Shop | 16 | 7 | 17 | 7 | 3 | 1.003 | 1.025 | 20 |
| Shop | 32 | 5 | 12 | 5 | 8 | 1.001 | 0.991 | 20 |

The 1-client Shop tail bound failed all 20 null comparisons. With five pairs, the 95% bootstrap interval for the median includes the fastest and slowest ratios. The minimum and maximum each occupy about 5.8% of bootstrap draws. A single slow pair can therefore fail a cell even when its median is close to 1.00. Keep the failed verdicts, preserve every request and repeat the controls on an isolated runner before considering any change in the decision rule.

The [earlier hosted campaign on 74c91d5](https://github.com/robzilla1738/slime/actions/runs/52176019130) passed the full compiler and service check, with receipt `b0817a9e98dc3a717e3203fda239db28b62ef94bca22dc98d809114c1bb05a9a`. It also passed growth and saturation (0.6583 and 0.9795). It failed all eight strict recording comparisons, and its 1.10 calibration matched the local 0/20 and 20/20 control counts. The sustained watch fell back to a full check during a single leaf edit, which the incremental assertion correctly rejected.

### Local Linux measurements on `3f28d51`

All measurements in this section used release compiler SHA-256 `8c3bef66678db3540bf9195e4e77e2ed3e386d43510fd7a44eefb5ceda8a56f8`. The [local review](evidence/3f28d51/review.json) rechecked the four available evidence sets. The earlier full receipt is ineligible for this revision.

**Recording still fails.** The [matrix](evidence/3f28d51/matrix.json) verified all 80 arms against archive contents, HTTP exchanges and final database state. Each cell used five paired trials of 1,000 timed requests per arm. No cell met both published bounds. Only Orders with 32 clients would clear a 1.10 tail allowance.

| Workload | Clients | Speed median | Speed lower bound | p99 median | p99 upper bound | Strict | At 1.10 |
|---|---:|---:|---:|---:|---:|---|---|
| Orders | 1 | 0.9430 | 0.6752 | 1.0658 | 2.3571 | Miss | Miss |
| Orders | 4 | 0.9565 | 0.6354 | 0.8517 | 2.8404 | Miss | Miss |
| Orders | 16 | 0.9122 | 0.8205 | 0.9477 | 3.3122 | Miss | Miss |
| Orders | 32 | 1.0367 | 0.9651 | 0.8498 | 1.0310 | Miss | Pass |
| Shop | 1 | 0.7881 | 0.5584 | 1.7014 | 1.9500 | Miss | Miss |
| Shop | 4 | 1.1164 | 0.7613 | 1.0518 | 1.3150 | Miss | Miss |
| Shop | 16 | 0.9437 | 0.8811 | 1.2829 | 1.4466 | Miss | Miss |
| Shop | 32 | 0.9382 | 0.9057 | 1.1002 | 1.1766 | Miss | Miss |

**Growth and saturation passed.** Across five alternating blocks of 2,000 orders per arm, the median latency ratio of the last 100 orders to the first 100 was 0.7308. Median post-limit throughput was 0.9433 of default, above the 0.90 minimum. All five full recordings issued one warning each and retained an incomplete prefix. The [audit](evidence/3f28d51/growth.json) checked the same Orders binaries used in the matrix.

**Editor passed locally.** [10,000 watch edits and 10,000 changed saves](evidence/3f28d51/editor.json) passed. Watch p95 was 33.16 ms, p99 57.79 ms and maximum 219.14 ms. No edits exceeded 250 ms. The slowest edit was 9,317 with 202.76 ms in test execution and 999 of 1,000 tests reused. Watcher RSS peaked at 236,244 KiB with −0.01% growth. For 5,000 comments and 5,000 leaf edits, p95 measured 10.60 and 11.09 ms. Respectively 26 and 17 saves exceeded their individual latency targets. The slowest save took 105.00 ms, with 94.30 ms in watcher refresh. Phase clocks overlap. Combined RSS grew 5.67% and peaked at 323,720 KiB. The harness rejected 29 altered reports or observations.

**Dispatch passed.** The [static Linux build](evidence/3f28d51/dispatch.json) produced exact receipts for 100,003 points, a 1,497,675-byte native download with SQLite, a 32,671-byte browser download and 4,640,768 bytes peak process-tree RSS. Native size still misses the optional 512 KiB target.

### Verified Linux results on earlier revisions

On `f982523d724ef603c23675c67b0847400ed9c010`, all **22 Linux CI gates passed** locally, and `bash bench/v008/qualify.sh full` passed. A separate receipt verification completed with the same digest. The clean, frozen checkout used a shared four-CPU Linux host. These checks qualify the compiler and services tested on that revision. The recorder and watcher changed afterward.

| Evidence | Result |
| --- | --- |
| Generated programs | 100,000 positive and 10,000 negative |
| Incremental editing | Ten seeds of 10,000 edits, with 10,001 comparisons per seed including the baseline |
| Backend comparisons | 2,228,482 UTF-8 observations, 4,020 mixed executions and 384 channel observations |
| Service variants | 102 each for Shop, Orders and Dispatch. Each produced 34 expected passes, 34 expected mismatches and 34 expected inconclusive verdicts |
| Shutdown during burst | 49 acknowledged, 49 committed, zero unacknowledged commits |
| 30-second load | 119,920 issued, 115,888 committed and verified, 4,032 overloads or aborts, zero unexpected outcomes. RSS grew 0.05% |
| Release CLI SHA-256 | `9dcab3e46437f8760c920e0d9d20f689fb10d1fdcc2409a83bb7a5b1c091827c` |
| Full receipt SHA-256 | `cbfeb6020935e51e88e0d879e4e6ef01d454f08f79b7d84119ef4b3f688880f4` |

The [local receipt](evidence/f982523/receipt.json), the archived compiler and the [second verification](evidence/f982523/receipt-verification.txt) belong to this revision only.

The [Linux job on 74c91d5](https://github.com/robzilla1738/slime/actions/runs/52176024285/job/161342261121) passed, including sandboxed Chrome, WebGL2, packaging, smoke qualification and GTK. Windows passed. The [macOS job](https://github.com/robzilla1738/slime/actions/runs/52176024285/job/161342261120) reported an error in two staggered caller repairs. The new code checks for a completed write at the deadline, keeps the original quiet periods and records unexpected events in test diagnostics. The new deadline regression, six repair tests and strict targeted Clippy passed locally.


The [PR](https://github.com/robzilla1738/slime/pull/4) includes all eight 3D city fixes and the WebAssembly help change. See [issue evidence](SLIME-0.0.8-ISSUE-VERIFICATION.md). A failed build keeps diagnostics on stderr, and MCP and CLI checks share suggestion generation. Linux and macOS reached the same mixed-edition comparison successfully after the correction. Both the original Dispatch browser check and new WebGL2 pixel check passed on hosted Linux.

The [candidate workflow](https://github.com/robzilla1738/slime/actions/runs/52169721333) on `4d72082` passed both 10,000-edit traces, Dispatch resources and the 2,000-order growth and saturation tests. Its pipeline fixture mixed the new whole-message events with the split cases. No receipt from that revision is being used to qualify the corrected revision.

On `f982523` the fast path has its own eight-event tape. The split fixture retained 191 cases and 1,146 events. Both reopened complete, and the split archive reconciled. The fault test uses the connection's real SQLite authorizer and avoids process-wide extension registration, which Apple SQLite rejected. The local native fault matrix and five crash-and-reopen controls passed.

The independent policy verifier accepted the corrected recordings. The Linux PR job on `f982523` passed the 22 core gates, Chrome, packaging, smoke qualification and deterministic WebAssembly build. The final GTK test required the accessibility bus to be installed. The only changes from `f982523` to `74c91d5` are the Linux CI setup and its reviewed checksum. The test still treats warnings as fatal. All eight checks of the CI audit passed locally.

### Prior hosted measurements on 4d72082

The 10,000-edit watch measured p99 **23.99 ms**, maximum **38.34 ms**, and zero edits above 250 ms. Peak memory was 238,724 KiB with 0.0034% growth. The save trace measured p99 9.52 ms for comment edits and 9.82 ms for leaf edits. Combined process RSS peaked at 348,488 KiB with 4.28% growth. No save exceeded either budget. The 30-second service test reconciled 130,802 orders, 878 overloads or aborts, and zero unexpected results.

One of eight recording cells passed the strict comparison. Only three met the proposed p99 allowance. Calibration timed out after three complete control pairs of matrices. These results are insufficient to approve the alternative allowance. The run separately found the split fixture issue documented above.

### What changed

1. **Row history** — SQLite records one baseline per eligible table and subsequent typed changes. The new reader understands both old snapshots and the new version. Replay applies changes on commit. A rollback does not update the baseline. External changes invalidate it. An unaccounted change produces an explicit gap. The Linux native path uses SQLite preupdate support. Unsupported databases and tables still pay for the full snapshot path. This includes tables without a usable rowid and tables whose column policy precludes a delta. See the [format, limits and test commands](https://github.com/robzilla1738/slime/blob/591d238/docs/v0.0.8-recording.md).
2. **A full recording** — Keep a contiguous prefix, warn once with the configured limit and remediation, and stop encoding discarded database, heap and HTTP payloads. Continue to count lost events, including fragmented and pipelined HTTP exchanges. Dropped byte counts for skipped payloads include only the known frame overhead. Incomplete captures stay inconclusive.
3. **Speed checks** — Both services time 1,000 requests per arm at 1, 4, 16 and 32 clients. W5 has 32 warmups. Shop has ten seed purchases and 100 warmups. Each cell uses five alternating pairs. Check the lower 95% bound for throughput against 0.90 and the upper p99 latency ratio bound against 1.00. Preserve the strict result in every report. Accept 1.10 only if at least 19 of 20 identical-binary matrices pass and all 20 delayed matrices fail. The delay holds each client slot for a requested one fifth of the pilot mean latency. The harness records the actual wait, which can overshoot. This is a sensitivity check on the driver. It cannot prove an exact 20% slowdown inside the server.
4. **Access** — The help and tutorial cover `--grant-fs`, `--grant-fs-ro`, `--grant-net`, `--grant-db` and `--io-mode`. The examples distinguish CLI grants from the environment used by a compiled program. A test compares accepted flags with help. Refusals include grant guidance.
5. **Errors** — Printing file, network and database errors reports their provider error names on VM, JIT and native builds. Unsupported types produce compile-time diagnostic `E0302`. The formatting fallback no longer disguises unsupported values.
6. **Documentation and API coverage** — The README points to 0.0.8. The [contract test](https://github.com/robzilla1738/slime/blob/591d238/crates/slime-cli/tests/contracts_v007_sync.rs) exercises 49 file, TCP and database operations on the three backends, including the 44 previously marked planned. The API reference is regenerated from the contract. Development runs checked the generated file, 11 tutorial examples and 70 specification examples.
7. **Qualification** — The [roadmap](https://github.com/robzilla1738/slime/blob/591d238/docs/v0.0.8-roadmap.md) scopes the candidate to Linux x86-64. The draft starts the pull request workflow. A browser step runs the incident demo directly from a file under sandboxed Chrome.

### Correctness evidence and limits

- Compared the old and new readers on 49 older native captures. The readers agreed on every open and rewind verdict, including incomplete and inconclusive outcomes. The new reader reflects the complete committed image instead of treating each row as another write. This corrects synthetic row versions on 12 captures and restores the recorded row ordering in one more. The 36 remaining rewind reports matched exactly.
- The three-service table test checks nine committed transitions using SQLite as an independent reference and the CLI rewind path. Separate cases cover rollback, savepoints, failed statements, replaced primary keys, external writes, a dropped table and damaged input. A schema-only create followed by commit or rollback exposed a false external-write gap in an earlier build. The fix and its regression checks are in `62510b7` and `e367936`.
- A separate interrupted attempt on `1b284c1` exposed an editor race when a file and its manifest changed in two filesystem operations. A forced 9 ms delay reproduced the missing entry. The fix waits for a stable package graph across a 50 ms interval when paths or manifests change. Ordinary source changes retain the 1 ms interval. Tests cover both publication orders and sustained deletion. All 11 source watcher unit tests, five integration tests and five forced-delay repetitions passed. For larger gaps clients needing atomic multi-file boundaries should use the explicit check protocol.
- The original Linux 0.0.7 release archive was absent from the available files, releases and Actions artifacts. A checksum-verified 0.0.6 baseline is present. Strict upgrade validation stopped before installation. The outstanding input is `slime-0.0.7-linux-x86_64.tar.gz` (12,029,151 bytes, SHA-256 `0f7a9723a92c5d08c81f4fe08df6d75f56cab3a5083db87dff5cf1cbb50c34e2`). Rebuilding 0.0.7 cannot establish the upgrade result.
- Local managed Chromium rejected file navigation with `ERR_BLOCKED_BY_ADMINISTRATOR`. Connected actions passed. A separate offline loopback control matched CPU and worker winner 16468, all five incident steps, keyboard operation and downloaded case bytes. The [Linux runner on e7dace8](https://github.com/robzilla1738/slime/actions/runs/52153963934/job/161271298937) then passed the real file-origin step in Google Chrome 158.0.8127.88. Its next step caught a stale expected test count in preview verification.

- The isolated Linux preview produced a 13,250,524-byte archive, below 15 MiB. The installed package, particle and Dispatch tests passed, along with all four audio tests. The preview verifier passed four historical reports and rejected a missing test, a duplicate, a substituted name and a wrong result count. The Wasm dependency lockfile now includes the GPU dependency and passes a locked wasm32 build check.
- The cancellation verifier now reconstructs all committed changes before filtering by request. The retained contention history passed. A focused rotation verified 24 proof responses and rejected 11 rehashed mutations.

- Independent review reproduced five more failure modes. A BLOB key could become stale when the second physical row became the first change. The highest connection handle could override a newer commit. Full images could leave deleted rows visible. A cancellation could report a spurious open transaction. A final untracked write or drop could go undetected until another transaction began. Tests cover each case. All 55 replay tests passed in isolation, including the eight new table-history tests.
- On `d809ae7`, successful savepoint releases in a multi-client Orders batch forced full copies and dropped 6,227 events in the 16-client run. After the correction the same 1,032 requests were fully captured at 16 clients (6,583,792 bytes, 202 batches) and 32 clients (6,290,138 bytes, 146 batches). These are correctness checks with fault hooks enabled, outside the timing runs.
- The Linux workflow passed sandboxed Chrome again on `d809ae7` and caught an outdated Lens inventory check. The updated verifier checks the live inventory and both archived inventories, including the exact changes in target declarations and toolchain version.

- [Issue #5](SLIME-0.0.8-ISSUE-VERIFICATION.md#3d-city-findings-in-issue-5) added compiler, WebAssembly and browser fixes. The recorder now borrows whole HTTP messages during the callback. It retains buffers for fragments and pipelining. Sixteen native sanitizer cases passed with leak detection. The tests compare redacted payloads, heap data, order, allocation behavior and both sides of the size limit.

### Earlier measurements on 591d238

The earlier candidate was built on a shared Linux x86-64 machine with a four-CPU quota. Release CLI SHA-256 `ab7466f40df90fcf14342f1a586fdf022be6a464b7f6d47dac49f3e5aeb049ec`. Measurements from superseded attempts are kept separate.

At 2,000 orders with recording on, the median ratio of the last to first 100 requests was 0.8111. After the test recording filled, median throughput was 1.0753 times the default. These clear both 10% limits. Only Orders with 16 clients cleared both strict bounds in the eight-cell comparison. The same seven cells missed with a 1.10 p99 allowance. These observations precede the whole-message change.

### Integration corrections

The hosted Linux job on `42fa51c` found that structured diagnostics from a failed `build --json` appeared on stdout. Restored the original stderr channel and kept the JSON payload. The existing Rust package reuse test, numeric, WebGL2 and diagnostic suites and strict workspace Clippy passed again. A cloud restart interrupted a separate earlier attempt before timed requests began. No evidence was combined across runs.

### Frozen measurements on 5556ba0

The local and GitHub revision is `5556ba0e6f5cfc75f38f8b390b9eea9421b220de`, tree `b6855e671c54f47b3360d6c36795b21f6b75e155`.

Release CLI SHA-256 `fd5f7dcd53b8ae1da2f786365bcdd44d4c0dc52249d6d84260dde57b089a1b53`.

**Dispatch resources passed.** The static PIE with SQLite passed independent verification over 100,003 points with exact receipts. Native download 1,497,675 bytes, browser 32,671 bytes, peak process-tree RSS 4,825,088 bytes. CPU measured 0% during the one-second idle interval. The native download misses the optional 512 KiB target.

**Recording comparison failed.** All 80 measurements passed archive and workload checks. Ratios compare recorded with default, and bounds come from the paired 95% intervals. Speed needs a lower bound of at least 0.90 and p99 needs an upper bound at most 1.00. The last column shows the conditional p99 allowance. Verdicts use unrounded values.

| Workload | Clients | Speed median | Speed lower bound | p99 median | p99 upper bound | Strict | At 1.10 |
|---|---:|---:|---:|---:|---:|---|---|
| Orders | 1 | 0.8079 | 0.7258 | 1.1564 | 2.3683 | Miss | Miss |
| Orders | 4 | 0.8365 | 0.6637 | 1.1484 | 4.4065 | Miss | Miss |
| Orders | 16 | 0.9576 | 0.8191 | 0.7730 | 1.0787 | Miss | Miss |
| Orders | 32 | 0.9860 | 0.8504 | 0.8173 | 1.0680 | Miss | Miss |
| Shop | 1 | 0.8805 | 0.8036 | 1.1070 | 1.3169 | Miss | Miss |
| Shop | 4 | 1.0427 | 0.6438 | 0.6630 | 1.0893 | Miss | Miss |
| Shop | 16 | 1.0419 | 0.9960 | 0.9399 | 1.2660 | Miss | Miss |
| Shop | 32 | 1.0084 | 0.9567 | 0.9710 | 1.0574 | Miss | Pass |

Only Shop with 32 clients clears the alternative allowance. The allowance requires a successful control campaign. No rows were discarded. Raw data stayed on the measurement host.

**Database growth and recording saturation passed on this revision.** Five alternating blocks compared 2,000 orders each with recording off, with a 48 MiB recording and with the 64 KiB saturation test. The median of the five final-to-initial 100-order latency ratios was 0.7758. The separate medians of those windows were 1.127 ms and 0.855 ms in chronological order. After saturation the median throughput ratio was 1.0022 across the remaining 1,900 orders. One of five pairs was below 0.90. The earlier `42fa51c` run had a median of 0.8479, so the result is sensitive to host conditions. The published median rule is unchanged.
