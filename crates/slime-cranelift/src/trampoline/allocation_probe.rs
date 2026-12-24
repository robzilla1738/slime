//! Test-only allocation counter shared by unit tests and the callback audit.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static ALLOCATOR: CountingSystem = CountingSystem;
struct CountingSystem;

pub(crate) fn calls() -> usize {
    CALLS.with(Cell::get)
}

// SAFETY: Forward allocations unchanged to System and deallocate using
// exactly the same allocator and layout. The default realloc and
// alloc_zeroed methods also go through alloc. No panics or allocations
// are permitted in the counter update.
unsafe impl GlobalAlloc for CountingSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = CALLS.try_with(|n| n.set(n.get().wrapping_add(1)));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}
