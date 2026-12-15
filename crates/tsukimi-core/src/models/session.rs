//! Authentication and the logged-in user, plus the locally persisted account.

use serde::{
    Deserialize,
    Serialize,
};

/// Permissions the server grants the user. Only the administrator bit is used
/// today; the rest of the policy body is ignored rather than modelled.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct Policy {
    #[serde(rename = "IsAdministrator", default)]
    pub is_administrator: bool,
}

/// The name the client uses for [`Policy`].
pub type UserPolicy = Policy;

/// Which server flavour an account points at. Kept so persisted accounts keep
/// round-tripping after the migration; the value is stored by index.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum ServerType {
    #[default]
    Emby,
    Jellyfin,
}

impl ServerType {
    pub fn index(self) -> u32 {
        match self {
            Self::Emby => 0,
            Self::Jellyfin => 1,
        }
    }

    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::Jellyfin,
            _ => Self::Emby,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct User {
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "ServerId", default)]
    pub server_id: Option<String>,
    #[serde(rename = "PrimaryImageTag", default)]
    pub primary_image_tag: Option<String>,
    #[serde(rename = "Policy", default)]
    pub policy: Policy,
}

/// Response of `Users/AuthenticateByName`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct LoginResponse {
    #[serde(rename = "User", default)]
    pub user: User,
    #[serde(rename = "AccessToken", default)]
    pub access_token: String,
    #[serde(rename = "ServerId", default)]
    pub server_id: Option<String>,
}

/// An account as persisted locally by this app, including where it points.
///
/// Not a Jellyfin wire type: the field names are this app's own and are stored
/// in the account list, so they must stay stable across releases.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct Account {
    pub server_url: String,
    pub server_name: String,
    pub user_id: String,
    pub username: String,
    pub access_token: String,
}

impl Account {
    pub fn device_id(&self) -> String {
        self.server_url.clone()
    }
}
