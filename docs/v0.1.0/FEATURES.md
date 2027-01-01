# Slime 0.1.0 feature progress

[Qualification backlog](QUALIFICATION-BACKLOG.md) · [Roadmap](ROADMAP.md) · [Development branch](https://github.com/robzilla1738/slime/tree/v0.1.0/development)

**135 of 177 orders have confirmed implementations.** This is a lower bound. Existing provisional work stays visible while its functionality is checked against the brief. An implementation can have focused proof and still need release qualification.

Ledger [`59bdbfed339a`](https://github.com/robzilla1738/slime/commit/59bdbfed339a3b97394b7f06083c722d60b6e655) records 94 accepted, 81 provisional, 0 building, 0 in review, 0 held and 2 unclaimed.

Use focused checks for each change. Fix correctness, safety and data loss before dependents use that path. Reserve full cross-platform CI and exhaustive performance comparisons for major integrations and final qualification. The existing acceptance criteria apply throughout.

| Order | Deliverable | Implementation | Qualification |
| --- | --- | --- | --- |
| [B05](work/B05.md) | Make binary ownership visible | [Missing functionality](https://github.com/robzilla1738/slime/pull/559) · PR #532 gated -lm/size workflow and Wave 1D PR #559 added opt -passes=mergefunc and ld.lld --icf=safe; app first-run download manifest remains open in Wave 2C (PR #567 in review). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [C01](work/C01.md) | Shrink and fence the code that must be trusted | [Missing functionality](https://github.com/robzilla1738/slime/blob/34d16bcedaac241e8f2e0485dca93a718d21a8b2/docs/v0.1.0/evidence/orders/C01/README.md) · Whole-runtime line target and slime_safe_core.slime verification wiring remain open in Wave 2E. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [C05](work/C05.md) | Prove your own code, one step at a time | [Implemented](https://github.com/robzilla1738/slime/pull/566) · PR #505 wired slime verify-contracts and Wave 1B PR #566 added slime check --verify-contracts (fail-closed, zero unregistered codes). Windows 9,000 ms proof budget remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [C06](work/C06.md) | Assume attackers are reading this | [Implemented](https://github.com/robzilla1738/slime/blob/1d71195e0e7ce3f2b61d1886d56bc398b8c9e9fb/docs/v0.1.0/evidence/orders/C06/README.md) · Implemented on integration with focused evidence. Cross-OS and release qualification checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [D05](work/D05.md) | Safe cryptography by default | [Implemented](https://github.com/robzilla1738/slime/pull/565) · PR #496 wipes secret enum/array buffers, task-failure Ref allocs, and retain_mut tails; verified present in Wave 1A. Cross-OS and sanitizer qualification remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [D06](work/D06.md) | Build one source for many targets | [Implemented](https://github.com/robzilla1738/slime/pull/565) · PR #547 lifted solver >12 cliff and wired linked_bytes; Wave 1A PR #565 fixed inline @when mod pruning (0 B dead_helper) and matches_mangled_module_path scoping. Cross-OS size CI remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [D09](work/D09.md) | Pictures, fonts, sound and video files | [Missing functionality](https://github.com/robzilla1738/slime/pull/558) · Wave 1F PR #558 added GSUB LookupType 4 and strict SVG style/clip/filter validation; lossy WebP VP8/ANMF, OpenType GPOS/raster, MP3/AV1/Opus/video decoders remain open in Wave 2D. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [E01](work/E01.md) | Can a GPU match the CPU bit for bit at a fair price? | [Missing functionality](https://github.com/robzilla1738/slime/blob/d505195796111df2e867f48f3758208c0d378b09/docs/v0.1.0/evidence/orders/E01/README.md) · Portable non-Metal harness and remaining effect/capability cross-engine checks open in Wave 1C. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [E08](work/E08.md) | Can a program pick its fastest chip by itself? | [Missing functionality](https://github.com/robzilla1738/slime/blob/4128efecd5dd078f8b7e94f0b41ad1194f5a6bb8/docs/v0.1.0/evidence/orders/E08/README.md) · Portable non-Metal harness and remaining GPU effect/resource lowering checks open in Wave 1C. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [F03](work/F03.md) | Execute one source everywhere | [Missing functionality](https://github.com/robzilla1738/slime/blob/008f06d712e374b3192fd17f9c2ff7a3db71c42d/docs/v0.1.0/evidence/orders/F03/README.md) · @cpu_gpu dispatch_live lowering, parallel Metal top-8 reduction, and live Chrome WebGPU verification remain open in Wave 2B (PR #568 in review). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [F04](work/F04.md) | Make the demonstration independently repeatable | [Missing functionality](https://github.com/robzilla1738/slime/pull/550) · PR #550 shipped reproducible demo kit; real Metal SLMDEVR1 sample in F04 kit remains open in Wave 1H. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G01](work/G01.md) | Define one typed compute graph | [Missing functionality](https://github.com/robzilla1738/slime/pull/566) · Wave 1B PR #566 wired slime check --gpu-target (legacy/portable/metal) bypassing E0510; remaining HLSL Naga struct-array emit and full target matrix sweep remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G04](work/G04.md) | Give Wasm a complete execution path | [Implemented](https://github.com/robzilla1738/slime/blob/9f96cf48d9aa7220e32edd96b735533e02d66ee3/docs/v0.1.0/evidence/orders/G04/README.md) · Implemented on integration with focused evidence. Multi-vendor GPU hardware and perf checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G06](work/G06.md) | Ship real native and browser GPU execution | [Missing functionality](https://github.com/robzilla1738/slime/blob/afc7a3a4c8963ed6602d609bd608e51e4945e6f4/docs/v0.1.0/evidence/orders/G06/README.md) · PR #529 completed PTX 14/14; Vulkan storage textures, 30 bindings, subgroup query, and D3D12 compute submission remain open in Wave 1C. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G07](work/G07.md) | Fuse stages and reuse resident memory | [Missing functionality](https://github.com/robzilla1738/slime/pull/516) · PR #516 added transfer telemetry and graph capture; Filter/Reduce/PrefixScan/Scatter MIR fusion remains open in Wave 2B (PR #568 in review). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G08](work/G08.md) | Choose the cheapest correct execution plan | [Implemented](https://github.com/robzilla1738/slime/pull/495) · PR #495 implemented cheapest execution plan selection across backends. Multi-vendor hardware and quiet-host measurements remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G09](work/G09.md) | Recover without repeating effects | [Implemented](https://github.com/robzilla1738/slime/blob/4d474e6c62b216c8ee03993e16ab0e7d0d656836/docs/v0.1.0/evidence/orders/G09/README.md) · 12 focused checks incl. dynamic shapes/capacity, stale completion, and real Metal dispatch. Physical GPU failure tests remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G10](work/G10.md) | Make performance explainable at the source | [Implemented](https://github.com/robzilla1738/slime/pull/549) · PR #549 added surface Gpu.readback/Gpu.map_read API and --help golden entry. Multi-vendor hardware and perf checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G11](work/G11.md) | Support real-time systems | [Missing functionality](https://github.com/robzilla1738/slime/blob/9c12ca0a00b3e5be698448ebbd1ee3e73b4e8b7e/docs/v0.1.0/evidence/orders/G11/README.md) · Remaining GPU scheduling/profiling and zero-length range fixes open in Wave 1C. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [G12](work/G12.md) | Run scientific and tensor workloads | [Missing functionality](https://github.com/robzilla1738/slime/pull/560) · Wave 1E PR #560 added vDSP_imgfir, MPSImageConvolution, BNNS rows, and gpu.wasm; direct compiled Slime native/Metal tensor dispatch bridge remains open in Wave 2F. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [K01](work/K01.md) | Drivers and boards | [Implemented](https://github.com/robzilla1738/slime/pull/498) · PR #498 implemented slime-bind-registers SVD codegen and untrusted @no_alloc HAL. Physical boards/sensors/radios remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [K02](work/K02.md) | Prove time and memory limits | [Implemented](https://github.com/robzilla1738/slime/pull/499) · PR #499 implemented static bounds and WCET proofs (16 E_BOUND_* codes registered in PR #515). Target hardware measurements remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [K03](work/K03.md) | Write a kernel and a Linux module | [Missing functionality](https://github.com/robzilla1738/slime/pull/564) · Wave 1G PR #564 fixed RV32 boot.S t0 save, PLIC IRQ VirtIO HTTP, Kbuild libkernel_core.o, and aarch64/x86_64 link skeletons; x86_64 Multiboot 32->64-bit trampoline and Linux kbuild/sparse remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [L12](work/L12.md) | Freeze the language users actually learn | [Implemented](https://github.com/robzilla1738/slime/pull/565) · PR #513 fixed edition migration/\u{7b}/{{ braces; Wave 1A PR #565 added FnPrint/FnPrintln/FnDbg Console inference and LSP V05 default for loose files. Cross-OS CI remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [M01](work/M01.md) | The same answer on every GPU | [Implemented](https://github.com/robzilla1738/slime/pull/566) · PR #524 added startup exactness probe and GPUM provenance; Wave 1A verified @within(ulps) and Wave 1B PR #566 wired record_gpu_math_mode in CLI --record-gpu. Non-Apple GPUs and cross-OS runs remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [M02](work/M02.md) | Gradients of any function | [Implemented](https://github.com/robzilla1738/slime/pull/559) · PR #503 added aggregate grad; Wave 1D PR #559 completed non-cyclic nested grad DAG, borrow projections, and rev_stmt_shadows. LP02 checkpoint cost (3.044x vs 3x) remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [M03](work/M03.md) | Train and run models in Slime | [Implemented](https://github.com/robzilla1738/slime/pull/560) · Wave 1E PR #560 fixed Conv2d.backward underflow, added validated SafeTensors/GGUF/ONNX forward inference (VM & JIT), and proved exact CPU vs M5 Max Metal 4 SHA-256 parity. Live CoreML/ANE probe (Wave 2F) and cross-OS GPU checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [M04](work/M04.md) | Spread one program across many machines | [Implemented](https://github.com/robzilla1738/slime/pull/560) · Wave 1E PR #560 shipped SLMCLST2 authenticated, direction-separated, replay-fenced non-loopback cluster transport with per-session key derivation. Quiet-host multi-node scale perf (w4=80.3% idle vs 60.0% under swarm load) remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [P05](work/P05.md) | Replace one Rust module with Slime | [Implemented](https://github.com/robzilla1738/slime/pull/564) · Wave 1G PR #564 added transitive 3-crate pub use resolution with cyclic and private re-export guards (p05_closure3_hit45 4/4, p05_reexports 7/7). Cross-OS qualification remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [P07](work/P07.md) | Make Slime a library for other ecosystems | [Implemented](https://github.com/robzilla1738/slime/pull/564) · PR #519 fixed Kotlin Callback/AsyncCompletion returns; Wave 1G PR #564 added Kotlin local-ref cleanup, variadic trampolines, and C++ static methods. Android SDK and Linux Landlock/seccomp remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [P08](work/P08.md) | Build for the machine the user names | [Implemented](https://github.com/robzilla1738/slime/pull/566) · PR #547 shipped slime.graph.json multi-node execution and warm cache; Wave 1D PR #559 added canonical_datalayout; Wave 1B verified CARGO_PKG_VERSION provenance. Cross-OS CI remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [P09](work/P09.md) | Make the runtime optional on bare metal | [Implemented](https://github.com/robzilla1738/slime/blob/fa90153a9939333aab23a723b72c72ec2a2b1f6d/docs/v0.1.0/evidence/orders/P09/README.md) · Emulator proof plus two independent reviews; companion 32-bit slice repair c6235cbd (PR #490) merged. Physical hardware remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Q02](work/Q02.md) | Prove cross-engine correctness | [Missing functionality](https://github.com/robzilla1738/slime/pull/563) · Wave 1I PR #563 verified 9/9 everyday idiomatic tasks across VM/JIT/native (27/27); Linux ASan/LSan, full conformance, and cross-OS campaign remain open in Wave 2. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Q03](work/Q03.md) | Benchmark fair competitors | [Implemented](https://github.com/robzilla1738/slime/pull/565) · PR #536 built speed_lab; Wave 1A PR #565 added f32/f64 to_i32/to_i64/to_u64 boundary & trap parity across VM and JIT. Quiet-host paired benchmark campaign remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Q04](work/Q04.md) | Qualify installations and devices | [Missing functionality](https://github.com/robzilla1738/slime/pull/553) · PR #553 shipped macOS ARM64 receipts; Linux/Windows receipt branches and scripted GUI-walk runner remain open in Wave 2C (PR #567 in review). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Q05](work/Q05.md) | Teach from working applications | [Implemented](https://github.com/robzilla1738/slime/pull/551) · PR #551 delivered working-app teaching corpus and verification. tools/ci.sh Q05 check wiring (Wave 1H) and human/new-user trials remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Q06](work/Q06.md) | Build the ecosystem starter set | [Missing functionality](https://github.com/robzilla1738/slime/pull/563) · Wave 1I PR #563 brought 55/55 in-scope packages to 0 audit issues; remaining 8 packages (dataframe/media/scene_3d in Wave 2D; ml/model_import/tensor/cluster/kernel in Wave 2F) remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Q08](work/Q08.md) | Run change-to-result trials | [Missing functionality](https://github.com/robzilla1738/slime/pull/554) · PR #554 shipped change-to-result trials; per-process RSS and slime dev --watch harness remain open in Wave 1H. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [R02](work/R02.md) | Capture the failure corpus | [Implemented](https://github.com/robzilla1738/slime/blob/fb965ddf275394060c5ef2b8f359743ae4251647/docs/v0.1.0/evidence/orders/R02/README.md) · Implemented on integration with focused evidence. Cross-OS and release qualification checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [R12](work/R12.md) | Make text editing lossless | [Missing functionality](https://github.com/robzilla1738/slime/blob/3734ddc5e0b95d7c9c9744a7406085740722822f/docs/v0.1.0/evidence/orders/R12/README.md) · PickedFile.display_name(&self) accessor and cross-OS checks remain open in Wave 2. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [R18](work/R18.md) | Make diagnostics and speed checks enforceable | [Implemented](https://github.com/robzilla1738/slime/blob/544ba2d3a525c3bad1cdb6a6dd3da9385999c594/docs/v0.1.0/evidence/orders/R18/README.md) · Strict CI/perf guards implemented on integration. Quiet-host paired cold-start check remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [R19](work/R19.md) | Freeze a trustworthy integration base | [Implemented](https://github.com/robzilla1738/slime/blob/2fa62aa06dda11ecf1982b2c42123c865a97bf7f/docs/v0.1.0/evidence/orders/R19/README.md) · Software complete per 80-order audit (zero missing software features). 9-run cross-OS freeze bar and release gate stabilization remain qualification work. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [S04](work/S04.md) | Scale scopes without a memory cliff | [Missing functionality](https://github.com/robzilla1738/slime/pull/531) · PR #531 shipped native stackless coroutines; Cranelift JIT heap-frame coroutine lowering and cross-engine parking parity remain open in Wave 2A. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [S05](work/S05.md) | Finish the network library | [Missing functionality](https://github.com/robzilla1738/slime/pull/564) · Wave 1G PR #564 unified slime-net protocols with CRLF/H3 guards; TcpStream.peer_addr(&self) and Net.resolve_host runtime/host plumbing remain open (blocked on Layer 1 std/io.slime @no_alloc + runtime symbol). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [S06](work/S06.md) | Keep durable work observable | [Implemented](https://github.com/robzilla1738/slime/pull/520) · PR #520 added non-empty HTTP error bodies, Net.wait Shop concurrency, and reactor fast-poll. Linux epoll fast-poll and perf remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [S07](work/S07.md) | Make task composition natural | [Missing functionality](https://github.com/robzilla1738/slime/pull/523) · PR #523 shipped TaskScope inspection and wasm32 parking; non-@copy par for write elements in Cranelift JIT remains open in Wave 2A. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [T02](work/T02.md) | Keep recording fast and complete | [Missing functionality](https://github.com/robzilla1738/slime/pull/566) · Wave 1B PR #566 defaulted effectful 8-arg handle_request services to RecordMode::Failed and Wave 1D PR #559 wired CompactRingWriter; arbitrary main() default recording and quiet-host 30-pair >=98% throughput remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [T05](work/T05.md) | Replay accelerated work honestly | [Missing functionality](https://github.com/robzilla1738/slime/pull/566) · PR #534 shipped SLMDEVR1 and Wave 1B PR #566 wired --record-gpu in run/dev (honest CpuOracle); NativeGpuDriver::submit_copy / real Metal SLMDEVR1 CLI recording remain open in Wave 1C/Wave 2. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [T07](work/T07.md) | Debug a running system at source level | [Implemented](https://github.com/robzilla1738/slime/pull/559) · PR #518 wired live DAP into slime_editor; Wave 1D PR #559 added Map/Set/Task DWARF composites and -O2 debug visibility. Cross-OS GUI IDE checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [T09](work/T09.md) | Measure changes by agents and new users | [Implemented](https://github.com/robzilla1738/slime/pull/566) · PR #502 built agent/new-user protocol and 100-task corpus; Wave 1B PR #566 added first-class slime repair CLI command with step cost accounting. External human trials remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [V02](work/V02.md) | Beat C where the compiler knows more | [Implemented](https://github.com/robzilla1738/slime/pull/559) · PR #530 added private_layout B03 validation and TrapOrder rollbacks; Wave 1D PR #559 tightened retain_filter AArch64 nsw/nuw. A33, Linux, and AArch64 drift checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [V03](work/V03.md) | SIMD without the pain | [Missing functionality](https://github.com/robzilla1738/slime/blob/c1cb8065f47d2b36141e6c29d9681f9aee2690b3/docs/v0.1.0/evidence/orders/V03/README.md) · @lanes end-to-end wiring (Wave 2E) and CPUID/HWCAP multiversion dispatch in slime-llvm (Wave 2A) remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [V04](work/V04.md) | Tune releases with real runs | [Implemented](https://github.com/robzilla1738/slime/pull/559) · Wave 1D PR #559 implemented SLMRNG01 target_triple, live CompactRingWriter with fail-closed REC_TAG_META schema/clear handling, opt -passes=mergefunc error propagation, and ld.lld --icf=safe gating. Cross-OS vector/PGO perf remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [W01](work/W01.md) | Replay programs that use every core | [Missing functionality](https://github.com/robzilla1738/slime/pull/509) · PR #509 shipped SLMMCRR1 runtime/CLI plumbing; auto-attaching slime_task_pool_set_mcr on recorded native builds remains open in Wave 2A. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [W03](work/W03.md) | Try ten thousand futures at once | [Missing functionality](https://github.com/robzilla1738/slime/blob/71ad5b0b02ee143b4bd120962083019019eb1107/docs/v0.1.0/evidence/orders/W03/README.md) · PR #508 shipped slime-forks; WebGPU/Vulkan backend (Wave 2C PR #567 in review), MTLMathModeSafe (Wave 1C), and forks(...) syntax/lowering (Wave 2E) remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X02](work/X02.md) | Make Notes a reference desktop app | [Implemented](https://github.com/robzilla1738/slime/pull/517) · PR #517 implemented extended grapheme cluster editing and navigation in TextBoxState. IME and cross-OS UI checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X03](work/X03.md) | Deliver complete desktop installers | [Missing functionality](https://github.com/robzilla1738/slime/pull/522) · PR #522 fixed Windows StateId and installer guards; real 0.1.1 .deb upgrade, .so symbols, and .dSYM verification remain open in Wave 1H (plus Linux/Windows signing). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X04](work/X04.md) | Use the same core on phones | [Missing functionality](https://github.com/robzilla1738/slime/pull/525) · PR #525 wired slime run --device, Android JNI bindings, and iOS sim build; full mobile/cross-OS runtime packaging verification remains open in Wave 2. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X05](work/X05.md) | Build a real asset and game pipeline | [Implemented](https://github.com/robzilla1738/slime/pull/558) · PR #491 passed 9 checks and 260 replay ticks; Wave 1F PR #558 added hypot-safe f32 quaternions, rigid-body step, and strict Result-returning LBS skinning in packages/scene_3d. Midrange device proof remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X06](work/X06.md) | Run browser games and simulation offline | [Implemented](https://github.com/robzilla1738/slime/pull/546) · PR #546 shipped offline browser apps with focused verification. Cross-browser, clean-device, and perf checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X07](work/X07.md) | Ship an audio processor across hosts | [Missing functionality](https://github.com/robzilla1738/slime/blob/9fe1f343d48116e7233199e5f424d44b2cfa7c1f/docs/v0.1.0/evidence/orders/X07/README.md) · OS real-time thread scheduling in slime_studio/tools/audio and @gpu waveform worklet verification open in Wave 1C. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X08](work/X08.md) | Serve an end-to-end product | [Missing functionality](https://github.com/robzilla1738/slime/pull/497) · PR #497 delivered Slime Shop; --tls mode remains open in Wave 1H (plus clean installs/people/perf). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X09](work/X09.md) | Run on-device inference and science | [Implemented](https://github.com/robzilla1738/slime/pull/560) · Wave 1E PR #560 added compiled native Slime batch=32 runner (84 runs, 20 strided/contig pairs, f64_cnn=7.903e-7, f64_stencil=1.221e-15, reclaim=0 B). External non-Apple device matrix remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [X10](work/X10.md) | Use Slime as an embedded extension language | [Missing functionality](https://github.com/robzilla1738/slime/blob/997dc956b7ee14178dd725f4ecd7560ebdb3fd5e/docs/v0.1.0/evidence/orders/X10/README.md) · Chrome web_host/index.html verifier and host.rs transient Array release remain open in Wave 1H. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y01](work/Y01.md) | Win the first project | [Implemented](https://github.com/robzilla1738/slime/blob/0828ffbb728adbe9e157feacd3c41cc25019cb52/docs/v0.1.0/evidence/orders/Y01/README.md) · Implemented on integration with focused evidence. External, cross-OS, and people checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y02](work/Y02.md) | Offer a full web application stack | [Implemented](https://github.com/robzilla1738/slime/blob/c767e7f830a9b52b23edaf017ace873c3deedab6/docs/v0.1.0/evidence/orders/Y02/README.md) · Implemented on integration with focused evidence. External, cross-OS, and people checks remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y03](work/Y03.md) | Give application authors a shared UI core | [Implemented](https://github.com/robzilla1738/slime/pull/494) · PR #494 implemented shared Slime UI core, 7 apps, Apple and Android JNI hosts. 120 fps, a11y, and physical devices remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y05](work/Y05.md) | Operate a service through failure | [Missing functionality](https://github.com/robzilla1738/slime/pull/533) · PR #533 added HTTP header trace correlation; relay.wasm browser verify (Wave 1H) and RFC 6455 WS frame recording (Wave 2) remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y06](work/Y06.md) | Make data exploration productive | [Missing functionality](https://github.com/robzilla1738/slime/pull/558) · Wave 1F PR #558 enforced actual Parquet page/row bounds and Snappy/Gzip/dict/streaming; exact-byte MemoryLimit edge fix and parallel chunked execution remain open in Wave 2D. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y07](work/Y07.md) | Make games and tools extensible | [Missing functionality](https://github.com/robzilla1738/slime/pull/548) · PR #548 extended Y07; live Chrome slime_editor inspector vs LSP (Wave 1H) and remaining 3D SDF/MSDF/ray gaps remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y08](work/Y08.md) | Bring scripting and automation into the toolchain | [Implemented](https://github.com/robzilla1738/slime/pull/548) · PR #548 closed Win32 child_run_piped and argv[0] support. Live Windows CI rerun remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y09](work/Y09.md) | Make a large codebase pleasant to change | [Implemented](https://github.com/robzilla1738/slime/pull/507) · PR #507 delivered large-codebase refactors, LSP features, and editor plugins. 53.63 ms vs 50 ms busy-host, GUI IDEs, and cross-OS remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y10](work/Y10.md) | Make package discovery trustworthy | [Implemented](https://github.com/robzilla1738/slime/pull/549) · PR #549 added top-level slime catalog CLI, publish flags, and package_registry search. External registry hosting/signing remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y11](work/Y11.md) | Give contributors a language they can extend | [Missing functionality](https://github.com/robzilla1738/slime/pull/552) · PR #552 verified contributor extension docs/examples (updated to cli=51 in PR #566); independent draft S03 second front-end over 1,090 rows remains open in Wave 2B (PR #568 in review). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Y12](work/Y12.md) | Earn the switch from Blood and Rust | [Implemented](https://github.com/robzilla1738/slime/pull/556) · PR #556 delivered verified implementation on integration with blind review test. Cross-OS and campaign qualification remain open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Z01](work/Z01.md) | Turn Rust code into Slime code | [Missing functionality](https://github.com/robzilla1738/slime/pull/562) · Wave 1J PR #562 replaced diagnostic JSON heuristics with strict RFC 8259 parser; corpus M-clean and whole-package slime check targets remain below bar. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Z02](work/Z02.md) | Move over from Blood, C, Go and TypeScript | [Missing functionality](https://github.com/robzilla1738/slime/pull/562) · Wave 1J PR #562 added Blood if-let expr/turbofish >> and C sizeof fixes; open-package translation coverage remains below 85% target. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Z03](work/Z03.md) | Write Slime in Slime | [Missing functionality](https://github.com/robzilla1738/slime/pull/562) · Wave 1J PR #562 verified self-hosted stage2 == stage3 bootstrap; full compiler parity beyond the C backend remains open. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Z04](work/Z04.md) | Prove the compiler built itself honestly | [Missing functionality](https://github.com/robzilla1738/slime/blob/93ea0f3466e304a8999a434ada477c7b5bacc71b/docs/v0.1.0/evidence/orders/Z04/README.md) · PR #521 shipped DDC verifier; --target c seed (E0611) remains open in Wave 1H (plus Linux GCC vs Clang bootstrap). | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Z05](work/Z05.md) | Move a whole real product | [Missing functionality](https://github.com/robzilla1738/slime/pull/510) · PR #510 migrated durable rust_order service; --history replay in verify_migration.py remains open in Wave 1H. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Z06](work/Z06.md) | Drive every stretch target | [Implemented](https://github.com/robzilla1738/slime/pull/557) · PR #557 shipped moonshot protocol, macOS ARM64 results, verifier, and OWNER-DECISION-DOSSIER.md. Owner decision and non-macOS reruns remain external. | [Provisional](QUALIFICATION-BACKLOG.md#open-orders) |
| [Q09](work/Q09.md) | Rehearse a complete release locally | Ready | Open |
| [Q10](work/Q10.md) | Decide v0.1.0 on one immutable candidate | Needs Q09 | Open |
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
| [P03](work/P03.md) | Offer compatibility checks before an upgrade | Implemented | Accepted |
| [P04](work/P04.md) | Specify a durable foreign boundary | Implemented | Accepted |
| [P06](work/P06.md) | Give Blood users a verified migration path | Implemented | Accepted |
| [P10](work/P10.md) | Let Slime build its own tools | Implemented | Accepted |
| [Q01](work/Q01.md) | Register independent evaluation | Implemented | Accepted |
| [Q07](work/Q07.md) | Reconcile every inherited promise | Implemented | Accepted |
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
