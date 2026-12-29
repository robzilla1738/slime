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
