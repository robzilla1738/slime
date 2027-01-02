# confusion_scores

Compute per-class binary confusion matrices in one pass over validated labels. Supply matching actual and predicted class IDs in the half-open interval from zero to classes. Output true positives, false positives, false negatives and true negatives for each class in that order. Return element count. Reject zero classes, invalid labels or insufficient storage before writing.

```slime
use confusion_scores.{score}

test "example" {
    let mut dst = [0u64;8]
    assert score([0u32,1u32,0u32],[1u32,1u32,0u32],2usize,mut dst)? == 8usize
    assert dst[0usize] == 1u64 && dst[2usize] == 1u64 && dst[5usize] == 1u64
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded numeric and statistical inputs of increasing lengths to a Python reference.
