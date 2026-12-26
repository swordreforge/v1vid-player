//! Small bounded scoped worker pool for independent read-only file work.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Runs independent per-item work on a bounded worker pool and returns the
/// results in input order. `max_workers` is clamped to available parallelism.
pub(crate) fn parallel_map_with<T, R>(
    items: &[T],
    max_workers: usize,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    parallel_map_progress(items, max_workers, work, |_| {})
}

/// Like [`parallel_map_with`], plus a main-thread completion callback that
/// receives the completed item index in completion order. Progress callbacks
/// therefore never need to be `Sync`.
pub(crate) fn parallel_map_progress<T, R>(
    items: &[T],
    max_workers: usize,
    work: impl Fn(&T) -> R + Sync,
    mut on_complete: impl FnMut(usize),
) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    if items.len() <= 1 {
        return items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let result = work(item);
                on_complete(index);
                result
            })
            .collect();
    }
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .clamp(1, max_workers.max(1))
        .min(items.len());
    if workers <= 1 {
        return items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let result = work(item);
                on_complete(index);
                result
            })
            .collect();
    }
    let next = AtomicUsize::new(0);
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut results: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let sender = sender.clone();
            let next = &next;
            let work = &work;
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else {
                        break;
                    };
                    if sender.send((index, work(item))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for (index, result) in receiver {
            results[index] = Some(result);
            on_complete(index);
        }
    });
    results
        .into_iter()
        .map(|result| result.expect("parallel worker missing result"))
        .collect()
}

/// Default 16-worker map used by organizer tag probes.
pub(crate) fn parallel_map<T, R>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    parallel_map_with(items, 16, work)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_input_order_and_reports_each_completion() {
        let items: Vec<usize> = (0..64).collect();
        let mut completed = Vec::new();
        let results = parallel_map_progress(
            &items,
            4,
            |value| {
                std::thread::yield_now();
                value * 2
            },
            |index| completed.push(index),
        );
        assert_eq!(
            results,
            items.iter().map(|value| value * 2).collect::<Vec<_>>()
        );
        completed.sort_unstable();
        assert_eq!(completed, items);
    }

    #[test]
    fn handles_empty_and_single_inputs() {
        let empty: Vec<usize> = Vec::new();
        let mut completed = 0usize;
        let results = parallel_map_progress(&empty, 4, |value| *value, |_| completed += 1);
        assert!(results.is_empty());
        assert_eq!(completed, 0);
        let one = [7usize];
        let results = parallel_map_progress(&one, 4, |value| *value + 1, |_| completed += 1);
        assert_eq!(results, vec![8]);
        assert_eq!(completed, 1);
    }
}
