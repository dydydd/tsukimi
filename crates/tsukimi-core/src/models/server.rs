//! Server identity: what `System/Info` and `System/Info/Public` return.

use serde::{
    Deserialize,
    Serialize,
};

/// Authenticated server info. Exposes the LAN/WAN split so the client can tell
/// whether it is talking to the local instance.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct ServerInfo {
    #[serde(rename = "ServerName", default)]
    pub server_name: String,
    #[serde(rename = "Version", default)]
    pub version: String,
    #[serde(rename = "LocalAddress", default)]
    pub local_address: String,
    #[serde(rename = "WanAddress", default)]
    pub wan_address: String,
}

/// Pre-login server info, used to show the server name on the login screen.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct PublicServerInfo {
    #[serde(rename = "ServerName", default)]
    pub server_name: String,
    #[serde(rename = "Version", default)]
    pub version: String,
    /// `"Jellyfin Server"`, `"Emby Server"`, or whatever a fork calls itself.
    ///
    /// Worth carrying because the login screen otherwise has to guess the
    /// protocol from the user's own selection, and a wrong guess produces a
    /// confusing failure. A fork or a proxy will report something unexpected,
    /// so treat this as a display string and never parse it to decide behaviour.
    #[serde(rename = "ProductName", default)]
    pub product_name: String,
    /// The server's own id, stable for the life of an install.
    #[serde(rename = "Id", default)]
    pub id: String,
}
