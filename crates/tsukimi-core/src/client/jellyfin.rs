//! Transport, device identity and authentication.
//!
//! Everything that touches the network funnels through [`JellyfinClient::get`],
//! [`JellyfinClient::post`] and friends below, so the authentication header and
//! the error mapping only exist in one place. Endpoint-specific methods live in
//! the sibling modules and are `impl JellyfinClient` blocks.

use reqwest::{
    Client,
    Method,
    Proxy,
    RequestBuilder,
    Response,
    StatusCode,
    header::{
        HeaderMap,
        HeaderValue,
    },
};
use serde::{
    Serialize,
    de::DeserializeOwned,
};
use url::Url;

use crate::{
    APP_ID,
    CLIENT_ID,
    VERSION,
    error::{
        Error,
        Result,
    },
    models::ServerType,
};

/// Identifies this install to the server.
pub const CLIENT_NAME: &str = CLIENT_ID;

/// Emby serves its whole API under this path prefix; Jellyfin serves it at the
/// root. `Url::join` with a trailing slash keeps the prefix as a directory.
const EMBY_PATH_PREFIX: &str = "emby/";

/// Emby spells the access-token query parameter in snake case on the endpoints
/// mpv and the image loader fetch directly; Jellyfin uses `ApiKey`.
const API_KEY_EMBY: &str = "api_key";
const API_KEY_JELLYFIN: &str = "ApiKey";

/// Builds the `Authorization` header value for the MediaBrowser protocol.
///
/// Every value is quoted: the server splits this on commas and `=`, so an
/// unquoted value containing either breaks the whole header. Field order matches
/// the legacy client so servers that log or compare the string see what they
/// used to.
pub(crate) fn jellyfin_authorization(
    device_name: &str, device_id: &str, user_id: Option<&str>, token: Option<&str>,
) -> String {
    let mut value = format!(
        "Client=\"{CLIENT_NAME}\", Device=\"{device_name}\", DeviceId=\"{device_id}\", Version=\"{VERSION}\""
    );
    if let Some(user_id) = user_id.filter(|id| !id.is_empty()) {
        value.push_str(&format!(", UserId=\"{user_id}\""));
    }
    if let Some(token) = token.filter(|token| !token.is_empty()) {
        value.push_str(&format!(", Token=\"{token}\""));
    }
    format!("MediaBrowser {value}")
}

/// Builds the `X-Emby-authorization` header value.
///
/// Three differences from the Jellyfin form, all of them load-bearing: the
/// `Emby ` prefix instead of `MediaBrowser `, **no quotes** around any value, and
/// no space after the separating commas. The token is *not* part of this string;
/// Emby reads it from the separate `X-Emby-Token` header.
pub(crate) fn emby_authorization(
    device_name: &str, device_id: &str, user_id: Option<&str>,
) -> String {
    let mut value =
        format!("Client={CLIENT_NAME},Device={device_name},DeviceId={device_id},Version={VERSION}");
    if let Some(user_id) = user_id.filter(|id| !id.is_empty()) {
        value.push_str(&format!(",UserId={user_id}"));
    }
    format!("Emby {value}")
}

/// The complete authentication header set for one server flavour.
///
/// This is the single place that knows the two protocols disagree. Returning a
/// whole [`HeaderMap`] rather than one string is what lets Emby send its token in
/// a second header without every caller knowing about it.
pub(crate) fn authorization_headers(
    server_type: ServerType, device_name: &str, device_id: &str, user_id: Option<&str>,
    token: Option<&str>,
) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    // A bad header value is a caller-supplied device name, so report it as such
    // rather than as a transport failure.
    let invalid = || Error::Other("device name is not a valid header value".into());
    match server_type {
        ServerType::Emby => {
            let authorization = emby_authorization(device_name, device_id, user_id);
            headers.insert(
                "X-Emby-authorization",
                HeaderValue::from_str(&authorization).map_err(|_| invalid())?,
            );
            if let Some(token) = token.filter(|token| !token.is_empty()) {
                headers.insert(
                    "X-Emby-Token",
                    HeaderValue::from_str(token).map_err(|_| invalid())?,
                );
            }
        }
        ServerType::Jellyfin => {
            let authorization = jellyfin_authorization(device_name, device_id, user_id, token);
            headers.insert(
                reqwest::header::AUTHORIZATION,
                HeaderValue::from_str(&authorization).map_err(|_| invalid())?,
            );
            // Harmless for Jellyfin and keeps reverse proxies that only forward
            // `X-Emby-Token` working, which is what the legacy client relied on.
            if let Some(token) = token.filter(|token| !token.is_empty()) {
                headers.insert(
                    "X-Emby-Token",
                    HeaderValue::from_str(token).map_err(|_| invalid())?,
                );
            }
        }
    }
    Ok(headers)
}

/// Resolves the base URL every endpoint path is joined against.
///
/// Emby mounts its API under `/emby/`; Jellyfin uses the URL as given. Adding the
/// prefix only once keeps a user who already typed `http://host/emby/` from
/// landing on `/emby/emby/`.
fn effective_base(server: &Url, server_type: ServerType) -> Result<Url> {
    match server_type {
        ServerType::Emby => {
            // Emby's own admin UI hands out URLs that already end in `/emby`, so
            // treat that as the base rather than appending a second prefix. This
            // is deliberately more forgiving than the legacy `url.join("emby/")`,
            // which produced `/emby/emby/`. The check is case-sensitive, so a
            // `/Emby/` still doubles, exactly as it did before.
            let already_prefixed = server.path().trim_end_matches('/').ends_with("/emby");
            if already_prefixed {
                Ok(server.clone())
            } else {
                Ok(server.join(EMBY_PATH_PREFIX)?)
            }
        }
        ServerType::Jellyfin => Ok(server.clone()),
    }
}

/// Normalises whatever the user typed into a base `Url`.
///
/// `127.0.0.1:8096` is not a parseable URL, so it gains a scheme; a bare host
/// also gains the default port. The trailing slash is required for `Url::join`
/// to resolve relative endpoint paths rather than replacing the last segment.
pub fn normalize_server_url(text: &str) -> Result<Url> {
    let text = text.trim();
    let text = if text.contains("://") {
        text.to_string()
    } else {
        format!("http://{text}")
    };
    let mut url = Url::parse(&text)?;
    if url.cannot_be_a_base() {
        return Err(Error::Other(format!("{text} is not a usable server URL")));
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// Builds the shared `reqwest::Client`.
///
/// The timeout is deliberately generous for JSON calls but the same client
/// serves image and video fetches, so it must not be short. Proxy comes from the
/// environment, which is what the legacy `ReqClient` did.
pub(crate) fn build_http_client() -> Result<Client> {
    let user_agent = format!("{CLIENT_ID}/{VERSION} - {}", std::env::consts::OS);
    let mut builder = Client::builder()
        .user_agent(user_agent)
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(60));
    if let Some(proxy) = proxy_from_env() {
        builder = builder.proxy(Proxy::all(proxy)?);
    }
    Ok(builder.build()?)
}

fn proxy_from_env() -> Option<String> {
    [
        "https_proxy",
        "HTTPS_PROXY",
        "http_proxy",
        "HTTP_PROXY",
        "all_proxy",
        "ALL_PROXY",
    ]
    .into_iter()
    .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
}

/// The authenticated transport.
pub struct JellyfinClient {
    http: Client,
    server: Url,
    /// Which protocol the server speaks. Every divergence between Emby and
    /// Jellyfin (headers, base path, token query key, delete semantics) is
    /// resolved by the transport, so endpoint methods stay server-agnostic.
    server_type: ServerType,
    token: String,
    user_id: String,
    device_id: String,
    device_name: String,
    app_name: String,
    app_version: String,
    /// Per-item "when was this last played" lookups, which
    /// [`Self::next_up_merged`] needs once per row. Scoped to this client, so it
    /// cannot leak one user's shelf into another's.
    next_up_dates: moka::future::Cache<NextUpKey, Option<chrono::DateTime<chrono::Utc>>>,
}

/// Cache key for a next-up date lookup.
type NextUpKey = (String, String);

impl std::fmt::Debug for JellyfinClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the token: this type ends up in UI state and error logs.
        f.debug_struct("JellyfinClient")
            .field("server", &self.server.as_str())
            .field("server_type", &self.server_type)
            .field("user_id", &self.user_id)
            .field("device_id", &self.device_id)
            .field("device_name", &self.device_name)
            .field("authenticated", &!self.token.is_empty())
            .finish()
    }
}

impl JellyfinClient {
    /// Creates a client with no credentials yet. Call [`Self::authenticate`] or
    /// [`Self::from_account`] before using the authenticated endpoints.
    ///
    /// `server_type` is a required argument rather than a defaulted one: which
    /// protocol the server speaks decides the header set, the base path and the
    /// delete endpoints, and a wrong guess fails in confusing ways (a 404 on
    /// every call, or a silently reinterpreted token). Callers that genuinely do
    /// not know yet should probe with [`Self::public_server_info_at`] and pass
    /// the type once it is established.
    pub fn new(server: Url, server_type: ServerType) -> Result<Self> {
        let host = host_label(&server);
        Ok(Self {
            http: build_http_client()?,
            server,
            server_type,
            token: String::new(),
            user_id: String::new(),
            // A real server rejects `Users/AuthenticateByName` with a 400 when
            // `DeviceId` is empty ("The value cannot be an empty string"), so a
            // client that has not been told which device it is must mint one
            // rather than send a blank. It stays stable for the life of this
            // client; `restore_session` replaces it with the persisted value so
            // a reconnecting install keeps the identity the server knows.
            device_id: uuid::Uuid::new_v4().to_string(),
            device_name: host,
            app_name: APP_ID.to_string(),
            app_version: VERSION.to_string(),
            next_up_dates: moka::future::Cache::builder()
                .max_capacity(256)
                .time_to_live(std::time::Duration::from_secs(2 * 60 * 60))
                .build(),
        })
    }

    /// Resumes a persisted [`crate::models::Account`] without a round trip.
    ///
    /// The protocol comes from the account, via
    /// [`crate::models::Account::server_type`] — **not** from
    /// [`ServerType::default`], which is Emby. This is what a returning user's
    /// reconnect rides on: writing the right type at login and then falling back
    /// to the default here would reconnect every Jellyfin account on the wrong
    /// protocol, which fails on the second launch rather than the first.
    pub fn from_account(account: &crate::models::Account) -> Result<Self> {
        let server = normalize_server_url(&account.server_url)?;
        let mut client = Self::new(server, account.server_type())?;
        client.token = account.access_token.clone();
        client.user_id = account.user_id.clone();
        // The legacy build persisted one device UUID for the whole install and
        // dedicated it here; reuse it so the server keeps one session per client.
        client.device_id = account.device_id();
        if !account.server_name.is_empty() {
            client.device_name = account.server_name.clone();
        }
        Ok(client)
    }

    pub fn server(&self) -> &Url {
        &self.server
    }

    pub fn server_type(&self) -> ServerType {
        self.server_type
    }

    pub fn is_jellyfin(&self) -> bool {
        matches!(self.server_type, ServerType::Jellyfin)
    }

    pub fn is_emby(&self) -> bool {
        matches!(self.server_type, ServerType::Emby)
    }

    pub fn access_token(&self) -> &str {
        &self.token
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn is_authenticated(&self) -> bool {
        !self.token.is_empty() && !self.user_id.is_empty()
    }

    /// Sets the identity sent as `DeviceId`. Persist the value: the server keys
    /// resume state on it.
    pub fn with_device(mut self, id: impl Into<String>, name: impl Into<String>) -> Self {
        self.device_id = id.into();
        self.device_name = name.into();
        self
    }

    pub fn with_app_name(mut self, name: impl Into<String>) -> Self {
        self.app_name = name.into();
        self
    }

    pub fn with_app_version(mut self, version: impl Into<String>) -> Self {
        self.app_version = version.into();
        self
    }

    /// Declares which protocol this server speaks.
    ///
    /// For callers that learn the type after construction, e.g. an account list
    /// that has not yet stored the field.
    pub fn with_server_type(mut self, server_type: ServerType) -> Self {
        self.server_type = server_type;
        self
    }

    /// Overrides the HTTP client, e.g. for tests or a caller-supplied proxy.
    pub fn with_http(mut self, http: Client) -> Self {
        self.http = http;
        self
    }

    /// Drops credentials, keeping the server and device identity.
    pub fn clear_credentials(&mut self) {
        self.token.clear();
        self.user_id.clear();
        self.next_up_dates.invalidate_all();
    }

    /// Restores credentials from a persisted account, keeping the current device
    /// identity. Use after [`Self::clear_credentials`] or a server switch.
    pub fn restore_session(&mut self, account: &crate::models::Account) {
        self.token = account.access_token.clone();
        self.user_id = account.user_id.clone();
        self.next_up_dates.invalidate_all();
    }

    /// Everything the caller needs to persist the session.
    pub fn session(&self) -> crate::models::Account {
        crate::models::Account {
            server_url: self.server.to_string(),
            server_name: self.device_name.clone(),
            user_id: self.user_id.clone(),
            username: String::new(),
            access_token: self.token.clone(),
            // The concrete protocol, never `None`: `None` means "blob written
            // before the field existed", and a live session always knows.
            server_type: Some(self.server_type),
        }
    }

    pub(crate) fn next_up_cache(
        &self,
    ) -> &moka::future::Cache<NextUpKey, Option<chrono::DateTime<chrono::Utc>>> {
        &self.next_up_dates
    }

    /// Resolves an endpoint path against the base URL for this server flavour.
    ///
    /// Paths are always relative and never start with `/`: `Url::join` treats a
    /// leading slash as root-relative, which happens to work here but silently
    /// breaks any deployment under a sub-path (including Emby's `/emby/`).
    pub(crate) fn endpoint(&self, path: &str) -> Result<Url> {
        Ok(effective_base(&self.server, self.server_type)?.join(path.trim_start_matches('/'))?)
    }

    /// The absolute URL of a path the server handed back, e.g. a
    /// `TranscodingUrl` or a `DeliveryUrl`. Those are server-relative and carry
    /// their own query, so they must not be rebuilt from query parameters.
    pub fn resolve_url(&self, path: &str) -> Result<Url> {
        if let Ok(url) = Url::parse(path) {
            return Ok(url);
        }
        self.endpoint(path)
    }

    pub(crate) fn request(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        let url = self.endpoint(path)?;
        Ok(self.http.request(method, url).headers(self.headers()?))
    }

    fn headers(&self) -> Result<HeaderMap> {
        let mut headers = authorization_headers(
            self.server_type,
            &self.device_name,
            &self.device_id,
            Some(&self.user_id),
            Some(&self.token),
        )?;
        headers.insert(
            reqwest::header::ACCEPT,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            "X-Application-Id",
            HeaderValue::from_str(&self.app_name).unwrap_or_else(|_| HeaderValue::from_static("")),
        );
        Ok(headers)
    }

    /// Unauthenticated request builder, for the handshake endpoints.
    pub(crate) fn unauth_request(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        let url = self.endpoint(path)?;
        let mut headers = authorization_headers(
            self.server_type,
            &self.device_name,
            &self.device_id,
            None,
            None,
        )?;
        headers.insert(
            reqwest::header::ACCEPT,
            HeaderValue::from_static("application/json"),
        );
        Ok(self.http.request(method, url).headers(headers))
    }

    /// Sends a request and maps transport and HTTP failures onto [`Error`].
    pub(crate) async fn send(&self, builder: RequestBuilder) -> Result<Response> {
        let response = builder.send().await?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Error::NotAuthenticated),
            status if status.is_success() => Ok(response),
            status => {
                let body = response.text().await.unwrap_or_default();
                Err(Error::Server {
                    status: status.as_u16(),
                    body,
                })
            }
        }
    }

    /// GETs `path` with `query` and decodes the JSON body.
    pub(crate) async fn get<T: DeserializeOwned>(
        &self, path: &str, query: &[(&str, String)],
    ) -> Result<T> {
        self.get_params(path, &QueryPairs::from(query)).await
    }

    pub(crate) async fn get_params<T: DeserializeOwned>(
        &self, path: &str, query: &QueryPairs,
    ) -> Result<T> {
        let builder = self.request(Method::GET, path)?.query(&query.pairs());
        let response = self.send(builder).await?;
        decode_body(response).await
    }

    /// POSTs `body` as JSON and decodes the JSON reply.
    pub(crate) async fn post<T: DeserializeOwned, B: Serialize + ?Sized>(
        &self, path: &str, query: &QueryPairs, body: &B,
    ) -> Result<T> {
        let builder = self
            .request(Method::POST, path)?
            .query(&query.pairs())
            .json(body);
        let response = self.send(builder).await?;
        decode_body(response).await
    }

    /// POSTs and discards the reply body.
    pub(crate) async fn post_empty<B: Serialize + ?Sized>(
        &self, path: &str, query: &QueryPairs, body: &B,
    ) -> Result<()> {
        let builder = self
            .request(Method::POST, path)?
            .query(&query.pairs())
            .json(body);
        let _ = self.send(builder).await?;
        Ok(())
    }

    pub(crate) async fn delete(&self, path: &str, query: &QueryPairs) -> Result<()> {
        let builder = self.request(Method::DELETE, path)?.query(&query.pairs());
        let _ = self.send(builder).await?;
        Ok(())
    }

    /// The method and path that remove one member of a per-user state
    /// collection.
    ///
    /// Emby will not accept `DELETE` on `PlayedItems/{id}` or `FavoriteItems/{id}`
    /// and expects a `POST` to a `.../Delete` sub-path instead; Jellyfin takes the
    /// plain `DELETE`. This is the single place that knows that.
    ///
    /// Not every `DELETE` in this client needs the treatment: `ScheduledTasks` and
    /// the playlist endpoints behave the same on both servers, so only the two
    /// per-user state collections are routed through [`Self::delete_state`].
    pub(crate) fn state_delete_request(&self, path: &str) -> (Method, String) {
        let path = path.trim_end_matches('/');
        match self.server_type {
            ServerType::Emby => (Method::POST, format!("{path}/Delete")),
            ServerType::Jellyfin => (Method::DELETE, path.to_string()),
        }
    }

    /// Removes one member of a per-user state collection, using whichever
    /// verb-and-path pair [`Self::state_delete_request`] picks for this server.
    ///
    /// Endpoints call this with the Jellyfin-shaped path and stay
    /// server-agnostic.
    pub(crate) async fn delete_state(&self, path: &str, query: &QueryPairs) -> Result<()> {
        match self.server_type {
            // The Emby POST answers with the removed item; its body is not ours to
            // decode, so it is discarded here just like every other empty POST.
            ServerType::Emby => {
                let (_, path) = self.state_delete_request(path);
                self.post_empty(&path, query, &serde_json::json!({})).await
            }
            ServerType::Jellyfin => self.delete(path, query).await,
        }
    }

    /// The access-token query parameter name.
    ///
    /// mpv and the image loader cannot set headers, so the token has to ride in
    /// the URL; Emby spells the key `api_key`, Jellyfin `ApiKey`. Treat any URL
    /// built with this as a secret.
    pub(crate) fn api_key_param(&self) -> &'static str {
        match self.server_type {
            ServerType::Emby => API_KEY_EMBY,
            ServerType::Jellyfin => API_KEY_JELLYFIN,
        }
    }

    /// Rejects a feature this server type does not implement.
    ///
    /// Returning an empty result instead would make the UI render a blank shelf
    /// or a missing skip button as though the library were empty, which is a
    /// different claim from "this server cannot do that".
    pub(crate) fn unsupported<T>(&self, feature: &'static str) -> Result<T> {
        Err(Error::Unsupported {
            feature,
            server_type: self.server_type,
        })
    }

    /// GETs raw bytes, for images.
    pub(crate) async fn get_bytes(&self, path: &str, query: &QueryPairs) -> Result<Vec<u8>> {
        let builder = self.request(Method::GET, path)?.query(&query.pairs());
        let response = self.send(builder).await?;
        Ok(response.bytes().await?.to_vec())
    }

    /// POSTs raw bytes with an explicit content type, for cover uploads.
    pub(crate) async fn post_bytes(
        &self, path: &str, body: Vec<u8>, content_type: &str,
    ) -> Result<()> {
        let builder = self
            .request(Method::POST, path)?
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body);
        let _ = self.send(builder).await?;
        Ok(())
    }

    /// `POST Users/AuthenticateByName`.
    pub async fn authenticate(
        &mut self, username: &str, password: &str,
    ) -> Result<crate::models::LoginResponse> {
        let body = serde_json::json!({ "Username": username, "Pw": password });
        let builder = self
            .unauth_request(Method::POST, "Users/AuthenticateByName")?
            .json(&body);
        let response = builder.send().await?;
        match response.status() {
            // The server deliberately does not distinguish a bad password from an
            // unknown user, so neither do we.
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(pending_credentials_error());
            }
            status if status.is_success() => {}
            status => {
                let body = response.text().await.unwrap_or_default();
                return Err(Error::Server {
                    status: status.as_u16(),
                    body,
                });
            }
        }
        let login: crate::models::LoginResponse = decode_body(response).await?;
        if login.access_token.is_empty() {
            return Err(Error::Authentication(
                "server accepted the credentials but returned no access token".into(),
            ));
        }
        self.token = login.access_token.clone();
        self.user_id = login.user.id.clone();
        Ok(login)
    }

    /// `GET System/Info/Public` on a server we have no session for yet.
    ///
    /// The type must be supplied because it decides the base path the probe is
    /// sent to; there is no way to discover it without knowing where to ask.
    pub async fn public_server_info_at(
        server: Url, server_type: ServerType,
    ) -> Result<crate::models::PublicServerInfo> {
        let client = Self::new(server, server_type)?;
        let builder = client.unauth_request(Method::GET, "System/Info/Public")?;
        let response = client.send(builder).await?;
        decode_body(response).await
    }

    /// `GET System/Info/Public` against this client's server.
    pub async fn public_server_info(&self) -> Result<crate::models::PublicServerInfo> {
        let builder = self.unauth_request(Method::GET, "System/Info/Public")?;
        let response = builder.send().await?;
        match response.status() {
            status if status.is_success() => decode_body(response).await,
            status => {
                let body = response.text().await.unwrap_or_default();
                Err(Error::Server {
                    status: status.as_u16(),
                    body,
                })
            }
        }
    }
}

/// A borrowed `401` from the handshake is a credential problem, not an expired
/// session; surfacing it as `NotAuthenticated` would make the UI silently retry.
fn pending_credentials_error() -> Error {
    Error::Authentication("the server rejected the username or password".into())
}

async fn decode_body<T: DeserializeOwned>(response: Response) -> Result<T> {
    let bytes = response.bytes().await?;
    serde_json::from_slice(&bytes).map_err(|error| {
        Error::Other(format!(
            "could not decode the server response as JSON: {error}"
        ))
    })
}

/// The host of a server URL, used as the default device name.
fn host_label(server: &Url) -> String {
    server
        .host_str()
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("HOSTNAME")
                .or_else(|_| std::env::var("HOST"))
                .ok()
        })
        .unwrap_or_else(|| "tsukimi".to_string())
}

/// An ordered, duplicate-preserving query parameter list.
///
/// `Vec<(&str, String)>` alone would lose the repeated keys Jellyfin expects
/// (`includeSegmentTypes` twice on `MediaSegments`), and a `HashMap` would lose
/// the order. Absent values are skipped so builders can stay declarative.
#[derive(Debug, Default, Clone)]
pub struct QueryPairs {
    pairs: Vec<(String, String)>,
}

impl QueryPairs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a parameter unconditionally, including an empty value.
    ///
    /// Emptiness is meaningful on this API: `MediaSourceId=` and
    /// `SubtitleStreamIndex=` are how "no choice" is spelled, so a caller that
    /// pushes a key gets the key on the wire.
    pub fn push(mut self, key: &str, value: impl Into<String>) -> Self {
        self.pairs.push((key.to_string(), value.into()));
        self
    }

    /// Appends only when `value` is present, for optional filters.
    pub fn push_opt(mut self, key: &str, value: Option<impl Into<String>>) -> Self {
        if let Some(value) = value {
            self.pairs.push((key.to_string(), value.into()));
        }
        self
    }

    /// Appends only when the value is non-empty. For fields where the server
    /// treats an empty string as a filter rather than as "unset".
    pub fn push_nonempty(self, key: &str, value: impl Into<String>) -> Self {
        let value = value.into();
        if value.is_empty() {
            self
        } else {
            self.push(key, value)
        }
    }

    pub fn push_bool(self, key: &str, value: bool) -> Self {
        self.push(key, value.to_string())
    }

    pub fn extend(mut self, other: QueryPairs) -> Self {
        self.pairs.extend(other.pairs);
        self
    }

    pub fn pairs(&self) -> Vec<(&str, &str)> {
        self.pairs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
}

impl From<&[(&str, String)]> for QueryPairs {
    fn from(pairs: &[(&str, String)]) -> Self {
        Self {
            pairs: pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
        }
    }
}

/// Re-exported so callers can build a [`JellyfinClient`] without importing
/// `reqwest` themselves.
pub fn http_client() -> Result<Client> {
    build_http_client()
}
