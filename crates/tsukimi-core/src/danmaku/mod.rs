//! Dandanplay search, episode listing and comment fetching, without a toolkit.
//!
//! # Why this module exists
//!
//! The dialog that matches a comment set to the playing episode lives in
//! `tsukimi-ui`, which cannot be imported from here. So this module owns the
//! network and the wire parsing, exposes [`DanmakuCatalog`] over core-owned types,
//! and the UI implements its own `DanmakuCatalog` trait on top of it — the one
//! place the two crates meet.
//!
//! # Credentials
//!
//! Every request must be signed (`x-appid`, `x-timestamp`, `x-signature`; see
//! `dandanapi_client::RequestHeaderGenerator`). The appid/secret pair is *not* in
//! this repository: the legacy build hard-coded the appid in
//! `src_legacy/ui/mpv/danmaku_client.rs` and derived the secret in `crates/yzlm`,
//! and the `data/dandanapi-secret.age` file it used before that is dead — commit
//! 9ffd26c deleted both the `SecretGenerator` decryptor and its only caller, and
//! left the ciphertext behind with no identity to open it.
//!
//! Rather than move a credential into a new crate, this module reads it from the
//! environment or from [`DanmakuCredentials`] and reports
//! [`DanmakuError::NotConfigured`] when neither is present. That error is what the
//! dialog renders as `Unavailable`, the same state the legacy popover showed on
//! `SecretNotExist`.
//!
//! # Units
//!
//! The API sends comment times as **seconds** (`comment_get_comment.rs`: "格式为
//! 0.00，单位为秒"); the overlay engine works in milliseconds. The conversion
//! happens once, in [`DanmakuComment::from_api`], and is covered by tests.

mod types;

pub use types::{
    AnimeType,
    DanmakuComment,
    DanmakuEpisode,
    DanmakuMatch,
    DanmakuMode,
};

use dandanapi_client::{
    BangumiGetBangumiDetails,
    ClientPrelude,
    CommentGetComment,
    CommentGetCommentParams,
    DanDanClient,
    SearchSearchAnime,
    SearchSearchAnimeParams,
};

/// Environment variable holding the dandanplay appid.
pub const APPID_ENV: &str = "TSUKIMI_DANDANPLAY_APPID";
/// Environment variable holding the request-signing secret.
pub const SECRET_ENV: &str = "TSUKIMI_DANDANPLAY_SECRET";

/// The ordered pair the request signer needs.
///
/// Held as `Box<str>` rather than `String` because it is built once and only ever
/// read; the `Debug` implementation is hand-written so a stray `{:?}` in a log line
/// cannot leak the secret.
#[derive(Clone)]
pub struct DanmakuCredentials {
    appid: Box<str>,
    secret: Box<str>,
}

impl DanmakuCredentials {
    pub fn new(appid: impl Into<Box<str>>, secret: impl Into<Box<str>>) -> Self {
        Self {
            appid: appid.into(),
            secret: secret.into(),
        }
    }

    /// Reads [`APPID_ENV`] and [`SECRET_ENV`].
    ///
    /// `None` when either is absent or blank. A pair with one half missing cannot
    /// sign anything, so it is treated as no credential at all rather than as a
    /// request that would fail later with an opaque 401.
    pub fn from_env() -> Option<Self> {
        let appid = std::env::var(APPID_ENV).ok()?;
        let secret = std::env::var(SECRET_ENV).ok()?;
        Self::from_parts(appid, secret)
    }

    /// Resolves a credential for a shipped build, in priority order:
    ///
    /// 1. the environment pair ([`APPID_ENV`] + [`SECRET_ENV`]), which always wins
    ///    so an operator can override a release build;
    /// 2. with `danmaku-bundled-secret`, the appid compiled in from
    ///    `TSUKIMI_DANDANPLAY_APPID` plus the secret derived by `yzlm`.
    ///
    /// The appid is never a source literal. `option_env!` reads it at build time,
    /// so the open-source build compiles to `None` and reports `NotConfigured`
    /// rather than shipping a credential, and the distribution build opts in by
    /// exporting the variable.
    pub fn resolve() -> Option<Self> {
        if let Some(credentials) = Self::from_env() {
            return Some(credentials);
        }

        #[cfg(feature = "danmaku-bundled-secret")]
        {
            let appid = option_env!("TSUKIMI_DANDANPLAY_APPID")?;
            return Self::from_parts(appid, yzlm::yzlm());
        }

        #[cfg(not(feature = "danmaku-bundled-secret"))]
        None
    }

    /// Validates lengths only. The API decides whether the pair is *correct*; this
    /// only rejects the shapes that cannot be signed at all.
    pub fn from_parts(appid: impl Into<Box<str>>, secret: impl Into<Box<str>>) -> Option<Self> {
        let appid = appid.into();
        let secret = secret.into();
        let usable = |value: &str| !value.trim().is_empty() && !value.chars().any(char::is_control);
        (usable(&appid) && usable(&secret)).then_some(Self { appid, secret })
    }
}

impl std::fmt::Debug for DanmakuCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DanmakuCredentials")
            .field("appid", &self.appid)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// Why a danmaku request could not be answered.
///
/// [`DanmakuError::NotConfigured`] is deliberately distinct from
/// [`DanmakuError::Transport`]: the first is a build/deployment problem the user
/// cannot fix by retrying, the second is transient.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DanmakuError {
    #[error(
        "no dandanplay credential is configured; set {APPID_ENV} and {SECRET_ENV}, or pass \
         DanmakuCredentials"
    )]
    NotConfigured,

    #[error("the dandanplay request failed: {0}")]
    Transport(String),

    #[error("the dandanplay service rejected the request: {0}")]
    Rejected(String),

    /// Another catalog in this process already installed a different appid.
    ///
    /// The signer lives in a process-wide `OnceLock` inside `dandanapi_client`, so
    /// the first credential wins for the whole process. Two appids cannot coexist.
    #[error(
        "this process already signs dandanplay requests as appid {installed}, so it cannot also \
         sign as {requested}"
    )]
    CredentialConflict {
        installed: String,
        requested: String,
    },
}

impl From<dandanapi_client::DandanapiError> for DanmakuError {
    fn from(error: dandanapi_client::DandanapiError) -> Self {
        match error {
            // A header that cannot be built means the credential contains
            // something the HTTP layer refuses; that is a configuration fault.
            dandanapi_client::DandanapiError::InvalidHeaderValue(_) => DanmakuError::NotConfigured,
            dandanapi_client::DandanapiError::SecretGenerationError(message) => {
                DanmakuError::NotConfigured.with_context(message)
            }
            dandanapi_client::DandanapiError::HttpError(error) => {
                DanmakuError::Transport(error.to_string())
            }
            dandanapi_client::DandanapiError::SerdeError(error) => {
                DanmakuError::Rejected(error.to_string())
            }
        }
    }
}

/// The route futures yield `dandanapi::Error`, which only wraps the HTTP layer:
/// every route in this module deserialises into a typed body, so the only
/// failure it reports is transport-level.
impl From<dandanapi_client::Error> for DanmakuError {
    fn from(error: dandanapi_client::Error) -> Self {
        match error {
            dandanapi_client::Error::HttpError(error) => {
                let message = error.to_string();
                // A 401/403 here means the pair is configured but wrong, which the
                // user cannot fix; anything else is worth a retry.
                match error.status().map(|status| status.as_u16()) {
                    Some(401 | 403) => DanmakuError::Rejected(message),
                    _ => DanmakuError::Transport(message),
                }
            }
        }
    }
}

impl DanmakuError {
    /// Keeps the typed variant but appends the library's own explanation.
    ///
    /// `NotConfigured` carries no payload because the common case has no extra
    /// detail; a message from the signer still has to reach the log.
    fn with_context(self, context: String) -> Self {
        match self {
            DanmakuError::NotConfigured => {
                tracing::warn!(detail = %context, "danmaku credential is unusable");
                self
            }
            other => other,
        }
    }
}

/// The three network calls the danmaku dialog makes.
///
/// Construct with [`DanmakuCatalog::from_env`] (returns `None` when unconfigured)
/// or [`DanmakuCatalog::new`]. Cloning is cheap: the underlying client is a
/// `reqwest::Client` handle and the signing credential is shared.
#[derive(Clone)]
pub struct DanmakuCatalog {
    client: DanDanClient,
}

impl std::fmt::Debug for DanmakuCatalog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DanmakuCatalog")
            .finish_non_exhaustive()
    }
}

impl DanmakuCatalog {
    /// A catalog that signs with `credentials`.
    ///
    /// The signing header generator lives in a process-wide `OnceLock` inside
    /// `dandanapi_client`, so the *first* credential wins for the whole process.
    /// A second call therefore reports "already initialized", which is reused
    /// rather than treated as failure — but a first call whose appid cannot be a
    /// header value leaves the generator unset, and every later request would go
    /// unsigned, so that case is an error.
    pub fn new(credentials: DanmakuCredentials) -> Result<Self, DanmakuError> {
        match DanDanClient::init(
            credentials.appid.to_string(),
            credentials.secret.to_string(),
        ) {
            Ok(()) => {}
            // The signer is already installed. That is fine *if* it holds the
            // same appid; see the check below.
            Err(dandanapi_client::DandanapiError::SecretGenerationError(_)) => {}
            Err(error) => return Err(error.into()),
        }

        let client = DanDanClient::instance();

        // `DanDanClient::init` writes a process-wide `OnceLock`, so the *first*
        // caller decides the credential for every later catalog in the process,
        // and the second `init` merely reports "already initialized". Silently
        // reusing it would mean a catalog asked to sign with appid B quietly signs
        // with appid A — the kind of wrong-server bug that only shows up in the
        // field. Compare what the signer actually installed and refuse a mismatch.
        let installed = client
            .headers("/api/v2/")
            .and_then(|headers| {
                headers
                    .get("x-appid")
                    .map(|value| value.as_bytes().to_vec())
            })
            .and_then(|bytes| String::from_utf8(bytes).ok());

        match installed {
            None => Err(DanmakuError::NotConfigured),
            Some(appid) if appid == *credentials.appid => Ok(Self { client }),
            Some(installed) => Err(DanmakuError::CredentialConflict {
                installed,
                requested: credentials.appid.to_string(),
            }),
        }
    }

    /// [`DanmakuCatalog::new`] from [`DanmakuCredentials::resolve`].
    ///
    /// `None` when no usable pair is available, which is the normal state for a
    /// build without a bundled credential.
    pub fn from_env() -> Option<Result<Self, DanmakuError>> {
        DanmakuCredentials::resolve().map(Self::new)
    }

    /// A catalog over a caller-supplied HTTP client, for tests and for a caller
    /// that pools connections itself.
    pub fn with_client(client: reqwest::Client) -> Self {
        Self {
            client: DanDanClient::with_client(client),
        }
    }

    /// Free-text title search.
    ///
    /// Hits without an `animeId` are dropped: the episode lookup needs one.
    pub async fn search_titles(
        &self, keyword: String, anime_type: AnimeType,
    ) -> Result<Vec<DanmakuMatch>, DanmakuError> {
        let response = self
            .client
            .route(SearchSearchAnime {
                params: SearchSearchAnimeParams {
                    keyword,
                    r#type: anime_type.into(),
                    v2: true,
                },
            })
            .await?;

        check_base(&response.response_base)?;

        Ok(response
            .animes
            .unwrap_or_default()
            .into_iter()
            .filter_map(DanmakuMatch::from_api)
            .collect())
    }

    /// Episodes of the title `title_id` (dandanplay's `animeId`).
    ///
    /// # Why this is not `/search/episodes`
    ///
    /// The legacy dialog called `/api/v2/search/episodes` with the title as the
    /// keyword and then picked the entry whose `animeId` matched the id it already
    /// had. That round-trip re-searches by text, so two titles sharing a name can
    /// return the *other* one's episodes, and it silently yields nothing when the
    /// keyword no longer matches.
    ///
    /// `/api/v2/bangumi/{id}` takes the id that was already chosen and returns
    /// that title's episode list directly. Same data, no ambiguity, one request.
    pub async fn list_episodes(&self, title_id: i64) -> Result<Vec<DanmakuEpisode>, DanmakuError> {
        let response = self
            .client
            .route(BangumiGetBangumiDetails {
                bangumi_id: title_id.to_string(),
            })
            .await?;

        check_base(&response.response_base)?;

        Ok(response
            .bangumi
            .and_then(|bangumi| bangumi.episodes)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .filter_map(|(index, episode)| DanmakuEpisode::from_api(episode, index))
            .collect())
    }

    /// Comments of the episode `episode_id` (dandanplay's `episodeId`).
    ///
    /// Related third-party comment sets are included (`withRelated`), matching the
    /// legacy client. `chConvert` stays 0: the overlay renders whatever the server
    /// sends, and converting script would corrupt a Japanese or English comment.
    pub async fn fetch_comments(
        &self, episode_id: i64,
    ) -> Result<Vec<DanmakuComment>, DanmakuError> {
        let response = self
            .client
            .route(CommentGetComment {
                episode_id,
                params: CommentGetCommentParams {
                    from: 0,
                    with_related: true,
                    ch_convert: 0,
                },
            })
            .await?;

        // `CommentResponseV2` has no `ResponseBase` — only `count` and `comments` —
        // so there is no success flag to inspect here. The route already treats a
        // non-2xx status as an error, which is the only failure signal this
        // endpoint gives.
        Ok(response
            .comments
            .unwrap_or_default()
            .into_iter()
            .filter_map(DanmakuComment::from_api)
            .collect())
    }
}

/// Rejects a body the API marked as failed.
///
/// The generated types a comment response uses (`CommentResponseV2`) have no
/// `ResponseBase`, so this only applies where the field exists. `success: None` is
/// treated as success: the field is optional in the schema and a body that parsed
/// into the expected shape is already evidence the request worked.
fn check_base(base: &dandanapi_client::ResponseBase) -> Result<(), DanmakuError> {
    if base.success == Some(false) || base.error_code.is_some_and(|code| code != 0) {
        let message = base
            .error_message
            .clone()
            .or_else(|| base.error_detail.clone())
            .unwrap_or_else(|| match base.error_code {
                Some(code) => format!("error code {code}"),
                None => "unspecified failure".to_string(),
            });
        return Err(DanmakuError::Rejected(message));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_reject_blank_halves() {
        for (appid, secret) in [
            ("", "secret"),
            ("appid", ""),
            ("   ", "secret"),
            ("appid", "  "),
        ] {
            assert!(
                DanmakuCredentials::from_parts(appid, secret).is_none(),
                "({appid:?}, {secret:?}) cannot sign a request"
            );
        }

        assert!(DanmakuCredentials::from_parts("appid", "secret").is_some());
    }

    #[test]
    fn credentials_reject_control_characters() {
        // A newline would travel in a header value; the HTTP layer rejects it, so
        // refuse it here where the error can still name the setting.
        assert!(DanmakuCredentials::from_parts("app\nid", "secret").is_none());
        assert!(DanmakuCredentials::from_parts("appid", "sec\tret").is_none());
    }

    #[test]
    fn credentials_debug_hides_the_secret() {
        let credentials = DanmakuCredentials::new("appid", "hunter2");
        let shown = format!("{credentials:?}");

        assert!(shown.contains("appid"));
        assert!(
            !shown.contains("hunter2"),
            "the secret must never reach a log line: {shown}"
        );
    }

    #[test]
    fn a_rejected_body_becomes_a_rejection_not_a_transport_error() {
        let base = dandanapi_client::ResponseBase {
            error_code: Some(403),
            success: Some(false),
            error_message: Some("bad signature".into()),
            error_detail: None,
        };

        assert_eq!(
            check_base(&base),
            Err(DanmakuError::Rejected("bad signature".into()))
        );
    }

    #[test]
    fn a_non_zero_error_code_without_success_false_is_still_a_rejection() {
        let base = dandanapi_client::ResponseBase {
            error_code: Some(1),
            success: None,
            error_message: None,
            error_detail: Some("detail".into()),
        };

        assert_eq!(
            check_base(&base),
            Err(DanmakuError::Rejected("detail".into()))
        );
    }

    #[test]
    fn a_clean_body_passes() {
        for base in [
            dandanapi_client::ResponseBase {
                error_code: Some(0),
                success: Some(true),
                error_message: None,
                error_detail: None,
            },
            // The field is optional in the schema; a parsed body is enough.
            dandanapi_client::ResponseBase {
                error_code: None,
                success: None,
                error_message: None,
                error_detail: None,
            },
        ] {
            assert_eq!(check_base(&base), Ok(()));
        }
    }

    #[test]
    fn not_configured_explains_how_to_fix_it() {
        let message = DanmakuError::NotConfigured.to_string();

        assert!(message.contains(APPID_ENV), "{message}");
        assert!(message.contains(SECRET_ENV), "{message}");
    }

    #[test]
    fn a_second_catalog_with_a_different_appid_is_refused() {
        // `DanDanClient::init` writes a process-wide `OnceLock`: the first caller
        // owns the credential for the whole process and a second `init` only
        // reports "already initialized". Verified behaviour is that the *first*
        // appid stays installed, so a second catalog asking to sign as a different
        // appid must be refused rather than silently signing as the first.
        //
        // This is the one test that touches the global signer. Both assertions live
        // here on purpose: the signer is process-wide, so two `#[test]`s would run
        // concurrently and whichever ran second would see the other's appid.
        let first = DanmakuCatalog::new(DanmakuCredentials::new("appid-one", "secret-one"));
        assert!(first.is_ok(), "the first init must succeed: {first:?}");

        // Repeating the same credential is a no-op, not a conflict: a caller that
        // rebuilds its catalog must not be locked out.
        let again = DanmakuCatalog::new(DanmakuCredentials::new("appid-one", "secret-one"));
        assert!(again.is_ok(), "same credential must be reusable: {again:?}");

        let conflict = DanmakuCatalog::new(DanmakuCredentials::new("appid-two", "secret-two"));

        match conflict {
            Err(DanmakuError::CredentialConflict {
                installed,
                requested,
            }) => {
                assert_eq!(installed, "appid-one");
                assert_eq!(requested, "appid-two");
            }
            other => {
                panic!("a second appid must be refused, not silently ignored; got {other:?}")
            }
        }
    }
}
