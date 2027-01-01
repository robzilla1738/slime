# W03 read-only slices as fork inputs

Before e162279e, test 240322f9 returned the correct answers through the
serial loop but created zero of the two required disjoint worker maps.
Immutable slices of plain elements now borrow the parent storage until
the scoped worker join. The restrictions on the world and result remain.

The additional packed input at 9f4b98a6 exposed a separate accounting
defect. VM and JIT both reported three vector allocations with just one
release on a first push and two reserves. At 6dbbb743 each successful
replacement of a nonempty backing store records its release, without
dropping the owner. Both now report three allocations, three frees and
one drop. The zero-capacity control still records no release.

Darwin 27.3 arm64, Rust 1.100.1, LLVM 23 and Node 26.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --offline --locked -p slime-lower --test fork_borrow --test fork_packed --test forks_parallel --test s07_par_disjoint_writes --test empty_collection_accounting --test replaced_storage -p slime-check --test fork_isolation
cargo clippy --offline --locked -p slime-vm -p slime-cranelift -p slime-lower --lib --no-deps -- -D warnings
find target/debug -name 'libslime_lower-*.rlib' -exec stat -f %z {} \;
```

All 15 checks passed, including VM, verified JIT, native and Wasm
execution of borrowed rates and packed byte weights. Input checks took
3.46 and 2.81 seconds. Strict Clippy passed. Development lowering archive
23,272,944 bytes. Writable, nested or owning captures, general columnar
and GPU execution and speed qualification remain open.
