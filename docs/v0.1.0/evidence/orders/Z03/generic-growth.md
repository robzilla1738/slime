# Z03 reference compiler repair for recursive generic calls

Base `68a02adc`, isolated proof `c3d38089`, implementation `b41edfae`.
Local arm64 Mac running macOS 27.3.1, rustc 1.100.1 and cargo 1.100.1.

A call to `grow(Some(x))` in `grow<T>(x: T)` previously produced an unbounded
sequence of specializations and a stack overflow in the reference CLI. The
negative proof checks diagnostics in a subprocess without invoking lowering.
On the base, the finite control passed and the two rejection tests failed
with empty diagnostics. Each child returned normally or with an assertion
failure. This avoids reproducing a crash to test for one.

The checker now shares parameter-flow analysis between nominal types and
functions. A type constructor is a problem when the wrapped parameter flows
back to its original slot. Direct recursion, argument swaps and substitutions
that settle on a fixed type remain legal. Incremental checks use retained call
sites and their original type tables until the edit is committed.

Run these commands at the proof and implementation commits for the comparison.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export CARGO_TARGET_DIR="$PWD/target"
time cargo test --offline --locked -p slime-check --test generic_growth
find target/debug -name 'libslime_check*.rlib' -exec wc -c {} +
```

On the repair all three tests passed in 0.01 s, including direct, tuple,
rotating and mutual growth, plus a recheck that closes a cycle through a
retained function. The cold proof build took 11.74 s. Rebuilding the changed
checker with existing dependencies took 3.47 s. The unoptimized checker
archive grew from 20,670,848 to 20,732,664 bytes (+0.30%).

```sh
cargo test --offline --locked -p slime-check --test generic_transfer
cargo test --offline --locked -p slime-check --lib recursive_value_layouts_and_generic_specialization_cycles_are_rejected
cargo clippy --offline --locked -p slime-check --lib --test generic_growth --no-deps -- -D warnings
cargo build --offline --locked -p slime-lower --lib
cat >target/growth.rs <<'RUST'
use slime_lower::compile_to_mir;
fn main() {
    let finite = "fn settle<T>(x:T) { settle(Some(1i32)) } pub fn main(){ settle(true) }";
    let growing = "fn grow<T>(x: T) { grow(Some(x)) } pub fn main() { grow(1i32) }";
    compile_to_mir("finite", finite).expect("fixed specialization reaches MIR");
    let Err(errors) = compile_to_mir("growing", growing) else { panic!("unexpected MIR") };
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code.map(|c| c.as_str()), Some("E0408"));
    let span = errors[0].primary_span().expect("call site");
    assert_eq!(&growing[span.start as usize..span.end as usize], "grow(Some(x))");
    println!("{}", errors[0].message);
}
RUST
python3 - <<'PY'
from pathlib import Path
import subprocess
deps = sorted({str(p.parent) for p in Path('target/debug').rglob('lib*.*')})
subprocess.run(['rustc', '--edition=2021', 'target/growth.rs', '--extern',
                'slime_lower=target/debug/libslime_lower.rlib',
                *['-Ldependency='+d for d in deps], '-o', 'target/growth'], check=True)
subprocess.run(['target/growth'], timeout=10, check=True)
PY
```

All 20 generic transfer tests, the existing layout test and focused Clippy
passed. The child using the public compilation API produced MIR for the
finite case and returned exactly one E0408 at `grow(Some(x))` for the growing
case. Neither program was executed.

This covers structural growth of type arguments in recorded generic calls.
It does not establish termination of arbitrary const arithmetic or qualify
the release binaries, cross-platform bootstraps or performance targets.
