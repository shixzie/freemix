//! Narrow UI wakeup notification used by the worker, mailbox, and device
//! readers.
//!
//! The shell adapts its own event loop to this trait; nothing below the
//! presentation layer names `egui` or `eframe`.

use std::sync::Arc;

/// A thread-safe request for the presentation loop to draw another frame.
pub(crate) trait RepaintSignal: Send + Sync {
    /// Wakes the selected shell.
    fn request_repaint(&self);
}

/// Shared repaint signal passed to Studio worker and device threads.
pub(crate) type Repaint = Arc<dyn RepaintSignal>;

/// A deterministic counter used by headless tests.
#[cfg(test)]
pub(crate) struct CountingRepaint {
    count: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl CountingRepaint {
    /// Creates a signal and the counter it increments.
    pub(crate) fn pair() -> (Repaint, Arc<std::sync::atomic::AtomicUsize>) {
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let signal = Arc::new(Self {
            count: Arc::clone(&count),
        });
        (signal, count)
    }
}

#[cfg(test)]
impl RepaintSignal for CountingRepaint {
    fn request_repaint(&self) {
        self.count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}
