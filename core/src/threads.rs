//! Work on many things at once.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `f` for each of `all`, on up to `most` threads; what it gives, in the same order, and none where it panicked.
/// Once `is_over` says so, no more are begun: then the last ones are missing.
pub fn for_all<T: Sync, R: Send>(
    all: &[T],
    most: usize,
    is_over: impl Fn() -> bool + Sync,
    f: impl Fn(usize, &T) -> R + Sync,
) -> Vec<Option<R>> {
    let count = std::thread::available_parallelism().map_or(2, |n| n.get()).min(most).min(all.len());
    let next = AtomicUsize::new(0);
    let work = || {
        let mut out = vec![];
        while !is_over() {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(one) = all.get(at) else { break };
            out.push((at, catch_unwind(AssertUnwindSafe(|| f(at, one))).ok()));
        }
        out
    };
    let mut done: Vec<(usize, Option<R>)> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..count).map(|_| s.spawn(&work)).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap_or_default()).collect()
    });
    done.sort_unstable_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_of_them_in_order() {
        let all: Vec<usize> = (0..500).collect();
        assert_eq!(
            for_all(&all, 8, || false, |at, n| at + n),
            (0..500).map(|n| Some(2 * n)).collect::<Vec<_>>()
        );
        assert!(for_all(&all, 8, || true, |_, n| *n).is_empty());
        let count = AtomicUsize::new(0);
        let few = for_all(
            &all,
            1,
            || count.load(Ordering::Relaxed) > 9,
            |_, n| {
                count.fetch_add(1, Ordering::Relaxed);
                *n
            },
        );
        assert_eq!(few, (0..10).map(Some).collect::<Vec<_>>());
        // One that fails takes nothing with it, and the others keep their places.
        let some = for_all(&all[..5], 2, || false, |_, n| if *n == 2 { panic!("on purpose") } else { *n });
        assert_eq!(some, [Some(0), Some(1), None, Some(3), Some(4)]);
    }
}
