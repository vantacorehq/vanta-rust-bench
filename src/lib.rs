//! Deterministic fixed-capacity atomic arena allocator.
//!
//! Provides a bump-style allocator backed by a fixed-size buffer and an
//! atomic cursor. Individual deallocations are no-ops; memory is reclaimed
//! only via an explicit `reset`.

use std::alloc::{alloc_zeroed, handle_alloc_error, GlobalAlloc, Layout};
use std::cell::UnsafeCell;
use std::fmt;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Allocation failure for the fixed-capacity arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllocError {
    Exhausted,
    AddressOverflow,
}

impl fmt::Display for AllocError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exhausted => f.write_str("arena capacity exhausted"),
            Self::AddressOverflow => f.write_str("arena address calculation overflowed"),
        }
    }
}

impl std::error::Error for AllocError {}

/// Fixed-capacity deterministic arena allocator.
///
/// `CAPACITY` is the total number of bytes the arena can hold.
/// Allocation is performed by atomically advancing a cursor and returning
/// a pointer into the internal buffer. Alignment is respected for every
/// request.
///
/// This type is intentionally simple:
/// - no free-list
/// - no individual reclamation
/// - reset is the only way to free memory
///
/// Safe for concurrent allocation (via `AtomicUsize` CAS), but the
/// provided benchmarks run single-threaded.
pub struct DeterministicAllocator<const CAPACITY: usize> {
    /// Backing storage. `UnsafeCell` allows interior mutability without
    /// requiring `&mut self` for allocation.
    storage: UnsafeCell<[u8; CAPACITY]>,
    /// Current offset from the start of the buffer.
    cursor: AtomicUsize,
}

// Safety: the allocator only exposes raw pointers obtained from its own
// fixed buffer. Concurrent access is synchronized by the atomic cursor.
unsafe impl<const CAPACITY: usize> Sync for DeterministicAllocator<CAPACITY> {}
unsafe impl<const CAPACITY: usize> Send for DeterministicAllocator<CAPACITY> {}

impl<const CAPACITY: usize> Default for DeterministicAllocator<CAPACITY> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const CAPACITY: usize> DeterministicAllocator<CAPACITY> {
    /// Creates a new empty arena.
    ///
    /// The backing buffer is zero-initialized.
    pub const fn new() -> Self {
        Self {
            storage: UnsafeCell::new([0u8; CAPACITY]),
            cursor: AtomicUsize::new(0),
        }
    }

    /// Heap-allocate an empty arena without building the buffer on the stack.
    ///
    /// `new()` is entirely zeroes (`[0u8; CAPACITY]` plus a zero cursor), so a
    /// zeroed heap allocation is a valid value. Use this for large capacities.
    pub fn boxed() -> Box<Self> {
        let layout = Layout::new::<Self>();
        assert!(
            layout.size() > 0,
            "zero-capacity arena has nothing to allocate"
        );
        unsafe {
            let ptr = alloc_zeroed(layout);
            if ptr.is_null() {
                handle_alloc_error(layout);
            }
            Box::from_raw(ptr.cast::<Self>())
        }
    }

    /// Returns the total capacity in bytes.
    #[inline]
    pub const fn capacity(&self) -> usize {
        CAPACITY
    }

    /// Returns the number of bytes currently reserved.
    #[inline]
    pub fn used(&self) -> usize {
        self.cursor.load(Ordering::Relaxed)
    }

    /// Resets the arena, making all previously allocated memory available
    /// again. Existing pointers become dangling after a reset.
    ///
    /// # Safety
    ///
    /// The caller must ensure that no outstanding pointers into the arena
    /// are used after this call, and that no allocation operation is running
    /// concurrently with the reset. Resetting while another allocation is in
    /// flight can cause two callers to receive overlapping memory ranges.
    #[inline]
    pub unsafe fn reset(&self) {
        self.cursor.store(0, Ordering::Release);
    }

    /// Attempts to allocate a block with the given layout.
    ///
    /// Returns `Ok(ptr)` on success or `Err(())` when the arena is exhausted.
    #[inline]
    pub fn allocate(&self, layout: Layout) -> Result<*mut u8, AllocError> {
        let size = layout.size();
        let align = layout.align();

        // Zero-sized allocations are allowed by the GlobalAlloc contract.
        if size == 0 {
            // Return a dangling but well-aligned non-null pointer.
            return Ok(align as *mut u8);
        }

        loop {
            let current = self.cursor.load(Ordering::Acquire);
            // Align the absolute address, not just the offset. The backing
            // array is only as aligned as the struct, so padding is the
            // distance from `base + current` up to the next aligned address.
            let base = self.storage.get() as usize;
            let start = base
                .checked_add(current)
                .ok_or(AllocError::AddressOverflow)?;
            let aligned_addr = start
                .checked_add(align - 1)
                .ok_or(AllocError::AddressOverflow)?
                & !(align - 1);
            let aligned = aligned_addr
                .checked_sub(base)
                .ok_or(AllocError::AddressOverflow)?;
            let new_cursor = aligned
                .checked_add(size)
                .ok_or(AllocError::AddressOverflow)?;

            if new_cursor > CAPACITY {
                return Err(AllocError::Exhausted);
            }

            // Try to claim the range.
            match self.cursor.compare_exchange_weak(
                current,
                new_cursor,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    // Safety: we just reserved [aligned, new_cursor) inside
                    // the fixed buffer, and the buffer lives as long as self.
                    let base_ptr = self.storage.get() as *mut u8;
                    return Ok(unsafe { base_ptr.add(aligned) });
                }
                Err(_) => continue,
            }
        }
    }
}

/// `GlobalAlloc` adapter.
///
/// `dealloc` is a no-op. This arena does not reclaim individual blocks and
/// does not rewind the cursor. The only way to reuse memory is
/// [`DeterministicAllocator::reset`].
unsafe impl<const CAPACITY: usize> GlobalAlloc for DeterministicAllocator<CAPACITY> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match self.allocate(layout) {
            Ok(ptr) => ptr,
            Err(_) => ptr::null_mut(),
        }
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {
        // No-op: individual deallocation does not reclaim or rewind.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::Layout;

    #[test]
    fn allocate_respects_alignment() {
        let arena = DeterministicAllocator::<4096>::new();
        for align in [1usize, 2, 8, 16, 64, 256] {
            let layout = Layout::from_size_align(24, align).unwrap();
            let ptr = arena.allocate(layout).expect("allocation");
            assert!(!ptr.is_null());
            assert_eq!(ptr as usize % align, 0, "pointer not aligned to {align}");
        }
    }

    #[test]
    fn used_advances() {
        let arena = DeterministicAllocator::<4096>::new();
        assert_eq!(arena.used(), 0);
        let layout = Layout::from_size_align(64, 8).unwrap();
        arena.allocate(layout).unwrap();
        let after_first = arena.used();
        assert!(
            after_first >= 64,
            "cursor {after_first} did not cover the block"
        );
        arena.allocate(layout).unwrap();
        assert!(arena.used() > after_first);
    }

    #[test]
    fn exhaustion_returns_err() {
        let arena = DeterministicAllocator::<128>::new();
        let layout = Layout::from_size_align(100, 1).unwrap();
        assert!(arena.allocate(layout).is_ok());
        assert_eq!(arena.allocate(layout), Err(AllocError::Exhausted));
    }

    #[test]
    fn reset_sets_used_to_zero() {
        let arena = DeterministicAllocator::<1024>::new();
        let layout = Layout::from_size_align(32, 8).unwrap();
        arena.allocate(layout).unwrap();
        assert!(arena.used() > 0);
        unsafe { arena.reset() };
        assert_eq!(arena.used(), 0);
    }

    #[test]
    fn sequential_allocs_do_not_overlap() {
        let arena = DeterministicAllocator::<4096>::new();
        let layout = Layout::from_size_align(64, 8).unwrap();
        let first = arena.allocate(layout).unwrap() as usize;
        let second = arena.allocate(layout).unwrap() as usize;
        assert_ne!(first, second);
        let (lo, hi) = if first < second {
            (first, second)
        } else {
            (second, first)
        };
        assert!(
            lo + layout.size() <= hi,
            "ranges overlap: {first:#x} and {second:#x}"
        );
    }

    #[test]
    fn concurrent_allocations_do_not_overlap() {
        use std::sync::Arc;
        use std::thread;

        const THREADS: usize = 8;
        const PER_THREAD: usize = 512;
        const BLOCK_SIZE: usize = 64;
        let arena = Arc::new(DeterministicAllocator::<{ THREADS * PER_THREAD * BLOCK_SIZE + 4096 }>::new());
        let layout = Layout::from_size_align(BLOCK_SIZE, 16).unwrap();
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                let arena = Arc::clone(&arena);
                thread::spawn(move || {
                    (0..PER_THREAD)
                        .map(|_| arena.allocate(layout).unwrap() as usize)
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut addresses: Vec<usize> = handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap())
            .collect();
        addresses.sort_unstable();
        assert_eq!(addresses.len(), THREADS * PER_THREAD);
        for pair in addresses.windows(2) {
            assert!(pair[1] - pair[0] >= BLOCK_SIZE, "overlapping allocations");
        }
    }

    #[test]
    fn zero_size_returns_dangling_aligned_pointer() {
        let arena = DeterministicAllocator::<64>::new();
        let layout = Layout::from_size_align(0, 16).unwrap();
        let ptr = arena.allocate(layout).unwrap();
        assert!(!ptr.is_null());
        assert_eq!(ptr as usize % 16, 0);
        assert_eq!(arena.used(), 0);
    }
}
