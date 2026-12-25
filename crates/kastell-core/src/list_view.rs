//! Which messages the list of a mailbox shows, and whether it groups them
//! into conversations.

use jiff::{Timestamp, civil::DateTime};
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

/// When a message was received. Servers write it in different time zones, so
/// the texts of two accounts cannot be compared.
fn received(entry: &ListingEntry) -> Timestamp {
    entry.email.received_at.parse().unwrap_or(Timestamp::MIN)
}

/// A conversation (or message) that was snoozed and is in the inbox again. It
/// stands where a message received at `at` would.
#[derive(Debug, Clone, PartialEq)]
pub struct ReturnedEntry {
    pub entry: ListingEntry,
    /// When it came back.
    pub at: Timestamp,
    /// The time the user chose.
    pub until: DateTime,
}

/// What one folder adds to a list that shows one folder or several at once,
/// such as the inboxes of all accounts.
#[derive(Debug, Clone, Copy)]
pub struct ListPart<'a> {
    pub pinned: &'a [ListingEntry],
    /// What came back after it was snoozed, the last one first.
    pub returned: &'a [ReturnedEntry],
    pub listing: &'a [ListingEntry],
    /// The folder has older messages than the listing holds, and they can
    /// be loaded.
    pub more: bool,
}

impl<'a> ListPart<'a> {
    /// How far back the listing goes. Older messages may be missing.
    fn end(&self) -> Option<Timestamp> {
        self.listing.iter().map(received).min().filter(|_| self.more)
    }

    /// The rows of the folder: the pinned ones first, then all others.
    fn rows(&self, part: usize, options: ListOptions) -> Vec<MergedRow<'a>> {
        let mut rows: Vec<MergedRow<'a>> = pinned_first(self.pinned, self.listing, options)
            .into_iter()
            .map(|(entry, pinned)| MergedRow { part, entry, pinned, returned: None })
            .collect();
        let end = self.end();
        for returned in self.returned {
            let key = row_key(&returned.entry, options.grouped);
            let shown = rows.iter().position(|row| row_key(row.entry, options.grouped) == key);
            // The list has the entry as it is now. If that is another message,
            // the conversation has a new answer and is where that belongs.
            let entry = match shown {
                Some(at) if rows[at].entry.email.id != returned.entry.email.id => continue,
                Some(at) if rows[at].pinned => {
                    rows[at].returned = Some(returned);
                    continue;
                }
                Some(at) => rows.remove(at).entry,
                None if options.matches(&returned.entry.email) => &returned.entry,
                None => continue,
            };
            let below = rows.iter().position(|row| !row.pinned && row.at() < returned.at);
            match below {
                Some(at) => rows.insert(at, MergedRow { part, entry, pinned: false, returned: Some(returned) }),
                // Its place is further down than the list goes so far.
                None if end.is_some_and(|end| returned.at < end) => {}
                None => rows.push(MergedRow { part, entry, pinned: false, returned: Some(returned) }),
            }
        }
        rows
    }
}

/// A row of a list.
#[derive(Debug, Clone, Copy)]
pub struct MergedRow<'a> {
    /// The index of the folder the row is from.
    pub part: usize,
    pub entry: &'a ListingEntry,
    pub pinned: bool,
    /// Set if it was snoozed and came back.
    pub returned: Option<&'a ReturnedEntry>,
}

impl MergedRow<'_> {
    /// The time the row is sorted by: when it was received or came back.
    pub fn at(&self) -> Timestamp {
        self.returned.map_or_else(|| received(self.entry), |returned| returned.at)
    }
}

/// The parts that have to load older messages before the list can go on.
/// The merged list ends where the first of them ends.
pub fn parts_to_continue(parts: &[ListPart]) -> Vec<usize> {
    let Some(end) = parts.iter().filter_map(ListPart::end).max() else { return Vec::new() };
    parts.iter().enumerate().filter(|(_, part)| part.end() == Some(end)).map(|(index, _)| index).collect()
}

/// The rows of a list. One folder keeps the order its server gave; of several
/// folders the pinned ones of all come first, then all others, each newest
/// first.
///
/// Every folder is loaded page by page. Below the oldest message loaded of
/// one folder, messages of that folder would be missing between those of the
/// others, so the list ends there until the folder has loaded more.
pub fn merged<'a>(parts: &[ListPart<'a>], options: ListOptions) -> Vec<MergedRow<'a>> {
    if let [only] = parts {
        return only.rows(0, options);
    }
    let end = parts.iter().filter_map(ListPart::end).max();
    let mut rows: Vec<(Timestamp, MergedRow<'a>)> = parts
        .iter()
        .enumerate()
        .flat_map(|(part, list)| list.rows(part, options))
        .map(|row| (row.at(), row))
        .filter(|(at, row)| row.pinned || end.is_none_or(|end| *at >= end))
        .collect();
    rows.sort_by(|(a, row), (b, other)| other.pinned.cmp(&row.pinned).then(b.cmp(a)));
    rows.into_iter().map(|(_, row)| row).collect()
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

    fn merged_ids(parts: &[ListPart]) -> Vec<String> {
        merged(parts, ListOptions::default()).iter().map(|r| format!("{}:{}", r.part, r.entry.email.id)).collect()
    }

    #[test]
    fn several_folders_make_one_list_by_date() {
        let work = [entry("a", "t1", "2026-12-21T10:00:00Z", &[]), entry("b", "t2", "2026-12-19T10:00:00Z", &[])];
        // The same ids as in the other account.
        let home = [entry("a", "t1", "2026-12-20T10:00:00Z", &[])];
        let pinned = [entry("p", "t9", "2026-01-01T10:00:00Z", &[keyword::PINNED])];
        let parts = [
            ListPart { returned: &[], pinned: &[], listing: &work, more: false },
            ListPart { returned: &[], pinned: &pinned, listing: &home, more: false },
        ];
        assert_eq!(merged_ids(&parts), ["1:p", "0:a", "1:a", "0:b"]);
        assert!(parts_to_continue(&parts).is_empty());
    }

    #[test]
    fn accounts_in_different_time_zones_are_in_order() {
        let imap = [entry("later", "t1", "2026-12-21T10:30:00-05:00", &[])];
        let jmap = [entry("sooner", "t2", "2026-12-21T12:00:00Z", &[])];
        let parts = [&jmap, &imap].map(|listing| ListPart { returned: &[], pinned: &[], listing, more: false });
        assert_eq!(merged_ids(&parts), ["1:later", "0:sooner"]);
    }

    #[test]
    fn a_merged_list_ends_where_a_folder_has_more_to_load() {
        let busy = [entry("b1", "t1", "2026-12-21T10:00:00Z", &[]), entry("b2", "t2", "2026-12-20T10:00:00Z", &[])];
        let quiet = [entry("q1", "t1", "2026-12-20T12:00:00Z", &[]), entry("q2", "t2", "2026-12-01T10:00:00Z", &[])];
        let part = |listing, more| ListPart { returned: &[], pinned: &[], listing, more };
        // Between b2 and q2 there may be more of the busy folder.
        let parts = [part(&busy, true), part(&quiet, true)];
        assert_eq!(merged_ids(&parts), ["0:b1", "1:q1", "0:b2"]);
        assert_eq!(parts_to_continue(&parts), [0]);
        // Once it is known to end there, the other one goes on.
        let parts = [part(&busy, false), part(&quiet, true)];
        assert_eq!(merged_ids(&parts), ["0:b1", "1:q1", "0:b2", "1:q2"]);
        assert_eq!(parts_to_continue(&parts), [1]);
        // An empty folder holds nothing back.
        let parts = [part(&busy, false), part(&[], true)];
        assert_eq!(merged_ids(&parts).len(), 2);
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

    fn back(entry: ListingEntry, at: &str) -> ReturnedEntry {
        ReturnedEntry { entry, at: at.parse().unwrap(), until: "2026-12-22T08:00:00".parse().unwrap() }
    }

    fn returned_ids(part: ListPart, options: ListOptions) -> Vec<String> {
        let mark = |row: &MergedRow| if row.returned.is_some() { "*" } else { "" };
        merged(&[part], options).iter().map(|row| format!("{}{}", row.entry.email.id, mark(row))).collect()
    }

    #[test]
    fn what_came_back_stands_where_a_new_message_would() {
        let listing = [
            entry("new", "t1", "2026-12-23T10:00:00Z", &[]),
            entry("mid", "t2", "2026-12-21T10:00:00Z", &[]),
            entry("back", "t3", "2026-12-20T10:00:00Z", &[keyword::SEEN]),
        ];
        // As it was when it came back.
        let returned = [back(entry("back", "t3", "2026-12-20T10:00:00Z", &[]), "2026-12-22T07:00:00Z")];
        let part = ListPart { pinned: &[], returned: &returned, listing: &listing, more: false };
        assert_eq!(returned_ids(part, ListOptions::default()), ["new", "back*", "mid"]);
        assert!(!merged(&[part], ListOptions::default())[1].entry.email.is_unread(), "as it is now");

        // It is older than what is loaded, and has no other row.
        let part = ListPart { listing: &listing[..2], more: true, ..part };
        assert_eq!(returned_ids(part, ListOptions::default()), ["new", "back*", "mid"]);
        let part = ListPart { listing: &listing[..1], more: true, ..part };
        assert_eq!(returned_ids(part, ListOptions::default()), ["new"], "its place is not loaded yet");
        let part = ListPart { more: false, ..part };
        assert_eq!(returned_ids(part, ListOptions::default()), ["new", "back*"]);

        let flagged = ListOptions { filter: QuickFilter::Flagged, grouped: true };
        assert!(returned_ids(ListPart { listing: &[], ..part }, flagged).is_empty());
    }

    #[test]
    fn an_answer_or_a_pin_decides_where_a_returned_conversation_stands() {
        let returned = [back(entry("back", "t3", "2026-12-20T10:00:00Z", &[]), "2026-12-22T07:00:00Z")];
        let answered =
            [entry("answer", "t3", "2026-12-23T10:00:00Z", &[]), entry("mid", "t2", "2026-12-21T10:00:00Z", &[])];
        let part = ListPart { pinned: &[], returned: &returned, listing: &answered, more: false };
        assert_eq!(returned_ids(part, ListOptions::default()), ["answer", "mid"]);

        let pinned = [entry("back", "t3", "2026-12-20T10:00:00Z", &[keyword::PINNED])];
        let part = ListPart { pinned: &pinned, listing: &answered[1..], ..part };
        assert_eq!(returned_ids(part, ListOptions::default()), ["back*", "mid"]);
    }

    #[test]
    fn what_came_back_is_sorted_among_several_accounts() {
        let work = [entry("w", "t1", "2026-12-23T10:00:00Z", &[])];
        let home = [entry("h", "t1", "2026-12-21T10:00:00Z", &[])];
        let returned = [back(entry("back", "t3", "2026-12-01T10:00:00Z", &[]), "2026-12-22T07:00:00Z")];
        let parts = [
            ListPart { returned: &[], pinned: &[], listing: &work, more: false },
            ListPart { returned: &returned, pinned: &[], listing: &home, more: false },
        ];
        assert_eq!(merged_ids(&parts), ["0:w", "1:back", "1:h"]);
    }
}
