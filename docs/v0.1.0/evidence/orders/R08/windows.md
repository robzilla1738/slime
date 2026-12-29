# Windows compiler control

On macOS arm64 with Rust 1.100.1 and the installed MSVC target, run

```sh
cargo check --locked -p slime-cranelift --target x86_64-pc-windows-msvc
```

At `c1436117` the check fails twice with E0433 in `net_wait.rs` (UnixStream
and AsRawFd). The host provider exposes Unix descriptors only on Unix.
Preserve the existing timed provider probes on other hosts and keep the
Unix readiness path in the Unix build. This compilation check is separate
from running any application on Windows.
