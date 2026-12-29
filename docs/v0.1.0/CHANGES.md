# What changed when the plans were merged

[Start here](START-HERE.md) · [Roadmap](ROADMAP.md) · [Coverage](COVERAGE.md)

**The base is the project owner's own v0.1.0 plan,** called the kit in this file and in the coverage check. Its 112 orders, 26 scorecard rows, 28 earlier commitments, language contract, application journeys and flagship are all here. The draft roadmap added 65 orders, 19 scorecard rows and a raised bar on 90 kit orders.

## From the kit

The foundation repairs, one public contract per function, Dispatch Live, the nine application journeys, the switching experiment, the platform table, the measurement rules, the packages and the independent qualification.

## From the draft

The groundwork for a busy swarm, the nine first experiments, exact answers across six graphics chip makers, forks, stepping backwards, snapshots, live updates, a machine checked ownership proof, answers in ten milliseconds, kernels and drivers, models and clusters, translators from Rust and other languages, Slime written in Slime, and work on the moonshot column.

## What changed in the kit

1. **There is no 0.0.10 release.** The repairs are stage 1. R19 stays as an internal check before feature work joins.
2. **The later directions moved in.** All seven rows of "Beyond the first replacement" now have orders.
3. **The moonshot column is worked on in v0.1.0.** Z06 owns it.
4. **Q10 now waits for 176 other orders** instead of 111.
5. **"Only pass unlocks dependent work" has one exception.** An order whose only missing piece is a named check for people, hardware or money lets its dependents start. It never counts as passed and it blocks the final decision. The same holds for a target that was really tried and missed, with two reviewers.
6. **Some kit orders wait for more.** The added prerequisites are below. None was removed.
7. **Priorities were renumbered** to fit the new orders between. The kit's own order is unchanged.
8. **The ledger moved to its own Git branch.** Agents can claim work at the same moment without overwriting each other.
9. **The overlap check got stricter.** A file inside a claimed folder now counts as an overlap, and finished work that touches an unclaimed file is refused.
10. **R09 keeps counting `max` as live children.** Existing programs rely on it, so a limit on tasks that run at once gets its own name.
11. **The exam, the installer walk and each shared target are built and measured once,** in the order that owns them. The other orders deliver their part.
12. **Three sentences were reworded** in the roadmap because they were hard to follow. Their meaning is the same.
13. **Finished work is checked before review.** `submit` refuses work without a pushed commit, an evidence file and a match with the claimed files.

| Kit order | Also waits for |
| --- | --- |
| [R19](work/R19.md) | [D01](work/D01.md) [H05](work/H05.md) |
| [L01](work/L01.md) | [H02](work/H02.md) [H08](work/H08.md) [H09](work/H09.md) |
| [S01](work/S01.md) | [H02](work/H02.md) [H09](work/H09.md) |
| [B01](work/B01.md) | [H09](work/H09.md) [H10](work/H10.md) [H14](work/H14.md) |
| [S02](work/S02.md) | [H11](work/H11.md) |
| [B04](work/B04.md) | [H11](work/H11.md) [E06](work/E06.md) |
| [T06](work/T06.md) | [H13](work/H13.md) |
| [T08](work/T08.md) | [H07](work/H07.md) |
| [L08](work/L08.md) | [H12](work/H12.md) |
| [L05](work/L05.md) | [H12](work/H12.md) |
| [T02](work/T02.md) | [E03](work/E03.md) |
| [G08](work/G08.md) | [E08](work/E08.md) |
| [L12](work/L12.md) | [D02](work/D02.md) [D03](work/D03.md) [D06](work/D06.md) [D07](work/D07.md) [V03](work/V03.md) [C05](work/C05.md) |
| [S05](work/S05.md) | [D05](work/D05.md) |
| [S08](work/S08.md) | [W05](work/W05.md) |
| [P08](work/P08.md) | [H10](work/H10.md) |
| [G06](work/G06.md) | [V01](work/V01.md) |
| [Y05](work/Y05.md) | [D08](work/D08.md) |
| [Q06](work/Q06.md) | [D04](work/D04.md) [D05](work/D05.md) [D09](work/D09.md) |
| [Y07](work/Y07.md) | [D09](work/D09.md) |
| [Q02](work/Q02.md) | [C01](work/C01.md) [C02](work/C02.md) [C03](work/C03.md) [C04](work/C04.md) [D10](work/D10.md) [H15](work/H15.md) [V01](work/V01.md) [W01](work/W01.md) [M01](work/M01.md) |
| [Q03](work/Q03.md) | [H06](work/H06.md) [V02](work/V02.md) [V03](work/V03.md) [V04](work/V04.md) |
| [Q08](work/Q08.md) | [V05](work/V05.md) [W02](work/W02.md) |
| [T09](work/T09.md) | [H05](work/H05.md) |
| [Q05](work/Q05.md) | [D04](work/D04.md) |
| [Y12](work/Y12.md) | [W03](work/W03.md) [W07](work/W07.md) [Z01](work/Z01.md) |
| [Q09](work/Q09.md) | [C06](work/C06.md) [K02](work/K02.md) [W05](work/W05.md) [W06](work/W06.md) [Z02](work/Z02.md) [Z04](work/Z04.md) [Z05](work/Z05.md) [Z06](work/Z06.md) |

## Where each draft ticket went

The draft used its own numbers. They clash with the kit's, so only the kit's and the new ones are used from here on.

| Draft ticket | Now |
| --- | --- |
| R01 Make GitHub test the exact commit we would ship | [R01](work/R01.md) |
| R02 Close the borrowed text hole | [R03](work/R03.md) |
| R03 Accept the valid programs the checker refuses | [R04](work/R04.md) |
| R04 Keep temporary text alive long enough in native builds | [R05](work/R05.md) |
| R05 Stop the SQLite double free | [R07](work/R07.md) |
| R06 Let packages use std.http | [R06](work/R06.md) |
| R07 Don't let one waiting connection starve a small server | [R08](work/R08.md) |
| R08 End the three tasks, two slots deadlock | [R09](work/R09.md) |
| R09 Run HTTP handlers on every core | [R10](work/R10.md) |
| R10 Answer a stalled upload with 504 | [R10](work/R10.md) |
| R11 Fix sorting and removal that slow to a crawl | [D01](work/D01.md) |
| R12 Print the same decimal everywhere | [R11](work/R11.md) |
| R13 Protect notes and pasted text | [R12](work/R12.md) |
| R14 Stop the editor crash when code moves | [R13](work/R13.md) |
| R15 Fix every remaining failing test | [R14](work/R14.md) [R15](work/R15.md) [R17](work/R17.md) [R19](work/R19.md) |
| R16 Finish the standard library and pass all 40 everyday programs | [L09](work/L09.md) |
| R17 Record at 90% of full speed | [T02](work/T02.md) |
| R18 Meet the speed and size guards | [R18](work/R18.md) |
| R19 Bring the offline kit under its size limit | [R15](work/R15.md) |
| R20 Install and use it on real machines | [Q04](work/Q04.md) |
| R21 Make the docs tell one story | [L12](work/L12.md) [Q05](work/Q05.md) |
| R22 Qualify the repaired base | [R19](work/R19.md) |
| F01 Build the traffic control for many agents | [H01](work/H01.md) |
| F02 Split the checker | [H08](work/H08.md) |
| F03 Split lowering and MIR | [H09](work/H09.md) |
| F04 Split the native backend | [H10](work/H10.md) |
| F05 Split the VM and JIT | [H11](work/H11.md) |
| F06 Split the parser and name resolution | [H12](work/H12.md) |
| F07 Split the command line tool | [H13](work/H13.md) |
| F08 Split the C runtimes and set their edge | [H14](work/H14.md) |
| F09 Write a generator for whole Slime programs | [H07](work/H07.md) [T08](work/T08.md) |
| F10 Write down exactly what a Slime program means | [H03](work/H03.md) |
| F11 Keep one table of what works where | [H04](work/H04.md) |
| F12 Write Slime's own final exam | [H05](work/H05.md) [Q01](work/Q01.md) |
| F13 Build a speed lab that can't fool us | [H06](work/H06.md) [Q03](work/Q03.md) |
| F14 Agree the shared interfaces before anyone builds on them | [H02](work/H02.md) |
| C01 One borrow checker, on MIR, for everything | [L02](work/L02.md) |
| C02 Prove the ownership rules by machine | [C02](work/C02.md) |
| C03 Shrink and fence the code that must be trusted | [C01](work/C01.md) |
| C04 Check that the optimiser didn't change the meaning | [B03](work/B03.md) |
| C05 Make data races impossible, everywhere tasks run | [S01](work/S01.md) |
| C06 Hunt for bugs all day | [H15](work/H15.md) |
| C07 Give running out a defined answer | [C03](work/C03.md) |
| C08 Prove your own code, one step at a time | [C05](work/C05.md) |
| L01 Complete traits | [L04](work/L04.md) |
| L02 Complete generics without the bloat | [L04](work/L04.md) |
| L03 Run ordinary Slime while compiling | [L08](work/L08.md) |
| L04 Generate code without macros | [L08](work/L08.md) |
| L05 Let anything be looped over | [D03](work/D03.md) |
| L06 Make everyday syntax effortless | [D02](work/D02.md) |
| L07 Every number people need | [L07](work/L07.md) |
| L08 Own trees, graphs and cycles safely | [L03](work/L03.md) |
| L09 Closures that go anywhere | [D03](work/D03.md) |
| L10 Errors that explain themselves | [L05](work/L05.md) |
| L11 Finish effects | [L06](work/L06.md) |
| L12 Full control when you need it | [L13](work/L13.md) |
| L13 Change the language without breaking anyone | [L12](work/L12.md) |
| D01 The best collections in any standard library | [L09](work/L09.md) |
| D02 Text done right | [D04](work/D04.md) |
| D03 Read and write every common format | [L10](work/L10.md) |
| D07 Data frames that run anywhere | [Y06](work/Y06.md) |
| D04 Time, files, processes and command line tools | [L09](work/L09.md) |
| D05 Safe cryptography by default | [D05](work/D05.md) |
| D06 Numerics for science | [G12](work/G12.md) |
| E01 A scheduler for a million waiting tasks | [S04](work/S04.md) [S02](work/S02.md) |
| E02 Parallel code that reads like normal code | [S07](work/S07.md) |
| E03 The fastest path to disk and network on each system | [S03](work/S03.md) |
| E04 Shared memory for experts | [D10](work/D10.md) |
| V01 One meaning, many backends | [V01](work/V01.md) |
| V02 Start instantly, then get fast | [B04](work/B04.md) |
| V03 Beat C where the compiler knows more | [V02](work/V02.md) |
| V04 SIMD without the pain | [V03](work/V03.md) |
| V05 Smallest programs of any safe language | [B05](work/B05.md) [B01](work/B01.md) |
| V06 Change one function, run it at once | [B04](work/B04.md) [T07](work/T07.md) [Q08](work/Q08.md) |
| V07 Tune releases with real runs | [V04](work/V04.md) |
| V08 Run on every machine that matters | [P08](work/P08.md) |
| G01 Write normal Slime for the GPU | [G01](work/G01.md) |
| G02 The same answer on the GPU | [M01](work/M01.md) |
| G03 Use everything a modern GPU can do | [G06](work/G06.md) |
| G04 Talk to the chip directly | [G06](work/G06.md) |
| G05 Let the program pick the fastest place | [G08](work/G08.md) |
| G06 Join kernels into one fast graph | [G07](work/G07.md) |
| G07 Gradients of any function | [M02](work/M02.md) |
| G08 Train and run models in Slime | [M03](work/M03.md) |
| G09 A renderer worth building a game on | [X05](work/X05.md) [Y07](work/Y07.md) |
| P01 Recording cheap enough to never turn off | [T02](work/T02.md) |
| P02 Replay programs that use every core | [W01](work/W01.md) |
| P03 Step backwards through any run | [W02](work/W02.md) |
| P04 Try ten thousand futures at once | [W03](work/W03.md) |
| P05 Snapshot a running program | [W04](work/W04.md) |
| P06 Test a whole system in one process | [W05](work/W05.md) |
| P07 Check a change against last week | [T04](work/T04.md) [P03](work/P03.md) |
| P08 Keep secrets out of recordings | [W06](work/W06.md) |
| N01 Web servers and clients on every protocol | [S05](work/S05.md) |
| N02 Databases with checked queries | [Y04](work/Y04.md) |
| N03 Tables that survive power loss | [S06](work/S06.md) |
| N04 Call a function on another machine | [S08](work/S08.md) |
| N05 Update a running program | [W07](work/W07.md) |
| N06 See what a live program is doing | [Y05](work/Y05.md) |
| U01 A user interface kit for real apps | [Y03](work/Y03.md) |
| U02 First class desktop apps | [X02](work/X02.md) [X03](work/X03.md) |
| U03 Real iPhone and Android apps | [X04](work/X04.md) |
| U04 The best way to write for the web | [G04](work/G04.md) [Y02](work/Y02.md) [X06](work/X06.md) |
| U05 Everything a game needs | [Y07](work/Y07.md) |
| U06 Sound that never clicks | [G11](work/G11.md) [X07](work/X07.md) |
| U07 Pictures, fonts, sound and video files | [D09](work/D09.md) |
| M01 Run with no operating system | [P09](work/P09.md) |
| M02 Drivers and boards | [K01](work/K01.md) |
| M03 Prove time and memory limits | [K02](work/K02.md) |
| M04 Write a kernel | [K03](work/K03.md) |
| I01 Use any C library, safely | [P04](work/P04.md) [P07](work/P07.md) |
| I02 Work with C++ | [P04](work/P04.md) [P07](work/P07.md) |
| I03 Use Rust crates, and be used by them | [P05](work/P05.md) |
| I04 Turn Rust code into Slime code | [Z01](work/Z01.md) |
| I05 Move from Blood, C and Go too | [Z02](work/Z02.md) [P06](work/P06.md) |
| I06 Ship Slime inside every other language | [P07](work/P07.md) |
| I07 Plugins you can load without fear | [X10](work/X10.md) |
| K01 A registry that can't be quietly changed | [P01](work/P01.md) [P02](work/P02.md) [Y10](work/Y10.md) |
| K02 Give each dependency only what it needs | [P02](work/P02.md) |
| K03 Builds anyone can repeat | [P08](work/P08.md) [Q09](work/Q09.md) |
| K04 Upgrades that prove themselves | [P03](work/P03.md) |
| K05 Assume attackers are reading this | [C06](work/C06.md) |
| K06 A library shelf that's full on day one | [Q06](work/Q06.md) |
| T01 Answer every edit in 10 milliseconds | [V05](work/V05.md) |
| T02 Check a million lines in two seconds | [V05](work/V05.md) |
| T03 An editor experience people love | [Y09](work/Y09.md) [T06](work/T06.md) |
| T04 A debugger that shows real values | [T07](work/T07.md) |
| T05 Show where time and memory go | [G10](work/G10.md) [Y05](work/Y05.md) |
| T06 Format, lint and document in one style | [P10](work/P10.md) [Y09](work/Y09.md) |
| T07 Errors that hand you the fix | [T06](work/T06.md) |
| T08 Tests that run only what changed | [B04](work/B04.md) |
| T09 The best language for agents to write | [T06](work/T06.md) [T09](work/T09.md) |
| T10 Teach it to anyone | [Q05](work/Q05.md) [Y01](work/Y01.md) |
| T11 Explore ideas line by line | [Y08](work/Y08.md) |
| S01 Write Slime in Slime | [Z03](work/Z03.md) |
| S02 Prove the compiler built itself honestly | [Z04](work/Z04.md) |
| S03 A language people can rely on | [L12](work/L12.md) [Y11](work/Y11.md) |
| S04 Decide v0.1.0 | [Q10](work/Q10.md) |
