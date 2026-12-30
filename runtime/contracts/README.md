# Runtime contracts, service splits, and sanitizer gates

This directory holds the tooling that enforces the edge between Slime's safe
language and the C runtimes under `runtime/`.

## One shared contract header

[`runtime/slime_runtime_contracts.h`](../slime_runtime_contracts.h) is the
single source of truth for every exported C function in the runtime services.
Each `SLIME_RT_CONTRACT` entry names the service, C return and parameter
types, pointer ownership, error meaning, and the thread rule.  The complete
error enums (`SLIME_TRAP_*`, `slime_io_err_t`, `slime_db_err_t`,
`SLIME_HTTP_V1_*`, `SLIME_TLS_*`) are defined in the public headers and their
numeric meanings are repeated in the contract header preamble.

`check_contracts.py` fails when:

- an exported function found in runtime sources or public headers has no
  contract, or a contract names a function that is not exported;
- any pointer parameter, pointer return, error meaning, or thread rule is
  missing or uses an unknown ownership class;
- the contract prototypes conflict with the public C headers when compiled
  with strict warnings;
- a generated runtime amalgamation or the generated Slime binding is stale.

It is also checked by `test_contracts.py`, which mutates copies of the header
to prove that missing entries, blank ownership, missing pointer ownership,
unknown exports, conflicting signatures, and stale bindings are all rejected.

## Generated Slime binding

[`runtime/slime-rt-bindings/`](../slime-rt-bindings/) is generated from the
contract header by `gen_slime_binding.py`.  It emits opaque/full `@copy`
struct declarations with C layout and `extern "c"` declarations for every
callable library contract function (the two executable `main` entry points are
omitted because they share a name), carrying the ownership, error, and thread
contract as comments.  Regenerate after any contract change:

```sh
python3 runtime/contracts/gen_slime_binding.py --write
python3 runtime/contracts/gen_slime_binding.py --check
python3 runtime/contracts/check_contracts.py
./target/debug/slime check runtime/slime-rt-bindings
```

## C runtime service split

The large runtime units are split into service parts under each service's
`parts/<unit>/` directory.  The top-level `.c` file remains a deterministic
amalgamation of its ordered parts so the compiler's existing single-file
staging paths and zero-overhead linking keep working unchanged.  Edit parts,
never the generated top-level files:

```sh
python3 runtime/tools/amalgamate.py --write
python3 runtime/tools/amalgamate.py --check
```

## Sanitizer gate on every runtime test

`run_sanitizers.py` compiles and runs every runtime test under AddressSanitizer,
ThreadSanitizer, and UndefinedBehaviorSanitizer with strict C11 warnings and
`-fno-sanitize-recover=all`.  It also runs the TLS interoperability script
against an ASan/TSan/UBSan server binary.  `--selftest` injects one deliberate
address, thread, and undefined-behaviour defect and requires all three
sanitizers to catch it.

The fiber runtime switches stacks explicitly; under ASan and TSan it uses the
sanitizer fiber-switch APIs so stack traces and happens-before tracking stay
valid across cooperative fiber switches.  The JavaScript runtime suites (`runtime/slime-rt-web/self_test.mjs` and
`test_app_bundle.mjs`) run under Node in CI; `test_gltf.mjs` and `test_mesh.mjs`
require the optional external `playwright-core` and `webgpu` packages and are
not C sanitizer targets.  The Objective-C AppKit menu test runs with leak detection enabled and a
narrow `runtime/contracts/lsan_appkit.supp` list for process-lifetime AppKit,
CoreFoundation, CoreGraphics and libdispatch framework caches; leaks allocated
directly by the Slime runtime are still reported.  `test_a11y_atspi.c` is a live AT-SPI screen-reader probe: on
macOS the harness compiles it under all three sanitizers and reports
`COMPILE_OK`; setting `SLIME_RUN_LIVE_A11Y=1` on a Linux desktop with AT-SPI and
a screen reader runs the live interaction.

```sh
python3 runtime/contracts/run_sanitizers.py --selftest
python3 runtime/contracts/run_sanitizers.py
python3 runtime/contracts/run_sanitizers.py --sanitizers address --list
python3 runtime/contracts/measure_fixtures.py
```

`measure_fixtures.py` builds the registered parser, compute, DSP, showcase and
policy web fixtures with `--release --opt size` and enforces the A15 raw,
gzip and zero-unassigned-byte limits.
