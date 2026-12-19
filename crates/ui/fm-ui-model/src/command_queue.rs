//! Bounded pending-command queue with adjacent replaceable-value coalescing.
//!
//! The queue keeps ordered operator commands lossless: only an adjacent pair
//! the caller explicitly reports as replaceable is merged. Saturation is a
//! typed error rather than a silent drop, so the shell and the worker share
//! one deterministic FIFO policy.

use std::collections::VecDeque;

/// The queue has no room for another command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueFull;

/// A bounded FIFO of pending commands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingQueue<T> {
    entries: VecDeque<T>,
    capacity: usize,
}

impl<T> PendingQueue<T> {
    /// Creates an empty queue that holds at most `capacity` commands.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    /// Number of queued commands.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the queue holds no commands.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Maximum number of queued commands.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// The queued commands, oldest first.
    #[must_use]
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> {
        self.entries.iter()
    }

    /// The oldest queued command.
    #[must_use]
    pub fn front(&self) -> Option<&T> {
        self.entries.front()
    }

    /// Removes and returns the oldest queued command.
    pub fn pop_front(&mut self) -> Option<T> {
        self.entries.pop_front()
    }

    /// Removes and yields every queued command, oldest first.
    pub fn drain(&mut self) -> impl Iterator<Item = T> + '_ {
        self.entries.drain(..)
    }

    /// Pushes `command`, first offering it to `coalesce` with the current
    /// tail. Returning `true` means the tail absorbed it and no capacity is
    /// consumed. A full queue returns [`QueueFull`] without changing state.
    ///
    /// # Errors
    ///
    /// Returns [`QueueFull`] when the command does not coalesce and the queue
    /// is already at capacity.
    pub fn push_with(
        &mut self,
        command: T,
        coalesce: impl FnOnce(&mut T, &T) -> bool,
    ) -> Result<(), QueueFull> {
        if let Some(tail) = self.entries.back_mut()
            && coalesce(tail, &command)
        {
            return Ok(());
        }
        if self.entries.len() >= self.capacity {
            return Err(QueueFull);
        }
        self.entries.push_back(command);
        Ok(())
    }

    /// Pushes `command` without coalescing.
    ///
    /// # Errors
    ///
    /// Returns [`QueueFull`] when the queue is at capacity.
    pub fn push(&mut self, command: T) -> Result<(), QueueFull> {
        self.push_with(command, |_, _| false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturation_is_typed_and_lossless() {
        let mut queue = PendingQueue::new(2);
        assert_eq!(queue.push(1), Ok(()));
        assert_eq!(queue.push(2), Ok(()));
        assert_eq!(queue.push(3), Err(QueueFull));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(queue.pop_front(), Some(1));
        assert_eq!(queue.push(3), Ok(()));
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), [2, 3]);
    }

    #[test]
    fn coalescing_only_touches_the_adjacent_tail() {
        let mut queue = PendingQueue::new(3);
        assert_eq!(queue.push(("a", 0)), Ok(()));
        assert_eq!(
            queue.push_with(("a", 1), |tail, incoming| {
                if tail.0 == incoming.0 {
                    tail.1 = incoming.1;
                    true
                } else {
                    false
                }
            }),
            Ok(())
        );
        assert_eq!(
            queue.push_with(("a", 2), |tail, incoming| {
                if tail.0 == incoming.0 {
                    tail.1 = incoming.1;
                    true
                } else {
                    false
                }
            }),
            Ok(())
        );
        // A full queue still accepts a coalescible command.
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.iter().copied().collect::<Vec<_>>(), [("a", 2)]);
        // Different values do not coalesce across the boundary.
        assert_eq!(queue.push(("b", 0)), Ok(()));
        assert_eq!(
            queue.push_with(("a", 3), |tail, incoming| {
                if tail.0 == incoming.0 {
                    tail.1 = incoming.1;
                    true
                } else {
                    false
                }
            }),
            Ok(())
        );
        assert_eq!(
            queue.iter().copied().collect::<Vec<_>>(),
            [("a", 2), ("b", 0), ("a", 3)]
        );
    }

    #[test]
    fn drain_preserves_fifo_order() {
        let mut queue = PendingQueue::new(4);
        for value in 1..=3 {
            assert_eq!(queue.push(value), Ok(()));
        }
        assert_eq!(queue.drain().collect::<Vec<_>>(), [1, 2, 3]);
        assert!(queue.is_empty());
    }
}
