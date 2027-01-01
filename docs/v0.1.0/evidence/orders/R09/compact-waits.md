# R09 native compact task deadlocks

On integration 68a02adc, two indefinitely parked receives occupied both live slots and prevented the sender from starting. The native executable exceeded a four-second watchdog. JIT reported both tasks. The scheduler required a fiber for every blocked task, but native lowering now also emits compact poll frames.

The independent mixed regression in 9bb13756 passed the timer control, then hit its five-second alarm. Commit 97654a80 also requires the original payload from the cancelled sender before checking both channels for zero outstanding waiters and results. The channel counts untaken send results.

Repair 68278bd1 records the direction of indefinite channel polls under the same pool mutex used for the parked count. A timed wait or an unknown external wait prevents this deadlock conclusion. The native case now exited with trap 105 in 50 ms, identifying both receives. The mixed case named both receives and the send, reclaimed the cancelled value and drained both channels. No new allocation is required.

## Focused checks

Apple M5 Max, macOS 27.3.1 arm64, Rust 1.100.1, Homebrew Clang 23.1.8 and Python 3.15.3. Run from the repository root with LLVM 23 first on PATH.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/r09-compact}"
mkdir -p "$CARGO_TARGET_DIR"
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/tests/r09_compact_waits.c -lm -o "$CARGO_TARGET_DIR/compact-waits" && "$CARGO_TARGET_DIR/compact-waits"
clang -std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread runtime/slime-rt-tasks/slime_tasks.c runtime/slime-rt-tasks/tests/r09_limits.c -lm -o "$CARGO_TARGET_DIR/limits" && "$CARGO_TARGET_DIR/limits"
cargo test --offline --locked -p slime-cli --test r09_task_admission -- --test-threads=1
python3 -B runtime/tools/amalgamate.py --check
python3 -B runtime/contracts/check_contracts.py
python3 -B runtime/contracts/check_contracts.py --trusted-only
python3 -B runtime/contracts/run_sanitizers.py --test r09_compact_waits --test s07_scope_stat --test y07_metal_ray_query_runner
```

Both direct C probes passed. All 16 task admission tests passed in 17.05 seconds. JIT and native execute this parked case. VM and Wasm retain their existing restrictions and GPU does not run the task scheduler. Amalgamations and contracts passed with 710 exports across 11 services. The full runtime counted 46,395 C lines against the unchanged limit of 46,397.

The development native fixture stayed at 220,200 bytes. Code grew from 147,136 to 147,264 bytes. These observations compare the immediate baseline on a shared machine. Full platform, performance and peak memory qualification remain open.

```sh
cargo build --locked --offline -p slime-cli
python3 -B - <<'PY'
from pathlib import Path
import os
text = Path('crates/slime-cli/tests/r09_task_admission.rs').read_text()
case = text.split('fn deadlock_report_names_every_parked_task()')[1].split('r#"')[1].split('"#;')[0]
(Path(os.environ['CARGO_TARGET_DIR']) / 'many.slime').write_text(case)
PY
"$CARGO_TARGET_DIR/debug/slime" build "$CARGO_TARGET_DIR/many.slime" --out "$CARGO_TARGET_DIR/native-many" --offline
python3 -B - <<'PY'
import os,pathlib,subprocess,time
root=pathlib.Path(os.environ['CARGO_TARGET_DIR'])
for cmd in [[root/'native-many/many'], [root/'debug/slime','run',root/'many.slime','--backend','jit','--no-record']]:
    start=time.monotonic()
    try:
        done=subprocess.run(cmd,capture_output=True,timeout=4,text=True)
        print(cmd[0].name,done.returncode,done.stderr[:460],time.monotonic()-start)
    except subprocess.TimeoutExpired as e: print(cmd[0].name,'timeout',e.stdout,e.stderr)
PY
```

## Independent Metal sanitizer finding

The sanitizer manifest rejected all runs because the existing S07 and Y07 files had no entries. Commit 5c75e3b8 registers both. The live Metal runner receives a hit and a miss and must produce the exact two result records. All six R09 and S07 runs passed under address, thread and undefined behavior sanitizers. Metal passed thread and undefined behavior checks. The address run reported 9,320 bytes leaked, for eight passes and one failure overall.

A standalone Apple-only control reproduced a leak of 5,224 bytes from Metal's MTLXPCCompilerConnection::setupSandbox during shader compilation. The allocation totals vary between runs. This remains an open sanitizer failure. No suppression or detection policy changed.

```sh
cd "$CARGO_TARGET_DIR"
cat > apple_only.m <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
int main(void) {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        id<MTLLibrary> lib = [device newLibraryWithSource:@"#include <metal_stdlib>\nkernel void idle() {}" options:nil error:NULL];
        return lib == nil;
    }
}
OBJC
clang -std=c11 -O1 -g -Wall -Wextra -Werror -pedantic -fno-omit-frame-pointer -fno-sanitize-recover=all -fsanitize=address -fobjc-arc -framework Foundation -framework Metal apple_only.m -o apple
ASAN_OPTIONS=detect_leaks=1:abort_on_error=0 ./apple
```
