//! Which messages the list of a mailbox shows, and whether it groups them
//! into conversations.

use serde_json::{Value, json};

use crate::model::{Email, keyword};
use crate::store::ListingEntry;

/// How many pinned conversations a list shows at most.
pub const PINNED_LIMIT: usize = 100;

/// Separates the mailbox id from the view in the key of a cached list
/// other than the default one. Mailbox ids do not contain it.
pub const VIEW_SEPARATOR: char = '\u{1f}';

/// What the cache keys of the other views of a mailbox start with.
pub fn view_prefix(mailbox_id: &str) -> String {
    format!("{mailbox_id}{VIEW_SEPARATOR}")
}

/// The quick filters above the message list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuickFilter {
    #[default]
    All,
    Unread,
    Flagged,
    /// Only pinned messages. Not one of the filters above the list: the
    /// list asks for these to show them above all others.
    Pinned,
}

impl QuickFilter {
    /// The filters above the list.
    pub const ALL: [QuickFilter; 3] = [QuickFilter::All, QuickFilter::Unread, QuickFilter::Flagged];

    pub fn as_str(self) -> &'static str {
        match self {
            QuickFilter::All => "all",
            QuickFilter::Unread => "unread",
            QuickFilter::Flagged => "flagged",
            QuickFilter::Pinned => "pinned",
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
            QuickFilter::Pinned => filter["hasKeyword"] = json!(keyword::PINNED),
        }
        filter
    }

    /// Where the list of `mailbox_id` in this view is cached: the default
    /// view under the mailbox id itself, every other one under the id with
    /// the view after [`VIEW_SEPARATOR`]. `None` for the pinned messages,
    /// which are read from the cached messages themselves.
    pub fn cache_key(&self, mailbox_id: &str) -> Option<String> {
        match self.filter {
            QuickFilter::Pinned => None,
            _ if self.is_default() => Some(mailbox_id.to_owned()),
            filter => {
                let grouping = if self.grouped { "threads" } else { "messages" };
                Some(format!("{}{}:{grouping}", view_prefix(mailbox_id), filter.as_str()))
            }
        }
    }

    /// Whether a message passes the quick filter, for showing the cache
    /// right away while the server is asked.
    pub fn matches(&self, email: &Email) -> bool {
        match self.filter {
            QuickFilter::All => true,
            QuickFilter::Unread => email.is_unread(),
            QuickFilter::Flagged => email.is_flagged(),
            QuickFilter::Pinned => email.is_pinned(),
        }
    }
}

/// What makes a row of the list: its conversation, or its message.
fn row_key(entry: &ListingEntry, grouped: bool) -> &str {
    if grouped { &entry.email.thread_id } else { &entry.email.id }
}

/// The rows of a list in the order it shows them: first the pinned
/// conversations (or messages) that pass the quick filter, newest first,
/// then all others. Each row says whether it is pinned.
///
/// A pinned conversation that the listing holds too is shown with the
/// listing's entry, which carries its newest message, and only once.
pub fn pinned_first<'a>(
    pinned: &'a [ListingEntry],
    listing: &'a [ListingEntry],
    options: ListOptions,
) -> Vec<(&'a ListingEntry, bool)> {
    let key = |entry: &'a ListingEntry| row_key(entry, options.grouped);
    let mut top: Vec<&ListingEntry> = Vec::new();
    for entry in pinned {
        if top.iter().any(|t| key(t) == key(entry)) {
            continue;
        }
        match listing.iter().find(|l| key(l) == key(entry)) {
            Some(listed) => top.push(listed),
            None if options.matches(&entry.email) => top.push(entry),
            None => {}
        }
    }
    top.sort_by(|a, b| b.email.received_at.cmp(&a.email.received_at));
    let mut rows: Vec<(&ListingEntry, bool)> = top.into_iter().map(|e| (e, true)).collect();
    rows.extend(listing.iter().filter(|e| !pinned.iter().any(|p| key(p) == key(e))).map(|e| (e, false)));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, thread: &str, received: &str, keywords: &[&str]) -> ListingEntry {
        let keywords: serde_json::Map<String, Value> =
            keywords.iter().map(|k| ((*k).to_owned(), json!(true))).collect();
        let email: Email =
            serde_json::from_value(json!({"id": id, "threadId": thread, "receivedAt": received, "keywords": keywords}))
                .unwrap();
        ListingEntry { email, thread_size: 1 }
    }

    fn ids(rows: &[(&ListingEntry, bool)]) -> Vec<(String, bool)> {
        rows.iter().map(|(e, pinned)| (e.email.id.clone(), *pinned)).collect()
    }

    #[test]
    fn pinned_conversations_come_first_and_only_once() {
        let listing = vec![
            entry("new", "t-new", "2026-12-21T10:00:00Z", &[]),
            entry("reply", "t-pin", "2026-12-20T10:00:00Z", &[]),
            entry("mid", "t-mid", "2026-12-19T10:00:00Z", &[]),
        ];
        let pinned = vec![
            // Older than the first page: shown from the pinned list.
            entry("old", "t-old", "2026-01-01T10:00:00Z", &[keyword::PINNED]),
            // Pinned before the reply came: shown with the listing's newest message.
            entry("first", "t-pin", "2026-12-01T10:00:00Z", &[keyword::PINNED]),
        ];
        let rows = pinned_first(&pinned, &listing, ListOptions::default());
        assert_eq!(
            ids(&rows),
            [("reply".into(), true), ("old".into(), true), ("new".into(), false), ("mid".into(), false)]
        );
    }

    #[test]
    fn pinned_rows_follow_the_quick_filter() {
        let unread = ListOptions { filter: QuickFilter::Unread, grouped: true };
        let pinned = vec![
            entry("read", "t1", "2026-12-01T10:00:00Z", &[keyword::PINNED, keyword::SEEN]),
            entry("unread", "t2", "2026-12-02T10:00:00Z", &[keyword::PINNED]),
        ];
        let rows = pinned_first(&pinned, &[], unread);
        assert_eq!(ids(&rows), [("unread".into(), true)]);
    }

    #[test]
    fn single_messages_are_pinned_one_by_one() {
        let single = ListOptions { filter: QuickFilter::All, grouped: false };
        let listing = vec![entry("b", "t", "2026-12-02T10:00:00Z", &[]), entry("a", "t", "2026-12-01T10:00:00Z", &[])];
        let pinned = vec![entry("a", "t", "2026-12-01T10:00:00Z", &[keyword::PINNED])];
        let rows = pinned_first(&pinned, &listing, single);
        assert_eq!(ids(&rows), [("a".into(), true), ("b".into(), false)]);
    }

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
        // Pinned is no filter the user picks, so a saved choice never holds it.
        assert_eq!(QuickFilter::parse("pinned"), None);
    }
}
