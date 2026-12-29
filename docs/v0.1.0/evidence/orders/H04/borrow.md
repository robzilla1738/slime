# Borrowed parent diagnostic after the next merge

The [Linux run on 8f4f043d](https://github.com/robzilla1738/slime/actions/runs/52535166677/job/162538470886)
checked out that PR head. All 4,192 conformance cells passed, including
eight E0409 expectations. Other CI steps failed, including strict workspace
Clippy in MIR and syntax. This was a pass for the conformance step only.

The merge queue's e28 run included the new ownership checker. Of 4,192
cells, exactly four differed, all for `feature.refusal_borrow_parent`.
The full failure log SHA-256 was
`c75e15c96bbc3086674c6cecb287963770b02520f0acd540ac506ff097e52aed`.
It counted 3,856 successes, four E0404 and four E0409 refusals.

On macOS 27.3.1 arm64, the original release compiler at `8f4f043d`
reported E0409 at the use of `label` on line 7. I merged
`14c935c1e0c2a1fc8c988b52c0833ce3a1db4688` into the same H04 head
at `0ea8524a7b3cc949c3e360d5fd3ced696cf83d25` and reran the controls.

```sh
cargo build --offline --locked -p slime-cli --bin slime
target/debug/slime check conformance/cases/feature/refusal_borrow_parent.slime --json
python3 -B conformance/verify.py --row feature.refusal_borrow_parent --row feature.refusal_str_in_task --slime target/debug/slime --report-gates --jobs 2
```

The checker rejected the unchanged program earlier. Line 5 borrows
`stock.product.name` into `label`. On line 6, assigning to
`stock.product` conflicts with that live borrow. The primary diagnostic
is E0404 at line 6, with a secondary label on the original borrow.
The check command must exit nonzero. Before updating the table, the
verifier failed on all four backends for this case. The independent
`feature.refusal_str_in_task` control still received E0409 on all four.

| Local result before correction | SHA-256 |
| --- | --- |
| Original JSON | `c892dd9581279552f2f1d991382b0cc6bbadc91e3d56d0ce8c0f9b447b8b4262` |
| Merged JSON | `57cbf9b0bb0b35a31a8e0f21269c2770633c8125ae95da6085a6d6d2cea188e2` |
| Eight-cell verifier log | `854c0cc675bb185749f9b60c90320698eab103c382c06c2ea31daf9594d5f45a` |

## Correction

At `0b82b3845b2468e4ecc382a0e5eed47f6fa5ef32` I changed the four
expectations for the borrowed parent and regenerated the table with
`python3 -B conformance/verify.py --write-docs`. The same eight-cell
command then passed with four E0404 and four E0409 refusals. The log
SHA-256 was `e2d18ee3203c72ff0ddeb39f1e5a185fe9b41ff3146b268e3c1319c0f11c656a`.
A parsed comparison of both tables confirmed all 4,188 other cells
and all 12 owned gaps were identical. Both refusals occur at check time.
No new post-check gap was introduced. The full merged run belongs to
the independent queue gate.
