//! Fixed worker pool for accepted IPC connections.
//!
//! The protocol is one request per connection, and visualisation polls open a
//! connection dozens of times a second. Spawning an OS thread for every accept
//! turned that into steady thread creation and teardown; a small pool keeps the
//! concurrency bounded while each worker handles one stream at a time.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;

/// Connections waiting for a worker. Beyond this the accept loop blocks, which
/// leaves excess clients in the kernel backlog instead of growing memory.
const MAX_PENDING: usize = 64;

struct State<T> {
    items: VecDeque<T>,
    closed: bool,
}

struct Shared<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
    space: Condvar,
}

pub(super) struct WorkerPool<T> {
    shared: Arc<Shared<T>>,
    workers: Vec<JoinHandle<()>>,
}

impl<T: Send + 'static> WorkerPool<T> {
    /// Starts up to `workers` threads. Returns `None` only when no thread
    /// could be created, so a caller can report a startup error instead of
    /// queueing work nobody will drain.
    pub(super) fn new(
        name: &str,
        workers: usize,
        work: impl Fn(T) + Send + Sync + 'static,
    ) -> Option<Self> {
        let workers = workers.max(1);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                items: VecDeque::with_capacity(MAX_PENDING),
                closed: false,
            }),
            ready: Condvar::new(),
            space: Condvar::new(),
        });
        let work = Arc::new(work);
        let mut handles = Vec::with_capacity(workers);

        for index in 0..workers {
            let shared = shared.clone();
            let work = work.clone();
            let thread_name = if workers == 1 {
                name.to_string()
            } else {
                format!("{name}-{index}")
            };
            match std::thread::Builder::new()
                .name(thread_name)
                .spawn(move || worker_loop(&shared, work.as_ref()))
            {
                Ok(handle) => handles.push(handle),
                Err(error) => tracing::warn!("ipc worker {index}: {error}"),
            }
        }

        if handles.is_empty() {
            return None;
        }
        Some(Self {
            shared,
            workers: handles,
        })
    }

    pub(super) fn submit(&self, item: T) {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while state.items.len() >= MAX_PENDING && !state.closed {
            state = self
                .shared
                .space
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.closed {
            return;
        }
        state.items.push_back(item);
        drop(state);
        self.shared.ready.notify_one();
    }
}

impl<T> Drop for WorkerPool<T> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.closed = true;
        }
        self.shared.ready.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn next_item<T>(shared: &Shared<T>) -> Option<T> {
    let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if let Some(item) = state.items.pop_front() {
            drop(state);
            shared.space.notify_one();
            return Some(item);
        }
        if state.closed {
            return None;
        }
        state = shared
            .ready
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

fn worker_loop<T>(shared: &Shared<T>, work: &(dyn Fn(T) + Send + Sync)) {
    while let Some(item) = next_item(shared) {
        work(item);
    }
}

pub(super) fn worker_count() -> usize {
    std::thread::available_parallelism().map_or(4, |count| count.get().clamp(2, 8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn every_submitted_item_is_processed_by_a_bounded_worker_set() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let processed = Arc::new(AtomicUsize::new(0));
        let pool = {
            let active = active.clone();
            let peak = peak.clone();
            let processed = processed.clone();
            WorkerPool::new("ipc-test", 2, move |value: usize| {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(2));
                assert!(value < 8);
                processed.fetch_add(1, Ordering::SeqCst);
                active.fetch_sub(1, Ordering::SeqCst);
            })
            .expect("workers start")
        };

        for value in 0..8 {
            pool.submit(value);
        }
        drop(pool);

        assert_eq!(processed.load(Ordering::SeqCst), 8);
        let peak = peak.load(Ordering::SeqCst);
        assert!((1..=2).contains(&peak), "peak concurrency was {peak}");
    }
}
