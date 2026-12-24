//! The mail sidebar: which folders the user starred as favorites, which
//! accounts they folded away, and which folders show their subfolders.

use std::collections::BTreeSet;

use gpui_kit::{App, Global};
use kastell_core::account::AccountId;
use kastell_core::model::RenamedMailboxes;
use uuid::Uuid;

use crate::settings_file::{self, Section, Setting};

/// A folder of one account, the way a favorite names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FolderRef {
    pub account: AccountId,
    pub mailbox: String,
}

impl FolderRef {
    pub fn new(account: AccountId, mailbox: impl Into<String>) -> Self {
        Self { account, mailbox: mailbox.into() }
    }

    fn parse(value: &str) -> Option<Self> {
        // The account id is a UUID without slashes; the folder id may have some.
        let (account, mailbox) = value.trim().split_once('/')?;
        let account = AccountId(Uuid::parse_str(account).ok()?);
        (!mailbox.is_empty()).then(|| Self::new(account, mailbox))
    }

    fn to_text(&self) -> String {
        format!("{}/{}", self.account.0, self.mailbox)
    }
}

/// The user's sidebar choices.
#[derive(Debug, Clone, Default)]
pub struct SidebarSettings {
    /// The favorite folders, in the order they were starred.
    pub favorites: Vec<FolderRef>,
    /// The accounts whose folders are hidden.
    pub collapsed: BTreeSet<Uuid>,
    /// The folders whose subfolders are shown. Subfolders start folded away,
    /// so only the top folders show until the user opens one.
    pub expanded: BTreeSet<(Uuid, String)>,
}

impl Global for SidebarSettings {}

impl Setting for SidebarSettings {
    const SECTION: &'static str = "sidebar";

    fn read(section: &Section) -> Self {
        let folders = |key| section.list(key).unwrap_or_default().into_iter().filter_map(FolderRef::parse);
        let mut settings = Self::default();
        for folder in folders("favorite") {
            if !settings.favorites.contains(&folder) {
                settings.favorites.push(folder);
            }
        }
        let collapsed = section.list("collapsed").unwrap_or_default();
        settings.collapsed = collapsed.into_iter().filter_map(|id| Uuid::parse_str(id).ok()).collect();
        settings.expanded = folders("expanded").map(|folder| (folder.account.0, folder.mailbox)).collect();
        settings
    }

    fn write(&self, section: &mut Section) {
        let expanded = self.expanded.iter().map(|(id, mailbox)| FolderRef::new(AccountId(*id), mailbox).to_text());
        section.set("favorite", self.favorites.iter().map(FolderRef::to_text).collect::<Vec<_>>());
        section.set("collapsed", self.collapsed.iter().map(Uuid::to_string).collect::<Vec<_>>());
        section.set("expanded", expanded.collect::<Vec<_>>());
    }
}

impl SidebarSettings {
    pub fn is_favorite(&self, account: AccountId, mailbox: &str) -> bool {
        self.favorites.iter().any(|f| f.account == account && f.mailbox == mailbox)
    }

    /// Stars the folder, or takes the star away.
    pub fn toggle_favorite(&mut self, account: AccountId, mailbox: &str) {
        if self.is_favorite(account, mailbox) {
            self.favorites.retain(|f| !(f.account == account && f.mailbox == mailbox));
        } else {
            self.favorites.push(FolderRef::new(account, mailbox));
        }
    }

    pub fn is_collapsed(&self, account: AccountId) -> bool {
        self.collapsed.contains(&account.0)
    }

    pub fn toggle_collapsed(&mut self, account: AccountId) {
        if !self.collapsed.remove(&account.0) {
            self.collapsed.insert(account.0);
        }
    }

    /// Whether the folder shows its subfolders.
    pub fn is_expanded(&self, account: AccountId, mailbox: &str) -> bool {
        self.expanded.contains(&(account.0, mailbox.to_owned()))
    }

    /// Shows the subfolders of a folder, or folds them away again.
    pub fn toggle_expanded(&mut self, account: AccountId, mailbox: &str) {
        let key = (account.0, mailbox.to_owned());
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
    }

    /// Keeps the choices for folders that have new ids.
    pub fn rename_folders(&mut self, account: AccountId, ids: &RenamedMailboxes) {
        for favorite in self.favorites.iter_mut().filter(|f| f.account == account) {
            if let Some(new) = ids.get(&favorite.mailbox) {
                favorite.mailbox.clone_from(new);
            }
        }
        self.expanded = std::mem::take(&mut self.expanded)
            .into_iter()
            .map(|(id, mailbox)| match ids.get(&mailbox) {
                Some(new) if id == account.0 => (id, new.clone()),
                _ => (id, mailbox),
            })
            .collect();
    }

    /// Forgets everything about an account that was removed.
    pub fn forget_account(&mut self, account: AccountId) {
        self.favorites.retain(|f| f.account != account);
        self.collapsed.remove(&account.0);
        self.expanded.retain(|(id, _)| *id != account.0);
    }
}

/// The current sidebar choices.
pub fn sidebar_settings(cx: &App) -> SidebarSettings {
    settings_file::get(cx)
}

/// Changes the sidebar choices and remembers them.
pub fn update_sidebar_settings(cx: &mut App, change: impl FnOnce(&mut SidebarSettings)) {
    settings_file::update(cx, change);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_restart() {
        let (a, b) = (AccountId::new(), AccountId::new());
        let mut settings = SidebarSettings::default();
        settings.toggle_favorite(a, "inbox");
        settings.toggle_favorite(b, "INBOX/Projekte/Kastell");
        settings.toggle_collapsed(b);
        settings.toggle_expanded(a, "INBOX/Projekte");
        let mut section = Section::default();
        settings.write(&mut section);
        let read = SidebarSettings::read(&section);
        assert_eq!(read.favorites, settings.favorites);
        assert!(read.is_expanded(a, "INBOX/Projekte") && !read.is_expanded(b, "INBOX/Projekte"));
        assert!(read.is_favorite(b, "INBOX/Projekte/Kastell"), "slashes in folder ids survive");
        assert!(read.is_collapsed(b) && !read.is_collapsed(a));
    }

    #[test]
    fn starring_twice_takes_the_star_away() {
        let account = AccountId::new();
        let mut settings = SidebarSettings::default();
        settings.toggle_favorite(account, "inbox");
        assert!(settings.is_favorite(account, "inbox"));
        settings.toggle_favorite(account, "inbox");
        assert!(settings.favorites.is_empty());
    }

    #[test]
    fn removed_accounts_are_forgotten() {
        let (a, b) = (AccountId::new(), AccountId::new());
        let mut settings = SidebarSettings::default();
        settings.toggle_favorite(a, "inbox");
        settings.toggle_favorite(b, "inbox");
        settings.toggle_collapsed(a);
        settings.toggle_expanded(a, "inbox");
        settings.forget_account(a);
        assert_eq!(settings.favorites, vec![FolderRef::new(b, "inbox")]);
        assert!(!settings.is_collapsed(a) && !settings.is_expanded(a, "inbox"));
    }

    #[test]
    fn choices_follow_folders_to_their_new_ids() {
        let (a, b) = (AccountId::new(), AccountId::new());
        let mut settings = SidebarSettings::default();
        for account in [a, b] {
            settings.toggle_favorite(account, "Work");
            settings.toggle_expanded(account, "Work");
        }
        settings.toggle_favorite(a, "Other");
        settings.rename_folders(a, &[("Work".to_owned(), "Old/Work".to_owned())].into());
        let favorites = [(a, "Old/Work"), (b, "Work"), (a, "Other")];
        assert_eq!(settings.favorites, favorites.map(|(account, id)| FolderRef::new(account, id)), "in their order");
        assert!(settings.is_expanded(a, "Old/Work") && !settings.is_expanded(a, "Work"));
        assert!(settings.is_expanded(b, "Work"), "the other account has its own folders");
    }

    #[test]
    fn subfolders_start_folded_and_open_on_toggle() {
        let account = AccountId::new();
        let mut settings = SidebarSettings::default();
        assert!(!settings.is_expanded(account, "p"));
        settings.toggle_expanded(account, "p");
        assert!(settings.is_expanded(account, "p"));
        settings.toggle_expanded(account, "p");
        assert!(settings.expanded.is_empty());
    }

    #[test]
    fn broken_entries_are_skipped() {
        let read =
            SidebarSettings::read(&Section::from_lines("favorite=not-a-uuid/inbox,/\ncollapsed=x\nsomething=else\n"));
        assert!(read.favorites.is_empty() && read.collapsed.is_empty());
    }
}
