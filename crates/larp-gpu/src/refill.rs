//! Bounded upload heap growth, adapted from otormund's vodka #677 (a25f70de7d).
//! Keep the existing arena coordinator separate: making an arena can enter this one.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

struct Gate {
    owner: Option<ThreadId>,
    revision: u64,
}

pub(super) struct Refill {
    gate: Mutex<Gate>,
    // Minimum requested size since the last wake. Updated under gate,
    // read without locking on the common return path.
    smallest: AtomicU64,
    done: Condvar,
}

impl Refill {
    pub(super) const fn new() -> Self {
        Self {
            gate: Mutex::new(Gate {
                owner: None,
                revision: 0,
            }),
            smallest: AtomicU64::new(u64::MAX),
            done: Condvar::new(),
        }
    }

    /// Only an outer None means a miss. Drop the pool lock before returning
    /// from `take`, and publish the new heap and first reservation in `grow`.
    pub(super) fn get_or_grow<T>(
        &self,
        limit: Duration,
        len: u64,
        mut take: impl FnMut() -> Option<Option<T>>,
        grow: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        if let Some(result) = take() {
            return result;
        }
        let me = thread::current().id();
        let start = Instant::now();
        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(owner) = gate.owner {
            if owner == me || start.elapsed() >= limit {
                // Driver reentry and timeout still get one last pool check.
                drop(gate);
                return take().flatten();
            }
            let revision = gate.revision;
            self.smallest.fetch_min(len, Relaxed);
            drop(gate);

            // Register before rechecking under the pool lock. Earlier returns
            // are visible there, later ones change the revision before sleep.
            if let Some(result) = take() {
                return result;
            }
            let lock = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            (gate, _) = self
                .done
                .wait_timeout_while(lock, limit.saturating_sub(start.elapsed()), |g| {
                    g.revision == revision && g.owner.is_some()
                })
                .unwrap_or_else(|e| e.into_inner());
        }
        gate.owner = Some(me);
        drop(gate);
        let _owner = Permit(self);
        take().unwrap_or_else(grow)
    }

    /// After unlocking the pool, skip fragments too small for any waiter.
    /// A matching return can satisfy several requests of different sizes.
    pub(super) fn returned(&self, span: u64) {
        if span < self.smallest.load(Relaxed) {
            return;
        }
        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if span >= self.smallest.load(Relaxed) {
            self.smallest.store(u64::MAX, Relaxed);
            gate.revision = gate.revision.wrapping_add(1);
            self.done.notify_all();
        }
    }

    pub(super) fn begin(&self, limit: Duration) -> Option<Permit<'_>> {
        let me = thread::current().id();
        let gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if gate.owner == Some(me) {
            return None;
        }
        let (mut gate, _) = self
            .done
            .wait_timeout_while(gate, limit, |g| g.owner.is_some())
            .unwrap_or_else(|e| e.into_inner());
        if gate.owner.is_some() {
            return None;
        }
        gate.owner = Some(me);
        Some(Permit(self))
    }
}

pub(super) struct Permit<'a>(&'a Refill);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut gate = self.0.gate.lock().unwrap_or_else(|e| e.into_inner());
        gate.owner = None;
        gate.revision = gate.revision.wrapping_add(1);
        self.0.smallest.store(u64::MAX, Relaxed);
        self.0.done.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Barrier, mpsc};

    const LIMIT: Duration = Duration::from_secs(2);

    #[test]
    fn simultaneous_misses_reuse_the_first_heap() {
        const N: usize = 8;
        let missed = Barrier::new(N);
        let refill = Refill::new();
        let pieces = Mutex::new(Vec::new());
        let allocations = AtomicUsize::new(0);
        let mut offsets = thread::scope(|scope| {
            let workers: Vec<_> = (0..N)
                .map(|_| {
                    scope.spawn(|| {
                        let mut first = true;
                        refill
                            .get_or_grow(
                                LIMIT,
                                1,
                                || {
                                    let piece = pieces.lock().unwrap().pop();
                                    if first {
                                        first = false;
                                        missed.wait();
                                    }
                                    piece.map(Some)
                                },
                                || {
                                    allocations.fetch_add(1, Relaxed);
                                    // The creator reserves offset zero before publishing the rest.
                                    pieces.lock().unwrap().extend(1..N);
                                    Some(0)
                                },
                            )
                            .unwrap()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(allocations.load(Relaxed), 1);
        offsets.sort_unstable();
        assert_eq!(offsets, (0..N).collect::<Vec<_>>());
    }

    #[test]
    fn returned_pieces_wake_waiters_during_growth() {
        let refill = Refill::new();
        let owner = refill.begin(Duration::ZERO).unwrap();
        let pieces = Mutex::new(Vec::new());
        let (checked, misses) = mpsc::channel();
        let (send, results) = mpsc::channel();
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let result = refill.get_or_grow(
                        LIMIT * 4,
                        2,
                        || {
                            let piece = pieces.lock().unwrap().pop();
                            if piece.is_none() {
                                checked.send(()).unwrap();
                            }
                            piece.map(Some)
                        },
                        || panic!("must not race the owner"),
                    );
                    send.send(result).unwrap();
                });
            }
            // Both workers missed before registration and again afterwards.
            // A return can still race the transition into the condvar wait.
            for _ in 0..4 {
                misses.recv_timeout(LIMIT).unwrap();
            }
            refill.returned(1);
            assert_eq!(refill.gate.lock().unwrap().revision, 0);
            pieces.lock().unwrap().extend([1, 2]);
            refill.returned(4);
            let results = [results.recv_timeout(LIMIT), results.recv_timeout(LIMIT)];
            drop(owner);
            let mut got = results.map(|r| r.unwrap());
            got.sort_unstable();
            assert_eq!(got, [Some(1), Some(2)]);
        });
    }

    #[test]
    fn timeout_rechecks_space_and_preserves_the_original_owner() {
        let refill = Refill::new();
        let owner = refill.begin(Duration::ZERO).unwrap();
        thread::scope(|scope| {
            scope
                .spawn(|| {
                    let never = || panic!("unexpected second allocation");
                    assert_eq!(
                        refill.get_or_grow(Duration::ZERO, 1, || Some(Some(5)), never),
                        Some(5)
                    );
                    let mut attempts = [None, Some(Some(7))].into_iter();
                    assert_eq!(
                        refill.get_or_grow(Duration::ZERO, 1, || attempts.next().unwrap(), never),
                        Some(7)
                    );
                    assert_eq!(refill.get_or_grow(Duration::ZERO, 1, || None, never), None);
                    assert!(refill.begin(Duration::ZERO).is_none());
                })
                .join()
                .unwrap();
        });
        drop(owner);
        assert_eq!(
            refill.get_or_grow(Duration::ZERO, 1, || None, || Some(9)),
            Some(9)
        );
    }

    #[test]
    fn reentry_and_refusal_do_not_start_another_growth() {
        let refill = Refill::new();
        let made = refill.get_or_grow(
            LIMIT,
            1,
            || None,
            || {
                let nested = refill.get_or_grow(LIMIT, 1, || None, || panic!("recursive growth"));
                assert_eq!(nested, None::<usize>);
                assert!(refill.begin(Duration::ZERO).is_none());
                Some(3)
            },
        );
        assert_eq!(made, Some(3));
        assert_eq!(
            refill.get_or_grow(LIMIT, 1, || Some(None), || panic!("refused")),
            None::<usize>
        );
    }

    #[test]
    fn failed_growth_releases_the_next_request() {
        let refill = Refill::new();
        let (tx, rx) = mpsc::channel();
        thread::scope(|scope| {
            let mut next = None;
            let failed = refill.get_or_grow(
                LIMIT,
                1,
                || None,
                || {
                    let gate = &refill;
                    next = Some(scope.spawn(move || {
                        gate.get_or_grow(
                            LIMIT,
                            1,
                            || {
                                tx.send(()).unwrap();
                                None
                            },
                            || Some(1),
                        )
                    }));
                    rx.recv_timeout(LIMIT).unwrap();
                    None::<usize>
                },
            );
            assert_eq!(failed, None);
            assert_eq!(next.unwrap().join().unwrap(), Some(1));
        });
    }
}
