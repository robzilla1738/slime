# Slime v0.1.0 acceptance criteria

[Start here](START-HERE.md) · [Roadmap](ROADMAP.md) · [All assignments](INDEX.md) · [Coverage](COVERAGE.md) · [Owner list](OWNER-LIST.md)

## The scorecard

**The floor is required. The moonshot column is worked on in v0.1.0 too, by [Z06](work/Z06.md), once the floor holds.** Every moonshot target ends reached, or with evidence and the project owner's decision. These are proposed v0.1.0 acceptance criteria. Values are targets until independently measured. Where a work order, existing policy or better qualified reference is stricter, preserve it. Count all required work even when the result is disappointing.

The inherited references include the [performance protocol](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/v0.0.8-roadmap.md#measurement-discipline), [resource limits](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/spec/05-interop-and-budgets.md), [native importer](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/benchmarks.md), [task model test](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/crates/slime-tasks/tests/tasks_suite.rs#L73) and [device manifest](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/bench/v008/manifest.toml). Keep the old workload IDs and publish the new ones alongside them. Request counts and test durations below specify experimental conditions. No project calendar is assumed.

### Trust and everyday code

| ID | Measure | Required | Moonshot |
| --- | --- | --- | --- |
| A01 | Correctness | Zero known unresolved defects, wrong results, unexpected traps, data loss, hangs, leaks, incorrect diagnostics or flaky required checks. Account for every historical failure and skip. | A new compiler defect arrives with a minimized executable regression and an independent verdict. |
| A02 | Ownership | Reject all 1,167 historical invalid cases for the right reason. Accept each paired legal case. Preserve the 144 paired move controls. Validate 100,000 generated edits against the independent place model. | A library writer can implement a zero-copy streaming parser, arena and graph editor without checker exceptions, runtime loan tables or lifetime parameters. |
| A03 | Language conformance | 100,000 unique accepted programs and 10,000 intended rejections plus every historical case. Run all legal engines, verify expected traps, optimized code, incremental builds and diagnostics. Zero unresolved differences. | One million rotating distinct cases with independent oracles, shrinking and replay across hosts. |
| A04 | Everyday use | 142/142 inherited operations with output tests. 40/40 sealed valid everyday tasks on the first unedited run across VM, JIT and native. Keep earlier reconstructions and originals separate. Report invalid tasks unchanged with expected diagnostics. | 40/40 independent unseen equivalents, original owner-approved tasks restored, no compiler-specific edits or unsafe workarounds. |

### Tasks and durable software

| ID | Measure | Required | Moonshot |
| --- | --- | --- | --- |
| A05 | Task progress | One worker passes 6/6 orders and 10,000 acknowledged purchases. Test 1, 2, 4 and all available workers. Repeat 100,000 nested groups, 200,000 channel items and 40,000 reset or early-close connections. Exact counts and clean shutdown. | Repeat under simultaneous CPU and device load with bounded queue delay and cancellation latency within one configured service deadline. |
| A06 | High fan-out | Retain the existing model limit below 200 MiB for 100,000 parked tasks. Also park 100,000 real native task bodies on channels using ≤8 KiB incremental RSS per parked task. Complete a separate 500,000-task trial. Verify 256 and 4,095 real TCP readers with prompt unrelated probes, no leaks and stable memory after join. | ≤2 KiB incremental RSS per native parked task. One million suspended tasks and 100,000 live sockets on provisioned hosts. No unexplained 256-reader drain regression. |
| A07 | Durable service W5 | For each 1, 4, 16, 32-client load on one and four cores, match Rust goodput, CPU per success ≤1.20× Rust and p99 ≤100 ms with no tail regression. At 100 idle clients use <0.5% of one core. Zero incorrect responses. Match SQLite FULL durability, schema, flush policy and workload. | ≥1.5× matched Rust goodput without a loss at another load. Reduce CPU per correct request and retain p99 under recording. |
| A08 | Shop and storage | Full download ≤5 MiB, peak tree RSS ≤64 MiB. Durable p95 cold, warm and retry ≤50, 5 and 2 ms. Verify acknowledged rows after faults and overload. Separate TLS cost. | ≤20, 2 and 1 ms. ≤200 KiB stripped gzip executable and ≤8 MiB RSS on the small fixture. |
| A09 | Recording and replay | Retain ≥90% throughput at every matched load with no p99 regression and complete requested events. Short Shop recording to checked verdict p95 ≤1 s. Zero duplicate real effects. Missing evidence produces inconclusive. | ≥97% throughput retained. Verdict p95 ≤250 ms. One command converts a production case with permission into a small portable test. |

### Devices and interaction

| ID | Measure | Required | Moonshot |
| --- | --- | --- | --- |
| A10 | Resident Dispatch | Keep the 100,003-point workload. On each named real GPU, 1,000 measured exact queries, p99 ≤16.67 ms and ≤64 B result readback per query. CPU-only has zero GPU transfers. Count initial upload separately. | p99 ≤8.33 ms. ≥25% fewer calibrated joules per correct query than the best eligible fixed plan at matched quality, throughput and latency. |
| A11 | Placement | For held-out bursts of 1, 8 and 38 calls, upper 95% bound on auto elapsed time divided by prepared scalar ≤1.10. At 1,000 calls use the best legal fixed path as comparator with the same bound. Include setup once and all calibration. Compare cold and warm separately. | Upper bound ≤1.03. Automatic routing never hides a failed forced mode or changes numeric guarantees. |
| A12 | Dispatch Live | 1,048,579 moving points. Exact top eight and durable ledger at every checkpoint. On designated physical reference GPUs, ≥1,000 resident frames with p99 query-to-ready-frame ≤16.67 ms and ≤64 B result readback. Report present, input lag, loss recovery and checkpoint traffic separately. | p99 ≤8.33 ms. Resume with no missed logical tick. Demonstrate a CPU win on small inputs and a resident device win on large ones on the same host. |
| A13 | Interactive applications | Orbit at 100,003 particles, offline HTML ≤50,000 gzip bytes and 64 KiB input replay. Notes loses zero edits and preserves dirty state. Target p95 key-to-paint ≤50 ms at ordinary typing rates and drain ≤100 ms after a 1,000-key burst at 1 ms per key. | Orbit steady p95 ≤4 ms. Notes p95 ≤16.67 ms with composition, accessibility, selections and undo enabled. |
| A14 | Real-time audio | 48 kHz, 128 samples, eight voices, automation and concurrent graphics. One million measured blocks, p99.99 callback <1.3334 ms and zero underruns. No allocation, lock, blocking operation or unbounded work in the callback. | Use <25% of the callback period at p99.99. Preserve output accuracy across native plug-in, standalone and browser hosts. |

### Size and speed of development

| ID | Measure | Required | Moonshot |
| --- | --- | --- | --- |
| A15 | Small artifacts | On the registered fixtures, compute, parser and DSP Wasm <35,000 B raw, TS plus Wasm <50,000 B gzip, standalone showcase <1,000,000 B raw. Preserve the 14,520 B stripped Linux importer reference under its historical build recipe. No unassigned bytes. | Policy Wasm <1 KiB, complete game <50 KiB gzip, HTTP service <100 KiB gzip, persistent service <200 KiB gzip. Beat matched total deployment bytes by ≥50% on two applications. |
| A16 | Installation and growth | Per primary host, native toolchain <15 MiB and offline SDK <10,000,000 B. Shop and order service growth ≤2% over locked references, Shop cache growth ≤15%. Dispatch browser ≤1 MiB gzip excluding its disclosed dataset, fully provisioned native download ≤5 MiB. | Both kits <10,000,000 B. Dispatch browser ≤256 KiB gzip, native service ≤512 KiB gzip and CPU-only service ≤16 MiB RSS. Count the full dependency tree. |
| A17 | Compiler feedback | 100k-line F100 warm p95 in ms. Comment save ≤20, private diagnostics ≤30, signature with 10–50 callers ≤150, private edit through tests ≤250, fresh CLI with warm daemon ≤100. Resident ≤2 GiB and growth <10% across 10,000 edits. Ownership fixture ≤0.5 s, scaling ≤5× for 4× input. | 5, 5, 30, 100 and 30 ms respectively. Hold the original F100 response budgets on one million lines with measured fanout. |
| A18 | Edit through result | W7 native consumer p95 ≤2 s, Studio first correct frame ≤150 ms, eligible application change through verified CI ≤90 s after runner readiness. Clean rebuild equals incremental result after each edit. | ≤500 ms, ≤50 ms and ≤30 s respectively. Upper time ratio ≤0.50 against both peers on both primary hosts. Reduce weighted CI runner minutes by ≥35%, then 70%. |

### Competition, resilience and adoption

| ID | Measure | Required | Moonshot |
| --- | --- | --- | --- |
| A19 | Rust and Blood | Per peer and primary host, upper 95% time ratio bound ≤1.15 on the equally weighted seven-family geometric mean and ≤1.50 in each family. Require a measured advantage of ≥20% with interval excluding parity on at least two whole-application metrics without a protected regression. | Upper time ratio bound ≤1.00 in every family on both hosts. Win verified edit time, shipped bytes and memory on two complete matched applications. |
| A20 | Agent effectiveness | 60 hidden tasks × 2 independent providers × 5 repeats × 2 arms. No false acceptance and no reduction in independently accepted repair rate. Publish raw outcomes and costs. Cost approval precedes paid trials. | ≥2× independently accepted repairs per hour for each provider. Lower cost per correct change. Publish confidence by task and provider. |
| A21 | Portability and adoption | All required target profiles verified on physical equipment. Two independent clean installs. Working reversible Rust module replacement, Blood service port, five independently maintained external consumers and at least 50 packages with consumer tests. | Two independent teams keep the migrated component through an upgrade. An external maintainer ports a new target or execution provider through documented interfaces. |
| A22 | Recovery | A durable run for 7,200 s after warmup exercises 429, 503 and disconnect handling, recovery and 20,000 receipts sampled throughout. Independently reconcile totals. Zero leaks and <10% retained RSS growth after equivalent windows. | Run load, upgrade, device loss and process restart together. Preserve acknowledged work, deadlines and bounded resource use without manual repair. |
| A23 | First-use success | At least 20 first-time developers across Rust, Blood, scripting and early-career backgrounds. ≥90% independently complete creation, one meaningful edit, a test, a diagnostic repair and packaging from public docs. Every browser export rebuilds offline. | Every participant succeeds. Fewer manual toolchain steps and lower median time to first verified working product than both matched peers. |
| A24 | Application breadth | All nine journeys have a working reference, a separate implementation using the public surface and a clean-install reproduction including failure and recovery. No missing critical dependency or undisclosed host-code requirement. | Each second team publishes an independently useful package to the local test registry and a compatibility case reusable by the next team. |
| A25 | Reason to switch | Against each peer separately, win ≥20% on a registered runtime or resource outcome and ≥20% on a verified developer workflow on two different complete products. Intervals exclude parity. Hold protected results and the seven-family floor. Each migration is reversible and survives an upgrade. | Win runtime, resource cost and time to verified changes across all three common products, with lower or equal recurring maintenance work over two upgrades. |
| A26 | Maintenance and trust | One independent team diagnoses an incident, upgrades a dependency, migrates a public API and rolls back on every reference application using published tooling. All exposed unsafe boundaries, capability changes and unsupported targets are visible in the review. | Retain the entire adoption suite under a new compiler and target without application-specific patches. External users resolve a documented issue from a portable case alone. |

### Rows added in the merge

These rows are required like the others. Where one overlaps an earlier row, the stricter limit wins. A30 is stricter than A09 on recording, and A31 is stricter than A06 on waiting tasks.

| ID | Measure | Required | Moonshot |
| --- | --- | --- | --- |
| A27 | Edit to answer | A changed function body is answered in under 10 ms at 95,000 lines and under 50 ms at 4 million. Zero differences from a clean check over one million edits. Each time runs from the file save to the printed message, measured outside the tool, at the 99th percentile. | Under 10 ms at one million lines. |
| A28 | Cold check | One million lines checked from nothing in 2 s on 4 cores. | 1 s. |
| A29 | Edit to running | A changed function runs in the live program in under 50 ms at 95,000 lines. Zero differences from a clean build over 100,000 edits. | Under 50 ms at one million lines. |
| A30 | Always on recording | At least 98% of full speed with recording always on, for programs that use recordable effects. Under 50 MB holds the last ten minutes and is readable after a forced kill. | At least 99%. |
| A31 | Tasks at rest | One million waiting tasks in under 1 GB and a switch in under 100 ns. | Ten million, at 512 bytes or less for each. |
| A32 | Same answer everywhere | In exact mode VM, JIT, native, Wasm and graphics chips from six makers give the same bits, at under 1.3 times the cost of the fast mode on 30 kernels. | Under 1.1 times. |
| A33 | Kernels against Rust | On 60 kernels with overflow checks on in both languages, none more than 2% behind and at least 20 ahead by 10% or more. None is more than 5% behind Rust with its default settings, which leave those checks off. | 1.25 times ahead on the geometric mean. |
| A34 | Ownership proof | Zero unproved steps for the rules that ship. A checker produced from the proof agrees with the real one on ten million programs. Ten million planted errors, none accepted. | The proved checker is the one that ships. |
| A35 | Slime's own exam | 200 of 200 by the reference answers and at least 95% solved by fresh agents who have only the docs. | 200 of 200 by fresh agents. |
| A36 | Multicore replay | 10,000 of 10,000 multicore runs repeat exactly while recording keeps 98% of full speed. | 100,000 runs on 64 cores. |
| A37 | Ten thousand futures | 1,000 of 1,000 forked worlds match the same world run alone. 10,000 copies on a mid range graphics card run at least 100 times faster than one after another on the CPU. | 100,000 copies. |
| A38 | Smallest programs | Hello at or below 14,504 B native on Linux and 181 B on the web, the sizes measured at the start. | At or below 12 KiB native and 150 B on the web. |
| A39 | Package depth | 300 packages with consumer tests. At least 200 of them ask for no access to the machine at all. | 1,000 packages. |
| A40 | No hidden slow paths | Every collection operation grows as documented in its own test. Sorting five million numbers takes at most 1.2 times as long as Rust, stable against stable and unstable against unstable. | Faster than Rust. |
| A41 | Slime in Slime | The compiler written in Slime builds itself, and the second and third builds are identical. | The Rust compiler is retired. |
| A42 | Real code moves over | One real Rust service moved using only public tools and docs, and kept running through an upgrade. | 20 open repositories. |
| A43 | Bugs found fast | A planted fault is found within 100 changes, with zero faults left without an owner and a test. | Within 10 changes. |
| A44 | Cause from the recording | 50 planted production faults, each found by an agent that has only the recording and the docs. The tools name the write or message that caused it in under 60 s for each. | Under 10 s for each. |
| A45 | Reviewers catch faults | At least 95% of 200 changes with a planted fault are returned in review. None ever reaches a shared branch. | All of them. |

### What counts as evidence

- **Independent correctness first.** Compare each engine with literal expected answers, independent models and real downstream checks. Two engines can share a bad lowering. Keep all invalid language examples checker-only. Exercise valid runtime traps and diagnostic contracts in isolated tests. Use native memory, undefined behavior and thread checking in supported configurations.
- **Register the experiment before optimizing.** Name the hardware, OS, compiler, revision, target flags, data, measurement boundaries, input seeds, cache state, power conditions, exit rules and holdout custodian. A reference implementation must be reviewed by someone familiar with that ecosystem. Include idiomatic, matched-strategy and full-application results separately.
- **Compare fairly.** The seven equally weighted families are parsing, streaming text, filtering, particles, graph, DSP and service. Compare Rust and Blood individually on macOS ARM64 and Linux x86-64. Include the ARM64 arrays where Blood has been strong. Preserve error behavior, arithmetic, I/O, durability and output quality. Avoid charging only one language for an FFI hop per element. Record unavailable comparisons as blocked.
- **Measure the customer’s whole path.** Always show setup, cold, warm and end-to-end cost, memory peak and retained memory, CPU time, tail latency, artifact and full dependency bytes. For task memory subtract an idle matched process, show RSS and address reservation separately and report stack depth. For devices record actual execution, driver, queue waits, upload, readback, kernel and full frame. Calibrated wall, package and device energy are separate domains.
- **Use independent samples.** For comparisons use at least 30 randomized paired blocks, balanced order, independent processes, controlled thermals and block-resampled 95% intervals. For interactive measurements take ≥100 independent observations per stratum and host, ≥100 cold starts and ≥1,000 warm operations. Require ≥1,000 observations for a p99 claim. Report failed and timed-out trials alongside successes.
- **Use the right ratio.** Divide elapsed Slime time by peer time for equal useful output. For throughput invert the ratio. Pre-register the statistic per family, use equal family weights on log ratios and resample entire paired blocks. A faster claim requires the upper bound below 1.00. A material win requires ≥20% improvement with the interval excluding parity. For W5 require a goodput point estimate at least equal to Rust at every load. Use the interval to distinguish a better point estimate from a demonstrated win.
- **Preserve the service experiment.** Interleave five 30-second runs per load and implementation after five seconds of warmup. Extend to 30 blocks for comparative claims. Use fresh writes, reads and retries as separate strata. Reopen and inspect SQLite independently. Run the separate endurance campaign. Preserve every error and slow trial.
- **No silent losses.** Any reproducible >5% regression in a protected metric triggers investigation, recovery and a fresh result. A smaller regression that breaks an existing cap still blocks. Never trade safety, supported platforms, error handling, fidelity, diagnostics or useful work for better benchmark numbers. Better size cannot compensate for wrong output.

### Required platform evidence

| Profile | Must demonstrate | Evidence that cannot substitute |
| --- | --- | --- |
| macOS ARM64 and Linux x86-64 | Full compiler, VM, JIT, native, package manager, tooling, service, replay, examples, strict CI and peer trials. Both one and multiple workers | One host extrapolated to the other |
| Windows x86-64, Linux ARM64, macOS x86-64 | Native tools, standard library, scheduler, C/Rust interop, installed applications, debugger and offline update. Register each remaining engine explicitly | Cross-link success, Wine or emulation alone |
| Physical Metal, Vulkan, D3D12, WebGPU | Integrated and discrete device families across the fleet. Force the named adapter, check outputs, rendering, loss and fallback. Keep software paths as extra tests | Shader compilation, mocked APIs or silent CPU execution |
| Browser and WASI | Offline scalar path, supported SIMD, isolated worker mode, WebGL2 graphics, available WebGPU and component consumer. Exercise Safari, Chrome and Firefox according to capabilities | A Node-only test or a browser with graphics disabled for a device claim |
| macOS, Windows and Linux desktop | Installation, scaling, accessibility, system IME, native menus, drag, save recovery, offline use and upgrade. Check Debian and AppImage separately | Simulated input alone |
| iOS and Android | A real host application, shared package, storage, accessibility, lifecycle, GPU and CPU fallback | A simulator alone |
| Cortex-M and RISC-V | Interrupts, startup, flash and stack limits, host parity, no allocator or scheduler linkage in the core profile | An emulator alone |
| Studio and a native audio host | Actual device, measured latency, DSP correctness, automation, hot reload and contention with the renderer | An offline render alone |

Every target gets an explicit status for parsing, checking, emitting, linking, running, debugging and qualifying. Name optional features and their refusal behavior in advance. The absence of a required machine means **blocked**. A smaller support matrix cannot be substituted midway through a campaign.



### Earlier commitments

| Ticket | Original goal | Work and gates | Required proof |
| --- | --- | --- | --- |
| 01 | Printing never erases | R11 R14 L07 | Direct, interpolated and unused printing match the documented behavior in each backend |
| 02 | Safe automatic fixes | R14 T06 | All spelling pairs, semantic equivalence and unchanged ambiguous text |
| 03 | No silent programs | R17 | Executable without a valid entry point and split-line minus cases |
| 04 | New projects | R11 L12 Q05 | Generated projects and numeric output on every supported engine |
| 05 | Parallel loops | S01 S07 G03 | Exact iteration, scaling and shared CPU admission |
| 06 | Math and linking | R14 L07 B03 | Independent ten-million-value comparison, actual linker and math profile |
| 07 | Prior release checks | R01 Q07 Q09 | Reproduce the earlier qualification locally and record all missing evidence |
| 08 | Recording cost | T02 T03 A09 | Every retained event, replay and throughput by load |
| 09 | Downloads | P08 Q09 | Every expected artifact built and installed locally. Public availability remains unverified until authorized |
| 10 | Ownership speed | R18 L02 A17 | Controlled comparison and scaling with identical answers |
| 11 | Build speed | R18 B02 B05 | Cold, warm, cache bytes and clean builder parity |
| 12 | Built-ins | R14 L09 | Every public example including Net.wait compiles and has a verified answer |
| 13 | Ask the compiler | R13 T06 | Linked source, relocation, incomplete syntax and stale queries |
| 14 | Library in Slime | L09 B01 P10 A16 | Library migration with preserved app behavior and growth limits |
| 15 | Everyday operations | L09 A04 | All 142 executable behavior contracts |
| 16 | Loop over any list | R04 L02 L09 | Mutable iteration, nested sorts, valid views and no forced clone |
| 17 | Split into files | R06 L04 P01 | Shared type identity across files, packages and editions |
| 18 | Language gaps | L03 L07 | In-place recursive edits, numeric literals and layout |
| 19 | Errors | L05 | Original From example, ambiguity rejection and exactly-once cleanup |
| 20 | Networking | R08 S03 S05 | DNS and connection deadlines, real IPv4 and IPv6 |
| 21 | HTTP | R06 R10 S05 | Original plan program, package import, concurrent handlers, correct protocol and full bodies |
| 22 | JSON | R15 L10 | Locked consumer, real fixtures, Unicode, streaming and round-trip |
| 23 | C libraries | P04 P05 | Existing zlib flow and typed bidirectional host boundaries |
| 24 | Cross-compilation | P08 P09 Q04 | Target hardware execution and separate emulation evidence |
| 25 | 3D assets | X05 | Exact geometry failures and fixed scene validation |
| 26 | Everyday exam | R02 L09 A04 | Originals, reconstructed and blind holdouts scored separately |
| 27 | Rust-class servers | R08 R10 S06 A07 A22 | Single-core progress, complete 504, fair throughput, durable soak |
| 28 | Desktop windows | R12 X02 X03 | Clean installs, real text input including IME, document recovery and accessibility |
