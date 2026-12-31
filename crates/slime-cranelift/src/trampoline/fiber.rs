use slime_tasks::TaskId;

#[cfg(all(unix, any(target_arch = "aarch64", target_arch = "x86_64")))]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const PROT_NONE: i32 = 0;
    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const MAP_PRIVATE: i32 = 0x0002;
    #[cfg(target_os = "macos")]
    const MAP_ANON: i32 = 0x1000;
    #[cfg(target_os = "linux")]
    const MAP_ANON: i32 = 0x0020;
    #[cfg(target_os = "macos")]
    const SC_PAGESIZE: i32 = 29;
    #[cfg(target_os = "linux")]
    const SC_PAGESIZE: i32 = 30;
    const MAP_FAILED: *mut c_void = usize::MAX as *mut c_void;

    extern "C" {
        fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
        fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
        fn sysconf(name: i32) -> isize;
        fn slime_cl_fiber_swap(from: *mut FiberCtx, to: *const FiberCtx);
        fn slime_cl_fiber_entry();
    }

    #[cfg(target_arch = "aarch64")]
    #[repr(C, align(16))]
    #[derive(Default)]
    struct FiberCtx {
        r: [u64; 22], // x19..x28, x29, x30, sp, d8..d15
    }

    #[cfg(target_arch = "x86_64")]
    #[repr(C, align(16))]
    #[derive(Default)]
    struct FiberCtx {
        r: [u64; 8], // rbx, rbp, r12..r15, rsp, rip
    }

    #[cfg(all(target_arch = "aarch64", target_vendor = "apple"))]
    core::arch::global_asm!(
        ".text",
        ".p2align 2",
        ".globl _slime_cl_fiber_entry",
        "_slime_cl_fiber_entry:",
        "mov x0, x19",
        "br x20",
        ".p2align 2",
        ".globl _slime_cl_fiber_swap",
        "_slime_cl_fiber_swap:",
        "stp x19, x20, [x0, #0]",
        "stp x21, x22, [x0, #16]",
        "stp x23, x24, [x0, #32]",
        "stp x25, x26, [x0, #48]",
        "stp x27, x28, [x0, #64]",
        "stp x29, x30, [x0, #80]",
        "mov x2, sp",
        "str x2, [x0, #96]",
        "stp d8, d9, [x0, #104]",
        "stp d10, d11, [x0, #120]",
        "stp d12, d13, [x0, #136]",
        "stp d14, d15, [x0, #152]",
        "ldp x19, x20, [x1, #0]",
        "ldp x21, x22, [x1, #16]",
        "ldp x23, x24, [x1, #32]",
        "ldp x25, x26, [x1, #48]",
        "ldp x27, x28, [x1, #64]",
        "ldp x29, x30, [x1, #80]",
        "ldr x2, [x1, #96]",
        "mov sp, x2",
        "ldp d8, d9, [x1, #104]",
        "ldp d10, d11, [x1, #120]",
        "ldp d12, d13, [x1, #136]",
        "ldp d14, d15, [x1, #152]",
        "ret",
    );

    #[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
    core::arch::global_asm!(
        ".text",
        ".p2align 2",
        ".globl slime_cl_fiber_entry",
        "slime_cl_fiber_entry:",
        "mov x0, x19",
        "br x20",
        ".p2align 2",
        ".globl slime_cl_fiber_swap",
        "slime_cl_fiber_swap:",
        "stp x19, x20, [x0, #0]",
        "stp x21, x22, [x0, #16]",
        "stp x23, x24, [x0, #32]",
        "stp x25, x26, [x0, #48]",
        "stp x27, x28, [x0, #64]",
        "stp x29, x30, [x0, #80]",
        "mov x2, sp",
        "str x2, [x0, #96]",
        "stp d8, d9, [x0, #104]",
        "stp d10, d11, [x0, #120]",
        "stp d12, d13, [x0, #136]",
        "stp d14, d15, [x0, #152]",
        "ldp x19, x20, [x1, #0]",
        "ldp x21, x22, [x1, #16]",
        "ldp x23, x24, [x1, #32]",
        "ldp x25, x26, [x1, #48]",
        "ldp x27, x28, [x1, #64]",
        "ldp x29, x30, [x1, #80]",
        "ldr x2, [x1, #96]",
        "mov sp, x2",
        "ldp d8, d9, [x1, #104]",
        "ldp d10, d11, [x1, #120]",
        "ldp d12, d13, [x1, #136]",
        "ldp d14, d15, [x1, #152]",
        "ret",
    );

    #[cfg(all(target_arch = "x86_64", target_vendor = "apple"))]
    core::arch::global_asm!(
        ".text",
        ".p2align 4",
        ".globl _slime_cl_fiber_entry",
        "_slime_cl_fiber_entry:",
        "mov %r12, %rdi",
        "jmp *%r13",
        ".p2align 4",
        ".globl _slime_cl_fiber_swap",
        "_slime_cl_fiber_swap:",
        "mov %rbx, 0(%rdi)",
        "mov %rbp, 8(%rdi)",
        "mov %r12, 16(%rdi)",
        "mov %r13, 24(%rdi)",
        "mov %r14, 32(%rdi)",
        "mov %r15, 40(%rdi)",
        "lea 8(%rsp), %rax",
        "mov %rax, 48(%rdi)",
        "mov (%rsp), %rax",
        "mov %rax, 56(%rdi)",
        "mov 0(%rsi), %rbx",
        "mov 8(%rsi), %rbp",
        "mov 16(%rsi), %r12",
        "mov 24(%rsi), %r13",
        "mov 32(%rsi), %r14",
        "mov 40(%rsi), %r15",
        "mov 48(%rsi), %rsp",
        "jmp *56(%rsi)",
        options(att_syntax),
    );

    #[cfg(all(target_arch = "x86_64", not(target_vendor = "apple")))]
    core::arch::global_asm!(
        ".text",
        ".p2align 4",
        ".globl slime_cl_fiber_entry",
        "slime_cl_fiber_entry:",
        "mov %r12, %rdi",
        "jmp *%r13",
        ".p2align 4",
        ".globl slime_cl_fiber_swap",
        "slime_cl_fiber_swap:",
        "mov %rbx, 0(%rdi)",
        "mov %rbp, 8(%rdi)",
        "mov %r12, 16(%rdi)",
        "mov %r13, 24(%rdi)",
        "mov %r14, 32(%rdi)",
        "mov %r15, 40(%rdi)",
        "lea 8(%rsp), %rax",
        "mov %rax, 48(%rdi)",
        "mov (%rsp), %rax",
        "mov %rax, 56(%rdi)",
        "mov 0(%rsi), %rbx",
        "mov 8(%rsi), %rbp",
        "mov 16(%rsi), %r12",
        "mov 24(%rsi), %r13",
        "mov 32(%rsi), %r14",
        "mov 40(%rsi), %r15",
        "mov 48(%rsi), %rsp",
        "jmp *56(%rsi)",
        options(att_syntax),
    );

    /// Handle stored on `JitHostState` so migrating fibers never touch TLS.
    #[derive(Clone)]
    pub(crate) struct FiberHandle {
        ptr: usize,
        tid: TaskId,
        cancelled: Arc<AtomicBool>,
    }

    // SAFETY: Only accessed from the single worker currently running this fiber.
    unsafe impl Send for FiberHandle {}

    impl FiberHandle {
        pub(crate) fn task_id(&self) -> TaskId {
            self.tid
        }

        pub(crate) fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::Acquire)
        }

        pub(crate) fn yield_pending(&self) {
            let p = self.ptr as *mut TaskFiber;
            // SAFETY: `p` points to the heap-pinned `Box<TaskFiber>` currently running on this worker.
            unsafe {
                slime_cl_fiber_swap(&mut (*p).ctx, &(*p).worker_ctx);
            }
        }
    }

    pub(crate) struct TaskFiber {
        ctx: FiberCtx,
        worker_ctx: FiberCtx,
        map_base: *mut c_void,
        map_size: usize,
        tid: TaskId,
        cancelled: Arc<AtomicBool>,
        done: bool,
        entry: Option<Box<dyn FnOnce(FiberHandle) + Send>>,
    }

    // SAFETY: A TaskFiber is exclusively owned by a single TaskPool slot at any time
    // and only executes on one worker thread between yields.
    unsafe impl Send for TaskFiber {}

    extern "C" fn fiber_trampoline(f_ptr: *mut TaskFiber) {
        // SAFETY: `f_ptr` is passed directly in callee-saved `x19`/`r12` from `TaskFiber::new`
        // (zero TLS reads) and points to the live heap-pinned `Box<TaskFiber>`.
        let (entry, handle) = unsafe {
            let f = &mut *f_ptr;
            let h = FiberHandle {
                ptr: f_ptr as usize,
                tid: f.tid,
                cancelled: Arc::clone(&f.cancelled),
            };
            (f.entry.take(), h)
        };
        if let Some(f) = entry {
            f(handle);
        }
        unsafe {
            (*f_ptr).done = true;
            slime_cl_fiber_swap(&mut (*f_ptr).ctx, &(*f_ptr).worker_ctx);
        }
    }

    impl TaskFiber {
        pub(crate) fn new(tid: TaskId, entry: Box<dyn FnOnce(FiberHandle) + Send>) -> Option<Box<Self>> {
            // SAFETY: Anonymous private mapping with a PROT_NONE guard page.
            unsafe {
                let ps = sysconf(SC_PAGESIZE);
                let guard = if ps > 0 { ps as usize } else { 4096 };
                // The worker's pthread bounds do not describe this stack. Back the
                // full JIT budget with demand-paged memory and keep a hard guard.
                let total = guard + slime_mir::DEFAULT_TASK_STACK_MAX_BYTES;
                let base = mmap(ptr::null_mut(), total, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
                if base == MAP_FAILED {
                    return None;
                }
                if mprotect(base, guard, PROT_NONE) != 0 {
                    munmap(base, total);
                    return None;
                }
                let stack_top = (base as usize + total) & !15usize;
                let mut boxed = Box::new(Self {
                    ctx: FiberCtx::default(),
                    worker_ctx: FiberCtx::default(),
                    map_base: base,
                    map_size: total,
                    tid,
                    cancelled: Arc::new(AtomicBool::new(false)),
                    done: false,
                    entry: Some(entry),
                });
                let f_ptr = (&mut *boxed as *mut Self) as usize as u64;
                let entry_fn = fiber_trampoline as *const () as usize as u64;
                #[cfg(target_arch = "aarch64")]
                {
                    boxed.ctx.r[0] = f_ptr; // x19 -> x0
                    boxed.ctx.r[1] = entry_fn; // x20 -> br
                    boxed.ctx.r[11] = slime_cl_fiber_entry as *const () as usize as u64;
                    boxed.ctx.r[12] = stack_top as u64;
                }
                #[cfg(target_arch = "x86_64")]
                {
                    // SysV AMD64 requires `rsp % 16 == 8` on function entry; `jmp *56(%rsi)`
                    // does not push a return address, so reserve the 8-byte return slot at `stack_top - 8`.
                    let sp = stack_top - 8;
                    *(sp as *mut u64) = 0;
                    boxed.ctx.r[2] = f_ptr; // r12 -> rdi
                    boxed.ctx.r[3] = entry_fn; // r13 -> jmp
                    boxed.ctx.r[6] = sp as u64;
                    boxed.ctx.r[7] = slime_cl_fiber_entry as *const () as usize as u64;
                }
                Some(boxed)
            }
        }

        pub(crate) fn set_cancelled(&mut self, cancelled: bool) {
            self.cancelled.store(cancelled, Ordering::Release);
        }

        /// Resume execution until the fiber either parks (`false`) or completes (`true`).
        pub(crate) fn resume(&mut self) -> bool {
            if self.done {
                return true;
            }
            // SAFETY: `self` is heap-pinned inside `Box<TaskFiber>` and exclusively owned
            // by the current worker thread for the duration of this call.
            unsafe {
                slime_cl_fiber_swap(&mut self.worker_ctx, &self.ctx);
            }
            self.done
        }
    }

    impl Drop for TaskFiber {
        fn drop(&mut self) {
            if !self.map_base.is_null() {
                // SAFETY: `map_base`/`map_size` come directly from `mmap` in `new`.
                unsafe {
                    munmap(self.map_base, self.map_size);
                }
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const FIBER_FLAG_FLOAT_SWITCH: u32 = 1;

    #[link(name = "kernel32")]
    extern "system" {
        fn ConvertThreadToFiberEx(param: *mut c_void, flags: u32) -> *mut c_void;
        fn ConvertFiberToThread() -> i32;
        fn CreateFiberEx(
            commit: usize,
            reserve: usize,
            flags: u32,
            start: unsafe extern "system" fn(*mut c_void),
            param: *mut c_void,
        ) -> *mut c_void;
        fn SwitchToFiber(fiber: *mut c_void);
        fn DeleteFiber(fiber: *mut c_void);
    }

    thread_local! {
        static ACTIVE_FIBER: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
    }

    #[derive(Clone)]
    pub(crate) struct FiberHandle {
        ptr: usize,
        tid: TaskId,
        cancelled: Arc<AtomicBool>,
    }

    // SAFETY: The fiber is resumed by only one worker at a time.
    unsafe impl Send for FiberHandle {}

    impl FiberHandle {
        pub(crate) fn task_id(&self) -> TaskId { self.tid }

        pub(crate) fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::Acquire)
        }

        pub(crate) fn yield_pending(&self) {
            let fiber = self.ptr as *mut TaskFiber;
            // SAFETY: The current worker owns this fiber until it yields.
            unsafe { SwitchToFiber((*fiber).worker_fiber); }
        }
    }

    pub(crate) struct TaskFiber {
        fiber: *mut c_void,
        worker_fiber: *mut c_void,
        tid: TaskId,
        cancelled: Arc<AtomicBool>,
        done: bool,
        entry: Option<Box<dyn FnOnce(FiberHandle) + Send>>,
    }

    // SAFETY: TaskPool owns the fiber exclusively and resumes it on one worker at a time.
    unsafe impl Send for TaskFiber {}

    unsafe extern "system" fn fiber_trampoline(param: *mut c_void) {
        let fiber = param.cast::<TaskFiber>();
        // SAFETY: CreateFiberEx received this heap-pinned TaskFiber and it remains live
        // until the worker has switched away after completion.
        let (entry, handle) = unsafe {
            let f = &mut *fiber;
            let handle = FiberHandle {
                ptr: fiber as usize,
                tid: f.tid,
                cancelled: Arc::clone(&f.cancelled),
            };
            (f.entry.take(), handle)
        };
        if let Some(entry) = entry {
            entry(handle);
        }
        unsafe {
            (*fiber).done = true;
            SwitchToFiber((*fiber).worker_fiber);
        }
    }

    impl TaskFiber {
        pub(crate) fn new(tid: TaskId, entry: Box<dyn FnOnce(FiberHandle) + Send>) -> Option<Box<Self>> {
            let mut fiber = Box::new(Self {
                fiber: ptr::null_mut(),
                worker_fiber: ptr::null_mut(),
                tid,
                cancelled: Arc::new(AtomicBool::new(false)),
                done: false,
                entry: Some(entry),
            });
            // Reserve the full task range. A zero commit size lets Windows
            // grow it on demand as the JIT probes each page. The initial 256 KiB
            // alone would leave no space after the runtime safety margin.
            // SAFETY: the boxed fiber stays pinned until DeleteFiber.
            fiber.fiber = unsafe {
                CreateFiberEx(
                    0,
                    slime_mir::DEFAULT_TASK_STACK_MAX_BYTES,
                    FIBER_FLAG_FLOAT_SWITCH,
                    fiber_trampoline,
                    (&mut *fiber as *mut Self).cast(),
                )
            };
            (!fiber.fiber.is_null()).then_some(fiber)
        }

        pub(crate) fn set_cancelled(&mut self, cancelled: bool) {
            self.cancelled.store(cancelled, Ordering::Release);
        }

        pub(crate) fn resume(&mut self) -> bool {
            if self.done { return true; }
            let (worker_fiber, converted) = ACTIVE_FIBER.with(|active| {
                let current = active.get();
                if !current.is_null() { return Some((current, false)); }
                let root = unsafe { ConvertThreadToFiberEx(ptr::null_mut(), FIBER_FLAG_FLOAT_SWITCH) };
                (!root.is_null()).then_some((root, true))
            }).expect("Windows could not convert the task worker into a fiber");
            self.worker_fiber = worker_fiber;
            ACTIVE_FIBER.with(|active| active.set(self.fiber));
            unsafe { SwitchToFiber(self.fiber); }
            ACTIVE_FIBER.with(|active| active.set(worker_fiber));
            if converted {
                unsafe { ConvertFiberToThread(); }
                ACTIVE_FIBER.with(|active| active.set(ptr::null_mut()));
            }
            self.done
        }
    }

    impl Drop for TaskFiber {
        fn drop(&mut self) {
            if !self.fiber.is_null() {
                unsafe { DeleteFiber(self.fiber); }
            }
        }
    }
}

#[cfg(not(any(windows, all(unix, any(target_arch = "aarch64", target_arch = "x86_64")))))]
mod imp {
    use super::*;
    #[derive(Clone)]
    pub(crate) struct FiberHandle {
        tid: TaskId,
    }
    impl FiberHandle {
        pub(crate) fn task_id(&self) -> TaskId { self.tid }
        pub(crate) fn is_cancelled(&self) -> bool { false }
        pub(crate) fn yield_pending(&self) { std::thread::yield_now(); }
    }
    pub(crate) struct TaskFiber {
        tid: TaskId,
        entry: Option<Box<dyn FnOnce(FiberHandle) + Send>>,
    }
    impl TaskFiber {
        pub(crate) fn new(tid: TaskId, entry: Box<dyn FnOnce(FiberHandle) + Send>) -> Option<Box<Self>> {
            Some(Box::new(Self { tid, entry: Some(entry) }))
        }
        pub(crate) fn set_cancelled(&mut self, _cancelled: bool) {}
        pub(crate) fn resume(&mut self) -> bool {
            if let Some(f) = self.entry.take() {
                f(FiberHandle { tid: self.tid });
            }
            true
        }
    }
}

pub(crate) use imp::{FiberHandle, TaskFiber};
