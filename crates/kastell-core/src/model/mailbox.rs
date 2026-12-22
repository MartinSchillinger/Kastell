//! Folders (RFC 8621, section 2).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The role of a special mailbox (RFC 8621, section 2, IANA registry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailboxRole {
    Inbox,
    Drafts,
    Sent,
    Trash,
    Junk,
    Archive,
    Important,
    All,
    Flagged,
    Subscribed,
    Templates,
    #[serde(other)]
    Other,
}

impl MailboxRole {
    /// Position of the role in the sidebar. Lower values come first.
    pub fn sort_rank(&self) -> u8 {
        match self {
            Self::Inbox => 0,
            Self::Drafts => 1,
            Self::Sent => 2,
            Self::Archive => 3,
            Self::Junk => 4,
            Self::Trash => 5,
            _ => 6,
        }
    }
}

/// A mailbox (folder).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mailbox {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub role: Option<MailboxRole>,
    #[serde(default)]
    pub sort_order: u32,
    #[serde(default)]
    pub total_emails: u64,
    #[serde(default)]
    pub unread_emails: u64,
    #[serde(default)]
    pub total_threads: u64,
    #[serde(default)]
    pub unread_threads: u64,
    #[serde(default)]
    pub is_subscribed: bool,
    /// Whom the folder is shared with: rights by principal id (RFC 9670).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_with: Option<BTreeMap<String, Value>>,
    /// What the user may do here; only folders the user may share can be
    /// shared. Missing means everything (the server did not say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_rights: Option<Value>,
}

impl Mailbox {
    /// Whether the folder can be opened: IMAP folders that only hold
    /// others (`\Noselect`) cannot.
    pub fn may_read(&self) -> bool {
        self.may("mayReadItems")
    }

    /// Whether the server grants a right of RFC 8621, such as
    /// `mayRemoveItems`. What it does not mention is allowed.
    pub fn may(&self, right: &str) -> bool {
        self.my_rights.as_ref().is_none_or(|r| r[right].as_bool().unwrap_or(true))
    }

    /// Whether the user may share this folder with others.
    pub fn may_share(&self) -> bool {
        self.my_rights.as_ref().is_none_or(|r| r["mayShare"].as_bool().unwrap_or(false))
    }

    /// The people the folder is shared with and what they may do.
    pub fn shares(&self) -> Vec<(String, MailboxShare)> {
        self.share_with
            .iter()
            .flatten()
            .map(|(principal, rights)| (principal.clone(), MailboxShare::from_json(rights)))
            .collect()
    }
}

/// What someone a folder is shared with may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailboxShare {
    /// Read the messages and mark them read.
    Read,
    /// Also file messages in, move them out, flag and delete them.
    Write,
}

impl MailboxShare {
    /// The JMAP `MailboxRights` object for `shareWith` (RFC 8621, 2.).
    pub fn to_json(self) -> Value {
        let write = self == MailboxShare::Write;
        json!({
            "mayReadItems": true,
            "maySetSeen": true,
            "mayAddItems": write,
            "mayRemoveItems": write,
            "maySetKeywords": write,
            "mayCreateChild": false,
            "mayRename": false,
            "mayDelete": false,
            "maySubmit": false,
            "mayShare": false,
        })
    }

    /// Reads rights from `shareWith`: writing counts once messages may be added.
    pub fn from_json(value: &Value) -> Self {
        if value["mayAddItems"].as_bool().unwrap_or(false) { MailboxShare::Write } else { MailboxShare::Read }
    }
}

/// Sorts mailboxes for display: special roles first in a fixed order, then
/// by the server's sort order, then by name (case-insensitive).
pub fn sort_for_display(mailboxes: &mut [Mailbox]) {
    mailboxes.sort_by(|a, b| {
        let rank = |m: &Mailbox| m.role.as_ref().map_or(7, MailboxRole::sort_rank);
        rank(a)
            .cmp(&rank(b))
            .then(a.sort_order.cmp(&b.sort_order))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// The mailboxes as a tree for the sidebar: each with its depth, children
/// right after their parent, in the order of the (sorted) list.
pub fn tree(mailboxes: &[Mailbox]) -> Vec<(&Mailbox, usize)> {
    fn add<'a>(all: &'a [Mailbox], parent: Option<&str>, depth: usize, out: &mut Vec<(&'a Mailbox, usize)>) {
        for mailbox in all {
            let is_child = match parent {
                Some(parent) => mailbox.parent_id.as_deref() == Some(parent),
                // Roots, and mailboxes whose parent is not in the list.
                None => mailbox.parent_id.as_deref().is_none_or(|p| !all.iter().any(|m| m.id == p)),
            };
            if is_child && !out.iter().any(|(m, _)| m.id == mailbox.id) {
                out.push((mailbox, depth));
                add(all, Some(&mailbox.id), depth + 1, out);
            }
        }
    }
    let mut out = Vec::with_capacity(mailboxes.len());
    add(mailboxes, None, 0, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_puts_children_under_their_parent() {
        let mut child = mailbox("c", "Kind", None);
        child.parent_id = Some("p".into());
        let mut orphan = mailbox("o", "Waise", None);
        orphan.parent_id = Some("gone".into());
        let list = vec![mailbox("i", "Inbox", Some(MailboxRole::Inbox)), child, mailbox("p", "Projekte", None), orphan];
        let order: Vec<(&str, usize)> = tree(&list).into_iter().map(|(m, d)| (m.id.as_str(), d)).collect();
        assert_eq!(order, [("i", 0), ("p", 0), ("c", 1), ("o", 0)]);
    }

    fn mailbox(id: &str, name: &str, role: Option<MailboxRole>) -> Mailbox {
        Mailbox {
            id: id.into(),
            name: name.into(),
            parent_id: None,
            role,
            sort_order: 0,
            total_emails: 0,
            unread_emails: 0,
            total_threads: 0,
            unread_threads: 0,
            is_subscribed: true,
            share_with: None,
            my_rights: None,
        }
    }

    #[test]
    fn parses_mailbox_with_unknown_role() {
        let json = r#"{"id": "a", "name": "Inbox", "role": "inbox", "unreadEmails": 3}"#;
        let m: Mailbox = serde_json::from_str(json).unwrap();
        assert_eq!(m.role, Some(MailboxRole::Inbox));
        assert_eq!(m.unread_emails, 3);

        let json = r#"{"id": "b", "name": "X", "role": "shopping"}"#;
        let m: Mailbox = serde_json::from_str(json).unwrap();
        assert_eq!(m.role, Some(MailboxRole::Other));
    }

    #[test]
    fn sorts_special_mailboxes_first() {
        let mut list = vec![
            mailbox("1", "zeta", None),
            mailbox("2", "Trash", Some(MailboxRole::Trash)),
            mailbox("3", "Alpha", None),
            mailbox("4", "Inbox", Some(MailboxRole::Inbox)),
            mailbox("5", "Sent", Some(MailboxRole::Sent)),
        ];
        sort_for_display(&mut list);
        let names: Vec<_> = list.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Inbox", "Sent", "Trash", "Alpha", "zeta"]);
    }
}
