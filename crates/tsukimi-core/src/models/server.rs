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
}
