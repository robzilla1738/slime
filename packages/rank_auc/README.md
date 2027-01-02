# rank_auc

Compute the exact ROC area as twice the number of winning pairs divided by twice the number of positive-negative pairs. Ties count half. Pass nonempty i32 scores by class. Higher scores indicate positives. Reject denominator overflow. Constant space, one comparison per pair.

```slime
use rank_auc.{wins}

test "example" {
    let (a,b) = wins([4i32,3i32],[3i32,2i32])?
    assert a == 7u64 && b == 8u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
