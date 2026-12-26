//! The contacts of one account: a searchable list, the card of the selected
//! contact and a form to create or edit one.
//!
//! The list comes from the local cache at once and is refreshed from the
//! server. Saving and deleting go to the server first; the cache follows.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, IntoElement,
    ParentElement, Pixels, Render, Role, SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*,
};
use kastell_core::account::{Account, AccountId};
use std::collections::HashMap;

use kastell_core::jmap::read_address_book_rights;
use kastell_core::model::{
    Address, AddressBook, Contact, ContactDraft, ContactEmail, ContactPhone, Label, ShareRights,
};

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys;
use crate::calendar_view::{owned_key, split_key};
use crate::i18n::{self, t, t_args};
use crate::list_selection::{ListSelection, ROW_GAP, ROW_PADDING, Row, RowClick, RowMark, check_area};
use crate::main_window::avatar;
use crate::state::{AppState, CoreTask};
use crate::text_size::{SmallestButton as _, SmallestText as _, sized};
use crate::theme;
use crate::toast;

mod menu;
mod printing;

/// Requests for the main window.
#[derive(Debug, Clone)]
pub enum ContactsEvent {
    /// Write a new message to these addresses.
    Compose(Vec<Address>),
    /// Show the contacts of another account.
    SwitchAccount(AccountId),
}

/// One email address or phone number row of the form.
pub struct FieldRow {
    pub input: Entity<InputState>,
    pub label: Label,
}

/// The form for a new or an existing contact.
pub struct Editor {
    /// The key (see [`owned_key`]) of the contact; `None` for a new one.
    pub id: Option<String>,
    pub given: Entity<InputState>,
    pub surname: Entity<InputState>,
    pub organization: Entity<InputState>,
    pub emails: Vec<FieldRow>,
    pub phones: Vec<FieldRow>,
    pub note: Entity<TextareaState>,
    /// The version of the CardDAV card the form was filled from.
    pub etag: Option<String>,
    /// What the form showed when it opened.
    opened: ContactDraft,
}

impl Editor {
    /// Whether the user changed anything in the form.
    pub fn is_changed(&self, cx: &App) -> bool {
        // The version may be a newer one after a conflict.
        ContactDraft { etag: None, ..self.draft(cx) } != self.opened
    }

    fn draft(&self, cx: &App) -> ContactDraft {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        ContactDraft {
            given: value(&self.given),
            surname: value(&self.surname),
            organization: value(&self.organization),
            emails: self
                .emails
                .iter()
                .map(|row| ContactEmail { address: value(&row.input), label: row.label })
                .collect(),
            phones: self
                .phones
                .iter()
                .map(|row| ContactPhone { number: value(&row.input), label: row.label })
                .collect(),
            note: self.note.read(cx).value().to_string(),
            etag: self.etag.clone(),
        }
    }
}

/// The key of a contact: its id, after the owner's for a card in an
/// address book someone shares (ids repeat across owners).
pub fn contact_key(contact: &Contact) -> String {
    owned_key(&contact.owner, &contact.id)
}

/// The recipient for one of a contact's addresses.
fn address_of(contact: &Contact, email: &ContactEmail) -> Address {
    let name = Some(contact.display_name()).filter(|n| !n.is_empty() && *n != email.address);
    Address { name, email: email.address.clone() }
}

fn first_address(contact: &Contact) -> Option<Address> {
    contact.emails().first().map(|email| address_of(contact, email))
}

/// The open panel for sharing an address book of the user's own.
struct Sharing {
    /// The address book's id.
    book: String,
    input: Entity<InputState>,
    /// Names of the people it is shared with, by principal id.
    names: HashMap<String, String>,
}

pub struct ContactsView {
    account: Account,
    /// The accounts with address books, to switch between them.
    accounts: Vec<(AccountId, SharedString)>,
    contacts: Vec<Contact>,
    books: Vec<AddressBook>,
    sharing: Option<Sharing>,
    /// The key of the selected contact.
    selected: Option<String>,
    /// The keys of the contacts chosen for an action on all of them.
    checked: ListSelection,
    editor: Option<Editor>,
    loading: bool,
    busy: bool,
    confirm_delete: bool,
    /// The question before the context menu deletes.
    delete_question: Option<menu::DeleteQuestion>,
    error: Option<SharedString>,
    /// Takes the focus when a dialog that had it closes.
    focus_handle: FocusHandle,
    filter: Entity<InputState>,
    _filter_subscription: Subscription,
}

impl EventEmitter<ContactsEvent> for ContactsView {}

/// The labels an address or number can have, in the order a click cycles them.
fn labels(phone: bool) -> &'static [Label] {
    if phone {
        &[Label::Mobile, Label::Home, Label::Work, Label::Other]
    } else {
        &[Label::Home, Label::Work, Label::Other]
    }
}

pub fn label_key(label: Label) -> &'static str {
    match label {
        Label::Home => "contacts-label-home",
        Label::Work => "contacts-label-work",
        Label::Mobile => "contacts-label-mobile",
        Label::Other => "contacts-label-other",
    }
}

impl ContactsView {
    pub fn new(account: Account, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let core = cx.global::<AppState>().core.clone();
        let contacts = toast::stored(core.cached_contacts(account.id), cx).unwrap_or_default();
        let books = toast::stored(core.cached_address_books(account.id), cx).unwrap_or_default();
        let filter =
            cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "contacts-search-placeholder", window, cx));
        let subscription = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut this = Self {
            account,
            accounts: Vec::new(),
            loading: contacts.is_empty(),
            selected: contacts.first().map(contact_key),
            checked: ListSelection::default(),
            contacts,
            books,
            sharing: None,
            editor: None,
            busy: false,
            confirm_delete: false,
            delete_question: None,
            error: None,
            focus_handle: cx.focus_handle(),
            filter,
            _filter_subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    /// The accounts with address books; with more than one, the list shows
    /// a choice between them.
    pub fn set_accounts(&mut self, accounts: Vec<(AccountId, SharedString)>, cx: &mut Context<Self>) {
        if self.accounts != accounts {
            self.accounts = accounts;
            cx.notify();
        }
    }

    fn render_account_choice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.accounts.len() < 2 {
            return None;
        }
        let theme = cx.theme().clone();
        let buttons = self.accounts.iter().map(|(id, name)| {
            let (id, active) = (*id, *id == self.account.id);
            Button::new(SharedString::from(format!("contacts-account-{id}")))
                .ghost()
                .small()
                .label(name.clone())
                .selected(active)
                .aria_selected(active)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(ContactsEvent::SwitchAccount(id))))
                .access_key(name)
        });
        Some(
            div()
                .px_4()
                .pb_3()
                .child(
                    div()
                        .id("contacts-accounts")
                        .role(Role::RadioGroup)
                        .test_support()
                        .aria_label(t(cx, "contacts-accounts"))
                        .flex()
                        .flex_wrap()
                        .p_0p5()
                        .rounded(theme.radius)
                        .bg(theme.secondary)
                        .children(buttons),
                )
                .into_any_element(),
        )
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    pub fn contacts(&self) -> &[Contact] {
        &self.contacts
    }

    /// The contacts the search field lets through.
    pub fn visible(&self, cx: &App) -> Vec<&Contact> {
        let text = self.filter.read(cx).value();
        self.contacts.iter().filter(|c| c.matches(&text)).collect()
    }

    pub fn selected(&self) -> Option<&Contact> {
        self.selected.as_ref().and_then(|key| self.contacts.iter().find(|c| contact_key(c) == *key))
    }

    /// The cached address books, the user's own first.
    pub fn address_books(&self) -> &[AddressBook] {
        &self.books
    }

    /// The address book a contact is in.
    fn book_of(&self, contact: &Contact) -> Option<&AddressBook> {
        self.books.iter().find(|b| b.owner == contact.owner && contact.address_book_ids.get(&b.id) == Some(&true))
    }

    /// Whether the user may change or delete a contact: not in an address
    /// book shared with them only for reading.
    pub fn may_edit(&self, contact: &Contact) -> bool {
        self.book_of(contact).is_none_or(AddressBook::may_write)
    }

    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref()
    }

    /// Whether the dialog asks if contacts are to be deleted.
    pub fn is_asking(&self) -> bool {
        self.delete_question.is_some()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Shows the cache again, for example after a sync elsewhere.
    pub fn reload_cached(&mut self, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        let loaded = core
            .cached_contacts(self.account.id)
            .and_then(|contacts| Ok((contacts, core.cached_address_books(self.account.id)?)));
        match loaded {
            Ok((contacts, books)) => {
                self.set_contacts(contacts, cx);
                self.books = books;
            }
            Err(error) => self.error = Some(toast::load_failed(&error, cx)),
        }
        cx.notify();
    }

    /// Fetches what changed on the server.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let account = self.account.clone();
        cx.core_task(
            move |core| async move { core.sync_contacts(&account).await },
            move |this, result, cx| {
                this.loading = false;
                match result {
                    Ok(_) => this.reload_cached(cx),
                    Err(error) => {
                        this.error = Some(toast::load_failed(&error, cx));
                        cx.notify();
                    }
                }
            },
        );
    }

    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_owned());
        self.checked.clear();
        self.editor = None;
        self.confirm_delete = false;
        self.error = None;
        cx.notify();
    }

    /// Shows a contact by its key, whatever the list was searched for.
    /// Returns whether it is there.
    pub fn show_contact(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.contacts.iter().any(|contact| contact_key(contact) == key) {
            return false;
        }
        self.filter.update(cx, |state, cx| state.set_value("", window, cx));
        self.select(key, cx);
        true
    }

    fn row(&self, value: &str, label: Label, window: &mut Window, cx: &mut Context<Self>) -> FieldRow {
        let value = value.to_owned();
        FieldRow { input: cx.new(|cx| InputState::new(window, cx).default_value(value)), label }
    }

    fn open_editor(&mut self, draft: ContactDraft, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let input = |value: &str, window: &mut Window, cx: &mut Context<Self>| {
            let value = value.to_owned();
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let given = input(&draft.given, window, cx);
        let surname = input(&draft.surname, window, cx);
        let organization = input(&draft.organization, window, cx);
        let mut emails: Vec<FieldRow> =
            draft.emails.iter().map(|e| self.row(&e.address, e.label, window, cx)).collect();
        if emails.is_empty() {
            emails.push(self.row("", Label::Home, window, cx));
        }
        let mut phones: Vec<FieldRow> = draft.phones.iter().map(|p| self.row(&p.number, p.label, window, cx)).collect();
        if phones.is_empty() {
            phones.push(self.row("", Label::Mobile, window, cx));
        }
        let note_text = draft.note.clone();
        let note = cx.new(|cx| TextareaState::new(window, cx).default_value(note_text));
        window.focus(&given.focus_handle(cx), cx);
        let opened = ContactDraft::default();
        let mut editor = Editor { id, given, surname, organization, emails, phones, note, etag: draft.etag, opened };
        editor.opened = ContactDraft { etag: None, ..editor.draft(cx) };
        self.editor = Some(editor);
        self.confirm_delete = false;
        self.error = None;
        cx.notify();
    }

    /// Shows the contact with this address, or starts a new one with the
    /// name and address filled in.
    pub fn show_address(&mut self, address: &Address, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |state, cx| state.set_value("", window, cx));
        if let Some(id) = crate::mail_view::contact_for(&self.contacts, &address.email).map(contact_key) {
            self.select(&id, cx);
            return;
        }
        let name = address.name.clone().unwrap_or_default();
        let name = name.trim();
        let (given, surname) = match name.rsplit_once(' ') {
            Some((given, surname)) => (given.trim().to_owned(), surname.to_owned()),
            None => (name.to_owned(), String::new()),
        };
        let draft = ContactDraft {
            given,
            surname,
            emails: vec![ContactEmail { address: address.email.clone(), label: Label::Home }],
            ..ContactDraft::default()
        };
        self.open_editor(draft, None, window, cx);
    }

    pub fn new_contact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(ContactDraft::default(), None, window, cx);
    }

    pub fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(contact) = self.selected() else { return };
        let (draft, id) = (ContactDraft::from_contact(contact), contact_key(contact));
        self.open_editor(draft, Some(id), window, cx);
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        self.error = None;
        cx.notify();
    }

    pub fn add_email(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.row("", Label::Home, window, cx);
        if let Some(editor) = &mut self.editor {
            editor.emails.push(row);
            cx.notify();
        }
    }

    pub fn add_phone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.row("", Label::Mobile, window, cx);
        if let Some(editor) = &mut self.editor {
            editor.phones.push(row);
            cx.notify();
        }
    }

    pub fn remove_row(&mut self, phone: bool, index: usize, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            let rows = if phone { &mut editor.phones } else { &mut editor.emails };
            if index < rows.len() {
                rows.remove(index);
            }
            cx.notify();
        }
    }

    /// Moves the label of a row to the next one: home, work, other, ...
    pub fn cycle_label(&mut self, phone: bool, index: usize, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.editor {
            let rows = if phone { &mut editor.phones } else { &mut editor.emails };
            if let Some(row) = rows.get_mut(index) {
                let order = labels(phone);
                let next = order.iter().position(|l| *l == row.label).map_or(0, |i| (i + 1) % order.len());
                row.label = order[next];
                cx.notify();
            }
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        if self.busy {
            return;
        }
        let draft = editor.draft(cx);
        if draft.is_empty() {
            self.error = Some(t(cx, "contacts-error-empty"));
            cx.notify();
            return;
        }
        let id = editor.id.clone();
        self.busy = true;
        self.error = None;
        let account = self.account.clone();
        cx.core_task(
            move |core| async move {
                let (owner, id) = id.as_deref().map_or(("", None), |key| {
                    let (owner, id) = split_key(key);
                    (owner, Some(id))
                });
                core.save_contact_in(&account, owner, id, &draft).await
            },
            move |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(contact) => {
                        this.editor = None;
                        this.selected = Some(contact_key(&contact));
                        this.reload_cached(cx);
                        toast::success(t(cx, "toast-saved"), cx);
                    }
                    Err(error) => {
                        this.take_current(&error, cx);
                        toast::failed("contacts-error-save", &error, cx);
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// After a change was refused because the contact had changed on another
    /// device: shows the current version and puts it under the open form.
    /// What is typed there stays, and saving again is then a decision to
    /// replace that version.
    fn take_current(&mut self, error: &kastell_core::Error, cx: &mut Context<Self>) {
        if !matches!(error, kastell_core::Error::ChangedElsewhere) {
            return;
        }
        self.reload_cached(cx);
        let Some(edited) = self.editor.as_ref().and_then(|e| e.id.clone()) else { return };
        let current = self.contacts.iter().find(|c| contact_key(c) == edited).map(|c| c.etag.clone());
        if let Some(editor) = &mut self.editor {
            // A deleted contact is saved as a new one.
            editor.id = editor.id.take().filter(|_| current.is_some());
            editor.etag = current.flatten();
        }
    }

    /// The keys of the contacts chosen for an action on all of them.
    pub fn checked(&self) -> &[String] {
        self.checked.ids()
    }

    /// The rows of the list, as the search field lets them through.
    fn listed_rows(&self, cx: &App) -> Vec<Row> {
        self.visible(cx).into_iter().map(|contact| Row::of(contact_key(contact))).collect()
    }

    /// A click on a row: opens the contact, or chooses it, as
    /// [`ListSelection::click`] says.
    pub fn click_row(&mut self, id: String, click: RowClick, cx: &mut Context<Self>) {
        let rows = self.listed_rows(cx);
        if self.checked.click(&Row::of(id.clone()), click, &rows, self.selected.as_deref()) {
            self.select(&id, cx);
        } else {
            self.confirm_delete = false;
            cx.notify();
        }
    }

    /// Chooses every contact the search lists.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.checked.select_all(&self.listed_rows(cx));
        self.confirm_delete = false;
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.checked.clear();
        self.confirm_delete = false;
        cx.notify();
    }

    /// The contacts with these keys that still exist, in the order listed.
    fn contacts_of(&self, keys: &[String]) -> Vec<&Contact> {
        self.contacts.iter().filter(|c| keys.contains(&contact_key(c))).collect()
    }

    fn checked_contacts(&self) -> Vec<&Contact> {
        self.contacts_of(self.checked.ids())
    }

    /// The first address of each chosen contact that has one.
    fn checked_addresses(&self) -> Vec<Address> {
        self.checked_contacts().into_iter().filter_map(first_address).collect()
    }

    /// Deletes every chosen contact the user may change; those that fail
    /// stay chosen.
    pub fn delete_checked(&mut self, cx: &mut Context<Self>) {
        self.delete_keys(self.checked.ids().to_vec(), cx);
    }

    /// Deletes those of the contacts the user may change, one after the
    /// other.
    fn delete_keys(&mut self, keys: Vec<String>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let keys: Vec<String> =
            self.contacts_of(&keys).into_iter().filter(|c| self.may_edit(c)).map(contact_key).collect();
        if keys.is_empty() {
            return;
        }
        self.busy = true;
        self.confirm_delete = false;
        let account = self.account.clone();
        cx.core_task(
            move |core| async move {
                let mut results = Vec::new();
                for key in keys {
                    let (owner, id) = split_key(&key);
                    let result = core.delete_contact_in(&account, owner, id).await;
                    results.push((key, result));
                }
                results
            },
            move |this, results, cx| {
                this.busy = false;
                let mut failure = None;
                let mut deleted = Vec::new();
                for (key, result) in results {
                    match result {
                        Ok(()) => deleted.push(key),
                        Err(error) => failure = Some(error),
                    }
                }
                this.checked.retain(|key| !deleted.iter().any(|gone| gone == key));
                let mut left = this.contacts.clone();
                left.retain(|contact| !deleted.contains(&contact_key(contact)));
                this.set_contacts(left, cx);
                if let Some(error) = failure {
                    this.take_current(&error, cx);
                    toast::failed("contacts-error-delete", &error, cx);
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    /// Replaces the contacts. If the open one is gone, the next one that the
    /// list still shows opens, or else the one before it: never a contact
    /// that the search leaves out.
    fn set_contacts(&mut self, contacts: Vec<Contact>, cx: &App) {
        let before: Vec<String> = self.visible(cx).into_iter().map(contact_key).collect();
        self.contacts = contacts;
        if self.selected().is_some() {
            return;
        }
        let shown: Vec<String> = self.visible(cx).into_iter().map(contact_key).collect();
        let neighbour = before.iter().position(|key| self.selected.as_ref() == Some(key)).and_then(|index| {
            let (above, below) = before.split_at(index);
            below.iter().chain(above.iter().rev()).find(|key| shown.contains(key))
        });
        self.selected = neighbour.or(shown.first()).cloned();
    }

    pub fn ask_delete(&mut self, cx: &mut Context<Self>) {
        self.confirm_delete = true;
        cx.notify();
    }

    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        self.delete_keys(self.selected.iter().cloned().collect(), cx);
    }

    /// The address books of the user's own, which they can share.
    pub fn own_books(&self) -> Vec<&AddressBook> {
        self.books.iter().filter(|b| b.owner.is_empty()).collect()
    }

    /// Opens or closes the panel for sharing an address book.
    pub fn toggle_sharing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sharing.take().is_none()
            && let Some(book) = self.own_books().first().map(|b| b.id.clone())
        {
            self.open_sharing(book, window, cx);
        }
        cx.notify();
    }

    fn open_sharing(&mut self, book: String, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| i18n::placeholder(InputState::new(window, cx), "calendar-share-placeholder", window, cx));
        self.sharing = Some(Sharing { book, input, names: HashMap::new() });
        self.load_share_names(cx);
    }

    /// Shows the next address book of the user's own in the sharing panel.
    pub fn cycle_shared_book(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sharing) = &self.sharing else { return };
        let books: Vec<String> = self.own_books().into_iter().map(|b| b.id.clone()).collect();
        let next = books.iter().position(|b| *b == sharing.book).map_or(0, |i| (i + 1) % books.len().max(1));
        if let Some(book) = books.get(next).cloned() {
            self.open_sharing(book, window, cx);
        }
        cx.notify();
    }

    /// The people the address book in the sharing panel is shared with.
    pub fn shares(&self) -> Vec<(String, ShareRights)> {
        let Some(sharing) = &self.sharing else { return Vec::new() };
        self.books
            .iter()
            .find(|b| b.owner.is_empty() && b.id == sharing.book)
            .and_then(|b| b.share_with.as_ref())
            .map(|map| map.iter().map(|(id, rights)| (id.clone(), read_address_book_rights(rights))).collect())
            .unwrap_or_default()
    }

    /// Looks up the names of the people in the sharing panel's list.
    fn load_share_names(&mut self, cx: &mut Context<Self>) {
        let Some(sharing) = &self.sharing else { return };
        let ids: Vec<String> =
            self.shares().into_iter().map(|(id, _)| id).filter(|id| !sharing.names.contains_key(id)).collect();
        if ids.is_empty() {
            return;
        }
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run_try(async move { core.principal_names(&account, &ids).await });
        cx.spawn(async move |this, cx| {
            // Without names the list shows the ids; nothing else to report.
            let Ok(names) = task.await else { return };
            this.update(cx, |this, cx| {
                if let Some(sharing) = &mut this.sharing {
                    sharing.names.extend(names);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shares the address book in the panel with the address typed.
    pub fn share_book(&mut self, rights: ShareRights, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sharing) = &self.sharing else { return };
        let email = sharing.input.read(cx).value().trim().to_owned();
        if !email.contains('@') {
            self.error = Some(t(cx, "calendar-error-share-address"));
            cx.notify();
            return;
        }
        sharing.input.update(cx, |input, cx| input.set_value("", window, cx));
        let book = sharing.book.clone();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run_try(async move { core.share_address_book(&account, &book, &email, Some(rights)).await });
        self.share_task(task, cx);
    }

    /// Changes what someone may do with the address book in the panel, or
    /// stops sharing it with them (`None`).
    pub fn change_share(&mut self, principal: &str, rights: Option<ShareRights>, cx: &mut Context<Self>) {
        let Some(sharing) = &self.sharing else { return };
        let book = sharing.book.clone();
        let principal = principal.to_owned();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run_try(async move { core.set_address_book_share(&account, &book, &principal, rights).await });
        self.share_task(task, cx);
    }

    fn share_task(&mut self, task: impl Future<Output = kastell_core::Result<()>> + 'static, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(error) = result {
                    this.error = Some(match &error {
                        kastell_core::Error::Jmap { kind, .. } if kind == "notFound" => {
                            t(cx, "calendar-error-share-unknown")
                        }
                        kastell_core::Error::Jmap { kind, .. } if kind == "forbidden" => {
                            t(cx, "calendar-error-share-forbidden")
                        }
                        _ => t_args(cx, "calendar-error-manage", &[("details", &error.to_string())]),
                    });
                }
                this.reload_cached(cx);
                this.load_share_names(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_sharing(&self, sharing: &Sharing, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let own = self.own_books();
        let book_name = own.iter().find(|b| b.id == sharing.book).map(|b| b.name.clone()).unwrap_or_default();
        let mut list = div().flex().flex_col().gap_1();
        for (index, (principal, rights)) in self.shares().into_iter().enumerate() {
            let name = sharing.names.get(&principal).cloned().unwrap_or_else(|| principal.clone());
            let (rights_key, other) = match rights {
                ShareRights::Read => ("calendar-share-read", ShareRights::Write),
                ShareRights::Write => ("calendar-share-write", ShareRights::Read),
            };
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().text_smallest(cx).truncate().child(name.clone()))
                    .child({
                        let principal = principal.clone();
                        Button::new(SharedString::from(format!("contacts-share-rights-{index}")))
                            .ghost()
                            .smallest_button(cx)
                            .label(t(cx, rights_key))
                            .tooltip(t_args(cx, "calendar-share-change", &[("name", &name)]))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.change_share(&principal, Some(other), cx)))
                            .access_key(t(cx, rights_key))
                            .available(!self.busy)
                    })
                    .child(
                        Button::new(SharedString::from(format!("contacts-share-remove-{index}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip(t_args(cx, "calendar-share-remove", &[("name", &name)]))
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.change_share(&principal, None, cx)))
                            .access_key(t_args(cx, "calendar-share-remove", &[("name", &name)]))
                            .available(!self.busy),
                    ),
            );
        }
        div()
            .id("contacts-sharing")
            .role(Role::Group)
            .test_support()
            .aria_label(t(cx, "contacts-share-book"))
            .mx_4()
            .mb_3()
            .p_2()
            .rounded_md()
            .bg(theme.secondary)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_smallest(cx)
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(t_args(cx, "contacts-share-book-name", &[("name", &book_name)])),
                    )
                    .when(own.len() > 1, |el| {
                        el.child(
                            Button::new("contacts-share-next-book")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::ChevronRight))
                                .tooltip(t(cx, "contacts-share-next-book"))
                                .on_click(cx.listener(|this, _, window, cx| this.cycle_shared_book(window, cx)))
                                .access_key(t(cx, "contacts-share-next-book")),
                        )
                    }),
            )
            .child(list)
            .child(
                Input::new(&sharing.input)
                    .id("contacts-share-email")
                    .small()
                    .aria_label(t(cx, "calendar-share"))
                    .access_field(t(cx, "calendar-share")),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new("contacts-share-add-read")
                            .outline()
                            .smallest_button(cx)
                            .label(t(cx, "calendar-share-add-read"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.share_book(ShareRights::Read, window, cx)))
                            .access_key(t(cx, "calendar-share-add-read"))
                            .available(!self.busy),
                    )
                    .child(
                        Button::new("contacts-share-add-write")
                            .outline()
                            .smallest_button(cx)
                            .label(t(cx, "calendar-share-add-write"))
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.share_book(ShareRights::Write, window, cx)),
                            )
                            .access_key(t(cx, "calendar-share-add-write"))
                            .available(!self.busy),
                    ),
            )
            .into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let visible: Vec<Contact> = self.visible(cx).into_iter().cloned().collect();
        let mut list = div()
            .id("contact-list")
            .role(Role::List)
            .test_support()
            .aria_label(t(cx, "nav-contacts"))
            .flex()
            .flex_col();
        if visible.is_empty() {
            let key = if self.loading {
                "contacts-loading"
            } else if self.contacts.is_empty() {
                "contacts-empty"
            } else {
                "search-empty"
            };
            list = list.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(t(cx, key)));
        }
        for contact in visible {
            let id = contact_key(&contact);
            let (view, menu_id) = (cx.entity().downgrade(), id.clone());
            let is_checked = self.checked.contains(&id);
            let open = self.selected.as_deref() == Some(id.as_str());
            let mark = RowMark::of(open, &id, &self.checked);
            let (text, muted) = match mark {
                RowMark::Open => (theme::open_row_text(&theme), theme::open_row_muted(&theme)),
                _ => (theme.foreground, theme.muted_foreground),
            };
            let name = contact.display_name();
            let name = if name.is_empty() { t(cx, "contacts-no-name").to_string() } else { name };
            let detail = contact
                .emails()
                .into_iter()
                .next()
                .map(|e| e.address)
                .or_else(|| contact.organization())
                .unwrap_or_default();
            let number_id = format!("contact-{id}");
            list = list.child(
                div()
                    .id(SharedString::from(format!("contact-{id}")))
                    .pressable(cx)
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(SharedString::from(name.clone()))
                    .aria_selected(mark != RowMark::Plain)
                    .flex()
                    .items_center()
                    .gap(ROW_GAP)
                    .px(ROW_PADDING)
                    .py_2p5()
                    .relative()
                    .border_b_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .text_color(text)
                    .map(|el| mark.show(el, open, &theme))
                    .child({
                        // A click beside the checkbox counts as one on it.
                        let row = id.clone();
                        check_area(&format!("contact-{id}"), ROW_PADDING + sized(16.) + ROW_GAP).on_click(cx.listener(
                            move |this, event: &gpui_kit::ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.click_row(row.clone(), RowClick::checkbox(event.modifiers(), cx), cx);
                            },
                        ))
                    })
                    .child({
                        let id = id.clone();
                        Checkbox::new(SharedString::from(format!("contact-check-{id}")))
                            .accessibility_label(t_args(cx, "contacts-choose", &[("name", &name)]))
                            .checked(is_checked)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.click_row(id.clone(), RowClick::checkbox(window.modifiers(), cx), cx);
                            }))
                    })
                    .child(avatar(&name, &contact.id, theme::AVATAR_SIZE, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::MEDIUM).truncate().child(name))
                            .child(div().text_sm().text_color(muted).truncate().child(detail)),
                    )
                    .on_click(cx.listener(move |this, event: &gpui_kit::ClickEvent, _, cx| {
                        this.click_row(id.clone(), RowClick::row(event.modifiers(), cx), cx)
                    }))
                    .context_menu(move |menu, window, cx| menu::contact_menu(menu, &view, &menu_id, window, cx))
                    .access_number(number_id),
            );
        }
        // The scrollbar shows where in the list the view is, as in the mail list.
        div().flex_1().min_h_0().child(div().size_full().child(list).overflow_y_scrollbar().id("contact-scroll"))
    }

    fn render_list_column(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let count = self.contacts.len().to_string();
        let column = div()
            .id("contact-list-column")
            .w(width)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_4()
                    .pt_4()
                    .pb_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_xl().font_weight(FontWeight::BOLD).child(t(cx, "nav-contacts")))
                            .child(
                                div()
                                    .px_2()
                                    .rounded_full()
                                    .bg(theme.secondary)
                                    .text_smallest(cx)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child(count),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(!self.own_books().is_empty(), |el| {
                                el.child(
                                    Button::new("contacts-share")
                                        .ghost()
                                        .small()
                                        .icon(Icon::new(IconName::Share2))
                                        .tooltip(t(cx, "contacts-share-book"))
                                        .selected(self.sharing.is_some())
                                        .on_click(cx.listener(|this, _, window, cx| this.toggle_sharing(window, cx)))
                                        .access_key(t(cx, "contacts-share-book")),
                                )
                            })
                            .child(
                                Button::new("contact-new")
                                    .primary()
                                    .small()
                                    .icon(Icon::new(IconName::UserPlus))
                                    .label(t(cx, "contacts-new"))
                                    .on_click(cx.listener(|this, _, window, cx| this.new_contact(window, cx)))
                                    .access_key(t(cx, "contacts-new")),
                            ),
                    ),
            )
            .children(self.render_account_choice(cx))
            .children(self.sharing.as_ref().map(|sharing| self.render_sharing(sharing, cx)))
            .child(
                div().px_4().pb_3().border_b_1().border_color(theme.border).child(
                    Input::new(&self.filter)
                        .id("contact-search")
                        .aria_label(t(cx, "contacts-search"))
                        .prefix(Icon::new(IconName::Search).small().text_color(theme.muted_foreground))
                        .access_field(t(cx, "contacts-search")),
                ),
            )
            .child(self.render_list(cx));
        crate::layout::resizable(column, crate::layout::Pane::List, cx)
    }

    fn render_error(&self, cx: &App) -> Option<AnyElement> {
        self.error.clone().map(|text| {
            div()
                .id("contact-error")
                .role(Role::Alert)
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(cx.theme().danger)
                .child(text)
                .into_any_element()
        })
    }

    fn render_card(&self, contact: &Contact, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let name = contact.display_name();
        let section = |label: SharedString, rows: Vec<AnyElement>| {
            (!rows.is_empty()).then(|| {
                // Sections share the width side by side and wrap when narrow.
                div()
                    .flex_1()
                    .min_w(sized(320.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_smallest(cx)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(SharedString::from(label.to_uppercase())),
                    )
                    .children(rows)
            })
        };
        let emails: Vec<AnyElement> = contact
            .emails()
            .into_iter()
            .enumerate()
            .map(|(i, email)| {
                let address = address_of(contact, &email);
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(Icon::new(IconName::Mail).small().text_color(theme.muted_foreground))
                    .child(div().flex_1().min_w_0().truncate().child(email.address.clone()))
                    .child(
                        div().text_smallest(cx).text_color(theme.muted_foreground).child(t(cx, label_key(email.label))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("contact-write-{i}")))
                            .outline()
                            .small()
                            .icon(Icon::new(IconName::SquarePen))
                            .label(t(cx, "contacts-write"))
                            .on_click(
                                cx.listener(move |_, _, _, cx| cx.emit(ContactsEvent::Compose(vec![address.clone()]))),
                            )
                            .access_key(t(cx, "contacts-write")),
                    )
                    .into_any_element()
            })
            .collect();
        let phones: Vec<AnyElement> = contact
            .phones()
            .into_iter()
            .map(|phone| {
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(Icon::new(IconName::Phone).small().text_color(theme.muted_foreground))
                    .child(div().flex_1().min_w_0().truncate().child(phone.number))
                    .child(
                        div().text_smallest(cx).text_color(theme.muted_foreground).child(t(cx, label_key(phone.label))),
                    )
                    .into_any_element()
            })
            .collect();
        let note = contact.note();
        let notes: Vec<AnyElement> =
            (!note.is_empty()).then(|| div().text_sm().child(note).into_any_element()).into_iter().collect();
        let delete = if self.confirm_delete {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_sm().child(t(cx, "contacts-delete-confirm-text")))
                .child(
                    Button::new("contact-delete-confirm")
                        .danger()
                        .small()
                        .label(t(cx, "contacts-delete"))
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx)))
                        .access_key(t(cx, "contacts-delete"))
                        .available(!self.busy),
                )
                .child(
                    Button::new("contact-delete-cancel")
                        .ghost()
                        .small()
                        .label(t(cx, "add-account-cancel"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_delete = false;
                            cx.notify();
                        }))
                        .access_key(t(cx, "add-account-cancel")),
                )
                .into_any_element()
        } else {
            Button::new("contact-delete")
                .ghost()
                .small()
                .icon(Icon::new(IconName::Trash))
                .label(t(cx, "contacts-delete"))
                .on_click(cx.listener(|this, _, _, cx| this.ask_delete(cx)))
                .access_key(t(cx, "contacts-delete"))
                .into_any_element()
        };
        let display = if name.is_empty() { t(cx, "contacts-no-name").to_string() } else { name };
        let (view, key) = (cx.entity().downgrade(), contact_key(contact));
        let editable = self.may_edit(contact);
        let shared_by = (!contact.owner.is_empty()).then(|| {
            let owner = self
                .book_of(contact)
                .map(|b| b.owner_name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| contact.owner.clone());
            let key = if editable { "contacts-shared-by" } else { "contacts-shared-by-read-only" };
            let text = t_args(cx, key, &[("name", &owner)]);
            div()
                .id("contact-shared-by")
                .role(Role::Status)
                .test_support()
                .aria_label(text.clone())
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        });
        div()
            .id("contact-card")
            .role(Role::Article)
            .test_support()
            .aria_label(SharedString::from(display.clone()))
            .size_full()
            .child(
                div()
                    .size_full()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_6()
                            .px_8()
                            .py_6()
                            .w_full()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_4()
                                    .child(avatar(&display, &contact.id, sized(64.), cx))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_2xl()
                                                    .font_weight(FontWeight::BOLD)
                                                    .truncate()
                                                    .child(display),
                                            )
                                            .children(contact.organization().map(|org| {
                                                div().text_color(theme.muted_foreground).truncate().child(org)
                                            })),
                                    )
                                    .when(editable, |el| {
                                        el.child(
                                            Button::new("contact-edit")
                                                .outline()
                                                .small()
                                                .icon(Icon::new(IconName::Pencil))
                                                .label(t(cx, "contacts-edit"))
                                                .on_click(
                                                    cx.listener(|this, _, window, cx| this.edit_selected(window, cx)),
                                                )
                                                .access_key(t(cx, "contacts-edit")),
                                        )
                                    }),
                            )
                            .children(shared_by)
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_x_8()
                                    .gap_y_6()
                                    .children(section(t(cx, "contacts-emails"), emails))
                                    .children(section(t(cx, "contacts-phones"), phones)),
                            )
                            .children(section(t(cx, "contacts-note"), notes))
                            .children(self.editor.is_none().then(|| self.render_error(cx)).flatten())
                            .when(editable, |el| {
                                el.child(div().pt_4().border_t_1().border_color(theme.border).child(delete))
                            }),
                    )
                    .overflow_y_scrollbar()
                    .id("contact-card-scroll"),
            )
            .context_menu(move |menu, window, cx| menu::contact_menu(menu, &view, &key, window, cx))
            .into_any_element()
    }

    fn render_rows(&self, editor: &Editor, phone: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows = if phone { &editor.phones } else { &editor.emails };
        let kind = if phone { "phone" } else { "email" };
        let label_key_name = if phone { "contacts-phone" } else { "contacts-email" };
        let theme = cx.theme().clone();
        let mut column = div().flex().flex_col().gap_2().child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(t(cx, if phone { "contacts-phones" } else { "contacts-emails" })),
        );
        for (index, row) in rows.iter().enumerate() {
            column = column.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&row.input)
                                .id(SharedString::from(format!("contact-{kind}-{index}")))
                                .aria_label(t(cx, label_key_name))
                                .access_field(t(cx, label_key_name)),
                        ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("contact-{kind}-label-{index}")))
                            .outline()
                            .small()
                            .w(sized(96.))
                            .label(t(cx, label_key(row.label)))
                            .on_click(cx.listener(move |this, _, _, cx| this.cycle_label(phone, index, cx)))
                            .access_key(t(cx, label_key(row.label))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("contact-{kind}-remove-{index}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Close).text_color(theme.muted_foreground))
                            .tooltip(t(cx, "contacts-remove-field"))
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_row(phone, index, cx)))
                            .access_key(t(cx, "contacts-remove-field")),
                    ),
            );
        }
        column
            .child(
                div().child(
                    Button::new(SharedString::from(format!("contact-add-{kind}")))
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Plus))
                        .label(t(cx, if phone { "contacts-add-phone" } else { "contacts-add-email" }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if phone { this.add_phone(window, cx) } else { this.add_email(window, cx) }
                        }))
                        .access_key(t(cx, if phone { "contacts-add-phone" } else { "contacts-add-email" })),
                ),
            )
            .into_any_element()
    }

    fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let title = t(cx, if editor.id.is_some() { "contacts-edit-title" } else { "contacts-new-title" });
        let field = |id: &'static str, key: &str, input: &Entity<InputState>, cx: &App| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, key)))
                .child(Input::new(input).id(id).aria_label(t(cx, key)).access_field(t(cx, key)))
        };
        let theme = cx.theme().clone();
        let form = div()
            .id("contact-editor")
            .role(Role::Form)
            .test_support()
            .aria_label(title.clone())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .px_6()
                    .pt_2()
                    .pb_6()
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(field("contact-given", "contacts-given", &editor.given, cx))
                            .child(field("contact-surname", "contacts-surname", &editor.surname, cx)),
                    )
                    .child(field("contact-organization", "contacts-organization", &editor.organization, cx))
                    .child(self.render_rows(editor, false, cx))
                    .child(self.render_rows(editor, true, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(t(cx, "contacts-note")))
                            .child(
                                div().h(sized(120.)).child(
                                    Textarea::new(&editor.note)
                                        .accessibility_id("contact-note")
                                        .aria_label(t(cx, "contacts-note"))
                                        .h_full(),
                                ),
                            ),
                    )
                    .children(self.render_error(cx))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("contact-save")
                                    .primary()
                                    .label(t(cx, if self.busy { "contacts-saving" } else { "settings-save" }))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
                                    .access_key(t(cx, if self.busy { "contacts-saving" } else { "settings-save" }))
                                    .available(!self.busy),
                            )
                            .child(
                                Button::new("contact-cancel")
                                    .ghost()
                                    .label(t(cx, "add-account-cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx)))
                                    .access_key(t(cx, "add-account-cancel")),
                            ),
                    ),
            );
        // A dialog over the contacts, as for calendar events, closed with
        // its button or Escape.
        crate::modal::backdrop(cx)
            .p_6()
            .child(
                div()
                    .id("contact-editor-dialog")
                    .role(Role::Dialog)
                    .test_support()
                    .aria_label(title.clone())
                    .w(sized(640.))
                    .max_w_full()
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .bg(theme.popover)
                    .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.cancel_edit(cx);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_6()
                            .pt_5()
                            .pb_3()
                            .child(div().text_xl().font_weight(FontWeight::BOLD).child(title))
                            .child(
                                Button::new("contact-editor-close")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Close))
                                    .tooltip(t(cx, "calendar-editor-close"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx)))
                                    .access_key(t(cx, "calendar-editor-close")),
                            ),
                    )
                    .child(form),
            )
            .into_any_element()
    }

    /// The panel in place of the card while contacts are chosen: how many,
    /// and the actions for all of them.
    fn render_selection(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let count = self.checked.len().to_string();
        let title = t_args(cx, "contacts-selection-count", &[("count", &count)]);
        let addresses = self.checked_addresses();
        let deletable = self.checked_contacts().into_iter().filter(|c| self.may_edit(c)).count();
        let all_listed = self.visible(cx).len();
        let has_addresses = !addresses.is_empty();
        let write = Button::new("contacts-selection-write")
            .outline()
            .icon(Icon::new(IconName::SquarePen))
            .label(t(cx, "contacts-selection-write"))
            .disabled(!has_addresses)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ContactsEvent::Compose(addresses.clone()))))
            .access_key(t(cx, "contacts-selection-write"))
            .available(has_addresses);
        let select_all = (self.checked.len() < all_listed).then(|| {
            Button::new("contacts-selection-all")
                .outline()
                .icon(Icon::new(IconName::Check))
                .label(t(cx, "contacts-selection-all"))
                .on_click(cx.listener(|this, _, _, cx| this.select_all(cx)))
                .access_key(t(cx, "contacts-selection-all"))
        });
        let print = Button::new("contacts-selection-print")
            .outline()
            .icon(Icon::new(IconName::Printer))
            .label(t(cx, "print"))
            .on_click(cx.listener(|this, _, _, cx| this.print(cx)))
            .access_key(t(cx, "print"));
        let delete = if self.confirm_delete {
            let count = deletable.to_string();
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap_2()
                .child(div().text_sm().child(t_args(cx, "contacts-selection-delete-confirm", &[("count", &count)])))
                .child(
                    Button::new("contacts-selection-delete-confirm")
                        .danger()
                        .small()
                        .label(t(cx, "contacts-selection-delete"))
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, _, cx| this.delete_checked(cx)))
                        .access_key(t(cx, "contacts-selection-delete"))
                        .available(!self.busy),
                )
                .child(
                    Button::new("contacts-selection-delete-cancel")
                        .ghost()
                        .small()
                        .label(t(cx, "add-account-cancel"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_delete = false;
                            cx.notify();
                        }))
                        .access_key(t(cx, "add-account-cancel")),
                )
                .into_any_element()
        } else {
            Button::new("contacts-selection-delete")
                .outline()
                .icon(Icon::new(IconName::Trash))
                .label(t(cx, if self.busy { "contacts-deleting" } else { "contacts-selection-delete" }))
                .disabled(deletable == 0 || self.busy)
                .on_click(cx.listener(|this, _, _, cx| this.ask_delete(cx)))
                .access_key(t(cx, if self.busy { "contacts-deleting" } else { "contacts-selection-delete" }))
                .available(deletable > 0 && !self.busy)
                .into_any_element()
        };
        let names: Vec<String> =
            self.checked_contacts().into_iter().map(|c| c.display_name()).filter(|n| !n.is_empty()).take(8).collect();
        let more = self.checked.len().saturating_sub(names.len());
        let mut summary = names.join(", ");
        if more > 0 {
            summary =
                t_args(cx, "contacts-selection-more", &[("name", &summary), ("count", &more.to_string())]).to_string();
        }
        div()
            .id("contacts-selection")
            .role(Role::Group)
            .test_support()
            .aria_label(title.clone())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_5()
            .p_8()
            .child(
                div()
                    .size(sized(56.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.secondary)
                    .child(Icon::new(IconName::Users).large().text_color(theme.primary)),
            )
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(title))
            .when(!summary.is_empty(), |el| {
                el.child(
                    div().max_w(sized(520.)).text_sm().text_center().text_color(theme.muted_foreground).child(summary),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .child(write)
                    .child(print)
                    .children(select_all)
                    .child(delete),
            )
            .child(
                Button::new("contacts-selection-clear")
                    .ghost()
                    .small()
                    .label(t(cx, "selection-clear"))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx)))
                    .access_key(t(cx, "selection-clear")),
            )
            .into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.checked.is_empty() {
            return self.render_selection(cx);
        }
        if let Some(contact) = self.selected().cloned() {
            return self.render_card(&contact, cx);
        }
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(theme.muted_foreground)
            .child(Icon::new(IconName::Users).large())
            .child(t(cx, "contacts-pick"))
            .children(self.editor.is_none().then(|| self.render_error(cx)).flatten())
            .into_any_element()
    }
}

impl Render for ContactsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_width = crate::layout::list_width(window, cx);
        let editor = self.editor.as_ref().map(|editor| self.render_editor(editor, cx));
        div()
            .id("contacts")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .child(self.render_list_column(list_width, cx))
            .child(div().flex_1().min_w_0().h_full().child(self.render_detail(cx)))
            .children(editor)
            .children(self.render_delete_question(cx))
    }
}
