# Slime 0.1.0 feature progress

[Qualification backlog](QUALIFICATION-BACKLOG.md) · [Roadmap](ROADMAP.md) · [Development branch](https://github.com/robzilla1738/slime/tree/v0.1.0/development)

**96 of 177 orders have confirmed implementations.** This is a lower bound. Existing provisional work stays visible while its functionality is checked against the brief. An implementation can have focused proof and still need release qualification.

Ledger [`a937b1fbd210`](https://github.com/robzilla1738/slime/commit/a937b1fbd210e99cd08c1e75940264d83def2ced) records 90 accepted, 44 provisional, 0 building, 6 in review, 0 held and 37 unclaimed.

Use focused checks for each change. Fix correctness, safety and data loss before dependents use that path. Reserve full cross-platform CI and exhaustive performance comparisons for major integrations and final qualification. The existing acceptance criteria apply throughout.

| Order | Deliverable | Implementation | Qualification |
| --- | --- | --- | --- |
| [G09](work/G09.md) | Recover without repeating effects | [Implemented](https://github.com/robzilla1738/slime/blob/4d474e6c62b216c8ee03993e16ab0e7d0d656836/docs/v0.1.0/evidence/orders/G09/README.md) · 12 focused checks including dynamic shapes and capacity, stale completion and real Metal dispatch. Physical failure tests remain open. | Open |
| [P03](work/P03.md) | Offer compatibility checks before an upgrade | [Implemented](https://github.com/robzilla1738/slime/blob/6129c3f7e1e921112be89a8d1b595fa6b8590e65/docs/v0.1.0/evidence/orders/P03/README.md) · Package upgrades, exact case replay, reversible apply and independent per-customer regression passed. Staged transition realism remains a qualification check. | Open |
| [P06](work/P06.md) | Give Blood users a verified migration path | [Implemented](https://github.com/robzilla1738/slime/blob/a98b9d1697746c74320df3258455e749603d7562/docs/v0.1.0/evidence/orders/P06/README.md) · 7,125 paired fixtures plus 4,225 reviewer cases. Re-review passed. Combined on development. | Open |
| [P09](work/P09.md) | Make the runtime optional on bare metal | [Implemented](https://github.com/robzilla1738/slime/blob/fa90153a9939333aab23a723b72c72ec2a2b1f6d/docs/v0.1.0/evidence/orders/P09/README.md) · Emulator proof plus two independent reviews. Companion 32-bit slice layout repair c6235cbd is required. Physical hardware remains open. | Open |
| [P10](work/P10.md) | Let Slime build its own tools | [Implemented](https://github.com/robzilla1738/slime/blob/e31bdb24a10c182d8ea2616ba1ae37399182e1c9/docs/v0.1.0/evidence/orders/P10/README.md) · Slime formatter, lint, manifest reader and compiler analysis passed corpus and independent graph checks. Clean bootstrap and final qualification remain open. | Open |
| [X05](work/X05.md) | Build a real asset and game pipeline | [Implemented](https://github.com/robzilla1738/slime/blob/722391af7e417e3e586b758de127a7f2a9599934/docs/v0.1.0/evidence/orders/X05/README.md) · Nine checks, five GPU references and 260 replay ticks after correcting winding per connected shell. Midrange device proof remains open. | Open |
| [B05](work/B05.md) | Make binary ownership visible | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [C01](work/C01.md) | Shrink and fence the code that must be trusted | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [C05](work/C05.md) | Prove your own code, one step at a time | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [C06](work/C06.md) | Assume attackers are reading this | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [D05](work/D05.md) | Safe cryptography by default | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [D06](work/D06.md) | Build one source for many targets | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [D09](work/D09.md) | Pictures, fonts, sound and video files | Scope check pending · Check compressed codec support | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [E01](work/E01.md) | Can a GPU match the CPU bit for bit at a fair price? | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [E08](work/E08.md) | Can a program pick its fastest chip by itself? | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G01](work/G01.md) | Define one typed compute graph | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G04](work/G04.md) | Give Wasm a complete execution path | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G06](work/G06.md) | Ship real native and browser GPU execution | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G07](work/G07.md) | Fuse stages and reuse resident memory | Scope check pending · Check graph construction from ordinary calls | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G11](work/G11.md) | Support real-time systems | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [L12](work/L12.md) | Freeze the language users actually learn | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [M01](work/M01.md) | The same answer on every GPU | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [M02](work/M02.md) | Gradients of any function | Scope check pending · Check public gradients for structured inputs | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [P05](work/P05.md) | Replace one Rust module with Slime | Scope check pending · Check automatic Rust crate bindings | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [P07](work/P07.md) | Make Slime a library for other ecosystems | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [P08](work/P08.md) | Build for the machine the user names | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [R02](work/R02.md) | Capture the failure corpus | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [R12](work/R12.md) | Make text editing lossless | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [R18](work/R18.md) | Make diagnostics and speed checks enforceable | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [R19](work/R19.md) | Freeze a trustworthy integration base | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [S04](work/S04.md) | Scale scopes without a memory cliff | Scope check pending · Check growable task frames in native and JIT paths | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [S05](work/S05.md) | Finish the network library | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [S06](work/S06.md) | Keep durable work observable | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [S07](work/S07.md) | Make task composition natural | Scope check pending · Check source-level channel and task-scope composition | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [T02](work/T02.md) | Keep recording fast and complete | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [T07](work/T07.md) | Debug a running system at source level | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [V02](work/V02.md) | Beat C where the compiler knows more | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [V03](work/V03.md) | SIMD without the pain | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [V04](work/V04.md) | Tune releases with real runs | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [W01](work/W01.md) | Replay programs that use every core | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X02](work/X02.md) | Make Notes a reference desktop app | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X03](work/X03.md) | Deliver complete desktop installers | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X04](work/X04.md) | Use the same core on phones | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X07](work/X07.md) | Ship an audio processor across hosts | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X10](work/X10.md) | Use Slime as an embedded extension language | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y01](work/Y01.md) | Win the first project | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y02](work/Y02.md) | Offer a full web application stack | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y05](work/Y05.md) | Operate a service through failure | Scope check pending | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y08](work/Y08.md) | Bring scripting and automation into the toolchain | Scope check pending · Check piped child processes on Windows | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Z01](work/Z01.md) | Turn Rust code into Slime code | Scope check pending · Check unedited translation and test parity | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [F03](work/F03.md) | Execute one source everywhere | Needs G10, T05 | Open |
| [F04](work/F04.md) | Make the demonstration independently repeatable | Needs F03, X08 | Open |
| [G08](work/G08.md) | Choose the cheapest correct execution plan | [Paused](https://github.com/robzilla1738/slime/blob/e4be547d2c7c0eb103a01deb22b0e514a6836a99/docs/v0.1.0/evidence/orders/G08/README.md) · Placement checkpoint only. Real dispatch, adaptation and measurement remain open. | Open |
| [G10](work/G10.md) | Make performance explainable at the source | Needs G08, G09 | Open |
| [G12](work/G12.md) | Run scientific and tensor workloads | Needs G10 | Open |
| [K01](work/K01.md) | Drivers and boards | Needs P09 | Open |
| [K02](work/K02.md) | Prove time and memory limits | Needs P09 | Open |
| [K03](work/K03.md) | Write a kernel and a Linux module | Needs K01, P09 | Open |
| [M03](work/M03.md) | Train and run models in Slime | Needs G12 | Open |
| [M04](work/M04.md) | Spread one program across many machines | Needs G09, M03 | Open |
| [Q02](work/Q02.md) | Prove cross-engine correctness | Needs G09 | Open |
| [Q03](work/Q03.md) | Benchmark fair competitors | Needs G10, P06 | Open |
| [Q04](work/Q04.md) | Qualify installations and devices | Needs P09, X06 | Open |
| [Q05](work/Q05.md) | Teach from working applications | Needs F03, P03, P06 | Open |
| [Q06](work/Q06.md) | Build the ecosystem starter set | Needs P03 | Open |
| [Q07](work/Q07.md) | Reconcile every inherited promise | [Paused](https://github.com/robzilla1738/slime/commit/e0ff245041860524a6ca8317f7190471fb8db4ae) · 2,015 inherited records. Candidate binding, validation and tests remain open. | Open |
| [Q08](work/Q08.md) | Run change-to-result trials | Needs F03, P06, X08 | Open |
| [Q09](work/Q09.md) | Rehearse a complete release locally | Needs K02, P10, Q04, Q05, Q06, Q07, X05, X09, Y12, Z02, Z04, Z05, Z06 | Open |
| [Q10](work/Q10.md) | Decide v0.1.0 on one immutable candidate | Needs F04, Q02, Q03, Q08, Q09, T09, Y12 | Open |
| [T05](work/T05.md) | Replay accelerated work honestly | Needs G10 | Open |
| [T09](work/T09.md) | Measure changes by agents and new users | Needs P06 | Open |
| [W03](work/W03.md) | Try ten thousand futures at once | Needs G08 | Open |
| [X06](work/X06.md) | Run browser games and simulation offline | Needs G09, T05 | Open |
| [X08](work/X08.md) | Serve an end-to-end product | Needs P03 | Open |
| [X09](work/X09.md) | Run on-device inference and science | Needs G12, T05 | Open |
| [Y03](work/Y03.md) | Give application authors a shared UI core | [Paused](https://github.com/robzilla1738/slime/blob/070a28a9afc14da74cf5ae747357e0e5c5a30cee/docs/v0.1.0/evidence/orders/Y03/README.md) · Slime model, browser and SwiftUI hosts. See the evidence for open functionality and hardware. | Open |
| [Y06](work/Y06.md) | Make data exploration productive | Needs G12 | Open |
| [Y07](work/Y07.md) | Make games and tools extensible | Needs X05 | Open |
| [Y09](work/Y09.md) | Make a large codebase pleasant to change | Needs P03 | Open |
| [Y10](work/Y10.md) | Make package discovery trustworthy | Needs P03, Q06 | Open |
| [Y11](work/Y11.md) | Give contributors a language they can extend | Needs P10, Q05 | Open |
| [Y12](work/Y12.md) | Earn the switch from Blood and Rust | Needs F04, Q03, Q08, T09, W03, Y03, Y06, Y07, Y09, Y10, Y11 | Open |
| [Z02](work/Z02.md) | Move over from Blood, C, Go and TypeScript | Needs P06 | Open |
| [Z03](work/Z03.md) | Write Slime in Slime | Needs P10 | Open |
| [Z04](work/Z04.md) | Prove the compiler built itself honestly | Needs Z03 | Open |
| [Z05](work/Z05.md) | Move a whole real product | Needs P03, X08 | Open |
| [Z06](work/Z06.md) | Drive every stretch target | Needs K03, M03, M04, Q02, W03, Y12, Z04, Z05 | Open |
| [B01](work/B01.md) | Keep unused features out of the artifact | Implemented | Accepted |
| [B02](work/B02.md) | Make builds scale with the edit | Implemented | Accepted |
| [B03](work/B03.md) | Make optimizer changes independently checkable | Implemented | Accepted |
| [B04](work/B04.md) | Make a fast development engine | Implemented | Accepted |
| [C02](work/C02.md) | Prove the ownership rules by machine | Implemented | Accepted |
| [C03](work/C03.md) | Give running out a defined answer | Implemented | Accepted |
| [C04](work/C04.md) | Contain a failure to the task that failed | Implemented | Accepted |
| [D01](work/D01.md) | Fix sorting and removal that slow to a crawl | Implemented | Accepted |
| [D02](work/D02.md) | Make everyday syntax effortless | Implemented | Accepted |
| [D03](work/D03.md) | Loops and closures that go anywhere | Implemented | Accepted |
| [D04](work/D04.md) | Text done right in every language | Implemented | Accepted |
| [D07](work/D07.md) | Let types clean up after themselves | Implemented | Accepted |
| [D08](work/D08.md) | Stop and restart like a good citizen | Implemented | Accepted |
| [D10](work/D10.md) | Shared memory for experts | Implemented | Accepted |
| [E02](work/E02.md) | Can multicore runs replay from lock order alone? | Implemented | Accepted |
| [E03](work/E03.md) | Can recording cost under two percent? | Implemented | Accepted |
| [E04](work/E04.md) | Can every edit be answered in ten milliseconds? | Implemented | Accepted |
| [E05](work/E05.md) | Can a machine prove the ownership rules? | Implemented | Accepted |
| [E06](work/E06.md) | Can running code be patched in place on every system? | Implemented | Accepted |
| [E07](work/E07.md) | Can ten thousand futures run in one go? | Implemented | Accepted |
| [E09](work/E09.md) | Can Rust become readable Slime? | Implemented | Accepted |
| [F01](work/F01.md) | Write the Dispatch Live oracle first | Implemented | Accepted |
| [F02](work/F02.md) | Deliver the whole scalar product | Implemented | Accepted |
| [G02](work/G02.md) | Turn ownership into layout intelligence | Implemented | Accepted |
| [G03](work/G03.md) | Make native CPU a first-class target | Implemented | Accepted |
| [G05](work/G05.md) | Make device buffers obey ownership | Implemented | Accepted |
| [H01](work/H01.md) | Run a merge queue many agents can share | Implemented | Accepted |
| [H02](work/H02.md) | Agree twelve shared interfaces first | Implemented | Accepted |
| [H03](work/H03.md) | Write down exactly what a Slime program means | Implemented | Accepted |
| [H04](work/H04.md) | Keep one table of what works where | Implemented | Accepted |
| [H05](work/H05.md) | Freeze Slime's own final exam | Implemented | Accepted |
| [H06](work/H06.md) | Build a speed lab that can't fool us | Implemented | Accepted |
| [H07](work/H07.md) | Write a generator for whole Slime programs | Implemented | Accepted |
| [H08](work/H08.md) | Split the checker so eight tracks can work | Implemented | Accepted |
| [H09](work/H09.md) | Split lowering and MIR | Implemented | Accepted |
| [H10](work/H10.md) | Split the native backend | Implemented | Accepted |
| [H11](work/H11.md) | Split the VM and JIT | Implemented | Accepted |
| [H12](work/H12.md) | Split the parser and name resolution | Implemented | Accepted |
| [H13](work/H13.md) | Split the command line tool | Implemented | Accepted |
| [H14](work/H14.md) | Split the C runtimes and set their edge | Implemented | Accepted |
| [H15](work/H15.md) | Hunt for bugs without pause | Implemented | Accepted |
| [L01](work/L01.md) | Publish one semantic contract per function | Implemented | Accepted |
| [L02](work/L02.md) | Make lifetime-free ownership scale | Implemented | Accepted |
| [L03](work/L03.md) | Make recursive structures ordinary | Implemented | Accepted |
| [L04](work/L04.md) | Finish generic interfaces and type inference | Implemented | Accepted |
| [L05](work/L05.md) | Unify errors and linear cleanup | Implemented | Accepted |
| [L06](work/L06.md) | Make resource effects composable | Implemented | Accepted |
| [L07](work/L07.md) | Close the value and numerics model | Implemented | Accepted |
| [L08](work/L08.md) | Make compile-time code predictable | Implemented | Accepted |
| [L09](work/L09.md) | Complete the everyday library | Implemented | Accepted |
| [L10](work/L10.md) | Standardize streaming and data exchange | Implemented | Accepted |
| [L11](work/L11.md) | Make allocation an explicit choice | Implemented | Accepted |
| [L13](work/L13.md) | Support trusted systems primitives | Implemented | Accepted |
| [P01](work/P01.md) | Make dependency resolution reproducible | Implemented | Accepted |
| [P02](work/P02.md) | Make packages safe to adopt | Implemented | Accepted |
| [P04](work/P04.md) | Specify a durable foreign boundary | Implemented | Accepted |
| [Q01](work/Q01.md) | Register independent evaluation | Implemented | Accepted |
| [R01](work/R01.md) | Freeze the candidate and wire CI | Implemented | Accepted |
| [R03](work/R03.md) | Track text through every write and move | Implemented | Accepted |
| [R04](work/R04.md) | Repair reborrows and overlapping places | Implemented | Accepted |
| [R05](work/R05.md) | Keep temporary text alive | Implemented | Accepted |
| [R06](work/R06.md) | Restore HTTP packages and accurate diagnostics | Implemented | Accepted |
| [R07](work/R07.md) | Make failed SQLite rows disposable | Implemented | Accepted |
| [R08](work/R08.md) | Guarantee native progress with one worker | Implemented | Accepted |
| [R09](work/R09.md) | Admit the next JIT child immediately | Implemented | Accepted |
| [R10](work/R10.md) | Preserve progress under slow HTTP clients | Implemented | Accepted |
| [R11](work/R11.md) | Make number display portable | Implemented | Accepted |
| [R13](work/R13.md) | Repair editor identity after a move | Implemented | Accepted |
| [R14](work/R14.md) | Resolve conflicting language and codegen checks | Implemented | Accepted |
| [R15](work/R15.md) | Restore reproducible kits and locked builds | Implemented | Accepted |
| [R16](work/R16.md) | Explain the Mac connection timeout | Implemented | Accepted |
| [R17](work/R17.md) | Eliminate silent language errors | Implemented | Accepted |
| [S01](work/S01.md) | Define task semantics once | Implemented | Accepted |
| [S02](work/S02.md) | Bring parked waits to the VM | Implemented | Accepted |
| [S03](work/S03.md) | Make every wait cooperative | Implemented | Accepted |
| [S08](work/S08.md) | Make a second machine a normal target | Implemented | Accepted |
| [T01](work/T01.md) | Give execution stable identities | Implemented | Accepted |
| [T03](work/T03.md) | Replay the failing decision offline | Implemented | Accepted |
| [T04](work/T04.md) | Make a bug a portable test | Implemented | Accepted |
| [T06](work/T06.md) | Unify diagnostics for editors and agents | Implemented | Accepted |
| [T08](work/T08.md) | Generate and shrink language tests | Implemented | Accepted |
| [V01](work/V01.md) | One meaning, many backends | Implemented | Accepted |
| [V05](work/V05.md) | Answer every edit in ten milliseconds | Implemented | Accepted |
| [W02](work/W02.md) | Step backwards through any run | Implemented | Accepted |
| [W04](work/W04.md) | Snapshot a running program | Implemented | Accepted |
| [W05](work/W05.md) | Test a whole system in one process | Implemented | Accepted |
| [W06](work/W06.md) | Keep secrets out of recordings | Implemented | Accepted |
| [W07](work/W07.md) | Update a running program | Implemented | Accepted |
| [X01](work/X01.md) | Run professional text tools on real inputs | Implemented | Accepted |
| [Y04](work/Y04.md) | Support production data applications | Implemented | Accepted |

Refresh from a current ledger after updating [feature evidence](feature-evidence.json). A proof link and exact revision are required to count a new implementation. Only independent review and the ledger change acceptance.

```sh
git fetch origin v0.1.0/ledger
python3 -B docs/v0.1.0/feature_progress.py
python3 -B docs/v0.1.0/feature_progress.py --check
```
