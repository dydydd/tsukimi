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
};

/// Identifies this install to the server.
///
/// `ServerType` is deliberately absent: the legacy client also spoke to Emby,
/// which needs a different header set and a `/emby/` base path. This client is
/// Jellyfin-only (see `docs/gpui-migration`: the target is a Jellyfin client), so
/// the Emby branches are dropped rather than carried along untested.
pub const CLIENT_NAME: &str = CLIENT_ID;

/// Builds the `Authorization` header value for the MediaBrowser protocol.
/// Field order matches the legacy client so servers that log or compare the
/// string see what they used to.
pub(crate) fn authorization_header(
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
    pub fn new(server: Url) -> Result<Self> {
        let host = host_label(&server);
        Ok(Self {
            http: build_http_client()?,
            server,
            token: String::new(),
            user_id: String::new(),
            device_id: String::new(),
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
    pub fn from_account(account: &crate::models::Account) -> Result<Self> {
        let server = normalize_server_url(&account.server_url)?;
        let mut client = Self::new(server)?;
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
        }
    }

    pub(crate) fn next_up_cache(
        &self,
    ) -> &moka::future::Cache<NextUpKey, Option<chrono::DateTime<chrono::Utc>>> {
        &self.next_up_dates
    }

    fn authorization(&self) -> String {
        authorization_header(
            &self.device_name,
            &self.device_id,
            Some(&self.user_id),
            Some(&self.token),
        )
    }

    /// Resolves an endpoint path against the server root.
    ///
    /// Paths are always relative and never start with `/`: `Url::join` treats a
    /// leading slash as root-relative, which happens to work here but silently
    /// breaks any deployment under a sub-path.
    fn endpoint(&self, path: &str) -> Result<Url> {
        Ok(self.server.join(path.trim_start_matches('/'))?)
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
        Ok(self.http.request(method, url).headers(self.headers()))
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        // Both are acceptable to Jellyfin; `Authorization` is the documented one
        // and `X-Emby-Token` keeps older reverse-proxy configs working.
        if let Ok(value) = HeaderValue::from_str(&self.authorization()) {
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
        if !self.token.is_empty()
            && let Ok(value) = HeaderValue::from_str(&self.token)
        {
            headers.insert("X-Emby-Token", value);
        }
        headers.insert(
            reqwest::header::ACCEPT,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            "X-Application-Id",
            HeaderValue::from_str(&self.app_name).unwrap_or_else(|_| HeaderValue::from_static("")),
        );
        headers
    }

    /// Unauthenticated request builder, for the handshake endpoints.
    fn unauth_request(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        let url = self.endpoint(path)?;
        let authorization = authorization_header(&self.device_name, &self.device_id, None, None);
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::AUTHORIZATION,
            HeaderValue::from_str(&authorization)
                .map_err(|_| Error::Other("device name is not a valid header value".into()))?,
        );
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
    pub async fn public_server_info_at(server: Url) -> Result<crate::models::PublicServerInfo> {
        let client = Self::new(server)?;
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
