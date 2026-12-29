# What only people, hardware or money can finish

[Start here](START-HERE.md) · [Roadmap](ROADMAP.md)

**None of this blocks the start.** Agents finish everything else in these orders first and get each check ready to run. Until a check is really done, its order stays open and is never counted as passed. The final decision in Q10 waits for all of them.

## Hardware

| Order | What is needed |
| --- | --- |
| [R12](work/R12.md) Make text editing lossless | A Mac with a keyboard and a second input language for the last paste and typing check |
| [E01](work/E01.md) Can a GPU match the CPU bit for bit at a fair price? | Six kinds of graphics chip: NVIDIA, AMD, Intel, Apple, Qualcomm and ARM |
| [E06](work/E06.md) Can running code be patched in place on every system? | A Mac and a Windows machine, or their hosted CI runners if those allow it |
| [E08](work/E08.md) Can a program pick its fastest chip by itself? | One machine with a real GPU |
| [R16](work/R16.md) Explain the Mac connection timeout | A Mac, because the delay was only seen there |
| [R19](work/R19.md) Freeze a trustworthy integration base | A Mac run of the repaired base. Hosted Mac runners cover most of it |
| [V03](work/V03.md) SIMD without the pain | Chips with AVX-512, SVE and RISC-V vectors for the final check. Emulators cover the rest |
| [G01](work/G01.md) Define one typed compute graph | A real GPU for the first compiled pipeline. The scalar executor and a software device cover the rest |
| [S06](work/S06.md) Keep durable work observable | A machine whose power can be cut 1,000 times by a switch, for the last crash check |
| [G04](work/G04.md) Give Wasm a complete execution path | An iPhone or a Mac for Safari |
| [P08](work/P08.md) Build for the machine the user names | One real machine for each promised target |
| [G06](work/G06.md) Ship real native and browser GPU execution | One integrated and one discrete graphics chip on each of Metal, Vulkan and D3D12 |
| [M01](work/M01.md) The same answer on every GPU | Real NVIDIA, AMD, Intel, Apple, Qualcomm and ARM graphics chips |
| [P09](work/P09.md) Make the runtime optional on bare metal | One Cortex-M board and one RISC-V board |
| [K01](work/K01.md) Drivers and boards | Boards from three chip families, ten sensors, two radios and two displays |
| [W01](work/W01.md) Replay programs that use every core | One 64 core machine |
| [X02](work/X02.md) Make Notes a reference desktop app | Real keyboards, Japanese and Chinese input and a screen reader on a Mac, a Windows machine and a Linux machine |
| [G11](work/G11.md) Support real-time systems | An audio interface for the million block run |
| [K02](work/K02.md) Prove time and memory limits | Two simple boards for the measured worst case |
| [X03](work/X03.md) Deliver complete desktop installers | Clean Mac, Windows and Linux desktops to install on and wipe |
| [Y02](work/Y02.md) Offer a full web application stack | A slow phone and an iPhone with Safari |
| [X07](work/X07.md) Ship an audio processor across hosts | An audio interface and a real audio host program |
| [G08](work/G08.md) Choose the cheapest correct execution plan | One machine with a real GPU |
| [W03](work/W03.md) Try ten thousand futures at once | A mid range graphics card for the hundred times figure |
| [G09](work/G09.md) Recover without repeating effects | A GPU that can be reset or unplugged |
| [X05](work/X05.md) Build a real asset and game pipeline | A mid range graphics card, to run the scene and lose the device on purpose |
| [X04](work/X04.md) Use the same core on phones | One iPhone and one Android phone |
| [K03](work/K03.md) Write a kernel and a Linux module | One real machine that may be wiped to boot the kernel. An emulator covers the rest |
| [Y07](work/Y07.md) Make games and tools extensible | A mid range graphics card for the million instances, and a second host |
| [Y03](work/Y03.md) Give application authors a shared UI core | One iPhone and one Android phone |
| [Y03](work/Y03.md) Give application authors a shared UI core | Screen readers on each system |
| [G12](work/G12.md) Run scientific and tensor workloads | A real GPU with its tuned vendor library |
| [M03](work/M03.md) Train and run models in Slime | Two makers of graphics chip able to train the test models |
| [M04](work/M04.md) Spread one program across many machines | Four machines with GPUs on one network |
| [T05](work/T05.md) Replay accelerated work honestly | A real GPU for the timing half |
| [Q03](work/Q03.md) Benchmark fair competitors | One Mac and one Linux machine kept quiet for measurements |
| [X06](work/X06.md) Run browser games and simulation offline | A machine with a real GPU and three browsers |
| [F03](work/F03.md) Execute one source everywhere | The reference graphics chips for the million point run |
| [Q04](work/Q04.md) Qualify installations and devices | Every device in the platform table |
| [F04](work/F04.md) Make the demonstration independently repeatable | A second machine with a real GPU |

## People

| Order | What is needed |
| --- | --- |
| [R02](work/R02.md) Capture the failure corpus | The original 1,167 ownership cases and original everyday tasks, if the project owner still has them. Rebuilt ones are scored separately |
| [Y01](work/Y01.md) Win the first project | At least 20 first time developers |
| [P08](work/P08.md) Build for the machine the user names | Signing identities for Mac and Windows, which belong to the project owner |
| [X04](work/X04.md) Use the same core on phones | A developer account for each phone platform |
| [T09](work/T09.md) Measure changes by agents and new users | Developers for the new user half of the study |
| [C06](work/C06.md) Assume attackers are reading this | A person to receive private security reports, and the address to publish |
| [Q06](work/Q06.md) Build the ecosystem starter set | Five projects owned by other people, with their permission |
| [Q06](work/Q06.md) Build the ecosystem starter set | Maintainers for the packages that need one |
| [F04](work/F04.md) Make the demonstration independently repeatable | One person who has not worked on Slime, to repeat the demonstration |
| [Q05](work/Q05.md) Teach from working applications | Five pilot users |
| [Y11](work/Y11.md) Give contributors a language they can extend | One outside contributor |
| [Z05](work/Z05.md) Move a whole real product | Permission and access for one real Rust service that people use. An open source service stands in until then |
| [Y12](work/Y12.md) Earn the switch from Blood and Rust | An independent team for each switch |
| [Y12](work/Y12.md) Earn the switch from Blood and Rust | Two outside teams that keep the moved part through an upgrade |
| [Z06](work/Z06.md) Drive every stretch target | The project owner's decision on any stretch target the evidence says can't be reached |

## Money

| Order | What is needed |
| --- | --- |
| [D05](work/D05.md) Safe cryptography by default | An outside cryptography audit. Agents can only get it ready to start |
| [T09](work/T09.md) Measure changes by agents and new users | Paid agent trials with two providers. The cost is approved before the first run |
| [M03](work/M03.md) Train and run models in Slime | Training time on those machines, if they are rented |
| [M04](work/M04.md) Spread one program across many machines | Renting them, if they are not owned |

## Decisions that belong to the project owner

- Any target that was really tried and missed. The swarm records it with evidence and waits. It passes only with the owner's own decision.
- Merging the finished work to `main`, tagging, releasing and publishing. The plan authorizes none of these.
- Any new install that isn't in the lock files, and any paid service.
- Accounts, signing keys and the package registry's name.

## Shopping list

Everything in the hardware table, sorted by what to get. It can be bought, borrowed or rented.

| Get | For |
| --- | --- |
| A Mac with Apple silicon, a keyboard and a second input language | [R12](work/R12.md) [R16](work/R16.md) [R19](work/R19.md) [E06](work/E06.md) [G04](work/G04.md) [G06](work/G06.md) [X02](work/X02.md) [X03](work/X03.md) [X06](work/X06.md) [Y03](work/Y03.md) [Q03](work/Q03.md) [Q04](work/Q04.md) [P08](work/P08.md) [M01](work/M01.md) [E01](work/E01.md) |
| A Windows PC with an NVIDIA or AMD graphics card | [E06](work/E06.md) [G06](work/G06.md) [X02](work/X02.md) [X03](work/X03.md) [Y03](work/Y03.md) [Y07](work/Y07.md) [Q04](work/Q04.md) [P08](work/P08.md) |
| A Linux PC with a mid range graphics card that may be reset or unplugged | [E08](work/E08.md) [G01](work/G01.md) [G08](work/G08.md) [G09](work/G09.md) [G12](work/G12.md) [T05](work/T05.md) [W03](work/W03.md) [X05](work/X05.md) [Y07](work/Y07.md) [F03](work/F03.md) [F04](work/F04.md) [X02](work/X02.md) [X03](work/X03.md) [Y03](work/Y03.md) [Q03](work/Q03.md) [Q04](work/Q04.md) [P08](work/P08.md) |
| A second maker of graphics card, so that NVIDIA, AMD and Intel are all covered | [E01](work/E01.md) [M01](work/M01.md) [M03](work/M03.md) [G06](work/G06.md) [F03](work/F03.md) |
| An iPhone, an Android phone with a Qualcomm chip and one with an ARM graphics chip | [X04](work/X04.md) [Y02](work/Y02.md) [Y03](work/Y03.md) [G04](work/G04.md) [Q04](work/Q04.md) [E01](work/E01.md) [M01](work/M01.md) [P08](work/P08.md) |
| Boards from three chip families, among them one Cortex-M and one RISC-V, with ten sensors, two radios and two displays | [P09](work/P09.md) [K01](work/K01.md) [K02](work/K02.md) [P08](work/P08.md) [Q04](work/Q04.md) |
| An audio interface and a real audio host program | [G11](work/G11.md) [X07](work/X07.md) |
| A spare PC that may be wiped, on a power switch that a script can turn off | [K03](work/K03.md) [S06](work/S06.md) |
| One machine with 64 cores, rented for a few runs | [W01](work/W01.md) |
| Four machines with graphics cards on one network, owned or rented | [M04](work/M04.md) |
| Machines with AVX-512, SVE and RISC-V vectors, rented for a few runs | [V03](work/V03.md) |

**How it ends.** When agents have done all they can, the swarm records `hold` on [Q10](work/Q10.md) and stops. That ends the agents' run and passes nothing. [Q10](work/Q10.md) passes only after every line above is really done and closed with evidence.
