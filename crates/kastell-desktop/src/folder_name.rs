//! How folders are called in the interface.
//!
//! Servers name the standard folders in some language: the inbox is "Inbox"
//! in one account and "Posteingang" in the next. Kastell shows them under one
//! name in its own language. Nothing is renamed on the server, and what
//! Kastell sends there, such as filter rules, has the name the server knows.

use gpui_kit::{App, SharedString};
use kastell_core::model::{Mailbox, MailboxRole};

use crate::i18n::I18n;

/// The name of a folder in the language of Kastell. `all` are the folders of
/// its account: a standard folder also shows the server's name if another
/// folder of the account would look the same.
pub fn folder_name(mailbox: &Mailbox, all: &[Mailbox], cx: &App) -> SharedString {
    name_in(mailbox, all, cx.global::<I18n>()).into()
}

/// The translation key for a role. Folders with one of the other roles keep
/// their name.
fn role_key(role: MailboxRole) -> Option<&'static str> {
    Some(match role {
        MailboxRole::Inbox => "folder-name-inbox",
        MailboxRole::Drafts => "folder-name-drafts",
        MailboxRole::Sent => "folder-name-sent",
        MailboxRole::Trash => "folder-name-trash",
        MailboxRole::Junk => "folder-name-junk",
        MailboxRole::Archive => "folder-name-archive",
        MailboxRole::Important => "folder-name-important",
        MailboxRole::All => "folder-name-all",
        MailboxRole::Flagged => "folder-name-flagged",
        MailboxRole::Templates => "folder-name-templates",
        MailboxRole::Subscribed | MailboxRole::Other => return None,
    })
}

fn name_in(mailbox: &Mailbox, all: &[Mailbox], i18n: &I18n) -> String {
    let Some(key) = mailbox.role.and_then(role_key) else { return mailbox.name.clone() };
    let name = i18n.t(key);
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    if same(&mailbox.name, &name) {
        return name;
    }
    let looks_the_same = |other: &Mailbox| match other.role.and_then(role_key) {
        Some(other) => other == key,
        None => same(&other.name, &name),
    };
    if all.iter().any(|other| other.id != mailbox.id && looks_the_same(other)) {
        return format!("{name} ({})", mailbox.name);
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::LANGUAGES;

    fn folders(list: serde_json::Value) -> Vec<Mailbox> {
        serde_json::from_value(list).unwrap()
    }

    fn names(all: &[Mailbox], language: &str) -> Vec<String> {
        all.iter().map(|mailbox| name_in(mailbox, all, &I18n::new(language))).collect()
    }

    #[test]
    fn standard_folders_have_one_name_in_every_account() {
        let all = folders(serde_json::json!([
            {"id": "1", "name": "INBOX", "role": "inbox"},
            {"id": "2", "name": "Gesendete Elemente", "role": "sent"},
            {"id": "3", "name": "Deleted Items", "role": "trash"},
            {"id": "4", "name": "Rechnungen"},
            {"id": "5", "name": "Verlauf", "role": "somethingNew"},
        ]));
        assert_eq!(names(&all, "de"), ["Posteingang", "Gesendet", "Papierkorb", "Rechnungen", "Verlauf"]);
        assert_eq!(names(&all, "en"), ["Inbox", "Sent", "Trash", "Rechnungen", "Verlauf"]);
    }

    #[test]
    fn folders_that_would_look_the_same_can_be_told_apart() {
        let all = folders(serde_json::json!([
            {"id": "1", "name": "Deleted Items", "role": "trash"},
            {"id": "2", "name": "papierkorb"},
            {"id": "3", "name": "Gesendet", "role": "sent"},
            {"id": "4", "name": "Sent Mail", "role": "sent"},
        ]));
        assert_eq!(names(&all, "de"), ["Papierkorb (Deleted Items)", "papierkorb", "Gesendet", "Gesendet (Sent Mail)"]);
        assert_eq!(names(&all, "en")[..2], ["Trash", "papierkorb"], "nothing to tell apart");
    }

    #[test]
    fn every_role_has_a_name_in_every_language() {
        for language in LANGUAGES.iter().map(|language| language.id) {
            for role in
                ["inbox", "drafts", "sent", "trash", "junk", "archive", "important", "all", "flagged", "templates"]
            {
                let all = folders(serde_json::json!([{"id": "1", "name": "x", "role": role}]));
                let name = names(&all, language).remove(0);
                assert!(name != "x" && !name.starts_with("folder-"), "{role} in {language}: {name}");
            }
        }
    }
}
