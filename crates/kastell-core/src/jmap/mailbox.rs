use serde::{Deserialize, Serialize};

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
