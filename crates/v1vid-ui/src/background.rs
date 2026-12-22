//! Work that must not run on the UI thread, delivered back as a message.
//!
//! Periodic snapshot polls and short IPC calls share one small pool of
//! long-lived worker threads (`task`), so a 5 Hz poll does not create and
//! destroy an OS thread on every tick. One-off heavy preparation (`receiver`,
//! used by cover decoding and font enumeration) keeps its own thread because a
//! slow decode must not occupy a slot the poller needs.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, LazyLock, Mutex};

use iced::Task;
use iced::futures::channel::mpsc;

/// Upper bound on concurrent IPC/snapshot workers. The serialized write queues
/// need at most three and periodic reads add one each, so eight leaves room for
/// slow daemon calls without ever growing with the tick rate.
const POOL_WORKERS: usize = 8;

type Job = Box<dyn FnOnce() + Send + 'static>;

struct Pool {
    inner: Arc<PoolInner>,
}

struct PoolInner {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

static POOL: LazyLock<Pool> = LazyLock::new(|| Pool::new(POOL_WORKERS));

impl Pool {
    fn new(workers: usize) -> Self {
        let inner = Arc::new(PoolInner {
            jobs: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
        });

        for index in 0..workers {
            let inner = Arc::clone(&inner);
            std::thread::Builder::new()
                .name(format!("v1vid-ipc-{index}"))
                .spawn(move || worker(inner))
                .expect("spawn background worker");
        }

        Self { inner }
    }

    fn spawn(&self, job: Job) {
        let mut jobs = self
            .inner
            .jobs
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        jobs.push_back(job);
        self.inner.ready.notify_one();
    }
}

fn worker(inner: Arc<PoolInner>) {
    loop {
        let job = {
            let mut jobs = inner.jobs.lock().unwrap_or_else(|error| error.into_inner());
            loop {
                if let Some(job) = jobs.pop_front() {
                    break job;
                }
                jobs = inner
                    .ready
                    .wait(jobs)
                    .unwrap_or_else(|error| error.into_inner());
            }
        };

        // A panic in one request must not shrink the pool for the rest of the
        // process; the detached thread it used to run on simply died.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
    }
}

/// Runs `work` on a dedicated worker thread. Its single result arrives on the
/// returned receiver, which then ends.
pub fn receiver<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> mpsc::UnboundedReceiver<T> {
    let (sender, receiver) = mpsc::unbounded();

    std::thread::spawn(move || {
        let _ = sender.unbounded_send(work());
    });

    receiver
}

/// Submits `work` to the shared worker pool and turns its single result into a
/// message.
pub fn task<T: Send + 'static, M: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    message: fn(T) -> M,
) -> Task<M> {
    Task::run(pooled_receiver(work), message)
}

fn pooled_receiver<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> mpsc::UnboundedReceiver<T> {
    let (sender, receiver) = mpsc::unbounded();
    POOL.spawn(Box::new(move || {
        let _ = sender.unbounded_send(work());
    }));
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    use iced::futures::StreamExt;

    #[test]
    fn pooled_tasks_reuse_a_bounded_set_of_worker_threads() {
        let tasks = POOL_WORKERS * 4;
        let receivers: Vec<_> = (0..tasks)
            .map(|_| pooled_receiver(|| std::thread::current().id()))
            .collect();

        let ids: HashSet<_> = receivers
            .into_iter()
            .map(|mut receiver| {
                iced::futures::executor::block_on(receiver.next())
                    .expect("background worker result")
            })
            .collect();

        assert!(!ids.is_empty());
        assert!(
            ids.len() <= POOL_WORKERS,
            "{} distinct threads for {tasks} tasks",
            ids.len()
        );
    }

    #[test]
    fn a_panicking_task_does_not_stall_later_tasks() {
        let failed = pooled_receiver(|| -> u8 { panic!("expected test panic") });
        let mut failed = failed;
        assert!(iced::futures::executor::block_on(failed.next()).is_none());

        let mut ok = pooled_receiver(|| 7_u8);
        assert_eq!(iced::futures::executor::block_on(ok.next()), Some(7));
    }
}
