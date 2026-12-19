//! Which messages the list of a mailbox shows, and whether it groups them
//! into conversations.

use serde_json::{Value, json};

use crate::model::{Email, keyword};

/// The quick filters above the message list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuickFilter {
    #[default]
    All,
    Unread,
    Flagged,
}

impl QuickFilter {
    pub const ALL: [QuickFilter; 3] = [QuickFilter::All, QuickFilter::Unread, QuickFilter::Flagged];

    pub fn as_str(self) -> &'static str {
        match self {
            QuickFilter::All => "all",
            QuickFilter::Unread => "unread",
            QuickFilter::Flagged => "flagged",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_str() == value.trim())
    }
}

/// How a mailbox is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListOptions {
    pub filter: QuickFilter,
    /// One entry per conversation (the newest message), or every message.
    pub grouped: bool,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self { filter: QuickFilter::All, grouped: true }
    }
}

impl ListOptions {
    /// The default listing is the one Kastell caches for each mailbox.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The `Email/query` filter for a mailbox (RFC 8621, 4.4.1). All
    /// properties of one condition must match.
    pub fn query_filter(&self, mailbox_id: &str) -> Value {
        let mut filter = json!({"inMailbox": mailbox_id});
        match self.filter {
            QuickFilter::All => {}
            QuickFilter::Unread => filter["notKeyword"] = json!(keyword::SEEN),
            QuickFilter::Flagged => filter["hasKeyword"] = json!(keyword::FLAGGED),
        }
        filter
    }

    /// Whether a message passes the quick filter, for showing the cache
    /// right away while the server is asked.
    pub fn matches(&self, email: &Email) -> bool {
        match self.filter {
            QuickFilter::All => true,
            QuickFilter::Unread => email.is_unread(),
            QuickFilter::Flagged => email.is_flagged(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_become_keyword_conditions() {
        let unread = ListOptions { filter: QuickFilter::Unread, grouped: true };
        assert_eq!(unread.query_filter("m"), json!({"inMailbox": "m", "notKeyword": "$seen"}));
        let flagged = ListOptions { filter: QuickFilter::Flagged, grouped: false };
        assert_eq!(flagged.query_filter("m"), json!({"inMailbox": "m", "hasKeyword": "$flagged"}));
        assert_eq!(ListOptions::default().query_filter("m"), json!({"inMailbox": "m"}));
        assert!(ListOptions::default().is_default());
        assert!(!flagged.is_default());
    }

    #[test]
    fn filter_names_round_trip() {
        for filter in QuickFilter::ALL {
            assert_eq!(QuickFilter::parse(filter.as_str()), Some(filter));
        }
        assert_eq!(QuickFilter::parse("other"), None);
    }
}
