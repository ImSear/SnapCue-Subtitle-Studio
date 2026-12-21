//! Wakes the interface when a background thread has something new for it.
//!
//! The interface only draws when something changes. Threads that publish results (decoded pictures, subtitle layers,
//! errors, a forwarded file) call [`wake`] right after publishing, so the next frame is drawn at once instead of the
//! interface polling on a timer. The application registers the hook with [`set_waker`]; before that, and in the tests of
//! the lower crates, [`wake`] does nothing.

use std::sync::{Arc, RwLock};

type Waker = Arc<dyn Fn() + Send + Sync>;

static WAKER: RwLock<Option<Waker>> = RwLock::new(None);

/// Registers the function that asks the interface for a new frame (the last call wins).
pub fn set_waker(waker: impl Fn() + Send + Sync + 'static) {
    if let Ok(mut slot) = WAKER.write() {
        *slot = Some(Arc::new(waker));
    }
}

/// Asks the interface for a new frame. Cheap and safe from any thread.
pub fn wake() {
    let waker = WAKER.read().ok().and_then(|slot| slot.clone());
    if let Some(waker) = waker {
        waker();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn wake_calls_the_registered_hook() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        wake();
        set_waker(|| {
            CALLS.fetch_add(1, Ordering::SeqCst);
        });
        wake();
        wake();
        assert!(CALLS.load(Ordering::SeqCst) >= 2);
    }
}
