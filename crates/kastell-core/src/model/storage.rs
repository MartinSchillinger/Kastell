//! Storage limits of an account (JMAP Quotas, RFC 9425; IMAP QUOTA,
//! RFC 9208).

use serde::Deserialize;

/// From this share of the limit on, Kastell warns that the space runs out.
pub const NEARLY_FULL: f64 = 0.9;

/// A storage limit of the account, in bytes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quota {
    pub id: String,
    /// "octets" for bytes, "count" for a number of objects.
    #[serde(default)]
    pub resource_type: String,
    #[serde(default)]
    pub used: u64,
    /// The limit the server enforces; `None` if it only warns.
    #[serde(default)]
    pub hard_limit: Option<u64>,
    #[serde(default)]
    pub soft_limit: Option<u64>,
    /// From here on the server itself warns.
    #[serde(default)]
    pub warn_limit: Option<u64>,
    #[serde(default)]
    pub name: Option<String>,
    /// What counts against it, such as "Email" and "FileNode". Empty if
    /// the server does not say.
    #[serde(default)]
    pub types: Vec<String>,
}

impl Quota {
    /// The limit that counts for the user: the hard one, else the soft one.
    pub fn limit(&self) -> Option<u64> {
        self.hard_limit.or(self.soft_limit).filter(|limit| *limit > 0)
    }

    /// How much of the limit is used, from 0.0 (also without a limit) up.
    pub fn share(&self) -> f64 {
        self.limit().map_or(0.0, |limit| self.used as f64 / limit as f64)
    }

    /// At 90 % of the limit, or past the server's own warning mark.
    pub fn is_nearly_full(&self) -> bool {
        self.limit().is_some() && self.share() >= NEARLY_FULL || self.warn_limit.is_some_and(|w| self.used >= w)
    }
}
