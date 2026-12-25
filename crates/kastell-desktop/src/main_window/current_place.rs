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
    /// The inboxes of all accounts.
    AllInboxes,
    /// What is snoozed in all accounts.
    Snoozed,
    /// The folder among the favorites.
    Favorite(AccountId, String),
    /// A folder in the tree: the open one, or the one it is folded away in.
    Folder(AccountId, String),
    /// The line that stands for the hidden folders of an account.
    Hidden(AccountId),
    /// The heading of an account whose folders are folded away.
    Account(AccountId),
}

/// Finds the entry for the folder `id`. `mailboxes` are the folders of its
/// account as the sidebar shows them, `by_favorite` says that the user opened
/// the folder among the favorites, and `revealed` that the hidden folders of
/// the account are shown below the others. Without a click in the sidebar, for
/// example from a notification, the tree goes first.
pub(super) fn current_place(
    account: AccountId,
    id: &str,
    by_favorite: bool,
    revealed: bool,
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
    let hidden = settings.hidden_among(account, mailboxes);
    let is_hidden = hidden.contains(id);
    // Of the folded folders above it, the topmost is the one that shows.
    // Hidden folders are shown without what they are in.
    let mut shown = open;
    let mut above = open;
    // The server decides who is whose parent, so this may go in circles.
    for _ in 0..mailboxes.len() {
        let Some(parent) = above.parent_id.as_deref().and_then(find) else { break };
        if is_hidden && !hidden.contains(&parent.id) {
            break;
        }
        if !settings.is_expanded(account, &parent.id) {
            shown = parent;
        }
        above = parent;
    }
    let collapsed = settings.is_collapsed(account);
    let covered = is_hidden && !revealed;
    Some(if shown.id == open.id && !collapsed && !covered {
        CurrentPlace::Folder(account, id.to_owned())
    } else if is_favorite {
        favorite()
    } else if collapsed {
        CurrentPlace::Account(account)
    } else if covered {
        CurrentPlace::Hidden(account)
    } else {
        CurrentPlace::Folder(account, shown.id.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: AccountId = AccountId(uuid::Uuid::nil());

    fn place(id: &str, by_favorite: bool, settings: &SidebarSettings) -> Option<CurrentPlace> {
        place_with(id, by_favorite, false, settings)
    }

    fn place_with(id: &str, by_favorite: bool, revealed: bool, settings: &SidebarSettings) -> Option<CurrentPlace> {
        let folders: Vec<Mailbox> = serde_json::from_value(serde_json::json!([
            {"id": "a", "name": "A"},
            {"id": "b", "name": "B", "parentId": "a"},
            {"id": "c", "name": "C", "parentId": "b"},
            {"id": "x", "name": "X", "parentId": "y"},
            {"id": "y", "name": "Y", "parentId": "x"},
        ]))
        .unwrap();
        current_place(ID, id, by_favorite, revealed, &folders, settings)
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
    fn the_line_of_the_hidden_folders_stands_in_for_them() {
        let mut settings = SidebarSettings::default();
        settings.set_hidden(ID, "b", true);
        let line = Some(CurrentPlace::Hidden(ID));
        assert_eq!((place("a", false, &settings), place("b", false, &settings)), (folder("a"), line.clone()));
        assert_eq!(place("c", false, &settings), line);
        // Shown below the others, only what is in them can be folded away.
        assert_eq!(place_with("b", false, true, &settings), folder("b"));
        assert_eq!(place_with("c", false, true, &settings), folder("b"));
        settings.toggle_expanded(ID, "b");
        assert_eq!(place_with("c", false, true, &settings), folder("c"));
        assert_eq!(place("c", false, &settings), line);
        settings.toggle_collapsed(ID);
        assert_eq!(place_with("c", false, true, &settings), Some(CurrentPlace::Account(ID)));
        settings.toggle_favorite(ID, "c");
        assert_eq!(place("c", false, &settings), Some(CurrentPlace::Favorite(ID, "c".into())));
    }

    #[test]
    fn folders_in_a_circle_do_not_hang() {
        assert!(place("x", false, &SidebarSettings::default()).is_some());
    }
}
