//! Where the sidebar shows which folder is open.
//!
//! A folder can stand among the favorites and in the tree of its account.
//! Only one of them is highlighted: the one the user opened it with. When
//! that one is folded away, the nearest entry that still shows stands in.

use kastell_core::account::AccountId;
use kastell_core::model::Mailbox;

use crate::sidebar_settings::SidebarSettings;

/// The one highlighted entry of the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CurrentPlace {
    /// The folder among the favorites.
    Favorite(AccountId, String),
    /// A folder in the tree: the open one, or the one it is folded away in.
    Folder(AccountId, String),
    /// The heading of an account whose folders are hidden.
    Account(AccountId),
}

/// Finds the entry for the folder `id`. `mailboxes` are the folders of its
/// account as the sidebar shows them, and `by_favorite` says that the user
/// opened the folder among the favorites. Without a click in the sidebar, for
/// example from a notification, the tree goes first.
pub(super) fn current_place(
    account: AccountId,
    id: &str,
    by_favorite: bool,
    mailboxes: &[Mailbox],
    settings: &SidebarSettings,
) -> Option<CurrentPlace> {
    let find = |id: &str| mailboxes.iter().find(|m| m.id == id);
    let open = find(id)?;
    let is_favorite = settings.is_favorite(account, id);
    let favorite = || CurrentPlace::Favorite(account, id.to_owned());
    if by_favorite && is_favorite {
        return Some(favorite());
    }
    // Of the folded folders above it, the topmost is the one that shows.
    let mut shown = open;
    let mut above = open;
    // The server decides who is whose parent, so this may go in circles.
    for _ in 0..mailboxes.len() {
        let Some(parent) = above.parent_id.as_deref().and_then(find) else { break };
        if !settings.is_expanded(account, &parent.id) {
            shown = parent;
        }
        above = parent;
    }
    let collapsed = settings.is_collapsed(account);
    Some(if shown.id == open.id && !collapsed {
        CurrentPlace::Folder(account, id.to_owned())
    } else if is_favorite {
        favorite()
    } else if collapsed {
        CurrentPlace::Account(account)
    } else {
        CurrentPlace::Folder(account, shown.id.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: AccountId = AccountId(uuid::Uuid::nil());

    fn place(id: &str, by_favorite: bool, settings: &SidebarSettings) -> Option<CurrentPlace> {
        let folders: Vec<Mailbox> = serde_json::from_value(serde_json::json!([
            {"id": "a", "name": "A"},
            {"id": "b", "name": "B", "parentId": "a"},
            {"id": "c", "name": "C", "parentId": "b"},
            {"id": "x", "name": "X", "parentId": "y"},
            {"id": "y", "name": "Y", "parentId": "x"},
        ]))
        .unwrap();
        current_place(ID, id, by_favorite, &folders, settings)
    }

    fn folder(id: &str) -> Option<CurrentPlace> {
        Some(CurrentPlace::Folder(ID, id.into()))
    }

    #[test]
    fn the_entry_the_user_opened_is_highlighted() {
        let mut settings = SidebarSettings::default();
        assert_eq!(place("a", false, &settings), folder("a"));
        assert_eq!(place("a", true, &settings), folder("a"), "no longer a favorite");
        settings.toggle_favorite(ID, "a");
        assert_eq!(place("a", false, &settings), folder("a"));
        let favorite = Some(CurrentPlace::Favorite(ID, "a".into()));
        assert_eq!(place("a", true, &settings), favorite);
        settings.toggle_collapsed(ID);
        assert_eq!(place("a", true, &settings), favorite);
        assert_eq!(place("gone", false, &settings), None);
        assert_eq!(place("", false, &settings), None);
    }

    #[test]
    fn the_nearest_entry_stands_in_for_a_folded_one() {
        let mut settings = SidebarSettings::default();
        assert_eq!(place("c", false, &settings), folder("a"));
        settings.toggle_expanded(ID, "a");
        assert_eq!(place("c", false, &settings), folder("b"));
        settings.toggle_expanded(ID, "b");
        assert_eq!(place("c", false, &settings), folder("c"));
        // An open folder in a folded one does not show either.
        settings.toggle_expanded(ID, "a");
        assert_eq!(place("c", false, &settings), folder("a"));
        settings.toggle_collapsed(ID);
        assert_eq!(place("c", false, &settings), Some(CurrentPlace::Account(ID)));
        settings.toggle_favorite(ID, "c");
        assert_eq!(place("c", false, &settings), Some(CurrentPlace::Favorite(ID, "c".into())));
    }

    #[test]
    fn folders_in_a_circle_do_not_hang() {
        assert!(place("x", false, &SidebarSettings::default()).is_some());
    }
}
