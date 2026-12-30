//! Bounded concurrent lease pool over an embedded [`Store`].
//!
//! Enforces explicit admission limits (`max_waiters`) and monotonic wait timeouts,
//! returning [`StoreError::Overloaded`] (HTTP 429) or [`StoreError::Timeout`] (HTTP 504)
//! instead of unbounded queueing.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::store::Store;
use crate::wal::{StoreError, StoreFs};

struct PoolInner<F: StoreFs> {
    store: Option<Store<F>>,
    waiters: usize,
}

/// Bounded single-writer pool guarding a [`Store`] with explicit overload and timeout handling.
pub struct StorePool<F: StoreFs> {
    max_waiters: usize,
    state: Arc<(Mutex<PoolInner<F>>, Condvar)>,
}

impl<F: StoreFs> StorePool<F> {
    /// Creates a new pool allowing at most `max_waiters` queued callers waiting on the writer lease.
    pub fn new(store: Store<F>, max_waiters: usize) -> Self {
        Self {
            max_waiters,
            state: Arc::new((
                Mutex::new(PoolInner {
                    store: Some(store),
                    waiters: 0,
                }),
                Condvar::new(),
            )),
        }
    }

    /// Attempts to acquire the store lease immediately without blocking.
    pub fn try_acquire(&self) -> Result<StoreLease<'_, F>, StoreError> {
        let (mu, _) = &*self.state;
        let mut guard = mu
            .lock()
            .map_err(|_| StoreError::InvalidState("store pool mutex poisoned".into()))?;
        match guard.store.take() {
            Some(store) => Ok(StoreLease {
                pool: self,
                store: Some(store),
            }),
            None => Err(StoreError::Overloaded("store writer lease busy".into())),
        }
    }

    /// Acquires the store lease within `timeout`, rejecting excess callers with [`StoreError::Overloaded`].
    pub fn acquire_timeout(&self, timeout: Duration) -> Result<StoreLease<'_, F>, StoreError> {
        let deadline = Instant::now().checked_add(timeout);
        let (mu, cv) = &*self.state;
        let mut guard = mu
            .lock()
            .map_err(|_| StoreError::InvalidState("store pool mutex poisoned".into()))?;
        if let Some(store) = guard.store.take() {
            return Ok(StoreLease {
                pool: self,
                store: Some(store),
            });
        }
        if guard.waiters >= self.max_waiters {
            return Err(StoreError::Overloaded(format!(
                "store pool waiter queue saturated (max_waiters={})",
                self.max_waiters
            )));
        }
        guard.waiters += 1;
        loop {
            if let Some(store) = guard.store.take() {
                guard.waiters -= 1;
                return Ok(StoreLease {
                    pool: self,
                    store: Some(store),
                });
            }
            guard = match deadline {
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        guard.waiters -= 1;
                        return Err(StoreError::Timeout("store pool acquire timed out".into()));
                    }
                    cv.wait_timeout(guard, dl - now)
                        .map_err(|_| StoreError::InvalidState("store pool mutex poisoned".into()))?
                        .0
                }
                None => cv
                    .wait(guard)
                    .map_err(|_| StoreError::InvalidState("store pool mutex poisoned".into()))?,
            };
        }
    }

    /// Returns `(available, waiting)` counts for observability.
    pub fn stats(&self) -> (bool, usize) {
        let (mu, _) = &*self.state;
        let guard = mu.lock().unwrap_or_else(|p| p.into_inner());
        (guard.store.is_some(), guard.waiters)
    }

    fn return_store(&self, store: Store<F>) {
        let (mu, cv) = &*self.state;
        let mut guard = mu.lock().unwrap_or_else(|p| p.into_inner());
        guard.store = Some(store);
        cv.notify_one();
    }
}

/// Exclusive RAII lease returned by [`StorePool`].
pub struct StoreLease<'a, F: StoreFs> {
    pool: &'a StorePool<F>,
    store: Option<Store<F>>,
}

impl<F: StoreFs> Deref for StoreLease<'_, F> {
    type Target = Store<F>;
    fn deref(&self) -> &Self::Target {
        self.store.as_ref().expect("active store lease")
    }
}

impl<F: StoreFs> DerefMut for StoreLease<'_, F> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.store.as_mut().expect("active store lease")
    }
}

impl<F: StoreFs> Drop for StoreLease<'_, F> {
    fn drop(&mut self) {
        if let Some(store) = self.store.take() {
            self.pool.return_store(store);
        }
    }
}
