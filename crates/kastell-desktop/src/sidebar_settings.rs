//! The mail sidebar: which folders the user starred as favorites, which
//! accounts they folded away, which folders show their subfolders, and which
//! ones are hidden.

use std::collections::{BTreeSet, HashSet};

use gpui_kit::{App, Global};
use kastell_core::account::AccountId;
use kastell_core::model::{Mailbox, MailboxRole, RenamedMailboxes, is_below};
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
    /// The folders the user does not want to see. Their subfolders are hidden
    /// with them. Only on this device: other mail programs still show them.
    pub hidden: BTreeSet<(Uuid, String)>,
    /// The user last had the inboxes of all accounts open, not a folder.
    pub all_inboxes: bool,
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
        settings.all_inboxes = section.flag("all-inboxes").unwrap_or_default();
        settings.hidden = folders("hidden").map(|folder| (folder.account.0, folder.mailbox)).collect();
        settings
    }

    fn write(&self, section: &mut Section) {
        let texts = |folders: &BTreeSet<(Uuid, String)>| {
            let texts = folders.iter().map(|(id, mailbox)| FolderRef::new(AccountId(*id), mailbox).to_text());
            texts.collect::<Vec<_>>()
        };
        section.set("favorite", self.favorites.iter().map(FolderRef::to_text).collect::<Vec<_>>());
        section.set("collapsed", self.collapsed.iter().map(Uuid::to_string).collect::<Vec<_>>());
        section.set("expanded", texts(&self.expanded));
        section.set("hidden", texts(&self.hidden));
        section.set("all-inboxes", self.all_inboxes);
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

    /// Whether the user hid this very folder. Others can be hidden with it,
    /// see [`Self::hidden_among`].
    pub fn is_hidden(&self, account: AccountId, mailbox: &str) -> bool {
        self.hidden.contains(&(account.0, mailbox.to_owned()))
    }

    /// Hides a folder in the sidebar, or shows it again.
    pub fn set_hidden(&mut self, account: AccountId, mailbox: &str, hidden: bool) {
        let key = (account.0, mailbox.to_owned());
        if hidden {
            self.hidden.insert(key);
        } else {
            self.hidden.remove(&key);
        }
    }

    /// The ids of the hidden folders of an account: those the user hid, and
    /// everything in them. The inbox always shows.
    pub fn hidden_among(&self, account: AccountId, mailboxes: &[Mailbox]) -> HashSet<String> {
        let marked: Vec<&Mailbox> =
            mailboxes.iter().filter(|m| self.is_hidden(account, &m.id) && can_hide(mailboxes, &m.id)).collect();
        let hidden = |id: &str| marked.iter().any(|m| m.id == id || is_below(mailboxes, id, &m.id));
        mailboxes.iter().filter(|m| hidden(&m.id)).map(|m| m.id.clone()).collect()
    }

    /// Forgets everything about the folders of an account.
    pub fn forget_folders(&mut self, account: AccountId) {
        self.favorites.retain(|f| f.account != account);
        self.expanded.retain(|(id, _)| *id != account.0);
        self.hidden.retain(|(id, _)| *id != account.0);
    }

    /// Keeps the choices for folders that have new ids.
    pub fn rename_folders(&mut self, account: AccountId, ids: &RenamedMailboxes) {
        for favorite in self.favorites.iter_mut().filter(|f| f.account == account) {
            if let Some(new) = ids.get(&favorite.mailbox) {
                favorite.mailbox.clone_from(new);
            }
        }
        for folders in [&mut self.expanded, &mut self.hidden] {
            *folders = std::mem::take(folders)
                .into_iter()
                .map(|(id, mailbox)| match ids.get(&mailbox) {
                    Some(new) if id == account.0 => (id, new.clone()),
                    _ => (id, mailbox),
                })
                .collect();
        }
    }

    /// Forgets everything about an account that was removed.
    pub fn forget_account(&mut self, account: AccountId) {
        self.forget_folders(account);
        self.collapsed.remove(&account.0);
    }
}

/// Whether a folder can be hidden: not the inbox, and nothing it is in.
pub fn can_hide(mailboxes: &[Mailbox], id: &str) -> bool {
    let mut inboxes = mailboxes.iter().filter(|m| m.role == Some(MailboxRole::Inbox));
    !inboxes.any(|inbox| inbox.id == id || is_below(mailboxes, &inbox.id, id))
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
        settings.set_hidden(b, "Sync Issues/Conflicts", true);
        settings.all_inboxes = true;
        let mut section = Section::default();
        settings.write(&mut section);
        let read = SidebarSettings::read(&section);
        assert!(read.all_inboxes && !SidebarSettings::read(&Section::default()).all_inboxes);
        assert_eq!(read.favorites, settings.favorites);
        assert!(read.is_expanded(a, "INBOX/Projekte") && !read.is_expanded(b, "INBOX/Projekte"));
        assert!(read.is_favorite(b, "INBOX/Projekte/Kastell"), "slashes in folder ids survive");
        assert!(read.is_collapsed(b) && !read.is_collapsed(a));
        assert!(read.is_hidden(b, "Sync Issues/Conflicts") && !read.is_hidden(a, "Sync Issues/Conflicts"));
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
        settings.set_hidden(a, "old", true);
        settings.forget_account(a);
        assert_eq!(settings.favorites, vec![FolderRef::new(b, "inbox")]);
        assert!(!settings.is_collapsed(a) && !settings.is_expanded(a, "inbox"));
        assert!(settings.hidden.is_empty());
    }

    #[test]
    fn choices_follow_folders_to_their_new_ids() {
        let (a, b) = (AccountId::new(), AccountId::new());
        let mut settings = SidebarSettings::default();
        for account in [a, b] {
            settings.toggle_favorite(account, "Work");
            settings.toggle_expanded(account, "Work");
            settings.set_hidden(account, "Work", true);
        }
        settings.toggle_favorite(a, "Other");
        settings.rename_folders(a, &[("Work".to_owned(), "Old/Work".to_owned())].into());
        let favorites = [(a, "Old/Work"), (b, "Work"), (a, "Other")];
        assert_eq!(settings.favorites, favorites.map(|(account, id)| FolderRef::new(account, id)), "in their order");
        assert!(settings.is_expanded(a, "Old/Work") && !settings.is_expanded(a, "Work"));
        assert!(settings.is_hidden(a, "Old/Work") && !settings.is_hidden(a, "Work"));
        assert!(settings.is_expanded(b, "Work"), "the other account has its own folders");
        assert!(settings.is_hidden(b, "Work"));
    }

    #[test]
    fn subfolders_are_hidden_with_their_folder_but_the_inbox_never() {
        let (account, other) = (AccountId::new(), AccountId::new());
        let folders: Vec<Mailbox> = serde_json::from_value(serde_json::json!([
            {"id": "r", "name": "Mail"},
            {"id": "i", "name": "Inbox", "role": "inbox", "parentId": "r"},
            {"id": "j", "name": "Lists", "parentId": "i"},
            {"id": "a", "name": "A", "parentId": "r"},
            {"id": "b", "name": "B", "parentId": "a"},
            {"id": "x", "name": "X", "parentId": "y"},
            {"id": "y", "name": "Y", "parentId": "x"},
        ]))
        .unwrap();
        let mut settings = SidebarSettings::default();
        let hidden = |settings: &SidebarSettings, account| {
            let mut ids: Vec<_> = settings.hidden_among(account, &folders).into_iter().collect();
            ids.sort();
            ids.concat()
        };
        assert_eq!(hidden(&settings, account), "");
        settings.set_hidden(account, "a", true);
        settings.set_hidden(account, "gone", true);
        assert_eq!((hidden(&settings, account), hidden(&settings, other)), ("ab".into(), String::new()));
        // Subfolders of the inbox can go, the inbox and what it is in cannot.
        for id in ["j", "i", "r"] {
            settings.set_hidden(account, id, true);
        }
        assert_eq!(hidden(&settings, account), "abj");
        assert!(can_hide(&folders, "j") && !can_hide(&folders, "i") && !can_hide(&folders, "r"));
        // The server's list may go in circles.
        settings.set_hidden(account, "x", true);
        assert_eq!(hidden(&settings, account), "abjxy");
        settings.set_hidden(account, "a", false);
        assert_eq!(hidden(&settings, account), "jxy");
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
