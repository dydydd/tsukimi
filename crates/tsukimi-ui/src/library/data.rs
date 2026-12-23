//! Shared browsing state: the session, the account list, and the in-flight
//! request bookkeeping every screen needs.
//!
//! The GTK build scattered this across a global singleton client
//! (`JELLYFIN_CLIENT`), a `gio::ListStore` of accounts, and per-widget
//! `OnceCell`s. Here it is one [`Session`] value owned by the shell, cloned by
//! reference into each screen, so there is a single place that knows whether the
//! user is signed in and which server they are talking to.

use std::sync::{
    Arc,
    RwLock,
};

use tsukimi_core::{
    client::{
        JellyfinClient,
        runtime,
    },
    error::Error,
    models::{
        Account,
        View,
    },
    settings::SettingsHandle,
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

use super::cache::LibraryCache;

/// How long to wait before retrying a failed library listing in the sidebar.
///
/// A retry must not be immediate: the sidebar retries from its own render, so an
/// immediate re-arm turns one failure into one request per frame. Long enough
/// that a dead server costs almost nothing, short enough that a laptop coming
/// back from suspend recovers on its own.
pub const LIBRARY_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// How young a library listing must be for a forced refresh to reuse it.
///
/// Only long enough to collapse two callers that started on the same frame
/// (the shell's shortcuts and Home) into one request; a real refresh after the
/// screen's own interval is older than this.
const LIBRARIES_REUSE_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

/// Backoff for a screen whose `render` calls `load`.
///
/// `render` runs every frame, so re-arming a failed request immediately turns
/// one failure into one request per frame — the retry storm this type exists to
/// prevent. Screens arm it on failure and clear it when the user asks for a
/// retry, which is also the only path that is allowed to bypass the delay.
#[derive(Debug, Default)]
pub struct RetryGate {
    retry_at: Option<std::time::Instant>,
}

impl RetryGate {
    pub fn blocked(&self) -> bool {
        self.retry_at
            .is_some_and(|at| std::time::Instant::now() < at)
    }

    pub fn arm(&mut self) {
        self.retry_at = Some(std::time::Instant::now() + LIBRARY_RETRY_INTERVAL);
    }

    pub fn clear(&mut self) {
        self.retry_at = None;
    }
}

/// A remote request's progress, as a screen needs to render it.
///
/// `Failed` keeps the message rather than the error: the value is stored in view
/// state that outlives the request, and a `reqwest::Error` can hold a body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn is_loading(&self) -> bool {
        matches!(self, Load::Loading)
    }

    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(value) => Some(value),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Load::Failed(message) => Some(message),
            _ => None,
        }
    }

    /// Runs `future` and stores its result, keeping the previous value visible
    /// while the new one is in flight.
    ///
    /// Reloading a shelf must not blank it: the legacy UI left stale rows up
    /// during a refresh, and doing the same avoids a flash of empty layout.
    pub fn reloaded(self) -> Self {
        match self {
            Load::Ready(value) => Load::Ready(value),
            _ => Load::Loading,
        }
    }
}

/// Turns a client error into the one-line text a screen shows.
///
/// The GTK build had a `UserFacingError` trait for this; the mapping now lives
/// where the copy lives, so the strings are translatable in one place.
pub fn describe(error: &Error) -> String {
    match error {
        Error::NotAuthenticated => t("The session expired. Sign in again."),
        Error::Authentication(message) => message.clone(),
        Error::Server { status: 404, .. } => t("The server has no such item."),
        Error::Server { status, .. } => t_fmt(
            "The server returned an error ({status}).",
            &[("status", &status.to_string())],
        ),
        Error::Http(_) => t("Could not reach the server."),
        other => other.to_string(),
    }
}

/// The signed-in session and the accounts that could be signed into.
///
/// Shared by `Arc` because every screen holds a copy and the shell swaps the
/// client underneath them when the user changes account.
#[derive(Clone)]
pub struct Session {
    inner: Arc<SessionInner>,
}

struct SessionInner {
    /// The active client, replaced (not mutated in place) on account switch so
    /// screens can spot the change by pointer equality.
    client: RwLock<Option<Arc<JellyfinClient>>>,
    accounts: RwLock<Vec<Account>>,
    /// Persists the account list; `None` when the app was started without a
    /// settings file (tests and the headless benches).
    settings: Option<SettingsHandle>,
    /// The signed-in user's display name, for the sidebar footer.
    user_name: RwLock<String>,
    server_name: RwLock<String>,
    /// Browsing data for a back-navigation without a refetch. Cleared whenever
    /// the active account or server changes; see [`LibraryCache`].
    cache: Arc<LibraryCache>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Session")
            .field("signed_in", &self.is_signed_in())
            .field("user_name", &self.user_name())
            .field("server_name", &self.server_name())
            .field("accounts", &self.accounts().len())
            .finish()
    }
}

impl Session {
    /// Builds a session, reading any persisted accounts out of the settings.
    pub fn new(settings: Option<SettingsHandle>) -> Self {
        let snapshot = settings.as_ref().map(SettingsHandle::settings);
        let accounts = snapshot
            .as_ref()
            .map(|stored| accounts_from_settings(&stored.account.accounts))
            .unwrap_or_default();
        let preferred = snapshot
            .filter(|stored| stored.network.auto_select_server)
            .and_then(|stored| {
                accounts
                    .iter()
                    .find(|account| account.server_name == stored.network.preferred_server)
                    .cloned()
            });

        let session = Self {
            inner: Arc::new(SessionInner {
                client: RwLock::new(None),
                accounts: RwLock::new(accounts),
                settings,
                user_name: RwLock::new(String::new()),
                server_name: RwLock::new(String::new()),
                cache: Arc::new(LibraryCache::default()),
            }),
        };

        // Reconnect the preferred server, but only when the user asked for
        // automatic sign-in. The GTK build opened the server list otherwise,
        // even with saved accounts, and the port has to keep that behaviour:
        // auto-connecting to the first account on disk signs a user in to a
        // server they did not choose.
        if let Some(account) = preferred {
            session.use_account(&account);
        }

        session
    }

    /// A session with no persistence, for tests.
    pub fn detached() -> Self {
        Self {
            inner: Arc::new(SessionInner {
                client: RwLock::new(None),
                accounts: RwLock::new(Vec::new()),
                settings: None,
                user_name: RwLock::new(String::new()),
                server_name: RwLock::new(String::new()),
                cache: Arc::new(LibraryCache::default()),
            }),
        }
    }

    /// The active client, or `None` before a successful sign-in.
    ///
    /// Returned by `Arc` so an async task can hold it across an await without
    /// borrowing the session — the user can switch accounts mid-request, and the
    /// in-flight call must still finish against the client it started on.
    pub fn client(&self) -> Option<Arc<JellyfinClient>> {
        self.inner
            .client
            .read()
            .ok()
            .and_then(|client| client.clone())
    }

    /// A client, or the error a screen should show instead of an empty state.
    pub fn require_client(&self) -> Result<Arc<JellyfinClient>, Error> {
        self.client().ok_or(Error::NotAuthenticated)
    }

    pub fn is_signed_in(&self) -> bool {
        self.client()
            .is_some_and(|client| client.is_authenticated())
    }

    pub fn accounts(&self) -> Vec<Account> {
        self.inner
            .accounts
            .read()
            .map(|accounts| accounts.clone())
            .unwrap_or_default()
    }

    pub fn user_name(&self) -> String {
        self.inner
            .user_name
            .read()
            .map(|name| name.clone())
            .unwrap_or_default()
    }

    /// The settings handle this session persists accounts into, if any.
    pub fn settings(&self) -> Option<SettingsHandle> {
        self.inner.settings.clone()
    }

    pub fn server_name(&self) -> String {
        self.inner
            .server_name
            .read()
            .map(|name| name.clone())
            .unwrap_or_default()
    }

    /// The session-wide browsing cache.
    ///
    /// Shared by every screen through the cloned [`Session`], so a detail page
    /// opened from Home and the Home page behind it see the same shelves.
    pub fn cache(&self) -> &LibraryCache {
        &self.inner.cache
    }

    /// A handle that can outlive the borrow a request closure holds.
    pub fn cache_handle(&self) -> Arc<LibraryCache> {
        Arc::clone(&self.inner.cache)
    }

    /// The server's library list, shared through the cache.
    ///
    /// Both the shell (for its shortcuts) and Home (for its cards) need this
    /// list. The cache means a return to Home does not ask again, and the
    /// single-flight lock means the first frame of a session does not ask
    /// twice. `force` skips the pre-lock read for a background refresh; a
    /// listing another caller fetched while we waited for the lock is still
    /// reused.
    ///
    /// `Ok(None)` means the answer belongs to an account that is no longer
    /// active — the cache epoch changed, or the session was given a different
    /// client — so it must not be shown or stored. The check is made after
    /// *every* await, including the lock: this future may be created before an
    /// account switch and only polled afterwards, in which case the epoch it
    /// started with is already the old one and its client is already replaced.
    pub async fn libraries(
        &self, client: Arc<JellyfinClient>, force: bool,
    ) -> Result<Option<Arc<Vec<View>>>, String> {
        let cache = self.cache_handle();
        let start_epoch = cache.epoch();
        if !force && let Some(libraries) = cache.libraries() {
            return Ok(Some(libraries));
        }

        let _flight = cache.lock_libraries().await;
        // The account can change while this future waits for the lock, before
        // it is ever polled. Re-read the state the answer must belong to.
        let epoch = cache.epoch();
        if epoch != start_epoch || !self.is_current(&client) {
            return Ok(None);
        }
        if !force && let Some(libraries) = cache.libraries() {
            return Ok(Some(libraries));
        }
        // A forced refresh may have been waiting behind another caller's fetch.
        // Reusing a listing that is only a moment old avoids the duplicate
        // request without hiding genuinely stale data.
        if force
            && cache
                .libraries_age()
                .is_some_and(|age| age < LIBRARIES_REUSE_WINDOW)
            && let Some(libraries) = cache.libraries()
        {
            return Ok(Some(libraries));
        }

        let fetch = Arc::clone(&client);
        let fetched = request(async move { fetch.views().await }).await;
        // The request is where the user has time to switch account. Drop both
        // the answer and the error of a session that is no longer active: the
        // new account must neither see the previous user's libraries nor be
        // told about a failure that belongs to a server it did not choose.
        if cache.epoch() != epoch || !self.is_current(&client) {
            return Ok(None);
        }
        let libraries: Arc<Vec<View>> = Arc::new(fetched?);
        cache.put_libraries(Arc::clone(&libraries));
        Ok(Some(libraries))
    }

    /// Whether `client` is still the one this session would hand out.
    ///
    /// Pointer equality is the contract: [`Session::save_account`] and
    /// [`Session::sign_out`] replace the client rather than mutating it, so a
    /// task holding the old `Arc` can tell that its answer is stale even when
    /// the cache epoch is somehow unchanged.
    fn is_current(&self, client: &Arc<JellyfinClient>) -> bool {
        self.client()
            .is_some_and(|current| Arc::ptr_eq(&current, client))
    }

    /// Makes `account` active and records it as the newest entry.
    ///
    /// The account list is ordered most-recent-first so a restart reconnects the
    /// account the user last used, and the server is recorded as the preferred
    /// one for [`Session::new`]'s automatic sign-in.
    pub fn use_account(&self, account: &Account) {
        let client = match JellyfinClient::from_account(account) {
            Ok(client) => client,
            Err(error) => {
                tracing::warn!("stored account is unusable: {error}");
                return;
            }
        };

        self.save_account(account.clone(), None, true, Some(client));
    }

    pub fn signed_in(&self, client: JellyfinClient, username: &str, server_name: &str) {
        self.save_account(
            client.account(username, server_name),
            None,
            true,
            Some(client),
        );
    }

    /// Atomically replaces an edited account (or inserts a new one), preserving
    /// GTK's most-recent-first order. Unlike `signed_in`/`sign_out`, this cannot
    /// briefly disturb an unrelated active session.
    pub fn save_account(
        &self, account: Account, previous: Option<&Account>, activate: bool,
        client: Option<JellyfinClient>,
    ) {
        if let Ok(mut accounts) = self.inner.accounts.write() {
            if let Some(previous) = previous {
                accounts.retain(|existing| {
                    existing.server_url != previous.server_url
                        || existing.user_id != previous.user_id
                });
            }
            accounts.retain(|existing| {
                existing.server_url != account.server_url || existing.user_id != account.user_id
            });
            accounts.insert(0, account.clone());
        }
        if activate {
            if let Some(client) = client.or_else(|| JellyfinClient::from_account(&account).ok()) {
                if let Ok(mut active) = self.inner.client.write() {
                    *active = Some(Arc::new(client));
                }
                if let Ok(mut name) = self.inner.user_name.write() {
                    *name = account.username.clone();
                }
                if let Ok(mut name) = self.inner.server_name.write() {
                    *name = account.server_name.clone();
                }
                // The account (and usually the server) changed. Cached shelves
                // belong to the previous user and must not be shown for even one
                // frame.
                self.inner.cache.clear();
            }
        }
        self.persist_accounts(if activate {
            Some(&account.server_name)
        } else {
            None
        });
    }

    /// Drops the session, keeping the account on disk so it can be re-selected.
    pub fn sign_out(&self) {
        if let Ok(mut active) = self.inner.client.write() {
            *active = None;
        }
        if let Ok(mut name) = self.inner.user_name.write() {
            name.clear();
        }
        if let Ok(mut name) = self.inner.server_name.write() {
            name.clear();
        }
        self.inner.cache.clear();
    }

    /// Removes an account and signs out if it was the active one.
    pub fn forget_account(&self, account: &Account) {
        let was_active = self.client().is_some_and(|client| {
            client.user_id() == account.user_id && client.server().as_str() == account.server_url
        });
        if let Ok(mut accounts) = self.inner.accounts.write() {
            accounts.retain(|existing| {
                existing.server_url != account.server_url || existing.user_id != account.user_id
            });
        }
        if was_active {
            self.sign_out();
        }
        self.persist_accounts(None);
    }

    /// Writes the account list back to the settings document.
    ///
    /// `Settings.account.accounts` is a raw JSON string by design (see the
    /// settings schema): the on-disk shape predates the typed `Account`, so this
    /// is the one place that converts between them.
    fn persist_accounts(&self, preferred: Option<&str>) {
        let Some(settings) = &self.inner.settings else {
            return;
        };
        let encoded = match accounts_to_settings(&self.accounts()) {
            Ok(encoded) => encoded,
            Err(error) => {
                tracing::warn!("could not encode the account list: {error}");
                return;
            }
        };
        settings.update(|settings| {
            settings.account.accounts = encoded;
            if let Some(name) = preferred {
                settings.network.preferred_server = name.to_owned();
            }
        });

        let settings = settings.clone();
        runtime::spawn_detached(async move {
            if let Err(error) = settings.save().await {
                tracing::warn!("could not persist the account list: {error}");
            }
        });
    }
}

/// Encodes the account list into the settings' raw-JSON blob.
///
/// The exact inverse of [`accounts_from_settings`], and named as such so the two
/// can be tested as a pair. Nothing else may write `account.accounts`: a
/// malformed write logs nothing the user can see and logs them out on the next
/// launch.
fn accounts_to_settings(accounts: &[Account]) -> serde_json::Result<String> {
    serde_json::to_string(accounts)
}

/// Decodes the settings' account blob, tolerating any shape it cannot read.
///
/// Account accepts both the GTK and GPUI formats. Invalid entries must not
/// prevent the remaining accounts from appearing in the server picker.
fn accounts_from_settings(raw: &str) -> Vec<Account> {
    let value: serde_json::Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let Some(entries) = value.as_array() else {
        return Vec::new();
    };

    entries
        .iter()
        .filter_map(|entry| serde_json::from_value::<Account>(entry.clone()).ok())
        .filter(|account| !account.access_token.is_empty() && !account.server_url.is_empty())
        .collect()
}

/// Runs `future` on the shared tokio runtime and hands the result back to the
/// caller's executor.
///
/// The Jellyfin client is `Send` but the UI is not, so the request runs on the
/// core runtime and only its output crosses back. Every screen uses this
/// instead of `gpui`'s own spawn, which has no I/O reactor.
pub async fn request<T, F>(future: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    T: Send + 'static,
{
    match runtime::spawn(future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(describe(&error)),
        Err(error) => Err(describe(&error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsukimi_core::models::ServerType;

    /// A Jellyfin account that has been saved by this build.
    fn jellyfin_account() -> Account {
        Account {
            server_url: "http://localhost:8096/".into(),
            server_name: "home".into(),
            user_id: "u1".into(),
            username: "li".into(),
            access_token: "token".into(),
            server_type: Some(ServerType::Jellyfin),
        }
    }

    /// The case most likely to be lost: an Emby account is the one whose
    /// protocol differs from the fallback, so if the field does not survive the
    /// blob it reconnects as the wrong protocol.
    fn emby_account() -> Account {
        Account {
            server_url: "http://emby.local:8096/".into(),
            server_name: "Emby".into(),
            user_id: "u2".into(),
            username: "li".into(),
            access_token: "token2".into(),
            server_type: Some(ServerType::Emby),
        }
    }

    #[test]
    fn editing_an_inactive_server_does_not_replace_the_active_session() {
        let session = Session::detached();
        let active = jellyfin_account();
        session.use_account(&active);
        let old = emby_account();
        session.save_account(old.clone(), None, false, None);
        let mut edited = old.clone();
        edited.server_url = "https://example.test/emby/".into();
        session.save_account(edited.clone(), Some(&old), false, None);
        assert_eq!(session.server_name(), active.server_name);
        assert_eq!(session.accounts(), vec![edited, active]);
    }

    #[test]
    fn renaming_an_active_server_keeps_the_session_in_sync() {
        let session = Session::detached();
        let old = jellyfin_account();
        session.use_account(&old);
        let mut renamed = old.clone();
        renamed.server_name = "Renamed".into();
        session.save_account(renamed.clone(), Some(&old), true, None);
        assert_eq!(session.server_name(), "Renamed");
        assert_eq!(session.accounts(), vec![renamed]);
    }

    #[test]
    fn account_blob_round_trips() {
        let account = jellyfin_account();
        let encoded = accounts_to_settings(&[account.clone()]).unwrap();
        assert_eq!(accounts_from_settings(&encoded), vec![account]);
    }

    /// The whole persistence path, not just `serde_json`: `persist_accounts`
    /// encodes with `accounts_to_settings` and `Session::new` decodes with
    /// `accounts_from_settings`. A shape mismatch between the two is invisible
    /// — `accounts_from_settings` drops what it cannot read — so the user is
    /// simply logged out on every restart with no error anywhere.
    #[test]
    fn every_server_type_survives_the_persistence_path() {
        let written = vec![jellyfin_account(), emby_account()];
        let blob = accounts_to_settings(&written).unwrap();
        let read_back = accounts_from_settings(&blob);

        assert_eq!(read_back, written, "both accounts must survive the blob");
        // Spelled out per account: this is the assertion that would fail if the
        // field were dropped, defaulted, or reordered into `None`.
        assert_eq!(read_back[0].server_type(), ServerType::Jellyfin);
        assert_eq!(read_back[1].server_type(), ServerType::Emby);
        // Emby is the case a bare `#[serde(default)]` would silently rewrite,
        // because `ServerType::default()` is Emby: the assertion above would
        // still pass while the value was fabricated rather than stored.
        assert_eq!(read_back[1].server_type, Some(ServerType::Emby));
    }

    /// An account written before the field existed decodes as Jellyfin, which is
    /// what it was. It must not be dropped, and must not become Emby.
    #[test]
    fn a_pre_server_type_blob_reconnects_as_jellyfin() {
        let legacy = r#"[{"server_url":"http://localhost:8096/","server_name":"home",
            "user_id":"u1","username":"li","access_token":"token"}]"#;
        let accounts = accounts_from_settings(legacy);
        assert_eq!(accounts.len(), 1, "a readable account must not be dropped");
        assert_eq!(accounts[0].server_type, None);
        assert_eq!(accounts[0].server_type(), ServerType::Jellyfin);
    }

    /// `Session::use_account` hands the account straight to
    /// `JellyfinClient::from_account`, so the field must be present on the value
    /// it is given. Reusing the same value the blob produced is what proves the
    /// reconnect path cannot silently downgrade the protocol.
    #[test]
    fn a_reconnected_account_still_carries_its_protocol() {
        let blob = accounts_to_settings(&[emby_account()]).unwrap();
        let account = accounts_from_settings(&blob).remove(0);
        assert_eq!(account.server_type(), ServerType::Emby);
    }

    #[test]
    fn legacy_account_blob_is_skipped_not_fatal() {
        // The GTK build wrote this shape; it must not wipe the list.
        let legacy = r#"[{"servername":"home","server":"127.0.0.1","port":8096}]"#;
        assert!(accounts_from_settings(legacy).is_empty());
    }

    #[test]
    fn garbage_blob_yields_no_accounts() {
        assert!(accounts_from_settings("not json").is_empty());
        assert!(accounts_from_settings("{}").is_empty());
    }

    #[test]
    fn reloading_keeps_ready_value() {
        assert_eq!(Load::Ready(1).reloaded(), Load::Ready(1));
        assert_eq!(Load::<i32>::Idle.reloaded(), Load::Loading);
        assert_eq!(Load::<i32>::Failed("x".into()).reloaded(), Load::Loading);
    }

    /// Switching account must clear the browsing cache; showing one user's
    /// shelves on another user's Home would be a privacy bug, not just stale UI.
    #[test]
    fn activating_an_account_clears_the_browsing_cache() {
        let session = Session::detached();
        let account = jellyfin_account();
        session.use_account(&account);
        session.cache().put_items(
            crate::library::cache::ShelfKey::Resume,
            std::sync::Arc::from(vec![tsukimi_core::models::MediaItem {
                id: "secret".into(),
                ..Default::default()
            }]),
        );
        assert!(!session.cache().is_empty());

        session.use_account(&emby_account());
        assert!(
            session.cache().is_empty(),
            "a new account must not see the previous one's cached shelves"
        );
    }

    #[test]
    fn signing_out_clears_the_browsing_cache() {
        let session = Session::detached();
        session.use_account(&jellyfin_account());
        session
            .cache()
            .put_item(std::sync::Arc::new(tsukimi_core::models::MediaItem {
                id: "movie".into(),
                ..Default::default()
            }));
        session.sign_out();
        assert!(session.cache().is_empty());
    }

    /// A listing future may be created before an account switch and only polled
    /// afterwards. Reading the epoch at start was not enough: the captured
    /// client still answered for the old account, and that list was written into
    /// the new account's cache. The answer must be refused and the cache left
    /// empty.
    #[test]
    fn a_listing_created_before_an_account_switch_is_refused() {
        let server = super::test_support::FakeServer::home();
        let session = server.session();
        let old_client = session.client().expect("the fake account signs in");

        // Not polled yet: the window the bug lived in.
        let pending = session.libraries(Arc::clone(&old_client), false);
        session.use_account(&server.account("u2"));
        let new_client = session.client().expect("the new account signs in");
        assert!(
            !Arc::ptr_eq(&old_client, &new_client),
            "the account switch replaces the client"
        );

        let result = runtime::block_on(pending).expect("a stale answer is not an error");
        assert!(
            result.is_none(),
            "the previous account's listing must be refused"
        );
        assert!(
            session.cache().libraries().is_none(),
            "the previous account's list must not reach the new cache"
        );

        // And the new account can still list its own libraries.
        let fresh = runtime::block_on(session.libraries(new_client, false))
            .expect("the new listing succeeds")
            .expect("the epoch did not change");
        assert_eq!(fresh.len(), 1);
        assert!(session.cache().libraries().is_some());
    }
}

#[cfg(test)]
mod retry_gate_tests {
    use super::RetryGate;

    /// The regression guard for the render loop: after a failure the next
    /// repaint must not immediately issue the same request again.
    #[test]
    fn an_armed_gate_blocks_the_next_render_attempt() {
        let mut gate = RetryGate::default();
        assert!(!gate.blocked(), "a screen must be able to load once");
        gate.arm();
        assert!(gate.blocked(), "a failure must back off the next render");
        assert!(gate.blocked(), "and every render until the delay passes");
        gate.clear();
        assert!(!gate.blocked(), "an explicit Retry bypasses the delay");
    }

    /// A deadline in the past is not a block; this is what lets a screen
    /// recover on its own once the interval has elapsed.
    #[test]
    fn the_gate_opens_after_the_deadline() {
        let gate = RetryGate {
            retry_at: Some(std::time::Instant::now() - std::time::Duration::from_millis(1)),
        };
        assert!(!gate.blocked());
    }
}

/// A real HTTP stand-in for tests.
///
/// The cache bug these tests cover only appeared when the network answer was
/// written to the session cache; filling the cache by hand (the old tests) could
/// not catch it. Serving canned Jellyfin JSON from a loopback port exercises the
/// same `Views`/`Items` calls the app makes, including request counting, so a
/// duplicate request or a missing `put_libraries` fails the test.
#[cfg(test)]
pub(crate) mod test_support {
    use std::{
        io::{
            Read,
            Write,
        },
        net::{
            TcpListener,
            TcpStream,
        },
        sync::{
            Arc,
            Mutex,
            atomic::{
                AtomicBool,
                Ordering,
            },
        },
        time::Duration,
    };

    use super::Session;
    use tsukimi_core::models::{
        Account,
        ServerType,
    };

    #[derive(Clone)]
    struct Route {
        needle: &'static str,
        status: u16,
        body: String,
    }

    /// A loopback Jellyfin that answers from a table of path fragments.
    pub(crate) struct FakeServer {
        base: String,
        hits: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
    }

    impl FakeServer {
        /// Starts a server; the first route whose fragment appears in the
        /// request path answers it, and an unmatched path is a 404.
        pub(crate) fn start(routes: Vec<(&'static str, u16, &str)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
            let base = format!("http://{}", listener.local_addr().expect("local address"));
            listener
                .set_nonblocking(true)
                .expect("a non-blocking listener");
            let routes: Vec<Route> = routes
                .into_iter()
                .map(|(needle, status, body)| Route {
                    needle,
                    status,
                    body: body.to_owned(),
                })
                .collect();
            let hits = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let thread_hits = Arc::clone(&hits);
            let thread_stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let routes = routes.clone();
                            let hits = Arc::clone(&thread_hits);
                            std::thread::spawn(move || serve(stream, &routes, &hits));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self { base, hits, stop }
        }

        /// The usual Home answer: one Movies library, one resume row and one
        /// Latest row.
        pub(crate) fn home() -> Self {
            Self::start(vec![
                (
                    "/Views",
                    200,
                    r#"{"Items":[{"Name":"Movies","Id":"lib-1","CollectionType":"movies"}],"TotalRecordCount":1}"#,
                ),
                (
                    "Items/Resume",
                    200,
                    r#"{"Items":[{"Id":"resume-1","Name":"Half Watched","Type":"Movie"}],"TotalRecordCount":1}"#,
                ),
                (
                    "Shows/NextUp",
                    200,
                    r#"{"Items":[{"Id":"next-1","Name":"Next Episode","Type":"Episode"}],"TotalRecordCount":1}"#,
                ),
                (
                    "Items/Latest",
                    200,
                    r#"[{"Id":"latest-1","Name":"Newest","Type":"Movie"}]"#,
                ),
            ])
        }

        pub(crate) fn account(&self, user_id: &str) -> Account {
            Account {
                server_url: format!("{}/", self.base),
                server_name: "Fake".into(),
                user_id: user_id.into(),
                username: "li".into(),
                access_token: format!("token-{user_id}"),
                server_type: Some(ServerType::Jellyfin),
            }
        }

        pub(crate) fn session(&self) -> Session {
            let session = Session::detached();
            session.use_account(&self.account("u1"));
            session
        }

        /// Every request path the server saw, in arrival order.
        pub(crate) fn hits(&self) -> Vec<String> {
            self.hits
                .lock()
                .map(|hits| hits.clone())
                .unwrap_or_default()
        }

        pub(crate) fn count(&self, needle: &str) -> usize {
            self.hits()
                .iter()
                .filter(|path| path.contains(needle))
                .count()
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    fn serve(mut stream: TcpStream, routes: &[Route], hits: &Mutex<Vec<String>>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => request.extend_from_slice(&chunk[..read]),
                Err(_) => return,
            }
        }
        let request = String::from_utf8_lossy(&request);
        let path = request
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .to_owned();
        if let Ok(mut hits) = hits.lock() {
            hits.push(path.clone());
        }

        let route = routes.iter().find(|route| path.contains(route.needle));
        let (status, body) = match route {
            Some(route) => (route.status, route.body.as_str()),
            None => (404, "{}"),
        };
        let reason = if status == 200 { "OK" } else { "Error" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    }
}
