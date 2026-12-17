//! The contacts of one account: a searchable list, the card of the selected
//! contact and a form to create or edit one.
//!
//! The list comes from the local cache at once and is refreshed from the
//! server. Saving and deleting go to the server first; the cache follows.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight, IntoElement, ParentElement,
    Render, Role, SharedString, Styled, Subscription, TestSupportExt, Window, div, prelude::*, px,
};
use kastell_core::account::Account;
use kastell_core::jmap::{Address, Contact, ContactDraft, ContactEmail, ContactPhone, Label};

use crate::a11y::Pressable;
use crate::i18n::{t, t_args};
use crate::main_window::avatar;
use crate::state::AppState;
use crate::theme;

/// Requests for the main window.
#[derive(Debug, Clone)]
pub enum ContactsEvent {
    /// Write a new message to this address.
    Compose(Address),
}

/// One email address or phone number row of the form.
pub struct FieldRow {
    pub input: Entity<InputState>,
    pub label: Label,
}

/// The form for a new or an existing contact.
pub struct Editor {
    /// `None` for a new contact.
    pub id: Option<String>,
    pub given: Entity<InputState>,
    pub surname: Entity<InputState>,
    pub organization: Entity<InputState>,
    pub emails: Vec<FieldRow>,
    pub phones: Vec<FieldRow>,
    pub note: Entity<TextareaState>,
}

impl Editor {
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
        }
    }
}

pub struct ContactsView {
    account: Account,
    contacts: Vec<Contact>,
    selected: Option<String>,
    editor: Option<Editor>,
    loading: bool,
    busy: bool,
    confirm_delete: bool,
    error: Option<SharedString>,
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
        let contacts = cx.global::<AppState>().core.cached_contacts(account.id).unwrap_or_default();
        let placeholder = t(cx, "contacts-search-placeholder");
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut this = Self {
            account,
            loading: contacts.is_empty(),
            selected: contacts.first().map(|c| c.id.clone()),
            contacts,
            editor: None,
            busy: false,
            confirm_delete: false,
            error: None,
            filter,
            _filter_subscription: subscription,
        };
        this.refresh(cx);
        this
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
        self.selected.as_ref().and_then(|id| self.contacts.iter().find(|c| &c.id == id))
    }

    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref()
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
        match core.cached_contacts(self.account.id) {
            Ok(contacts) => {
                self.contacts = contacts;
                if self.selected().is_none() {
                    self.selected = self.contacts.first().map(|c| c.id.clone());
                }
            }
            Err(error) => self.error = Some(t_args(cx, "error-load", &[("details", &error.to_string())])),
        }
        cx.notify();
    }

    /// Fetches what changed on the server.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.sync_contacts(&account).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(_) => this.reload_cached(cx),
                    Err(error) => {
                        this.error = Some(t_args(cx, "error-load", &[("details", &error.to_string())]));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = Some(id.to_owned());
        self.editor = None;
        self.confirm_delete = false;
        self.error = None;
        cx.notify();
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
        self.editor = Some(Editor { id, given, surname, organization, emails, phones, note });
        self.confirm_delete = false;
        self.error = None;
        cx.notify();
    }

    /// Shows the contact with this address, or starts a new one with the
    /// name and address filled in.
    pub fn show_address(&mut self, address: &Address, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |state, cx| state.set_value("", window, cx));
        if let Some(id) = crate::mail_view::contact_for(&self.contacts, &address.email).map(|c| c.id.clone()) {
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
        let (draft, id) = (ContactDraft::from_contact(contact), contact.id.clone());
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
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run(async move { core.save_contact(&account, id.as_deref(), &draft).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(contact) => {
                        this.editor = None;
                        this.selected = Some(contact.id.clone());
                        this.reload_cached(cx);
                    }
                    Err(error) => {
                        this.error = Some(t_args(cx, "contacts-error-save", &[("details", &error.to_string())]));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn ask_delete(&mut self, cx: &mut Context<Self>) {
        self.confirm_delete = true;
        cx.notify();
    }

    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.confirm_delete = false;
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let account = self.account.clone();
        let task = state.run({
            let id = id.clone();
            async move { core.delete_contact(&account, &id).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        let index = this.contacts.iter().position(|c| c.id == id).unwrap_or(0);
                        this.contacts.retain(|c| c.id != id);
                        this.selected =
                            this.contacts.get(index.min(this.contacts.len().saturating_sub(1))).map(|c| c.id.clone());
                    }
                    Err(error) => {
                        this.error = Some(t_args(cx, "contacts-error-delete", &[("details", &error.to_string())]));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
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
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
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
            let id = contact.id.clone();
            let selected = self.selected.as_deref() == Some(contact.id.as_str());
            let name = contact.display_name();
            let name = if name.is_empty() { t(cx, "contacts-no-name").to_string() } else { name };
            let detail = contact
                .emails()
                .into_iter()
                .next()
                .map(|e| e.address)
                .or_else(|| contact.organization())
                .unwrap_or_default();
            list = list.child(
                div()
                    .id(SharedString::from(format!("contact-{}", contact.id)))
                    .pressable(cx)
                    .role(Role::ListItem)
                    .test_support()
                    .aria_label(SharedString::from(name.clone()))
                    .aria_selected(selected)
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2p5()
                    .relative()
                    .border_b_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .when(selected, |el| {
                        el.bg(theme.list_active).child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(theme::SELECTED_STRIPE)
                                .bg(theme.list_active_border),
                        )
                    })
                    .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
                    .child(avatar(&name, &contact.id, theme::AVATAR_SIZE, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::MEDIUM).truncate().child(name))
                            .child(div().text_sm().text_color(theme.muted_foreground).truncate().child(detail)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select(&id, cx))),
            );
        }
        list
    }

    fn render_list_column(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let count = self.contacts.len().to_string();
        div()
            .w(theme::LIST_WIDTH)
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
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child(count),
                            ),
                    )
                    .child(
                        Button::new("contact-new")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::UserPlus))
                            .label(t(cx, "contacts-new"))
                            .on_click(cx.listener(|this, _, window, cx| this.new_contact(window, cx))),
                    ),
            )
            .child(
                div().px_4().pb_3().border_b_1().border_color(theme.border).child(
                    Input::new(&self.filter)
                        .id("contact-search")
                        .aria_label(t(cx, "contacts-search"))
                        .prefix(Icon::new(IconName::Search).small().text_color(theme.muted_foreground)),
                ),
            )
            .child(self.render_list(cx))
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
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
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
                let address =
                    Address { name: Some(name.clone()).filter(|n| n != &email.address), email: email.address.clone() };
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(Icon::new(IconName::Mail).small().text_color(theme.muted_foreground))
                    .child(div().flex_1().min_w_0().truncate().child(email.address.clone()))
                    .child(div().text_xs().text_color(theme.muted_foreground).child(t(cx, label_key(email.label))))
                    .child(
                        Button::new(SharedString::from(format!("contact-write-{i}")))
                            .outline()
                            .small()
                            .icon(Icon::new(IconName::SquarePen))
                            .label(t(cx, "contacts-write"))
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ContactsEvent::Compose(address.clone())))),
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
                    .child(div().text_xs().text_color(theme.muted_foreground).child(t(cx, label_key(phone.label))))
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
                        .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx))),
                )
                .child(
                    Button::new("contact-delete-cancel").ghost().small().label(t(cx, "add-account-cancel")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.confirm_delete = false;
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element()
        } else {
            Button::new("contact-delete")
                .ghost()
                .small()
                .icon(Icon::new(IconName::Trash))
                .label(t(cx, "contacts-delete"))
                .on_click(cx.listener(|this, _, _, cx| this.ask_delete(cx)))
                .into_any_element()
        };
        let display = if name.is_empty() { t(cx, "contacts-no-name").to_string() } else { name.clone() };
        div()
            .id("contact-card")
            .role(Role::Article)
            .test_support()
            .aria_label(SharedString::from(display.clone()))
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .px_8()
                    .py_6()
                    .max_w(px(720.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(avatar(&display, &contact.id, px(64.), cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_2xl().font_weight(FontWeight::BOLD).truncate().child(display))
                                    .children(
                                        contact
                                            .organization()
                                            .map(|org| div().text_color(theme.muted_foreground).truncate().child(org)),
                                    ),
                            )
                            .child(
                                Button::new("contact-edit")
                                    .outline()
                                    .small()
                                    .icon(Icon::new(IconName::Pencil))
                                    .label(t(cx, "contacts-edit"))
                                    .on_click(cx.listener(|this, _, window, cx| this.edit_selected(window, cx))),
                            ),
                    )
                    .children(section(t(cx, "contacts-emails"), emails))
                    .children(section(t(cx, "contacts-phones"), phones))
                    .children(section(t(cx, "contacts-note"), notes))
                    .children(self.render_error(cx))
                    .child(div().pt_4().border_t_1().border_color(theme.border).child(delete)),
            )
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
                                .aria_label(t(cx, label_key_name)),
                        ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("contact-{kind}-label-{index}")))
                            .outline()
                            .small()
                            .w(px(96.))
                            .label(t(cx, label_key(row.label)))
                            .on_click(cx.listener(move |this, _, _, cx| this.cycle_label(phone, index, cx))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("contact-{kind}-remove-{index}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Close).text_color(theme.muted_foreground))
                            .tooltip(t(cx, "contacts-remove-field"))
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_row(phone, index, cx))),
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
                        })),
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
                .child(Input::new(input).id(id).aria_label(t(cx, key)))
        };
        div()
            .id("contact-editor")
            .role(Role::Form)
            .test_support()
            .aria_label(title.clone())
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .px_8()
                    .py_6()
                    .max_w(px(720.))
                    .child(div().text_2xl().font_weight(FontWeight::BOLD).child(title))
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
                                div().h(px(120.)).child(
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
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                            )
                            .child(
                                Button::new("contact-cancel")
                                    .ghost()
                                    .label(t(cx, "add-account-cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx))),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(editor) = &self.editor {
            return self.render_editor(editor, cx);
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
            .children(self.render_error(cx))
            .into_any_element()
    }
}

impl Render for ContactsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("contacts")
            .size_full()
            .flex()
            .child(self.render_list_column(cx))
            .child(div().flex_1().min_w_0().h_full().child(self.render_detail(cx)))
    }
}
