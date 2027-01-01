# Compound owners and consuming methods

The earlier compound and loan fixtures (c97f4872, a8510744, dda30419) cover
nested tuples, fixed arrays, destructuring and partially borrowed results.
ac983666 and 78e06971 retain per-field ownership through cleanup. The web
package then exposed a receiver transfer error. At 6bc773a8 the named read
passed, the consuming method aborted and two temporary allocations stayed
live. At 6bc24947 a caller retaining the cleanup guard must empty its slot on transfer.
Borrowed temporaries need storage and a guard for their full expression.

On macOS arm64 27.3 with LLVM 23.1.8, using the optimized Slime seed at
0f6b9d5d and the debug reference VM including 76ed88fd, both generated
C files and both compiler executables matched exactly. Each executable
was 1,358,376 bytes, 1.29% above 1,341,096 at the previous checkpoint.
The four suites passed 3, 7, 7 and 7 tests in 1.35, 2.64, 2.97 and 3.18 s.
This includes native web tests and the C allocation counters.

```sh
export SLIMEC_CC="$(command -v clang)" SLIME_GRANT_FS_ROOT="$PWD"
root=target/receiver
mkdir -p "$root"/{seed,s2,s3}
target/release/slime build compiler/src/main.slime --target native --release -o "$root/seed"
"$root/seed/main" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s2/slimec"
"$root/s2/slimec" build compiler/src/main.slime --rt compiler/rt/slime_selfhost_rt.c -o "$root/s3/slimec"
cmp "$root/s2/slimec" "$root/s3/slimec"
cmp "$root/s2/slimec.c" "$root/s3/slimec.c"
wc -c "$root/s2/slimec" "$root/s2/slimec.c"
export Z03_SLIMEC="$PWD/$root/s2/slimec" SLIME="$PWD/target/debug/slime"
for suite in receiver_moves compound_lifetime compound_views constant_arrays; do
    python3 -B "compiler/tests/$suite.py" -v || exit 1
done
```

Full media VM execution, other host targets, compiler coverage, cost
against the qualified build and final review are still open.
