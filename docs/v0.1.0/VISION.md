# Slime v0.1.0

## One program from a tiny binary to a million moving points

**Make Slime the language where a systems programmer can write a clear algorithm, run it near the hardware limit, and prove what changed when it goes wrong.**

Imagine a developer replacing the slowest part of a Rust application. They write a Slime function over borrowed data. The compiler proves which buffers it may touch, shows why one loop failed to vectorize, and generates a safe Cargo wrapper. The same calculation runs in an offline browser, on a phone and in a native server. For a single request it stays on the CPU. For a million moving points it can remain on a GPU between frames. The developer can see the exact cost of both paths.

Now a customer gets a correct receipt but the wrong location briefly loses capacity. A small offline case exposes the first incorrect write. The developer changes the code and proves the fix preserves the receipt, the memory budget and the customer's data. The case becomes a permanent test for the next compiler, package or device change.

**That entire experience is the product.** A small program should still start with a file and a function. A large one should gain control without changing languages.

**Decision** — Plan v0.1.0 on top of the complete v0.0.10 integration line. Preserve v0.0.9 as a reference. Repair the known correctness and data-loss failures first. There is no 0.0.10 release. Its repairs are the first stage of v0.1.0. This is an engineering plan, and every proposed capability and performance number needs evidence.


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


[Full engineering roadmap](ROADMAP.md) · [Scorecard](SCORECARD.md) · [Dispatch the team](START-HERE.md)
