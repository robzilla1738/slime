# D01 collection growth and ownership

The order starts at integration `95ee5e14`. The builder is `elmwood`.
A01 covers results and traps, A02 covers owners and loans, and A40 covers
operation growth and the five-million-element sort comparison.

## Before the compiler changes

The diagnostic machine ran macOS 27.3.1 on Apple silicon with Rust 1.100.1,
Homebrew LLVM 23.1.8, Node 26.15.1 and Python 3.15.3. These are diagnostic
timings under shared load. Keep the qualification run separate.

The first regression commit `81bb523f` exercises an in-place comparator
with a mutable capture, equal-key records and an independent stable-order
check. At 1,025 records the old sort made 283,201 calls against a limit
of 90,200. The separate buffered sort was missing. A collision-heavy
ordered map and set passed before any changes. CLI SHA-256 was
`73ca38d78e9932fda7ef65d8ebb522f466baccdac7956e171073305ffd235c18`.

Run at the first regression commit. Both test commands should fail there.

```sh
cargo build --locked --offline -p slime-cli --bin slime
cargo test --locked --offline -p slime-lower --test d01_collections -- --test-threads=1
target/debug/slime build tools/tests/d01_growth.slime --release --out target/d01/before
rustc -C opt-level=3 -C overflow-checks=on tools/tests/d01_rust.rs -o target/d01/rust-ref
python3 -B tools/tests/d01_growth.py target/d01/before/d01_growth target/d01/rust-ref --runs 3 --growth-only
```

| Median operation time in ms | 5k | 10k | 20k | 40k |
| --- | ---: | ---: | ---: | ---: |
| Stable sort | 1.513 | 6.012 | 24.205 | 96.420 |
| Unstable sort | 0.102 | 0.221 | 0.470 | 1.008 |
| Remove every map entry | 15.143 | 71.614 | 265.380 | 1,060.043 |
| Remove every set entry | 11.424 | 56.168 | 229.642 | 845.438 |

At `3c211cb8` the same captured comparator ran directly, but forwarding
it through another helper failed MIR verification with `E_COPY_NON_COPY`
on the mutable capture. The nested helper needs a reborrow.

```sh
cargo test --locked --offline -p slime-lower --test d01_forwarding
```

## Library changes

`3d1a3267` replaced heapsort as the primary unstable sort with pattern-defeating
quicksort. It uses a cyclic partition, removes duplicate pivots, perturbs poor
splits, recurses into the smaller side, and falls back to heapsort after a
logarithmic budget. The 8- and 16-row compare-exchange networks are checked
against all 65,792 binary inputs at `26b7f4df`. The buffered stable sort uses
one scratch vector. Transitive use in allocation-free code gives the expected
`E_ALLOC_IN_NO_ALLOC`.

`45783442` adds private block-merge helpers to the standard library. The
first occurrence of each selected key provides a tag or scratch row.
Restoring those rows before merging the prefix preserves the order of
ties. With few distinct keys the block size grows so rotations stay
bounded by a linear amount per level. Existing sort contract names and
examples remain unchanged.

## Vector range removal

At `44a2cf15` extracting the middle half repeatedly shifted the remaining
rows. `7f0174a5` reverses the affected suffix and restores its surviving
tail. Popping the reversed removed rows into the destination returns them
in their original order. This needs one destination allocation and
constant extra space. A range extending past the end still returns
only the rows present.

Run the inventory command before and after the change. It verifies every
retained and removed value at each size. Then run the ownership and lock
checks at `7f0174a5`.

```sh
cargo build --locked --offline -p slime-cli --bin slime
python3 -B tools/tests/d01_inventory.py --only Vec.drain
cargo test --locked --offline -p slime-lower --test d01_collections drain_
cargo test --locked --offline -p slime-stdlib --test stdlib_check
target/debug/slime build packages/stream_parser --offline --lib --target web --out target/d01/parser
target/debug/slime check packages/stream_parser --offline --locked
SLIME="$PWD/target/debug/slime" python3 -B tools/dist/tests/test_r10_standard_lock.py
```

| Seven-trial median in µs | 5k | 10k | 20k | 40k | Fitted exponent |
| --- | ---: | ---: | ---: | ---: | ---: |
| Before | 231 | 949 | 3,792 | 15,665 | 2.025 |
| After | 4 | 6 | 12 | 23 | 0.857 |

Early and normal returns each released three strings and both preallocated
vectors on VM, JIT, native and Wasm. The release LLVM harness counts
non-null frees before forwarding each free to the original allocator.
The tests compare string views to avoid allocating temporary strings in
the assertions. All four standard library checks passed. The regenerated
stream parser lock passed offline, and a further standard library edit
was rejected with `E0221` while leaving the lock immutable.

## Full inventory controls

At `da0136e5` the inventory checks one case per contract method for
Vec, Array, Slice, Map, MapEntry, Set, table and columns, plus all public
functions and methods in std.collections. Its 148 entries must match the
published names exactly. Each uses four sizes. Setup and output checks
are outside each timer. Indexed readers use 32,768 operations at each
size. A linear batch of constant-cost inserts is expected to take
linear time. A complete heap drain has an n log n bound. The fixed-capacity
queue and heap use 2, 4, 8 and 16 entries.

The diagnostic run fits the log-log regression of median elapsed time,
dividing out the log factor first where applicable. The allowed excess
in the fitted exponent is 0.25. The separate 1.2× Rust limit is exact.
The pre-fix run found seven misses among 148 operations. No timer was
below resolution in this run.

| Operation | Fitted exponent | Expected upper exponent after normalization |
| --- | ---: | ---: |
| Vec.sort_by | 1.917 | 1 |
| Slice.sort_by | 1.891 | 1 |
| Array.sort_by | 1.777 | 1 |
| Map.remove | 2.023 | 1 |
| Map.swap_remove | 1.999 | 1 |
| Set.remove | 1.997 | 1 |
| Set.swap_remove | 2.000 | 1 |

```sh
cargo build --locked --offline -p slime-cli --bin slime
python3 -B tools/tests/d01_inventory.py --trials 7
cargo test --locked --offline -p slime-lower --test d01_collections --test d01_forwarding --no-fail-fast
```

The reference controls exercise 800 mixed map and set operations against
an independent ordered vector, colliding integer keys, Unicode text keys,
entry reinsertion and clear. Across four engines, sorting 193 distinguishable
rows released 194 owners. Mutable iteration above and below the 25% hole
threshold released 35 strings and all three map buffers.

## Local evidence hashes

| Diagnostic record | SHA-256 |
| --- | --- |
| Original regression tests | `6a71ee33a3f012173c71658f0b581decc1addd63ebb09871772e0dd35ef7b45a` |
| Original growth trial | `2c1adbf1d4efe9bb217c6170d87038d5abcd0692984c6f2c840a2152f899887a` |
| Mutable forwarding failure | `efae80a3bb82da931dcedf009ece06b4b9b58121a68acaa193f14037d1bac40c` |
| Original drain | `e2b30d9dfc2a1fbead4ec94406226bbfd52c6ecb76ff0528245c0f6b83a63137` |
| Fixed drain | `8af55e110be7b6cb286ee007f85241080d7e840765ad5f21f4127b2035bc6057` |
| Drain return paths | `bd16cf8b781067f372e9b4913d082dc4177a24e490eeb2255724a426859c2080` |
| Standard library | `8553d28929f30af32b3ac22f0a478b33c03307f71f733daf2b59d803ea0941a7` |
| 148 pre-fix measurements | `64b92582d76731a3bcfa0073b4b48548be0515b3db71ec5064b4eea22cdfa348` |

## Inherited controls

At `26b7f4df` all eight collections tests, six R04 reborrow tests and
two T06 parity tests passed, including the sanitizer run. Strict Clippy
on the same base stopped in five inherited functions in collections,
patterns and iter. R18 owns the corrections. Repeat after integration.

```sh
cargo test --locked --offline -p slime-lower --test r04_sort_reborrows --test collections --test t06_collections_parity -- --test-threads=1
cargo clippy --locked --offline -p slime-lower --test d01_collections --test d01_forwarding --no-deps -- -D warnings
```

## Additional behavior controls

The new `patterns` workload at `d0d81c5b` checked 25,592 tagged payload
sequences, including sizes on either side of power-of-two boundaries,
few-key and many-key inputs, and reverse order. Each sorted row must
match its original key at its original index. The output must have the
same length, with strictly increasing source indices on ties. Together
those checks establish permutation and stability without a hash collision
assumption. All passed on the incumbent insertion sort.

At `c8ee4a16` the checker accepted both a named function comparator and
a function selected at runtime. The old lowering silently skipped these
calls. The named function case trapped on the unsorted input. The runtime
selection returned 2 where the oracle expected 7. The user-defined names
control passed. At `c6676887` mutable copy-value iteration over a wrapped
probe cluster passed on all four engines. It deletes the first logical
row, mixes ordinary and swap removal, and checks both continue and break.

```sh
cargo build --locked --offline -p slime-cli --bin slime
target/debug/slime build tools/tests/d01_growth.slime --release --out target/d01/payloads
target/d01/payloads/d01_growth patterns
cargo test --locked --offline -p slime-lower --test d01_collections -- comparator_ builtin_sort_helpers --test-threads=1
cargo test --locked --offline -p slime-lower --test d01_collections wrapped_cluster
```

## Index implementation

At `36cf46f1` the private `std.map` helper tests a cluster crossing the
end of the index, preserves logical order across dense payload swaps and
compacts the order once a quarter is empty. Dense owners stay in their
original typed buffers. Each hash slot uses three 32-bit words instead of
one. The first stores a bucket's dense row. The second stores a logical
position's dense row, or zero for a hole. The final word uses the lower
half for inverse positions and the upper half for cached hashes, since
the index holds at most half as many rows as slots. Each erase walks
only the affected probe cluster and locates the moved tail through its
own probe path. Worst-case hash collisions still cost linear time.
Compaction is amortized over the removals that created the holes.

The four standard library tests passed. The regenerated parser lock
passed offline, including the immutable stale-hash control.
CLI SHA-256 was
`f363ba6bf7f6f0ea5c359a420ae447d2ca0d137649ebd8538292cb2324fc8e6b`.
At `285df0c2` helper resolution passed a source identity
control for both standard symbol spellings and the missing-helper case.
These results cover the helper before its compiler call sites change.

```sh
cargo test --locked --offline -p slime-stdlib --test stdlib_check
cargo build --locked --offline -p slime-cli --bin slime
target/debug/slime build packages/stream_parser --offline --lib --target web --out target/d01/parser
target/debug/slime check packages/stream_parser --offline --locked
SLIME="$PWD/target/debug/slime" python3 -B tools/dist/tests/test_r10_standard_lock.py
cargo test --locked --offline -p slime-lower --test d01_collections standard_helpers
```

| Diagnostic record | SHA-256 |
| --- | --- |
| Payload count | `37d2670c8019185d78ed6d925a2a6ffce20595136f6ec05fabf6fdd86eb739f5` |
| Named and selected failures | `3e7fcc8eace2513b263c92a334103316e41e52283eb08a833b9026428ed13b0e` |
| Wrapped probe cluster | `278073f76adbb621e5a37ad558296260ff8786c2288d4efbdad76cb6662b635b` |
| Bundled standard library | `69f55e8faa8b3c529a3e0cfb2aaa5d3b5c396eeae954c753dc9b9d8b43759489` |

## Inventory boundary and table conformance

At `399465ab` the inventory adds 16 iterator adaptors and consumers plus
both range operations. Each lazy operation is consumed over the full
sequence or its specified filtered subset. All 18 workloads returned
their closed-form answers for a 16-element VM control. The executable
inventory now has 166 cases. The original 148-case measurements above
retain their original scope.

[The table specification](../../../../spec/02-memory-and-tables.md#4-generational-tablet--idt)
lists eight additional names absent from `contracts/v007_ops.toml`.
None can produce an executable workload on the `36cf46f1` compiler.
They remain a separate specification and conformance discrepancy.
No time, passing growth result or inventory count is assigned to them.

| Probe | Check result |
| --- | --- |
| len, remove | Accepted controls |
| capacity, with_mut, for_each_pair_id_mut | E0310, method missing |
| reserve, clear, retain_id_mut, pair_mut, stats | E0323, method unsupported |

```sh
cargo build --locked --offline -p slime-cli --bin slime
python3 -B - <<'PY'
from pathlib import Path
import subprocess
cases = {
    "len": "assert t.len() == 2usize",
    "remove": "let _ = t.remove(a); assert t.len() == 1usize",
    "capacity": "assert t.capacity() >= 2usize",
    "reserve": "t.reserve(4usize)",
    "clear": "t.clear(); assert t.is_empty()",
    "with_mut": "let _ = t.with_mut(a, |mut row| { row.x += 1 })",
    "retain_id_mut": "t.retain_id_mut(|id,mut row| row.x == 1); assert t.len() == 1usize",
    "pair_mut": "let _ = t.pair_mut(a,b,|mut r,mut s| { r.x += s.x; r.x })",
    "for_each_pair_id_mut": "t.for_each_pair_id_mut(|ia,mut r,ib,mut s| { r.x += s.x })",
    "stats": "assert t.stats().len == 2usize",
}
folder = Path("target/d01/table-spec")
folder.mkdir(parents=True, exist_ok=True)
for name, call in cases.items():
    src = folder / (name + ".slime")
    src.write_text("""@copy struct Row { x: i32 }
pub fn main() {
    let mut t = table.<Row>.with_capacity(2usize)
    let a = t.insert(Row { x: 1 })
    let b = t.insert(Row { x: 2 })
    """ + call + "\n}\n")
    result = subprocess.run(["target/debug/slime", "check", src],
                            text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    print(name, result.returncode, result.stdout.splitlines()[0])
PY
```

## Stepped, clipped and reversed drains

At `9c6f9cfd` the new range controls reproduced four failures on the
existing VM. Both stepped cases selected the wrong rows. A reversed
range overflowed during subtraction, and clipping a reversed range
yielded the wrong selection. Both contiguous controls passed. Diagnostic
SHA-256 was
`4a6d44d44da3b1ef4baf6d24219c3e52eda9302abd88f9136a128d4b5d902fe2`.

At `5a00e51a` drain determines direction from at most two positions and
walks the selection in increasing order up to the first invalid position.
This bounds traversal by the vector length even for a reversed range
starting near the maximum unsigned 32-bit integer. Unit-stride ranges
still require only the returned buffer. For a strided selection of k rows,
one ring of k target positions tracks the selected owners as retained rows
move left. Each final swap places one owner in its destination. Time
is O(n), with O(k) extra indices for the strided case.

All seven controls passed. The VM checked 1,440 range combinations
against selection before mutation and an additional long clipped range.
On VM, JIT, native and Wasm the small contiguous case released five
owners. The six-string reversed cases released eight owners and the
stepped cases nine, including the index buffer. The same four-engine
run included byte-width ordering and wrapped probe clusters with
mutable iteration and loop exits. All four bundled library tests passed.
The regenerated parser lock and immutable edit control passed.

```sh
cargo test --locked --offline -p slime-stdlib --test stdlib_check
cargo test --locked --offline -p slime-lower --test d01_collections -- drain_ draining_ scoped_sort wrapped_cluster --test-threads=1
cargo build --locked --offline -p slime-cli --bin slime
target/debug/slime build packages/stream_parser --offline --lib --target web --out target/d01/parser
target/debug/slime check packages/stream_parser --offline --locked
SLIME="$PWD/target/debug/slime" python3 -B tools/dist/tests/test_r10_standard_lock.py
```

| Record at `5a00e51a` | SHA-256 |
| --- | --- |
| Debug CLI | `4fd742d8041c966d0606012a275d454001e3edb5c1908a188588693ae8d2e762` |
| Four std checks | `1075aba5f7f96d8289058f35423f82afaac9e7c5b1aea4de3e7dad390d12d3ce` |
| Seven range and storage controls | `d2b8cb081a7da1f88d5f0f2db88c80b6ebcf0c93dee538faa8c2882c14685d33` |
| Parser rebuild | `8667ab289fa707f64fa705008bf56773f78f3a88d6bda453c552f8e9cf4e6349` |

## Archived and linked packages

At `f6ef87ff` all 62 archived projects passed their offline checks with
their intended lockfiles. The specialization test passed both web builds
of the parser. Combined log SHA-256 was
`ab90c8e78e9647b00476a0b25d629a4a78806b199f50c76e1c543508e7b3ca16`.

```sh
cargo test --jobs 1 --locked --offline -p slime-cli --test reproducible_locks --test specializations -- --test-threads=1
```

A standalone package with an explicit collections import passed checking
but trapped at the comparison with the sorted copy on line 11. The prior
equal-key control passed. This exercises the package linker's standard
symbol spelling with the named comparator that the old lowering ignored.

```sh
mkdir -p target/d01/linked/src
cat >target/d01/linked/slime.toml <<'TOML'
[package]
name = "linked_sort"
version = "0.1.0"
edition = "0.5"
TOML
cat >target/d01/linked/src/main.slime <<'SLIME'
use std.collections.{sort_unstable}
fn less(a: u32, b: u32) -> bool { a < b }
pub fn main() {
    let mut rows = [33u32, 14u32, 42u32, 17u32, 32u32]
    rows.sort_by(|a,b| a / 10u32 < b / 10u32)
    assert rows[0usize] == 14u32 && rows[1usize] == 17u32
    assert rows[2usize] == 33u32 && rows[3usize] == 32u32
    let mut mirror = rows
    sort_unstable(mut mirror)
    rows.sort_by(less)
    for i in 0usize..rows.len() { assert rows[i] == mirror[i] }
    let mut h: Map<u32,u32> = Map.new()
    for v in rows { h.insert(v,v) }
    assert h.remove(17u32) == Some(17u32) && h.len() == 4usize
    assert h.keys()[2usize] == 33u32
}
SLIME
target/debug/slime check target/d01/linked --offline
target/debug/slime run target/d01/linked
```

## Frozen compiler

The same Mac built `cdc18ee3c36aed33e01f7665327025b71faa9d04` in a
clean detached checkout using Rust 1.100.1 and LLVM 23.1.8. The release
compiler was 32,885,376 bytes, SHA-256
`0cfe8af606a147b7ae5e75696c922fbaada05bb405f715bfd7c1bbace62efe52`.
Run the command in that checkout with an isolated output directory.

```sh
CARGO_TARGET_DIR="$PWD/target/d01/cdc18ee3" cargo build --jobs 2 --locked --offline --release -p slime-cli --bin slime
wc -c target/d01/cdc18ee3/release/slime
shasum -a 256 target/d01/cdc18ee3/release/slime
```

## Quiet Mac comparison before compiler hookup

At `38743359` the new standard library unstable sort passed ten alternating
pairs with the Rust standard library's unstable sort. The median for
5,000,000 unsigned integers was **47.491 ms Slime / 44.648646 ms Rust**,
a ratio of **1.06366×**, below 1.2×. Each program generated the same
32-bit input for the pair's seed. Timers exclude construction and checking.
All full sorted-order checks and result fingerprints agreed. The first
trial ran Slime first. Every pair after that reversed the prior order.
The compiler implementation of stable sorting and indexed erase had yet
to change at this revision. Final qualification repeats both sorts.

| Seed | Slime ms | Rust ms | Ratio |
| ---: | ---: | ---: | ---: |
| 506161 | 46.875000 | 44.648417 | 1.0499 |
| 506162 | 47.335000 | 44.556875 | 1.0624 |
| 506163 | 47.755000 | 44.648875 | 1.0696 |
| 506164 | 46.730000 | 44.562000 | 1.0487 |
| 506165 | 46.478000 | 44.460875 | 1.0454 |
| 506166 | 46.726000 | 44.434792 | 1.0516 |
| 506167 | 47.647000 | 48.603166 | 0.9803 |
| 506168 | 47.720000 | 45.726458 | 1.0436 |
| 506169 | 47.989000 | 46.022542 | 1.0427 |
| 506170 | 48.123000 | 46.013458 | 1.0458 |

```sh
cargo build --locked --offline -p slime-cli --bin slime
target/debug/slime build tools/tests/d01_growth.slime --release --out target/d01/now
rustc -C opt-level=3 -C overflow-checks=on tools/tests/d01_rust.rs -o target/d01/rust-ref
python3 -B - <<'PY'
from pathlib import Path
import hashlib, runpy
runner=runpy.run_path('tools/tests/d01_growth.py')
slime=Path('target/d01/now/d01_growth')
rust=Path('target/d01/rust-ref')
for binary in (slime, rust):
    print(binary, hashlib.sha256(binary.read_bytes()).hexdigest())
medians=runner['compare'](slime,rust,"unstable",runner["N"],10)
print(medians,medians['slime']/medians['rust'])
assert medians["slime"]*5 <= medians["rust"]*6
PY
python3 -B tools/tests/d01_inventory.py --trials 10 --out target/d01/quiet-baseline
```

The 166 operations and three drain variants exposed the original seven
growth defects. Fitted powers after normalization for stable sorting were
1.842 for Vec, 1.828 for Slice and 1.847 for Array. The powers for
ordered and swap removal were 2.006 and 1.976 on Map, 1.993 and 1.983 on
Set. All 18 range and iterator cases passed.

| Drain shape | 5k ns | 10k ns | 20k ns | 40k ns | Batch repeats | Fitted power |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Contiguous | 11,000 | 18,000 | 37,000 | 74,500 | 1 | 0.932 |
| Stepped | 67,500 | 127,500 | 259,000 | 584,000 | 3 | 1.036 |
| Reversed | 11,000 | 21,000 | 43,000 | 85,500 | 3 | 0.991 |
| Descending step | 61,000 | 120,000 | 249,500 | 573,500 | 3 | 1.075 |

Three further measurements required a harness correction. The small
Array.copy_from batch reported 500 ns at the first size and a fitted
power of 1.292. One size each of columns.into_table and columns.set
reported zero. In focused checks columns.try_push also varied between
1.247 and 1.306 when only the last row was read. At `01fde8ad` the test
checks all affected rows outside the timer and increases the short
batches to 512 repeats. Sizes, trial count, growth formulas and tolerance
are unchanged. The eight affected cases all passed with ten trials
and fitted powers between −0.061 and 1.031. The full inventory will use
these checks for every run.

```sh
python3 -B tools/tests/d01_inventory.py --trials 10 --out target/d01/quiet-resolution-final --only Array.copy_from Slice.copy_from columns.into_table table.into_columns columns.set columns.push columns.try_push table.try_insert
```

## Ordered index model

At `aaef1c01` the private erase helper matched a dense vector after every
one of 150,000 insertions, updates, misses and removals. One distribution
sends all keys to bucket 126 of 128, the next uses seven overlapping
clusters, and the last disperses the keys. The test checks every live
bucket path, cached hash, logical order and inverse, and the 25% threshold.
The 63-key limit isolates deletion from growth. Separate end-to-end tests
include growth.

```sh
python3 -B tools/tests/d01_index.py
```

| Record | SHA-256 |
| --- | --- |
| Slime native benchmark | `f15c2a93fb0c7fc695a104d658fbc93dbf8f5afcccb95ae136d6d1f57a81275d` |
| Rust native benchmark | `1d3069d6af095c70c4e9c47db086e560726a4ccf26a81d84b5bb8b2946dcac0e` |
| Ten unstable pairs | `a5b31681369457290f0f1896abf0330b2cffff977eaee6933776e9e73782ff51` |
| Original inventory | `8db5e10ec842d7177d781c444c44591aec4d79c039645266d3ee9b4df8d144c5` |
| Initial precision probe | `622036b1f12ac2a1b712568d033dc07ab29d99b4e6480234249b9dc234349365` |
| Revised eight cases | `80641dbe241e58fc937c7f25bd15696de78bb2bc14759a71145b270a9e6b5841` |
| Index control | `30e62eecd9d4a62ff621bbd2c83e0c36190f729c5d90c6ebc0f129835777199e` |

## Compiler hookup

Source `a97f8405ac7b749519b488f942917d6592d2f84f` includes integration
`12132d7a`. The predicates for this qualification are unchanged from the
pre-compiler checks above.

* `1d12ec5b` reborrows a mutable callback capture for each nested helper
  call. Both the immediate and forwarded versions of the captured
  two-row operation now produce 4213. The pre-change verifier rejected
  the forwarded version with `E_COPY_NON_COPY`.
* `2b5464a1` passes a scoped comparison and exchange operation into the
  standard stable block merge. Copy rows use width-aware assignments,
  non-Copy rows swap in place, and comparisons borrow the two owners.
  Named and runtime-selected comparisons now run. The linked-package
  sample completed all assertions, including the former line 11 failure.
* The direct integer path requires a single primitive less-than expression
  on its two resolved argument IDs in order. For signed and unsigned
  32- and 64-bit integers, ties then have identical bits. Reordering the
  values directly cannot reorder distinct payloads or omit effects.
  The signed negative-value control at `52e9130e` checks descending
  order, self-comparison, and a visible increment. The inventory uses
  descending order to exercise the general stable merge on every receiver.
* `a97f8405` wires the ordered index into insertion, lookup, deferred entry
  operations, removal and iteration. Only expansion rehashes the index,
  using the stored hashes. Physical removal swaps in the dense tail.
  A hole skips the writeback step of a mutable traversal. Three 32-bit
  words per slot add eight bytes per reserved bucket. Payload buffer
  counts and owner releases are unchanged.

The D01 tests cover 800 deterministic mixed mutations against a vector
oracle, collision clusters, delayed entries, text keys, allocation-free
sorting, named and selected callbacks, packed bytes, captures and early
returns. All 20 passed. Both T06 parity cases passed, including native
sanitizers. The four-engine fixtures compare actual releases for
non-Copy rows. The native benchmark additionally verifies 65,792 binary
network patterns and 25,592 distinct test inputs with tagged payloads.

```sh
cargo test --locked --offline -p slime-lower --test d01_collections --test t06_collections_parity -- --test-threads=1
cargo test --locked --offline -p slime-lower --test d01_forwarding --test collections --test lists_maps_closures --test r04_disjoint_collections --test r04_sort_reborrows --test scoped_collections --test t06_repo_bench --test t10_dyn_closures_shared_parity --no-fail-fast -- --test-threads=1
cargo clippy --locked --offline -p slime-lower --test d01_collections --test d01_forwarding -p slime-hir -- -D warnings
```

## D01 qualification

At `a97f8405ac7b749519b488f942917d6592d2f84f` both five-million-item
comparisons passed. All 166 executable operations and three additional
drain shapes matched their growth bounds over four distinct sizes.
Each size has ten trials. The prior table specification discrepancy
remains recorded separately above. No performance allowance was changed.

On the same Mac as the initial measurements, the coordinated quiet
window for measurements was 17:06:05–17:06:23 UTC on 2026-12-29. The
programs alternate first place for ten paired seeds from 506161 through
506170. Each pair uses identical 32-bit input. All output fingerprints
agreed. These timings exclude initialization and verification.

| Five million u32 values | Slime median ms | Rust median ms | Slime / Rust | Limit |
| --- | ---: | ---: | ---: | ---: |
| Stable sort | 47.0540 | 64.9435205 | 0.72454× | 1.2× |
| Unstable sort | 47.2695 | 45.585854 | 1.03693× | 1.2× |

| Median µs | 5k | 10k | 20k | 40k | Fitted power |
| --- | ---: | ---: | ---: | ---: | ---: |
| Stable integer sort | 30.5 | 66 | 138 | 285 | 0.969 |
| Unstable integer sort | 32 | 65.5 | 135.5 | 286.5 | 0.949 |
| Remove all map entries | 65 | 136.5 | 279 | 585 | 1.054 |
| Remove all set entries | 69.5 | 139.5 | 284.5 | 576.5 | 1.018 |

The inventory independently measures `sort_by` with a descending comparator.
The fitted powers after accounting for log n were 0.939 for Vec, 0.858 for
Slice and 0.807 for Array. Ordered and swap removal powers were 0.990
and 1.006 for Map, 1.020 and 1.023 for Set. The four drain powers ranged
from 0.953 to 1.066. The original seven quadratic defects all pass.

[Raw pairs, outputs and executable hashes](sort-pairs.jsonl) include
the four-size controls and the Rust comparisons. [Full inventory](growth.jsonl)
records the curve, sizes, repeat count, ten timings, outputs, fit, CLI
and per-group executable hashes. Paths are relative to the checkout.
The native benchmarks are release builds produced by a development CLI
with debug information and incremental compilation disabled.

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --offline -p slime-cli --bin slime
target/debug/slime build tools/tests/d01_growth.slime --release --out target/d01/now
rustc -C opt-level=3 -C overflow-checks=on tools/tests/d01_rust.rs -o target/d01/rust-ref
python3 -B tools/tests/d01_growth.py target/d01/now/d01_growth target/d01/rust-ref --runs 10
python3 -B tools/tests/d01_inventory.py --trials 10 --out target/d01/final-inv
```

## Tagged records and scratch storage

At `a43787f3`, ten alternating pairs used 100,000 tagged records,
4,093 possible keys and seeds 506161 through 506170. Both algorithms
preserved each original key and the input order of all equal-key tags.
The in-place comparator median was 8.669 ms. The explicit buffered
version used a vector with capacity for 100,000 tagged records and
took 4.731 ms. This measures a case where tags are observable, separate
from the integer fast path. The buffered API accepts Copy elements and
allocates, so placing it under an allocation-free caller is rejected.

| Seed | In-place µs | Buffered µs |
| ---: | ---: | ---: |
| 506161 | 12875 | 6306 |
| 506162 | 10027 | 5851 |
| 506163 | 9490 | 4934 |
| 506164 | 8847 | 4951 |
| 506165 | 8587 | 4611 |
| 506166 | 8537 | 4537 |
| 506167 | 8694 | 4737 |
| 506168 | 8644 | 4725 |
| 506169 | 8595 | 4576 |
| 506170 | 8467 | 4479 |

```sh
target/debug/slime build docs/v0.1.0/evidence/orders/D01/buffered.slime --release --out target/d01/buffered
python3 -B - <<'PY'
import hashlib
from pathlib import Path
import statistics
import subprocess
exe = Path('target/d01/buffered/buffered')
print(hashlib.sha256(exe.read_bytes()).hexdigest())
modes = ['inplace', 'buffered']
samples = {name: [] for name in modes}
for i in range(10):
    for name in modes[:: -1 if i % 2 else 1]:
        samples[name].append(int(subprocess.check_output([exe, name, str(506161+i)])))
print(samples)
print([statistics.median(samples[mode]) for mode in modes])
PY
```

## Standalone standard modules

The integrated standard library run at `a97f8405` failed at
`std/collections.slime` on Set.remove. The isolated lowering path
returned before implicit method dependencies were loaded. At
`7e96b187` a separate minimal program reproduced `E0323` for both
sort and deletion. The first repair at `9dced126` restored the bundled
test. The self-use case at `695786d0` then reported `E0316` because
the current embedded map module loaded a second copy of its own impl.
At `67bfebad` the source identity guard and local helper resolution
cleared that case without exposing user-defined lookalikes.

`2f63c9a2e61e39cb5a0b4c4ae99e0babc2b15a40` takes the list of intrinsic
dependencies from the contract. Only entries marked `std_helper`
require private free functions while lowering isolated standard modules.
Ordinary inherent methods remain local in that mode. The generated
registry distinguishes Map.keys from removal. Method names are scanned
before receiver types are known, so Vec.remove in the undo stack at
`std/ui.slime:866` also loads the map helper module. The transitive test
verifies that discovery and all 31 bundled modules execute their tests.

```sh
cargo test --locked --offline -p slime-stdlib --test stdlib_check execute_all_bundled_tests
cargo test --locked --offline -p slime-lower --test d01_collections isolated_standard
cargo test --locked --offline -p slime-lower --test d01_collections embedded_map
cargo test --locked --offline -p slime-lower --test d01_collections helper_dependencies
```

A reviewer then reproduced the self-load with an ordinary source map
file ID. The cross-ID control at `8fd35bdd` reports `E0316` with
`FileId(0)` even though its reserved-ID counterpart passes. At
`ddb3f559ef02b96b068771997bf8d7290e1fef0c` the Rust entry points
`lower_std_module` and `lower_std_module_for_target` require the
embedded module name after the module ID. HIR retains this explicit
identity independently of diagnostic file IDs. Both controls execute
the map helper exactly once. The standard-library tests use the actual
module names supplied by their embedded registry.

The final CLI SHA-256 is
`97de2ccb33f5ba680cc616f370abbee2aed53739337e3c693bea32f9f520be01`.
All 19 Slime benchmark executables rebuilt byte for byte with this CLI.
Use the generated sources from the inventory command at their original
relative paths. Diagnostic text in native files embeds source paths, so
a different input directory changes hashes.

```sh
target/debug/slime build tools/tests/d01_growth.slime --release --out target/d01/fixed
set -e
target/debug/slime build docs/v0.1.0/evidence/orders/D01/buffered.slime --release --out target/d01/verify-buffered >target/d01/verify-buffered.log
python3 -B - <<'PY'
from pathlib import Path
import hashlib,json,runpy,subprocess
inventory=runpy.run_path('tools/tests/d01_inventory.py')
cases = list(inventory['cases']()) + list(inventory['drain_variants']())
records=Path('docs/v0.1.0/evidence/orders/D01/growth.jsonl')
hashes={r["binary"]:r["sha256"] for r in map(json.loads,records.read_text().splitlines()) if "binary" in r}
def verify(path, expected):
    observed=hashlib.sha256(Path(path).read_bytes()).hexdigest()
    print(path,observed,flush=True)
    assert observed==expected,(path,expected,observed)
verify('target/d01/fixed/d01_growth','b29acbe219a30cbe932c75556b7e5850f410c506370abee1959f68b150139e0f')
verify('target/d01/verify-buffered/buffered','c19a5f80b268994ecf8b28cc960fd5c80c20516ced4465f6aff6fa5a1087ce42')
for i in range(0,len(cases),10):
    source=Path(f'target/d01/final-inv/{i}/growth.slime')
    out=Path(f'target/d01/rebuild/{i}')
    subprocess.run(['target/debug/slime','build',source,'--release','--out',out],check=True,stdout=subprocess.DEVNULL)
    exe=out/'growth'
    verify(exe,hashes[f'target/d01/final-inv/{i}/growth'])
PY
```

## Integrated controls

All 61 lower controls passed at `2f63c9a2` before the source ID review.
At `ddb3f559` both edition checks, all four standard library checks, the
62-project offline archive sweep and specialization test passed. The
linked package completed with zero errors and the parser passed offline
with an unchanged lock. Its existing manifest still warns about falling
back to edition 0.4. The independent stale-lock test rejected a changed
library. Workspace Clippy passed with warnings denied across all targets.

```sh
cargo test --locked --offline -p slime-stdlib --test stdlib_check --test module_editions
cargo test --locked --offline -p slime-cli --test reproducible_locks --test specializations -- --test-threads=1
target/debug/slime build packages/stream_parser --offline --lib --target web --out target/d01/parser
target/debug/slime check packages/stream_parser --offline --locked
SLIME="$PWD/target/debug/slime" python3 -B tools/dist/tests/test_r10_standard_lock.py
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
```

## Hosted Linux and independent review

[PR 47](https://github.com/robzilla1738/slime/pull/47) ran the
[strict Linux comparison](https://github.com/robzilla1738/slime/actions/runs/52572471604/job/162667883792)
on source `924c8597791e06445f58d715e066c659a9c3ccf1`, the evidence-only
child of `ddb3f559`. The pinned x86-64 Ubuntu runner reported AMD EPYC
9V74, Rust 1.100.1 and Clang 23.1.8. Both release compilers were built
on that runner. The comparison alternated ten pairs without networking.

**D01 met its A40 targets. The R18 job remained red on two inherited
frozen check timings.** These are the same two checks as in
[R18](../R18/README.md). No limits changed. The paired verdict and
frozen timing verdict remain separate. The same-runner audit uses the
workflow's pinned `8a355dd6a4b15ddf00e624c189879a71a59dd175` checkout.
The fixed reference comes from `tools/ci_perf_baseline.json`.

| Median check ms | Frozen | Same-runner audit | D01 | Frozen result at +2% |
| --- | ---: | ---: | ---: | --- |
| Hello | 3.58 | 1.675 | 1.525 | pass |
| Dispatch | 15.34 | 23.13 | 20.645 | fail, +34.6% |
| Shop | 21.01 | 46.105 | 31.85 | fail, +51.6% |
| Order service | 178.07 | 44.815 | 41.125 | pass |

| Program | Frozen build ms | Paired audit ms | D01 build ms | Frozen bytes | D01 bytes | Frozen cache B | D01 cache B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Hello | 138.39 | 113.69 | 109.365 | 14,568 | 4,816 | 0 | 0 |
| Dispatch | 1,513.47 | 1,557.225 | 1,323.37 | 394,776 | 377,464 | 65,760 | 35,594 |
| Shop | 1,620.08 | 1,696.615 | 1,421.07 | 411,168 | 414,872 | 98,280 | 55,198 |
| Order service | 12,157.56 | 4,542.275 | 4,008.595 | 792,432 | 547,728 | 502,008 | 188,196 |

All four application and cache sizes matched the R18 candidate exactly.
The D01 compiler was 34,723,016 bytes against the frozen 40,722,312
and paired audit 43,216,408. All size and cache limits passed.
Ownership scaling ranged from 4.270049× to 4.501225× against 5×.
[All ten pairs](hosted-924c8597.jsonl) retain the cache ledgers, raw
values, CLI hashes and both verdicts in measured order.

| Release compiler | SHA-256 |
| --- | --- |
| Audit | `80d42e779bfe3bc182348e50be1ea68cb0628352c24c9da8258dcb5e728742f3` |
| D01 | `65d05414b13c8efecea4bea63156bbba4e9a21cdc5708b5a54d626bc21ee1285` |

Follow the two checkout and build steps in the
[fixed workflow](https://github.com/robzilla1738/slime/blob/924c8597791e06445f58d715e066c659a9c3ccf1/.github/workflows/r18-performance.yml).
Run the comparison inside the same offline qualification container.

```sh
git rev-parse HEAD
git -C target/audit rev-parse HEAD
sha256sum target/audit/target/release/slime target/release/slime
python3 -B docs/v0.1.0/evidence/orders/R18/pairs.py target/audit
```

At `ddb3f559`, all **61** targeted lower tests passed again with
zero skips. The independent repeated-capture case passed on VM and JIT
at reviewer commit `bd599e03`. The second reviewer passed 400 mixed
Map/Set steps on VM, JIT, native and Wasm plus the regular source ID
case at `7644e3c1`. The latter reproduced `E0316` before the explicit
module identity fix. The reviewer files belong to their own branches.
The separate [Linux full CI run](https://github.com/robzilla1738/slime/actions/runs/52572471653/job/162667885766)
was still running at this evidence update.

```sh
cargo test --locked --offline -p slime-lower --test d01_collections --test d01_forwarding --test collections --test lists_maps_closures --test r04_disjoint_collections --test r04_sort_reborrows --test scoped_collections --test t06_collections_parity --test t06_repo_bench --test t10_dyn_closures_shared_parity --no-fail-fast -- --test-threads=1
bash tools/ci.sh
```
