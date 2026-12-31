//! Deterministic host allocation failures for integration tests.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

#[global_allocator]
static ALLOCATOR: FaultInjector = FaultInjector;
struct FaultInjector;

thread_local! {
    static REJECT: Cell<Option<Layout>> = const { Cell::new(None) };
}

/// Fail the next allocation for this array on the current test thread.
/// An unrepresentable array already fails in Vec before reaching the allocator.
pub fn fail_reservation<T, R>(count: usize, run: impl FnOnce() -> R) -> R {
    let Ok(layout) = Layout::array::<T>(count) else {
        return run();
    };
    REJECT.with(|slot| {
        assert!(slot.get().is_none());
        slot.set(Some(layout));
        let result = run();
        assert!(
            slot.take().is_none(),
            "reservation never attempted: {layout:?}"
        );
        result
    })
}

// SAFETY: The TLS cell needs neither allocation nor destruction. All successful
// allocations and their matching deallocations use System with the same layout.
unsafe impl GlobalAlloc for FaultInjector {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let reject = REJECT.try_with(|slot| {
            if slot.get() != Some(layout) {
                return false;
            }
            slot.set(None);
            true
        });
        if reject == Ok(true) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}
