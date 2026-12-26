# ARM64 retain checks

Run the mixed-field regression from the repository root on Apple silicon with a built Slime compiler, Node.js and Clang.

```fish
node bench/v06/retire/mixed-retain.mjs target/release/slime
```

The macOS ARM64 job in [CI](../../../.github/workflows/ci.yml) runs this command alongside the [W2 handle](prefix.c) and [column mask](column-masks.c) checks. The driver builds [a Slime C library](mixed_retain.slime) targeting Apple M1 and links [a scalar C reference](mixed-retain.c) against it. It checks the emitted LLVM IR for even and odd SIMD shuffles of 32-bit fields and 64-bit tickets, the general column mask scan and the two table predicate scans.

Each case filters the same input in `columns<Sample>` and `table<Sample>` three times. The callback updates two fields using the old score, then compares the new values. Some comparisons include NaN. The reference checks both dense sequences field by field before and after each pass. It also checks every issued handle after compaction and after refilling the vacant slots, when an old handle could incorrectly resolve to a new row.

The 11,388 cases combine 78 patterns with lengths 0–131, 2,045–2,051 and 4,093–4,099. Alternating patterns exercise each phase at the start, after one hole and across phase changes. A 63-row tail can have the same survivor bits as a full even chunk. Only the full chunk is safe for a four-row load in the final batch.

The JSON output records input and archive hashes, comparison counts and mask coverage. `evenChunks` and `oddChunks` count full alternating chunks in the scalar reference. `shortEven` counts matching 63-row tails. These are input coverage counts. The driver does not time the code or count executed instructions.
