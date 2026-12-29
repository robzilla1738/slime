## Independent R18 controls by alder

I chose a long condition with a visible counter, then a changed passing
ID with the same total score, a hash change on an already failing answer
and a one-byte Shop cache threshold. These choices preceded reading
the proposed changes. All local compiler and guard checks used an
ARM64 Mac and a single Cargo job. The regular debug test stack had no
`RUST_MIN_STACK` override.

On `d077135a` the editor keyword test and the short mixed expression
passed. The generated 48-term expression overflowed the test worker
stack and aborted with signal 6. At `335fd198` all three independent
cases passed. The two submitted debug cases passed too. For `&&` and
`||`, the independent tests check the value, left-to-right evaluation,
exactly one visit per reached operand, and first, middle, last and
never-taken exits. The editor test executes the actual classifier on
late keywords, a near miss, a type and a literal. The submitted edit
case compares a cold and edited database for the same file.

The guard at `d077135a` failed the exact 15% boundary for the original
98,280-byte Shop baseline. The updated guard accepts 113,022 and
rejects 113,023. At `335fd198` a zero-byte Shop cache or metadata
without any native object could pass. At `7f60da92` both are rejected.
The independent checks cover missing and nonfinite measurements, absent
current and reference Shop data and missing baselines even in a CI run
that asks for a report file.

The frozen exam control uses an isolated copy. A missing audit fails
and restoring it allows verification. Appending one space to a copied
program then fails the digest check. The scoring probes reorder IDs,
substitute one passing ID for a lost one, duplicate and omit IDs, and
alter backend status, output and timeout independently. They exercise
both the archived one-fix result and an improvement in a synthetic
repair. Skipped repairs remain unmeasured. None of those synthetic
scores count as a candidate exam run.

At `e8dcba5c` the serde edit reproduced a debug worker stack overflow.
At `9e177f6e` both editor cases, the supplied grouping case and my three
condition cases passed. The stack change extracted the path, binary,
try, field and index arms into helper methods. The regular debug
worker now handles nested serde reflection and the same edit after a
line insertion. No compiler stack size override was used.

The repeated-object test and all six large-project tests passed with
the compiler sources shared by `335fd198` and `7f60da92`. I independently
built the Shop server in release mode with a fresh cache. The debug CLI
at `d077135a` produced 85,320 bytes in eight units. The debug CLI at
`9e177f6ecc539c6473a599fcf398d5c1b7f1140d` produced 43,863 bytes in
eight units. SHA-256 of the latter CLI was
`91f21e3c5f4d20a85d4e8f347e8a8953081cca54237613c5122ee8794c1f08d8`.

The cold, warm, damaged and subsequent warm builds reused 0, 8, 7
and 8 units respectively. The damage was a trailing byte on a single
temporary slot. Its repaired bytes matched the cold cache. Accounting
counted 745 application bytes, 7,108 shared with the runtime, 4,442
shared with std.http and 31,568 shared with both. Physical size and
dependency totals agreed in all four runs. These local checks are
separate from the controlled Linux comparison.

```sh
cargo test --locked -p slime-lower --test r18_alder --test r18_short_circuit \
  -p slime-db --test r18_highlight -- --test-threads=1
cargo test --locked -p slime-cli --bin slime repeated_object_data
cargo test --locked -p slime-cli --test large_projects -- --test-threads=1
python3 -B tools/tests/test_r18.py
python3 -B docs/v0.1.0/evidence/orders/R18/review/guard.py
python3 -B docs/v0.1.0/evidence/orders/R18/review/exam.py
cargo build --locked -p slime-cli
python3 -B docs/v0.1.0/evidence/orders/R18/review/shop.py target/debug/slime
```

### Input shorthand needs a runtime value

At `90b1f917fe05ca9530b0526a44ccd6298ab4fc84` the two editor tests
and all four other condition tests passed. Unknown names, unexpected
payloads and implicit keys outside the first Input argument were
rejected with E0305. However, typing and verification accepted three
different keys and produced exactly the same unit operand for each.
I returned this candidate for repair. The event key table requires
KeyZ, Tab and Left to reach MIR as 14, 3 and 6 respectively.

```sh
cargo test --locked -p slime-lower --test r18_input_lowering
```
