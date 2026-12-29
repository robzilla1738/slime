# H03 conformance and controls, 2026-12-29

These runs use the compiler source from `e1e96348445338cbaf570bd6ea868d6d91a5d853`,
merged at `3a3649fe959e4cf8276c31526e8559716c2d322c`. H03 changes
the independent semantics and harness only. The locked release CLI was
33,131,840 B with SHA-256
`7e4d82bf67018d1c963d938bbfb2173dbbe7324da7456f105b55f6ca01c3aa3c`.
Build time was 203 s. The machine ran Darwin 27.3.0 arm64 with Rust
1.100.1, Cargo 1.100.1, LLVM/Clang/LLD 23.1.8, Python 3.15.3, Node
v26.15.1 and Lean 4.33.1 (`819816b2e0a3bf405af45ae5c7af2491d8f5bee6`).
The Lean distribution stayed in the ignored build area. Its Darwin arm64
archive SHA-256 was
`88c45aad985b5d2a8d925fe10bd1296bd35f66f408480ab182d3facccd065a9d`.
Durations reflect shared host load. They are costs of this run and do not
qualify any performance gate.

## Corrections

| Reproduction | Observed before | Correction and result |
| --- | --- | --- |
| `4ae09219` following review return `eba7c4f5` | Direct owner reads could pass under an active exclusive view. An explicit unsupported Fs declaration could escape the Core checker. | `b96b0fcb` rejects both. The new run rechecked these fixtures, including owner reads after the last mutable-view use. |
| `d4ba5a44` | A public caller of a private relay lost a declared Clock effect when the ultimate helper returned a constant. The empty probe declaration was also lost. | `5ffd4628` propagates declared effects, checks the real entry body behind a provider boundary and states the declaration lemma in Lean. The two failures now report C0301 and C0302 respectively and Slime reports E0315. The explicit Clock control returns 10. |
| `8ae47797` | Pushing the owner's first element back into it gave Core 9 and Slime E0404. | `6d05f1a4` evaluates the argument once before borrowing the receiver. All four engines return 9. |
| `2976af35`, `5659e8d8` | A malformed or shortened table could report complete. | `b6f3ab92`, `e95b225e` check every backend cell, the full roster and reviewed source identities. |
| `8e7c4cd4` | An existing Lean object could suppress compilation after a source change. | `f3144d85` recompiles both modules. The replay also started from an empty work directory. |
| `717586d6` | The old digest gave 982670949 for both [0, 7, -1] and [0, 7, 2147483647]. | `f74a97c6` compares every result bit. The correct control returns 0 and the wrong control returns -2147483648 on all four engines. |
| `844e7c28` | No aggregate validation of distinct seed ranges and build identities. | `a36db46a` checks the partition and count per engine, uniqueness, traps and the CLI digest. A 15-seed four-engine run passed locally and correctly failed full qualification. |

The earlier unsupported-effect table includes a forced call in the
uncalled-helper experiment. The current translator preserves the input call
graph. For `(program (fn helper () -> Int (uses Fs) 3) (fn probe () -> Int 0))`
Core reports C0303 because it has no Fs provider. Real Slime accepts the
unused declaration. Replacing the entry body with `(call helper)` keeps
C0303 and now produces E0315 in Slime. All shipped unsupported-effect
rejection fixtures exercise the called boundary.

## Focused results

- 24 focused Python tests and all 8 harness controls passed. The hand suite
  passed 226 rows, with 29 programs each checked by the interpreter, the
  Slime checker and four engines, plus 26 rejections checked twice.
  Separate runs covered all five dynamic trap categories on all four
  engines with two samples each. WebAssembly can show trap occurrence
  only. The other three engines also checked the category.
- The historical wrapper-only audit counted 1,100,000 distinct syntax trees
  in 29.03 s. It included a no-op seed literal in each hash, so this count
  did not measure generated-body diversity. The canonical audit in
  [canonical-diversity.md](canonical-diversity.md) supersedes it. The
  interpreter and separate generator oracle agreed on every seed. Runs with
  two workers (54.621 s) and one worker (116.09 s) gave digest
  `7c86ef92e3a7a231268f22f8e25df552`. This includes 65,698 dynamic traps,
  leaving 1,034,302 values. The results do not imply that all behaviors differ.
- 10,000 planted errors across 19 variants were rejected by both the Core
  and Slime checkers with the expected diagnostic sets. After an initial
  190-case sample, the full Slime check took 354.631 summed process seconds.
  Lean matched 1,029 values and trap tokens from the
  29 hand cases and a further 1,000 generated terms.
- The H04 table at `3d679af4f4672ebe98f3cf90cb55122917af1523` had 1,048
  reviewed sources and 4,192 backend cells. The checker covered all 70
  features and all 978 library rows with zero missing entries. It first
  rejected all 56 changed library sources relative to `f4d3fa5c`. After
  review, `883b6307` binds the corrected inputs and uses explicit loans in
  the Slice reductions. Feature inputs and table bytes were unchanged.
  The table SHA-256 is
  `143488c50aa15228ec51a41240589e90680252f1ad70c201de0d71667dd40874`.
- All 11 original static refusals matched. With 3 rejected Core terms, 8
  legality predicates plus repairs and 59 positives, the feature replay
  passed 75 Lean comparisons and 375 Slime checks and runs (58.358 summed
  process seconds). All 978 library terms matched Lean. The 31 modules
  containing individual case assertions passed 155 Slime checks and runs
  (35.597 summed process seconds).
- H07 `2b7f98c013ea854845389a41c97e3da6e9d8647b` used a release
  `slime-fuzz` with identical generator source built at `facfd23e`, SHA-256
  `36b430fd3f446fa9b7d1b6b16ccbb2dca54b55e10843b160457d1f1ff4e8e1e5`.
  Sixteen generated programs passed on the four engines and GPU oracle
  (77.5779 s). Both task projections per program matched all 32 independent
  generator answers, then passed 160 check and engine runs (36.328 summed
  process seconds).

See [reduction scope and reproduction](../../../../../formal/semantics/CONFORMANCE.md).
The H04 programs are closed observations. Host calls, process scheduling
and wider numeric operations are specialized to the fixture or captured as
explicit premises. The H07 bridge checks two task sections per original
program. H04 and H07 retain responsibility for their complete original
workloads. H03 does not certify the whole language. In particular, C02
still owns the proved checker and ten-million comparisons in A34.
