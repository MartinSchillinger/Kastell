use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::capability;

/// The JMAP session resource (RFC 8620, section 2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub capabilities: BTreeMap<String, Value>,
    #[serde(default)]
    pub accounts: BTreeMap<String, SessionAccount>,
    #[serde(default)]
    pub primary_accounts: BTreeMap<String, String>,
    #[serde(default)]
    pub username: String,
    pub api_url: String,
    #[serde(default)]
    pub download_url: String,
    #[serde(default)]
    pub upload_url: String,
    #[serde(default)]
    pub event_source_url: String,
    #[serde(default)]
    pub state: String,
}

/// An account listed in the session resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionAccount {
    pub name: String,
    #[serde(default)]
    pub is_personal: bool,
    #[serde(default)]
    pub is_read_only: bool,
    #[serde(default)]
    pub account_capabilities: BTreeMap<String, Value>,
}

impl Session {
    /// Whether the server announces the given capability.
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.contains_key(capability)
    }

    /// How many objects one `/get` call may ask for.
    pub fn max_objects_in_get(&self) -> usize {
        self.core_limit("maxObjectsInGet")
    }

    /// How many objects one `/set` call may create, change and delete.
    pub fn max_objects_in_set(&self) -> usize {
        self.core_limit("maxObjectsInSet")
    }

    fn core_limit(&self, name: &str) -> usize {
        let limit = self.capabilities.get(capability::CORE).and_then(|core| core[name].as_u64());
        // Every server has to name one; 500 is the least RFC 8620 suggests.
        limit.and_then(|limit| usize::try_from(limit).ok()).unwrap_or(500).max(1)
    }

    /// Accounts of other users that share data of a capability with this
    /// user (for example their calendars): id and name, by id.
    pub fn shared_accounts(&self, capability: &str) -> Vec<(String, String)> {
        let primary = self.primary_account(capability);
        self.accounts
            .iter()
            .filter(|(id, account)| {
                Some(id.as_str()) != primary
                    && !account.is_personal
                    && account.account_capabilities.contains_key(capability)
            })
            .map(|(id, account)| (id.clone(), account.name.clone()))
            .collect()
    }

    /// The id of the primary account for a capability, for example mail.
    pub fn primary_account(&self, capability: &str) -> Option<&str> {
        self.primary_accounts.get(capability).map(String::as_str)
    }

    /// A session fetched without credentials lists no accounts. Stalwart
    /// answers unauthenticated requests this way instead of with HTTP 401.
    pub fn is_authenticated(&self) -> bool {
        !self.accounts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed copy of a real Stalwart 1.3 session response.
    pub(crate) const STALWART_SESSION: &str = r#"{
        "capabilities": {
            "urn:ietf:params:jmap:core": {"maxSizeUpload": 50000000, "maxCallsInRequest": 16},
            "urn:ietf:params:jmap:mail": {},
            "urn:ietf:params:jmap:calendars": {},
            "urn:ietf:params:jmap:contacts": {}
        },
        "accounts": {
            "b": {"name": "martin@example.org", "isPersonal": true, "isReadOnly": false,
                  "accountCapabilities": {"urn:ietf:params:jmap:mail": {"maxMailboxDepth": 10}}}
        },
        "primaryAccounts": {"urn:ietf:params:jmap:mail": "b", "urn:ietf:params:jmap:calendars": "b"},
        "username": "martin@example.org",
        "apiUrl": "https://mail.example.org/jmap/",
        "downloadUrl": "https://mail.example.org/jmap/download/{accountId}/{blobId}/{name}?accept={type}",
        "uploadUrl": "https://mail.example.org/jmap/upload/{accountId}/",
        "eventSourceUrl": "https://mail.example.org/jmap/eventsource/?types={types}&closeafter={closeafter}&ping={ping}",
        "state": "9900368c"
    }"#;

    #[test]
    fn parses_stalwart_session() {
        let session: Session = serde_json::from_str(STALWART_SESSION).unwrap();
        assert!(session.is_authenticated());
        assert!(session.has_capability(capability::MAIL));
        assert!(session.has_capability(capability::CALENDARS));
        assert!(!session.has_capability(capability::SIEVE));
        assert_eq!(session.primary_account(capability::MAIL), Some("b"));
        assert_eq!(session.primary_account(capability::CONTACTS), None);
        assert_eq!(session.accounts["b"].name, "martin@example.org");
        assert_eq!(session.api_url, "https://mail.example.org/jmap/");
    }

    #[test]
    fn reads_the_limits_of_the_server() {
        let mut session: Session = serde_json::from_str(STALWART_SESSION).unwrap();
        assert_eq!((session.max_objects_in_get(), session.max_objects_in_set()), (500, 500), "not named");
        let core = serde_json::json!({"maxObjectsInGet": 1000, "maxObjectsInSet": 0});
        session.capabilities.insert(capability::CORE.into(), core);
        assert_eq!((session.max_objects_in_get(), session.max_objects_in_set()), (1000, 1));
    }

    #[test]
    fn unauthenticated_session_has_no_accounts() {
        let json = r#"{"capabilities": {"urn:ietf:params:jmap:core": {}}, "accounts": {},
                       "primaryAccounts": {}, "username": "", "apiUrl": "https://x/jmap/", "state": "0"}"#;
        let session: Session = serde_json::from_str(json).unwrap();
        assert!(!session.is_authenticated());
    }
}
