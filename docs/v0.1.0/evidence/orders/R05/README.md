# R05 – Temporary text

## Scope and lifetime rules

An owning compiler temporary gets a cleanup point at the end of the
source statement. The verifier walks those points in reverse creation
order. Moved and uninitialized values need no destruction. An explicit
binding, including `let _ = value`, has ordinary lexical cleanup.

If a live value can still reference a temporary through a descriptor,
aggregate, collection or call, the temporary stays in the ordinary
ownership plan. A return or trap runs that plan. This is conservative.
For example, after a view outlives its statement, backing storage can
survive to function exit even when the final view read was earlier.
Conditional temporary buffers have an initially empty stack slot.
Only the selected branch puts an owner into that slot. This lets views
cross a join without the predecessor destroying their backing bytes.

A direct index into a temporary view and a UTF-8 range failure branch
through a MIR trap with cleanup. The final MIR contains ordinary drops,
so each backend executes the same decisions. Projecting a string
descriptor preserves the packed byte width of its own data.

## Inherited failure and controls

On ARM64 macOS with Rust 1.100.1 and clang 23.1.8, commit
`e4711c8b58d785978c09c8bfd8d84009862e78ef` added the three cases below.
The initial native probes ran via `rustc --edition=2021 --test` with
release dependencies from `056f2164`, then from `2768dbca`.
Both yielded the same results. The named form passed. The inline
print produced `tte` and the inline split copy exited 110 (alignment
trap 10). The CLI at `056f2164` printed `two` twice on the VM and JIT,
but printed `tte` then reported an alignment trap on native.

The emitted native IR for these two cases indexed a table of descriptors,
then read the text using a 4-byte stride. It called
`__slime_print_u32_bytes` for a packed byte string, and
`__slime_chk_slice_4_4` to validate the split view. The IR freed the
containers after the uses. A descriptor's width must come from the
projected expression, independently of the width of the containing
table. Preserving that width in `materialize_place` repaired only the
copy. The direct print went through `freeze_call_operand`, which made
another descriptor without its width. Routing the string view through
the same materialization path repaired both.

At `92cfaa395137e55fce4bd4430e0b276e8d5b53e7`, I rebuilt slime-lower
with those latter dependencies and reran all three probes. They passed
in 0.35 seconds with native LLVM at O3. To replay on a clean checkout,
run the same command on each revision.

```sh
cargo test --locked -p slime-lower --test r05_temporary_text
```

| Initial native probe log | SHA-256 |
|---|---|
| Before, 056f2164 | 87cecf0aa9d74759bc2bb53f7612fde12d9f65739edb60d2184739fa1548fc5a |
| Before, 2768dbca | 809080de882ad7e8e66ce278169d9ca43e20cddd5bced59ad14ddef5d19c50a8 |
| Width only | 4e3d5726a280642920b2a4243e60f6803335d535cc2bff76ba0a7aef1b7c436f |
| Width and direct print | f0d68a5fd5e5c6d98bc4e621cce282c8f4e78921076428c5864741de1b51bb9b |

## Lifetime regressions and repairs

| Revision | Observation | Repair |
|---|---|---|
| `9cffcbc6` | A branch-local `String.from(" xyz ").trim()` failed with an uninitialized VM read, stale JIT storage and native ASan use-after-free. Wasm returned the expected bytes. | `d5b171a5` retained the selected backing owner. |
| `f42a39d6` | Unconditional statement cleanup broke a saved slice. The direct statement test passed. | `1503b587` follows storage dependencies during the existing backward liveness walk. |
| `2f2a80cf` | The checker rejected rebinding a slice before iterating it. | `c64002f7` limits the loop item binding to its actual lifetime. Mutating the live owner still reports E0404 and E0409. |
| `1503b587` | One of 17 further test targets failed. The existing failed-map-unwrap regression recorded a release before trap cleanup. | `939976b1` retains the anonymous result binding. The original drop order and start index pass unchanged. |
| `d3bee36e` | Full verification on JIT entry diagnosed E_ALIAS_CONFLICT twice in the reviewer's copied conditional case. Structural verification alone missed both. | `d60ad255` uses the same conditional owner storage for the temporary vector. Full JIT verification and 12 repeated calls pass. |
| `6fecad7c` | Saving a trimmed split element in edition 0.5 incorrectly reported E0409. | `ec2d46aa` distinguishes a view descriptor from an owning row. Returning the view from the function still fails with E0409. |
| `cf89b1b1` | Native allocation counters reported two outstanding on a missing line and one at a UTF-8 continuation-byte endpoint. | `2f338cf7` makes these traps explicit before indexed access. Both exit 103 with zero outstanding allocations. |
| `5112d7a5` | A ByteSpan beyond the end of a temporary's byte view left one allocation at the trap. | `1a484f50` also checks byte-view ranges before access, without restricting byte offsets to codepoint boundaries. |

## Matrix

The generated source covers `as_str`, all three trim methods, `split`,
`lines`, `split_once`, `bytes`, `as_bytes`, string ranges and `slice` with
StrSpan, StrSpan64 and ByteSpan. A chained split then trim adds a
fourteenth expression. Each is tested in a call, a saved local with
another allocation, both sides of a branch, both match arms, a tuple,
a loop, an early return and a tail expression. Unicode and empty fields
are part of the expected values. Named collections, a copied line and
direct iteration supply controls. The test inspects the drop between
two consecutive print calls.

The VM, full-verification JIT with memory checks, LLVM native and
Wasm32 via Node execute the same matrix. The native harness marks
the generated LLVM functions for ASan, compiles with Clang at O1 with
address and undefined-behavior sanitizers and counts Slime allocations.
It executes three full passes, checks the count after each and uses
separate processes for expected panic and bounds exits. It requires
exact stderr. An extra native O3 test compares literal output bytes.
The allocation count covers generated Slime code. System libraries
are outside that count.

## Reproduction and costs

The integration base is `0c2c873e`. Use an ARM64 macOS host with Rust
1.100.1, Homebrew Clang 23.1.8 and LLD on PATH and Node 26.15.1. I used
one Cargo build job. Test durations below sum the Cargo test reports
and exclude build time. They reflect shared-machine activity.

At `2f338cf7a4778482e94d360275f1d75822472782`, 100 tests passed in
24 targets in 171.62 s. The compiler already included the explicit
string traps. I then added four span and byte conversions at
`abe6e769`, 7/7 matrix tests in 38.44 s. The later byte bounds check is
covered separately below.

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lower \
  --test aggregate_drop --test borrow_cleanup --test slice_views \
  --test generic_slices --test control_patterns --test scoped_collections \
  --test native_slice_abi --test value_ergonomics --test apps_and_examples_lower \
  --test incremental_mir --test lists_maps_closures --test t06_repo_bench \
  --test trap_diagnostics --test collections --test linear_tx --test r05_matrix \
  --test r05_temporary_text --test t08_text_fmt_parity --test r04_sort_reborrows \
  --test r04_generated --test r04_disjoint_collections --test t06_collections_parity \
  --test t05_views_parity --test t07_zero_copy_parity --no-fail-fast -- --test-threads=1
```

The final implementation revision is `1a484f50c21268a9031a175c23236b862f3771bd`.

```sh
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-check -p slime-mir \
  --no-fail-fast -- --test-threads=1
SLIME_ENFORCE_TIMING=0 cargo test --locked -p slime-lower \
  --test r05_matrix --test r05_temporary_text --test slice_views \
  --test generic_slices --test t07_zero_copy_parity --test t08_text_fmt_parity \
  --test trap_diagnostics --no-fail-fast -- --test-threads=1
```

The final checks passed 179/179 checker and MIR tests in 3.25 s and
31/31 lowerer tests in 80.86 s. The matrix took 53.45 s. There were
zero output differences, sanitizer reports or outstanding allocations
on all three normal runs and all four deliberate failures. The native
harness exits 105 on panic, 103 on each bounds trap and 0 on success.
The 4× ownership scaling test also passed. This run used the shared
host and leaves dedicated capacity measurements to R18.

| Local log or test artifact | SHA-256 |
|---|---|
| Native use-after-free control | `fc59597264ad09c94afd2ab8cc27b15708afe2c27f76556eabdadecc2739a399` |
| Full JIT re-verification control | `9eb8d58265fed4f51236a367f83339f8eae25b890b4031e1a85b09d2a94d7149` |
| Index trap control | `7b5dfe1d2837dac37ad8f65e3adaf9035a09da09737b4b9b2daac216decd60f5` |
| ByteSpan trap control | `c921d91a3ffdbdcbbc97a3a05aae50c25e66296452d6ae69794d47c7574eb588` |
| 24 lowerer targets | `610b8bb7672826520f058122158fbcedb292a7fbaf8e6ff38c9b4b2034eb479a` |
| Final checker and MIR | `6f324e7c2a562351a10a47b2b6b49348c690cb1085e5e92d2aea09a7eb07c7f1` |
| Final lowerer | `bb173d80b0a2b7567748470c671eff0b085233c38b1ca387a9e7f400b84c8914` |
| Native sanitizer harness, 175,464 bytes | `4ffeb75615ebe685070363909278a8145e8b88796a9105c967a3d5218348c0ae` |
| Wasm matrix, 186,551 bytes | `9004fc6ecee4fb6992ddddd3ff8dfd6493810068a14369b05bfe6487aaa8aa01` |

The new Rust files pass rustfmt. Strict all-target Clippy for
slime-check, slime-mir and slime-lower still reports four existing
`too_many_arguments` findings in collections.rs and patterns.rs and
one `wrong_self_convention` in iter.rs. All three files are unchanged.
Clippy for the two added test targets passed with those two lints
allowed on the command line.

R05 supplies focused evidence for A01, A02, A04 and A17. Conditional
storage and explicit error paths can increase generated code size.
There is no claim here about whole-kit growth, qualification on
another host, unrelated service budgets or the full release gates.

## Independent review by cypress

I did not author the implementation. Before reading the matrix I combined Unicode, a trimmed split field retained across another allocation, conditional empty and nonempty fields from different owners, twelve alternating calls, and appending the first field to the second. I tested a borrowed first field and an immediately copied one. On 1503b587 the first form was rejected with E0409 and the second failed only in JIT verification. Both passed on 2f338cf7. Each printed the pair of lines `β:λé` and `:λé` six times, byte for byte, on VM, JIT and native. The author added these regressions. My additional check on the final tree requires E0404 if the original string grows before the last consumer and accepts the same growth after that consumer.

On macOS arm64, Rust 1.100.1, LLVM 23.1.8 and Node 24.24.0 I ran the following commands in an independent checkout.

```sh
cargo test --locked -p slime-lower --test r05_matrix --test r05_temporary_text -- --test-threads=1
cargo test --locked -p slime-lower --test r05_temporary_text
```

All 13 tests passed at implementation 1a484f50, including Wasm and instrumented native checks. The submitted evidence child bf668e56 and extra control passed 7/7 in the second command. The integration gate will repeat both suites together. SHA-256 of the initial matrix log is 3f795ed424533719524fa701c4e42bcf734db0db4ef191afcd9e229515cae1e1. The added control log is 94756f39847220b5d5f3b0ebeb1facfd02119f0c18a023c4e700d0c39930f0d1. The independent six-run output digest is 723494a14ccfd303640752d1dcca3dc277ba378136c065dd42802b417d9a7e44.
