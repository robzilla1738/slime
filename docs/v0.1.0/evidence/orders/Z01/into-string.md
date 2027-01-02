# Text conversion bounds

At bb49ee0e generic dispatch worked on a named record but failed for str and String with E0323. Change f9cdd790 uses the checker's trait resolution for built-in receivers. Proof 2a540881 passed in Rust but still produced four M_IMPL_TRAIT diagnostics. Change e672ae97 emits one Slime conversion trait per participating module and a separate type parameter for each independent input. Only borrowed text and characters need new storage. The owned case returns its input.

Darwin 27.3 arm64 with Rust 1.100.1, LLVM 23 and Node 26.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo build --offline --locked -p slime-cli -p slime-migrate
cargo test --offline --locked -p slime-lower --test trait_generics --test generic_receiver_target
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B - <<'PY'
from pathlib import Path
import runpy
check = runpy.run_path("crates/slime-cli/tests/vec_capacity.py")["test_capacity"]
check.__globals__["PROGRAM"] = Path("crates/slime-lower/tests/text_trait.slime").read_text()
check()
PY
SLIME_BIN="$PWD/target/debug/slime" cargo test --offline --locked -p slime-migrate --test z01_into_string
cargo clippy --offline --locked --lib -p slime-check -p slime-lower --no-deps -- -D warnings
cargo clippy --offline --locked --no-deps -p slime-migrate --all-targets -- -D warnings
wc -c target/tmp/into_text.slime
target/debug/slime-migrate crate crates/slime-app -o target/into-app --json
target/debug/slime check target/into-app --offline
```

Four generic regression cases, three translation checks and both strict lints passed.
The generated fixture is 1,237 bytes. The text trait probe passed VM, JIT,
native and Wasm with zero allocations for owned conversion. CLI rebuild
13.45 seconds. The Rust and translated tests cover a Unicode char, a moved
String, borrowed text, mixed arguments and a mutating method.

The last command is a progress probe. The reader reports 103/119 production
functions without diagnostics in slime-app. The crate still fails on Error,
Sub, Mul and four layout assertions. Into<PathBuf>, custom conversion
implementations, generic trait arguments and other input types remain open.
Keep shadowed names and combined bounds under manual review.
