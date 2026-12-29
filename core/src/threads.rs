//! Work on many things at once.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `f` for each of `all`, on up to `most` threads; what it gives, in the same order, and none where it panicked.
/// Once `is_over` says so, no more are begun: then the last ones are missing.
pub fn process_in_parallel<T: Sync, R: Send>(
    items: &[T],
    max_threads: usize,
    should_stop: impl Fn() -> bool + Sync,
    process_item: impl Fn(usize, &T) -> R + Sync,
) -> Vec<Option<R>> {
    let thread_count =
        std::thread::available_parallelism().map_or(2, |cores| cores.get()).min(max_threads).min(items.len());
    let next_index = AtomicUsize::new(0);
    let run_worker = || {
        let mut results = vec![];
        while !should_stop() {
            let index = next_index.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break };
            results.push((index, catch_unwind(AssertUnwindSafe(|| process_item(index, item))).ok()));
        }
        results
    };
    let mut indexed_results: Vec<(usize, Option<R>)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..thread_count).map(|_| scope.spawn(&run_worker)).collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap_or_default()).collect()
    });
    indexed_results.sort_unstable_by_key(|(at, _)| *at);
    indexed_results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_come_in_order() {
        let numbers: Vec<usize> = (0..500).collect();
        assert_eq!(
            process_in_parallel(&numbers, 8, || false, |index, number| index + number),
            (0..500).map(|number| Some(2 * number)).collect::<Vec<_>>()
        );
        assert!(process_in_parallel(&numbers, 8, || true, |_, number| *number).is_empty());
        let done_count = AtomicUsize::new(0);
        let first_results = process_in_parallel(
            &numbers,
            1,
            || done_count.load(Ordering::Relaxed) > 9,
            |_, number| {
                done_count.fetch_add(1, Ordering::Relaxed);
                *number
            },
        );
        assert_eq!(first_results, (0..10).map(Some).collect::<Vec<_>>());
        // One that fails takes nothing with it, and the others keep their places.
        let some = process_in_parallel(
            &numbers[..5],
            2,
            || false,
            |_, n| if *n == 2 { panic!("on purpose") } else { *n },
        );
        assert_eq!(some, [Some(0), Some(1), None, Some(3), Some(4)]);
    }
}
