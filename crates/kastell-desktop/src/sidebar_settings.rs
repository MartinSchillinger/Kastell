//! The mail sidebar: which folders the user starred as favorites, which
//! accounts they folded away, and which folders show their subfolders. Kept next to the database, like the message
//! list settings.

use std::{collections::BTreeSet, path::PathBuf};

use gpui_kit::{App, Global};
use kastell_core::account::AccountId;
use uuid::Uuid;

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

/// The user's sidebar choices, and where they are saved. Tests run without
/// a file, so their choice lasts only as long as the app.
#[derive(Debug, Clone, Default)]
pub struct SidebarSettings {
    /// The favorite folders, in the order they were starred.
    pub favorites: Vec<FolderRef>,
    /// The accounts whose folders are hidden.
    pub collapsed: BTreeSet<Uuid>,
    /// The folders whose subfolders are shown. Subfolders start folded away,
    /// so only the top folders show until the user opens one.
    pub expanded: BTreeSet<(Uuid, String)>,
    pub path: Option<PathBuf>,
}

impl Global for SidebarSettings {}

impl SidebarSettings {
    /// Reads the saved choices; missing or unknown lines keep the defaults.
    pub fn load(path: PathBuf) -> Self {
        let mut settings = std::fs::read_to_string(&path).map(|text| Self::parse(&text)).unwrap_or_default();
        settings.path = Some(path);
        settings
    }

    /// The file next to the database that keeps the choices.
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("sidebar")
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key.trim() {
                "favorite" => {
                    if let Some(folder) = FolderRef::parse(value)
                        && !settings.favorites.contains(&folder)
                    {
                        settings.favorites.push(folder);
                    }
                }
                "collapsed" => {
                    if let Ok(id) = Uuid::parse_str(value.trim()) {
                        settings.collapsed.insert(id);
                    }
                }
                "expanded" => {
                    if let Some(folder) = FolderRef::parse(value) {
                        settings.expanded.insert((folder.account.0, folder.mailbox));
                    }
                }
                _ => {}
            }
        }
        settings
    }

    pub fn to_text(&self) -> String {
        let favorites = self.favorites.iter().map(|f| format!("favorite={}\n", f.to_text()));
        let collapsed = self.collapsed.iter().map(|id| format!("collapsed={id}\n"));
        let expanded = self.expanded.iter().map(|(id, mailbox)| format!("expanded={id}/{mailbox}\n"));
        favorites.chain(collapsed).chain(expanded).collect()
    }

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

    /// Forgets everything about an account that was removed.
    pub fn forget_account(&mut self, account: AccountId) {
        self.favorites.retain(|f| f.account != account);
        self.collapsed.remove(&account.0);
        self.expanded.retain(|(id, _)| *id != account.0);
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Err(error) = std::fs::write(path, self.to_text()) {
            tracing::warn!(%error, "could not save the sidebar settings");
        }
    }
}

/// The current sidebar choices.
pub fn sidebar_settings(cx: &App) -> SidebarSettings {
    cx.try_global::<SidebarSettings>().cloned().unwrap_or_default()
}

/// Changes the sidebar choices and remembers them.
pub fn update_sidebar_settings(cx: &mut App, change: impl FnOnce(&mut SidebarSettings)) {
    let mut settings = sidebar_settings(cx);
    change(&mut settings);
    settings.save();
    cx.set_global(settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_through_the_file_format() {
        let (a, b) = (AccountId::new(), AccountId::new());
        let mut settings = SidebarSettings::default();
        settings.toggle_favorite(a, "inbox");
        settings.toggle_favorite(b, "INBOX/Projekte/Kastell");
        settings.toggle_collapsed(b);
        settings.toggle_expanded(a, "INBOX/Projekte");
        let read = SidebarSettings::parse(&settings.to_text());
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
    fn broken_lines_are_skipped() {
        let read = SidebarSettings::parse("favorite=not-a-uuid/inbox\nfavorite=\ncollapsed=x\nsomething=else\n");
        assert!(read.favorites.is_empty() && read.collapsed.is_empty());
    }
}
