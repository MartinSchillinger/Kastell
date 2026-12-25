//! Printing contacts.

use kastell_core::print::{self, Body, Entry};

use super::*;
use crate::printing;

impl ContactsView {
    /// Prints the chosen contacts, or else the open one: as the form holds
    /// it while it is being edited.
    pub fn print(&mut self, cx: &mut Context<Self>) {
        let entries: Vec<Entry> = if let Some(editor) = &self.editor {
            vec![printed(&editor.draft(cx), cx)]
        } else if !self.checked.is_empty() {
            self.checked_contacts().into_iter().map(|c| printed(&ContactDraft::from_contact(c), cx)).collect()
        } else {
            self.selected().map(|c| printed(&ContactDraft::from_contact(c), cx)).into_iter().collect()
        };
        self.print_entries(entries, cx);
    }

    /// Prints the contacts with these keys.
    pub fn print_contacts(&mut self, keys: &[String], cx: &mut Context<Self>) {
        let contacts = self.contacts_of(keys);
        let entries = contacts.into_iter().map(|c| printed(&ContactDraft::from_contact(c), cx)).collect();
        self.print_entries(entries, cx);
    }

    fn print_entries(&self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let mut frame = printing::frame(t(cx, "nav-contacts"), false, cx);
        match entries.as_slice() {
            [] => return toast::info(t(cx, "print-contacts-none"), cx),
            // The name of the contact is heading enough.
            [entry] => {
                frame.title = entry.title.clone();
                frame.heading.clear();
            }
            _ => {}
        }
        printing::print(print::entries(&frame, &entries), cx);
    }
}

fn printed(contact: &ContactDraft, cx: &App) -> Entry {
    let name = [contact.given.trim(), contact.surname.trim()].join(" ").trim().to_owned();
    let organization = contact.organization.trim().to_owned();
    let (title, subtitle) = match (name.is_empty(), organization.is_empty()) {
        (true, true) => (t(cx, "contacts-no-name").to_string(), String::new()),
        (true, false) => (organization, String::new()),
        (false, _) => (name, organization),
    };
    let row = |value: &str, label: Label| (t(cx, label_key(label)).to_string(), value.trim().to_owned());
    let emails = contact.emails.iter().map(|email| row(&email.address, email.label));
    let phones = contact.phones.iter().map(|phone| row(&phone.number, phone.label));
    let rows = emails.chain(phones).filter(|(_, value)| !value.is_empty()).collect();
    let note = contact.note.trim();
    let body = (!note.is_empty()).then(|| Body::text(note));
    Entry { title, subtitle, rows, body, ..Entry::default() }
}
