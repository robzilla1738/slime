# byte_glob

Match a whole byte string using shell-style question marks for one byte and stars for zero or more bytes. Every other byte is literal, including slash, bracket and backslash. No Unicode folding or escaping. Constant memory with no recursive backtracking. Worst case is quadratic.

```slime
use byte_glob.{matches}

test "example" {
    assert matches("a/b.txt".as_bytes(), "*/?.txt".as_bytes())
    assert !matches("a/b.txt".as_bytes(), "*/??.txt".as_bytes())
}
```

No grants, dependencies or trusted code. Callers own all storage.
Slime >=0.0.10, MIT OR Apache-2.0. Maintainers follow semantic versioning.
Run the package tests with `slime test . --offline --no-record`. The separate
consumer suite compares seeded text inputs of increasing lengths to a Python reference.
