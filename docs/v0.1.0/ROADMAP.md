# Slime v0.1.0

## One program from a tiny binary to a million moving points

**Make Slime the language where a systems programmer can write a clear algorithm, run it near the hardware limit, and prove what changed when it goes wrong.**

Imagine a developer replacing the slowest part of a Rust application. They write a Slime function over borrowed data. The compiler proves which buffers it may touch, shows why one loop failed to vectorize, and generates a safe Cargo wrapper. The same calculation runs in an offline browser, on a phone and in a native server. For a single request it stays on the CPU. For a million moving points it can remain on a GPU between frames. The developer can see the exact cost of both paths.

Now a customer gets a correct receipt but the wrong location briefly loses capacity. A small offline case exposes the first incorrect write. The developer changes the code and proves the fix preserves the receipt, the memory budget and the customer's data. The case becomes a permanent test for the next compiler, package or device change.

**That entire experience is the product.** A small program should still start with a file and a function. A large one should gain control without changing languages.

**Decision** — Plan v0.1.0 on top of the complete v0.0.10 integration line. Preserve v0.0.9 as a reference. Repair the known correctness and data-loss failures first. There is no 0.0.10 release. Its repairs are the first stage of v0.1.0. This is an engineering plan, and every proposed capability and performance number needs evidence.

[Start here](START-HERE.md) · [Strategy](#where-to-win) · [Application journeys](#why-developers-would-choose-it) · [Baseline](#what-we-have-to-fix) · [Architecture](#the-language-contract) · [Flagship](#dispatch-live) · [Acceptance](#the-scorecard) · [Execution](#running-the-swarm) · [Work orders](#work-orders) · [Long game](#beyond-the-first-replacement)

## The short version

**Write it once. Run it on any chip. Replay any run.**

Most languages make you choose. Rust is fast and safe, but building is slow and a crash is hard to repeat. Python is easy and slow. GPU code is its own world. Slime can stop asking people to choose, because of one property it already half has: **a Slime function has no hidden inputs, no hidden sharing and no hidden cost.** Everything it touches is in its public contract. [L01](work/L01.md) finishes that property, and each strength then feeds the next.

- **Speed.** The compiler knows what can't overlap, so it can remove work that a C compiler has to keep.
- **GPU and CPU.** When both give the same answer, a program can move to whichever is faster.
- **Replay.** When inputs are known, recording them is enough to repeat the run, even across many cores.
- **Safety.** When a package must say that it wants the network, a stolen package can't quietly use it.
- **Size.** Nothing hidden means nothing extra is shipped. A program that prints hello is 14,504 bytes native on Linux, built with LLVM 23, and 181 on the web today.

**What nobody else can offer together:**

1. **A server that proves its next version.** Change the pricing code, run it against last week's real requests, see exactly which answers changed, then ship.
2. **A game where every bug report is the bug.** A player's crash opens on your desk and steps backwards to the cause.
3. **A program that tries ten thousand futures.** Freeze a live simulation, copy it across a graphics chip with small changes and keep the best result. It needs exact state, exact replay and exact arithmetic in one language.
4. **One function in five places.** The same tested code in a phone app, a server, a web page, a Rust service and a sensor with 16 KB of memory.

**What the plan holds.** 177 work orders, 45 scorecard rows and all 28 earlier commitments. Stage 1 is every repair that was planned as 0.0.10. There is no separate 0.0.10 release. Nothing in this plan is optional, and nothing may be made smaller to finish sooner. [COVERAGE.md](COVERAGE.md) shows where every item from every earlier plan and audit went. [OWNER-LIST.md](OWNER-LIST.md) lists the checks that need people, hardware or money.

## The rules nobody may break

These hold for every work order. A change that breaks one isn't merged, whatever it adds.

1. Safe code never reads freed memory, never races and never has undefined behavior.
2. A function's public contract names everything outside itself that it can touch.
3. The same program gives the same answer on every chip, unless the code says how much error it accepts.
4. If the check passes, the build passes, on every target the program names.
5. No garbage collector, no hidden allocation and no hidden copy. Cost is visible in the code or in the report.
6. **Nothing gets weaker.** No merge may lower an exam score, slow a guarded program by more than 2%, grow a guarded binary by more than 1%, drop a feature or lower a limit. The comparison is always the last qualified result, so small losses can't add up. If one order must cost something, the same change pays it back.
7. Installing or building a package never runs its code with access to your machine.
8. Every error says what to do next, in words a person can read and in data an agent can use.

**If a target can't be reached,** the agent keeps the target, records the best result with the evidence and what was tried, and puts it on the owner's list. Only the project owner may change it.

## Where to win

| A developer wants to… | Slime should let them… | Decisive proof |
| --- | --- | --- |
| Write a small tool | Start with one file, stream a huge input, ship a tiny binary | grep, jq and CSV workflows against real reference outputs, including errors and pipes |
| Build a service | Use ordinary functions, scoped tasks, cancellation and explicit resource limits | One worker stays responsive under slow requests. Committed orders survive restarts and retries exactly as specified |
| Ship a library | Move one performance-critical module into Slime without rewriting the host | Original Cargo checkout passes its own tests, with borrowed buffers and reversible adoption |
| Make interactive software | Keep one simulation across scalar, SIMD, threads, Wasm and GPU, with explicit placement where desired | A live million-point application keeps its state through device loss and shows exactly which path ran |
| Target a hard limit | Choose storage, alignment, layout, memory budget and deadlines | A real microcontroller boots without a heap. An audio callback runs under GPU contention with no missed blocks |
| Trust a change | Ask the compiler what it affects, replay the failure and test a fix on another machine | The checker catches the wrong intermediate write and rejects a correct but over-budget patch |
| Work with agents | Give each agent precise facts, a bounded task and an independent judge | More accepted fixes for the same budget, with false acceptances measured separately |

### What must be good enough to switch

**For a Blood user** — Match the experience of direct-style concurrency, resource ownership, typed services, property tests, libraries and packaging. Make the switch worthwhile through ordinary functions that let workers do other work while waiting, hardware-portable compute and replayable incidents. Compare the same real programs against a pinned toolchain. The [Blood project](https://github.com/anomalyco/blood), [language guide](https://github.com/anomalyco/blood/blob/dev/docs/guide/language.md) and [concurrency guide](https://github.com/anomalyco/blood/blob/dev/docs/guide/concurrency.md) define the comparison surface. The earlier [Slime pilot](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/v0.4-blood-status.md) pinned v0.0.22. Recheck versions and capabilities. Pictures of Blood that were shared earlier are ideas only. Take no speed figure or limit from them.

**For a Rust user** — Start with one module that is easy to adopt and remove. Follow with complete tools and services, then low-level libraries. Preserve control over representation, allocation, atomics, error handling, linking and targets. Meet developers inside [Cargo](https://doc.rust-lang.org/cargo/), interoperate with [Rust async code](https://doc.rust-lang.org/book/ch17-00-async-await.html) and support the kinds of constrained targets covered by [Rust’s embedded guide](https://doc.rust-lang.org/embedded-book/intro/no-std.html). The strongest evidence is an outside maintainer choosing to keep the Slime component after measuring it.

**For someone new to systems programming** — Make the first five useful programs work without understanding the optimizer, runtime or linker. Teach ownership through the object being borrowed and the operation that would invalidate it. Introduce explicit layout, scheduling and device placement when an application benefits. Every advanced path still uses the same language, debugger, build and package tools.

### Four demonstrations decide the direction

1. **One parser, many hosts.** A borrowed parser processes memory, a file, a stream and recorded inputs. It allocates nothing on the borrowed path. A Rust service calls it through generated bindings. A copy happens only when a result must own its data. L02, L06, L10, P04, P05 and X01 own the proof.
2. **One worker, real orders.** Park 4,095 waiting readers. Serve unrelated work, commit a purchase, lose its response, retry and verify the database. Separately scale to hundreds of thousands of parked tasks. R08–R10, S01–S08 and X08 own the proof.
3. **One algorithm, many devices.** Dispatch Live scores, compacts, ranks and renders moving locations. It switches execution plans without changing the answer or repeating an external effect. G01–G10 and F01–F04 own the proof.
4. **One failure, a permanent test.** A second person reproduces a failure without the original machine, identifies its first wrong decision, repairs it and runs the test before accepting an upgrade. T01–T09 and P03 own the proof.

All four must work with a normal installed toolchain. Keep the same public APIs available to third-party packages. Compiler shortcuts keyed to sample names, input sizes or benchmark checksums disqualify the result.

## Why developers would choose it

**Make Slime delightful before it gets difficult.** The first useful thing someone makes might be an automation script, a web form or a tiny game. It should feel natural to keep that same program as it grows into a package, a high-throughput application or a device component. The compiler should explain how to make it faster without forcing the author to learn a different programming model.

### The ordinary development experience

1. **Start anywhere.** Try a real program in the browser without signup. Edit and run it. Export exactly that project. Open it locally with source, tests, assets, dependencies and permissions intact. Keep a one-file path that needs no manifest until the program imports dependencies.
2. **Learn through feedback.** Put runnable examples, searchable signatures and expected output next to every public API. Show what a value owns, what stays borrowed and the cheapest valid way to proceed. Give each diagnostic one clear action and a link to a minimal example. Fixing it must leave comments, formatting and unrelated text intact.
3. **Develop in one loop.** Start a project, run a focused test, watch a change, inspect a live task, profile an allocation and preview a refactor through the same compiler service. Give editors and agents exactly the same facts. For large workspaces answer “what must I retest?” with the complete dependency path.
4. **Ship an actual product.** A library produces consumer bindings. A service produces deployable artifacts and observable health. An app produces the platform package. A device produces an inspectable image. Each includes the relevant license, dependency, permission, size and support information. Show the smallest way to remove an unnecessary cost.
5. **Stay productive.** Reproduce a field failure offline. Upgrade a dependency while proving consumer cases still work. Roll back. Change a public API across a large codebase with a preview. Give outside contributors an accessible route to extend the ecosystem.

### Application journeys that must work end to end

Each row is a maintained reference project and an independent second implementation using the same public tools. Give the second team a fresh empty project and the desired behavior. No private compiler API, hardcoded sample or undocumented setup may be necessary.

| Journey | What the developer must finish | What makes it exceptional | Owners |
| --- | --- | --- | --- |
| Full-stack web | Accessible storefront, typed forms, streaming HTML, validation, JSON API, database migrations and live inventory | Start server-rendered. Share validation, types and compute with browser code. Preserve a working no-script checkout | Y02, Y04, X08 |
| Cloud and distributed systems | Durable order pipeline, background processing, retries, graceful updates and a second machine | Ordinary calls, predictable task limits, typed RPC, one-worker progress and replayable production decisions | S03–S08, Y05 |
| Desktop, mobile and local-first software | Shared document model, editable large lists, undo, offline persistence, sync conflict presentation and platform integration | Correct native text, accessibility and lifecycle alongside a portable, tested state model | X02–X04, Y03 |
| Games and creative tools | Live 3D scene, physics, asset import, controllers, sound, saves and a browser build | One simulation, resource inspector and time-travel debugging across CPU and GPU execution | X05–X07, Y07 |
| Data, science and AI | Notebook exploration, large-file analytics, inference and batch execution | Move from interactive data to an optimized package with typed views, measured transfers and checked numerical behavior | Y06, G12, X09 |
| Automation and CLI | Script, search utility, command pipeline and standalone distribution | Keep the script's simplicity while gaining native throughput and one-file deployment | Y08, X01 |
| Embedded and real-time systems | Interrupt-driven sensor, bounded DSP and host integration | Check forbidden waits and allocations transitively. Inspect flash, stack and every deadline | P09, G11, L13 |
| Libraries and extensions | Rust component, C library, managed-language bindings and an isolated embedded extension | Borrow host buffers safely, use ordinary package tools, cancel work and roll an upgrade back | P04–P07, X10 |
| Developer tools | Language-aware refactor, debugger, formatter and compiler component | Fast verified changes across a million lines and repeatable independent compilation | P10, T06–T07, Y09–Y11 |

### The switching experiment

**To earn a Blood replacement recommendation**, compare a durable service, a streaming transformation and an interactive simulation on common supported targets. Give Blood the equivalent libraries, idioms, optimization effort and test access. Preserve typed-service behavior, resource lifetimes, workloads and observable outputs. Compare lines requiring manual decisions, external dependencies, verification time, runtime, deployed size, memory, recovery and maintainability. Document any feature without a clean substitute. Re-run the comparison when either toolchain changes.

**To earn a Rust replacement recommendation**, pass the module test, the application test and the maintenance test in that order. A Rust service must use a Slime library through normal Cargo commands. An independent team must implement and ship the equivalent application into a controlled test environment. A second developer must update it through an API change, diagnose a field case and roll back without privileged help. Use each language's normal build, debugging, package and deployment tools. A whole-ecosystem claim requires outside adoption across versions.

**The v0.1.0 bar is higher than feature parity.** Against each peer independently, demonstrate a meaningful runtime or resource win and a meaningful developer workflow win, on different complete applications, while protecting every correctness and performance floor. Publish exact workloads where the peer wins. If Slime wins only under one device or workload, name that condition. An unsupported comparison stays open.

### Design tests for every proposed feature

- Can a newcomer predict what the program does from the source? Can an expert predict what gets allocated, copied, blocked, synchronized and shipped?
- Does the smallest working program remain small? Does the professional path still allow explicit memory, target, scheduling and device decisions?
- Can an external package implement the same capability with documented APIs? If the compiler must know about it, specify the irreducible semantic rule.
- Can the compiler explain a refusal, help make a safe repair and preserve the same facts in other tools?
- Can someone reproduce the claim from the delivered kit on a second machine? If the evidence disappears, the claim disappears with it.

## What we have to fix

The reference is [cdc18ee3 on v0.0.10/integration](https://github.com/robzilla1738/slime/commit/cdc18ee3c36aed33e01f7665327025b71faa9d04). Record its full identifier before starting. If the branch has advanced, inventory later fixes and rerun their proofs. Keep both versions of any changed benchmark. This roadmap describes the supplied snapshot and the accompanying Mac and Linux review.

| Evidence | What it tells us | Work |
| --- | --- | --- |
| Linux ownership checks rejected 1,124 of 1,167 unsafe variations | 39 misses involved stored views. Four involved other transfers. Keep valid last-use and disjoint-field programs working | R02–R05 |
| On the Mac, 1,336 Rust tests passed, 21 failed and 10 were ignored across a resumed run | Ten failures share an HTTP import error. The JIT stall, clipboard truncation, strict lint and full SDK failure are additional blockers | R06, R09, R12–R15, R18 |
| Linux reported 12 failing test programs out of 257, and 16 of 28 plan tickets passed | Of the other 12 tickets, ten are incomplete and two failed. A test program holds many Rust test functions, so the two counts differ | R01, R19, Q07 |
| 30 of 40 everyday programs passed on the first attempt. An earlier sample passed 123 of 142 operations | Reconstructed tasks 01–16 need a separate original-source run. Preserve every passing ID and collect actual answers | R02, L09 |
| Four-core Linux measurements on earlier code put lock-heavy work at 0.93 s versus 10.7 s and post-join memory at 5.0 versus 20.9 MB for 4,095 readers | Preserve the scheduler. Investigate the smaller 256-reader drain of 14.8 versus 4.5 ms. Separate native one-core starvation, JIT admission, VM support and Mac TCP behavior | R08–R10, R16, S01–S07 |
| On earlier Linux builds recording kept 81–92% throughput. Shop cache grew 16%. Two apps grew 5.7% and 4.5% | Recording, cache and shipped size require independent corrections and fresh controlled measurements | R15, R18, B01–B05, T02 |

The Linux counts for ownership, the exam and the test suite, and the whole Mac review, were taken on the reference commit. The Linux speed and application results are older and come from several commits, among them 8a355dd6 and ce3e5b73. [The audit](evidence/0.0.10/README.md) holds the full review and some of the failing programs. The historical 1,167-case source corpus and original tasks are **evidence to recover**. Generated additions cannot stand in for the original cases.

### Measured in this review

Measured on 29 December 2026 at the reference commit on one 4 core Linux x86-64 machine without a GPU. Times are medians of five, with overflow checks on in both languages. Rust is 1.100.1. These are the starting line and not a claim of victory.

| What was checked | Result |
| --- | --- |
| Type checking 95,000 lines | 1.20 s, against 4.63 s for Rust on a matching program |
| Development build of 9,500 lines | 0.44 s, against 0.98 s |
| Sieve to 50 million | 412 ms, against 407 ms |
| Counting 5 million words | 199 ms, against 309 ms with Rust's default hasher |
| Planets simulation | 251 ms, against 181 ms. Slime is behind |
| Sorting 5 million numbers | 1,348 ms, against 201 ms. Slime is far behind |
| Word count program size | 39 KB, against 4.6 MB for Rust with its symbols left in |
| Random programs on VM, JIT and native | 1,344 whole number programs and 1,200 decimal ones gave the same bits |
| Recorded crash checked against its fix | Works, in 3 ms |
| Exact answers on a GPU | Unmeasured. [E01](work/E01.md) settles it first |

**Problems found in this review.** `sort_by` gets four times slower each time a list doubles, and removing map entries does the same ([D01](work/D01.md)). The live checker rechecks all 95,000 lines after a one line edit, in about 1,100 ms ([V05](work/V05.md)). Decimals print differently on two backends although the numbers match ([R11](work/R11.md)). A loop that hands out text borrowed from a parameter is wrongly refused ([R04](work/R04.md)). The JIT hang and the cut clipboard text were first found on a Mac and also happen on Linux ([R09](work/R09.md), [R12](work/R12.md)).

### Protect the user before extending the language

- **Block data loss and invalid reads.** Fix loans across every storage and transfer form, list temporaries in native code, partially built database rows, clipped clipboard input and non-atomic saves. Test rejected programs with the checker only. Execute the paired legal cases.
- **Restore ordinary programs.** Validate nested sorts and disjoint borrows, actual HTTP packages, source locations, real-world decimal output, editor relocation and missing entry points. Preserve edition compatibility and avoid compensating copies.
- **Keep progress observable.** Exercise the native one-worker server, bounded JIT admission, slow handlers and slow uploads separately. Resolve the Mac post-join connection delay with paired controls and listener evidence. Neither Linux success nor a socket state alone establishes a cause.
- **Freeze the repaired baseline.** Require a complete, uninterrupted run, clean offline installs, corrected CI triggers and the prior performance guards. R19 is a qualification decision for the base. Standalone designs, test models and independent references can progress while repairs run. Merge new language and optimizer work only after R19.

## Nine research bets

These may fail. Each has a small first experiment that needs no other work order, and a fallback so the plan never stalls on it. Run all nine at the start.

| Bet | First experiment | It leads to |
| --- | --- | --- |
| Exact GPU at a fair price | [E01](work/E01.md) Can a GPU match the CPU bit for bit at a fair price? | [M01](work/M01.md) |
| Multicore replay from lock order | [E02](work/E02.md) Can multicore runs replay from lock order alone? | [W01](work/W01.md) |
| Recording under two percent | [E03](work/E03.md) Can recording cost under two percent? | [T02](work/T02.md) |
| Every edit in ten milliseconds | [E04](work/E04.md) Can every edit be answered in ten milliseconds? | [V05](work/V05.md) |
| Machine proof of ownership | [E05](work/E05.md) Can a machine prove the ownership rules? | [C02](work/C02.md) |
| Patching running code | [E06](work/E06.md) Can running code be patched in place on every system? | [B04](work/B04.md) |
| Ten thousand futures | [E07](work/E07.md) Can ten thousand futures run in one go? | [W03](work/W03.md) |
| Picking the fastest chip | [E08](work/E08.md) Can a program pick its fastest chip by itself? | [G08](work/G08.md) |
| Rust into readable Slime | [E09](work/E09.md) Can Rust become readable Slime? | [Z01](work/Z01.md) |

**The hardest one is exact arithmetic on a GPU.** WebGPU's own [accuracy notes](https://kdab.searchfox.org/firefox-main/source/dom/webgpu/tests/cts/checkout/docs/fp_primer.md) allow division to be off by 2.5 units in the last place and let tiny numbers become zero. If correcting that costs too much, exact mode stays for state that must match and the rest states its tolerance. That is a fallback for the design. The target in A32 stays until the project owner changes it.

## No bugs: what can be proved and what can't

Nobody can promise a bug free language, chip and outside world. What can be done is to remove whole kinds of bug by proof, hunt the rest without rest, and make every one that slips through repeatable.

**Can be proved, and will be**

- Programs the checker accepts don't misuse memory or race, by a machine checked proof of the core rules ([C02](work/C02.md)).
- Each optimization kept the meaning of what it changed ([B03](work/B03.md)).
- Your own functions do what you state, where you ask for it ([C05](work/C05.md)).
- The compiler wasn't secretly changed by an older copy of itself ([Z04](work/Z04.md)).

**Can be tested so hard that surprises become rare**

- Every backend agrees with one written meaning over millions of generated programs ([H03](work/H03.md), [H07](work/H07.md), [V01](work/V01.md)).
- Every way to fail is forced on purpose: no memory, full disk, lost network, power cut ([C03](work/C03.md), [W05](work/W05.md), [S06](work/S06.md)).
- Agents attack the newest commit all the time and turn each failure into a test ([H15](work/H15.md)).

**Can't be proved, so it's stated openly**

- Chips, drivers and operating systems have their own faults.
- Foreign C, C++ and Rust code is only as safe as its author made it. Slime fences it and names it ([C01](work/C01.md)).
- A proof covers the rule that was written, and a person can write the wrong rule. That is why replay matters. Any bug that still happens can be repeated and fixed for good.

## The language contract

### 1. Make the simple spelling the efficient spelling

Keep values, ordinary functions, expressions, pattern matching, generics, methods and explicit resource ownership. Preserve `view`, `from`, `mut`, `take`, `Owned`, `@copy`, `@linear`, `Result`, `uses`, `tasks`, `spawn`, `par for`, `@no_alloc` and `@cpu_gpu` where their meanings remain sound. Keep compiler version and source edition independent. A better syntax earns its place by solving a demonstrated task with simpler diagnostics and predictable execution.

This example follows the [existing ownership contract](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/spec/02-memory-and-tables.md). The final move becomes legal at the last use of the view.

```slime
struct Row { name: String }

pub fn main() {
    let mut rows: Vec<Row> = Vec.new()
    rows.push(Row { name: "alpha" })
    let label = rows[0].name.as_str()
    println(label)
    let mut moved = rows
    moved.clear()
}
```

Moving before the print must point at the transfer and explain the three relevant places. For example, “Moving rows would invalidate label. The view starts at rows[0].name and is used again at println(label). Move rows after that call.” A suggested edit requires proof that changing the order preserves effects. Cloning is an explicit cost.

### 2. Teach the compiler one set of facts

The key technical investment is **L01**. Use the same versioned function summary for ownership, compilation, package compatibility, the editor, the scheduler and device eligibility. Keep an independent verifier at the intermediate representation, or MIR, boundary.

| Fact in the public summary | What consumes it |
| --- | --- |
| Read, write, consume, initialize and drop by projected place, including partial moves | Borrow checking, lowering, reborrowing, optimizer legality |
| Escape relations between inputs, outputs and stored paths, plus last-use and disjointness requirements | Borrowed collections, callbacks, task capture, FFI and in-flight device access |
| Required capabilities, provider obligations, errors, traps and cancellation behavior | CLI, grant review, replay, generated bindings and migration tools |
| May allocate, park, block a worker, transfer between threads or share across them | Real-time checks, task admission, effect diagnostics and API reviews |
| Data layout, identity, strides, alignment, numeric policy, target support and stable interface hash | Incremental reuse, ABI checks, vectorization, device scheduling and package updates |

Infer local facts to a fixed point across recursive call groups. Check exported bounds separately. Specialize generic summaries at call sites. For dynamic dispatch, use the declared upper bound. Track source spans for every explanation and keep uncertain facts explicit. A compiler can decline an optimization when proof is unavailable. A safe program cannot cross an unproved safety boundary silently.

Keep three types of claim distinct. A static proof can guarantee no allocation. Link inspection can establish the bytes shipped. A named device measurement can establish a latency distribution. Each uses its own evidence.

### 3. Give experts complete control

- **Memory.** Own by default. Provide zero-copy slices, recursive ownership, explicit shared storage, pools, generational handles, region allocators, stable addresses and fallible allocation. Keep ordinary code free of a required garbage collector, automatic heap promotion or runtime borrow checker.
- **Representation.** Make arrays, structures, `columns<T>`, `table<T>`, bitsets, masks, explicit alignment, packed interchange layouts and typed byte views expressible. Preserve addresses, iteration order and ABI when observable. Expose the cost of converting between forms.
- **Systems boundaries.** Give trusted library authors narrow primitives for initialized storage, atomics, pointer provenance, DMA and interrupts. Recheck ownership on the safe side. Identify trusted native code and platform assumptions in package metadata. Verify the approach through external libraries.
- **Abstraction.** Finish coherent interfaces, associated types, conditional implementations, higher-order effects, compile-time transforms and deliberately erased dispatch. Keep static specialization, indirect calls and code growth visible. Reserve common operations for ordinary packages where types can express the rule.
- **Errors.** Make recoverable errors exhaustive, conversions coherent, cleanup guaranteed and failure sites inspectable. Differentiate invalid input, unavailable features, cancellation, resource exhaustion, developer traps and compiler defects. Fatal overflow in a child task must produce a useful diagnostic.
- **Numbers.** Define checked, wrapping and saturating integers. Require reproducible ordering when requested. Use documented strict float semantics by default and explicit relaxed choices such as `@fast_math`. Expose any changed NaN, signed zero, subnormal, rounding, reduction or contraction behavior. Decline an incompatible device before dispatch.

### 4. Concurrency without a second function language

Build on the [0.0.10 task model](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/v0.0.10-runtime.md). A function can park a task at a supported wait without an async marker. A task scope owns its children. A child cannot outlive borrowed data. A bounded scope limits admitted children, including parked children. A worker is free to execute another task when the current task waits. Keep the difference visible in diagnostics.

A fair runtime must continue to run ready work with one worker. Use a readiness driver, deadlines and bounded adapters for blocking operations. Avoid a thread per blocked task. Make cancellation, join, failure ordering, task-local state, priority, wakeups and shutdown explicit. Diagnose an impossible dependency within a bound using the wait graph. Increasing the worker count cannot resolve a logical dependency cycle.

Give latency-sensitive I/O, CPU parallel loops and device preparation a coordinated resource budget. Test the service while the compute and audio examples run. Report work stolen, missed wakeups, queue delay, tail latency, retained stacks, committed bytes and helper threads. A full CPU utilization meter alone earns nothing.

### 5. Compute that can explain itself

Slime already has [pointwise CPU and GPU functions](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/spec/03-gpu-and-shaders.md), [resource-aware containers](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/spec/02-memory-and-tables.md) and [capability providers](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/docs/spec/04-capabilities-and-worlds.md). Extend these into typed pipelines. Keep explicit kernels and lower-level launch control as supported interfaces.

**Proposed library design sketch** — This sketch is a design target for G01. The current compiler cannot execute it. The `score` function exists. The pipeline calls show proposed behavior.

```text
ranked = points.map(score, query)
nearby = ranked.filter(eligible)
best   = nearby.top_k(8, by = distance_then_id)
frame  = draw(points, best)
plan   = prepare(outputs = [best.ids, frame], policy = automatic)
```

A scalar loop defines the result. The compiler can fuse stages, split hot fields, choose a vector width, compact stably with a scan, schedule tiles and reuse scratch storage under the same semantic rules. A device write completes at its fence. A stale completion cannot update a newer buffer generation. No implicit readback of entire arrays to display eight results.

**Placement choices** — Offer explicit scalar, SIMD, parallel, Wasm and device profiles, an automatic mode, and a deterministic reproducible mode. A forced route must run there or explain why it cannot. Automatic selection uses this decision order.

1. Eliminate routes that violate ownership, precision, ordering, memory, capabilities or recovery policy.
2. Estimate end-to-end cost including import, packing, compilation, upload, queue delay, work, barriers, result transfer, contention and expected reuse. Include energy only with calibrated measurements.
3. Start cheaply when the workload horizon is unknown. Calibrate on bounded, pure work. Cache by package, graph, layout, compiler, device and driver. Prefer a stable path when estimates overlap. Invalidate stale measurements.
4. Expose the chosen path, rejected options, expected and observed work, and the reuse point where a different plan pays for itself. Let the caller pin the decision.
5. On device loss, discard stale completions and recover only pure work from a known state. Commit effects once through the application protocol. Report any unavailable recovery path.

The [existing first-use study](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/apps/dispatch/compute/first-use.md) shows why this matters. Its fastest warm median was 0.178 ms with automatic workers, yet 38 queries took 65.695 ms versus 35.860 ms for prepared scalar. A faster inner loop can still make the customer wait longer.

### 6. Make failures useful after the program stops

Capture a bounded history on request. Record external inputs, task choices, topology, versions, relevant writes, resource peaks, omitted facts and declared precision. Keep sensitive data out by default. Preserve limited traces as limited evidence. When effects change during replay, stop at the divergence. Avoid repeating real external writes.

The proposed portable case should travel with the code. It should answer four questions. What happened first? Which behavior must remain true? Did the repair stay within budget? What evidence is still missing? A package upgrade, compiler change or switch to a new GPU should be able to rerun that same case. Maintain the [existing Dispatch incident](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/apps/dispatch/replay/README.md) as a permanent regression.

### 7. Scale down as seriously as up

Use one source language and independently selectable library layers. The core requires no heap or operating system. Add allocation, host providers, structured tasks, network, graphics, audio and replay only when reachable. Ship debug symbols separately where appropriate. Attribute code, runtime, libraries, assets, loaders, initial downloads and device memory. A command-line tool with no graphics should carry zero graphics dependency. A policy module should remain usable inside somebody else's process.

## Dispatch Live

**The v0.1.0 flagship** builds on [Dispatch](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/apps/dispatch/README.md) and the [existing score function](https://github.com/robzilla1738/slime/blob/cdc18ee3c36aed33e01f7665327025b71faa9d04/packages/dispatch_score/src/lib.slime). The current 100,003-point benchmark remains frozen. The proposed new application uses 1,048,579 moving locations, an irregular count that exercises tail lanes.

| Input or event | Contract for the independent oracle |
| --- | --- |
| Location | Unique unsigned 32-bit ID, integer x and y from 0 through 32,767, nonnegative capacity, closed flag, logical version. Reject malformed coordinates or duplicate IDs before arithmetic |
| Tick | Apply sequenced, deterministic displacement and capacity events to a snapshot. Reflect at boundaries using a periodic triangular wave over 0 through 32,767. Rank against one committed version. Validate truncated and repeated ticks |
| Eligibility | Open, positive capacity and squared distance within the inclusive radius. Use wide arithmetic for the oracle. The maximum legal squared distance is 2,147,352,578 and fits the production u32 calculation |
| Result | First eight eligible locations in ascending order by squared distance then ID. Fewer when fewer qualify. No sentinel may hide a valid ID. No eligible location means an empty answer |
| Frame | Render from resident buffers. Compare logical state and selected IDs exactly. Declare tolerances and reference frames separately for rendering. Include a CPU-only offline mode |
| Reservation | The server revalidates version, current eligibility and available capacity in one durable transaction. Persist the idempotency key, request identity and receipt. A repeated identical request recovers the receipt. A reused key with different content fails |
| Interruption | Drop a response after commit, race two buyers for one slot, cancel a query and lose a device at each boundary. Verify capacity never becomes negative, stale work never commits and no acknowledged purchase disappears |

**Tiny oracle example** — Query (10, 10) with squared radius 1. Location 3 is full at the center. Locations 11 and 7 each have one slot at (11, 10) and (9, 10). Location 5 is closed at the center. Return [7, 11] in either input order. If two requests race for location 7, only one receives its last slot. A replay of that winning request returns its original receipt.

**Demonstration run**

1. Open the application from a clean offline kit. Run a single query, a short burst and a resident stream. Show when the CPU wins and when the GPU wins.
2. Force scalar, SIMD, multicore, browser and physical device execution. Display the selected backend, transfer bytes, frame cost, active memory and exact ranked IDs. Explain any unavailable route.
3. Lose the device during a query. Let permitted pure work resume on the CPU. Reconnect without publishing a half-finished frame. Verify the same logical version.
4. Race buyers and drop the successful response. Recover the same receipt. Replay a deliberately incorrect intermediate write whose later compensation hides it from a final-state check.
5. Open the first divergent operation, repair it and retain the case. Reject a second repair that produces the right answer while using 32 handles with a budget of 30. Show a separate inconclusive result when evidence is missing.
6. Replace the same scoring package in a Rust consumer and roll back. Rebuild it from the locked package on another machine. The demonstration fails if any production stage relies on an unreported host rewrite.

A second fixture uses a completely different pipeline, such as audio or a stencil, to rule out a Dispatch-specific compiler. The proof belongs to the language only when another package gets it too.

## What must be true before someone leaves Rust

- **"My code can come with me."** Rust crates work from Slime, Slime works from Rust, and files move one at a time ([P05](work/P05.md), [Z01](work/Z01.md)).
- **"The libraries I need exist."** 300 packages are ready, each attacked before it is offered ([Q06](work/Q06.md), A39).
- **"It's as fast."** No kernel is more than 2% behind and at least 20 are ahead ([V02](work/V02.md), [V03](work/V03.md), A33).
- **"It's as safe, and I can see why."** The proof, the written meaning and the list of trusted code are public ([C01](work/C01.md), [C02](work/C02.md), [H03](work/H03.md)).
- **"It can do the low level work."** Bare chips, drivers, atomics and a Linux module ([P09](work/P09.md), [D10](work/D10.md), [K01](work/K01.md), [K03](work/K03.md)).
- **"It won't break under me."** Upgrades are checked before they happen and can be undone ([P03](work/P03.md)).
- **"My tools work."** Editor, debugger and profiler on every system ([T06](work/T06.md), [T07](work/T07.md), [G10](work/G10.md)).
- **"It gives me something Rust can't."** Replay, forks, one code for every chip and instant edits ([W01](work/W01.md), [W03](work/W03.md), [M01](work/M01.md), [V05](work/V05.md)).

The last one matters most. People move for something new, not for something equal.

**What the rivals look like today.** An [independent review](https://www.bitdoze.com/blood-programming-language/) from late December 2026 measured Blood's check after a one line edit at 88 ms on a small project. Its [release notes](https://blood-lang.org/changelog) up to 0.0.26 list several memory safety fixes, breaking changes in most releases, and name no completion, rename or formatter. Rust's own surveys say about 45% of people who stopped using it [gave compile time as one reason](https://blog.rust-lang.org/2025/09/10/rust-compiler-performance-survey-2025-results), and just over 74% of people in its [2026 debugging survey](https://blog.rust-lang.org/2026/09/07/rust-debugging-survey-2026-results/) named poor display of values. In August 2026 a [Rust package's build script](https://blog.rust-lang.org/2026/08/20/supply-chain-attack-on-arrayref/) downloaded malicious code. Zig [rebuilds its own compiler](https://ziglang.org/devlog/2026/) in 228 to 288 ms after an edit and leaves memory safety to the programmer. Read these again before any comparison is published, because rivals move.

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

## The biggest risks

1. **Agents build faster than they can check.** This is the largest one, and it already happened: features landed while 43 unsafe programs passed. *What removes it:* R19, an independent reviewer for each order, planted faults that test the reviewers (A45), the merge queue and rule 6.
2. **The language grows until nobody can hold it in their head.** *What removes it:* one way to do each thing, the fresh agent exam in [H05](work/H05.md), and a rule that a new form must remove an old one or raise the exam score.
3. **The exact GPU bet fails.** *What removes it:* it is tested first, and the CPU, replay and size strengths don't depend on it.
4. **Foundations change under the tracks.** *What removes it:* the shared interfaces in [H02](work/H02.md) and the split of the giant files before language work starts.
5. **Good engineering and no users.** *What removes it:* the Rust and Blood paths, ready packages and a playground that shows replay in the first minute.

## Running the swarm

### Five stages

A stage describes progress. It never holds work back. An agent waits only for the orders that its own order names. There are no dates.

| Stage | What happens | Orders |
| --- | --- | --- |
| 1. Repair and prepare | Every 0.0.10 repair, the nine experiments, the shared interfaces, the exam and the judges. It ends with R19, the repaired base. | 38 |
| 2. Lay the foundations | Split the giant files, finish the function contract, ownership, tasks, packages and the compute graph. | 30 |
| 3. Build the engines and services | Fast edits, exact GPU, replay across cores, durable services, bare metal and the first applications. | 70 |
| 4. Build the products and prove them | Applications, live updates, forks, kernels, translators, Slime in Slime and moving real code. | 36 |
| 5. Drive every target home and decide | The moonshot column, the full package and the decision on one commit. | 3 |

**34 orders have no prerequisites:** [R01](work/R01.md) · [R02](work/R02.md) · [R03](work/R03.md) · [R04](work/R04.md) · [R05](work/R05.md) · [R07](work/R07.md) · [R12](work/R12.md) · [R06](work/R06.md) · [R08](work/R08.md) · [R09](work/R09.md) · [Q01](work/Q01.md) · [H01](work/H01.md) · [H02](work/H02.md) · [E01](work/E01.md) · [E02](work/E02.md) · [E03](work/E03.md) · [E04](work/E04.md) · [E05](work/E05.md) · [E06](work/E06.md) · [E07](work/E07.md) · [E08](work/E08.md) · [E09](work/E09.md) · [H03](work/H03.md) · [H04](work/H04.md) · [H05](work/H05.md) · [H06](work/H06.md) · [H07](work/H07.md) · [F01](work/F01.md) · [R11](work/R11.md) · [R13](work/R13.md) · [R14](work/R14.md) · [R15](work/R15.md) · [R16](work/R16.md) · [R17](work/R17.md). 31 of them can run side by side. The rest share a file with one of those and follow it.

**The longest chain** is 21 orders: R06 → R10 → R19 → H08 → L01 → L04 → L06 → G01 → G02 → G03 → G07 → G08 → G10 → T05 → F03 → Q05 → Y11 → Y12 → Z06 → Q09 → Q10. Put the strongest agents there, because every other track can catch up and this one can't.

### Start assignments

**First establish the immutable comparison point.** Assign R01 to capture the baseline, R02 to own old and held-out fixtures and Q01 to own comparisons. They can work independently. Keep implementation and independent evaluation in separate workspaces. Have F01 define the product oracle using only the agreed contract.

**Give the first available implementation capacity to R03, R04, R05, R07 and R12.** They cover the most consequential correctness and data-loss risks. R06 restores web packages. R08 and R09 isolate runtime progress by engine. R11, R13–R17 cover numbers, compiler tools, packaging, network evidence and silent syntax errors. R10 and R18 need earlier repairs. R19 consolidates them.

**Beside the repairs** run H01–H07 and E01–E09. All but H05 have their own branch, `v0.1.0/next`, and touch no repair file. H05 freezes the exam that R19 waits for. **After the repair decision** launch H08–H15 first, because they split the largest files. Then launch L01, S01, B01 and P01 as their own prerequisites open. Let the semantic contracts unlock the optimizer, runtime, tooling, packages and GPU paths. Create independent public interfaces before specializing targets. Bring the scalar application up first. Deliver small end-to-end results through the graph, then run the cross-cutting checks at Q10. An earlier certificate becomes stale if its inputs change.

| Lane | Work orders | Purpose |
| --- | --- | --- |
| Repair the foundation | R01–R19 | Eliminate known correctness failures and preserve every prior working case. |
| Groundwork for the swarm | H01–H15 | Fix the seams, split the giant files and build the judges before many agents build at once. |
| First experiments | E01–E09 | Answer the nine riskiest questions early, each with a small test and a fallback, so no later work rests on hope. |
| Language and memory | L01–L13 | Prove reusable ownership, effects and costs across package boundaries. |
| Library and language depth | D01–D10 | Fill the gaps in everyday language and library use that neither a small tool nor a large service should hit. |
| Meaning and proof | C01–C06 | Turn promises about safety into something a machine checks. |
| Concurrency and services | S01–S08 | Keep workers available and durable operations correct under pressure. |
| CPU, GPU and real-time computing | G01–G12 | Run one checked algorithm on the best legal hardware. |
| Compiler speed and footprint | B01–B05 | Make changes cheap and ship only what a program needs. |
| Replay and developer tools | T01–T09 | Locate the first wrong decision and keep a test that catches it. |
| Packages, systems and interop | P01–P10 | Replace a module safely, then support entire applications and devices. |
| Speed engines | V01–V05 | Make the compiler and the code it produces the fastest there is. |
| Exact GPU and models | M01–M04 | Give the same answer on every chip, then learn on top of it. |
| Real applications | X01–X10 | Prove the public interfaces through demanding products. |
| Dispatch Live | F01–F04 | Combine portable compute, durability and replay in one experiment. |
| Developer experience and adoption | Y01–Y12 | Make project creation, delivery and long-term ownership worth switching for. |
| Bare metal and kernels | K01–K03 | Go where only C and Rust go today. |
| Time machine | W01–W07 | Record, rewind, fork and update running programs. This is what no rival can copy quickly. |
| Independent qualification | Q01–Q10 | Measure fairly and decide on a single reproducible candidate. |
| Beyond the first replacement | Z01–Z06 | Move other languages over, write Slime in Slime and drive every stretch target. |

### Coordination contract

- Each work order has one owner, an independent reviewer, exclusive coordination keys, source landmarks, prerequisites and a proof. Keys protect shared design decisions. Landmarks are starting points. Claim the exact proposed files before writing. Serialize overlapping files, build outputs and shared schemas even when keys differ.
- Keep one immutable source reference, a dedicated isolated worktree for each active owner and one integrator. Do not edit the v0.0.9 reference, existing main checkout or another agent’s files. Preserve the original regression cases, benchmark budgets and user changes.
- Split large briefs by backend, operating system or fixture under the same acceptance contract. Admit one owner for the public interface and one independent reviewer for each proof. A parent stays open until every required child has evidence. Never count a draft, plan or mock as implemented.
- Land a failing case or independent expectation before the repair. Include a working control. Test the narrowest relevant layer, the affected vertical and the necessary cross-target matrix. Re-run the combined suite on each proposed integration candidate.
- Standard evidence consists of source commit, build ID, toolchain, target, device, command, seed, input digest, expected and actual outcomes, raw logs, before and after resource counts, failure classification and independent reviewer. Keep the files reproducible and free of secrets.
- The owner may propose a contract change with a counterexample. Independent review and an explicit decision must precede changing a frozen contract. Forbidding a valid program, ignoring a test, widening a tolerance, raising a quota, auto-cloning, adding spare workers to hide starvation or silently substituting CPU execution all fail review.
- Review states are **pass**, **fail**, **blocked** and **inconclusive**. Only pass unlocks dependent work, with one exception. When everything agents can do has passed review and only a named check for people, hardware or money is missing, the order is recorded as **open**. Its dependents may start so the swarm never stalls. It is never counted as passed and it blocks the final decision. A target that was really tried and missed is recorded the same way, needs two independent reviewers and waits for the project owner. A proposed v0.1.0 candidate is on hold until Q10. A green engineering decision does not authorize release, tagging, package publication or deployment.

### Trace the 28 inherited tickets

Keep each inherited ticket open until its original proof and the new regression controls pass on the same source. Preserve the original ticket numbers when collecting results.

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

## Beyond the first replacement

These seven directions were first meant for later. All seven are now part of v0.1.0 and have their own work orders. The entry criteria still hold.

| Direction | Begins once | Proof worth pursuing |
| --- | --- | --- |
| Self-host the complete compiler<br>[Z03](work/Z03.md) [Z04](work/Z04.md) [P10](work/P10.md) | P10 passes with independent verification | Reproducible stage-two and stage-three output, independent bootstrap path, complete regression suite and competitive rebuilds |
| Kernels, drivers and operating systems<br>[K01](work/K01.md) [K02](work/K02.md) [K03](work/K03.md) | L13 and P09 prove trusted primitives and interrupts | Boot a Slime kernel component, run a real device driver with bounded DMA and recovery, verify lifetime and layout obligations through host integration |
| Heterogeneous clusters and accelerators<br>[M04](work/M04.md) | S08 and G09 prove network and device recovery | A typed graph spans CPU, multiple GPUs and a separate machine, recovers a worker loss, enforces placement and exposes all communication costs |
| Larger scientific and ML applications<br>[M02](work/M02.md) [M03](work/M03.md) [M04](work/M04.md) | G12 and X09 prove portable numerical behavior | Automatic differentiation and distributed training over the same graph, numerical validation against independent implementations and measured end-to-end throughput |
| Formal confidence<br>[C02](work/C02.md) [C05](work/C05.md) [M01](work/M01.md) [Q02](work/Q02.md) | L12, S01 and Q02 establish executable semantics | Mechanized proofs for core ownership and task progress under explicit assumptions, certified transformations and independent checking of supported device kernels |
| Ecosystem depth<br>[Q06](work/Q06.md) [Y11](work/Y11.md) A39 | P03, P05, P06 and Q06 demonstrate adoption | External maintainers own production libraries and support downstream users through upgrades. Measure compatibility breaks, migration effort, reverse dependencies and resolved incidents |
| Migration at product scale<br>[Z05](work/Z05.md) A42 | Multiple independent component migrations remain in use | Replace a whole existing production application incrementally, preserve its service and maintenance objectives through rollback and upgrade, and document every remaining reason to keep another language |

The lasting measure of success is a team keeping Slime after it has shipped, debugged, upgraded and maintained a real product. Measure where a switch still hurts and let those results choose the next work.

## Work orders

Each brief states the required result, the proof and the affected source landmarks in the reference checkout. The IDs are stable. Prerequisites govern order. Use the nearest relevant scorecard rows plus every inherited contract. Keys reserve shared design decisions across agents.

### R · Repair the foundation

Eliminate known correctness failures and preserve every prior working case.

#### R01 · Freeze the candidate and wire CI

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  ci

Record the actual base, provenance of previous fixes, tool and runner versions, direct dependency hashes, release budgets and original results. Enable branch checks and manual Linux qualification without invoking publication. Make every assigned job report its commit and exit status.

**Proof**  A real integration commit triggers the intended tests. Inject one failed job, one missing result, a stale commit and an unexpected skip. All four block promotion. Normal worktree checks preserve existing changes.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Make GitHub test the exact commit we would ship.** Run the full job set on every push to `v*/integration` and `release/**`, on Linux, macOS (Intel and Apple silicon) and Windows. Publish one result file that names the commit, each job, each count and each skipped test. A skipped or missing job counts as red.

*Attack it with:* Push a commit with one deliberately broken test on each system and see three red results; revert and see three green ones.

*Finished when:* Every job reports on one commit id on every system. The result file is attached to that run and lists each red job, each count and each skip by name, so nothing is silently missing. All green is the exit condition of R19.

**Start in**  `.github/workflows/ci.yml` · `.github/workflows/qualify-linux.yml` · `tools/ci.sh`

#### R02 · Capture the failure corpus

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  fixtures

Import the accompanying reproductions as data, inventory the earlier Linux 1,167-case corpus, identify duplicates and freeze expected diagnostic, span, output and final state. Separate a private holdout. Preserve original and reconstructed everyday sets separately.

**Proof**  Prove which baseline each counterexample fails on. The supplied invalid programs run through check only. Include a valid counterpart per rejected pattern. Missing original cases are listed by source and cannot be silently replaced by generated ones.

**Needs outside help to finish**  **People.** The original 1,167 ownership cases and original everyday tasks, if the project owner still has them. Rebuilt ones are scored separately.

**Start in**  `bench/v009/everyday` · `crates/slime-cli/tests/owner_moves.rs` · `crates/slime-lower/tests`

#### R03 · Track text through every write and move

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  loans

Replace push-specific tracking with typed storage and transfer summaries. Propagate source owners through insert, indexed writes, entry APIs, split and lines, helper effects, fields, nested aggregates, closures, branches and values exiting loops. Compute to a fixed point and end loans on their last reachable use.

**Proof**  Reject loop-break and entry owner moves and all stored-text mutations at their actual conflicts. Preserve last-use, overwrite and disjoint branch controls. Report every missing case in the Linux matrix. Never force a clone. Pair each owner and view source with assignment, take, return, nested literal, spawn, branch, match, collection insertion and captured closure escape.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Close the borrowed text hole.** `collections.rs` follows a borrow only through `push`. Replace the method list with one rule: any argument that carries a loan, stored through any `mut` receiver, extends that loan to the receiver. Cover `insert`, index and map assignment, `or_insert`, helper functions, struct fields and nested containers. Derive the rule from signatures so a new method can't be forgotten.

*Attack it with:* All 1,167 unsafe ownership cases (43 are still accepted on Linux, most of them through this hole), each paired with a valid twin that must still compile. The three programs in `evidence/0.0.10/check-only` become permanent tests that must be refused. They are only ever checked, never run.

*Finished when:* 1,167 of 1,167 unsafe cases refused, every valid twin accepted, and no VM panic from any source program.

**Start in**  `crates/slime-check/src/collections.rs` · `crates/slime-check/src/views.rs` · `crates/slime-check/src/checker.rs`

#### R04 · Repair reborrows and overlapping places

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  mir-loans

Follow inherited origins to the root while distinguishing authorized reborrows, comparator parameters, disjoint fields and independent overlapping writers. Trace the erroneous sort call back to its generated MIR places.

**Proof**  Both supplied sorts, direct indexing, get_mut, first_mut, mutable iteration and disjoint rename pass. Compare stable sorted contents against a reference. Overlapping mutation and owner move remain illegal. Run t06_repo_bench and lists_maps_closures unchanged.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Accept the valid programs the checker refuses.** Carry loans through `break` values the way a plain move does. Treat a call on a field of an exclusively borrowed row as a reborrow of that field, not a second borrow of the row.

*Attack it with:* Two programs that are wrongly refused today, plus 200 generated valid variants, and the full unsafe set from R03 rerun after every change. The first hands borrowed text out of a loop: `fn first(o: str) -> str { let r = loop { break o }  r }`. The second sorts a field of a borrowed row: `for mut t in teams { t.names.sort_by(...) }`.

*Finished when:* All valid variants accepted with zero unsafe case newly accepted.

**Start in**  `crates/slime-mir/src/ownership.rs` · `crates/slime-mir/tests/passes.rs` · `crates/slime-lower/tests/t06_repo_bench.rs`

#### R05 · Keep temporary text alive

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  lower-text

Specify when intermediate containers and backing buffers drop. Extend storage through the final consuming expression with explicit cleanup on success, early return and trap.

**Proof**  Direct lines()[1] prints two. A copied item from split survives cleanup. Compare named and inline forms with empty fields, Unicode, chaining and repeated calls on VM, JIT and native. No leaked temporaries under native memory checks.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Keep temporary text alive long enough in native builds.** Give every temporary a drop point at the end of its enclosing statement, or later when a live slice depends on it. Decide this once in the shared lowering so no backend can differ.

*Attack it with:* Every text method that returns a slice, called on a temporary, in each expression position, on VM, JIT, native and Wasm, with the address sanitizer on native.

*Finished when:* Zero differences and zero sanitizer reports across the whole matrix.

**Start in**  `crates/slime-lower/src/text.rs` · `crates/slime-lower/src/mir_lower.rs` · `crates/slime-llvm/src/native_memory.rs`

#### R06 · Restore HTTP packages and accurate diagnostics

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  http-lib imports

Use a scoped borrow at the actual HTTP write. Define the library edition independently of the importing file and preserve source identities through linking and diagnostics. Avoid owned copies and blanket relaxations.

**Proof**  Both editions import the library as a file and package. The Shop build succeeds. Partial writes and retries preserve bytes. All ten affected Mac checks pass. An intentionally bad library location resolves to library source instead of blank Shop line 1024.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Let packages use std.http.** The cause is located: `parse_std_module` in `crates/slime-hir/src/std_imports.rs` parses standard modules with the default edition. Check each module under its own edition and carry the edition with the module, never with the build.

*Attack it with:* Every std module imported by a package of each edition, plus the order service and Shop.

*Finished when:* All std modules compile from both editions.

**Start in**  `std/http.slime` · `crates/slime-hir/src/std_imports.rs` · `crates/slime-pkg/src/linked_source.rs`

#### R07 · Make failed SQLite rows disposable

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  store

Initialize each cell before cleanup can see it and define partial-row destruction for both inline and allocated storage. Check all exits before publishing a row.

**Proof**  Exercise first and later rows just below, at and above the byte ceiling with additional columns, including the supplied 70 MB case. Expect the documented range error, no partial result, clean sanitizer runs, no double cleanup and a subsequent successful query.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Stop the SQLite double free.** Initialise at declaration, use one cleanup label, and record ownership of each buffer in a single struct.

*Attack it with:* Force a failure at every allocation and every SQLite call, with address and undefined behaviour sanitizers on.

*Finished when:* The fault sweep completes with no report, and the server survives each forced failure with a clean error.

**Start in**  `runtime/slime-rt-store/slime_store.c` · `crates/slime-store`

#### R08 · Guarantee native progress with one worker

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  reactor

Park multi-descriptor Net.wait on readiness, message, cancellation and deadline. Close the register-versus-notify race. Keep the explicit one-worker setting and distinguish deterministic embedding mode.

**Proof**  Use one allowed CPU and a true one-worker pool. Health and all six orders succeed, then 10,000 acknowledged requests reconcile to durable receipts. Repeat with 2, 4 and N workers, resets and cancellation. No idle busy loop or minimum-pool workaround.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Don't let one waiting connection starve a small server.** Park the task and return the worker to the pool. Keep the 0.0.10 scheduler; change the wait path: the JIT half is `wait_since` and `wait_for_net` in `crates/slime-cranelift/src/conc.rs`, and the native half is the task runtime under `runtime`.

*Attack it with:* Servers pinned to 1, 2 and 4 cores with idle, slow and busy clients mixed, for a sustained run.

*Finished when:* With one core and 1,000 idle connections, a new request is answered at the same 99th percentile, within 10%, as with none.

**Start in**  `runtime/slime-rt-tasks/slime_tasks.c` · `runtime/slime-rt-io` · `crates/slime-llvm/src/conc.rs`

#### R09 · Admit the next JIT child immediately

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  jit-tasks

Replace full-batch joins with rolling admission. Keep per-child cleanup, inherited capabilities, output order, trap priority and bound accounting correct.

**Proof**  Two and three slots give 42 with deadlines and under an external watchdog without deadlines. Nested groups with one available worker progress. A failed sibling cancels parked work and releases every slot exactly once.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**End the three tasks, two slots deadlock.** Keep `max` as the limit on live children, because `docs/v0.0.10-runtime.md` and existing programs rely on it. Admit the next child the moment a slot frees. If every admitted task is parked on work that only a waiting child could do, with no timer or socket pending, stop with a report that names each task and what it waits for. Offer a separate named limit for tasks running at once. The JIT half is in `crates/slime-cranelift/src/conc.rs`.

*Attack it with:* All dependency graphs of up to six tasks with one to six slots, on every backend that runs tasks.

*Finished when:* Every graph that can finish does, and every true deadlock is reported instead of hanging.

**Start in**  `crates/slime-cranelift/src/conc.rs` · `crates/slime-tasks/src`

#### R10 · Preserve progress under slow HTTP clients

**Prerequisites**  [R06](work/R06.md) · [R08](work/R08.md) · [R07](work/R07.md)  
**Coordination keys**  http-lib order

Separate the listener from bounded connection work and ordered handler replies. Apply backpressure, preserve partial writes and keep handler state safe. Distinguish idle sockets, timed-out uploads and outstanding storage jobs.

**Proof**  A fast request behind two 3 s handlers completes before either and under 100 ms p99 on idle loopback. Incomplete upload gets one complete 504 and commits nothing. Verify keep-alive order, disconnects, 1,000 open clients and a slow reader.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Run HTTP handlers on every core.** Give each connection a task and let the scheduler spread them. Share state only through the existing `Shared` and channel types.

*Attack it with:* One handler that blocks for a second beside 100 fast ones; then sustained load on 1 to 4 cores.

*Finished when:* Fast requests keep their 99th percentile within 10% of the run without the slow one, and throughput grows at least 3 times from 1 core to 4.

**Answer a stalled upload with 504.** Put one deadline on the whole request body and answer 504 when it passes, then close the connection.

*Attack it with:* Stop the upload at each byte boundary of the header and body, with keep-alive on and off.

*Finished when:* Every case ends in a 504 within the deadline and no task or socket is left behind.

**Start in**  `std/http.slime` · `apps/order_service/slime_native/src/main.slime`

#### R11 · Make number display portable

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  format

Specify default shortest round-trip formatting shared by interpolation and direct display. Retain explicit precision, half-even rounding, width, signed zero, subnormals, infinities and NaN policy.

**Proof**  0.001 remains nonzero, finite 1e18 stays finite and 19.995 has the same default spelling. Compare a seeded million bit patterns per width plus hard rounding cases against an independent formatter on every printing backend. Check signed i32 hex width.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Print the same decimal everywhere.** One shortest round trip printer, written once and used by all backends. Fold constants with the same rules as run time, including the standard NaN.

*Attack it with:* All 4.3 billion `f32` values, 1 billion random and all edge `f64` values, read back to the same bits; then the generator from H07 on every backend.

*Finished when:* Zero differences in text or bits.

**Start in**  `crates/slime-lower/src/fmt.rs` · `crates/slime-llvm/src/print.rs` · `crates/slime-math`

#### R12 · Make text editing lossless

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  desktop notes

Return required clipboard capacity, retry exact boundaries and validate complete UTF-8. Stream file reads to EOF or report an explicit size limit. Preserve true names and dirty state. Implement grant-scoped atomic replacement with error recovery and Save, Discard, Cancel flows.

**Proof**  Round-trip 4,095, 4,096 and 4,097 byte pastes ending in a multibyte character, and files on both sides of 4 MiB. Inject short write, disk full, cancel, new, close and interrupted save. Old contents or fully saved contents always survive. No ambient file access.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Protect notes and pasted text.** Save by writing a sibling file, flushing it and renaming it, and clear the unsaved mark only after that succeeds. Ask before replacing unsaved work. Make the clipboard call return the full size and the too small error.

*Attack it with:* Stop the process at every write during a save; fill the disk; paste 0 bytes to 64 MiB with accents and emoji across each boundary.

*Finished when:* After any interruption the file holds the whole old note or the whole new one, and every paste is byte for byte complete.

**Needs outside help to finish**  **Hardware.** A Mac with a keyboard and a second input language for the last paste and typing check.

**Start in**  `runtime/slime-rt-desktop` · `apps/notes/src` · `std/ui.slime`

#### R13 · Repair editor identity after a move

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  index

Translate local IDs with the declaration that owns them. Recompute the minimum affected index when a mapping cannot be established. Restore table completions and generation-safe semantic queries.

**Proof**  Move a generated callback across declarations. Require equal diagnostics, definitions, retain_mut completion, MIR and output from warm and fresh builds. Run the full LSP session and 10,000 mixed edits with zero stale answers or crashes.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Stop the editor crash when code moves.** Store positions relative to their own declaration so moving one changes a single number. Use checked arithmetic for every shift.

*Attack it with:* Random edit scripts of moves, deletes, renames and pastes over every file in the repo, comparing the live result with a clean check after each step.

*Finished when:* 100,000 edits with zero crashes and zero differences from a clean check.

**Start in**  `crates/slime-db/src/index/relocate.rs` · `crates/slime-db/tests/db_suite.rs` · `crates/slime-lsp/tests/lsp_e2e.rs`

#### R14 · Resolve conflicting language and codegen checks

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  conformance

Make Net.wait examples executable. Resolve interpolation and vec3.length contracts. Reconcile fast trig lowering with supported linkers and distinguish trap reporting from unused print helpers. Record the contract and independent proof before adjusting any obsolete assertion.

**Proof**  Run the original test failures and complementary public programs. Preserve valid-code fix idempotence, exact math, no unreachable I/O payload and readable traps. Require runtime behavior and linked artifact inspection beyond string matching.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Fix every remaining failing test.** Give each failure one line in a ledger: cause, fixing commit, test. No failure may be skipped, muted or have its expectation loosened without a written reason.

*Attack it with:* The failures named for this order, three times on each system where they appeared.

*Finished when:* Each named failure passes in all three runs, has its line in the ledger, and nothing else got worse. R19 then runs the whole suite nine times.

**Start in**  `contracts/v007_ops.toml` · `crates/slime-cli/src/fix.rs` · `crates/slime-cli/tests/city_diagnostics.rs` · `crates/slime-llvm/tests` · `crates/slime-lower/tests/print_parity.rs`

#### R15 · Restore reproducible kits and locked builds

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  dist

Review and regenerate stale locks with the candidate. Identify compressed contributions in the full SDK, remove duplicate content and unreachable code, and retain examples, runtime, bindings, notices and offline use.

**Proof**  All 62 archived example packages check with their intended locks. Specializations passes. Both primary kits extract, build Dispatch offline and roll back. Full SDK below 10,000,000 B, development kit below 15 MiB. The observed 10,361,714 B SDK needs at least 361,715 B saved.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Fix every remaining failing test.** Give each failure one line in a ledger: cause, fixing commit, test. No failure may be skipped, muted or have its expectation loosened without a written reason.

*Attack it with:* The failures named for this order, three times on each system where they appeared.

*Finished when:* Each named failure passes in all three runs, has its line in the ledger, and nothing else got worse. R19 then runs the whole suite nine times.

**Bring the offline kit under its size limit.** Ship symbols separately, drop duplicate runtime archives and compress once. Keep every feature.

*Attack it with:* Build a project offline from the finished kit on each system.

*Finished when:* Every kit is under its existing limit and builds the full example set offline.

**Start in**  `packages/stream_parser/slime.lock` · `apps/life_of_jesus` · `tools/dist/package-kit.sh` · `tools/dist/pack_archive.py`

#### R16 · Explain the Mac connection timeout

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  tcp-evidence

Preserve raw traces. Correct the fifth-trial attribution using alternating order and worker evidence. Include binary identity, socket state, queue depth, worker count and phase before failures. Compare prior build alone and paired controls on Mac and Linux.

**Proof**  Run five baseline-only repetitions and matched back-to-back and spaced 256 and 4,095-reader comparisons. Reconcile every echo, EOF, join and fresh connection. Attribute any delay with independent observations. Require a regression fix or demonstrated external condition with exact limitations.

**Needs outside help to finish**  **Hardware.** A Mac, because the delay was only seen there.

**Start in**  `bench/v010/README.md` · `bench/v010/parked_readers.py` · `bench/v010/paired-timeout-macos-arm64.json`

#### R17 · Eliminate silent language errors

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  syntax

Resolve next-line unary minus ambiguity and ensure no expression silently disappears. Distinguish executable, library and test entry contracts. Align parser, formatter, checker and actual build.

**Proof**  Cover minus with whitespace, comments and parentheses. Assert output or an actionable error. Reject a missing main in an executable, accept valid libraries. Format twice and compare behavior. No empty successful binary.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Fix every remaining failing test.** Give each failure one line in a ledger: cause, fixing commit, test. No failure may be skipped, muted or have its expectation loosened without a written reason.

*Attack it with:* The failures named for this order, three times on each system where they appeared.

*Finished when:* Each named failure passes in all three runs, has its line in the ledger, and nothing else got worse. R19 then runs the whole suite nine times.

**Start in**  `crates/slime-syntax/src` · `crates/slime-hir/src` · `crates/slime-cli/tests/ticket03_no_silent_programs.rs`

#### R18 · Make diagnostics and speed checks enforceable

**Prerequisites**  [R01](work/R01.md) · [R14](work/R14.md)  
**Coordination keys**  lint perf-guard

Clear strict workspace lint findings with justified local changes. Bind the exam to passing IDs and exact hashes. Compare measured and skipped repairs separately. Track Shop cache bytes by dependency and remove duplicate persisted data.

**Proof**  Strict workspace Clippy passes with all targets. One changed answer or missing baseline makes CI fail. Reproduce the reported 16% cache growth against the 15% cap and return within budget. Diagnose 5.27× ownership timing under controlled load and meet the existing 5× bound.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Meet the speed and size guards.** Use the size ledger to find what grew, share repeated cleanup code, and remove the cause of the cache growth. Do not raise a limit.

*Attack it with:* The existing guards, run on a quiet machine with at least 10 alternating pairs.

*Finished when:* Every guard passes with its limit unchanged.

**Start in**  `tools/ci_perf_guard.py` · `crates/slime-mir/src` · `crates/slime-io/tests` · `bench/v009/everyday/run_exam.py`

#### R19 · Freeze a trustworthy integration base

**Prerequisites**  [R01](work/R01.md) · [R02](work/R02.md) · [R03](work/R03.md) · [R04](work/R04.md) · [R05](work/R05.md) · [R06](work/R06.md) · [R07](work/R07.md) · [R08](work/R08.md) · [R09](work/R09.md) · [R10](work/R10.md) · [R11](work/R11.md) · [R12](work/R12.md) · [R13](work/R13.md) · [R14](work/R14.md) · [R15](work/R15.md) · [R16](work/R16.md) · [R17](work/R17.md) · [R18](work/R18.md) · [D01](work/D01.md) · [H05](work/H05.md)  
**Coordination keys**  integration

Collect the entire repaired baseline on one commit, including regressions discovered during this work. Keep branch 0.0.9 intact. No publication is implied. Freeze public behavior and available reference binaries for every subsequent lane.

**Proof**  Zero unexplained red checks, all 21 Mac failures and Linux failures reconciled individually, focused controls and complete corpus verified, strict lint and clean package checks pass. No weakening of any previous passing control. Record unresolved external prerequisites as blocked.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Fix every remaining failing test.** Give each failure one line in a ledger: cause, fixing commit, test. No failure may be skipped, muted or have its expectation loosened without a written reason.

*Attack it with:* The full suite on Linux, macOS and Windows, three times each, to expose flaky tests.

*Finished when:* Zero failures and zero unexplained skips in nine full runs.

**Qualify the repaired base.** Take one commit and run every repair check on it. A fix makes a new candidate and starts the run again. This is an internal gate for the repaired base: no tag, no release and no 0.0.10 publication.

*Attack it with:* The full matrix, sustained load, the fault sweeps and the installer walk on the same commit.

*Finished when:* Every line of the repair stage is green on one commit id, and feature work may then merge on top.

**Needs outside help to finish**  **Hardware.** A Mac run of the repaired base. Hosted Mac runners cover most of it.

**Start in**  `HANDOFF.md` · `tools/ci.sh` · `.github/workflows`

### H · Groundwork for the swarm

Fix the seams, split the giant files and build the judges before many agents build at once.

#### H01 · Run a merge queue many agents can share

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  merge-queue

The assignment ledger and claims already work through `docs/v0.1.0/swarm.py`. Add what a busy swarm needs next: a merge queue that rebases, runs the gate on the merged result and lands one change at a time, and a writer for shared module lists and lock files so no order edits those by hand. Bisect a red batch automatically and hand the failure back to its owner.

**Proof**  Simulate 200 agents with random overlaps, crashes, stale branches and abandoned claims. Finished when: no two live claims overlap, no unready order is handed out and the main line never goes red in the simulation.

**Start in**  `tools/ci.sh` · `.github/workflows/ci.yml`

#### H02 · Agree twelve shared interfaces first

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  interfaces

Write 12 short contracts, each with types, an example and a tiny stub: MIR 2, effect rows and providers, trait identity, compile-time reflection, record format 2, snapshot format, kernel IR, task runtime, diagnostics, package manifest and grants, platform host, and compiler queries. Changing one later needs a version bump and a converter.

**Proof**  Two agents who have not spoken each build one side of every stub; the halves must work together. Finished when: All 12 pairs connect on the first join.

**Start in**  `docs/architecture.md` · `crates/slime-mir/src/ir.rs`

#### H03 · Write down exactly what a Slime program means

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  core-semantics

Write a small core language, Core Slime, with moves, views, loans, effects, traps and tasks. Implement it as a plain, slow interpreter that shares no code with the compiler, and state the same rules in Lean 4.

**Proof**  Run generated programs, from H07 as it grows and from a small hand-written set before that, through the interpreter and every backend. Finished when: every row of the feature table H04 translates to Core Slime, and one million generated programs agree with it.

**Start in**  `docs/spec` · `docs/v0.0.8-semantics.md`

#### H04 · Keep one table of what works where

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  feature-table

One row per language feature and library operation, one column per backend, each cell a runnable program marked works or refused with an error code. Nothing else is allowed. Generate the docs table from it.

**Proof**  Every cell runs on every commit. Finished when: every feature and library operation has a row, every spec rule links to at least one row, and every cell that passes the check but fails to build is recorded with an owner. V01 brings that last count to zero.

**Start in**  `contracts/v007_ops.toml` · `docs/spec` · `bench/v008/conformance`

#### H05 · Freeze Slime's own final exam

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  final-exam

Freeze 200 programs people really write, with inputs, outputs and limits on time, memory and size: tools, servers, games, kernels, device drivers, apps, data jobs and models. Forty are ports of common Rust program shapes. The questions are the project's own; no outside benchmark decides whether Slime is good. A fresh agent with only the docs writes each answer, so the exam also measures how learnable Slime is.

**Proof**  Each answer is checked by a hidden test set written by a different agent and kept out of implementation workspaces. Finished when: the exam is frozen by hash before R19 is accepted, so before any language work starts, with a first honest score.

**Start in**  `bench/v009/everyday`

#### H06 · Build a speed lab that can't fool us

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  speed-lab

Track compile time, run time, memory, binary size, energy where the chip reports it, and growth curves. Alternate old and new builds, and report a range instead of one number. Compare with Rust versions of our own programs only.

**Proof**  Plant a 2% slowdown and a quadratic loop and see both caught. Finished when: Both are caught in 20 of 20 tries, with no false alarm in 100 unchanged runs.

**Start in**  `tools/ci_perf_guard.py` · `bench/v008/manifest.toml`

#### H07 · Write a generator for whole Slime programs

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  whole-generator

Generate typed programs that use every feature: ownership, views, closures, generics, traits, collections, text, tasks, effects, numbers and GPU kernels. Each program comes with an oracle: same answer on every backend, and no trap that the generator did not plan. A second mode plants one ownership error and expects a refusal. Shrink failures automatically.

**Proof**  Break each compiler pass on purpose in 200 ways and count how many the generator catches. Finished when: at least 95% of planted faults are found and every feature in the H04 table is reached. T08 grows this into the full language test engine.

**Start in**  `bench/v008/oracle` · `crates/slime-cli/src/prop_test.rs`

#### H08 · Split the checker so eight tracks can work

**Prerequisites**  [R19](work/R19.md) · [H01](work/H01.md) · [H02](work/H02.md) · [H04](work/H04.md) · [H07](work/H07.md)  
**Coordination keys**  split-checker

Move code without changing it into `traits/`, `generics/`, `effects/`, `numeric/`, `errors/`, `iteration/`, `closures/`, `layout/` and `calls/`. Each folder exposes one entry and its own tests.

**Proof**  The full suite, plus byte for byte equal diagnostics and MIR on every Slime file in the repo. Finished when: no file is over 1,500 lines, output is identical and nothing is more than 2% slower.

**Start in**  `crates/slime-check/src/checker.rs`

#### H09 · Split lowering and MIR

**Prerequisites**  [R19](work/R19.md) · [H01](work/H01.md) · [H02](work/H02.md) · [H04](work/H04.md) · [H07](work/H07.md)  
**Coordination keys**  split-lowering

Split by construct: `calls/`, `iter/`, `text/`, `numeric/`, `conc/`, `gpu/`, `patterns/`, and in MIR `borrow/`, `ops/`, `passes/`, `limits/`.

**Proof**  As H08, comparing MIR and all backend output. Finished when: no file is over 1,500 lines and MIR is identical for the whole repo.

**Start in**  `crates/slime-lower/src/mir_lower.rs` · `crates/slime-mir/src/ownership.rs`

#### H10 · Split the native backend

**Prerequisites**  [R19](work/R19.md) · [H01](work/H01.md) · [H02](work/H02.md) · [H04](work/H04.md) · [H07](work/H07.md)  
**Coordination keys**  split-native

Split into `ops/`, `facts/`, `simd/`, `profile/`, `calls/` and `runtime/`.

**Proof**  As H08, comparing object files. Finished when: no file is over 1,500 lines and objects are identical.

**Start in**  `crates/slime-llvm/src/emit.rs`

#### H11 · Split the VM and JIT

**Prerequisites**  [R19](work/R19.md) · [H01](work/H01.md) · [H02](work/H02.md) · [H04](work/H04.md) · [H07](work/H07.md)  
**Coordination keys**  split-vm-jit

Split by the same operation groups as H09 so one operation has the same place in every backend.

**Proof**  As H08, comparing results and traps. Finished when: no file is over 1,500 lines and behaviour is identical on the generator corpus.

**Start in**  `crates/slime-vm/src/vm.rs` · `crates/slime-cranelift/src/lower.rs`

#### H12 · Split the parser and name resolution

**Prerequisites**  [R19](work/R19.md) · [H01](work/H01.md) · [H02](work/H02.md) · [H04](work/H04.md) · [H07](work/H07.md)  
**Coordination keys**  split-parser

Split by item, type, pattern, statement and expression, with one folder per language form under `forms/`, so two orders that add syntax never share a file. Keep one token table with one standing owner.

**Proof**  Round trip every file, plus a parser fuzz run. Finished when: No file over 1,500 lines, identical trees and no crash in one billion fuzz executions.

**Start in**  `crates/slime-syntax/src/parser.rs` · `crates/slime-hir/src/lower.rs`

#### H13 · Split the command line tool

**Prerequisites**  [R19](work/R19.md) · [H01](work/H01.md) · [H02](work/H02.md)  
**Coordination keys**  split-cli

Give each command its own folder with one declaration for its name, options, JSON output and help. Generate the help and the agent tool list from that.

**Proof**  Golden help and JSON output for every command. Finished when: Adding a command changes no existing file.

**Start in**  `crates/slime-cli/src/commands.rs`

#### H14 · Split the C runtimes and set their edge

**Prerequisites**  [R19](work/R19.md) · [H01](work/H01.md) · [H02](work/H02.md)  
**Coordination keys**  runtime-contracts

About 28,200 lines of C, plus 8,100 lines of its tests, sit beneath safe programs and are linked only when used. Split them by service. Give each function a contract in one shared header: who owns each pointer, what each error means, which thread may call it. Generate the Slime side of the binding from the contract.

**Proof**  Address, thread and undefined behaviour sanitizers on every runtime test on every commit. Finished when: Every exported function has a contract, and the three sanitizers are clean.

**Start in**  `runtime/slime-rt-c` · `runtime/slime-rt-tasks` · `runtime/slime-rt-store`

#### H15 · Hunt for bugs without pause

**Prerequisites**  [R19](work/R19.md) · [H03](work/H03.md) · [H06](work/H06.md) · [H07](work/H07.md)  
**Coordination keys**  bug-hunt

Run the generator, parser and format fuzzers, sanitizer builds, the interpreter comparison and the crash sweeps on the newest commit for as long as the swarm works. Shrink each new failure, match it against known ones, trace it to its commit and file it as a failing test with an owner. Test the reviewers too: slip changes with a planted fault into the review queue on throwaway branches that can never reach a shared branch, and count how many are returned.

**Proof**  Plant one fault a day in a private copy and measure how fast it is found. Then 200 planted review faults of ten kinds, such as a lost case, a weakened check, a hidden copy and a silent fallback. Finished when: Planted faults are found before 100 more changes land, and no known failure is ever untracked. At least 95% of the planted review faults are returned, and each one that slipped through adds a line to the review guide.

**Start in**  `crates/slime-replay/src/prop.rs` · `tools/check_jit_asan.sh`

### E · First experiments

Answer the nine riskiest questions early, each with a small test and a fallback, so no later work rests on hope.

#### E01 · Can a GPU match the CPU bit for bit at a fair price?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e01

Question: WebGPU allows division to be off by 2.5 units in the last place, lets tiny numbers become zero and lets the compiler reorder sums. Can Slime correct that cheaply? First experiment: run a million pairs through add, multiply, divide, square root and fused multiply on each kind of chip, count the differences and time the correction. Start with a software device for the method. Fallback: between 1.3 and 2 times the cost, keep exact mode as the default and publish the price per operation. Over 2 times, keep exact mode for state that must match, use whole numbers there and stated tolerance elsewhere. The 1.3 times target in M01 stays open either way.

**Proof**  A table of differences and cost per operation and chip, reproduced by a second agent. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Needs outside help to finish**  **Hardware.** Six kinds of graphics chip: NVIDIA, AMD, Intel, Apple, Qualcomm and ARM.

**Start in**  `crates/slime-gpu` · `docs/v0.3-field-parity-evidence.json`

#### E02 · Can multicore runs replay from lock order alone?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e02

Question: safe Slime has no data races, so is the order of locks, channels and wakes the only missing input? First experiment: log only channel, lock and wake order in the order service on 4 cores and replay 1,000 runs. Fallback: treat each run that differs as a missing input to find. Per task message logs are the backup.

**Proof**  1,000 replays compared by every output and trap, with each mismatch explained. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Start in**  `crates/slime-replay/src/task_orders.rs` · `apps/order_service`

#### E03 · Can recording cost under two percent?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e03

Question: recording keeps 81 to 92% of full speed today. Can it keep 98%? First experiment: measure the cost of one event in a per core buffer, then multiply by the events in one request. Fallback: keep the full recording ready and record a sample of requests for longer, while T02 keeps the 98% target open.

**Proof**  A cost model within 10% of a measured prototype on the order service, with alternating runs. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Start in**  `crates/slime-replay/src/policy.rs` · `apps/order_service`

#### E04 · Can every edit be answered in ten milliseconds?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e04

Question: `slime check --watch` rechecks everything after a one line edit: about 1,100 ms for 95,000 lines, and its report says `incremental: false`. First experiment: cache results for each function in the 95,000 line program and time one body edit. Fallback: answer types first and borrows a moment later, while V05 keeps the 10 ms target open.

**Proof**  Measured time for a body edit and a signature edit, from the file save to the printed message and timed outside the tool, with zero differences from a clean check over 10,000 edits. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Start in**  `crates/slime-db/src` · `crates/slime-cli/src/test_watch.rs`

#### E05 · Can a machine prove the ownership rules?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e05

Question: can the rules that make Slime safe be written in Lean 4 and proved? First experiment: prove moves and one kind of view, then try to break the proof with the 43 unsafe programs accepted today. Fallback: prove the core and test the translation into it, while C02 keeps the full target open.

**Proof**  The proof builds from clean with no assumed steps, and each of the 43 programs is refused by the model. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Start in**  `docs/spec/02-memory-and-tables.md` · `crates/slime-mir/src/ownership.rs`

#### E06 · Can running code be patched in place on every system?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e06

Question: can one function in a running native program be replaced at once? First experiment: replace one function in a running native program on Linux, Mac and Windows. Fallback: use the fast JIT for development builds on a system that forbids it.

**Proof**  The patched program matches a fresh build over 1,000 edits on each system. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Needs outside help to finish**  **Hardware.** A Mac and a Windows machine, or their hosted CI runners if those allow it.

**Start in**  `crates/slime-cranelift/src` · `crates/slime-llvm/src/driver.rs`

#### E07 · Can ten thousand futures run in one go?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e07

Question: can many copies of one world run packed side by side and still match a lone run? First experiment: pack 1,000 copies of the physics world with SIMD on a plain CPU and compare each with a lone run. Fallback: group copies that take the same path when branches ruin the speed.

**Proof**  All 1,000 copies match their lone runs bit for bit, with the speedup measured. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Start in**  `std/physics2d.slime` · `std/sim.slime`

#### E08 · Can a program pick its fastest chip by itself?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e08

Question: can a simple rule choose between scalar, SIMD, all cores and the GPU? First experiment: time 30 kernels at 10 sizes on two machines and see whether a simple rule picks the winner. Fallback: choose by a short trial run at start.

**Proof**  The rule is scored on kernels and sizes it has not seen, against the best fixed choice. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Needs outside help to finish**  **Hardware.** One machine with a real GPU.

**Start in**  `bench/v008/compute` · `apps/dispatch/compute`

#### E09 · Can Rust become readable Slime?

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  experiment-e09

Question: can real Rust be translated into Slime a person would want to keep? First experiment: translate Slime's own parser crate and run its tests. Fallback: wrap Rust crates through P05 and move only new code if under 60% of functions survive, while Z01 keeps its 90% target open.

**Proof**  The share of functions translated without edits, tests passing, and a second agent's reading score for the result. A clear no with evidence completes this order too. Record the decision, the raw numbers and which later orders it changes. An experiment never counts as the feature.

**Start in**  `crates/slime-syntax/src`

### L · Language and memory

Prove reusable ownership, effects and costs across package boundaries.

#### L01 · Publish one semantic contract per function

**Prerequisites**  [R19](work/R19.md) · [H02](work/H02.md) · [H08](work/H08.md) · [H09](work/H09.md)  
**Coordination keys**  contracts

Define a versioned, canonical summary of reads, writes, consumed places, escaping origins, disjointness, effects, allocation, possible suspension, trap behavior and target availability. Give each fact a source span, certainty and origin. Infer private facts and check public contracts across cycles. Carry Send and Sync obligations across erasure and specialization.

**Proof**  The same facts survive a package boundary, inlining, specialization and watch edit. A body that widens effects invalidates consumers. Mutate one declared fact and require independent MIR rejection. Unknown facts remain unknown.

**Start in**  `crates/slime-check/src/output.rs` · `crates/slime-mir/src/semantics.rs` · `crates/slime-pkg/src/iface.rs`

#### L02 · Make lifetime-free ownership scale

**Prerequisites**  [L01](work/L01.md)  
**Coordination keys**  loans mir-loans

Generalize reborrowing, returning and storing views to nested fields, arrays, closures, iterators, generic functions, tagged variants and dynamic dispatch. Model partial moves, replacement, drop flags, split ranges and loop joins. Keep view, from, mut and take understandable.

**Proof**  Compile a zero-copy packet decoder plus nested record editor without named lifetime parameters. Compare fresh and incremental answers. A finite independent place model must agree on a bounded exhaustive corpus plus 100,000 generated edits. No extra copy, tracing GC or runtime borrow table.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**One borrow checker, on MIR, for everything.** Compute, for each program point, the set of loans each value may carry. Check every read, write, move and drop against it. Loops, `break`, closures, containers, tasks and views all use the same facts. Keep Slime free of lifetime names: when a signature is unclear the error offers the exact `from` to add. Delete the older checks once this one agrees with them.

*Attack it with:* The unsafe set, its valid twins, the generator in both modes, and direct comparison with H03's interpreter, which traps on any use after free.

*Finished when:* 10 million planted errors with zero accepted, and at least 99.9% of valid generated programs accepted.

**Start in**  `crates/slime-check/src/loan_flow.rs` · `crates/slime-check/src/transfer.rs` · `crates/slime-mir/src/ownership.rs`

#### L03 · Make recursive structures ordinary

**Prerequisites**  [L02](work/L02.md)  
**Coordination keys**  loans

Support exclusive projection into Box, replacement and safe iteration over recursive structures. Provide arenas with region-scoped values and generational IDs where stable identity matters. Define sharing, weak links and cycles explicitly.

**Proof**  Build a tree editor, graph and DOM. Update a nested field in place with zero allocations and no clone. Stale handles, overlapping mutation and escaping region views fail. Deep destruction is bounded or iterative, including early exits.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Own trees, graphs and cycles safely.** In-place edits through `Box` paths, weak `Shared`, struct keys in maps, arenas whose handles can't outlive them and a graph type built on checked ids. Teach the ids first; they are safe, compact, copy to the GPU and replay cleanly.

*Attack it with:* A balanced tree, a document with undo, an LRU cache, a scene graph and a compiler IR.

*Finished when:* All five written without `trusted` code, within 5% of the Rust versions in speed.

**Start in**  `crates/slime-check/src/checker.rs` · `crates/slime-lower/src/owned.rs` · `crates/slime-cli/tests/ticket18_language_gaps.rs`

#### L04 · Finish generic interfaces and type inference

**Prerequisites**  [L01](work/L01.md)  
**Coordination keys**  types

Define canonical trait identity, coherence, associated items, defaults, conditional impls, object eligibility and constant-expression normalization. Keep specialization statically dispatched unless dynamic behavior is requested.

**Proof**  Two unrelated libraries implement the same public iterator and storage traits. Generic, specialized and erased APIs produce identical results. Reject ambiguity at both impl spans. Demonstrate no vtable or allocation in a static loop. Nested pattern printing never exposes inference IDs. Reject a nontransferable captured resource behind a generic trait object.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Complete traits.** Default methods, required traits, associated constants, generic methods, blanket implementations with one clear overlap rule, `impl Trait` in arguments and results, and boxed trait objects for any trait that allows them. Say at the call whether it is direct or indirect. Work covers parser, checker, lowering and every backend.

*Attack it with:* A pair of accept and refuse programs for each rule, and ports of the 30 most used trait shapes from our own Rust crates.

*Finished when:* Every row in the conformance table works on every backend, including generic code on the GPU.

**Complete generics without the bloat.** Constant generics with arithmetic, generic associated types, and defaults. Compile one shared body for uses with the same layout, and make a fast copy only where the profile or `@specialize` asks. The size ledger shows each copy.

*Attack it with:* Heavy generic programs with sharing on and off, compared for output, speed and size.

*Finished when:* Generic heavy code is at least 30% smaller than full copying with no measured loss over 2%.

**Start in**  `crates/slime-check/src/ty.rs` · `crates/slime-check/src/t10.rs` · `crates/slime-lower/src/generic_structs.rs`

#### L05 · Unify errors and linear cleanup

**Prerequisites**  [L02](work/L02.md) · [L04](work/L04.md) · [H12](work/H12.md)  
**Coordination keys**  linear

Resolve Result propagation by canonical types and coherent one-hop From conversions. Keep source chains. Track remaining variants after if-let and guarded matches. Model partial initialization, cancellation, early exit and error cleanup without hidden exceptions.

**Proof**  SQLite rows freed inside a matching success arm pass. Genuine unconsumed rows fail. A multi-package config, IO and storage app reports exactly one cause chain. Count resource destruction under every branch, including a failing cleanup.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Errors that explain themselves.** Automatic conversion with `?` between error types, small error sets joined without boilerplate, context added at each level, and a trace of the path an error took. `?` already works when the types match.

*Attack it with:* The order service rewritten with it, and errors injected at every fallible call.

*Finished when:* No hand written conversion remains in our apps, and the success path has no added cost.

**Start in**  `crates/slime-check/src/linear.rs` · `crates/slime-check/src/t10.rs` · `crates/slime-hir/src/lower.rs`

#### L06 · Make resource effects composable

**Prerequisites**  [L01](work/L01.md) · [L04](work/L04.md)  
**Coordination keys**  effects

Propagate capability, allocation and suspension requirements through higher-order code with inferred private rows and explicit exported bounds. Separate a required capability from its provider and grant. Differentiate may-park from worker-blocking and real-time-safe.

**Proof**  One parser works in memory, on a file stream, a network stream and replay. Passing a blocking callback to a real-time caller fails with the full call chain. A generic pure callback adds no capability import.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Finish effects.** User declared capabilities with user written providers, effects as type parameters, narrowing ("may read this folder only"), and all built-in capabilities working. Calls with a known provider compile to direct calls. The recorder hooks in here, so every new capability is replayable from its first day. `println` needs no `uses` today. Give console output a named effect that ordinary programs are granted by default (proposed), and ship the change with the edition rewriter so no program breaks.

*Attack it with:* Run every app with real, memory, recorded and failing providers.

*Finished when:* No operation in std touches the world without an effect, console output included, and a statically known provider costs nothing.

**Start in**  `crates/slime-check/src/t11.rs` · `crates/slime-mir/src/no_alloc.rs` · `crates/slime-cli/src/cap_providers.rs`

#### L07 · Close the value and numerics model

**Prerequisites**  [L01](work/L01.md)  
**Coordination keys**  numeric

Specify widths, casts, shifts, overflow, wrapping, saturating and checked operations, vector lanes, masks, comparison, reduction order and endian conversions. Define strict, reproducible and explicitly relaxed float behavior. Fix literal receiver inference.

**Proof**  Exhaust small integer domains and boundary values. Run the earlier ten-million-value math comparison with independent high-precision references. Exact cases match across profiles and targets. Unsupported semantics route explicitly or fail. No silent reassociation or narrowing.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Every number people need.** `i128`, `u128`, `f16`, `bf16`, exact decimals for money, big integers, and explicit wrapping and saturating types. Keep overflow checks on in release, and remove a check only when the compiler has proved it can't fail.

*Attack it with:* Exhaustive for 8 and 16 bit types, solver backed for wider ones, on every backend.

*Finished when:* Zero differences, and checked integer code in our kernels costs at most 3% over unchecked.

**Start in**  `crates/slime-math` · `crates/slime-lower/src/numeric.rs` · `crates/slime-mir/src/verify.rs`

#### L08 · Make compile-time code predictable

**Prerequisites**  [L04](work/L04.md) · [L06](work/L06.md) · [H12](work/H12.md)  
**Coordination keys**  comptime

Provide typed, hygienic derivation and reflection over fields, tags, layouts and schemas. Bound evaluation by work, memory and expansion depth. Emit origin maps and expansion sizes. Key cached outputs on declared inputs.

**Proof**  Generate codecs, CLI parsers and GPU layouts from one record. A bad generated field blames the declaration. Recursive expansion fails with a finite trace. Reordering unrelated sources leaves byte output stable. No ambient filesystem, clock or network.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Run ordinary Slime while compiling.** `comptime` runs normal Slime on the VM inside the compiler, with no effects allowed, a step budget and full caching. Results are the same as at run time because the semantics are the same. It can read declared files listed in the manifest, whose hashes join the cache key. `usize` follows the target being built, never the host: a value that fits a 64 bit machine and not the 32 bit web is refused when building for the web.

*Attack it with:* Lookup tables, a parser table, a unit system and an embedded asset, each compared with the run time result.

*Finished when:* Any function without effects can run at compile time, with identical bits, and a change reruns only what depended on it.

**Generate code without macros.** A `derive` is a compile-time function from a typed description of a type to typed items. It can't touch files or the network, can't capture names by accident and its output is ordinary source you can open, format and step through. Add typed templates for repeated items. Compile-time field loops over `T.fields` already work and are the base for this.

*Attack it with:* Rebuild JSON, SQL rows, command line options, equality and a small state machine this way.

*Finished when:* Those five derives need no compiler support, and `slime expand` shows code that compiles on its own.

**Start in**  `crates/slime-lower/src/comptime.rs` · `crates/slime-check/src/derive.rs` · `crates/slime-cli/src/specializations.rs`

#### L09 · Complete the everyday library

**Prerequisites**  [L03](work/L03.md) · [L05](work/L05.md) · [L07](work/L07.md) · [S01](work/S01.md)  
**Coordination keys**  stdlib

Turn every requested operation into an executable contract for value, errors, ownership, iterator order, effects and supported targets. Fill missing collection, sort, range, string, bytes, conversion, path, time, process, math and CLI operations. Add OS paths with non-Unicode names, file mappings, child status and signals, bounded pipes, directory notifications, environment, locale, timezone and monotonic time. Document the portable subset separately.

**Proof**  142/142 inherited operations have real behavior tests. Preserve all first-pass IDs and measure 40 separate idiomatic examples with correct outputs. Compile every public example as a file and package. Distinguish built-in implementation modules from user imports. Pass all 40 valid sealed tasks unchanged in VM, JIT and native. Score 40 blind counterparts separately and preserve intended rejections for invalid historical inputs. Recover the missing originals for the historical track.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Finish the standard library and pass all 40 everyday programs.** Finish the 19 missing operations with documented growth and allocation. Fix the language or library when a natural program fails; never bend the exam. Keep the frozen exam and publish the idiomatic answers beside it.

*Attack it with:* `bench/v009/everyday/run_exam.py` on every backend and system.

*Finished when:* 40 of 40 and 142 of 142, with the frozen exam unchanged by hash.

**The best collections in any standard library.** Vec, Map, Set, Deque, Heap, ordered map, small vector, bit set, slot map, ring and interner. Order is always defined, so replay is exact. Hashing resists crafted input without randomness leaking into results. State growth and allocation in the docs, tested by H06.

*Attack it with:* Model checking against simple versions, growth tests and the generator.

*Finished when:* Equal or faster than Rust's standard types on our 40 collection kernels, and every growth claim passes its test.

**Time, files, processes and command line tools.** Time zones and calendars, paths for each system, file watching, processes and pipes, terminal colour and input, compression and a declarative option parser that makes help and shell completion.

*Attack it with:* Ten of our own small tools on three systems, under every provider.

*Finished when:* All ten behave the same on each system, start in under 5 ms and stay under 300 KB.

**Start in**  `std` · `contracts/v007_ops.toml` · `crates/slime-cli/tests/ticket15_everyday_ops.rs` · `bench/v009/everyday`

#### L10 · Standardize streaming and data exchange

**Prerequisites**  [L05](work/L05.md) · [L06](work/L06.md)  
**Coordination keys**  codecs

Define readers and writers over slices, files, sockets and bounded channels. Add lossless binary bodies, UTF-8 validation, incremental parsing and typed schemas. Keep borrowing and owned escape explicit. Separate graphemes, scalar values and bytes.

**Proof**  Split representative inputs at every boundary including inside multibyte characters. Compare CSV, JSON, NDJSON, compressed and binary streams against independent decoders. With bounded records, processing 100× more data must not grow the live working set with total input.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Read and write every common format.** JSON, CSV, TOML, YAML, XML, MessagePack, Protobuf, Parquet, Arrow, ZIP and tar through one derive. Each reader streams, borrows from its input, has a size limit and names the exact place of an error.

*Attack it with:* A fuzzer for each reader, round trips and comparison between formats.

*Finished when:* Zero crashes in one billion runs for each reader, and JSON at 1 GB/s or more on one core here.

**Start in**  `std/serde.slime` · `std/json.slime` · `std/csv.slime` · `std/utf8.slime` · `packages/stream_parser`

#### L11 · Make allocation an explicit choice

**Prerequisites**  [L02](work/L02.md) · [L06](work/L06.md)  
**Coordination keys**  alloc

Define fallible growth, memory resource parameters, scoped arenas, pool allocation, pinning for external consumers and zero-sized layouts. Allow a host-supplied allocator with no process-global dependency. Make copying, aliasing and shared ownership cost visible.

**Proof**  Run the same workload on the default allocator, fixed buffer and counting allocator. Inject failure at each allocation. Preserve prior values on failed growth, correct alignment and exactly-once cleanup. A freestanding no-heap caller pulls in zero allocator symbols.

**Start in**  `crates/slime-lower/src/owned.rs` · `crates/slime-llvm/src/native_memory.rs` · `runtime/slime-rt-c`

#### L12 · Freeze the language users actually learn

**Prerequisites**  [L03](work/L03.md) · [L04](work/L04.md) · [L05](work/L05.md) · [L06](work/L06.md) · [L07](work/L07.md) · [L08](work/L08.md) · [L09](work/L09.md) · [L10](work/L10.md) · [L11](work/L11.md) · [S01](work/S01.md) · [L13](work/L13.md) · [P04](work/P04.md) · [P08](work/P08.md) · [D02](work/D02.md) · [D03](work/D03.md) · [D06](work/D06.md) · [D07](work/D07.md) · [V03](work/V03.md) · [C05](work/C05.md)  
**Coordination keys**  spec

Publish one executable grammar, type and memory reference, concurrency model, ABI rules, target matrix and diagnostic catalog. Document all intentional incompatibilities. Keep compiler version independent of language edition.

**Proof**  Check every example, including negative and package cases, against the shipped compiler. Verify a representative 0.4 and 0.5 workspace and mixed dependencies. Automated migration must be idempotent, previewable and refuse ambiguous semantic changes.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Make the docs tell one story.** Generate versions, counts and tables from the code. Run every code block. List what is not finished.

*Attack it with:* Every part of this that the order can already run: `tools/check_docs_codeblocks.sh` plus a contradiction check on generated facts.

*Finished when:* This order's part works and leaves nothing that would keep Q05 from the full bar, which is measured once, in Q05: Every block runs or is marked as a refusal, and no generated fact is typed by hand.

**Change the language without breaking anyone.** Each package states its edition and packages of different editions link freely. Every change ships with a rewriter that is checked: the program before and after must behave the same on its own tests and recordings.

*Attack it with:* Upgrade every app and package in the repo across each edition.

*Finished when:* Every upgrade is automatic, with zero hand edits and zero changes in behaviour.

**A language people can rely on.** Write the full spec, with each rule numbered and tied to tests and to Core Slime. State what is stable: language, std, file formats and C interface. Pass the evidence a safety auditor needs.

*Attack it with:* Every part of this that the order can already run: An agent writes a second small front end from the spec alone.

*Finished when:* This order's part works and leaves nothing that would keep Y11 from the full bar, which is measured once, in Y11: The second front end passes at least 98% of the conformance table, and every gap became a fix to the spec.

**Start in**  `docs/spec` · `skills/slime/SKILL.md` · `crates/slime-syntax`

#### L13 · Support trusted systems primitives

**Prerequisites**  [L02](work/L02.md) · [L06](work/L06.md) · [L11](work/L11.md) · [S01](work/S01.md)  
**Coordination keys**  primitives

Define a small explicit low-level implementation interface with typed initialization, provenance, alignment, pinning, allocator identity, atomic ordering, disjoint ranges and DMA handoff. Require a declared trust boundary and reviewable obligations for primitives the compiler cannot prove. Ordinary packages cannot introduce unchecked operations.

**Proof**  Build an external arena and an interrupt-safe ring buffer without compiler patches. Exercise initialization failure, rollover, device cancellation and reclamation. Verify safe wrappers prevent stale or overlapping access. List every remaining trusted operation and test its preconditions.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Full control when you need it.** `trusted` blocks with raw pointers, volatile access, exact layout, unions, bit fields, custom allocators and inline assembly. Each block states its obligations in checkable terms; debug builds test them, and `slime verify` can prove them. Packages show their count, and a workspace can ban them.

*Attack it with:* An allocator, a lock-free queue, a page table and a serial driver.

*Finished when:* All four match C in speed, and breaking any stated obligation is caught in a debug run.

**Start in**  `docs/spec/02-memory-and-tables.md` · `crates/slime-mir/src/verify.rs` · `crates/slime-interop/src/audit.rs`

### D · Library and language depth

Fill the gaps in everyday language and library use that neither a small tool nor a large service should hit.

#### D01 · Fix sorting and removal that slow to a crawl

**Prerequisites**  [R04](work/R04.md)  
**Coordination keys**  growth-fixes

`sort_by` is written as an insertion sort (`mir_lower.rs:10492`): doubling the list makes it four times slower, 40,000 numbers took 124 ms and 5 million did not finish in two minutes. `Map.remove` and `Set.remove` rebuild the whole index on each call (`map.reindex`): removing 40,000 entries took over 2 seconds. `sort_by` is accepted in `@no_alloc` code, so keep it stable and allocation free with an in-place stable sort that grows as n log n, and offer a faster buffered sort under its own name. Use pattern-defeating quicksort for `sort_unstable`. Make removal touch one slot with backward shift deletion, and compact ordered rows only when a quarter are empty.

**Proof**  A growth test for every collection method: time 4 sizes, fit the curve and compare it with the documented one. Finished when: every method matches its documented growth, and five million integers sort within 1.2 times Rust on the same machine, `sort_by` against Rust's stable `sort_by` and `sort_unstable` against Rust's `sort_unstable`. `sort_unstable` takes 1,348 ms against Rust's 201 ms today.

**Start in**  `crates/slime-lower/src/mir_lower.rs` · `crates/slime-lower/src/collections.rs` · `std/collections.slime` · `std/map.slime` · `std/set.slime`

#### D02 · Make everyday syntax effortless

**Prerequisites**  [R19](work/R19.md) · [L01](work/L01.md) · [H05](work/H05.md) · [H12](work/H12.md)  
**Coordination keys**  grammar syntax-everyday

Fix the small refusals: quotes inside `{}` in a string, `42.to_string()`, inline modules and a negative hex width. Add `defer` that runs on every exit and `errdefer` that runs only on an error. Infer number types from use so literals rarely need a suffix, with an error when two answers fit. Every form keeps one meaning and one way to format it.

**Proof**  The first tries of fresh agents on 100 small tasks, before and after. Finished when: First try success on those tasks rises to 95%, and no existing program changes meaning.

**Start in**  `crates/slime-syntax/src/parser.rs` · `crates/slime-hir/src/lower.rs` · `std/str.slime`

#### D03 · Loops and closures that go anywhere

**Prerequisites**  [L04](work/L04.md) · [L02](work/L02.md) · [H12](work/H12.md) · [L01](work/L01.md)  
**Coordination keys**  grammar syntax-loops

User types can't be used in `for` and there are no labelled breaks. Add an iterator trait that can lend views safely, `yield` to write one as a plain function (proposed), labelled `break` and `continue`, and loops that fuse to the same machine code as a hand written one. Capturing closures stored in struct fields work today; finish the rest: closures that own, lend or change their captures, boxed or generic, with effects in their type. A closure without captures stays a plain function pointer. Cover parser, checker, lowering, VM, JIT, native, Wasm and GPU, or refuse by name during the check where a GPU can't hold it.

**Proof**  Compare 40 chains with hand written loops in the speed lab. Finished when: Every chain is within 2% of its loop and allocates nothing. Event handlers, middleware, sort keys, retries and a plugin table. Finished when: Every pattern compiles without a helper type, and a direct call through a generic closure costs nothing extra.

**Start in**  `std/iter.slime` · `crates/slime-lower/src/callbacks.rs` · `crates/slime-lower/src/iter.rs` · `crates/slime-check/src/checker.rs`

#### D04 · Text done right in every language

**Prerequisites**  [D02](work/D02.md) · [L09](work/L09.md)  
**Coordination keys**  unicode-text

Letters as people see them, case, normal forms, sorting by language, width, line breaking, padding, and a regular expression engine that can't be made slow by a crafted pattern. Load language data only when used.

**Proof**  The Unicode test files, plus crafted patterns up to 1 MB. Finished when: All Unicode tests pass, matching time grows in a straight line, and hello world gains zero bytes.

**Start in**  `std/utf8.slime` · `std/str.slime` · `packages/text_fuzzy`

#### D05 · Safe cryptography by default

**Prerequisites**  [L13](work/L13.md) · [L06](work/L06.md)  
**Coordination keys**  crypto

Use formally verified or long audited implementations behind a small API with no bad choices. `Secret<T>` already refuses printing. Extend it so a secret can't be compared early, recorded or used as an index, and so the compiler checks that secret code takes the same time on every path.

**Proof**  Published test vectors, timing tests on each processor and misuse programs that must be refused. Finished when: All vectors pass, no timing signal shows in a million samples, and an outside audit is ready to start.

**Needs outside help to finish**  **Money.** An outside cryptography audit. Agents can only get it ready to start.

**Start in**  `packages/crc_hash` · `runtime/slime-rt-tls` · `crates/slime-check/src/checker.rs`

#### D06 · Build one source for many targets

**Prerequisites**  [L01](work/L01.md) · [P08](work/P08.md)  
**Coordination keys**  grammar target-conditions

Neither plan had a way to include code by target or feature. Add typed conditions on target, capability and package feature (proposed syntax). Both sides of a condition are still parsed and name checked, so code for another machine can't rot. Features only add. The size ledger and the docs show what each condition brings in.

**Proof**  Build one package for native, Wasm, bare metal and two operating systems with different host calls. Turn on every pair of features across 20 packages. Plant a typing mistake in the branch for another target and see it found on this one. Finished when: all combinations build or refuse with a named reason, and an unused branch adds zero bytes.

**Start in**  `crates/slime-syntax/src/parser.rs` · `crates/slime-pkg/src/manifest.rs`

#### D07 · Let types clean up after themselves

**Prerequisites**  [L02](work/L02.md) · [L05](work/L05.md) · [L01](work/L01.md)  
**Coordination keys**  grammar destructors

Neither plan let a user type say what happens when it goes away. Add user written cleanup (proposed) that runs exactly once on return, error, `break`, cancellation, partial move and trap where the runtime survives. State the order, forbid moving out of a half dropped value, and show its effects in the function's contract.

**Proof**  Files, locks, a transaction that rolls back, a GPU buffer and an arena. Force an early exit at every point and count cleanups against Core Slime on every backend, with sanitizers. Finished when: each value is cleaned exactly once in every case, and a type without cleanup costs nothing.

**Start in**  `crates/slime-check/src/linear.rs` · `crates/slime-mir/src/release.rs` · `crates/slime-lower/src/owned.rs`

#### D08 · Stop and restart like a good citizen

**Prerequisites**  [S03](work/S03.md) · [L06](work/L06.md)  
**Coordination keys**  process-lifecycle

Neither plan covered process signals. Give programs typed notice of interrupt, terminate, reload and console close on each system as a capability, a bounded clean shutdown that stops accepting, finishes or cancels tasks and flushes storage and recordings, and child processes that never outlive their scope.

**Proof**  Send each signal at every wait point of the order service under load, then twice in a row, then kill it. Run on Linux, Mac and Windows. Finished when: no accepted order is lost, shutdown ends inside its limit, and the exit code and recording name the reason.

**Start in**  `crates/slime-io` · `runtime/slime-rt-io` · `std/io.slime`

#### D09 · Pictures, fonts, sound and video files

**Prerequisites**  [L10](work/L10.md) · [V03](work/V03.md)  
**Coordination keys**  media-formats

PNG, JPEG, WebP, AVIF, SVG, OpenType shaping, WAV, FLAC, MP3, Opus and the common video formats, in safe Slime with GPU help, each limited in memory.

**Proof**  Fuzzers, the formats' own test files and comparison with known decoders. Finished when: One billion fuzz runs each with no trap, and speed within 1.2 times of the leading C decoder.

**Start in**  `packages` · `packages/asset_3d`

#### D10 · Shared memory for experts

**Prerequisites**  [L13](work/L13.md) · [S01](work/S01.md)  
**Coordination keys**  atomics-model

Atomics with named orderings, and a checker that tries all legal orders of a small test, including the odd ones weak processors allow.

**Proof**  Known good and known broken versions of ten lock-free structures. Finished when: Every broken one is caught with an order you can replay, and every good one is fully explored.

**Start in**  `crates/slime-tasks` · `crates/slime-replay/src/task_orders.rs`

### C · Meaning and proof

Turn promises about safety into something a machine checks.

#### C01 · Shrink and fence the code that must be trusted

**Prerequisites**  [L02](work/L02.md) · [L13](work/L13.md) · [H14](work/H14.md)  
**Coordination keys**  trusted-code

List every trusted primitive in one file with its contract and its proof or test. Move what can be written in safe Slime out of C. Bounds, sizes and ownership across the edge are checked by generated wrappers. `slime audit --trusted` prints the exact list a program depends on.

**Proof**  Sanitizers, forced failures and random call sequences on every primitive. Finished when: trusted C, tests apart, is under 8,000 lines from about 28,200, the limit is held by an automatic check, and every remaining primitive has a contract and a test that fails when the contract is broken.

**Start in**  `crates/slime-interop/src/audit.rs` · `docs/v0.3-trust-inventory.md` · `runtime/slime-rt-c`

#### C02 · Prove the ownership rules by machine

**Prerequisites**  [H03](work/H03.md) · [L02](work/L02.md) · [E05](work/E05.md)  
**Coordination keys**  ownership-proof

In Lean 4, prove that a Core Slime program the rules accept never reads freed memory, never has two writers and never races. RustBelt proved a core of Rust this way; the new step is to cover the rules Slime ships and to run the proof every day. Extract a small checker from the proof and run it beside the real one on every build in CI. An order that adds a language form also adds its core meaning and its proof case, so nothing the language ships is left unproved.

**Proof**  The proof builds from clean in CI with no assumed steps, and the extracted checker is compared with L02 on the corpus. Refresh the proof on the final candidate. Finished when: there are zero unproved steps for moves, views, collections, closures and tasks, and zero disagreements over 10 million programs.

**Start in**  `docs/spec/02-memory-and-tables.md` · `crates/slime-check/src/loan_flow.rs`

#### C03 · Give running out a defined answer

**Prerequisites**  [V01](work/V01.md) · [S04](work/S04.md)  
**Coordination keys**  resource-limits

Give each task a growing stack and one stated depth budget that all backends count the same way. Every allocation that can fail has a form that returns an error, and a scope can carry a memory budget.

**Proof**  Deep recursion, huge inputs and failed allocations at every point, on every backend. Finished when: The same program ends the same way on every backend, and no input can crash the process without a Slime trap.

**Start in**  `crates/slime-vm/src/vm.rs` · `crates/slime-mir/src/trap.rs` · `crates/slime-mir/src/verify.rs`

#### C04 · Contain a failure to the task that failed

**Prerequisites**  [S04](work/S04.md) · [V01](work/V01.md) · [C03](work/C03.md) · [L05](work/L05.md)  
**Coordination keys**  trap-containment

A native trap ends the whole process today, with exit code 100 plus the trap number, such as 103 for an index out of range. End only the task instead: run its cleanup, release its locks in a marked state, tell its owner what happened and keep the server alive. A `main` that traps still ends the program with the same clear message. Bare metal keeps its chosen trap behaviour.

**Proof**  Trap at every kind of operation inside one of 1,000 busy tasks, on VM, JIT, native and Wasm, with sanitizers. Include a trap during cleanup and a trap while holding a lock. Finished when: 999 tasks finish correctly every time, the owner gets a typed error with the source line, and nothing leaks.

**Start in**  `crates/slime-mir/src/trap.rs` · `crates/slime-tasks/src` · `crates/slime-llvm/src/conc.rs`

#### C05 · Prove your own code, one step at a time

**Prerequisites**  [L02](work/L02.md) · [V01](work/V01.md) · [L04](work/L04.md) · [H12](work/H12.md)  
**Coordination keys**  grammar user-proofs

One ladder: example, random test, all small cases, all cases by solver. The same `requires` and `ensures` lines feed every step. The report always says which step was reached. A failed proof gives a real input that replays. Proposed syntax:

```text
fn split_cents(total: u64, people: u64) -> Vec<u64>
    requires people > 0u64
    ensures |out| out.sum() == total
{ ... }
```


**Proof**  Binary search, the map, the ring buffer, the price rules in Shop and a parser. Finished when: All five proved for all inputs, each failure turns into a runnable test, and no proof runs longer than 10 seconds on this machine.

**Start in**  `std/verify.slime` · `crates/slime-cli/src/prop_test.rs`

#### C06 · Assume attackers are reading this

**Prerequisites**  [H15](work/H15.md) · [D05](work/D05.md) · [P02](work/P02.md)  
**Coordination keys**  security-hardening

Write down what each promise covers, harden the runtimes, list every part in a candidate, sign builds, keep a private path for reports and publish a machine readable advisory feed that `slime upgrade` reads. Give agents whose only job is attack a scoreboard. Attack only Slime's own code on machines the project controls.

**Proof**  Attack agents work on the compiler, packages, recorder and server on every candidate. Finished when: No open high severity finding, and every past finding has a test.

**Needs outside help to finish**  **People.** A person to receive private security reports, and the address to publish.

**Start in**  `README.md` · `crates/slime-pkg/src/trust.rs`

### S · Concurrency and services

Keep workers available and durable operations correct under pressure.

#### S01 · Define task semantics once

**Prerequisites**  [R19](work/R19.md) · [H02](work/H02.md) · [H09](work/H09.md)  
**Coordination keys**  task-contract

Specify admission, happens-before edges, shared access, atomics and memory ordering, scope exit, child results, cancellation, deadlines and deterministic failure selection. Give the runtime a bounded reference state machine. Define Send and Sync for owned values, borrowed captures, erased closures, device submissions and foreign callbacks. Prove legal scoped borrows and reject forbidden transfers across packages.

**Proof**  Exhaust small interleavings for channels, joins, locks, timeout, cancellation, closed peers and nested scopes. Separate genuine dependency deadlock from scheduler starvation. A ready task with a free slot must progress even when a sibling sleeps.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Make data races impossible, everywhere tasks run.** Decide from the type alone whether a value may move to or be shared with another task. Cover closures, providers, foreign handles, Web workers and GPU buffers. Explain a refusal by naming the field that blocks it.

*Attack it with:* Every pair of standard types and sharing patterns, with the thread sanitizer on native.

*Finished when:* Zero sanitizer reports and zero generated racy programs accepted.

**Start in**  `docs/v0.0.10-runtime.md` · `crates/slime-tasks/src` · `crates/slime-mir/src`

#### S02 · Bring parked waits to the VM

**Prerequisites**  [S01](work/S01.md) · [H11](work/H11.md)  
**Coordination keys**  vm-tasks

Represent continuations and wait sets explicitly. Add virtual time, cancellation and reproducible schedule choices for channel, clock, socket and lock waits. Reuse semantics across the browser host where supported.

**Proof**  E0426 disappears for supported cases. Both JIT reproductions return 42 in the VM too. The corrected loopback programs give exact output in all three engines. No host sleeps for virtual deadlines. Replay the same schedules deterministically.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A scheduler for a million waiting tasks.** Choose the frame layout that lets a waiting task fit in about 1 KB, write it down in the task runtime contract and use it for the waits built here. Keep code plain: no function is marked async. The same seed gives the same order in simulation.

*Attack it with:* Measure the bytes that one waiting task keeps for each kind of wait, on every engine this order touches.

*Finished when:* The layout is written, each wait built here uses it, and its measured size leaves room for a million tasks in 1 GB. S04 grows it to every engine and proves the million.

**Start in**  `crates/slime-vm/src/vm.rs` · `crates/slime-tasks/src/scheduler.rs`

#### S03 · Make every wait cooperative

**Prerequisites**  [S01](work/S01.md) · [L06](work/L06.md)  
**Coordination keys**  reactor

Unify descriptor readiness, timers, channel wake, DNS, connect, TLS and cancellation. Provide platform drivers and a bounded adapter for truly blocking file, database and foreign work. Preserve explicit CPU admission and avoid a thread per wait. Keep platform I/O and CPU parallelism within a shared admission budget. Reserve progress for the reactor under compute pressure.

**Proof**  Exercise long waits and close/reuse races under 1, 2 and N workers. DNS respects the caller deadline. Ready timers and independent requests progress while an adapter stalls. Report helper counts, queue limits, wake latency, resident memory and reserved memory.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**The fastest path to disk and network on each system.** io_uring on Linux, IOCP on Windows, kqueue on Mac, with one contract and one test set. Choose at start with a safe fallback. Buffers are owned by the operation until it ends, so a cancelled read can't write into freed memory.

*Attack it with:* Cancel, fail and shorten every operation at every point.

*Finished when:* Every engine passes the same tests, and the fast one gives at least 1.5 times the throughput of the basic one on small requests.

**Start in**  `runtime/slime-rt-io` · `runtime/slime-rt-tasks` · `crates/slime-io` · `crates/slime-cranelift/src/net_park_tests.rs`

#### S04 · Scale scopes without a memory cliff

**Prerequisites**  [S01](work/S01.md) · [L11](work/L11.md)  
**Coordination keys**  task-pool

Keep stacks demand-backed with guards or use verified smaller continuations. Bound caches per worker, avoid global queue contention and expose ready, parked, runnable, reserved and committed counters. Remove fixed stream ceilings where resources allow.

**Proof**  Deliver the concurrency scorecard. Profile 100,000 and 500,000 synthetic parked tasks separately from actual sockets. Test deep recursion and exhaustion with useful source traces. Repeated bursts return to a stable memory plateau.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A scheduler for a million waiting tasks.** Small stacks that grow, parking on every backend including VM and Wasm, work stealing with per core queues, fair wake order and priorities. The same seed gives the same order in simulation. Keep code plain: no function is marked async. One million waiting tasks in 1 GB leaves about 1,070 bytes each, so functions that can wait are compiled to growable frames on the heap in lowering, LLVM and Cranelift.

*Attack it with:* A million timers, a chain of a million tasks and a storm of wakes, under sanitizers.

*Finished when:* One million parked tasks in under 1 GB here, a switch under 100 ns, and the same program runs on VM, JIT, native and Wasm.

**Start in**  `runtime/slime-rt-tasks/slime_tasks.c` · `crates/slime-tasks/src/scheduler.rs` · `bench/v010`

#### S05 · Finish the network library

**Prerequisites**  [S03](work/S03.md) · [L10](work/L10.md) · [D05](work/D05.md)  
**Coordination keys**  http-lib

Specify streaming requests, binary responses, headers, redirects, informational replies, DNS deadlines, connection pools, HTTP/1.1, supported HTTP/2 and WebSocket behavior. Use maintained host libraries for TLS. Enforce bounded buffers and explicit permissions.

**Proof**  Cover 100 Continue, HEAD, missing or duplicate Host, chunked and EOF framing, cancellation, byte-exact 15 MB bodies and IPv4/IPv6. A body error stays an error. Compare clients and servers with independent implementations on all supported engines.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Web servers and clients on every protocol.** HTTP/1.1, 2 and 3, WebSocket, TLS and QUIC, client and server, in safe Slime, with limits, deadlines, streaming, connection pools and DNS. Parsers are proved free of traps with C05. Cryptography comes from D05.

*Attack it with:* Protocol test suites, a fuzzer per parser, bad clients, and every fault from W05.

*Finished when:* All protocol tests pass, one billion fuzz runs with no failure, and at least the throughput of the leading Rust server on our four server tests.

**Start in**  `std/http.slime` · `std/ws.slime` · `crates/slime-net` · `runtime/slime-rt-tls`

#### S06 · Keep durable work observable

**Prerequisites**  [S03](work/S03.md) · [L05](work/L05.md)  
**Coordination keys**  order store

Define cancellation versus commit, idempotency, overload, transactions, migration and crash recovery. Expose bounded pools and typed queries. Do not acknowledge before the documented durability point.

**Proof**  Kill and restart at each commit boundary. A lost response can be retried without duplicate durable effects. Verify each row and status against an independent database reader. Run the W5 and Shop gates on one and four cores under recording and regular modes.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Tables that survive power loss.** The table you already use, kept on disk with transactions, indexes, snapshots and schema changes. Built and tested inside the simulator from its first line. The `stored` engine with its write-ahead log is the base.

*Attack it with:* Cut power at every write in simulation and on a real machine.

*Finished when:* No accepted write lost and no half write seen in one million simulated power cuts, plus 1,000 real ones.

**Needs outside help to finish**  **Hardware.** A machine whose power can be cut 1,000 times by a switch, for the last crash check.

**Start in**  `apps/order_service/slime_native` · `apps/slime_shop` · `runtime/slime-rt-store` · `crates/slime-store`

#### S07 · Make task composition natural

**Prerequisites**  [S02](work/S02.md) · [S03](work/S03.md) · [S04](work/S04.md) · [L04](work/L04.md)  
**Coordination keys**  tasks-api

Complete scoped results, cancellable races, bounded parallel map, deadlines, producers with backpressure and structured shutdown in ordinary functions. Retain direct sync calls and explicit CPU parallelism. Add source-level wait and task inspection.

**Proof**  Compile a bounded crawler against a local fixture, a streaming build graph and a cancellation tree. No detached task after return, no lost wake and no implicit async annotation. A suspended child must not change capture lifetimes or hold an OS worker.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Parallel code that reads like normal code.** Parallel loops with proved separate writes, `select`, deadlines, cancellation that always runs cleanup, bounded channels, actors and pipelines. A task can never outlive its scope.

*Attack it with:* Kernels, a crawler, a build graph and cancellation at every wait point.

*Finished when:* At least 3.6 times faster on 4 cores for even work, no leaked task in any cancel test, and the same result as the serial loop.

**Start in**  `crates/slime-tasks` · `crates/slime-lower/src/t12.rs` · `crates/slime-check/src/t12.rs`

#### S08 · Make a second machine a normal target

**Prerequisites**  [S05](work/S05.md) · [S06](work/S06.md) · [T03](work/T03.md) · [L10](work/L10.md) · [W05](work/W05.md)  
**Coordination keys**  distributed

Build streaming typed RPC, schema evolution, deadlines, cancellation, trace propagation, bounded retries and deduplication as ordinary packages. Specify what happens across process crashes. Use versioned messages and explicit ownership transfer across nodes. Never promise transparent remote memory or universal exactly-once delivery.

**Proof**  Run a client, service and worker on independent machines. Delay, duplicate and reorder fixture messages. Restart either side around commit. Show at-most-one stored effect per idempotency key within the declared retention window, correct retry status and bounded recovery. Replay captured decisions offline.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Call a function on another machine.** Use a capability across the network as if it were local, with typed errors for lost links, versioned messages, retries only where they are safe, and one recording that spans all machines.

*Attack it with:* Split the order service in three and run W05's faults between them.

*Finished when:* Moving a provider to another machine changes one line, and one recording replays the whole request.

**Start in**  `apps/relay` · `apps/order_service` · `crates/slime-replay/src/provider.rs`

### G · CPU, GPU and real-time computing

Run one checked algorithm on the best legal hardware.

#### G01 · Define one typed compute graph

**Prerequisites**  [L01](work/L01.md) · [L07](work/L07.md) · [L02](work/L02.md) · [L06](work/L06.md)  
**Coordination keys**  graph

Lower explicit Slime pipeline composition to a graph over typed buffers and versions. Start with map, zip, stable filter, prefix scan, reduction, scatter with declared conflicts, and a render consumer. Define shape, layout, access, numeric policy, ordering, traps, purity and lifetimes per node.

**Proof**  A scalar executor and independent reference agree for empty, odd, nonmultiple, duplicate and oversized inputs. Reject cyclic dependencies without an explicit step boundary, races, aliasing and unsupported numeric semantics with precise spans. Compile a two-stage pipeline from one source. An effect hidden in a callback from another package must fail before device selection.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Write normal Slime for the GPU.** Lower kernels from the same MIR as everything else. Support structs, enums, `match`, generics, closures known at compile time, arrays, loops and all number types, with 64 bit types emulated where the chip lacks them. A refusal happens at check time and names the line and the chip feature missing.

*Attack it with:* Every pure function in std that needs no heap, run as a kernel and compared with the CPU.

*Finished when:* All heap free pure std functions run on the GPU, and no kernel passes the check and then fails to build.

**Needs outside help to finish**  **Hardware.** A real GPU for the first compiled pipeline. The scalar executor and a software device cover the rest.

**Start in**  `crates/slime-mir/src/gpu.rs` · `crates/slime-lower/src/gpu_pointwise.rs` · `docs/spec/03-gpu-and-shaders.md`

#### G02 · Turn ownership into layout intelligence

**Prerequisites**  [G01](work/G01.md) · [L02](work/L02.md)  
**Coordination keys**  layout

Offer explicit row, column, tiled and stable-index layouts with a shared descriptor. Derive legal nonalias and range facts. Prune untouched fields and allow private representation changes only when address, ABI, ordering and identity cannot be observed.

**Proof**  Random insert, remove, reorder, compact and generation reuse agree with an independent row model. External layouts are byte-stable. A cold unused field adds no steady upload. Lost updates, stale IDs and silent padding differences fail.

**Start in**  `crates/slime-mir/src/layout.rs` · `crates/slime-llvm/src/columns.rs` · `crates/slime-llvm/src/table_retain.rs`

#### G03 · Make native CPU a first-class target

**Prerequisites**  [G02](work/G02.md) · [S01](work/S01.md)  
**Coordination keys**  cpu

Generate a clean scalar loop, vectorized variants and a bounded parallel schedule. Cover ARM64 and x86-64 baseline plus feature-selected paths. Retain safe tail processing, explicit reduction trees and checked overflow. Explain every missed optimization.

**Proof**  Compare vector lengths, lane tails and one versus many cores with a scalar oracle and tuned Rust implementations. Inspect actual emitted instructions and counters. Prove no per-element dispatch or hidden allocations. Check fallback on a host without wide vectors.

**Start in**  `crates/slime-llvm/src/compute.rs` · `crates/slime-llvm/src/retain_compact.rs` · `crates/slime-mir/src/verify.rs`

#### G04 · Give Wasm a complete execution path

**Prerequisites**  [G01](work/G01.md) · [L11](work/L11.md)  
**Coordination keys**  web

Ship scalar, SIMD128, worker and streaming adapters with shared typed views, cross-origin capability checks, memory growth handling and explicit limits. Keep offline single-file mode. Let callers pin a legal route.

**Proof**  Run identical data under isolated and non-isolated browser contexts, online and file-open. Force memory growth, unsupported features, a worker exit and input detachment. No stale view or duplicate answer. Count worker startup and the complete download.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**The best way to write for the web.** Workers, waiting tasks through the browser's own suspension and WebGPU, with types for JavaScript in both directions.

*Attack it with:* Each route in Chrome, Safari and Firefox.

*Finished when:* Each part works in all three browsers. Y02 proves the page under 10 KB and X06 the three sites.

**Needs outside help to finish**  **Hardware.** An iPhone or a Mac for Safari.

**Start in**  `crates/slime-wasm` · `runtime/slime-rt-web` · `tools/compute-runtime`

#### G05 · Make device buffers obey ownership

**Prerequisites**  [G01](work/G01.md) · [L02](work/L02.md) · [L11](work/L11.md)  
**Coordination keys**  resources

Extend resource tracking through submissions, queues, fences, staging, host maps, cancellation, device loss and generation reuse. Represent in-flight rights and the point when CPU mutation is legal.

**Proof**  A host write before completion, overlapping writable bindings, stale handles and readbacks from abandoned generations fail. Disjoint spans run concurrently. Release after the last real consumer. Demonstrate bounded device memory under repeated cancellation.

**Start in**  `crates/slime-check/src/gpu_resources.rs` · `crates/slime-check/src/gpu_exclusivity.rs` · `crates/slime-gpu`

#### G06 · Ship real native and browser GPU execution

**Prerequisites**  [G05](work/G05.md) · [V01](work/V01.md)  
**Coordination keys**  device

Implement interchangeable physical Metal, Vulkan, D3D12 and WebGPU execution behind shared resource and capability contracts. Preserve WebGL2 graphics export. Validate shaders and reflection, queue faults and feature requests. Keep unsupported features explicit.

**Proof**  Dispatch and read back the same guarded kernels on physical integrated and discrete hardware. Record device, driver, limits, layout and kernel hashes. Cross-check every lane of small cases. Shader compilation, software emulation and mocks cannot certify a hardware row.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Use everything a modern GPU can do.** Add subgroups, storage atomics, half floats, storage textures and matrix units. Expose each as a checked capability of the device with a portable fallback. Prove kernels free of races with the same rules as CPU tasks. Add indirect dispatch, async readback, timing queries and several queues.

*Attack it with:* Sort, prefix sum, hash map, matrix multiply and ray casting on each chip family.

*Finished when:* Our prefix sum and sort reach 85% of the fastest native kernel that can be found or written for the same chip, measured on the same machine, and no racy kernel is accepted.

**Talk to the chip directly.** Keep it for the web. Add direct SPIR-V for Vulkan, Metal, DirectX and PTX, from one kernel form, with the native driver called by our own small runtime.

*Attack it with:* The full kernel table through every route, compared with each other.

*Finished when:* All routes agree under M01's rules once those land and within a stated tolerance before that. The native route is never slower than the web one.

**Needs outside help to finish**  **Hardware.** One integrated and one discrete graphics chip on each of Metal, Vulkan and D3D12.

**Start in**  `crates/slime-gpu` · `crates/slime-lower/src/gpu_lower.rs` · `runtime/slime-rt-web` · `apps/orbit`

#### G07 · Fuse stages and reuse resident memory

**Prerequisites**  [G02](work/G02.md) · [G03](work/G03.md) · [G04](work/G04.md) · [G06](work/G06.md)  
**Coordination keys**  graph

Fuse compatible pure stages, tile when working sets exceed limits, allocate reusable scratch by liveness and connect compute output straight to rendering. Preserve stable positions, source diagnostics, barriers, reduction trees and first observable failure.

**Proof**  Run unfused and fused plans against random shapes and injected failures. A resident score→select→render loop has zero implicit full readbacks, no per-frame buffer growth, and no intervening host copy. Report scratch peaks and all bytes transferred.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Join kernels into one fast graph.** Ordinary function calls build a graph. The compiler fuses steps, reuses memory, overlaps work, splits it across several GPUs and streams data larger than their memory.

*Attack it with:* Image processing, fluid, particle and search pipelines against hand fused versions.

*Finished when:* Within 10% of hand fused code, and peak memory no higher.

**Start in**  `crates/slime-mir/src` · `crates/slime-llvm/src/compute.rs` · `crates/slime-gpu` · `bench/v008/compute`

#### G08 · Choose the cheapest correct execution plan

**Prerequisites**  [G07](work/G07.md) · [E08](work/E08.md)  
**Coordination keys**  placement

Estimate the total cost for a workload horizon, including setup, packing, contention, compilation, transfers, energy if measured and synchronization. Use calibrated histories with versioned keys, drift handling and hysteresis. Support forced, offline and deterministic routes.

**Proof**  Use held-out 1, 8, 38 and 1,000-call traces. Bound short-burst regret against prepared CPU and long-burst regret against the best legal fixed implementation per profile. No speculative repeat of effectful work. Report why a route was selected and rejected alternatives.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Let the program pick the fastest place.** Measure transfer cost, size and load at run time, choose scalar, SIMD, all cores or the GPU for each call, and learn as it goes. Keep data on the GPU between calls. The choice can be printed, fixed and replayed.

*Attack it with:* 30 kernels at 10 sizes, on machines with fast, slow and no GPU.

*Finished when:* Within 10% of the best fixed choice in 95% of cases, never more than 1.5 times worse, with identical results.

**Needs outside help to finish**  **Hardware.** One machine with a real GPU.

**Start in**  `bench/v008/compute` · `apps/dispatch/compute/first-use.md` · `runtime/slime-rt-web`

#### G09 · Recover without repeating effects

**Prerequisites**  [G05](work/G05.md) · [G07](work/G07.md)  
**Coordination keys**  device-recovery

Checkpoint state and inputs at explicit purity boundaries. Tag completions by generation, discard stale work, resume safe chunks on another legal device and publish atomically. Allow pinned fail-fast and memory-limited recovery.

**Proof**  Force device loss before submission, during a tiled stage, after completion and before publication. Run against late callbacks and exhausted budgets. Require one result or explicit failure, no double mutation and no skipped committed step.

**Needs outside help to finish**  **Hardware.** A GPU that can be reset or unplugged.

**Start in**  `bench/v008/compute/recovery.mjs` · `runtime/slime-rt-web` · `crates/slime-gpu`

#### G10 · Make performance explainable at the source

**Prerequisites**  [G08](work/G08.md) · [G09](work/G09.md)  
**Coordination keys**  explain

Expose planned and observed work by source span through the CLI and JSON. Show vector width, synchronization, transfers, routes, device residency, hot clones, allocations and unfulfilled budgets. Separate measured counters from predictions.

**Proof**  A deliberately inserted full readback and a hidden clone both point at the initiating line. Reported byte totals reconcile with independent counters. Reject unavailable hard-budget evidence. A CPU-only library contains no device selector.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Show where time and memory go.** Time, allocation, cache, lock and GPU views from one command, on live runs or recordings. A replay can be profiled again and again with exact counts. Suggest a cause and check it by trying the change.

*Attack it with:* 20 programs with planted slow spots.

*Finished when:* The top suggestion names the planted cause in 19 of 20.

**Start in**  `crates/slime-cli/src/codegen_explain.rs` · `crates/slime-cli/src/compute.rs` · `crates/slime-cli/src/explain.rs`

#### G11 · Support real-time systems

**Prerequisites**  [L06](work/L06.md) · [L11](work/L11.md) · [G03](work/G03.md)  
**Coordination keys**  realtime

Extend no-alloc with a transitive real-time profile excluding unbounded recursion, blocking, heap growth, hidden initialization and undeclared foreign waits. Move preparation off the callback. Validate host buffer layouts and parameter handoff.

**Proof**  In Studio, exercise 48 kHz, 128-sample blocks, eight voices, automation and simultaneous rendering. p99.99 callback work below half the 2.667 ms period and no underruns in a million measured blocks. A hidden lock in a generic helper must fail checking.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Sound that never clicks.** Real devices on every platform, plugins, MIDI, mixing and effects. `@realtime` refuses anything that can block or allocate, all the way down.

*Attack it with:* Every part of this that the order can already run: A synth and an effect in three hosts under full CPU load.

*Finished when:* This order's part works and leaves nothing that would keep X07 from the full bar, which is measured once, in X07: No missed buffer at 64 samples in a sustained run, and the checker refuses all 25 planted blocking calls.

**Needs outside help to finish**  **Hardware.** An audio interface for the million block run.

**Start in**  `crates/slime-mir/src/no_alloc.rs` · `runtime/slime-rt-clap` · `apps/slime_studio` · `apps/slime_synth`

#### G12 · Run scientific and tensor workloads

**Prerequisites**  [G07](work/G07.md) · [G10](work/G10.md)  
**Coordination keys**  tensor

Implement a Slime package for shape-checked views, strides, batched matrix products, stencil, convolution and fused elementwise operations. Use the public graph and portable host interfaces. Allow an explicitly selected vendor library route.

**Proof**  Use independent holdout shapes. Forbid benchmark-specific shortcuts. Test transposed and sliced inputs, odd shapes, precision policies and stable reductions. Compare with tuned CPU and GPU libraries on representative images and small inference blocks. Report data movement and numerical error separately.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Numerics for science.** Tensors with shapes checked at compile time where known, dense and sparse algebra, transforms, statistics and solvers. Every routine runs on scalar, SIMD and GPU with one answer. Units of measure are optional types.

*Attack it with:* Known results, algebra laws and comparison with high precision arithmetic.

*Finished when:* Stated error bounds hold on every backend, and dense multiply reaches 80% of the chip's peak here.

**Needs outside help to finish**  **Hardware.** A real GPU with its tuned vendor library.

**Start in**  `packages` · `crates/slime-gpu` · `bench/v008/compute`

### B · Compiler speed and footprint

Make changes cheap and ship only what a program needs.

#### B01 · Keep unused features out of the artifact

**Prerequisites**  [R19](work/R19.md) · [H09](work/H09.md) · [H10](work/H10.md) · [H14](work/H14.md)  
**Coordination keys**  link-size

Make reachability control imports, C runtime units, generic bodies, generated helpers, tables, debug metadata and startup. Split host features at linkable boundaries and deduplicate identical specializations when safe.

**Proof**  Compile identical pure code with unused packages, providers, GUI, replay, GPU and network enabled in the toolchain. Zero added dependency or code bytes after normalizing build IDs. Explain every residual section. A reachable trap retains its message.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Smallest programs of any safe language.** Merge equal functions, share panics, layout and drop code, split cold paths, and load rare features on demand. Every pull request shows its size change by cause. Support Wasm components.

*Attack it with:* Every part of this that the order can already run: Every app and 50 sample programs, on every target.

*Finished when:* This order's part works and leaves nothing that would keep B05 from the full bar, which is measured once, in B05: Hello stays at or below 14,504 and 181 bytes, and every app is smaller than its 0.0.10 version despite the new features.

**Start in**  `crates/slime-mir/src/shake.rs` · `crates/slime-llvm/src/driver.rs` · `tools/dist/stage-runtime.sh`

#### B02 · Make builds scale with the edit

**Prerequisites**  [L01](work/L01.md) · [B01](work/B01.md)  
**Coordination keys**  build

Use immutable semantic queries and content-addressed artifacts with exact compiler, target, ABI, grants and specialization inputs. Share parsing, JIT and codegen work safely. Detect concurrent publishers, cancel obsolete generations and avoid stale outputs.

**Proof**  Replay source, layout, import and compiler changes. Compare with clean builds after every edit. Hit the editor scorecard on 100k lines and publish 1M-line results. A no-op edit cannot recompile the world. Unknown inputs force verification.

**Start in**  `crates/slime-db` · `crates/slime-llvm/src/cgu.rs` · `crates/slime-cli/src/native_reuse` · `crates/slime-cli/src/test_plan.rs`

#### B03 · Make optimizer changes independently checkable

**Prerequisites**  [L07](work/L07.md) · [B01](work/B01.md)  
**Coordination keys**  optimizer

Add before/after semantic checks for inlining, specialization, dead stores, bounds elimination, copy removal, vectorization, fixed-size allocation and cold outlining. Provide speed, size and profile-guided builds with reproducible profile identity.

**Proof**  Compare checked and optimized outputs including traps, drops, events and floating behavior on generated and field cases. Insert one unsound transformation into an isolated test fixture and require an independent verifier mismatch. Publish per-pass cost and code growth.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Check that the optimiser didn't change the meaning.** After each MIR pass, prove for each function that the new version does what the old one did, using a solver with a fallback to heavy random testing. Record which functions fell back. For LLVM, check the slices we hand it with the same method on a nightly run.

*Attack it with:* Plant 300 wrong optimisations and count catches.

*Finished when:* All planted faults caught, at least 95% of functions in our apps proved equal rather than tested, and the rest listed by name.

**Start in**  `crates/slime-mir/src/verify.rs` · `crates/slime-llvm/src` · `crates/slime-cranelift/src` · `bench/v008/oracle`

#### B04 · Make a fast development engine

**Prerequisites**  [B02](work/B02.md) · [S02](work/S02.md) · [H11](work/H11.md) · [E06](work/E06.md)  
**Coordination keys**  jit

Reuse a prepared module across test cases with isolated state, provider reset and explicit invalidation. Compile only reachable changes and swap code at safe points. Preserve a separate oracle mode.

**Proof**  Run 1,000 tests, change one private method and measure exactly which functions were rebuilt. Cached, clean, VM and native outputs agree. A stale trace, previous test global or modified provider cannot change the next test.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Start instantly, then get fast.** Start in the VM, compile a function when it gets hot, compile on all cores and cache the code by content. Switch in the middle of a long loop.

*Attack it with:* Start time and total time on five project sizes, plus the generator across switch points.

*Finished when:* The first line of a 95,000 line program runs within 100 ms of a finished check, and steady speed is within 5% of today's JIT.

**Change one function, run it at once.** A direct machine code writer for development builds that skips LLVM and the linker, and rewrites only the changed function in place. Release still uses LLVM.

*Attack it with:* Every part of this that the order can already run: Random edits, comparing the patched program with a fresh build.

*Finished when:* This order's part works and leaves nothing that would keep Q08 from the full bar, which is measured once, in Q08: An edit in a 95,000 line program is running within 50 ms, with zero differences in 100,000 edits.

**Tests that run only what changed.** Cache each result by the code and data it used. Because effects are known, a skipped test is provably unaffected. Add random tests with shrinking, coverage, planted faults that check the tests, and snapshots.

*Attack it with:* Compare skipping with full runs over 10,000 edits.

*Finished when:* No missed failure, and a one function edit runs its affected tests in under 200 ms in our largest app.

**Start in**  `crates/slime-cranelift/src` · `crates/slime-cli/src/jit_tests.rs` · `crates/slime-cli/src/test_watch.rs`

#### B05 · Make binary ownership visible

**Prerequisites**  [B01](work/B01.md) · [B03](work/B03.md)  
**Coordination keys**  size-tools

Emit reproducible size attribution and a dependency path from source to any retained byte class. Include dynamic libraries, loaders, first-run downloads, debug payloads, shaders, fonts and compression. Explain speed-versus-size tradeoffs.

**Proof**  Add a provider, generic instantiation and unused large asset in separate trials. Only reachable additions count in executable size. All shipped bytes reconcile. Fixture caps and stricter inherited budgets stay enforced on Linux and Mac.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Smallest programs of any safe language.** Merge equal functions, share panics, layout and drop code, split cold paths, and load rare features on demand. Every pull request shows its size change by cause. Support Wasm components.

*Attack it with:* Every app and 50 sample programs, on every target.

*Finished when:* Hello stays at or below 14,504 and 181 bytes, and every app is smaller than its 0.0.10 version despite the new features.

**Start in**  `crates/slime-cli/src` · `tools/release_size.mjs` · `tools/ci_perf_guard.py`

### T · Replay and developer tools

Locate the first wrong decision and keep a test that catches it.

#### T01 · Give execution stable identities

**Prerequisites**  [L01](work/L01.md) · [S01](work/S01.md)  
**Coordination keys**  events

Define versioned event, span, task, operation and resource identities across optimization and edits. Carry causal edges, coverage manifests and precision. Distinguish observed external data, computed values, sampled metrics and omitted data.

**Proof**  Link the same logical events through VM, JIT and optimized native builds. Renaming an unrelated local cannot reassign blame. Corrupt, truncated, incompatible or missing observations yield an explicit inconclusive verdict.

**Start in**  `crates/slime-replay/src/schema.rs` · `crates/slime-replay/src/native_lifecycle.rs` · `crates/slime-replay/src/slimerun.rs`

#### T02 · Keep recording fast and complete

**Prerequisites**  [T01](work/T01.md) · [S03](work/S03.md) · [B01](work/B01.md) · [E03](work/E03.md)  
**Coordination keys**  recorder

Use bounded per-worker buffers, compact IDs, delta encoding and ordered handoff. Separate counters, opt-in flight history and complete capture. Bound sensitive data at collection, expose retention policy and surface backpressure. Erase unreachable recording machinery when disabled.

**Proof**  Independently reconcile every requested order event through abrupt shutdown and forced buffer saturation. Report uncovered tails. Exclude marked private fields, disclose indispensable omitted inputs and meet the recording cost budget. Repeat the 60-order loss test under contention.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Record at 90% of full speed.** Write per core buffers without locks, copy large bodies once, and compress away from the request path.

*Attack it with:* Order service and Shop under sustained load, recording on and off in alternating runs.

*Finished when:* Recorded throughput at least 90% of unrecorded at the median and at least 88% in the worst run.

**Recording cheap enough to never turn off.** Effects list every input a program can see, so only those are logged. Because the same code gives the same results, nothing computed inside needs saving. Keep a ring of recent history with regular snapshots, compress by content, and write the last part from a crash handler. Keep the ring in a memory mapped file with checksummed records, so it survives a forced kill. It is on by default only in programs that use a recordable effect; hello world links none of it, and the recorder has its own size budget (a recording build of hello is 91,584 bytes today against 14,504 without).

*Attack it with:* Order service, Shop, a game and a tight compute loop, with alternating runs.

*Finished when:* At least 98% of full speed on all four, under 50 MB of ring for ten minutes of the order service, and a usable file after a forced kill.

**Start in**  `crates/slime-replay/src/policy.rs` · `crates/slime-replay/src/provider.rs` · `apps/order_service`

#### T03 · Replay the failing decision offline

**Prerequisites**  [T01](work/T01.md) · [S02](work/S02.md) · [S07](work/S07.md)  
**Coordination keys**  replay

Capture provider results, time, randomness, scheduling choices and external effect receipts. Use a deny-by-default replay host. Reconstruct causal order with checkpoints. Explore independent choices with bounded partial-order reduction, a fair schedule model and a visible search bound. Do not inject recorded internal answers into recomputed code. Re-evaluate logic against the same external inputs and flag changed requests.

**Proof**  Replay an order commit, interrupted upload and missed wake on a disconnected second host with no live writes. Reproduce the original failing step. Find a seeded ordering defect that serial execution misses. Missing native interleavings cannot be described as exhaustively checked.

**Start in**  `crates/slime-replay/src/task_orders.rs` · `crates/slime-replay/src/sim.rs` · `crates/slime-cli/src/replay.rs`

#### T04 · Make a bug a portable test

**Prerequisites**  [T02](work/T02.md) · [T03](work/T03.md)  
**Coordination keys**  cases

Package the minimum source, versions, fixtures, typed inputs, causal trace, build policy and correctness and cost assertions into a portable case. Minimize under the original failure predicate. Compare candidate and reference at each declared observation, including resource peaks.

**Proof**  Keep four outcomes distinct. Catch a wrong transient update even when final bytes agree. Flag 32 handles against a budget of 30. Return inconclusive with missing evidence. Accept a correct in-budget repair. An independent clean runner must agree and require no network.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Check a change against last week.** Run a new version against thousands of saved runs in parallel and group the differences by cause. Each group is marked wanted or not. A deployment can require it. When the new code asks the world for something the recording doesn't have, say so instead of guessing.

*Attack it with:* Every part of this that the order can already run: Order service history with 40 planted changes, half harmless.

*Finished when:* This order's part works and leaves nothing that would keep P03 from the full bar, which is measured once, in P03: All 20 harmful changes found, all 20 harmless ones passed, and a day of requests checked in under a minute here.

**Start in**  `crates/slime-cli/src/portable_case.rs` · `crates/slime-cli/src/behavior_diff.rs` · `apps/dispatch/replay`

#### T05 · Replay accelerated work honestly

**Prerequisites**  [T04](work/T04.md) · [G10](work/G10.md)  
**Coordination keys**  device-cases

Record graph, backend, precision, shape, plan, inputs or regenerators and fence outcomes. Add explicit diagnostic checkpoints and first-divergence slicing. Separate exact device replay, scalar semantic verification and tolerance-based validation.

**Proof**  Locate one changed lane in an odd tile and replay a cancelled submission. A CPU comparison cannot certify device timing or a driver-specific fault. Show extra bytes and synchronization required for capture and restore the normal no-readback path.

**Needs outside help to finish**  **Hardware.** A real GPU for the timing half.

**Start in**  `crates/slime-gpu` · `crates/slime-cli/src/portable_case` · `apps/dispatch/compute`

#### T06 · Unify diagnostics for editors and agents

**Prerequisites**  [L01](work/L01.md) · [B02](work/B02.md) · [H13](work/H13.md)  
**Coordination keys**  diagnostics

Give the CLI, LSP and agent queries one snapshot, schema and source map. Provide symbol search, references, rename, type-at-point, expansion origins, legal next calls, owner chain, capability paths, minimal rebuild and relevant tests. Generate formatting and safe edits from semantic intent.

**Proof**  A moved declaration, Unicode text, partial syntax, linked library and generated generic get consistent positions. An edit planned on stale text fails without writing. Re-run all 646 spelling controls. No incorrect automatic edit and no gratuitous changes to comments or formatting.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**An editor experience people love.** Completion, references and quick fixes exist. Make completion know types and effects. Add rename, signature help, inline hints for borrows and cost and safe refactors, in VS Code, Zed, JetBrains, Neovim and Emacs.

*Attack it with:* Every part of this that the order can already run: Scripted sessions on large projects and random edits with broken code.

*Finished when:* This order's part works and leaves nothing that would keep Y09 from the full bar, which is measured once, in Y09: Every answer in under 50 ms at one million lines, and a rename never changes meaning in 10,000 tries.

**Errors that hand you the fix.** Each error shows the cause, the rule and a fix that has been compiled before it is offered. Give agents the same thing as short JSON with the exact edit. Group errors that share one cause.

*Attack it with:* 1,000 broken programs with one planted mistake each.

*Finished when:* In 80% the first fix offered is right, every offered fix compiles, and no error repeats a cause.

**The best language for agents to write.** One command that says pass or fail with the next step. Short context packs for any function: types, effects, users, tests and past runs. A repair loop from recording to smallest case to fix to proof. Report the cost of each step.

*Attack it with:* Every part of this that the order can already run: The exam from H05, plus 100 repair tasks, by fresh agents with only these tools.

*Finished when:* This order's part works and leaves nothing that would keep T09 from the full bar, which is measured once, in T09: At least 95% solved, with fewer tokens than the same tasks in Rust by the same agents.

**Start in**  `crates/slime-lsp` · `crates/slime-diagnostics` · `crates/slime-cli/src/context.rs` · `crates/slime-cli/src/mcp.rs` · `crates/slime-cli/src/fix.rs`

#### T07 · Debug a running system at source level

**Prerequisites**  [T01](work/T01.md) · [S07](work/S07.md) · [B04](work/B04.md)  
**Coordination keys**  debugger

Deliver DAP stepping, breakpoints, optimized value visibility, task wait chains, heap and device resource views, and reverse navigation where captured. Hot swap through quiescent points with explicit state migrators and rollback.

**Proof**  Pause at a generic call, inspect an awaiting child and view the value before a failing write. A bad state migration leaves a running scene intact. Compare a successful migration with a restart plus replay. Show optimized-out values honestly.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Change one function, run it at once.** A direct machine code writer for development builds that skips LLVM and the linker, and rewrites only the changed function in place. Release still uses LLVM.

*Attack it with:* Every part of this that the order can already run: Random edits, comparing the patched program with a fresh build.

*Finished when:* This order's part works and leaves nothing that would keep Q08 from the full bar, which is measured once, in Q08: An edit in a 95,000 line program is running within 50 ms, with zero differences in 100,000 edits.

**A debugger that shows real values.** Show lists, maps, enums, ids and tasks as Slime values in every debugger, call functions safely, and break inside kernels through the CPU copy. Optimised builds keep enough to show each variable or say where it went.

*Attack it with:* Print every variable at every line of 100 programs, on each system.

*Finished when:* Development builds show 100% of live variables correctly, and release builds at least 90%.

**Start in**  `crates/slime-debug` · `crates/slime-cli/src/debugging.rs` · `crates/slime-cli/src/dev_host.rs` · `apps/slime_editor`

#### T08 · Generate and shrink language tests

**Prerequisites**  [L01](work/L01.md) · [S01](work/S01.md) · [H07](work/H07.md)  
**Coordination keys**  generators

Build type-directed program, schedule, edit and API-sequence generators. Use independent executable reference semantics for a small core. Preserve well-typedness, diagnostic identity and the first mismatching observation when shrinking. Keep separate positive and rejection generators.

**Proof**  Seed a wrong drop, incorrect alias decision, schedule divergence and stale cache. Produce a short reproducer for each. Check shrink stability twice on a fresh host. Count distinct programs independently of optimization and target variants.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Write a generator for whole Slime programs.** Generate typed programs that use every feature: ownership, views, closures, generics, traits, collections, text, tasks, effects, numbers and GPU kernels. Each program comes with an oracle: same answer on every backend, and no trap that the generator did not plan. A second mode plants one ownership error and expects a refusal. Shrink failures automatically.

*Attack it with:* Break each compiler pass on purpose in 200 ways and count how many the generator catches.

*Finished when:* At least 95% of planted faults found and every feature in H04's table reached.

**Start in**  `crates/slime-cli/src/prop_test.rs` · `crates/slime-replay/src/prop.rs` · `bench/v008/conformance`

#### T09 · Measure changes by agents and new users

**Prerequisites**  [Q01](work/Q01.md) · [T04](work/T04.md) · [T06](work/T06.md) · [L09](work/L09.md) · [P06](work/P06.md) · [H05](work/H05.md)  
**Coordination keys**  study

Freeze an unseen task set and reference oracle outside implementation worktrees. Compare ordinary repo tools and compiler-supplied context with matched budgets. Add first-use tasks for a developer coming from Rust, Blood and a scripting language.

**Proof**  Run the registered study with cost authorization. Report paired task success, valid fixes, harmful edits, tokens, tool calls, elapsed work and confidence by task family. A patch that changes the tests, loses behavior or misses the holdout fails.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**The best language for agents to write.** One command that says pass or fail with the next step. Short context packs for any function: types, effects, users, tests and past runs. A repair loop from recording to smallest case to fix to proof. Report the cost of each step.

*Attack it with:* The exam from H05, plus 100 repair tasks, by fresh agents with only these tools.

*Finished when:* At least 95% solved, with fewer tokens than the same tasks in Rust by the same agents.

**Needs outside help to finish**  **People.** Developers for the new user half of the study. **Money.** Paid agent trials with two providers. The cost is approved before the first run.

**Start in**  `bench/v008/agents` · `bench/v009/everyday`

### P · Packages, systems and interop

Replace a module safely, then support entire applications and devices.

#### P01 · Make dependency resolution reproducible

**Prerequisites**  [R19](work/R19.md)  
**Coordination keys**  resolver

Finish version ranges, target features, optional dependencies, overrides, workspaces with mixed editions, offline mirroring and conflict explanations. Resolve to content-addressed sources and lock compiler, target and interface constraints.

**Proof**  Rebuild from a copied vendor tree without network or registry state on three hosts. Same inputs yield the same graph. Detect missing or modified sources, mutually exclusive features, cycles and incompatible language requirements before compiling.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A registry that can't be quietly changed.** Every version is signed, stored by content and written to a public log anyone can check. Names have owners, deleted versions stay blocked and mirrors are easy. Build it in Slime, on Slime's own server and tables.

*Attack it with:* Every part of this that the order can already run: Attack it: stolen key, changed file, rolled back index, look-alike name.

*Finished when:* This order's part works and leaves nothing that would keep Y10 from the full bar, which is measured once, in Y10: All attacks are blocked or shown to the user, and installs work while the registry is down.

**Start in**  `crates/slime-pkg/src/graph.rs` · `crates/slime-pkg/src/lockfile.rs` · `crates/slime-pkg/src/vendor.rs` · `crates/slime-pkg/src/manifest.rs`

#### P02 · Make packages safe to adopt

**Prerequisites**  [P01](work/P01.md) · [L06](work/L06.md)  
**Coordination keys**  pkg-policy

Use existing verified index and standard signing libraries for immutable package manifests, provenance, yanks, rollback and explicit owner changes. Keep install passive. Declare host tools, native links and transitive grants. Show capability, license, size and ABI deltas before upgrades.

**Proof**  A clean client resolves a private mirror offline. A newly requested network grant, changed native input or undeclared install action stops the update. Show the dependency path and preserve the previous working lock. Test with a local fixture registry only.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A registry that can't be quietly changed.** Every version is signed, stored by content and written to a public log anyone can check. Names have owners, deleted versions stay blocked and mirrors are easy. Build it in Slime, on Slime's own server and tables.

*Attack it with:* Every part of this that the order can already run: Attack it: stolen key, changed file, rolled back index, look-alike name.

*Finished when:* This order's part works and leaves nothing that would keep Y10 from the full bar, which is measured once, in Y10: All attacks are blocked or shown to the user, and installs work while the registry is down.

**Give each dependency only what it needs.** Building a package runs none of its code outside the compile-time sandbox. The manifest lists what each dependency may do, an update that asks for more stops and asks, and foreign code is marked as able to do anything.

*Attack it with:* Replay the 2026 build script attack and 50 other known attacks in a test registry.

*Finished when:* All attacks that use Slime code fail at check time with a clear message, and the rest are visibly marked.

**Start in**  `crates/slime-pkg/src/trust.rs` · `crates/slime-pkg/src/add.rs` · `crates/slime-pkg/src/upgrade.rs`

#### P03 · Offer compatibility checks before an upgrade

**Prerequisites**  [P02](work/P02.md) · [L12](work/L12.md) · [T04](work/T04.md)  
**Coordination keys**  interface

Compare type, layout, source, error, ownership, capability and performance contracts. Replay downstream consumer cases before committing an upgrade. Supply edition migrators and source-preserving fix previews with reversal instructions.

**Proof**  Publish fixture releases to an isolated test index. Detect a source-compatible change that widens a view lifetime requirement and one that increases peak memory. Upgrade and restore a real multi-package app with identical verified behavior.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Check a change against last week.** Run a new version against thousands of saved runs in parallel and group the differences by cause. Each group is marked wanted or not. A deployment can require it. When the new code asks the world for something the recording doesn't have, say so instead of guessing.

*Attack it with:* Order service history with 40 planted changes, half harmless.

*Finished when:* All 20 harmful changes found, all 20 harmless ones passed, and a day of requests checked in under a minute here.

**Upgrades that prove themselves.** Compare the public shape of the new version, run its users' tests and recordings against it, and report any change in behaviour or grants before you accept it.

*Attack it with:* 100 real upgrades in our packages with 30 planted breaks.

*Finished when:* All 30 found, no false alarm on the other 70, and one command applies the safe ones.

**Start in**  `crates/slime-pkg/src/iface.rs` · `crates/slime-cli/src/upgrade.rs` · `bench/v008/upgrade`

#### P04 · Specify a durable foreign boundary

**Prerequisites**  [L05](work/L05.md) · [L06](work/L06.md) · [L11](work/L11.md) · [L13](work/L13.md)  
**Coordination keys**  abi

Standardize a versioned C-facing ABI for slices, strings, records, errors, opaque handles, callbacks, async completion and caller-owned buffers. Keep native layout private by default. Define panic containment, alignment, threading, aliasing, ownership, teardown and allocator provenance.

**Proof**  Read independent C and C++ fixtures in both directions on 32- and 64-bit targets. Round-trip empty, embedded NUL, Unicode, misaligned and oversized inputs. Reject incompatible declarations. Every successful allocation is freed by its documented owner exactly once.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Use any C library, safely.** Import headers directly, including macros, callbacks, unions and variable arguments. Propose ownership notes and check them in debug builds. A risky library can run in its own sandbox. Ship a C compiler so no other tool is needed. `slime bind` already imports simple headers and is the base.

*Attack it with:* Every part of this that the order can already run: SQLite, zlib, libpng, SDL, OpenSSL and the system headers of each platform.

*Finished when:* This order's part works and leaves nothing that would keep P07 from the full bar, which is measured once, in P07: All six work from their unmodified headers, and direct calls cost the same as from C.

**Work with C++.** Import classes, templates, exceptions and standard containers as views, and export Slime types back. Build both sides in one step.

*Attack it with:* Every part of this that the order can already run: Mix Slime into three large open C++ projects.

*Finished when:* This order's part works and leaves nothing that would keep P07 from the full bar, which is measured once, in P07: One file in each is replaced, all their tests pass, and strings and vectors cross without a copy.

**Start in**  `crates/slime-interop/src/abi.rs` · `crates/slime-interop/src/c_emit.rs` · `crates/slime-interop/src/audit.rs`

#### P05 · Replace one Rust module with Slime

**Prerequisites**  [P04](work/P04.md) · [P01](work/P01.md)  
**Coordination keys**  rust-bridge

Generate safe borrowed wrappers and Cargo build metadata over the stable boundary. Support existing Rust libraries in Slime with explicit audited bindings, cancellation and a bounded scheduler adapter. Preserve ordinary cargo test, profiling and debugging.

**Proof**  Replace one streaming parser in an otherwise unchanged Rust service, then call a Rust dependency from Slime. Demonstrate Cargo-only consumption from a prepared artifact, no copy per borrowed payload, original behavior and rollback. Measure crossing overhead separately and end to end. Include a Rust async caller and an ordinary thread. Neither may block the host executor while waiting on a Slime callback.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Use Rust crates, and be used by them.** Read a crate's public description and make safe Slime wrappers for its types, traits, iterators and async calls. Export Slime packages as normal crates. Async calls map onto parked tasks from S04.

*Attack it with:* Our own Rust programs plus the 50 most used crates.

*Finished when:* 45 of 50 work without hand written glue, and the rest say exactly what is missing.

**Start in**  `crates/slime-interop/src/rust_emit.rs` · `crates/slime-cli/tests/rust_reuse.rs` · `packages/stream_parser`

#### P06 · Give Blood users a verified migration path

**Prerequisites**  [P04](work/P04.md) · [L12](work/L12.md) · [S07](work/S07.md) · [Q01](work/Q01.md)  
**Coordination keys**  blood-bridge

Pin the actual Blood release. Map resource ownership, service effects, error unions, property tests, generic collections, task scopes and packaging to executable Slime examples. Prefer a validated module boundary when supported. Supply a typed process protocol otherwise and name the cost.

**Proof**  Port a bounded service and a data transform. Replay identical fixtures in each original and port. Verify cancellation, output order, cleanup and errors. Unsupported semantics must produce a migration note. Publish changed lines, changed dependencies and all manual decisions.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Move from Blood, C and Go too.** Blood's `needs` becomes `uses` and its `fails` becomes `Result`. Write each mapping so that Z02 can build its translator from it.

*Attack it with:* The three matched Blood programs in the repo.

*Finished when:* All three move with every test agreeing, and the share of functions that needed no edit is recorded. Z02 measures the full bar of 85%.

**Start in**  `docs/v0.4-blood-status.md` · `bench/v03` · `apps/order_service`

#### P07 · Make Slime a library for other ecosystems

**Prerequisites**  [P04](work/P04.md) · [G04](work/G04.md)  
**Coordination keys**  bindings

Generate typed Swift, Kotlin, Python, C++ and TypeScript surfaces and a versioned Wasm component interface. Model buffer retention, callbacks, cancellation, thread affinity, host memory growth and managed-object finalization. Share conformance vectors with C and Rust.

**Proof**  Use a single buffer processor and streaming decoder from every host. Force collection and cancellation during callbacks, browser memory growth and consumer shutdown. Validate zero-copy where legal, disclose all other copies and build with standard host tools.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Use any C library, safely.** Import headers directly, including macros, callbacks, unions and variable arguments. Propose ownership notes and check them in debug builds. A risky library can run in its own sandbox. Ship a C compiler so no other tool is needed. `slime bind` already imports simple headers and is the base.

*Attack it with:* SQLite, zlib, libpng, SDL, OpenSSL and the system headers of each platform.

*Finished when:* All six work from their unmodified headers, and direct calls cost the same as from C.

**Work with C++.** Import classes, templates, exceptions and standard containers as views, and export Slime types back. Build both sides in one step.

*Attack it with:* Mix Slime into three large open C++ projects.

*Finished when:* One file in each is replaced, all their tests pass, and strings and vectors cross without a copy.

**Ship Slime inside every other language.** Add Python, Node, Kotlin, C# and Go with native types on each side, and share large arrays without copying.

*Attack it with:* One kernel and one library in all of them, on three systems.

*Finished when:* One command makes an installable package for each, and a million element array crosses with no copy.

**Start in**  `crates/slime-interop/src/swift_emit.rs` · `crates/slime-interop/src/ts_emit.rs` · `crates/slime-interop/src/slime_wasm.rs`

#### P08 · Build for the machine the user names

**Prerequisites**  [P01](work/P01.md) · [B05](work/B05.md) · [H10](work/H10.md)  
**Coordination keys**  toolchain

Ship target descriptors with data layout, runtime, linker, SDK, CPU feature minimums, debug format and supported capabilities. Support static and dynamic linking, cross-target diagnostics, offline toolchains, symbols, native profilers and reproducible provenance.

**Proof**  Compile from clean offline installs to Linux GNU and musl, macOS, Windows, browser and WASI. Verify symbols and line tables in platform tools. Run on real target hosts. Rebuild twice with identical unsigned payloads under the same target recipe. Account for signing variance separately.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Run on every machine that matters.** x86-64, ARM64, RISC-V 64 and 32, 32 bit ARM and Thumb, Wasm 32 and 64, on Linux with glibc and musl, Windows, Mac, iOS, Android and FreeBSD. Xtensa needs its own backend plan and gets one. `usize` has one written rule per target width, tested on each. Build any target from any machine with one download. State a support tier for each and test it to match.

*Attack it with:* The conformance table on real hardware or emulators for each target.

*Finished when:* Every first tier target passes everything, and a cross build needs no other installed tool.

**Builds anyone can repeat.** Workspaces, features that only add, several targets, foreign libraries, tests and packaging in one declared graph with a shared cache. No clock, path or machine detail may enter a build.

*Attack it with:* Every part of this that the order can already run: Build every app twice on different machines, folders and users.

*Finished when:* This order's part works and leaves nothing that would keep Q09 from the full bar, which is measured once, in Q09: Every output matches byte for byte, and a clean checkout with a warm shared cache builds in under 5 seconds.

**Needs outside help to finish**  **Hardware.** One real machine for each promised target. **People.** Signing identities for Mac and Windows, which belong to the project owner.

**Start in**  `tools/dist` · `crates/slime-cli/src/native_output` · `crates/slime-llvm/src/driver.rs`

#### P09 · Make the runtime optional on bare metal

**Prerequisites**  [L06](work/L06.md) · [L07](work/L07.md) · [L11](work/L11.md) · [P08](work/P08.md) · [L13](work/L13.md)  
**Coordination keys**  freestanding

Separate core, allocator, hosted and device libraries. Define startup, linker sections, fixed stacks, panic handlers, volatile device access, interrupt-safe data handoff, lock-free atomics and isolated target intrinsics. Make every runtime requirement visible.

**Proof**  Boot one Cortex-M and one RISC-V board. Sample input in an interrupt, apply a filter and report results with no allocator, scheduler or OS symbols. Compare deterministic outputs against the host oracle. Measure flash, stack high-water and deadline misses. Emulation supplements hardware.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Run with no operating system.** A core library with no heap and no system, start code, interrupts, chosen trap behaviour, linker layout and a compile-time stack bound. Interrupts and tasks share one safety rule.

*Attack it with:* Blink, serial, sensor and radio programs on boards and emulators for three chip families.

*Finished when:* Blink fits in 2 KB, and all four run on ARM, RISC-V and Xtensa boards.

**Needs outside help to finish**  **Hardware.** One Cortex-M board and one RISC-V board.

**Start in**  `crates/slime-mir/src/no_alloc.rs` · `crates/slime-llvm/src` · `runtime`

#### P10 · Let Slime build its own tools

**Prerequisites**  [P01](work/P01.md) · [L12](work/L12.md) · [B02](work/B02.md)  
**Coordination keys**  bootstrap

Implement a formatter, package manifest reader and one substantial compiler pass in Slime. Keep a separately implemented verifier, documented bootstrap seed, reproducible build recipe and standalone failure reporter. Replace production paths only after parity.

**Proof**  Reformat the source corpus twice with stable syntax and comments. Compare diagnostics, emitted artifacts and invalidation for both pass implementations. Bootstrap from a clean machine with no circular tool requirement. Publish host compiler time and distribution size.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Format, lint and document in one style.** `slime fmt` works today. Keep it free of options and prove it stable, add lints written in Slime, and docs whose examples run and whose pages show effects, growth and allocation for each function.

*Attack it with:* Every part of this that the order can already run: Format every file twice, format random programs and compare meaning.

*Finished when:* This order's part works and leaves nothing that would keep Y09 from the full bar, which is measured once, in Y09: Formatting is stable, never changes meaning and takes under 1 second for a million lines.

**Start in**  `crates/slime-syntax` · `crates/slime-stdlib` · `packages/stream_parser` · `tools/check_docs_codeblocks.sh`

### V · Speed engines

Make the compiler and the code it produces the fastest there is.

#### V01 · One meaning, many backends

**Prerequisites**  [L01](work/L01.md) · [L07](work/L07.md) · [H02](work/H02.md) · [H04](work/H04.md) · [H09](work/H09.md) · [H10](work/H10.md) · [H11](work/H11.md)  
**Coordination keys**  operation-table

One table describes each MIR operation: types, traps, effects, meaning and tests. Generate the simple cases for every backend and a test for the rest. A backend that lacks an operation says so at check time with a code. Bring the H04 count of cells that pass the check and then fail to build to zero.

**Proof**  The conformance table and the generator, on every backend. Finished when: Adding an operation in one place reaches every backend or fails the check, and no feature passes the check and then fails to build.

**Start in**  `crates/slime-mir/src/ir.rs` · `crates/slime-llvm/src/emit.rs` · `crates/slime-vm/src/vm.rs` · `crates/slime-cranelift/src/lower.rs`

#### V02 · Beat C where the compiler knows more

**Prerequisites**  [V01](work/V01.md) · [L02](work/L02.md) · [B03](work/B03.md) · [H06](work/H06.md)  
**Coordination keys**  proved-facts

The planets test takes 251 ms against Rust's 181. Slime knows more about aliasing and effects than Rust does and should use it. Pass proved facts to LLVM: no overlap, known ranges, no effects, alignment. Remove bounds and overflow checks that can't fail, lift the rest out of loops, inline across packages and pick the layout of data that isn't shared outside. Faster than C is the goal; the number below is the bar.

**Proof**  The project's own 60 kernels against the matching Rust with overflow checks on in both, with B03 checking each pass. Publish the gap against Rust's default release build beside it. Finished when: no kernel is slower than Rust by more than 2%, at least 20 are faster by 10% or more, and none is more than 5% behind Rust's default release build, which leaves overflow checks off.

**Start in**  `crates/slime-check/src/output.rs` · `crates/slime-llvm/src/emit.rs`

#### V03 · SIMD without the pain

**Prerequisites**  [V01](work/V01.md) · [D03](work/D03.md) · [H12](work/H12.md)  
**Coordination keys**  grammar lanes

A vector type with any lane count, masks and shuffles, and `@lanes` to run a scalar function across lanes, including branches. Build several versions and choose at start. Cover SSE, AVX2, AVX-512, NEON, SVE, RISC-V vectors and Wasm. Proposed syntax:

```text
@lanes
fn shade(depth: f32, light: f32) -> f32 {
    if depth > 1.0f32 { 0.0f32 } else { light * (1.0f32 - depth) }
}
```


**Proof**  Each operation against its scalar form on real and emulated chips. Finished when: The same bits as scalar code, and at least 80% of a hand tuned version on 20 kernels.

**Needs outside help to finish**  **Hardware.** Chips with AVX-512, SVE and RISC-V vectors for the final check. Emulators cover the rest.

**Start in**  `crates/slime-llvm/src/emit.rs` · `crates/slime-lower/src/vectors.rs`

#### V04 · Tune releases with real runs

**Prerequisites**  [V02](work/V02.md) · [T02](work/T02.md)  
**Coordination keys**  profile-guided

Turn recordings into a profile and use it for layout, inlining and specialisation. The recording also proves that the tuned build gives the same answers.

**Proof**  Order service and Shop, tuned on one day of recordings and tested on another. Finished when: At least 10% faster on both, with every recorded answer unchanged.

**Start in**  `crates/slime-llvm/src/driver.rs` · `crates/slime-replay/src/slimerun.rs`

#### V05 · Answer every edit in ten milliseconds

**Prerequisites**  [B02](work/B02.md) · [E04](work/E04.md) · [H08](work/H08.md) · [H12](work/H12.md) · [L02](work/L02.md)  
**Coordination keys**  query-engine

`slime check --watch` rechecks the whole program after a one line edit: 1,100 ms for 95,000 lines, no faster than starting cold at 1,195 ms, and its own report says `incremental: false`. Make small, cached questions the only way to compile: parse this file, type this function, borrow check this body. An edit inside a function reruns only that function. An edit to its signature reruns its users. The command line, editor, test runner and builds all ask the same questions. Parse and check on all cores with no shared locks on the hot path, pack the trees tightly and reuse memory.

**Proof**  Random edits on projects from 1,000 to 5 million lines, compared with a clean check every time. Generated projects and our own, on 1 to 64 cores. Time every answer from the file save to the printed message, measured outside the tool, and report the 99th percentile. Finished when: A body edit answers in under 10 ms at 95,000 lines and under 50 ms at 4 million here, with zero differences in one million edits. One million lines check from cold in 2 seconds on these 4 cores, with identical output at any core count.

**Start in**  `crates/slime-db/src` · `crates/slime-cli/src/test_watch.rs`

### M · Exact GPU and models

Give the same answer on every chip, then learn on top of it.

#### M01 · The same answer on every GPU

**Prerequisites**  [G06](work/G06.md) · [E01](work/E01.md) · [V01](work/V01.md) · [H03](work/H03.md)  
**Coordination keys**  exact-gpu

Exact by default: correctly rounded versions of the operations a chip gets wrong, plain chip operations where a startup test and a proof show they are right. `@within(ulps)` states a tolerance to gain speed, and the type system carries it so an inexact value can't reach a place that needs an exact one. Replays record which mode ran.

**Proof**  All `f32` inputs for one argument operations and a billion pairs for two, on real NVIDIA, AMD, Intel, Apple, Qualcomm and ARM chips. Finished when: Bit for bit equality on all six, with the cost of exactness published per operation and under 1.3 times on our 30 kernels.

**Needs outside help to finish**  **Hardware.** Real NVIDIA, AMD, Intel, Apple, Qualcomm and ARM graphics chips.

**Start in**  `crates/slime-gpu` · `crates/slime-lower/src/gpu_lower.rs`

#### M02 · Gradients of any function

**Prerequisites**  [V01](work/V01.md) · [L04](work/L04.md) · [V02](work/V02.md)  
**Coordination keys**  gradients

Transform MIR to compute derivatives, forward and reverse, through loops, branches, structs and views. Effects make it plain which code is safe to differentiate. Choose what to store and what to recompute by memory budget. Proposed syntax: `let (loss, slope) = grad(simulate)(launch_angle)`.

**Proof**  Compare with finite differences in high precision, for every maths function and 50 programs. Finished when: All agree within the stated bound, and a reverse pass costs at most 3 times the original.

**Start in**  `crates/slime-mir/src/semantics.rs` · `crates/slime-math`

#### M03 · Train and run models in Slime

**Prerequisites**  [G07](work/G07.md) · [G12](work/G12.md) · [M01](work/M01.md) · [M02](work/M02.md)  
**Coordination keys**  models

Shape checked layers, optimisers, attention, quantised weights, a tokenizer and importers for common model files. Use a phone's or laptop's AI chip where it meets the stated tolerance. Training is replayable: the same seed, data and program give the same weights on any chip.

**Proof**  Train a small image model and a small text model from start to end; load three open model families. Finished when: The same final weights by hash on CPU and two GPU makers, speed within 1.5 times of the leading C++ runner for the same model, and a web build under 1 MB before weights.

**Needs outside help to finish**  **Hardware.** Two makers of graphics chip able to train the test models. **Money.** Training time on those machines, if they are rented.

**Start in**  `packages` · `bench/v008/compute`

#### M04 · Spread one program across many machines

**Prerequisites**  [M03](work/M03.md) · [S08](work/S08.md) · [G09](work/G09.md) · [W04](work/W04.md)  
**Coordination keys**  clusters

A typed graph spans CPU, several GPUs and separate machines. The compiler places work, shows every byte that crosses a link, and recovers a lost worker from the last snapshot without repeating an effect. Add gradient exchange so M03's training runs across the cluster with the same weights as one machine in exact mode. This carries the roadmap's cluster and distributed training directions into v0.1.0.

**Proof**  Train the M03 text model on 1, 2 and 4 machines, kill a worker at random points and compare the final weights by hash. Validate the numbers against an independent implementation. Finished when: every run ends with the same weights, no effect repeats, and adding machines gives at least 80% of linear speed on the test model.

**Needs outside help to finish**  **Hardware.** Four machines with GPUs on one network. **Money.** Renting them, if they are not owned.

**Start in**  `crates/slime-gpu` · `apps/relay`

### X · Real applications

Prove the public interfaces through demanding products.

#### X01 · Run professional text tools on real inputs

**Prerequisites**  [L09](work/L09.md) · [L10](work/L10.md) · [B03](work/B03.md)  
**Coordination keys**  cli-apps

Ship complete documented command subsets with pipes, binary-safe I/O, exits, flags, diagnostics, streaming, cancellation and bounded backpressure. Use ordinary Slime packages for traversal, search, serialization and aggregation.

**Proof**  Differentially test against pinned reference tools for every advertised behavior. Exercise malformed, Unicode, empty and multi-gigabyte inputs larger than RAM. Stream bounded operations without resident growth. Publish throughput, cold launch, RSS and complete artifact bytes.

**Start in**  `apps/slimegrep` · `apps/slimejq` · `apps/slimecsv` · `bench/slimegrep` · `bench/slimejq` · `bench/slimecsv`

#### X02 · Make Notes a reference desktop app

**Prerequisites**  [L10](work/L10.md) · [P08](work/P08.md) · [S07](work/S07.md)  
**Coordination keys**  desktop notes

Provide native input, clipboard, resizing, font fallback, grapheme movement, accessibility roles, focus order, mouse selection, undo, file dialogs, crash recovery and durable save. Bound the queue between native input and rendering. Expose persistent revocable grants with clear scope.

**Proof**  Run physical keyboards, system Japanese and Chinese composition, screen reader navigation, right-to-left text, emoji, drag, paste and interrupted save on macOS, Windows and Linux. A 1 ms input stream round-trips with zero dropped or reordered edits. Measure last-key-to-paint and drain time.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**First class desktop apps.** Native windows on Windows, Mac and Linux (X11 and Wayland) behind the platform contract, with several windows, high density screens, drag and drop, and signed self updating installers.

*Attack it with:* Real input through the running app for each feature on each system: typing, pasting, dragging, several windows and high density screens.

*Finished when:* The same app source passes on all three systems. X03 builds the installer walk and proves the size and the start time.

**Needs outside help to finish**  **Hardware.** Real keyboards, Japanese and Chinese input and a screen reader on a Mac, a Windows machine and a Linux machine.

**Start in**  `apps/notes` · `runtime/slime-rt-desktop` · `std/ui.slime`

#### X03 · Deliver complete desktop installers

**Prerequisites**  [X02](work/X02.md) · [P02](work/P02.md) · [B05](work/B05.md)  
**Coordination keys**  dist

Package Notes and Dispatch as native desktop artifacts. Resolve Linux runtime dependencies including HarfBuzz, split symbols, preserve licenses and preserve application identity through upgrades. Verify origin through platform-standard mechanisms and rehearse rollback locally.

**Proof**  Exercise fresh install, menu launch, offline restart, permission revocation, upgrade, rollback and uninstall on disposable clean hosts for macOS, Windows, Debian and AppImage. Keep user documents intact. Report installed, compressed, library and debug bytes separately. No publication.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**First class desktop apps.** Native windows on Windows, Mac and Linux (X11 and Wayland) behind the platform contract, with several windows, high density screens, drag and drop, and signed self updating installers.

*Attack it with:* Build the installer walk here and drive it by real input for each feature. Q04 runs it again on the final candidate.

*Finished when:* The same app source passes on all three systems, installs under 5 MB and opens in under 150 ms.

**Needs outside help to finish**  **Hardware.** Clean Mac, Windows and Linux desktops to install on and wipe.

**Start in**  `apps/dispatch/desktop` · `tools/dist` · `crates/slime-app`

#### X04 · Use the same core on phones

**Prerequisites**  [P07](work/P07.md) · [G06](work/G06.md) · [T04](work/T04.md)  
**Coordination keys**  mobile

Provide a small iOS and Android host for a shared Slime document processor and interactive compute view. Bring layout, touch, accessibility, suspend, battery pressure, rotation and platform file access through explicit host interfaces.

**Proof**  Run on physical iOS and Android. Background during a write, resume after a device loss, rotate during a job and reopen offline. Preserve logical state and accessible focus. Measure wake latency, battery-domain energy where calibrated, memory and payload.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Real iPhone and Android apps.** Windows, touch, keyboard, camera, location, notifications and background work through capabilities, using the system's own widgets where people expect them. `slime run --device` puts the app on a phone.

*Attack it with:* Notes and a game on real phones, through sleep, calls, rotation and low memory.

*Finished when:* Both apps pass store checks, start in under 300 ms, and a crash on the phone opens as a replay on the desk.

**Needs outside help to finish**  **Hardware.** One iPhone and one Android phone. **People.** A developer account for each phone platform.

**Start in**  `crates/slime-interop` · `apps/dispatch` · `runtime/slime-rt-web`

#### X05 · Build a real asset and game pipeline

**Prerequisites**  [L10](work/L10.md) · [G07](work/G07.md) · [T07](work/T07.md)  
**Coordination keys**  assets

Use one typed asset pipeline for import, scene hierarchy, geometry, collision, animation, material binding, level streaming and incremental rebuild. Give Slime code control over entities and systems. Keep device objects, authored assets and simulation identity separate.

**Proof**  Load a scene with an intentional gap, flipped winding, bad transform and collision. Map diagnostics to original geometry. Correct one mesh without rebuilding the scene. Replay fixed inputs across live reload and device replacement. Compare simulation state and declared visual invariants.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A renderer worth building a game on.** Meshes, materials, lights, shadows, many instances, text in 3D, post effects and ray queries where the chip has them. Shaders are Slime functions, so CPU code and shader share types, and one can test the other.

*Attack it with:* Every part of this that the order can already run: Golden pictures per chip with stated tolerance, and frame time on five scenes.

*Finished when:* This order's part works and leaves nothing that would keep Y07 from the full bar, which is measured once, in Y07: One million visible instances at 60 frames a second on a mid range GPU, and shader and CPU versions of each material agree.

**Needs outside help to finish**  **Hardware.** A mid range graphics card, to run the scene and lose the device on purpose.

**Start in**  `packages/asset_3d` · `packages/geom_3d` · `bench/asset_3d` · `apps/slime_importer` · `apps/apex_vela`

#### X06 · Run browser games and simulation offline

**Prerequisites**  [G04](work/G04.md) · [G09](work/G09.md) · [T05](work/T05.md)  
**Coordination keys**  web-apps

Build interactive graphics with a deterministic simulation clock, resumable inputs, asset budgets and explicit CPU, WebGL2 and WebGPU profiles. Add a fluid workload with accuracy, boundary and stability measures alongside the particle test.

**Proof**  Open single-file Orbit with network disabled. Replay a 64 KiB input stream with device interruptions and no lost logical step. Verify 100,003 particles, display quality and size. Measure long-run mass drift, finite state and boundary behavior on the fluid fixture.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**The best way to write for the web.** Full page access, components, server rendering that wakes up in the browser, waiting tasks through the browser's own suspension, workers and WebGPU. Generate types for JavaScript in both directions.

*Attack it with:* Three sites in Chrome, Safari and Firefox, on slow phones and links.

*Finished when:* A working interactive page under 10 KB compressed, and all three sites pass in all three browsers.

**Needs outside help to finish**  **Hardware.** A machine with a real GPU and three browsers.

**Start in**  `apps/orbit` · `apps/fluid` · `tools/bundle_web.mjs`

#### X07 · Ship an audio processor across hosts

**Prerequisites**  [G11](work/G11.md) · [P07](work/P07.md) · [T07](work/T07.md)  
**Coordination keys**  audio

Express a reusable DSP graph in Slime. Use native plug-in, browser worklet and standalone instrument hosts. Keep graph compilation, MIDI ingestion, file work, hot replacement and synchronization out of the callback.

**Proof**  Verify parameter automation and sample output with generated impulses, tones and silence. Test buffer sizes, sample-rate changes, repeated host unload and concurrent GPU rendering. Meet callback bounds in a real host and report every glitch.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Sound that never clicks.** Real devices on every platform, plugins, MIDI, mixing and effects. `@realtime` refuses anything that can block or allocate, all the way down.

*Attack it with:* A synth and an effect in three hosts under full CPU load.

*Finished when:* No missed buffer at 64 samples in a sustained run, and the checker refuses all 25 planted blocking calls.

**Needs outside help to finish**  **Hardware.** An audio interface and a real audio host program.

**Start in**  `apps/slime_studio` · `apps/slime_synth` · `packages/audio_biquad` · `crates/slime-interop/src/clap_emit.rs`

#### X08 · Serve an end-to-end product

**Prerequisites**  [S05](work/S05.md) · [S06](work/S06.md) · [P03](work/P03.md) · [T04](work/T04.md) · [S08](work/S08.md)  
**Coordination keys**  shop

Take a request through HTTP, validation, authorization, typed SQL, event delivery, a browser client and operational diagnostics. Add migrations, graceful drain, overload budgets, idempotency and inspectable request-to-task correlation. Use scoped capability providers.

**Proof**  Exercise cancellation before and after commit, replay after schema evolution, restart with outstanding work and concurrent reservations. Reconcile durable data independently. Meet Shop and W5 budgets. Confirm a failed upgrade preserves the last usable database and application.

**Start in**  `apps/slime_shop` · `apps/order_service` · `apps/relay`

#### X09 · Run on-device inference and science

**Prerequisites**  [G12](work/G12.md) · [P07](work/P07.md) · [T05](work/T05.md)  
**Coordination keys**  science

Use a pinned open fixture and a transparent numerical reference for local image inference and a scientific stencil. Include preprocessing, typed tensor layout conversion, execution, accuracy, export and memory reclamation. Permit specialized library calls through the same declared interface.

**Proof**  Measure end-to-end batches of 1 and 32, contiguous and strided data, cold upload and resident execution. Report error distribution against higher precision. Reproduce an intermediate mismatch. Publish latency, throughput, energy where available and device memory against tuned implementations.

**Start in**  `packages` · `bench/v008/compute` · `apps/fluid`

#### X10 · Use Slime as an embedded extension language

**Prerequisites**  [P04](work/P04.md) · [P02](work/P02.md) · [S02](work/S02.md) · [T04](work/T04.md)  
**Coordination keys**  hosting

Expose a reentrant host API with isolated instances, deterministic inputs, bounded memory and work, cooperative cancellation, hot replacement and explicit capability providers. Allow native plugins only under a separately declared trust model.

**Proof**  Drive one policy from C, Rust and a browser. Cancel a nonterminating guest, reject an undeclared host operation and keep a neighboring instance responsive. A failed update leaves the previous guest usable. Verify identical outputs offline.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Plugins you can load without fear.** Load a Slime package at run time, as native code or in a Wasm sandbox, with a typed interface, a list of grants and limits on time and memory. A plugin fault ends the plugin only, and its calls join the recording.

*Attack it with:* An editor with ten plugins, three of them hostile.

*Finished when:* The hostile three can't read, slow or stop the host, and a native plugin call costs under 5 ns.

**Start in**  `crates/slime-vm` · `crates/slime-cli/src/cartridge.rs` · `crates/slime-interop`

### F · Dispatch Live

Combine portable compute, durability and replay in one experiment.

#### F01 · Write the Dispatch Live oracle first

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  live-oracle

Define the shared input, score, tie, occupancy, render, durable receipt and failure formats in the flagship contract. Implement a separate wide-integer scalar oracle and independent receipt checker. Freeze public seeds and sealed holdouts outside production code.

**Proof**  Show that the oracle catches tie reversal, a missing tail lane, double reservation, stale generation and a wrong intermediate update with the correct final bytes. Validate on zero to seven locations exhaustively. Do not import production kernels.

**Start in**  `apps/dispatch/README.md` · `apps/dispatch/replay` · `bench/v008/oracle` · `packages/dispatch_score`

#### F02 · Deliver the whole scalar product

**Prerequisites**  [F01](work/F01.md) · [L09](work/L09.md) · [L10](work/L10.md) · [S06](work/S06.md) · [R19](work/R19.md)  
**Coordination keys**  live-app

Implement the typed query, movement, stable compaction, top eight and authoritative reservation with a scalar plan. Keep one reusable Slime package shared by command line, server and browser. Expose a replayable event schema and deterministic fixtures.

**Proof**  Run fixtures including 1,048,579 locations with no GPU. Match every ID, rank, frame-state observation and receipt. Retry after a lost response and a stale read. Keep old Dispatch behavior and its separate 100,003-point measurements intact.

**Start in**  `apps/dispatch/server` · `apps/dispatch/web` · `packages/dispatch_score`

#### F03 · Execute one source everywhere

**Prerequisites**  [F02](work/F02.md) · [G10](work/G10.md) · [P05](work/P05.md) · [T05](work/T05.md)  
**Coordination keys**  live-compute

Express the same stages using the public graph API. Add a resident render consumer, CPU and browser support, auto placement, forced devices, explicit limits, a generated Rust consumer and first-divergence inspection. Keep all app-specific recognition out of the compiler.

**Proof**  Run the exact package on scalar, SIMD, parallel, browser and physical GPU paths. Force losses at submission, completion and publish. Confirm exact IDs and bounded transfers. The Rust host must switch back to its prior component without rewriting application logic.

**Needs outside help to finish**  **Hardware.** The reference graphics chips for the million point run.

**Start in**  `apps/dispatch/compute` · `apps/dispatch/web` · `crates/slime-gpu`

#### F04 · Make the demonstration independently repeatable

**Prerequisites**  [F03](work/F03.md) · [X03](work/X03.md) · [X08](work/X08.md) · [T04](work/T04.md)  
**Coordination keys**  live-proof

Package an offline demonstration, raw results, verifier, trace, editable source, independent ledger, matched competitor projects and a short walkthrough. Include a one-action switch among automatic, forced and unavailable hardware. Display correct, wrong, over-budget and insufficient-evidence outcomes.

**Proof**  A second operator using a clean kit reproduces a full failure, locates the earliest bad decision, changes code, checks the repair and reruns the case as a normal test. A hidden changed tie rule and a silent CPU route in a forced GPU trial must both fail.

**Needs outside help to finish**  **People.** One person who has not worked on Slime, to repeat the demonstration. **Hardware.** A second machine with a real GPU.

**Start in**  `apps/dispatch` · `apps/dispatch/incident.mjs` · `bench/v008/verify`

### Y · Developer experience and adoption

Make project creation, delivery and long-term ownership worth switching for.

#### Y01 · Win the first project

**Prerequisites**  [R19](work/R19.md) · [P01](work/P01.md) · [T06](work/T06.md)  
**Coordination keys**  onboarding

Give the CLI, an instant browser workspace and editor the same starters, examples, input files and error explanations. Start without accounts, global project configuration or mandatory runtime installation for a deployed binary. Export a real locked project from the browser.

**Proof**  From a blank host create, run, debug, test, change and package a useful program. Export a browser project, open in an editor, run offline and verify output. Inject a missing SDK and one borrow error. Each recovery must be actionable without searching external docs.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Teach it to anyone.** A book for beginners, a guide for Rust users and one for Blood users, a reference, and a playground where you can run, rewind and use the GPU in the browser. Every example runs in CI.

*Attack it with:* Every part of this that the order can already run: Fresh agents and willing people do the exercises with only the book.

*Finished when:* This order's part works and leaves nothing that would keep Q05 from the full bar, which is measured once, in Q05: 90% finish each chapter's exercise without other help, and every page works on a phone.

**Needs outside help to finish**  **People.** At least 20 first time developers.

**Start in**  `crates/slime-cli/src/templates.rs` · `crates/slime-cli/src/guide.rs` · `tools/build_playground.sh`

#### Y02 · Offer a full web application stack

**Prerequisites**  [S05](work/S05.md) · [L10](work/L10.md) · [P07](work/P07.md)  
**Coordination keys**  web-stack

Provide typed routing, streaming HTML, escaped templates, forms, shared validation, generated API schemas and clients, incremental browser updates, history, live reload, caching, file upload, real-time updates and deployment adapters. Use ordinary Slime packages and standard browser APIs.

**Proof**  One Shop workflow works with JavaScript disabled. Enhance it with Wasm without replacing the page state. Preserve keyboard focus, deep links, browser navigation and form errors through refresh. Generate a typed client from the same interface. Check slow and disconnected clients.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**The best way to write for the web.** Full page access, components, server rendering that wakes up in the browser, waiting tasks through the browser's own suspension, workers and WebGPU. Generate types for JavaScript in both directions.

*Attack it with:* An interactive page in Chrome, Safari and Firefox, on slow phones and links.

*Finished when:* A working interactive page is under 10 KB compressed and passes in all three browsers. X06 proves the three full sites.

**Needs outside help to finish**  **Hardware.** A slow phone and an iPhone with Safari.

**Start in**  `std/http.slime` · `apps/slime_shop` · `tools/bundle_web.mjs`

#### Y03 · Give application authors a shared UI core

**Prerequisites**  [X02](work/X02.md) · [P07](work/P07.md) · [G04](work/G04.md) · [X04](work/X04.md)  
**Coordination keys**  ui-kit

Define a retained state and message model, native platform adapters, accessible widget semantics, flexible layout, virtualized lists, form validation, themes, localization, text shaping, high DPI and keyboard navigation. Allow custom rendering alongside native controls.

**Proof**  Ship a searchable 100,000-row editable list backed by one Slime model on desktop, browser and phone. Preserve focus, selection and undo through incremental updates. Bound rendered rows by the viewport and report frame and memory costs. Check system high-contrast and assistive technology.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A user interface kit for real apps.** Layout, rich text editing, lists of a million rows, forms, charts, animation, themes and right to left text. Screen readers, keyboard use and input methods work from the start. State is plain data, so any screen can be recorded and replayed.

*Attack it with:* Seven real apps, tested by keyboard alone and by a screen reader, with golden pictures.

*Finished when:* All seven pass, a million row list scrolls at 120 frames a second, and typing shows within one frame.

**Needs outside help to finish**  **Hardware.** One iPhone and one Android phone. **Hardware.** Screen readers on each system.

**Start in**  `std/ui.slime` · `apps/notes` · `apps/slime_editor` · `runtime/slime-rt-desktop`

#### Y04 · Support production data applications

**Prerequisites**  [L10](work/L10.md) · [P04](work/P04.md) · [S05](work/S05.md) · [S06](work/S06.md)  
**Coordination keys**  database

Publish a database interface with streaming cursors, prepared queries, pools, migrations, transaction scopes, cancellation, bulk loads and schema checks. Provide SQLite and PostgreSQL adapters plus ordinary packages for caching, durable queues and object storage. Expose each provider’s semantics.

**Proof**  Run the same product transaction against both databases. Force a migration failure and cancellation while streaming a large result. Schema mismatches should appear during development. Verify limited pool use, no lost work, recovery and an offline local development configuration.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Databases with checked queries.** Check each query against a schema file kept in the project. Infer row types, handle migrations, pools, transactions and streams for Postgres, MySQL, SQLite and Redis. Recordings hold the answers, so a server replays without its database.

*Attack it with:* Real servers in CI, broken connections at each byte, and wrong queries of 30 kinds.

*Finished when:* All 30 kinds refused at check time, no lost or doubled transaction in the fault sweep, and replays need no database.

**Start in**  `crates/slime-store` · `packages` · `apps/order_service`

#### Y05 · Operate a service through failure

**Prerequisites**  [S08](work/S08.md) · [T02](work/T02.md) · [P08](work/P08.md) · [D08](work/D08.md)  
**Coordination keys**  operations

Make structured logs, distributed traces, metrics, readiness, graceful shutdown, configuration, health checks, service supervision and reproducible deployment artifacts standard options. Support a native process, a small container and a request-driven host with an explicit provider interface.

**Proof**  Trace one order through two services and a worker. Deliberately delay storage, roll between compatible versions, drain old workers and restore the earlier application locally. Observe each transition. Verify isolation of tenant data and no sensitive values in default telemetry.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**See what a live program is doing.** Derive them from effects: each call to the outside is already a named event with a time. Export to common tools and link each slow or failed request to its recording.

*Attack it with:* Every request in a load run traced from end to end.

*Finished when:* No code changes needed to trace a service, cost under 1%, and every failed request has a recording.

**Show where time and memory go.** Time, allocation, cache, lock and GPU views from one command, on live runs or recordings. A replay can be profiled again and again with exact counts. Suggest a cause and check it by trying the change.

*Attack it with:* Every part of this that the order can already run: 20 programs with planted slow spots.

*Finished when:* This order's part works and leaves nothing that would keep G10 from the full bar, which is measured once, in G10: The top suggestion names the planted cause in 19 of 20.

**Start in**  `apps/order_service` · `apps/relay` · `tools/dist`

#### Y06 · Make data exploration productive

**Prerequisites**  [L10](work/L10.md) · [G12](work/G12.md) · [P07](work/P07.md)  
**Coordination keys**  data-tools

Build a typed columnar frame with nullable fields, grouping, stable joins, window functions, streaming aggregates, lazy filters and mapped or chunked storage. Use Arrow interchange, CSV, JSON and Parquet via tested adapters. Add notebook and script entry points sharing one compiler.

**Proof**  Explore a public fixture interactively, export a checked package and reuse it in a service and Python host. Compare with an independent SQL implementation on nulls, timestamps, duplicate keys and a dataset larger than memory. Verify pushdown and every materialization with a plan report.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Data frames that run anywhere.** `columns<T>` is already how fast data tools lay out memory. Add select, filter, join, group and window steps with checked column names, run them on SIMD, all cores or the GPU, and stream files larger than memory. Add clear charts.

*Attack it with:* 20 kinds of question from our own order history at 1 GB and 100 GB, against simple reference versions.

*Finished when:* Correct on all 20, wrong column names refused at check time, and each at least as fast as the leading open source data frame library here.

**Start in**  `apps/slimecsv` · `packages/csv_table` · `packages/ring_stats`

#### Y07 · Make games and tools extensible

**Prerequisites**  [X05](work/X05.md) · [X07](work/X07.md) · [T07](work/T07.md) · [D09](work/D09.md)  
**Coordination keys**  game-sdk

Offer a reusable game starter with a fixed simulation clock, system scheduling, camera, controllers, scene and asset management, animation, physics, sound, persistence and plug-in boundaries. Add frame, physics and resource inspection to the editor. Support deterministic state replay across save versions.

**Proof**  Two independently implemented prototypes share only public packages. Edit a scene while running, attach a controller, save, upgrade, restore and replay a fixed input trace. Show scalar fallback and real graphics, frame pacing, allocation and collision correctness on two hosts.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A renderer worth building a game on.** Meshes, materials, lights, shadows, many instances, text in 3D, post effects and ray queries where the chip has them. Shaders are Slime functions, so CPU code and shader share types, and one can test the other.

*Attack it with:* Golden pictures per chip with stated tolerance, and frame time on five scenes.

*Finished when:* One million visible instances at 60 frames a second on a mid range GPU, and shader and CPU versions of each material agree.

**Everything a game needs.** Entities as tables, 2D and 3D physics with the same bits on each machine, assets, animation, input, saves and rollback for online play. Edit code and assets while the game runs.

*Attack it with:* Three games: a platformer, a racer and a match with four players on a bad link.

*Finished when:* Four different machines stay in step for one million ticks, and rollback of 10 ticks fits in one frame.

**Needs outside help to finish**  **Hardware.** A mid range graphics card for the million instances, and a second host.

**Start in**  `apps/apex_vela` · `apps/slime_editor` · `apps/slime_studio` · `packages/geom_3d`

#### Y08 · Bring scripting and automation into the toolchain

**Prerequisites**  [X01](work/X01.md) · [X10](work/X10.md) · [T06](work/T06.md)  
**Coordination keys**  scripting

Add a checked interactive prompt, single-file script execution, local locked dependencies, structured subprocess pipes, shell completions and a path from a script to a standalone optimized executable. Declare effects clearly and preserve return and exit semantics.

**Proof**  Write a repository report from paths with spaces, malformed data, large pipes and a failed child process. Preserve output, errors and grants across prompt, script and executable. Cancel with no leaked subprocess. An unused interactive runtime contributes zero shipped bytes.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Explore ideas line by line.** A prompt and a notebook with instant results, pictures and tables. Every cell is a snapshot, so you can step back, change one and see only what depends on it run again. A notebook is a normal Slime file.

*Attack it with:* Data, plotting, simulation and model sessions, replayed on another machine.

*Finished when:* A new line answers in under 20 ms, and any saved notebook gives the same result elsewhere.

**Start in**  `crates/slime-cli/src/commands.rs` · `crates/slime-vm` · `std`

#### Y09 · Make a large codebase pleasant to change

**Prerequisites**  [B04](work/B04.md) · [T06](work/T06.md) · [T07](work/T07.md) · [P03](work/P03.md)  
**Coordination keys**  refactors

Deliver semantic rename, extract function, inline, organize imports, move module, generate missing match arms, explain inferred types and project-wide API migrations with previews. Keep a unified formatter, linter, test explorer, profiler and debugger integrated through editor protocols.

**Proof**  Update a public enum and move a generic method across packages in a million-line generated and mixed real workspace. Preserve comments, documentation links, effects, behavior and build identities outside the impact set. Detect stale editor changes before applying. Demonstrate two editors.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**An editor experience people love.** Completion, references and quick fixes exist. Make completion know types and effects. Add rename, signature help, inline hints for borrows and cost and safe refactors, in VS Code, Zed, JetBrains, Neovim and Emacs.

*Attack it with:* Scripted sessions on large projects and random edits with broken code.

*Finished when:* Every answer in under 50 ms at one million lines, and a rename never changes meaning in 10,000 tries.

**Format, lint and document in one style.** `slime fmt` works today. Keep it free of options and prove it stable, add lints written in Slime, and docs whose examples run and whose pages show effects, growth and allocation for each function.

*Attack it with:* Format every file twice, format random programs and compare meaning.

*Finished when:* Formatting is stable, never changes meaning and takes under 1 second for a million lines.

**Start in**  `crates/slime-lsp` · `crates/slime-db` · `crates/slime-cli/src/fix.rs`

#### Y10 · Make package discovery trustworthy

**Prerequisites**  [P02](work/P02.md) · [P03](work/P03.md) · [Q06](work/Q06.md)  
**Coordination keys**  catalog

Build a searchable local catalog of symbols, examples, supported targets, dependency graphs, ownership, versions, documentation, maintenance and measured size. Provide a package author command for docs, consumer compatibility and a staged publication rehearsal.

**Proof**  Find a package by intended operation, inspect transitive costs and grants, try an example, install offline and upgrade safely. Show an unsupported host before install. A contributor adds a package with normal tools and no compiler edits or public upload.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A registry that can't be quietly changed.** Every version is signed, stored by content and written to a public log anyone can check. Names have owners, deleted versions stay blocked and mirrors are easy. Build it in Slime, on Slime's own server and tables.

*Attack it with:* Attack it: stolen key, changed file, rolled back index, look-alike name.

*Finished when:* All attacks are blocked or shown to the user, and installs work while the registry is down.

**Start in**  `crates/slime-pkg/src` · `crates/slime-cli/src/guide.rs` · `packages`

#### Y11 · Give contributors a language they can extend

**Prerequisites**  [L12](work/L12.md) · [P10](work/P10.md) · [Q05](work/Q05.md)  
**Coordination keys**  governance

Define source edition compatibility, proposal review, feature experiments, regression bisection, backport policy, package ownership, supported versions, incident response and deprecation diagnostics. Publish subsystem architecture, first-contribution guides and commands to run one targeted proof.

**Proof**  An independent contributor adds an ordinary library capability, a platform adapter and a diagnostic through documented paths. No compiler special case for application code. Demonstrate an old consumer, a new consumer and a reversible migration on one dependency graph.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A language people can rely on.** Write the full spec, with each rule numbered and tied to tests and to Core Slime. State what is stable: language, std, file formats and C interface. Pass the evidence a safety auditor needs.

*Attack it with:* An agent writes a second small front end from the spec alone.

*Finished when:* The second front end passes at least 98% of the conformance table, and every gap became a fix to the spec.

**Needs outside help to finish**  **People.** One outside contributor.

**Start in**  `docs/spec` · `HANDOFF.md` · `tools/check_docs_codeblocks.sh`

#### Y12 · Earn the switch from Blood and Rust

**Prerequisites**  [Y01](work/Y01.md) · [Y02](work/Y02.md) · [Y03](work/Y03.md) · [Y04](work/Y04.md) · [Y05](work/Y05.md) · [Y06](work/Y06.md) · [Y07](work/Y07.md) · [Y08](work/Y08.md) · [Y09](work/Y09.md) · [Y10](work/Y10.md) · [Y11](work/Y11.md) · [F04](work/F04.md) · [Q03](work/Q03.md) · [Q08](work/Q08.md) · [T09](work/T09.md) · [W03](work/W03.md) · [W07](work/W07.md) · [Z01](work/Z01.md)  
**Coordination keys**  adoption

Have independent users build and maintain matched applications, with project-specific acceptance sets and anonymized results. Compare usability, implementation gaps, shipped bytes, runtime, verified changes, recovery and dependency adoption. Preserve every reason a team would stay with its existing language.

**Proof**  Run the switching experiment and all application journeys. Satisfy the per-peer adoption gates using the same eligible capabilities and publicly reproducible workload definitions. An aggregate win cannot hide a correctness failure, missing capability or unsupported claim. Give each loss an owner and a new case.

**Needs outside help to finish**  **People.** An independent team for each switch. **People.** Two outside teams that keep the moved part through an upgrade.

**Start in**  `bench/v008/peers` · `bench/v008/agents` · `bench/v008/verify`

### K · Bare metal and kernels

Go where only C and Rust go today.

#### K01 · Drivers and boards

**Prerequisites**  [P09](work/P09.md) · [L08](work/L08.md)  
**Coordination keys**  hardware-library

Generate typed register access from vendor files at compile time, with a common driver interface and ownership of each pin and bus. Give Xtensa boards their own backend plan, because LLVM support there differs.

**Proof**  Ten sensors, two radios and two displays, with simulated and real devices. Finished when: All run on three chip families without source changes, and no driver needs its own `trusted` block.

**Needs outside help to finish**  **Hardware.** Boards from three chip families, ten sensors, two radios and two displays.

**Start in**  `crates/slime-interop` · `crates/slime-mir/src/no_alloc.rs`

#### K02 · Prove time and memory limits

**Prerequisites**  [P09](work/P09.md) · [C05](work/C05.md) · [G11](work/G11.md)  
**Coordination keys**  worst-case

Work out the worst stack, allocation and number of steps for a function, with loop bounds you state or the compiler finds. Turn steps into time for simple chips with a known model.

**Proof**  Compare with measured worst cases on two chips. Finished when: The bound is never below a measured time, and at most 1.5 times above it on 20 control loops.

**Needs outside help to finish**  **Hardware.** Two simple boards for the measured worst case.

**Start in**  `crates/slime-mir/src/no_alloc.rs` · `crates/slime-mir/src/verify.rs`

#### K03 · Write a kernel and a Linux module

**Prerequisites**  [P09](work/P09.md) · [D10](work/D10.md) · [K01](work/K01.md)  
**Coordination keys**  kernel

A Linux module interface first, then a small kernel of our own with paging, processes, a network stack and real device drivers for storage and network with bounded DMA and recovery. Check lifetime and layout duties at every edge with C. This carries the roadmap's kernels and operating systems direction into v0.1.0.

**Proof**  Boot in an emulator and on a real machine; run the module under the kernel's own checkers. Finished when: Our kernel boots and serves a web page, and the module passes a sustained stress run.

**Needs outside help to finish**  **Hardware.** One real machine that may be wiped to boot the kernel. An emulator covers the rest.

**Start in**  `crates/slime-llvm/src` · `runtime`

### W · Time machine

Record, rewind, fork and update running programs. This is what no rival can copy quickly.

#### W01 · Replay programs that use every core

**Prerequisites**  [T02](work/T02.md) · [S01](work/S01.md) · [S04](work/S04.md) · [E02](work/E02.md)  
**Coordination keys**  multicore-replay

Log the order at each synchronisation point per core, then replay on any number of cores. `trusted` code must declare its own.

**Proof**  Replay servers and kernels on 1, 4 and 64 cores and compare every output and trap. Finished when: 10,000 of 10,000 multicore runs replay exactly, with at least 98% of full speed while recording.

**Needs outside help to finish**  **Hardware.** One 64 core machine.

**Start in**  `crates/slime-replay/src/task_orders.rs` · `crates/slime-replay/src/slimerun.rs`

#### W02 · Step backwards through any run

**Prerequisites**  [T07](work/T07.md) · [W04](work/W04.md) · [T03](work/T03.md)  
**Coordination keys**  rewind

Run backwards, jump to any event, and ask for the last write to any value, on every backend. Follow a value through tasks, database rows and kernels. Agents get the same answers as JSON.

**Proof**  50 real bugs from the project's history: count the steps to the cause, for people and for agents. Finished when: the write that caused each of the 50 is found with one question, in under a second for a ten minute recording.

**Start in**  `crates/slime-debug` · `crates/slime-cli/src/replay.rs`

#### W03 · Try ten thousand futures at once

**Prerequisites**  [W04](work/W04.md) · [G08](work/G08.md) · [E07](work/E07.md)  
**Coordination keys**  forks

`forks` takes a snapshot and a list of changes, packs the copies as columns and runs them across SIMD lanes, cores or a GPU. Any copy can be pulled out and stepped through as a normal run. Proposed syntax:

```text
let start = rewind("crash.slimerun", at: tick(4_120))
let runs = forks(start, 10_000) |mut world, i| {
    world.brake_delay = 0.01f32 * i.to_f32()
    drive(mut world, ticks: 600)
}
```


**Proof**  A physics world, a shop's prices, a game match and a retry policy. Pull out 1,000 copies at random and replay each alone. Finished when: All 1,000 match alone, and 10,000 copies of our physics world run at least 100 times faster on a mid range GPU than one after another on one core.

**Needs outside help to finish**  **Hardware.** A mid range graphics card for the hundred times figure.

**Start in**  `std/sim.slime` · `crates/slime-replay/src/sim.rs`

#### W04 · Snapshot a running program

**Prerequisites**  [T01](work/T01.md) · [S04](work/S04.md) · [V01](work/V01.md) · [H14](work/H14.md)  
**Coordination keys**  snapshots

Rewind, forks, moving work between machines and live updates all need the whole state in one piece. Values have known layouts and no hidden pointers, so save heap, tasks, tables and GPU buffers with only changed pages copied. A native stack can't move between chips, so waiting tasks are saved as the portable frames that S04 creates, with pointers rewritten on load. Handles to the outside are saved as effect requests, never as raw numbers.

**Proof**  Snapshot at random points, load on another chip and continue; compare with the unbroken run. Finished when: 10,000 of 10,000 continue exactly, and pausing takes under 1 ms for 100 MB with few changes.

**Start in**  `runtime/slime-rt-checkpoint` · `crates/slime-replay/src/slimerun.rs`

#### W05 · Test a whole system in one process

**Prerequisites**  [S03](work/S03.md) · [S07](work/S07.md) · [L06](work/L06.md) · [T03](work/T03.md)  
**Coordination keys**  world-simulation

Run several real services against simulated network, disk and time from one seed. Inject every kind of fault, speed time up, and search towards rare states. A failure is a seed that replays.

**Proof**  A replicated store with ten planted faults. Finished when: All ten found, each from a seed that fails every time, and simulated time runs at least 1,000 times faster than real.

**Start in**  `std/sim.slime` · `crates/slime-replay/src/sim.rs`

#### W06 · Keep secrets out of recordings

**Prerequisites**  [T02](work/T02.md) · [D05](work/D05.md)  
**Coordination keys**  recording-privacy

Mark fields private by type. They are replaced on capture with stand-ins of the same shape, so replays still work. Encrypt files, set how long they live and log who opened them. A `Secret<T>` never enters a recording.

**Proof**  Search recordings, crash files and logs for planted private values in every encoding we support. Finished when: No planted value is ever found, and at least 95% of runs still replay with stand-ins.

**Start in**  `crates/slime-replay/src/policy.rs` · `crates/slime-replay/src/schema.rs`

#### W07 · Update a running program

**Prerequisites**  [W04](work/W04.md) · [B04](work/B04.md) · [T04](work/T04.md) · [C04](work/C04.md)  
**Coordination keys**  live-update

Prove the new code against recent recordings, snapshot, convert changed types with a function you write, swap, and keep the old version ready to return.

**Proof**  1,000 updates under load, some with planted faults. Finished when: No request lost, every planted fault rolled back, and pauses under 5 ms.

**Start in**  `crates/slime-cli/src/dev_host.rs` · `runtime/slime-rt-checkpoint`

### Q · Independent qualification

Measure fairly and decide on a single reproducible candidate.

#### Q01 · Register independent evaluation

**Prerequisites**  Open from the reference snapshot  
**Coordination keys**  trial-design

Freeze hosts, peer commits, toolchain flags, input distributions, workload weights, budgets, statistical analysis, holdout custody, timeout and missing-data policy. Assign a reviewer independent of implementation. Keep artifact manifests and immutable comparison references.

**Proof**  Recompute an old result from raw samples. Feed the scorer a dropped failure, a changed workload, a missing family, a double-counted sample and a mismatched host. All invalidate the affected claim. Holdouts stay inaccessible to the authors of measured changes.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Write Slime's own final exam.** Register the exam from H05 with the other comparisons: who keeps the hidden tests, how answers are scored and which limits count. Never build a second exam.

*Attack it with:* Try to read a hidden test from an implementation workspace, and score one planted wrong answer.

*Finished when:* The rules are fixed before the first answer is scored, and the exam's hash joins the register when H05 freezes it.

**Start in**  `bench/v008/manifest.toml` · `bench/v008/peers` · `bench/v008/agents` · `docs/v0.0.8-roadmap.md`

#### Q02 · Prove cross-engine correctness

**Prerequisites**  [Q01](work/Q01.md) · [T08](work/T08.md) · [L12](work/L12.md) · [S07](work/S07.md) · [G09](work/G09.md) · [B03](work/B03.md) · [P04](work/P04.md) · [L13](work/L13.md) · [C01](work/C01.md) · [C02](work/C02.md) · [C03](work/C03.md) · [C04](work/C04.md) · [D10](work/D10.md) · [H15](work/H15.md) · [V01](work/V01.md) · [W01](work/W01.md) · [M01](work/M01.md)  
**Coordination keys**  qual-correct

Run differential, metamorphic, finite-model, sanitizer, leak, ABI and schedule campaigns. Cover debug, optimized, cached, fresh, cross-package, VM, JIT, native, Wasm and every legal device path. Keep an inventory of trusted components and independent references.

**Proof**  Meet the distinct program counts, zero wrong acceptances and rejections, all historic failures resolved and all supported paths executed. Reproduce every mismatch from a seed. Missing required backend evidence is blocked. Separately compare target-specific behavior with its documented rules.

**Start in**  `bench/v008/conformance` · `bench/v008/semantics` · `crates/slime-mir/tests` · `tools/check_jit_asan.sh`

#### Q03 · Benchmark fair competitors

**Prerequisites**  [Q01](work/Q01.md) · [G10](work/G10.md) · [S06](work/S06.md) · [X01](work/X01.md) · [G11](work/G11.md) · [B05](work/B05.md) · [P06](work/P06.md) · [H06](work/H06.md) · [V02](work/V02.md) · [V03](work/V03.md) · [V04](work/V04.md)  
**Coordination keys**  qual-peers

Build idiomatic complete Rust and Blood programs with pinned versions. Measure both native conventions and matched strategies. Remove boundary overhead from implementation-to-implementation comparisons. Publish setup, cold and steady cost separately.

**Proof**  Meet the seven-family comparison and verified-change targets. Report ARM64 plain arrays separately from handles. No per-element foreign call in only one competitor. Preserve historical trials as diagnostics and show every losing family and unsupported operation.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Build a speed lab that can't fool us.** Track compile time, run time, memory, binary size, energy where the chip reports it, and growth curves. Alternate old and new builds, and report a range instead of one number. Compare with Rust versions of our own programs only.

*Attack it with:* Plant a 2% slowdown and a quadratic loop and see both caught.

*Finished when:* Both are caught in 20 of 20 tries, with no false alarm in 100 unchanged runs.

**Needs outside help to finish**  **Hardware.** One Mac and one Linux machine kept quiet for measurements.

**Start in**  `bench/v03/run_3way.mjs` · `bench/v007` · `bench/v008/peers` · `bench/rust`

#### Q04 · Qualify installations and devices

**Prerequisites**  [Q01](work/Q01.md) · [X03](work/X03.md) · [X04](work/X04.md) · [X06](work/X06.md) · [X07](work/X07.md) · [P09](work/P09.md) · [X10](work/X10.md) · [S08](work/S08.md)  
**Coordination keys**  qual-platform

Inventory exact OS, CPU features, OS SDK, device, driver, browser, audio host, runtime, profile, loader and privileges. Execute the tier matrix and produce separate platform receipts. Record feature-specific constraints and fallback semantics.

**Proof**  Reproduce a failed installation on a clean host and prove the repair. Every promised hardware row runs on hardware with the actual selected path recorded. Verify disconnected install and launch with build libraries hidden. A missing device remains blocked.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Install and use it on real machines.** Install on clean Linux, macOS and Windows machines, then drive the apps by real input: type, paste, save, close, reopen, update and uninstall.

*Attack it with:* The scripted walk on clean machines, with pictures and logs kept.

*Finished when:* The walk passes on all three systems with no developer tools installed.

**Needs outside help to finish**  **Hardware.** Every device in the platform table.

**Start in**  `tools/dist` · `bench/v008/verify` · `crates/slime-app`

#### Q05 · Teach from working applications

**Prerequisites**  [L12](work/L12.md) · [P03](work/P03.md) · [P05](work/P05.md) · [P06](work/P06.md) · [T06](work/T06.md) · [F03](work/F03.md) · [T07](work/T07.md) · [D04](work/D04.md)  
**Coordination keys**  manual

Create an executable book, tour, API catalog, edition guide, capability and memory diagrams, deployment and debugging reference, Rust and Blood cookbooks, searchable offline help and an agent guide. Explain overhead and limitations with measured examples.

**Proof**  Compile and run all applicable snippets against installed kits. Check every intentional rejection by code and span. Five pilot users independently build, diagnose, test and distribute a small local program. Convert every undocumented recovery step into a tested instruction.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Make the docs tell one story.** Generate versions, counts and tables from the code. Run every code block. List what is not finished.

*Attack it with:* `tools/check_docs_codeblocks.sh` plus a contradiction check on generated facts.

*Finished when:* Every block runs or is marked as a refusal, and no generated fact is typed by hand.

**Teach it to anyone.** A book for beginners, a guide for Rust users and one for Blood users, a reference, and a playground where you can run, rewind and use the GPU in the browser. Every example runs in CI.

*Attack it with:* Fresh agents and willing people do the exercises with only the book.

*Finished when:* 90% finish each chapter's exercise without other help, and every page works on a phone.

**Needs outside help to finish**  **People.** Five pilot users.

**Start in**  `docs/spec` · `docs/v0.4-blood-status.md` · `skills/slime/SKILL.md` · `tools/check_docs_codeblocks.sh`

#### Q06 · Build the ecosystem starter set

**Prerequisites**  [P03](work/P03.md) · [P07](work/P07.md) · [L09](work/L09.md) · [T04](work/T04.md) · [D04](work/D04.md) · [D05](work/D05.md) · [D09](work/D09.md)  
**Coordination keys**  ecosystem

Maintain at least 50 independently useful versioned packages across data, networking, systems, media, numerics, testing and developer tools. Give each a consumer, license, maintainer policy, compatibility range, reproducible examples, dependency limits and replay cases.

**Proof**  Each package passes offline import and use by a separate consumer. Run compatibility, grant, footprint and downgrade checks. Count no wrappers without a meaningful integration test. Exercise at least five independently maintained external projects with permission.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**A library shelf that's full on day one.** Write the 300 packages people reach for first, each with docs, growth tests, fuzzing, its grant list and proofs where they fit. One agent writes, another attacks, a third writes a program using only the docs.

*Attack it with:* The three agent check for each package, on every target it claims.

*Finished when:* 300 packages pass, at least 200 need no grants, and none has a `trusted` block without a proof or a test.

**Needs outside help to finish**  **People.** Five projects owned by other people, with their permission. **People.** Maintainers for the packages that need one.

**Start in**  `packages` · `bench/v008/packages` · `crates/slime-pkg`

#### Q07 · Reconcile every inherited promise

**Prerequisites**  [R19](work/R19.md) · [Q01](work/Q01.md) · [L12](work/L12.md) · [S07](work/S07.md) · [B05](work/B05.md) · [T06](work/T06.md)  
**Coordination keys**  traceability

Map each earlier ticket, tracked issue, capability claim, prior failure and platform promise to an immutable acceptance test, measurement or explicit open decision. Separate release packaging rehearsals from public distribution and preserve former dependencies.

**Proof**  Every one of the 28 audited tickets and all inherited gates have evidence on the candidate or a visible blocker. Show missing originals, unsupported environments, declined trials, regressions and fixed issues individually. No blanket pass from a newer suite.

**Start in**  `HANDOFF.md` · `docs/v0.0.8-roadmap.md` · `bench/v009/everyday` · `bench/v010`

#### Q08 · Run change-to-result trials

**Prerequisites**  [Q01](work/Q01.md) · [B04](work/B04.md) · [P05](work/P05.md) · [P06](work/P06.md) · [T06](work/T06.md) · [X08](work/X08.md) · [F03](work/F03.md) · [V05](work/V05.md) · [W02](work/W02.md)  
**Coordination keys**  qual-edits

Compare a checked private edit, public API change, ownership repair, deployment change and incident repair in complete Slime, Rust and Blood projects. Include compiler, tests, generated output and the first verified observable effect. Pin warm and cold environments.

**Proof**  Meet all developer-loop ceilings. Verify the incremental output against the clean result after every trial. Report p95, memory and invalidation fanout across 100k and 1M lines. Withhold advantage claims unless matched peer trials meet the declared interval.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Change one function, run it at once.** A direct machine code writer for development builds that skips LLVM and the linker, and rewrites only the changed function in place. Release still uses LLVM.

*Attack it with:* Random edits, comparing the patched program with a fresh build.

*Finished when:* An edit in a 95,000 line program is running within 50 ms, with zero differences in 100,000 edits.

**Start in**  `bench/v008/editor` · `bench/v008/ci` · `bench/v008/peers`

#### Q09 · Rehearse a complete release locally

**Prerequisites**  [Q04](work/Q04.md) · [Q05](work/Q05.md) · [Q06](work/Q06.md) · [Q07](work/Q07.md) · [P10](work/P10.md) · [X05](work/X05.md) · [X09](work/X09.md) · [Y12](work/Y12.md) · [C06](work/C06.md) · [K02](work/K02.md) · [W05](work/W05.md) · [W06](work/W06.md) · [Z02](work/Z02.md) · [Z04](work/Z04.md) · [Z05](work/Z05.md) · [Z06](work/Z06.md)  
**Coordination keys**  rehearsal

Generate immutable candidate manifests, clean-room builds, dependency and license inventory, checksums, offline installation tests, compatibility commitments, restore instructions and draft release notes. Describe task changes, recording cost, Linux growth, known limits and qualification by target.

**Proof**  Two independent installations use only candidate artifacts and reproduce the conformance examples. Exercise staged upgrades and rollback locally. Keep release workflows disabled during rehearsal. No public tag, upload, registry push, announcement or automatic publication.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Builds anyone can repeat.** Workspaces, features that only add, several targets, foreign libraries, tests and packaging in one declared graph with a shared cache. No clock, path or machine detail may enter a build.

*Attack it with:* Build every app twice on different machines, folders and users.

*Finished when:* Every output matches byte for byte, and a clean checkout with a warm shared cache builds in under 5 seconds.

**Start in**  `.github/workflows` · `tools/dist` · `docs`

#### Q10 · Decide v0.1.0 on one immutable candidate

**Prerequisites**  [F04](work/F04.md) · [Q02](work/Q02.md) · [Q03](work/Q03.md) · [Q08](work/Q08.md) · [Q09](work/Q09.md) · [T09](work/T09.md) · [Y12](work/Y12.md)  
**Coordination keys**  integration

Collect the complete transitive proof on the identical candidate. Compare every mandatory row against its registered floor and all changes against the last qualified result. Require independent review of compiler semantics, runtime, device, compatibility and benchmark evidence. Preserve all scope, caveats and failed attempts.

**Proof**  Every required check passes, all 176 other work orders are accepted, no known unresolved defects remain, no unexplained regressions or missing required rows exist, and every public claim links to reproducible evidence. Any mismatch yields HOLD and a new regression case. Output an internal decision only. A release requires separate explicit authorization.

##### Raised bar

This is part of the order, on top of what is above. Where two limits differ, the stricter one wins.

**Decide v0.1.0.** One commit, every gate, every system, then a sustained run of real apps, attack agents and the exam. Any fault makes a new candidate. The outcome is an internal decision only: no merge, tag or release.

*Attack it with:* All finish lines in this roadmap rerun on the same commit, by agents that did not write the work.

*Finished when:* Every required scorecard row is green on one commit id, and a team can move a real Rust service over using only public tools and docs.

**Start in**  `.github/workflows/ci.yml` · `.github/workflows/qualify-linux.yml` · `bench/v008/verify` · `HANDOFF.md`

### Z · Beyond the first replacement

Move other languages over, write Slime in Slime and drive every stretch target.

#### Z01 · Turn Rust code into Slime code

**Prerequisites**  [P05](work/P05.md) · [L05](work/L05.md) · [L08](work/L08.md) · [L03](work/L03.md) · [L09](work/L09.md) · [L10](work/L10.md) · [L13](work/L13.md) · [D02](work/D02.md) · [D03](work/D03.md) · [E09](work/E09.md) · [H05](work/H05.md)  
**Coordination keys**  rust-translator

The way over must be a road and not a rewrite. Translate checked Rust to readable Slime, one module at a time, keeping comments and names. Lifetimes become `from`, macros become derives or plain code, and unsafe becomes `trusted` with stated duties. Run both versions on the same inputs until they agree. Start with Slime's own compiler, which is about 287,000 lines of Rust.

**Proof**  The project's crates, then 100 open crates whose licences allow it, with their own tests translated too. Finished when: at least 90% of functions are translated without edits, all translated tests pass, and speed is within 5%.

**Start in**  `crates/slime-interop` · `crates/slime-syntax`

#### Z02 · Move over from Blood, C, Go and TypeScript

**Prerequisites**  [Z01](work/Z01.md) · [P06](work/P06.md)  
**Coordination keys**  other-translators

Add readers for Blood, C, Go and TypeScript that share the checking half of Z01. Blood's `needs` becomes `uses` and its `fails` becomes `Result`.

**Proof**  The three matched Blood programs in the repo, then 20 open packages in each language whose licences allow it. Finished when: at least 85% of functions are translated without edits in each language, and every translated test agrees.

**Start in**  `crates/slime-interop` · `docs/v0.4-blood-status.md`

#### Z03 · Write Slime in Slime

**Prerequisites**  [P10](work/P10.md) · [Z01](work/Z01.md) · [V05](work/V05.md) · [V02](work/V02.md) · [L12](work/L12.md) · [D04](work/D04.md) · [S07](work/S07.md) · [C05](work/C05.md)  
**Coordination keys**  self-host

Nothing tests a language like its own compiler. It also ends the last need for Rust. Port one stage at a time with Z01: tokens, parser, names, checker, borrow check, MIR and backends. Both versions run side by side and must agree at each stage. The 287,000 lines of Rust become the largest Slime program and the hardest test.

**Proof**  Both compilers on the corpus, generator output and every package. Finished when: Identical output for each stage, build speed equal or better, and the Rust version kept as a check until Z04 is green.

**Start in**  `crates/slime-syntax` · `crates/slime-stdlib`

#### Z04 · Prove the compiler built itself honestly

**Prerequisites**  [Z03](work/Z03.md) · [B03](work/B03.md) · [P08](work/P08.md)  
**Coordination keys**  bootstrap-proof

Build it three times until the bytes stop changing. Build it a second way from the old Rust version and compare. Keep a short, readable starting point.

**Proof**  Repeat on three systems and plant a self copying change. Finished when: Both paths give the same bytes, and the planted change is caught.

**Start in**  `tools/dist` · `crates/slime-cli/src/commands.rs`

#### Z05 · Move a whole real product

**Prerequisites**  [Z01](work/Z01.md) · [X08](work/X08.md) · [Y05](work/Y05.md) · [W07](work/W07.md) · [P03](work/P03.md)  
**Coordination keys**  product-migration

Replace one complete production application in Rust with Slime, piece by piece, while it keeps serving. Keep its service goals through rollback and an upgrade. Use only public tools and docs. Write down every remaining reason to keep another language. This carries the roadmap's migration at product scale direction into v0.1.0.

**Proof**  A second agent team that did not build the tools repeats the move from the docs alone. Finished when: the moved service passes its original tests, meets its original limits, survives an upgrade and a rollback, and every step is reproducible.

**Needs outside help to finish**  **People.** Permission and access for one real Rust service that people use. An open source service stands in until then.

**Start in**  `apps/order_service` · `bench/v03`

#### Z06 · Drive every stretch target

**Prerequisites**  [Y12](work/Y12.md) · [Q02](work/Q02.md) · [Z04](work/Z04.md) · [Z05](work/Z05.md) · [M03](work/M03.md) · [M04](work/M04.md) · [K03](work/K03.md) · [W03](work/W03.md) · [V04](work/V04.md)  
**Coordination keys**  moonshot-column

The scorecard has a Required column and a Moonshot column. Required must pass. This order works the Moonshot column inside v0.1.0 instead of leaving it for later: measure every row, open one focused improvement for each row that is not there yet, and repeat until each row is met or the evidence shows what blocks it.

**Proof**  For every row: the measured value, the exact commit and host, and each attempt made. A row that is not met is reported as not met with its best result. It is never moved, relabelled or quietly dropped. Finished when: every Moonshot row is met, or has at least three recorded attempts by different agents, each with its own prediction, its own code change and its own measurements, an explained limit and a decision by the project owner.

**Needs outside help to finish**  **People.** The project owner's decision on any stretch target the evidence says can't be reached.

**Start in**  `bench/v008/manifest.toml` · `bench/v008/verify`
