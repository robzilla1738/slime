# Slime bootstrap tools

Use these tools to inspect a file or a control-flow graph without installing a Slime distribution. The [Slime package](../../packages/bootstrap_tools/src/lib.slime) owns formatting, lint rules, manifest decoding, profile selection and the natural-loop analysis. Node provides file I/O, WebAssembly loading, serialization and an in-memory cache. The existing production commands remain the reference implementations during qualification.

## Build from source

Use the checkout's pinned Rust toolchain, the LLVM 23 toolchain first on PATH, Git and Node 24 or newer. From the repository root, run

```sh
node tools/bootstrap/build.mjs
```

Cargo builds the Rust compiler from the checked-out sources and Cargo.lock. It may fetch locked dependencies into a clean cache. The compiler then builds the dependency-free Slime package offline using [its own lock](../../packages/bootstrap_tools/slime.lock). No Slime executable is needed before the Rust build. The build repeats into another output directory and compares every generated artifact, reports host build time, sizes and SHA-256 digests, checks imports and runs the executable examples. This comparison measures reproducibility of the tools under the seed. Full compiler self-hosting remains a separate A41 requirement.

## Run

```sh
node tools/bootstrap/main.mjs fmt packages/bootstrap_tools/src/lib.slime
node tools/bootstrap/main.mjs lint packages/bootstrap_tools/src/lib.slime
node tools/bootstrap/main.mjs manifest packages/bootstrap_tools/slime.toml
node tools/bootstrap/main.mjs profile packages/bootstrap_tools/slime.toml
printf '%s\n' '{"entry":0,"successors":[[1],[2,3],[1],[]]}' > target/p10-example.json
node tools/bootstrap/main.mjs cfg target/p10-example.json
```

- **fmt** writes source to standard output. It has one layout style with four-space indentation, tab expansion, punctuation and assignment spacing, trailing whitespace cleanup and a terminal newline. It retains the relative indentation needed for line-leading subtraction and logical disjunction. The nearest package determines the string interpolation rules. Input files are never modified.
- **lint** emits a JSON list of byte offsets and rule names for the same layout decisions. Exit status 1 means corrections are needed or an error occurred. Errors go to standard error.
- **manifest** prints the full tree, including quoted and dotted keys, arrays, tables, repeated tables and inline objects. Large signed integers are returned as BigInt by the JS API and as decimal strings by the JSON command.
- **profile** selects the package name, version spelling, edition, targets and declared trust. Workspace-only files yield null. Resolving dependencies, validating semantic version constraints and enforcing permissions remain responsibilities of the package manager.
- **cfg** takes an entry index and the successor list of each MIR block in block-ID order. The example above has header 1, latch 2, body [1,2], exit 1 and depth 0. A malformed entry or edge produces E_BAD_CFG. Reusing one JS tools object keeps a single immutable result across edits to statements that leave the graph unchanged.

The failure reporter uses only Node. This example checks a diagnostic without loading the current compiler or Wasm module.

```sh
printf '%s\n' '{"step":"example","message":"invalid entry"}' | node tools/bootstrap/report.mjs || test "$?" = 1
```

## Costs and effects

Every exported Slime function is marked `@no_alloc`, reads immutable inputs and writes caller-provided views. None performs I/O or calls a host service. The table accounts for scratch space allocated by the JS caller. Let N be input bytes, B output bytes, V blocks, E edges, H loop headers and L distinct lint locations.

| Slime export | Effect and return | Worst-case work | Caller buffers |
| --- | --- | --- | --- |
| `format_bytes` | Writes formatted bytes and optional pairs of rule ID and byte offset. Returns B + 1 or zero if space runs out. | O(N + B) per pass | B output bytes, N scratch bytes for interpolation, 2L words plus a terminator for lints |
| `read_manifest` | Writes typed nodes and a decoded byte pool. Returns zero or a numeric diagnostic with a source line in the header. | O(N²) for sibling scans | 11 + 9N words and N pool bytes |
| `package_profile` | Decodes the manifest and writes five words describing the package, or a diagnostic. | O(N²) | Reader buffers and five words |
| `analyze_cfg` | Computes predecessors, reachability, dominators, loop bodies, latches, exits, nesting depth and checkpoint eligibility. | O(V(V + E) + H(V² + E)) | V² words for block pairs and V words for the traversal stack |

The reader uses a flat typed tree and an explicit enclosing-value link, so nesting does not consume the call stack. The analysis recomputes reachability with each candidate dominator removed. The independent Rust pass intersects predecessor sets instead. Reverse traversal from all latches closes each natural loop at its header, ignoring unreachable predecessors.

## Verify independently

```sh
cargo test --locked -p slime-cli --test p10_bootstrap -- --nocapture
node --test tools/bootstrap/tests/contract.mjs
node tools/bootstrap/tests/million.mjs
```

The [Rust verifier](../../crates/slime-cli/tests/p10_bootstrap.rs) builds its own test artifact. It compares both formatting passes, the compiler's syntax and comments, per-file diagnostics, manifest trees and package profiles, and the [analysis result](../../crates/slime-cli/tests/p10_bootstrap/analysis.rs). Only generated arithmetic programs are executed. Source files from the repository are parsed as data. The separate timed example formats a million lines and checks the result a second time. See [P10 evidence](../../docs/v0.1.0/evidence/orders/P10/README.md) for measured results and remaining release checks.

## Diverse Double-Compiling (Z04)

`tools/bootstrap/ddc_verify.py` verifies the self-hosted compiler (`compiler/`) via 3-stage fixed-point convergence (`stage2 == stage3 == stage4`), diverse Rust seed builds (`--release` vs `--dev`), diverse host C compilers (when two or more distinct compilers are installed, including cross-compiler C11 emission checks), environment/path perturbation reproducibility, and a real self-reproducing Thompson trusting-trust negative control:

```sh
python3 tools/bootstrap/ddc_verify.py verify --slime /path/to/slime --receipt .z04_receipt.json
python3 tools/bootstrap/ddc_verify.py trojan-test --slime /path/to/slime
SLIME=/path/to/slime python3 -m unittest tools/bootstrap/tests/test_z04_ddc.py -v
```

See [Z04 evidence](../../docs/v0.1.0/evidence/orders/Z04/README.md) for measured receipts, planted-trojan verification, and remaining cross-OS/third-party host checks.
