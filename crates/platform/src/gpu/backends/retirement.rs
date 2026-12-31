//! The last native owner knows when storage is safe to delete. Only the
//! executor knows when to pay the driver cost. Keep the two paths separate.
use std::{
    cell::RefCell,
    collections::VecDeque,
    ops::Deref,
    rc::{Rc, Weak},
};

/// Native objects normally use their Rust destructors. GL names additionally
/// need selection of the original context when released after executor exit.
pub trait Release: Sized {
    /// A selected batch permits uninterrupted dispatch on the issuing context.
    fn release(self, _selected: bool) {}
}

/// One native allocation, shared unchanged by versions and submitted uses.
pub struct Deferred<T: Release> {
    /// Taken exactly once on the final strong release.
    value: Option<T>,
    /// Private owners can outlive the executor without retaining its queue.
    queue: Weak<Queue<T>>,
}

impl<T: Release> Deref for Deferred<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.value.as_ref().unwrap()
    }
}

impl<T: Release> Drop for Deferred<T> {
    fn drop(&mut self) {
        let value = self.value.take().unwrap();
        if let Some(queue) = self.queue.upgrade() {
            // Publication reserved room for every outstanding owner. Nothing
            // here selects a context, allocates, or touches the submission list.
            queue.0.borrow_mut().ready.push_back(value);
        } else {
            value.release(false);
        }
    }
}

/// Space is reserved for all published allocations including those in flight.
struct Storage<T> {
    /// The prefix at entry belongs to this drain. Callbacks can add a suffix.
    ready: VecDeque<T>,
    /// Live plus ready. Always bounded by the capacity of ready.
    outstanding: usize,
}

/// Shared only for final drops, which can happen during context selection.
pub(super) struct Queue<T: Release>(RefCell<Storage<T>>);

impl<T: Release> Queue<T> {
    fn new() -> Rc<Self> {
        Rc::new(Self(RefCell::new(Storage { ready: VecDeque::new(), outstanding: 0 })))
    }

    /// Admit before publication. Roll back the native value on reservation failure.
    pub(super) fn own(self: &Rc<Self>, value: T) -> Result<Rc<Deferred<T>>, String> {
        let mut storage = self.0.borrow_mut();
        let extra = storage.outstanding - storage.ready.len() + 1;
        if let Err(error) = storage.ready.try_reserve(extra) {
            drop(storage);
            value.release(false);
            return Err(error.to_string());
        }
        storage.outstanding += 1;
        Ok(Rc::new(Deferred {
            value: Some(value),
            queue: Rc::downgrade(self),
        }))
    }

    fn pending(&self) -> usize {
        self.0.borrow().ready.len()
    }

    /// Release outside the borrow so dependent resources can retire in turn.
    fn drain(&self, count: usize, selected: bool) {
        for _ in 0..count {
            let mut storage = self.0.borrow_mut();
            let value = storage.ready.pop_front().unwrap();
            storage.outstanding -= 1;
            drop(storage);
            value.release(selected);
        }
    }
}

impl<T: Release> Drop for Queue<T> {
    /// Also cover partial construction and fields released after shutdown.
    fn drop(&mut self) {
        for value in self.0.get_mut().ready.drain(..) {
            value.release(false);
        }
    }
}

/// Executor-local destruction batches. Separate element widths avoid storing
/// an entire pipeline's worth of unused space for each idle buffer or sampler.
pub(super) struct Retirements<B: Release, I: Release, S: Release, P: Release> {
    /// Vertex, index, uniform and transfer backings.
    pub buffers: Rc<Queue<B>>,
    /// Sampled and renderable images.
    pub images: Rc<Queue<I>>,
    /// Sampling state.
    pub samplers: Rc<Queue<S>>,
    /// Programs and dependent layouts.
    pub pipelines: Rc<Queue<P>>,
}

impl<B: Release, I: Release, S: Release, P: Release> Default for Retirements<B, I, S, P> {
    fn default() -> Self {
        Self {
            buffers: Queue::new(),
            images: Queue::new(),
            samplers: Queue::new(),
            pipelines: Queue::new(),
        }
    }
}

impl<B: Release, I: Release, S: Release, P: Release> Retirements<B, I, S, P> {
    /// Snapshot every prefix before selection. The exclusive executor prevents
    /// another drain, while nested final releases can freely append to any queue.
    pub(super) fn drain(&mut self, select: impl FnOnce() -> Result<(), String>) -> Result<bool, String> {
        let counts = [self.buffers.pending(), self.images.pending(), self.samplers.pending(), self.pipelines.pending()];
        if counts == [0; 4] {
            return Ok(false);
        }
        let result = select();
        let selected = result.is_ok();
        self.buffers.drain(counts[0], selected);
        self.images.drain(counts[1], selected);
        self.samplers.drain(counts[2], selected);
        self.pipelines.drain(counts[3], selected);
        result.map(|()| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Record both batch releases and fallback releases without a real driver.
    struct Probe(Rc<RefCell<Vec<bool>>>);
    impl Release for Probe {
        fn release(self, selected: bool) {
            self.0.borrow_mut().push(selected);
        }
    }
    type Batches = Retirements<Probe, Probe, Probe, Probe>;

    #[test]
    fn completion_and_nested_releases_wait_for_their_own_batch() {
        let log = Rc::default();
        let probe = || Probe(Rc::clone(&log));
        let mut queues = Batches::default();
        let submitted = queues.buffers.own(probe()).unwrap();
        let last = submitted.clone();
        drop(submitted);
        assert!(!queues.drain(|| panic!("still in flight")).unwrap());

        let images: Vec<_> = (0..100).map(|_| queues.images.own(probe()).unwrap()).collect();
        let capacity = queues.images.0.borrow().ready.capacity();
        drop(images);
        assert_eq!(queues.images.0.borrow().ready.capacity(), capacity);
        assert!(log.borrow().is_empty());
        assert!(
            queues
                .drain(|| {
                    drop(last);
                    Ok(())
                })
                .unwrap()
        );
        assert_eq!(log.borrow().as_slice(), [true; 100]);
        assert_eq!(queues.buffers.pending(), 1);
        assert!(queues.drain(|| Err("lost".into())).is_err());
        assert_eq!(log.borrow()[100..], [false]);
        assert!(!queues.drain(|| panic!("already released")).unwrap());
    }

    #[test]
    fn executor_exit_releases_pending_and_detaches_late_owners() {
        let log = Rc::default();
        let queues = Batches::default();
        let late = queues.pipelines.own(Probe(Rc::clone(&log))).unwrap();
        drop(queues.samplers.own(Probe(Rc::clone(&log))).unwrap());
        drop(queues);
        assert_eq!(log.borrow().as_slice(), [false]);
        drop(late);
        assert_eq!(log.borrow().as_slice(), [false, false]);
    }
}
