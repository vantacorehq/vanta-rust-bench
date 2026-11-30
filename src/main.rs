use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::time::Instant;
use vanta_rust_bench::DeterministicAllocator;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const ITERATIONS: usize = 100_000;
    const ARENA_SIZE: usize = ITERATIONS * 128;

    // The arena is ~12MB. `boxed` zero-fills it on the heap; `Box::new`
    // would materialize that array on the stack first.
    let arena = DeterministicAllocator::<ARENA_SIZE>::boxed();

    let layout = Layout::from_size_align(64, 8).expect("Invalid allocation layout");

    let start = Instant::now();

    for _ in 0..ITERATIONS {
        let ptr = black_box(unsafe { System.alloc(layout) });

        if ptr.is_null() {
            return Err("system allocator returned null".into());
        }

        unsafe {
            System.dealloc(ptr, layout);
        }
    }

    let system_elapsed = start.elapsed();

    let start = Instant::now();

    for _ in 0..ITERATIONS {
        black_box(arena.allocate(layout)?);
    }

    let arena_elapsed = start.elapsed();

    println!("VANTACORE SYSTEMS — ALLOCATION BENCHMARK");
    println!("Iterations:       {ITERATIONS}");
    println!("System allocator: {system_elapsed:?}");
    println!("Arena allocator:  {arena_elapsed:?}");
    println!("Arena used:       {} bytes", arena.used());
    println!("Arena capacity:   {} bytes", arena.capacity());
    println!("Timings are local measurements.");
    Ok(())
}
