//! The per-key storage of the in-memory stores, with eviction of the keys no longer seen.

use dashmap::{DashMap, mapref::one::RefMut};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// State kept for a key
pub(super) trait Entry {
    /// When the key was last active, in the time unit of its limiter
    fn last_active(&self) -> u64;
}

/// Entries by partition key.
///
/// An entry idle for longer than the grace period is dropped when its key is checked again,
/// and by a sweep of the whole map, which is what releases the keys that never come back.
///
/// There is no background task: a sweep is run by the first check after it is due, which is
/// one grace period after the previous sweep, or `min_interval` if that is longer. While
/// checks go on, an idle entry is therefore kept for about two such intervals at most. The
/// grace period of a sweep is the longest one that a check has come with so far. A limiter
/// that shares the storage counts only after its first check.
#[derive(Debug)]
pub(super) struct Storage<E> {
    entries: DashMap<u64, E>,

    /// When the next sweep is due
    next_sweep: AtomicU64,

    /// The longest grace period a check came with: limiters that share a store may differ in
    /// it, and a sweep by one must not drop what another still needs
    grace: AtomicU64,

    /// The shortest time between two sweeps, however short the grace period is
    min_interval: u64,
}

impl<E: Entry> Storage<E> {
    /// Creates an empty storage, swept no more often than every `min_interval`
    pub(super) fn new(min_interval: u64) -> Self {
        Self {
            entries: DashMap::new(),
            next_sweep: AtomicU64::new(0),
            grace: AtomicU64::new(0),
            min_interval,
        }
    }

    /// Returns the entry of `key`, made by `init` if there is none or it has been idle for
    /// longer than `grace`
    #[inline]
    pub(super) fn entry(
        &self,
        key: u64,
        now: u64,
        grace: u64,
        init: impl FnOnce() -> E,
    ) -> RefMut<'_, u64, E> {
        if self.grace.load(Relaxed) < grace {
            self.grace.fetch_max(grace, Relaxed);
        }

        // Before any entry is borrowed: a sweep locks every shard in turn
        let due = self.next_sweep.load(Relaxed);
        if now >= due {
            self.sweep(now, due);
        }

        match self.entries.entry(key) {
            dashmap::Entry::Occupied(mut entry) => {
                if is_stale(entry.get(), now, grace) {
                    entry.insert(init());
                }
                entry.into_ref()
            }
            dashmap::Entry::Vacant(entry) => entry.insert(init()),
        }
    }

    /// Drops every stale entry, unless another check has taken the sweep `due` on itself
    #[cold]
    fn sweep(&self, now: u64, due: u64) {
        let grace = self.grace.load(Relaxed);
        let next = now.saturating_add(grace.max(self.min_interval));
        if self
            .next_sweep
            .compare_exchange(due, next, Relaxed, Relaxed)
            .is_err()
        {
            return;
        }

        self.entries.retain(|_, entry| !is_stale(entry, now, grace));

        // The entries are stored in the table itself, so removing them frees nothing until
        // the table shrinks. One that is still a quarter full is left as it is
        if self.entries.len() < self.entries.capacity() / 4 {
            self.entries.shrink_to_fit();
        }
    }

    /// How many keys are stored
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[inline]
fn is_stale<E: Entry>(entry: &E, now: u64, grace: u64) -> bool {
    now.saturating_sub(entry.last_active()) > grace
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Seen(u64);

    impl Entry for Seen {
        fn last_active(&self) -> u64 {
            self.0
        }
    }

    fn touch(storage: &Storage<Seen>, key: u64, now: u64, grace: u64) {
        storage.entry(key, now, grace, || Seen(now)).0 = now;
    }

    #[test]
    fn it_drops_keys_that_never_come_back() {
        let storage = Storage::new(1);
        (0..10_000).for_each(|key| touch(&storage, key, 100, 10));
        let grown = storage.entries.capacity();

        touch(&storage, u64::MAX, 111, 10);

        assert_eq!(storage.len(), 1);
        assert!(storage.entries.capacity() < grown / 4);
    }

    #[test]
    fn it_keeps_active_keys() {
        let storage = Storage::new(1);
        touch(&storage, 1, 100, 10);
        touch(&storage, 2, 100, 10);
        touch(&storage, 1, 105, 10);

        touch(&storage, 3, 111, 10);

        assert!(storage.entries.contains_key(&1));
        assert!(!storage.entries.contains_key(&2));
    }

    #[test]
    fn it_sweeps_once_per_grace_period() {
        let storage = Storage::new(1);
        touch(&storage, 1, 100, 10);
        // Taken by this check: the next one is due at 120
        touch(&storage, 2, 110, 10);

        touch(&storage, 3, 119, 10);
        assert_eq!(storage.len(), 3);

        touch(&storage, 3, 120, 10);
        assert_eq!(storage.len(), 2);
    }

    #[test]
    fn it_does_not_sweep_more_often_than_min_interval() {
        let storage = Storage::new(50);
        touch(&storage, 1, 100, 0);

        touch(&storage, 2, 149, 0);
        assert_eq!(storage.len(), 2);

        touch(&storage, 2, 150, 0);
        assert_eq!(storage.len(), 1);
    }

    #[test]
    fn it_sweeps_by_the_longest_grace_period() {
        let storage = Storage::new(1);
        touch(&storage, 1, 100, 1000);

        touch(&storage, 2, 1100, 10);

        assert!(storage.entries.contains_key(&1));
    }

    #[test]
    fn it_replaces_a_stale_entry_between_sweeps() {
        let storage = Storage::new(1);
        // Puts the next sweep off to 1100, so that only the check itself can replace the entry
        touch(&storage, 1, 100, 1000);
        touch(&storage, 2, 100, 10);

        assert_eq!(storage.entry(2, 110, 10, || Seen(110)).0, 100);
        assert_eq!(storage.entry(2, 111, 10, || Seen(111)).0, 111);
    }

    #[test]
    fn it_survives_concurrent_checks_and_sweeps() {
        let storage = Storage::new(1);
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let storage = &storage;
                scope.spawn(move || {
                    (0..20_000).for_each(|i| touch(storage, i * 8 + thread, i / 100, 5));
                });
            }
        });

        touch(&storage, 0, 1_000, 5);

        assert_eq!(storage.len(), 1);
    }
}
