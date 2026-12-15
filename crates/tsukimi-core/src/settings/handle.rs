//! Shared, observable settings.
//!
//! The previous build handed out one settings object backed by the desktop
//! settings daemon, which emitted a change signal per key. GPUI has no such
//! channel, so this type owns the value plus two ways to hear about edits:
//!
//! * [`SettingsHandle::changes`] returns a [`tokio::sync::watch`] receiver. The
//!   UI keeps one receiver per window and re-renders when a new snapshot lands.
//!   `watch` conflates: a burst of edits produces one repaint, which is what a
//!   renderer wants.
//! * [`SettingsHandle::subscribe`] registers a plain callback for callers that
//!   are not async, such as mpv option re-application.
//!
//! Neither knows anything about a UI toolkit. Nothing here holds a lock across a
//! callback or a channel send: the write happens under the lock, then the
//! notification is published after it is released, so a subscriber may call back
//! into the handle without deadlocking.

use std::{
    path::{
        Path,
        PathBuf,
    },
    sync::{
        Arc,
        RwLock,
        atomic::{
            AtomicU64,
            Ordering,
        },
    },
};

use tokio::sync::watch;

use super::Settings;
use crate::error::Result;

type Callback = Arc<dyn Fn(&Settings) + Send + Sync>;

/// A subscriber callback paired with the id that removes it.
struct Subscription {
    id: u64,
    callback: Callback,
}

/// Cheap-to-clone handle over a shared [`Settings`] value.
///
/// Cloning shares the same settings and the same subscriber list, so the window
/// layer can pass a handle to every view it builds.
#[derive(Clone)]
pub struct SettingsHandle {
    inner: Arc<Inner>,
}

struct Inner {
    settings: RwLock<Settings>,
    sender: watch::Sender<Settings>,
    subscribers: RwLock<Vec<Subscription>>,
    next_subscription: AtomicU64,
    /// Where [`SettingsHandle::save`] writes when no path is given.
    path: RwLock<PathBuf>,
    /// Serialises save-and-replace so two concurrent saves cannot interleave
    /// their temporary files.
    save_lock: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for SettingsHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingsHandle")
            .field("path", &self.path())
            .field("settings", &self.settings())
            .finish_non_exhaustive()
    }
}

impl SettingsHandle {
    /// Wraps an existing value, remembering where it came from.
    pub fn new(settings: Settings, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let (sender, _) = watch::channel(settings.clone());
        Self {
            inner: Arc::new(Inner {
                settings: RwLock::new(settings),
                sender,
                subscribers: RwLock::new(Vec::new()),
                next_subscription: AtomicU64::new(0),
                path: RwLock::new(path),
                save_lock: tokio::sync::Mutex::new(()),
            }),
        }
    }

    /// The persistent location this handle reads and writes.
    pub fn path(&self) -> PathBuf {
        self.inner
            .path
            .read()
            .map(|path| path.clone())
            .unwrap_or_default()
    }

    /// A consistent copy of the current settings.
    ///
    /// Returns a clone rather than a guard so callers never hold the lock while
    /// they render, and so GPUI state can keep a snapshot without `'static`
    /// trouble.
    pub fn settings(&self) -> Settings {
        self.inner
            .settings
            .read()
            .map(|settings| settings.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    /// Replaces every setting and notifies subscribers.
    pub fn replace(&self, settings: Settings) {
        self.write(|current| *current = settings);
    }

    /// Mutates the settings in place and notifies subscribers.
    ///
    /// This is the primitive every typed setter is built on: the closure runs
    /// under the write lock, then exactly one notification is emitted no matter
    /// how many fields it touched.
    pub fn update(&self, mutate: impl FnOnce(&mut Settings)) {
        self.write(mutate);
    }

    /// Loads from disk, installing the result as the current value.
    ///
    /// Returns `true` when defaults were substituted because the file was
    /// missing or unreadable. A successful load does not persist it: call
    /// [`SettingsHandle::save`] for that.
    pub fn reload(&self) -> bool {
        let path = self.path();
        let (settings, used_defaults) = Settings::load_or_default(&path);
        self.replace(settings);
        used_defaults
    }

    /// Writes the current value to the handle's path.
    pub async fn save(&self) -> Result<()> {
        let path = self.path();
        self.save_to(&path).await
    }

    /// Writes the current value to an explicit path.
    ///
    /// The snapshot is taken before acquiring the save lock, so an edit made
    /// during the write is published by its own notification rather than being
    /// silently dropped from disk.
    pub async fn save_to(&self, path: &Path) -> Result<()> {
        let snapshot = self.settings();
        let _guard = self.inner.save_lock.lock().await;
        snapshot.save(path)
    }

    /// A receiver that yields a new snapshot on every change.
    ///
    /// The receiver starts with the current value, so a caller can render
    /// immediately without a separate read.
    pub fn changes(&self) -> watch::Receiver<Settings> {
        self.inner.sender.subscribe()
    }

    /// Registers a callback invoked with each new snapshot, after the lock is
    /// released.
    ///
    /// The returned [`SubscriptionId`] removes it again; dropping it is not
    /// automatic, so views that come and go must keep the id and call
    /// [`SettingsHandle::unsubscribe`] on teardown.
    pub fn subscribe(
        &self, callback: impl Fn(&Settings) + Send + Sync + 'static,
    ) -> SubscriptionId {
        let id = self.inner.next_subscription.fetch_add(1, Ordering::Relaxed);
        let subscription = Subscription {
            id,
            callback: Arc::new(callback),
        };
        if let Ok(mut subscribers) = self.inner.subscribers.write() {
            subscribers.push(subscription);
        }
        SubscriptionId(id)
    }

    /// Removes a callback registered with [`SettingsHandle::subscribe`].
    pub fn unsubscribe(&self, id: SubscriptionId) {
        if let Ok(mut subscribers) = self.inner.subscribers.write() {
            subscribers.retain(|subscription| subscription.id != id.0);
        }
    }

    /// Applies `mutate`, then publishes the result to `watch` and to callbacks.
    fn write(&self, mutate: impl FnOnce(&mut Settings)) {
        // `RwLock` poisoning only happens if a mutator panicked mid-write. The
        // value is still structurally sound (a `Settings` clone either completed
        // or the panic happened before it was stored), so recovery is safe.
        let snapshot = {
            let mut guard = match self.inner.settings.write() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            mutate(&mut guard);
            guard.clone()
        };

        self.inner.sender.send_replace(snapshot.clone());

        let callbacks: Vec<Callback> = match self.inner.subscribers.read() {
            Ok(subscribers) => subscribers
                .iter()
                .map(|subscription| subscription.callback.clone())
                .collect(),
            Err(poisoned) => poisoned
                .into_inner()
                .iter()
                .map(|subscription| subscription.callback.clone())
                .collect(),
        };

        for callback in callbacks {
            callback(&snapshot);
        }
    }
}

impl Default for SettingsHandle {
    fn default() -> Self {
        Self::new(Settings::default(), Settings::default_path())
    }
}

/// Token identifying one registered callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionId(u64);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn update_publishes_once_to_watch_and_callbacks() {
        let handle = SettingsHandle::default();
        let receiver = handle.changes();

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let id = handle.subscribe(move |settings| {
            counter.fetch_add(1, Ordering::SeqCst);
            assert_eq!(settings.window.width, 1600);
        });

        handle.update(|settings| {
            settings.window.width = 1600;
            settings.window.height = 900;
        });

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(receiver.borrow().window.width, 1600);
        assert_eq!(handle.settings().window.height, 900);

        handle.unsubscribe(id);
        handle.update(|settings| settings.window.width = 640);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_callback_may_call_back_into_the_handle() {
        let handle = SettingsHandle::default();
        let reentrant = handle.clone();
        let once = Arc::new(std::sync::atomic::AtomicBool::new(true));
        handle.subscribe(move |_| {
            // Would deadlock if the write lock were still held. Guarded so the
            // nested update does not recurse forever.
            if once.swap(false, Ordering::SeqCst) {
                let _ = reentrant.settings();
                reentrant.update(|settings| settings.window.width = 42);
            }
        });

        handle.update(|settings| settings.window.height = 480);
        assert_eq!(handle.settings().window.width, 42);
    }
}
