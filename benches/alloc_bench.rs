use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};

use std::alloc::{GlobalAlloc, Layout, System};
use std::thread;
use vanta_rust_bench::DeterministicAllocator;

const BATCH_SIZE: usize = 1024;
const ARENA_CAPACITY: usize = BATCH_SIZE * 128 + 4096;

static ARENA: DeterministicAllocator<ARENA_CAPACITY> = DeterministicAllocator::new();

fn allocation_layout() -> Layout {
    Layout::from_size_align(64, 8).expect("allocation layout must be valid")
}

fn benchmark_system(c: &mut Criterion) {
    let mut group = c.benchmark_group("allocator_comparison");

    group.throughput(Throughput::Elements(BATCH_SIZE as u64));

    group.bench_function("system_alloc_dealloc", |b| {
        b.iter(|| {
            let layout = allocation_layout();

            for _ in 0..BATCH_SIZE {
                let allocation = unsafe { System.alloc(layout) };

                assert!(!allocation.is_null(), "system allocator returned null");

                black_box(allocation);

                unsafe {
                    System.dealloc(allocation, layout);
                }
            }
        });
    });

    group.finish();
}

fn benchmark_arena(c: &mut Criterion) {
    let mut group = c.benchmark_group("allocator_comparison");

    group.throughput(Throughput::Elements(BATCH_SIZE as u64));

    group.bench_function("deterministic_arena_alloc_dealloc", |b| {
        b.iter(|| {
            // Deallocation is intentionally a no-op for this bump arena.
            // Reset inside each measured iteration so Criterion's batching
            // cannot exhaust the fixed capacity during warm-up or sampling.
            unsafe { ARENA.reset() };
            let layout = allocation_layout();

            for _ in 0..BATCH_SIZE {
                let allocation = unsafe { ARENA.alloc(layout) };
                assert!(!allocation.is_null(), "arena capacity exhausted");
                black_box(allocation);
                unsafe { ARENA.dealloc(allocation, layout) };
            }
        });
    });

    group.finish();
}

fn benchmark_system_concurrent(c: &mut Criterion) {
    const THREADS: usize = 8;
    const PER_THREAD: usize = 128;
    let mut group = c.benchmark_group("allocator_contention");
    group.throughput(Throughput::Elements((THREADS * PER_THREAD) as u64));

    group.bench_function("system_alloc_dealloc_8_threads", |b| {
        b.iter(|| {
            thread::scope(|scope| {
                let handles: Vec<_> = (0..THREADS)
                    .map(|_| {
                        scope.spawn(|| {
                            let layout = allocation_layout();
                            for _ in 0..PER_THREAD {
                                let allocation = unsafe { System.alloc(layout) };
                                assert!(!allocation.is_null(), "system allocator returned null");
                                black_box(allocation);
                                unsafe { System.dealloc(allocation, layout) };
                            }
                        })
                    })
                    .collect();
                for handle in handles {
                    handle.join().expect("system allocator worker panicked");
                }
            });
        });
    });

    group.finish();
}

fn benchmark_arena_concurrent(c: &mut Criterion) {
    const THREADS: usize = 8;
    const PER_THREAD: usize = 128;
    let mut group = c.benchmark_group("allocator_contention");
    group.throughput(Throughput::Elements((THREADS * PER_THREAD) as u64));

    group.bench_function("deterministic_arena_alloc_8_threads", |b| {
        b.iter(|| {
            // Reset only between iterations, never while worker allocations
            // are in flight. The arena has no per-object reclamation.
            unsafe { ARENA.reset() };
            thread::scope(|scope| {
                let handles: Vec<_> = (0..THREADS)
                    .map(|_| {
                        scope.spawn(|| {
                            let layout = allocation_layout();
                            for _ in 0..PER_THREAD {
                                let allocation =
                                    ARENA.allocate(layout).expect("arena capacity exhausted");
                                black_box(allocation);
                            }
                        })
                    })
                    .collect();
                for handle in handles {
                    handle.join().expect("arena allocator worker panicked");
                }
            });
        });
    });

    group.finish();
}

criterion_group!(
    benches,
    benchmark_system,
    benchmark_arena,
    benchmark_system_concurrent,
    benchmark_arena_concurrent
);

criterion_main!(benches);
