# Linux Kernel Module Interface (`packages/kernel/linux_mod`)

Exposes `/dev/slime_k03` (`miscdevice`) backed by the pure `@no_alloc` Slime `kernel_core` library (`packages/kernel/core`).

## C <-> Slime Boundary Checks

- `slime_kmod_abi.h` enforces exact `_Static_assert` struct sizes (`slime_kmod_stats == 32 B`, `slime_kmod_msg == 272 B`), field offsets, and fixed 32-bit ABI widths.
- Every `push`/`pop`/`dma_submit`/`dma_complete`/`dma_reclaim`/`reset` call is serialized under `g_slime_lock` (`mutex` in kernel mode, `pthread_mutex_t` in host stress checker) and validated by Slime `kernel_core`.
- `slime_kmod_init` frees `g_slime_state` if `misc_register` fails; `slime_kmod_exit` deregisters the device before freeing state under lock.
- Stack copy buffers are cleared via `memzero_explicit` before returning to user space.

## Running on Linux

```sh
slime build --target native --lib --release --opt size --out build/core ../core
make KDIR=/lib/modules/$(uname -r)/build
make KDIR=/lib/modules/$(uname -r)/build C=2 check
```

On macOS (no Linux kernel headers / Docker daemon stopped), `check_kmod_host.c` compiles the exact `slime_kmod.c` state machine linked with real `libkernel_core.a` under `-std=c11 -Wall -Wextra -Werror -pedantic`, ASan+UBSan, and TSan with a 100,000-op multi-threaded sustained stress test.
