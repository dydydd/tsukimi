//! Bounded, process-local cache for the browsing screens.
//!
//! The GTK build kept a JSON cache on disk (`fetch_with_cache` in its
//! `utils.rs`) and had a policy per shelf. This port needs the part users
//! actually notice — coming back to Home must show the previous screen
//! immediately and refresh behind it — without a second persistence format that
//! could outlive an account switch.
//!
//! # What is stored
//!
//! Values are [`Arc`]s, so reading a cached shelf is a pointer clone rather than
//! a copy of every `MediaItem`. Nothing here stores a token: the client already
//! keeps credentials, and a `MediaItem` only carries server-relative image
//! metadata.
//!
//! # Invalidation
//!
//! * [`LibraryCache::clear`] drops every entry and bumps [`LibraryCache::epoch`].
//!   The session calls it whenever the active account or server changes, and
//!   screens call it after a watched/favourite change or an explicit reload.
//! * Every entry also expires after a short TTL. A stale shelf therefore never
//!   becomes the permanent answer when a view misses an invalidation.
//! * The map is bounded; inserting past the cap evicts the oldest entry.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        Mutex,
        atomic::{
            AtomicU64,
            Ordering,
        },
    },
    time::{
        Duration,
        Instant,
    },
};

use futures_util::lock::{
    Mutex as AsyncMutex,
    MutexGuard as AsyncMutexGuard,
};
use tsukimi_core::models::{
    MediaItem,
    View,
};

/// Upper bound on cached shelves/items. A session can browse hundreds of
/// details, so this is a cap rather than "one per screen".
const MAX_ENTRIES: usize = 256;
/// Shelf data changes when something is watched; keep it long enough to make a
/// back-navigation instant, short enough that a missed invalidation self-heals.
const SHELF_TTL: Duration = Duration::from_secs(5 * 60);
/// Detail pages are more expensive to build (item, seasons, tracks), so they
/// live a little longer. Their play state is covered by the same TTL.
const DETAIL_TTL: Duration = Duration::from_secs(10 * 60);

/// A list-shaped cache entry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ShelfKey {
    Resume,
    NextUp {
        merged: bool,
    },
    Latest(String),
    Seasons(String),
    Episodes {
        series_id: String,
        season_id: String,
    },
    SeriesNextUp(String),
    Similar(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Libraries,
    Shelf(ShelfKey),
    Detail(String),
}

#[derive(Clone)]
enum Value {
    Libraries(Arc<Vec<View>>),
    Items(Arc<[MediaItem]>),
    Item(Arc<MediaItem>),
}

struct Entry {
    value: Value,
    stored: Instant,
    ttl: Duration,
}

impl Entry {
    fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.stored) > self.ttl
    }
}

/// The cache owned by a [`super::data::Session`].
#[derive(Default)]
pub struct LibraryCache {
    entries: Mutex<HashMap<Key, Entry>>,
    epoch: AtomicU64,
    /// Serializes `Views` listings. The shell needs the library ids for its
    /// shortcuts and Home needs the same list for its cards; without this lock
    /// both issue one request on the first frame of a session. The second
    /// caller waits here and then reads the entry the first one stored.
    libraries_flight: AsyncMutex<()>,
}

impl std::fmt::Debug for LibraryCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LibraryCache")
            .field("entries", &self.len())
            .field("epoch", &self.epoch())
            .finish()
    }
}

impl LibraryCache {
    /// Monotonic generation used by caches that need to notice a clear without
    /// cloning every cached value.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    /// Drops everything and invalidates derived caches (image URL templates).
    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
        self.epoch.fetch_add(1, Ordering::Relaxed);
        tracing::debug!("library cache cleared");
    }

    /// Number of live entries, for tests and diagnostics.
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .map(|entries| entries.len())
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn libraries(&self) -> Option<Arc<Vec<View>>> {
        match self.get(&Key::Libraries) {
            Some(Value::Libraries(libraries)) => Some(libraries),
            _ => None,
        }
    }

    pub fn put_libraries(&self, libraries: Arc<Vec<View>>) {
        self.insert(Key::Libraries, Value::Libraries(libraries), SHELF_TTL);
    }

    /// Holds the one-at-a-time slot for a library listing.
    ///
    /// Callers re-check [`LibraryCache::libraries`] after acquiring it: the
    /// caller that got here first may already have stored the answer.
    pub async fn lock_libraries(&self) -> AsyncMutexGuard<'_, ()> {
        self.libraries_flight.lock().await
    }

    pub fn items(&self, key: &ShelfKey) -> Option<Arc<[MediaItem]>> {
        match self.get(&Key::Shelf(key.clone())) {
            Some(Value::Items(items)) => Some(items),
            _ => None,
        }
    }

    /// How long ago the libraries list was stored, or `None` when it is not
    /// cached (or has expired).
    ///
    /// Screens use this instead of remembering when *they* last fetched: a view
    /// is remounted on every navigation, so a per-view timestamp says "never" on
    /// the way back and turns a cache hit into a refetch. The age belongs to the
    /// data, which outlives the view.
    pub fn libraries_age(&self) -> Option<Duration> {
        self.age(&Key::Libraries)
    }

    /// How long ago the shelf was stored, or `None` when it is not cached.
    pub fn shelf_age(&self, key: &ShelfKey) -> Option<Duration> {
        self.age(&Key::Shelf(key.clone()))
    }

    /// How long ago the detail item was stored, or `None` when it is not cached.
    pub fn item_age(&self, item_id: &str) -> Option<Duration> {
        self.age(&Key::Detail(item_id.to_owned()))
    }

    pub fn put_items(&self, key: ShelfKey, items: Arc<[MediaItem]>) {
        self.insert(Key::Shelf(key), Value::Items(items), SHELF_TTL);
    }

    /// Drops one shelf, for a mode change that makes the old answer wrong (a
    /// merged progress row replaced by the separate shelves, or the reverse).
    pub fn remove_items(&self, key: &ShelfKey) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(&Key::Shelf(key.clone()));
        }
    }

    pub fn item(&self, item_id: &str) -> Option<Arc<MediaItem>> {
        match self.get(&Key::Detail(item_id.to_owned())) {
            Some(Value::Item(item)) => Some(item),
            _ => None,
        }
    }

    pub fn put_item(&self, item: Arc<MediaItem>) {
        self.insert(Key::Detail(item.id.clone()), Value::Item(item), DETAIL_TTL);
    }

    fn get(&self, key: &Key) -> Option<Value> {
        let now = Instant::now();
        let mut entries = self.entries.lock().ok()?;
        let expired = entries.get(key).is_some_and(|entry| entry.expired(now));
        if expired {
            entries.remove(key);
            return None;
        }
        entries.get(key).map(|entry| entry.value.clone())
    }

    /// Age of a live entry, or `None` when it is missing or expired.
    ///
    /// Reads do not refresh the timestamp: the TTL measures the data's age, not
    /// the last time somebody looked at it.
    fn age(&self, key: &Key) -> Option<Duration> {
        let now = Instant::now();
        let entries = self.entries.lock().ok()?;
        let entry = entries.get(key)?;
        (!entry.expired(now)).then(|| now.saturating_duration_since(entry.stored))
    }

    fn insert(&self, key: Key, value: Value, ttl: Duration) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let now = Instant::now();
        // Expired entries must not count against the cap; otherwise a long
        // session evicts useful data while keeping entries nobody can read.
        entries.retain(|_, entry| !entry.expired(now));
        if entries.len() >= MAX_ENTRIES && !entries.contains_key(&key) {
            if let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.stored)
                .map(|(key, _)| key.clone())
            {
                entries.remove(&oldest);
            }
        }
        entries.insert(
            key,
            Entry {
                value,
                stored: now,
                ttl,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> MediaItem {
        MediaItem {
            id: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn shelves_round_trip_without_copying_the_items() {
        let cache = LibraryCache::default();
        let items: Arc<[MediaItem]> = Arc::from(vec![item("a")]);
        cache.put_items(ShelfKey::Resume, Arc::clone(&items));

        let read = cache.items(&ShelfKey::Resume).expect("cached");
        assert!(Arc::ptr_eq(&items, &read), "a read is a pointer clone");

        // A different shelf and a different merge mode are different entries.
        assert!(cache.items(&ShelfKey::NextUp { merged: false }).is_none());
        assert!(cache.items(&ShelfKey::Latest("lib".into())).is_none());

        // A mode change drops the entry it replaced.
        cache.remove_items(&ShelfKey::Resume);
        assert!(cache.items(&ShelfKey::Resume).is_none());
    }

    #[test]
    fn clear_invalidates_and_bumps_the_epoch() {
        let cache = LibraryCache::default();
        cache.put_item(Arc::new(item("one")));
        let before = cache.epoch();
        assert!(cache.item("one").is_some());

        cache.clear();
        assert!(cache.item("one").is_none());
        assert!(cache.epoch() > before, "derived caches must notice");
    }

    #[test]
    fn an_expired_entry_is_not_served() {
        let now = Instant::now();
        let cache = LibraryCache::default();
        {
            let mut entries = cache.entries.lock().unwrap();
            entries.insert(
                Key::Detail("old".into()),
                Entry {
                    value: Value::Item(Arc::new(item("old"))),
                    stored: now - Duration::from_secs(11 * 60),
                    ttl: DETAIL_TTL,
                },
            );
        }
        assert!(cache.item("old").is_none());
        assert!(cache.is_empty(), "an expired read removes the entry");
    }

    #[test]
    fn the_cache_stays_bounded() {
        let cache = LibraryCache::default();
        for index in 0..(MAX_ENTRIES + 32) {
            cache.put_items(
                ShelfKey::Latest(format!("lib-{index}")),
                Arc::from(vec![item(&index.to_string())]),
            );
        }
        assert!(cache.len() <= MAX_ENTRIES);
        // The newest entry is still there; only old material was evicted.
        assert!(
            cache
                .items(&ShelfKey::Latest(format!("lib-{}", MAX_ENTRIES + 31)))
                .is_some()
        );
    }

    /// The age is what lets a remounted screen decide "this is still fresh"
    /// without a per-view timestamp that resets on every navigation.
    #[test]
    fn age_is_reported_from_the_store_time() {
        let cache = LibraryCache::default();
        assert!(cache.libraries_age().is_none());
        assert!(cache.shelf_age(&ShelfKey::Resume).is_none());
        assert!(cache.item_age("none").is_none());

        cache.put_libraries(Arc::new(Vec::new()));
        cache.put_items(ShelfKey::Resume, Arc::from(vec![item("a")]));
        cache.put_item(Arc::new(item("b")));

        assert!(cache.libraries_age().is_some_and(|age| age.as_secs() < 1));
        assert!(
            cache
                .shelf_age(&ShelfKey::Resume)
                .is_some_and(|age| age.as_secs() < 1)
        );
        assert!(cache.item_age("b").is_some_and(|age| age.as_secs() < 1));

        // Backdate every entry: the report must follow the stored time, not the
        // moment the cache happened to be constructed.
        {
            let mut entries = cache.entries.lock().unwrap();
            for entry in entries.values_mut() {
                entry.stored = Instant::now() - Duration::from_secs(42);
            }
        }
        assert!(
            cache
                .libraries_age()
                .is_some_and(|age| (41..=43).contains(&age.as_secs())),
            "age must be measured from `stored`"
        );
    }

    /// An expired entry has no age: it is not cached data any more.
    #[test]
    fn an_expired_entry_has_no_age() {
        let cache = LibraryCache::default();
        cache.put_item(Arc::new(item("old")));
        {
            let mut entries = cache.entries.lock().unwrap();
            for entry in entries.values_mut() {
                entry.stored = Instant::now() - DETAIL_TTL - Duration::from_secs(1);
            }
        }
        assert!(cache.item_age("old").is_none());
    }
}
