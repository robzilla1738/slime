# All 177 work orders

[Start here](START-HERE.md) · [Roadmap](ROADMAP.md) · [Acceptance criteria](SCORECARD.md) · [Coverage](COVERAGE.md) · [Owner list](OWNER-LIST.md)

The prerequisites in each row must all be accepted. Use the dispatch tool for a batch that accounts for coordination keys. A star marks an order that needs people, hardware or money to finish.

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

## R · Repair the foundation

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [R01 · Freeze the candidate and wire CI](work/R01.md) | 1 | Open | ci |
| [R02 · Capture the failure corpus](work/R02.md) ★ | 1 | Open | fixtures |
| [R03 · Track text through every write and move](work/R03.md) | 1 | Open | loans |
| [R04 · Repair reborrows and overlapping places](work/R04.md) | 1 | Open | mir-loans |
| [R05 · Keep temporary text alive](work/R05.md) | 1 | Open | lower-text |
| [R06 · Restore HTTP packages and accurate diagnostics](work/R06.md) | 1 | Open | http-lib imports |
| [R07 · Make failed SQLite rows disposable](work/R07.md) | 1 | Open | store |
| [R08 · Guarantee native progress with one worker](work/R08.md) | 1 | Open | reactor |
| [R09 · Admit the next JIT child immediately](work/R09.md) | 1 | Open | jit-tasks |
| [R10 · Preserve progress under slow HTTP clients](work/R10.md) | 1 | R06 R08 R07 | http-lib order |
| [R11 · Make number display portable](work/R11.md) | 1 | Open | format |
| [R12 · Make text editing lossless](work/R12.md) ★ | 1 | Open | desktop notes |
| [R13 · Repair editor identity after a move](work/R13.md) | 1 | Open | index |
| [R14 · Resolve conflicting language and codegen checks](work/R14.md) | 1 | Open | conformance |
| [R15 · Restore reproducible kits and locked builds](work/R15.md) | 1 | Open | dist |
| [R16 · Explain the Mac connection timeout](work/R16.md) ★ | 1 | Open | tcp-evidence |
| [R17 · Eliminate silent language errors](work/R17.md) | 1 | Open | syntax |
| [R18 · Make diagnostics and speed checks enforceable](work/R18.md) | 1 | R01 R14 | lint perf-guard |
| [R19 · Freeze a trustworthy integration base](work/R19.md) ★ | 1 | R01 R02 R03 R04 R05 R06 R07 R08 R09 R10 R11 R12 R13 R14 R15 R16 R17 R18 D01 H05 | integration |

## H · Groundwork for the swarm

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [H01 · Run a merge queue many agents can share](work/H01.md) | 1 | Open | merge-queue |
| [H02 · Agree twelve shared interfaces first](work/H02.md) | 1 | Open | interfaces |
| [H03 · Write down exactly what a Slime program means](work/H03.md) | 1 | Open | core-semantics |
| [H04 · Keep one table of what works where](work/H04.md) | 1 | Open | feature-table |
| [H05 · Freeze Slime's own final exam](work/H05.md) | 1 | Open | final-exam |
| [H06 · Build a speed lab that can't fool us](work/H06.md) | 1 | Open | speed-lab |
| [H07 · Write a generator for whole Slime programs](work/H07.md) | 1 | Open | whole-generator |
| [H08 · Split the checker so eight tracks can work](work/H08.md) | 2 | R19 H01 H02 H04 H07 | split-checker |
| [H09 · Split lowering and MIR](work/H09.md) | 2 | R19 H01 H02 H04 H07 | split-lowering |
| [H10 · Split the native backend](work/H10.md) | 2 | R19 H01 H02 H04 H07 | split-native |
| [H11 · Split the VM and JIT](work/H11.md) | 2 | R19 H01 H02 H04 H07 | split-vm-jit |
| [H12 · Split the parser and name resolution](work/H12.md) | 2 | R19 H01 H02 H04 H07 | split-parser |
| [H13 · Split the command line tool](work/H13.md) | 2 | R19 H01 H02 | split-cli |
| [H14 · Split the C runtimes and set their edge](work/H14.md) | 2 | R19 H01 H02 | runtime-contracts |
| [H15 · Hunt for bugs without pause](work/H15.md) | 2 | R19 H03 H06 H07 | bug-hunt |

## E · First experiments

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [E01 · Can a GPU match the CPU bit for bit at a fair price?](work/E01.md) ★ | 1 | Open | experiment-e01 |
| [E02 · Can multicore runs replay from lock order alone?](work/E02.md) | 1 | Open | experiment-e02 |
| [E03 · Can recording cost under two percent?](work/E03.md) | 1 | Open | experiment-e03 |
| [E04 · Can every edit be answered in ten milliseconds?](work/E04.md) | 1 | Open | experiment-e04 |
| [E05 · Can a machine prove the ownership rules?](work/E05.md) | 1 | Open | experiment-e05 |
| [E06 · Can running code be patched in place on every system?](work/E06.md) ★ | 1 | Open | experiment-e06 |
| [E07 · Can ten thousand futures run in one go?](work/E07.md) | 1 | Open | experiment-e07 |
| [E08 · Can a program pick its fastest chip by itself?](work/E08.md) ★ | 1 | Open | experiment-e08 |
| [E09 · Can Rust become readable Slime?](work/E09.md) | 1 | Open | experiment-e09 |

## L · Language and memory

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [L01 · Publish one semantic contract per function](work/L01.md) | 2 | R19 H02 H08 H09 | contracts |
| [L02 · Make lifetime-free ownership scale](work/L02.md) | 2 | L01 | loans mir-loans |
| [L03 · Make recursive structures ordinary](work/L03.md) | 2 | L02 | loans |
| [L04 · Finish generic interfaces and type inference](work/L04.md) | 2 | L01 | types |
| [L05 · Unify errors and linear cleanup](work/L05.md) | 2 | L02 L04 H12 | linear |
| [L06 · Make resource effects composable](work/L06.md) | 2 | L01 L04 | effects |
| [L07 · Close the value and numerics model](work/L07.md) | 2 | L01 | numeric |
| [L08 · Make compile-time code predictable](work/L08.md) | 3 | L04 L06 H12 | comptime |
| [L09 · Complete the everyday library](work/L09.md) | 3 | L03 L05 L07 S01 | stdlib |
| [L10 · Standardize streaming and data exchange](work/L10.md) | 3 | L05 L06 | codecs |
| [L11 · Make allocation an explicit choice](work/L11.md) | 3 | L02 L06 | alloc |
| [L12 · Freeze the language users actually learn](work/L12.md) | 3 | L03 L04 L05 L06 L07 L08 L09 L10 L11 S01 L13 P04 P08 D02 D03 D06 D07 V03 C05 | spec |
| [L13 · Support trusted systems primitives](work/L13.md) | 3 | L02 L06 L11 S01 | primitives |

## D · Library and language depth

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [D01 · Fix sorting and removal that slow to a crawl](work/D01.md) | 1 | R04 | growth-fixes |
| [D02 · Make everyday syntax effortless](work/D02.md) | 2 | R19 L01 H05 H12 | grammar syntax-everyday |
| [D03 · Loops and closures that go anywhere](work/D03.md) | 2 | L04 L02 H12 L01 | grammar syntax-loops |
| [D04 · Text done right in every language](work/D04.md) | 3 | D02 L09 | unicode-text |
| [D05 · Safe cryptography by default](work/D05.md) ★ | 3 | L13 L06 | crypto |
| [D06 · Build one source for many targets](work/D06.md) | 3 | L01 P08 | grammar target-conditions |
| [D07 · Let types clean up after themselves](work/D07.md) | 3 | L02 L05 L01 | grammar destructors |
| [D08 · Stop and restart like a good citizen](work/D08.md) | 3 | S03 L06 | process-lifecycle |
| [D09 · Pictures, fonts, sound and video files](work/D09.md) | 3 | L10 V03 | media-formats |
| [D10 · Shared memory for experts](work/D10.md) | 3 | L13 S01 | atomics-model |

## C · Meaning and proof

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [C01 · Shrink and fence the code that must be trusted](work/C01.md) | 3 | L02 L13 H14 | trusted-code |
| [C02 · Prove the ownership rules by machine](work/C02.md) | 2 | H03 L02 E05 | ownership-proof |
| [C03 · Give running out a defined answer](work/C03.md) | 3 | V01 S04 | resource-limits |
| [C04 · Contain a failure to the task that failed](work/C04.md) | 3 | S04 V01 C03 L05 | trap-containment |
| [C05 · Prove your own code, one step at a time](work/C05.md) | 3 | L02 V01 L04 H12 | grammar user-proofs |
| [C06 · Assume attackers are reading this](work/C06.md) ★ | 3 | H15 D05 P02 | security-hardening |

## S · Concurrency and services

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [S01 · Define task semantics once](work/S01.md) | 2 | R19 H02 H09 | task-contract |
| [S02 · Bring parked waits to the VM](work/S02.md) | 2 | S01 H11 | vm-tasks |
| [S03 · Make every wait cooperative](work/S03.md) | 3 | S01 L06 | reactor |
| [S04 · Scale scopes without a memory cliff](work/S04.md) | 3 | S01 L11 | task-pool |
| [S05 · Finish the network library](work/S05.md) | 3 | S03 L10 D05 | http-lib |
| [S06 · Keep durable work observable](work/S06.md) ★ | 3 | S03 L05 | order store |
| [S07 · Make task composition natural](work/S07.md) | 3 | S02 S03 S04 L04 | tasks-api |
| [S08 · Make a second machine a normal target](work/S08.md) | 4 | S05 S06 T03 L10 W05 | distributed |

## G · CPU, GPU and real-time computing

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [G01 · Define one typed compute graph](work/G01.md) ★ | 3 | L01 L07 L02 L06 | graph |
| [G02 · Turn ownership into layout intelligence](work/G02.md) | 3 | G01 L02 | layout |
| [G03 · Make native CPU a first-class target](work/G03.md) | 3 | G02 S01 | cpu |
| [G04 · Give Wasm a complete execution path](work/G04.md) ★ | 3 | G01 L11 | web |
| [G05 · Make device buffers obey ownership](work/G05.md) | 3 | G01 L02 L11 | resources |
| [G06 · Ship real native and browser GPU execution](work/G06.md) ★ | 3 | G05 V01 | device |
| [G07 · Fuse stages and reuse resident memory](work/G07.md) | 3 | G02 G03 G04 G06 | graph |
| [G08 · Choose the cheapest correct execution plan](work/G08.md) ★ | 3 | G07 E08 | placement |
| [G09 · Recover without repeating effects](work/G09.md) ★ | 3 | G05 G07 | device-recovery |
| [G10 · Make performance explainable at the source](work/G10.md) | 4 | G08 G09 | explain |
| [G11 · Support real-time systems](work/G11.md) ★ | 3 | L06 L11 G03 | realtime |
| [G12 · Run scientific and tensor workloads](work/G12.md) ★ | 4 | G07 G10 | tensor |

## B · Compiler speed and footprint

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [B01 · Keep unused features out of the artifact](work/B01.md) | 2 | R19 H09 H10 H14 | link-size |
| [B02 · Make builds scale with the edit](work/B02.md) | 2 | L01 B01 | build |
| [B03 · Make optimizer changes independently checkable](work/B03.md) | 2 | L07 B01 | optimizer |
| [B04 · Make a fast development engine](work/B04.md) | 2 | B02 S02 H11 E06 | jit |
| [B05 · Make binary ownership visible](work/B05.md) | 3 | B01 B03 | size-tools |

## T · Replay and developer tools

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [T01 · Give execution stable identities](work/T01.md) | 2 | L01 S01 | events |
| [T02 · Keep recording fast and complete](work/T02.md) | 3 | T01 S03 B01 E03 | recorder |
| [T03 · Replay the failing decision offline](work/T03.md) | 3 | T01 S02 S07 | replay |
| [T04 · Make a bug a portable test](work/T04.md) | 3 | T02 T03 | cases |
| [T05 · Replay accelerated work honestly](work/T05.md) ★ | 4 | T04 G10 | device-cases |
| [T06 · Unify diagnostics for editors and agents](work/T06.md) | 2 | L01 B02 H13 | diagnostics |
| [T07 · Debug a running system at source level](work/T07.md) | 3 | T01 S07 B04 | debugger |
| [T08 · Generate and shrink language tests](work/T08.md) | 2 | L01 S01 H07 | generators |
| [T09 · Measure changes by agents and new users](work/T09.md) ★ | 4 | Q01 T04 T06 L09 P06 H05 | study |

## P · Packages, systems and interop

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [P01 · Make dependency resolution reproducible](work/P01.md) | 2 | R19 | resolver |
| [P02 · Make packages safe to adopt](work/P02.md) | 3 | P01 L06 | pkg-policy |
| [P03 · Offer compatibility checks before an upgrade](work/P03.md) | 4 | P02 L12 T04 | interface |
| [P04 · Specify a durable foreign boundary](work/P04.md) | 3 | L05 L06 L11 L13 | abi |
| [P05 · Replace one Rust module with Slime](work/P05.md) | 3 | P04 P01 | rust-bridge |
| [P06 · Give Blood users a verified migration path](work/P06.md) | 3 | P04 L12 S07 Q01 | blood-bridge |
| [P07 · Make Slime a library for other ecosystems](work/P07.md) | 3 | P04 G04 | bindings |
| [P08 · Build for the machine the user names](work/P08.md) ★ | 3 | P01 B05 H10 | toolchain |
| [P09 · Make the runtime optional on bare metal](work/P09.md) ★ | 3 | L06 L07 L11 P08 L13 | freestanding |
| [P10 · Let Slime build its own tools](work/P10.md) | 3 | P01 L12 B02 | bootstrap |

## V · Speed engines

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [V01 · One meaning, many backends](work/V01.md) | 2 | L01 L07 H02 H04 H09 H10 H11 | operation-table |
| [V02 · Beat C where the compiler knows more](work/V02.md) | 3 | V01 L02 B03 H06 | proved-facts |
| [V03 · SIMD without the pain](work/V03.md) ★ | 3 | V01 D03 H12 | grammar lanes |
| [V04 · Tune releases with real runs](work/V04.md) | 3 | V02 T02 | profile-guided |
| [V05 · Answer every edit in ten milliseconds](work/V05.md) | 2 | B02 E04 H08 H12 L02 | query-engine |

## M · Exact GPU and models

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [M01 · The same answer on every GPU](work/M01.md) ★ | 3 | G06 E01 V01 H03 | exact-gpu |
| [M02 · Gradients of any function](work/M02.md) | 3 | V01 L04 V02 | gradients |
| [M03 · Train and run models in Slime](work/M03.md) ★ | 4 | G07 G12 M01 M02 | models |
| [M04 · Spread one program across many machines](work/M04.md) ★ | 4 | M03 S08 G09 W04 | clusters |

## X · Real applications

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [X01 · Run professional text tools on real inputs](work/X01.md) | 3 | L09 L10 B03 | cli-apps |
| [X02 · Make Notes a reference desktop app](work/X02.md) ★ | 3 | L10 P08 S07 | desktop notes |
| [X03 · Deliver complete desktop installers](work/X03.md) ★ | 3 | X02 P02 B05 | dist |
| [X04 · Use the same core on phones](work/X04.md) ★ | 4 | P07 G06 T04 | mobile |
| [X05 · Build a real asset and game pipeline](work/X05.md) ★ | 3 | L10 G07 T07 | assets |
| [X06 · Run browser games and simulation offline](work/X06.md) ★ | 4 | G04 G09 T05 | web-apps |
| [X07 · Ship an audio processor across hosts](work/X07.md) ★ | 3 | G11 P07 T07 | audio |
| [X08 · Serve an end-to-end product](work/X08.md) | 4 | S05 S06 P03 T04 S08 | shop |
| [X09 · Run on-device inference and science](work/X09.md) | 4 | G12 P07 T05 | science |
| [X10 · Use Slime as an embedded extension language](work/X10.md) | 4 | P04 P02 S02 T04 | hosting |

## F · Dispatch Live

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [F01 · Write the Dispatch Live oracle first](work/F01.md) | 1 | Open | live-oracle |
| [F02 · Deliver the whole scalar product](work/F02.md) | 3 | F01 L09 L10 S06 R19 | live-app |
| [F03 · Execute one source everywhere](work/F03.md) ★ | 4 | F02 G10 P05 T05 | live-compute |
| [F04 · Make the demonstration independently repeatable](work/F04.md) ★ | 4 | F03 X03 X08 T04 | live-proof |

## Y · Developer experience and adoption

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [Y01 · Win the first project](work/Y01.md) ★ | 3 | R19 P01 T06 | onboarding |
| [Y02 · Offer a full web application stack](work/Y02.md) ★ | 3 | S05 L10 P07 | web-stack |
| [Y03 · Give application authors a shared UI core](work/Y03.md) ★ | 4 | X02 P07 G04 X04 | ui-kit |
| [Y04 · Support production data applications](work/Y04.md) | 3 | L10 P04 S05 S06 | database |
| [Y05 · Operate a service through failure](work/Y05.md) | 4 | S08 T02 P08 D08 | operations |
| [Y06 · Make data exploration productive](work/Y06.md) | 4 | L10 G12 P07 | data-tools |
| [Y07 · Make games and tools extensible](work/Y07.md) ★ | 4 | X05 X07 T07 D09 | game-sdk |
| [Y08 · Bring scripting and automation into the toolchain](work/Y08.md) | 4 | X01 X10 T06 | scripting |
| [Y09 · Make a large codebase pleasant to change](work/Y09.md) | 4 | B04 T06 T07 P03 | refactors |
| [Y10 · Make package discovery trustworthy](work/Y10.md) | 4 | P02 P03 Q06 | catalog |
| [Y11 · Give contributors a language they can extend](work/Y11.md) ★ | 4 | L12 P10 Q05 | governance |
| [Y12 · Earn the switch from Blood and Rust](work/Y12.md) ★ | 4 | Y01 Y02 Y03 Y04 Y05 Y06 Y07 Y08 Y09 Y10 Y11 F04 Q03 Q08 T09 W03 W07 Z01 | adoption |

## K · Bare metal and kernels

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [K01 · Drivers and boards](work/K01.md) ★ | 3 | P09 L08 | hardware-library |
| [K02 · Prove time and memory limits](work/K02.md) ★ | 3 | P09 C05 G11 | worst-case |
| [K03 · Write a kernel and a Linux module](work/K03.md) ★ | 3 | P09 D10 K01 | kernel |

## W · Time machine

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [W01 · Replay programs that use every core](work/W01.md) ★ | 3 | T02 S01 S04 E02 | multicore-replay |
| [W02 · Step backwards through any run](work/W02.md) | 3 | T07 W04 T03 | rewind |
| [W03 · Try ten thousand futures at once](work/W03.md) ★ | 4 | W04 G08 E07 | forks |
| [W04 · Snapshot a running program](work/W04.md) | 3 | T01 S04 V01 H14 | snapshots |
| [W05 · Test a whole system in one process](work/W05.md) | 3 | S03 S07 L06 T03 | world-simulation |
| [W06 · Keep secrets out of recordings](work/W06.md) | 3 | T02 D05 | recording-privacy |
| [W07 · Update a running program](work/W07.md) | 4 | W04 B04 T04 C04 | live-update |

## Q · Independent qualification

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [Q01 · Register independent evaluation](work/Q01.md) | 1 | Open | trial-design |
| [Q02 · Prove cross-engine correctness](work/Q02.md) | 4 | Q01 T08 L12 S07 G09 B03 P04 L13 C01 C02 C03 C04 D10 H15 V01 W01 M01 | qual-correct |
| [Q03 · Benchmark fair competitors](work/Q03.md) ★ | 4 | Q01 G10 S06 X01 G11 B05 P06 H06 V02 V03 V04 | qual-peers |
| [Q04 · Qualify installations and devices](work/Q04.md) ★ | 4 | Q01 X03 X04 X06 X07 P09 X10 S08 | qual-platform |
| [Q05 · Teach from working applications](work/Q05.md) ★ | 4 | L12 P03 P05 P06 T06 F03 T07 D04 | manual |
| [Q06 · Build the ecosystem starter set](work/Q06.md) ★ | 4 | P03 P07 L09 T04 D04 D05 D09 | ecosystem |
| [Q07 · Reconcile every inherited promise](work/Q07.md) | 3 | R19 Q01 L12 S07 B05 T06 | traceability |
| [Q08 · Run change-to-result trials](work/Q08.md) | 4 | Q01 B04 P05 P06 T06 X08 F03 V05 W02 | qual-edits |
| [Q09 · Rehearse a complete release locally](work/Q09.md) | 5 | Q04 Q05 Q06 Q07 P10 X05 X09 Y12 C06 K02 W05 W06 Z02 Z04 Z05 Z06 | rehearsal |
| [Q10 · Decide v0.1.0 on one immutable candidate](work/Q10.md) | 5 | F04 Q02 Q03 Q08 Q09 T09 Y12 | integration |

## Z · Beyond the first replacement

| Work order | Stage | Prerequisites | Coordination keys |
| --- | --- | --- | --- |
| [Z01 · Turn Rust code into Slime code](work/Z01.md) | 3 | P05 L05 L08 L03 L09 L10 L13 D02 D03 E09 H05 | rust-translator |
| [Z02 · Move over from Blood, C, Go and TypeScript](work/Z02.md) | 4 | Z01 P06 | other-translators |
| [Z03 · Write Slime in Slime](work/Z03.md) | 4 | P10 Z01 V05 V02 L12 D04 S07 C05 | self-host |
| [Z04 · Prove the compiler built itself honestly](work/Z04.md) | 4 | Z03 B03 P08 | bootstrap-proof |
| [Z05 · Move a whole real product](work/Z05.md) ★ | 4 | Z01 X08 Y05 W07 P03 | product-migration |
| [Z06 · Drive every stretch target](work/Z06.md) ★ | 5 | Y12 Q02 Z04 Z05 M03 M04 K03 W03 V04 | moonshot-column |
