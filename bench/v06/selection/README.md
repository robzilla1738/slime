# Comparing a running test session to fresh execution

Build the release CLI, then run the scripts from the repository root. The three modes run the same edits. Only the first mode can skip an execution.

```fish
cargo build --locked --release -p slime-cli
node bench/v06/selection/run.mjs target/release/slime 25 0 --reuse
node bench/v06/selection/run.mjs target/release/slime 25 0 --plan
node bench/v06/selection/run.mjs target/release/slime 25 0 --all
node bench/v06/selection/asset-watch.mjs target/release/slime
```

In the first edit, a dependency changes a function from returning 1 to returning 2. The consumer calls that function and independently embeds its source as data. The earlier compiler (`175448c8`) failed the bill test but reused the previous success of the embedded byte assertion. A fresh run failed both. A source-only patch is now allowed only when the path has no other input role. The repair must update both consumers and preserve reuse of all six independent passes.

## Full run

```fish
mkdir -p target/selection
for seed in 0 100 200 300
    node bench/v06/selection/run.mjs target/release/slime 2500 $seed > target/selection/$seed.jsonl
    or break
end
node bench/v06/selection/report.mjs target/selection/{0,100,200,300}.jsonl
```

Each of the four isolated sessions starts with a baseline. Each subsequent revision changes one file. A separate directory receives identical edits and a **fresh CLI process** runs every discovered test with `--fresh --all` before the watched process sees that edit. The driver compares the ordered names, verdicts, errors and source locations, or the full diagnostics on invalid revisions. Independently specified failure lists catch errors common to both paths. Failed cases cannot be reported as reusable. Repairs intentionally revisit old contents. The harness checks revision stability on revisits and uniqueness on different valid inputs within each session.

The [fixture](edits.mjs) varies the input, price, expected totals and order of independent faults. Each cycle includes dual-use source, asset change during an existing failure, a private function, location drift, trait and generic dispatch, reflection, table callback and callee, enum exhaustiveness, signature break and repair in both directions, dependency rerouting at the same version, test addition, rename, removal and an empty suite. It does not model arbitrary edit distributions.

The [Mac run](apple-summary.json) used four concurrent sessions. The 10,000 transitions plus four baselines contained 8,001 distinct sets of input bytes. All 1,200 invalid revisions matched diagnostics. Of the successful compilations, 5,600 revisions contained 6,800 failing assertions. The runner executed 15,762 tests and reused 52,270. All outcomes matched. Only 400 transitions patched a function in place. Test-result reuse also works after recompilation. These counts describe the fixture. They do not estimate time saved or prove that every executed test was necessary.

Validate the original [first](apple-0.jsonl.gz), [second](apple-100.jsonl.gz), [third](apple-200.jsonl.gz) and [fourth](apple-300.jsonl.gz) logs with the following command. The verifier checks complete ordered coverage, input and script hashes, expected diagnostic codes, population sizes, failure counts, verdict consistency on revisits and per-session accounting. The live driver performs the full cold comparison. The logs retain digests of those observations.

```fish
node bench/v06/selection/report.mjs bench/v06/selection/apple-{0,100,200,300}.jsonl.gz
```

The full run used the compiler identified in the logs, before the shared live asset watcher. The [native customer campaign](native-campaign/README.md) separately checks linked consumers and interrupted library installation. Schedule-dependent tests and changes to launch options require separate campaigns. Keep selection opt-in.

## Cross-host checks

The [integrated Mac run](mac-integrated.json) and [integrated Linux run](linux-integrated.json) produced the same ordered verdict and diagnostic digest. The Linux run executed 971 extra tests on 155 revisions. In an instrumented repeat the affected tests reported missing verdicts. Most differences followed a compiler error. During recovery the watcher had bypassed the ordinary wait for file writes to settle. A transient empty source could evict all saved results even if the watcher discarded its output.

Recovery now uses the normal settling interval. The watcher checks the inputs before running a newly compiled suite and again after execution. An empty suite evicts prior verdicts only when published. A nonempty suite still invalidates its slot before execution so an interrupted runner cannot restore an earlier pass. The verifier checks every transition from a published empty suite to a new order for zero reuse.

Manual CI dispatch runs the full campaign on Linux and macOS. Each host retains four logs and a report. CI compares the digest of all ordered input and outcome hashes, including revisits and failures. Counts of tests rerun after legitimate eviction can differ. Each host independently checks every observation against fresh execution.

The [Mac recovery run](mac-recovery.json) and [Linux recovery run](linux-recovery.json) matched on all 10,004 observation rows. Each executed 15,762 tests and reused 52,270 passes. The digest of inputs and observed outcomes also matched both earlier runs. These are independent trial results. Timing, concurrent writes and cache eviction can change future execution counts.

```fish
for host in mac linux
    for build in integrated recovery
        node bench/v06/selection/report.mjs bench/v06/selection/$host-$build-{0,100,200,300}.jsonl.gz
    end
end
```

## Interrupted verdict writers

Run `python3 -B bench/v06/selection/interrupted.py target/release/slime` on macOS or Linux. The test uses a new temporary workspace and a private cache. It only sends signals to the Slime child it launched.

1. Populate a two-test slot and prove that the same revision reuses both passes.
2. Start a changed revision. Observe the slot become empty, suspend the writer and verify its exclusive lock with a separate file descriptor.
3. Restore the original bytes, launch two readers and kill the suspended writer. Even though the old passes would match the restored revision, exactly one reader must execute both tests. The other must reuse the newly published results. Both verdict lists must match full execution.
4. Truncate the last byte of the populated slot. After changing a function, both tests must execute and the resulting failure must match an independent fresh run. Repair must rerun the failed test.

Both hosts passed on December 26, 2026. This exercises an interrupted live process and a separate torn record. It cannot simulate power loss, filesystem durability guarantees or distributed cache behavior.

## Relinked Shop and Importer customers

Run `node bench/v06/selection/linked.mjs target/release/slime`. It checks source, manifest and probe hashes against the [pinned campaign](../ci/apple-m5-max-shop.jsonl). Only temporary copies receive the edits. Each customer keeps one test watcher and one compiled C object through its baseline, ten faults and ten repairs. On every revision the driver does four checks.

1. Read the next generation and compare the input digest with the baseline on every repair.
2. Run a fresh, unfiltered VM suite in a new directory and compare all ordered verdicts, errors, property case counts, counterexamples and replay tokens.
3. Rebuild the Slime static library in the existing output directory. Verify every file against its receipt and require an unchanged generated header before linking the original C object to the new library.
4. Build the library and compile the C customer again in the fresh directory. Both executables must return the exact exit code specified by the independent probe. A repair must return zero.

The [Mac](mac-linked.jsonl) and [Linux](linux-linked.jsonl) runs on December 26, 2026 produced identical observations after the environment header. Each checked **315 VM verdicts and 84 native executions**. Both paths detected all 20 faults. Every repair passed. The watcher reused 28 of 315 results, so the coverage says more about correctness than about speed. This exercises the 20 known dependency faults, with stable C headers. It does not establish reuse safety when an ABI or toolchain changes.

Manually dispatched CI runs retain both logs beside the mixed-edit reports and compare every result row across operating systems. The comparison also checks that the compiler digest matches the compiler used to build the application manifest. Neither job skips a customer based on predicted impact.

## Interrupted native library builds

Run `python3 -B bench/v06/selection/native-publication.py target/release/slime`. The script builds an exported float function that needs two math objects, then replaces it with integer addition under the same symbol. A C11 client binds the function to a typed pointer with warnings treated as errors and executes it. The archive must contain exactly the expected objects. The script also checks removal of the last export, preservation of an application-written header, package interface emission, an unwritable lockfile and two concurrent writers.

The failure tests put partial data in the real output path supplied to Clang or the archiver. One test kills the compiler while the archiver is paused, runs the next build and lets the old archiver attempt a late write. A separate test reconstructs all eight states from a full journal through receipt installation, using actual compiler outputs. The following compile fails deliberately so it cannot mask a recovery error. A truncated archive in the journal must stop recovery before any public path changes.

| Host | Math archive | Rebuilt integer archive | Journal states recovered |
|---|---:|---:|---:|
| [Apple silicon](mac-publication.json) | 70,480 B | 672 B | 8/8 |
| [Linux x86-64](linux-publication.json) | 110,552 B | 976 B | 8/8 |

The earlier Mac compiler left both math members in the 70,384 B integer archive after the edit. This measures static archive contents only. Linkers may already drop unused members.

The [Mac](mac-publication.jsonl) and [Linux](linux-publication.jsonl) client runs checked receipts throughout the Shop and Importer sequence. All rows after the environment header matched the earlier logs byte for byte.

### Reading a build during a rebuild

For `--target c`, `--target rust` or `--target native --lib`, read `<stem>.slime-native.json` once. Require schema version 1 and unique expected names. Copy the listed files into a private directory, verify byte counts and SHA-256 digests of those copies, then compile and link from the copies. Retry from a new receipt if a file is missing or differs. Do not reuse a C object across an ABI change. A receipt identifies file contents. It does not certify that a size budget passed or authenticate the producer.

Native library writers sharing one output directory serialize on `.slime-native/writer.lock`. A staged archive starts empty. A rename to `.slime-native/pending` commits the complete set for installation. The writer withdraws the old receipt and link inputs before replacing the header, and installs the receipt last. A process killed during installation can leave files absent until the next library build reaches the output directory. That writer verifies every digest and finishes the interrupted installation first. A reader opening multiple flat paths independently has no snapshot guarantee. Package lockfiles are replaced separately, before the journal commit. A valid build that exceeds a size budget remains inspectable and returns failure. These tests cover process interruption on local filesystems. Power loss, distributed writers and final executable publication remain open.

## CPU probe and short rebuilds

Run `python3 -B bench/v06/selection/cpu-probe.py OLD_SLIME NEW_SLIME` with the two candidate binaries. The driver counts Clang target probes outside the timed region, then checks exact equality of header, LLVM IR, object and reported CPU, features and optimization. The emitter now returns the resolved target it used. That removes the CLI's second generic native probe. The first module supplies the CPU in multi-slice build reports.

After two warmups per binary, the script times 30 pairs of fresh CLI processes rebuilding a one-function release C library in separate, reused output directories. It balances order with a fixed seed and uses the real tools without wrappers during timing. Each row below uses a different baseline. The change column is the median of the paired differences.

| Host | Baseline | Before | After | Change | Faster pairs |
|---|---|---:|---:|---:|---:|
| [Mac](mac-probe.json) | Before staged publication | 129.35 ms | 99.90 ms | −29.56 ms | 30/30 |
| [Linux](linux-probe.json) | Staged publication, duplicate probe | 107.37 ms | 84.93 ms | −21.82 ms | 29/30 |

The first exploratory Mac sample had measured a 5.5 ms median paired increase with staging alone. Both final binaries invoke one target probe instead of two and passed the full publication script again on [Mac](mac-probe-publication.json) and [Linux](linux-probe-publication.json). The timings overlapped other tests. They measure a tiny rebuild, with no inference about large programs, a p95 deadline or Rust and Blood. The earlier linked-client and W7 rows are from the staging checkpoint.

## Native library reuse

The [mixed native campaign](native-campaign/README.md) compares four compiler builds across the same 10,000 edits, including 2,000 interrupted installations per run.

`slime build --reuse` is opt-in for `--lib --target native`, `--target c` and `--target rust`. With `--json`, inspect `native_reuse` for `miss`, `hit` or `bypass`. The ordinary command always does a fresh backend build. An opt-in build keeps one private record per library under `.slime-native` in the output directory. A hit requires the complete published set to be present. There is no separate copy of the binary in the record.

- Slime still resolves dependencies, checks the requested lock policy, runs semantic checks and lowers to MIR. It regenerates requested interfaces, shaders and the public header privately. Both reuse paths bind generated files, adapter source, compiler executable, backend options, working directory, environment and resolved Clang and archiver binaries. The first compares the typed MIR including embedded bytes and floating-point bit patterns. It excludes lowering durations.
- On a `native_reuse_basis: mir` hit, the driver skips LLVM emission and reports zero emission time. If MIR changes, Slime emits LLVM and checks the complete final IR, including any linked C adapter. A `native_reuse_basis: llvm` hit still runs the CPU probe and any adapter preparation. It skips object compilation and archiving, keeps fresh emission costs and records the new MIR for the next exact hit.
- A single seal covers both fingerprints, the receipt, CPU and specialization metadata. Slime verifies file lengths and SHA-256 digests under the writer lock and reads the actual object for size reporting. Damaged outputs or records force a rebuild. A hit leaves the public files untouched. Apple ar now receives `ZERO_AR_DATE=1` and Linux ar uses deterministic mode, so archive member timestamps, user and group IDs do not change the receipt between equivalent builds.
- Slime writes the private record after committing the publication journal and before installing its first member. A retry first verifies and completes any pending publication. Reuse still depends on the current program, lock policy, verified artifacts and current budgets. A failure before saving the record can cost another compile.
- Use this for a trusted output directory with a stable installed toolchain. Implicit SDK headers, dynamic libraries, system configuration and tools hidden behind wrappers are outside the automatic key. Set a new `SLIME_TOOLCHAIN_ID` when changing those inputs, or use a fresh output directory. Debug, host-native CPU tuning, non-Unix targets and explicit C include environment overlays bypass reuse. A tool that cannot be fingerprinted also forces a fresh build. This is local validation, with no authentication of untrusted producers.
- To try both library reuse and the independent C++ object cache, run `env SLIME=target/release/slime SLIME_NATIVE_REUSE=1 SLIME_HOST_OBJECTS=1 bash tools/build_importer.sh --test` twice. Lens uses the same variables with `bash tools/build_lens_native.sh --cli-only`. The object-only mode always relinks. [Final link reuse](../w7/README.md#unchanged-native-applications) has its own switch.

Run `python3 -B bench/v06/selection/native-reuse.py target/release/slime`. The [paired Mac timing run](native-campaign/README.md#overlapping-tool-verification) measured the cost of verification on both hits and misses. The earlier [Mac](mac-native-reuse.json) and [Linux](linux-native-reuse.json) runs passed 34 checks each before LLVM reuse was added. Tool wrappers counted no Clang, archiver or monitored linker invocations on hits. A tighter byte limit still failed. Same-length embedded edits with restored timestamps, dependency changes, in-place tool replacement, CPU tier changes, missing outputs, damaged records and corrupt shader bytes forced misses. Two concurrent builders observing a new dependency produced one miss and one hit. The [Mac](mac-reuse-publication.json) and [Linux](linux-reuse-publication.json) publication tests also passed on these binaries. Hosted CI execution remains unverified.

### Rebuilding a generated Rust crate

Build into a dedicated directory. Slime owns the generated `Cargo.toml`, `build.rs` and `src/lib.rs`. The compiler checks their ownership before replacing them. Keep hand-written code in a separate crate. When migrating an older generated crate with edited files, choose a new destination. Use a separate output directory for C builds of the same library.

```fish
slime build examples/cartridge_demo --target rust --lib --release --offline --reuse --json -o target/demo-rust
```

Point a Cargo dependency named `cartridge_demo` at that directory. Run Cargo after a successful Slime build. The generated build script watches the archive. Slime preserves unchanged wrapper files, and an exact rebuild keeps the entire published set in place after checking its bytes. It still runs the backend when `--reuse` is absent. In a shared build directory, use the [snapshot procedure](#reading-a-build-during-a-rebuild) and include the nested `src/lib.rs` entry before running Cargo. A concurrent Cargo reader does not take Slime's writer lock.

Native library JSON includes `c_header_sha256` when Slime emits the C header. It hashes every byte of that file. Treat a change as a reason to rebuild clients. A matching digest alone cannot establish binary compatibility across target triples, compilers, flags, or external dependencies. Always link the archive from the same verified receipt. For Rust, include the generated wrapper, manifest and build script in the dependency check too. See [independent C and Rust callers](native-campaign/README.md#changing-public-layouts).

## Interrupted native executables

```fish
python3 -B bench/v06/selection/native-executable.py target/release/slime
python3 -B bench/v06/selection/target-switch.py target/release/slime
```

Native executables now share the native output writer lock. Each invocation links, strips and measures inside a unique private directory. It checks destination types and installs requested auxiliary outputs before replacing the executable in one same-filesystem rename. Compiler-generated debug frames name the published shim. On macOS the relocation records in the dSYM also name the published binary. Rebuilding updates generated files inside an existing dSYM without discarding unrelated files.

The [interruption test](native-executable.py) starts at 17. A wrapper invokes the real Clang driver for revision 29, writes a partial result, then fails. It repeats the build and holds the partial output open while the compiler is killed. Both times the public program must still print 17 and all previous output bytes and timestamps must match. A recovery build publishes 41 before the orphan finishes writing 29 through the old file descriptor. The test requires 41 again, unchanged output bytes and timestamps, and no abandoned staging directory. It checks debug lines, byte accounting and public artifact paths. Both [Mac](mac-native-executable.json) and [Linux](linux-native-executable.json) passed in release and release with debug symbols.

The executable is the atomic publication boundary. A process killed during the final sequence of renames can temporarily leave newer sidecars next to an older executable. The [recovery test](#binary-publication-recovery) covers this interval. The test interrupts external compilation before those renames. It does not cover power loss or simultaneous builds by other targets writing shared auxiliary paths. Size limits still report failures on completed builds. Check the command status before using a result.

## Switching build targets

The [switch test](target-switch.py) runs 14 builds per host in one output directory. A separately compiled C program checks the static archive, Node executes the Wasm export, and the native executable prints the Slime return value. Replacing the shared LLVM file via a WebAssembly or executable build must invalidate a library hit. The next library build must restore its IR. The test changes 19 to 43 with the same source length and timestamp, switches between the C and native targets, and checks that previously built standalone binaries survive the other builds.

[Mac](mac-target-switch.json) and [Linux](linux-target-switch.json) agreed on all 14 outcomes and both Wasm hashes. CI compares the results across hosts and checks each compiler against its showcase build. This test covers sequential switches. The [concurrent test](#concurrent-targets) checks the publication boundary separately.

## Concurrent targets

Run `python3 -B bench/v06/selection/parallel-targets.py target/release/slime` on macOS or Linux with Node, Clang and LLD. The [test](parallel-targets.py) builds controls in separate directories. Each revision exports its own function so the JS wrappers and type declarations can differ along with the code.

* Pause both external tools after a real link with a partial output still open. Require unchanged public bytes while both are paused. Release native first, then repeat with web first. Check each publication against every file from the corresponding control. Execute the program and Wasm module.
* Hold the output writer lock independently. Two web builds must both finish their private files while the previous version remains public. Release the lock and require exactly one complete winning revision. Either order is valid.
* Order two web writers explicitly. Then kill one compiler during another pair of links and recover before allowing the orphan to finish writing. Check the child's own completion marker before comparing bytes and executing the result again.

The saved pre-change compilers from the [executable test](#interrupted-native-executables) failed the first visibility check on both hosts. The [Mac](mac-parallel-targets.json) and [Linux](linux-parallel-targets.json) candidates passed all five races. The event list records the seven ordered successful publications. The unordered pair is checked separately.

The compiler stages web modules, worklets and native executables under the output directory. Each live build locks its own ownership marker. A publisher skips live stages and can reclaim those abandoned by killed compilers. The shared `.slime-native/writer.lock` covers recovery and publication. A native library build also holds it while looking up a previous result and compiling. Output directories now contain this private metadata even for web builds. Deploy the listed application assets only.

The last publisher owns shared names such as `engine.ll`. Use separate directories to retain both versions. The binary is replaced last, with one rename. Readers that need several files from the same revision must coordinate with the writer lock. After a kill between auxiliary renames, check for `.slime-native/binary-pending` under the lock and require compiler recovery before reading a set. Separate output trees do not coordinate edits to a common package lockfile.

## Binary publication recovery

A build with sidecars records a SHA-256 digest and permission bits for both the existing destination and its replacement. The compiler stores staged files in numbered slots and seals the ordered plan with a checksum. Under the writer lock it renames the prepared directory to `.slime-native/binary-pending`. This commits the decision to finish publication. Renames then install auxiliary files first and the executable or Wasm module last. A single executable without auxiliary files retains its one-rename path.

The next native library, native executable, web or web-worklet publisher checks the journal before changing the public tree. A missing slot must belong to an already installed prefix and its destination must match. Remaining slots and their previous destinations must also match. Only then does recovery resume. A mismatched file, changed mode, unexpected slot or invalid record stops publication. The C++ host driver refuses to link while a journal is pending.

If a command fails during publication, retry a build into the same directory after restoring write access. If the journal conflicts with later edits, preserve that directory and use a fresh output directory for a clean build. The checksum detects accidental changes in a trusted local directory. This protocol addresses process interruption. It does not guarantee durability after power loss, atomic visibility of multiple paths, or recovery of a package lockfile outside the output directory.

### Reproduce

Run `python3 -B bench/v06/selection/binary-publication.py target/release/slime` as an ordinary user with Clang, LLD, native debug tools and Node. The [driver](binary-publication.py) makes the public directory read-only in an isolated fixture while leaving the private directory writable. The actual release compiler finishes linking revision 29, commits its journal and fails at the first public rename. Revision 13 must remain runnable.

For each possible prefix of renames the driver copies this real state, applies those renames, then requests a different native library with a compiler tool that deliberately fails. Only journal replay can supply the missing files. It compares every output byte and mode and runs the resulting executable or JS bindings. The final test also covers interruption between removing the plan and removing the empty directory. A user file inside an existing dSYM must survive.

| Host | Native files | Native recoveries | Web files | Web recoveries | Invalid states rejected |
|---|---:|---:|---:|---:|---:|
| [Mac](mac-binary-publication.json) | 6 | 8 | 8 | 10 | 14 |
| [Linux](linux-binary-publication.json) | 4 | 6 | 8 | 10 | 14 |

Each product on each host rejected altered installed bytes, altered pending bytes, a destination edited after the interruption, a permission change, a damaged checksum, an extra slot and a missing slot. Each rejection preserved the public tree. These are reconstructed installation states from a failed rename. The [live child interruption test](#interrupted-native-executables) separately kills the compiler during the link.

## Wasm backend reuse

Run either command twice from the checkout with the v0.6 development compiler.

```fish
target/release/slime build apps/relay/relay.slime --lib --target web --release --reuse --json -o target/relay-web
target/release/slime build apps/slime_studio/core --lib --target web-worklet --simd128 --emit-shaders --release --locked --offline --reuse --json -o target/studio-worklet
```

`wasm_reuse` reports the decision for the compiled module. Omit `--reuse` for a fresh backend build. Output publication compares contents and permissions before replacing an entire multi-file set. If everything matches, files keep their modification times, even when compilation ran.

* **Miss.** Slime runs Clang and the Wasm linker and stores one private module with its function offsets, sizes and names per output stem. The record captures debug data before source map generation. It is installed only after publishing the outputs.
* **Hit.** Slime verifies the record against the current compiler, environment, working directory, Clang, dry-run link command, selected linker, code generation options and exact LLVM IR. A versioned Clang can select a different linker from the one reported by `-print-prog-name`. Slime inspects the actual link plan. A hit still runs a Clang CPU probe and the dry run, but skips module compilation and the final link.
* **Bypass.** An unrecognized plan, unresolved tool, unsupported host or mutable include overlay uses the ordinary backend. The tested configurations are macOS arm64 and Linux x86-64 with LLVM 23.

Parsing, type checks, LLVM IR generation, interfaces, shader generation, bindings, bundling, maps and budget checks still run when requested. A damaged public module or wrapper can be rebuilt from a valid private record. A damaged record requires fresh compilation. Source errors still fail. The record is local to a trusted output directory with a fixed toolchain. Change `SLIME_TOOLCHAIN_ID` or use a fresh directory after replacing implicit SDKs, dynamic libraries or hidden wrapper inputs. Keep the installation stable during a build. Treat the private `.slime-native` directory as build data, especially for debug builds. Exclude it from delivery.

### Correctness checks

```fish
python3 -B bench/v06/selection/web-reuse.py target/release/slime
node bench/v06/selection/studio-reuse.mjs target/release/slime
```

The [tool-counting test](web-reuse.py) ran 22 builds and one invalid source on [Mac](mac-web-reuse.json) and [Linux](linux-web-reuse.json). It calls the generated JS binding and a CPU/GPU function's CPU implementation. It checks same-time embedded and source changes, SIMD, debug information, linker and compiler replacement, a failing byte budget on a hit, damaged private records and repairs of the Wasm module, symbol table, JS, compute loader and SPIR-V. It does not measure device execution.

The [Studio test](studio-reuse.mjs) builds a fresh control for each target, creates the cache and damages every public artifact in a disposable output directory. A hit must restore all 8 web files and 12 worklet files exactly. [Mac](mac-studio-reuse.json) and [Linux](linux-studio-reuse.json) matched the controls for 229,376 scalar audio samples and the scene and DSP state across two rates, four waveforms and three block sizes. Each host also ran both worklets at 64, 128 and 256 frames per block. All six renders per host gave the same non-silent 2,048-frame stereo output. This runs in Node and does not establish real-time browser performance.

### Build costs

The [runner](web-builds.py) accepts the pre-journal compiler, first journal compiler and current compiler, in that order. The [Mac](mac-web-builds.jsonl) and [Linux](linux-web-builds.jsonl) logs identify all binaries and the harness by hash. The first two versions are historical controls. Each mode uses a private output directory. The runner compares the complete public file list, file hashes, size report, SIMD, debug byte count and optimization level. A hit must keep modification times. The timer covers the Slime command through JSON output. External comparisons run after timing.

Each row shows median milliseconds across eight unchanged repeats in balanced order. The final two columns use the same compiler. Studio is the SIMD worklet with shader generation. Relay and Editor are web libraries. The earlier binary used concurrent staging without multi-file recovery.

| Host and case | Before recovery | First journal | Current fresh backend | Current reuse hit |
|---|---:|---:|---:|---:|
| Mac Relay | 186.6 | 218.5 | 209.0 | 138.7 |
| Mac Editor | 320.2 | 346.0 | 330.9 | 149.2 |
| Mac Studio | 779.3 | 791.6 | 803.5 | 146.9 |
| Linux Relay | 94.1 | 90.0 | 89.2 | 48.1 |
| Linux Editor | 235.8 | 235.3 | 246.0 | 60.2 |
| Linux Studio | 844.2 | 862.6 | 839.8 | 58.7 |

All 48 paired hits beat the current fresh backend. The first opt-in miss was slower than the first ordinary build in all six cases. The slowest first miss was Linux Studio at 938 ms versus 835 ms ordinary. Ordinary rebuilds had mixed results against the earlier versions. The Mac was under load. These process timings include machine noise and do not isolate hashing or renames. They establish neither changed-build speedups nor tail latency.
