//! What reading hostile CBOR asks the allocator for, measured: a count is
//! a claim, and each level of nesting can make one as large as the bytes
//! left, so room set aside for claims would be thousands of times the
//! input. This test binary counts every byte asked for; it's alone in its
//! file so that nothing else allocates while it counts.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use mdl_c::cbor;

/// The system's allocator, counting the bytes asked of it.
struct Counting;

static ASKED: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is passed to the system's allocator unchanged, which
// upholds `GlobalAlloc`'s contract; counting touches no memory it gives.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ASKED.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's promise is `alloc`'s own.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: the caller's promise is `dealloc`'s own, and `at` came
        // from `System` through this allocator.
        unsafe { System.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ASKED.fetch_add(size, Ordering::Relaxed);
        // SAFETY: as `dealloc`, with the caller's promise for `realloc`.
        unsafe { System.realloc(at, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn claimed_counts_reserve_no_room() {
    // 159 lists, each claiming as many items as bytes remain, then zeros:
    // 200 KB that claims 32 million items.
    let filler = 200_000usize;
    let mut bytes = Vec::new();
    for level in 0..159usize {
        let claimed = (filler + (158 - level) * 5) as u32;
        bytes.push(0x9a);
        bytes.extend_from_slice(&claimed.to_be_bytes());
    }
    bytes.resize(bytes.len() + filler, 0);
    // As many objects, each claiming a key and a value for every two bytes.
    let mut objects = Vec::new();
    for level in 0..79usize {
        let claimed = ((filler + (78 - level) * 7) / 2) as u32;
        objects.push(0xba);
        objects.extend_from_slice(&claimed.to_be_bytes());
        objects.extend_from_slice(&[0x61, b'k']);
    }
    objects.resize(objects.len() + filler, 0);

    for input in [bytes, objects] {
        let before = ASKED.load(Ordering::Relaxed);
        assert!(cbor::read(&input).is_err());
        let asked = ASKED.load(Ordering::Relaxed) - before;
        // Reserving what's claimed asks for over a gigabyte here, thousands
        // of times the input. Reading what's there asks for some tens of
        // megabytes in all, as each one-byte item is a value of its own and
        // a list grows by doubling.
        assert!(
            asked < 512 * input.len(),
            "{asked} bytes asked for, to read {}",
            input.len()
        );
    }
}
