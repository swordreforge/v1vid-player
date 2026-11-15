//! Work that must not run on the UI thread, delivered back as a message.

use iced::Task;
use iced::futures::channel::mpsc;

/// Runs `work` on a worker thread. Its single result arrives on the returned
/// receiver, which then ends.
pub fn receiver<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> mpsc::UnboundedReceiver<T> {
    let (sender, receiver) = mpsc::unbounded();

    std::thread::spawn(move || {
        let _ = sender.unbounded_send(work());
    });

    receiver
}

/// Runs `work` on a worker thread and turns its result into a message.
pub fn task<T: Send + 'static, M: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    message: fn(T) -> M,
) -> Task<M> {
    Task::run(receiver(work), message)
}
