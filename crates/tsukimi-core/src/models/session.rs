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

    /// The product name, for labels and for the login screen's fallback when a
    /// server reports no `ProductName` of its own.
    ///
    /// Not a msgid: these are brand names, and a translator renaming them would
    /// be a bug rather than a translation. Prose that mentions the flavour goes
    /// through `t_fmt` and substitutes this as `{product}`.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Emby => "Emby",
            Self::Jellyfin => "Jellyfin",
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
    /// Which protocol this account speaks, or `None` for a blob written before
    /// the field existed.
    ///
    /// An `Option` rather than a plain [`ServerType`], because
    /// [`ServerType::default`] is `Emby`: `#[serde(default)]` on a plain field
    /// would decode every pre-existing account — overwhelmingly Jellyfin — as
    /// Emby and re-point it at a protocol its server does not speak. `None` is
    /// therefore a distinct state meaning "unknown, from an older build", and
    /// [`Self::server_type`] resolves it to `Jellyfin`, which is what the
    /// accounts that predate the field actually were.
    ///
    /// A live session always writes `Some(..)` — see the client's `session()`
    /// and `account()` — so `None` can only come off disk.
    #[serde(default)]
    pub server_type: Option<ServerType>,
}

impl Account {
    pub fn device_id(&self) -> String {
        self.server_url.clone()
    }

    /// The protocol to speak to this account's server.
    ///
    /// `None` means the blob predates the field; those accounts are Jellyfin,
    /// so that is the fallback — deliberately *not* [`ServerType::default`],
    /// which is Emby for wire-format compatibility with the legacy build.
    pub fn server_type(&self) -> ServerType {
        self.server_type.unwrap_or(ServerType::Jellyfin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_type_default_is_emby_and_that_is_the_trap() {
        // Pinned deliberately. `#[serde(default)]` on a plain `ServerType` field
        // would resolve a missing field to this value, silently moving every
        // account saved before the field existed onto the Emby protocol. If this
        // assertion ever needs to change, the `Option` in `Account` is the code
        // that must change with it.
        assert_eq!(ServerType::default(), ServerType::Emby);
    }

    #[test]
    fn an_account_blob_without_the_field_decodes_as_jellyfin() {
        // Shape written by every build before `server_type` existed.
        let blob = r#"{
            "server_url": "http://127.0.0.1:8096/",
            "server_name": "home",
            "user_id": "u1",
            "username": "li",
            "access_token": "token"
        }"#;
        let account: Account = serde_json::from_str(blob).expect("an old blob must still parse");

        // Raw state stays distinguishable: it is absent, not "some Jellyfin".
        assert_eq!(account.server_type, None);
        // … and the resolved protocol is Jellyfin, NOT `ServerType::default()`.
        assert_eq!(account.server_type(), ServerType::Jellyfin);
        assert_ne!(account.server_type(), ServerType::default());
    }

    #[test]
    fn an_explicit_server_type_round_trips() {
        for server_type in [ServerType::Emby, ServerType::Jellyfin] {
            let account = Account {
                server_url: "http://example.invalid/".into(),
                server_type: Some(server_type),
                ..Account::default()
            };
            let encoded = serde_json::to_string(&account).unwrap();
            let decoded: Account = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded.server_type(), server_type, "{encoded}");
        }
    }

    #[test]
    fn an_explicit_null_is_treated_as_absent() {
        // `Option<ServerType>` with `#[serde(default)]` also accepts an explicit
        // `null`, which is what a build that re-saved an old account in memory
        // writes. It must not become Emby on the second read either.
        let blob = r#"{
            "server_url": "http://x/",
            "server_name": "home",
            "user_id": "u1",
            "username": "li",
            "access_token": "token",
            "server_type": null
        }"#;
        let account: Account = serde_json::from_str(blob).unwrap();
        assert_eq!(account.server_type, None);
        assert_eq!(account.server_type(), ServerType::Jellyfin);
    }

    #[test]
    fn display_names_are_the_brands() {
        assert_eq!(ServerType::Jellyfin.display_name(), "Jellyfin");
        assert_eq!(ServerType::Emby.display_name(), "Emby");
    }
}
