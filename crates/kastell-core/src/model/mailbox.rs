//! Folders (RFC 8621, section 2).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Error, NotAllowed, Result};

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
    /// Where the user put the folder among those next to it, counted from
    /// 1. Missing means that they left it at its usual place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placed: Option<u32>,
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

/// The ids of folders that changed, by the ids they had before. Some servers
/// name a folder by its path, so moving one gives it and everything in it
/// new ids.
pub type RenamedMailboxes = BTreeMap<String, String>;

/// Where a folder goes when the user moves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxPlace {
    /// The folder it goes into, or `None` for the top.
    pub parent: Option<String>,
    pub spot: MailboxSpot,
}

/// Where a folder goes among the others in the same folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailboxSpot {
    /// Where it belongs without a choice of the user.
    Usual,
    /// Right before this one.
    Before(String),
    /// After all others.
    Last,
}

impl MailboxPlace {
    /// Into a folder (or to the top), wherever it belongs there.
    pub fn inside(parent: Option<&str>) -> Self {
        Self { parent: parent.map(str::to_owned), spot: MailboxSpot::Usual }
    }
}

/// The folder a mailbox is shown in. Mailboxes whose parent is not in the
/// list are shown at the top.
fn shown_parent<'a>(mailboxes: &[Mailbox], mailbox: &'a Mailbox) -> Option<&'a str> {
    mailbox.parent_id.as_deref().filter(|parent| mailboxes.iter().any(|m| m.id == *parent))
}

/// The folders right inside `parent` (`None`: at the top), in their order.
pub fn children<'a>(mailboxes: &'a [Mailbox], parent: Option<&str>) -> Vec<&'a Mailbox> {
    mailboxes.iter().filter(|m| shown_parent(mailboxes, m) == parent).collect()
}

/// Whether `id` is somewhere inside the folder `above`.
pub fn is_below(mailboxes: &[Mailbox], id: &str, above: &str) -> bool {
    let parent_of = |id: &str| mailboxes.iter().find(|m| m.id == id).and_then(|m| m.parent_id.as_deref());
    // A server's list may go in circles.
    std::iter::successors(parent_of(id), |id| parent_of(id)).take(mailboxes.len()).any(|parent| parent == above)
}

/// Whether the user may move a folder there. System folders can only change
/// their order: servers and other mail programs look for them where they are.
pub fn check_place(mailboxes: &[Mailbox], id: &str, place: &MailboxPlace) -> Result<()> {
    let find = |id: &str| mailboxes.iter().find(|m| m.id == id).ok_or_else(|| Error::MissingMailbox(id.to_owned()));
    let mailbox = find(id)?;
    if shown_parent(mailboxes, mailbox) == place.parent.as_deref() {
        return Ok(());
    }
    let refuse = |reason| Err(Error::NotAllowed(reason));
    if mailboxes.iter().any(|m| m.role.is_some() && (m.id == id || is_below(mailboxes, &m.id, id))) {
        return refuse(NotAllowed::SystemFolder);
    }
    if !mailbox.may("mayRename") {
        return refuse(NotAllowed::MoveFolderHere);
    }
    if let Some(parent) = &place.parent {
        let target = find(parent)?;
        if parent == id || is_below(mailboxes, parent, id) {
            return refuse(NotAllowed::FolderIntoItself);
        }
        // Servers delete what is in there after a while.
        let emptied = |m: &Mailbox| matches!(m.role, Some(MailboxRole::Trash | MailboxRole::Junk));
        if mailboxes.iter().any(|m| emptied(m) && (m.id == *parent || is_below(mailboxes, parent, &m.id))) {
            return refuse(NotAllowed::FolderIntoTrash);
        }
        if !target.may("mayCreateChild") {
            return refuse(NotAllowed::MoveFolderHere);
        }
    }
    if children(mailboxes, place.parent.as_deref()).iter().any(|m| m.name == mailbox.name) {
        return refuse(NotAllowed::FolderNameTaken);
    }
    Ok(())
}

/// Puts a folder of a sorted list somewhere else and sorts the list again.
/// Does nothing if the folder is gone.
pub fn place(mailboxes: &mut [Mailbox], id: &str, place: &MailboxPlace) {
    let Some(at) = mailboxes.iter().position(|m| m.id == id) else { return };
    let moves = shown_parent(mailboxes, &mailboxes[at]) != place.parent.as_deref();
    let mut order: Vec<String> =
        children(mailboxes, place.parent.as_deref()).into_iter().filter(|m| m.id != id).map(|m| m.id.clone()).collect();
    let position = match &place.spot {
        MailboxSpot::Usual => None,
        MailboxSpot::Before(next) => Some(order.iter().position(|m| m == next).unwrap_or(order.len())),
        MailboxSpot::Last => Some(order.len()),
    };
    if moves {
        mailboxes[at].parent_id.clone_from(&place.parent);
        mailboxes[at].placed = None;
    }
    if let Some(position) = position {
        order.insert(position, id.to_owned());
        for mailbox in mailboxes.iter_mut() {
            if let Some(position) = order.iter().position(|m| *m == mailbox.id) {
                mailbox.placed = Some(u32::try_from(position + 1).unwrap_or(u32::MAX));
            }
        }
    }
    sort_for_display(mailboxes);
}

/// Gives folders their new ids.
pub fn rename_ids(mailboxes: &mut [Mailbox], ids: &RenamedMailboxes) {
    for id in mailboxes.iter_mut().flat_map(|m| std::iter::once(&mut m.id).chain(&mut m.parent_id)) {
        if let Some(new) = ids.get(id) {
            id.clone_from(new);
        }
    }
}

/// Sorts mailboxes for display: special roles first in a fixed order, then
/// by the server's sort order, then by name (case-insensitive). Once the user
/// has put folders in an order, that one comes first, and the whole list
/// follows the tree.
pub fn sort_for_display(mailboxes: &mut [Mailbox]) {
    mailboxes.sort_by(|a, b| {
        let rank = |m: &Mailbox| m.role.as_ref().map_or(7, MailboxRole::sort_rank);
        rank(a)
            .cmp(&rank(b))
            .then(a.sort_order.cmp(&b.sort_order))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    if mailboxes.iter().any(|m| m.placed.is_some()) {
        mailboxes.sort_by_key(|m| m.placed.unwrap_or(u32::MAX));
        let order: BTreeMap<String, usize> =
            tree(mailboxes).into_iter().enumerate().map(|(position, (m, _))| (m.id.clone(), position)).collect();
        mailboxes.sort_by_key(|m| order.get(&m.id).copied().unwrap_or(usize::MAX));
    }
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
            placed: None,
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

    /// Inbox, Sent and Trash, then "Alpha" with "Beta" in it, and "Zeta".
    fn folders() -> Vec<Mailbox> {
        let mut list = vec![
            mailbox("i", "Inbox", Some(MailboxRole::Inbox)),
            mailbox("s", "Sent", Some(MailboxRole::Sent)),
            mailbox("t", "Trash", Some(MailboxRole::Trash)),
            mailbox("a", "Alpha", None),
            mailbox("b", "Beta", None),
            mailbox("z", "Zeta", None),
        ];
        list[4].parent_id = Some("a".into());
        list
    }

    fn shown(list: &[Mailbox]) -> String {
        tree(list).into_iter().map(|(m, depth)| format!("{}{}", "-".repeat(depth), m.id)).collect::<Vec<_>>().join(" ")
    }

    fn at(parent: Option<&str>, spot: MailboxSpot) -> MailboxPlace {
        MailboxPlace { parent: parent.map(Into::into), spot }
    }

    #[test]
    fn folders_go_where_the_user_puts_them() {
        let before = |id: &str| MailboxSpot::Before(id.into());
        let moved = |id: &str, to: MailboxPlace| {
            let mut list = folders();
            place(&mut list, id, &to);
            shown(&list)
        };
        assert_eq!(shown(&folders()), "i s t a -b z");
        assert_eq!(moved("z", at(None, before("i"))), "z i s t a -b", "also before the inbox");
        assert_eq!(moved("t", at(None, MailboxSpot::Last)), "i s a -b z t");
        assert_eq!(moved("z", at(Some("a"), before("b"))), "i s t a -z -b");
        assert_eq!(moved("b", at(None, before("a"))), "i s t b a z");
        assert_eq!(moved("a", at(Some("z"), MailboxSpot::Usual)), "i s t z -a --b", "with everything in it");
        assert_eq!(moved("b", at(Some("a"), MailboxSpot::Usual)), shown(&folders()), "is there already");
        assert_eq!(moved("gone", at(None, MailboxSpot::Last)), shown(&folders()));
        assert_eq!(moved("z", at(None, before("gone"))), shown(&folders()), "last, as before");
    }

    /// Only the order the user chose is fixed. The others stay where they
    /// belong, and new folders come after those with a place.
    #[test]
    fn putting_a_folder_into_another_fixes_no_order() {
        let mut list = folders();
        place(&mut list, "z", &at(Some("a"), MailboxSpot::Usual));
        assert!(list.iter().all(|m| m.placed.is_none()));
        place(&mut list, "z", &at(Some("a"), MailboxSpot::Before("b".into())));
        assert_eq!(shown(&list), "i s t a -z -b");
        let mut new = mailbox("n", "Aaa", None);
        new.parent_id = Some("a".into());
        list.push(new);
        sort_for_display(&mut list);
        assert_eq!(shown(&list), "i s t a -z -b -n");
        // Moved away, the place among the old neighbours no longer counts.
        place(&mut list, "z", &at(None, MailboxSpot::Usual));
        assert_eq!(shown(&list), "i s t a -b -n z");
    }

    #[test]
    fn says_why_a_folder_cannot_go_somewhere() {
        let mut list = folders();
        list[4].my_rights = Some(json!({"mayCreateChild": false}));
        let mut in_trash = mailbox("o", "Old", None);
        in_trash.parent_id = Some("t".into());
        let mut inner = mailbox("e", "Zeta", None);
        inner.parent_id = Some("a".into());
        list.extend([in_trash, inner]);
        let refused = |id: &str, parent: Option<&str>| match check_place(&list, id, &MailboxPlace::inside(parent)) {
            Ok(()) => None,
            Err(Error::NotAllowed(reason)) => Some(reason),
            Err(error) => panic!("{error}"),
        };
        assert_eq!(refused("i", Some("a")), Some(NotAllowed::SystemFolder));
        assert_eq!(refused("a", Some("a")), Some(NotAllowed::FolderIntoItself));
        assert_eq!(refused("a", Some("b")), Some(NotAllowed::FolderIntoItself));
        assert_eq!(refused("z", Some("t")), Some(NotAllowed::FolderIntoTrash));
        assert_eq!(refused("z", Some("o")), Some(NotAllowed::FolderIntoTrash));
        assert_eq!(refused("z", Some("b")), Some(NotAllowed::MoveFolderHere));
        assert_eq!(refused("z", Some("a")), Some(NotAllowed::FolderNameTaken));
        assert_eq!(refused("z", Some("i")), None);
        assert_eq!(refused("o", None), None, "out of the trash again");
        assert_eq!(refused("b", None), None);
        let last = |id: &str, parent: Option<&str>| check_place(&list, id, &at(parent, MailboxSpot::Last));
        assert!(last("i", None).is_ok(), "system folders may change their order");
        assert!(matches!(last("gone", None), Err(Error::MissingMailbox(_))));
        assert!(matches!(last("z", Some("gone")), Err(Error::MissingMailbox(_))));
        // A system folder further down stays where it is, too.
        list[1].parent_id = Some("z".into());
        assert!(matches!(
            check_place(&list, "z", &MailboxPlace::inside(Some("i"))),
            Err(Error::NotAllowed(NotAllowed::SystemFolder))
        ));
    }

    #[test]
    fn circles_in_the_list_lose_no_folder() {
        let mut list = folders();
        list[3].parent_id = Some("b".into());
        assert!(is_below(&list, "a", "b") && !is_below(&list, "a", "z"));
        place(&mut list, "z", &at(None, MailboxSpot::Before("i".into())));
        assert_eq!(list.len(), 6);
        assert_eq!(list[0].id, "z");
    }
}
