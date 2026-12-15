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
    models::Account,
    settings::SettingsHandle,
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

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
        let accounts = settings
            .as_ref()
            .map(|handle| accounts_from_settings(&handle.settings().account.accounts))
            .unwrap_or_default();

        let session = Self {
            inner: Arc::new(SessionInner {
                client: RwLock::new(None),
                accounts: RwLock::new(accounts),
                settings,
                user_name: RwLock::new(String::new()),
                server_name: RwLock::new(String::new()),
            }),
        };

        // Reconnect the most recently used account so the app opens on the
        // library instead of the server list. Failures are silent here: the
        // session simply stays signed out and the shell routes to the list.
        if let Some(account) = session.accounts().first().cloned() {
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

    /// Makes `account` active and records it as the newest entry.
    ///
    /// The account list is ordered most-recent-first so a restart reconnects the
    /// account the user last used.
    pub fn use_account(&self, account: &Account) {
        let client = match JellyfinClient::from_account(account) {
            Ok(client) => client,
            Err(error) => {
                tracing::warn!("stored account is unusable: {error}");
                return;
            }
        };

        if let Ok(mut active) = self.inner.client.write() {
            *active = Some(Arc::new(client));
        }
        if let Ok(mut name) = self.inner.user_name.write() {
            *name = account.username.clone();
        }
        if let Ok(mut name) = self.inner.server_name.write() {
            *name = account.server_name.clone();
        }

        if let Ok(mut accounts) = self.inner.accounts.write() {
            accounts.retain(|existing| {
                existing.server_url != account.server_url || existing.user_id != account.user_id
            });
            accounts.insert(0, account.clone());
        }

        self.persist_accounts();
    }

    /// Installs a freshly authenticated client and stores its account.
    pub fn signed_in(&self, client: JellyfinClient, username: &str, server_name: &str) {
        let account = client.account(username, server_name);
        if let Ok(mut user_name) = self.inner.user_name.write() {
            *user_name = username.to_string();
        }
        if let Ok(mut name) = self.inner.server_name.write() {
            *name = server_name.to_string();
        }
        if let Ok(mut active) = self.inner.client.write() {
            *active = Some(Arc::new(client));
        }
        if let Ok(mut accounts) = self.inner.accounts.write() {
            accounts.retain(|existing| {
                existing.server_url != account.server_url || existing.user_id != account.user_id
            });
            accounts.insert(0, account);
        }
        self.persist_accounts();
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
        self.persist_accounts();
    }

    /// Writes the account list back to the settings document.
    ///
    /// `Settings.account.accounts` is a raw JSON string by design (see the
    /// settings schema): the on-disk shape predates the typed `Account`, so this
    /// is the one place that converts between them.
    fn persist_accounts(&self) {
        let Some(settings) = &self.inner.settings else {
            return;
        };
        let encoded = match serde_json::to_string(&self.accounts()) {
            Ok(encoded) => encoded,
            Err(error) => {
                tracing::warn!("could not encode the account list: {error}");
                return;
            }
        };
        settings.update(|settings| settings.account.accounts = encoded);

        let settings = settings.clone();
        runtime::spawn_detached(async move {
            if let Err(error) = settings.save().await {
                tracing::warn!("could not persist the account list: {error}");
            }
        });
    }
}

/// Decodes the settings' account blob, tolerating any shape it cannot read.
///
/// A user upgrading from the GTK build has the old `servername`/`server`/`port`
/// objects on disk. Those are not `Account`s, and failing here would drop the
/// whole list; instead the entries that do not decode are skipped and the user
/// signs in once more.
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

    #[test]
    fn account_blob_round_trips() {
        let account = Account {
            server_url: "http://localhost:8096/".into(),
            server_name: "home".into(),
            user_id: "u1".into(),
            username: "li".into(),
            access_token: "token".into(),
        };
        let encoded = serde_json::to_string(&vec![account.clone()]).unwrap();
        assert_eq!(accounts_from_settings(&encoded), vec![account]);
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
}
