# Z03 reference compiler repair for applied impl targets

Base `68a02adc`, checker proof `c24c0679`, VM proof `afbd92c7`,
implementation `5cc9b4f1`. Measured on an arm64 Mac running macOS 27.3.1
with rustc and Cargo 1.100.1 and Python 3.15.3.

The matching-name control passed before the repair. Four cases failed. The
checker reported E0301 inside a method that renamed its type parameter, lost
argument order in `Pair<Y, X>`, produced `Option<Option<i32>>` on a nested
receiver, and incorrectly accepted a call to a `Cell<i32>` method on
`Cell<bool>`.

The HIR now expands implicit receivers and explicit Self using the applied
impl target. Matching it to the actual receiver determines impl arguments
before appending method arguments. Lowering uses that checked order.

Run the first test at the proof and implementation commits. The five cases
passed after repair. The cold proof build took 11.83 seconds and recompiling
the two changed crates took 3.72 seconds. Without debug symbols the checker
archive grew from 20,671,240 to 20,702,704 bytes, and HIR from 8,568,704 to
8,571,360 bytes.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export CARGO_TARGET_DIR="$PWD/target"
cargo test --locked --offline -p slime-check --test impl_target
find target/debug -name 'libslime_*.rlib' | grep -E 'hir-|check-' | xargs wc -c
```

At the implementation commit all 11 trait and inference tests passed, as did
Clippy for the three libraries. The two direct VM tests verified MIR before
executing and returned 42 for the permutation and 61 for the nested target.
Compiling the library pair took 5.90 seconds. The lowering archive was
22,922,488 bytes. The focused test binary links those two libraries directly
to avoid compiling all backend dev dependencies.

```sh
cargo test --locked --offline -p slime-check --test l04_traits_and_inference
cargo clippy --offline --locked -p slime-check -p slime-hir -p slime-lower --lib --no-deps -- -D warnings
cargo build --locked --offline -p slime-lower -p slime-vm --lib
wc -c target/debug/libslime_lower.rlib
python3 - <<'PY'
from pathlib import Path
import subprocess
deps = sorted({str(p.parent) for p in Path('target/debug').rglob('lib*.*')})
subprocess.run(['rustc', '--edition=2021', '--test', 'crates/slime-lower/tests/generic_receiver_target.rs',
                '--extern','slime_lower=target/debug/libslime_lower.rlib',
                '--extern','slime_vm=target/debug/libslime_vm.rlib',
                *['-Ldependency='+d for d in deps], '-o', 'target/receiver'], check=True)
subprocess.run(['target/receiver'], timeout=10, check=True)
PY
```

The proof covers the public checker, ordinary lowering and VM. Other engines,
cross-platform checks, guarded performance and full release qualification
remain open. This does not add overloading for overlapping impl blocks.
