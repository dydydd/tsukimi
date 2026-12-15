use thiserror::Error;

use crate::models::ServerType;

#[derive(Debug, Error)]
pub enum Error {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("toml decode error: {0}")]
    TomlDecode(#[from] toml::de::Error),

    #[error("toml encode error: {0}")]
    TomlEncode(#[from] toml::ser::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("url parse error: {0}")]
    Url(#[from] url::ParseError),

    #[error("not authenticated")]
    NotAuthenticated,

    #[error("authentication failed: {0}")]
    Authentication(String),

    #[error("server returned status {status}: {body}")]
    Server { status: u16, body: String },

    /// The server does not implement the feature at all.
    ///
    /// Emby lacks a handful of Jellyfin endpoints (`Shows/NextUp`, media
    /// segments), and the old client refused to guess at a workaround. Returning
    /// an empty result would make the UI render an empty shelf as if the library
    /// simply had nothing in it, which is a different and wrong statement.
    ///
    /// The wording avoids a copula on purpose: `feature` is a noun phrase of
    /// varying number ("merged next up", "skippable media segments"), and
    /// "… segments is not supported" reads like a bug.
    #[error("{} does not support {}", server_label(*.server_type), .feature)]
    Unsupported {
        feature: &'static str,
        server_type: ServerType,
    },

    #[error("{0}")]
    Other(String),
}

/// The name a user would recognise for a server flavour.
///
/// Kept here rather than as a `Display` impl on [`ServerType`] because that type
/// belongs to the model layer, which must not grow presentation concerns for the
/// sake of one error message.
fn server_label(server_type: ServerType) -> &'static str {
    match server_type {
        ServerType::Emby => "Emby",
        ServerType::Jellyfin => "Jellyfin",
    }
}

pub type Result<T> = std::result::Result<T, Error>;
