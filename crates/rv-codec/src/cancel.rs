//! Event-driven cancellation token shared across async FFmpeg I/O and sync decoder callers.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tokio::sync::Notify;

#[derive(Debug)]
struct CancelInner {
    flag: AtomicBool,
    async_notify: Notify,
    sync_seq: AtomicU64,
    sync_waiters: AtomicUsize,
    sync_lock: Mutex<()>,
    sync_cvar: Condvar,
}

/// Cloneable event-driven cancel flag. Wakes async and sync waiters immediately without polling.
#[derive(Debug, Clone)]
pub struct DecodeCancelToken {
    inner: Arc<CancelInner>,
}

impl Default for DecodeCancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl DecodeCancelToken {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(CancelInner {
                flag: AtomicBool::new(false),
                async_notify: Notify::new(),
                sync_seq: AtomicU64::new(0),
                sync_waiters: AtomicUsize::new(0),
                sync_lock: Mutex::new(()),
                sync_cvar: Condvar::new(),
            }),
        }
    }

    pub fn cancel(&self) {
        if !self.inner.flag.swap(true, Ordering::AcqRel) {
            self.inner.async_notify.notify_waiters();
            self.inner.sync_seq.fetch_add(1, Ordering::SeqCst);
            if self.inner.sync_waiters.load(Ordering::SeqCst) > 0 {
                let _guard = self
                    .inner
                    .sync_lock
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                self.inner.sync_cvar.notify_all();
            }
        }
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.inner.flag.load(Ordering::Acquire)
    }

    pub async fn wait_cancelled(&self) {
        loop {
            let notified = self.inner.async_notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }

    #[inline]
    pub fn sync_seq(&self) -> u64 {
        self.inner.sync_seq.load(Ordering::Acquire)
    }

    #[inline]
    pub fn notify_sync_waiters(&self) {
        self.inner.sync_seq.fetch_add(1, Ordering::SeqCst);
        if self.inner.sync_waiters.load(Ordering::SeqCst) > 0 {
            let _guard = self
                .inner
                .sync_lock
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            self.inner.sync_cvar.notify_all();
        }
    }

    pub fn wait_sync_since(&self, seen_seq: u64, timeout: Duration) {
        struct WaiterGuard<'a>(&'a AtomicUsize);
        impl Drop for WaiterGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Release);
            }
        }
        if self.is_cancelled() || self.inner.sync_seq.load(Ordering::Acquire) != seen_seq {
            return;
        }
        let _waiter = WaiterGuard(&self.inner.sync_waiters);
        self.inner.sync_waiters.fetch_add(1, Ordering::SeqCst);
        if self.is_cancelled() || self.inner.sync_seq.load(Ordering::Acquire) != seen_seq {
            return;
        }
        let guard = self
            .inner
            .sync_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let _ = self
            .inner
            .sync_cvar
            .wait_timeout_while(guard, timeout, |_| {
                self.inner.sync_seq.load(Ordering::Acquire) == seen_seq && !self.is_cancelled()
            });
    }
}
