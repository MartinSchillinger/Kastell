//! The context menu of a contact, and the question before it deletes.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{ClickEvent, ClipboardItem, FocusHandle, WeakEntity};
use kastell_core::model::format_addresses;

use super::*;
use crate::commands::ClearSelection;
use crate::text_size::sized;

/// The question whether to delete contacts, asked from the context menu.
pub(super) struct DeleteQuestion {
    /// The keys of the contacts to delete.
    keys: Vec<String>,
    /// The name of a contact on its own.
    name: Option<String>,
    /// The focus of the button that deletes nothing.
    cancel: FocusHandle,
}

/// What a context menu item does to the contacts view.
type MenuAction = Box<dyn Fn(&mut ContactsView, &mut Window, &mut Context<ContactsView>)>;

/// The context menu of a row of the list (right click, or Shift+F10 on a
/// focused row) and of the card.
pub(super) fn contact_menu(
    menu: PopupMenu,
    view: &WeakEntity<ContactsView>,
    key: &str,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let Some(entity) = view.upgrade() else { return menu };
    let this = entity.read(cx);
    let keys = this.menu_targets(key);
    let contacts = this.contacts_of(&keys);
    let deletable = contacts.iter().any(|c| this.may_edit(c));
    let (addresses, phones) = match contacts.as_slice() {
        [] => return menu,
        [contact] => (contact.emails(), contact.phones()),
        _ => Default::default(),
    };
    let one = contacts.len() == 1;
    // One contact: each of its addresses. Several: the first of each.
    let recipients: Vec<Address> = match contacts.as_slice() {
        [contact] => addresses.iter().map(|email| address_of(contact, email)).collect(),
        several => several.iter().filter_map(|c| first_address(c)).collect(),
    };

    let item = |key: &str, icon: IconName, cx: &App| PopupMenuItem::new(t(cx, key)).icon(Icon::new(icon));
    let act = {
        let view = view.clone();
        move |f: MenuAction| {
            let view = view.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| f(this, window, cx)).ok();
            }
        }
    };
    let write =
        |to: Vec<Address>| -> MenuAction { Box::new(move |_, _, cx| cx.emit(ContactsEvent::Compose(to.clone()))) };
    let with_label = |value: &str, label: Label, cx: &App| format!("{value} ({})", t(cx, label_key(label)));

    let mut menu = menu.accessibility_label(t(cx, if one { "contacts-menu" } else { "contacts-menu-several" }));
    if one && recipients.len() > 1 {
        let entries: Vec<_> = addresses
            .iter()
            .zip(&recipients)
            .map(|(email, to)| (with_label(&email.address, email.label, cx), to.clone()))
            .collect();
        let act = act.clone();
        menu = menu.submenu_with_icon(
            Some(Icon::new(IconName::SquarePen)),
            t(cx, "contacts-menu-write"),
            window,
            cx,
            move |submenu, _, _| {
                entries.iter().fold(submenu, |submenu, (label, to)| {
                    submenu.item(PopupMenuItem::new(label.clone()).on_click(act(write(vec![to.clone()]))))
                })
            },
        );
    } else {
        let key = if one { "contacts-menu-write" } else { "contacts-selection-write" };
        menu = menu.item(
            item(key, IconName::SquarePen, cx).disabled(recipients.is_empty()).on_click(act(write(recipients.clone()))),
        );
    }
    menu = menu.separator();
    if one {
        let emails = addresses.iter().map(|e| (with_label(&e.address, e.label, cx), e.address.clone())).collect();
        menu = copy_items(menu, "contacts-menu-copy-email", emails, window, cx);
        let phones = phones.iter().map(|p| (with_label(&p.number, p.label, cx), p.number.clone())).collect();
        menu = copy_items(menu, "contacts-menu-copy-phone", phones, window, cx);
        let edited = key.to_owned();
        menu = menu.separator().item(
            item("contacts-edit", IconName::Pencil, cx)
                .disabled(!deletable)
                .on_click(act(Box::new(move |this, window, cx| this.edit_contact(&edited, window, cx)))),
        );
    } else {
        let text = format_addresses(&recipients);
        menu = menu.item(
            item("contacts-menu-copy-emails", IconName::Copy, cx).disabled(recipients.is_empty()).on_click(copy(text)),
        );
    }
    let printed = keys.clone();
    menu = menu.item(
        item("print", IconName::Printer, cx)
            .on_click(act(Box::new(move |this, _, cx| this.print_contacts(&printed, cx)))),
    );
    menu.separator().item(
        item(if one { "contacts-delete" } else { "contacts-selection-delete" }, IconName::Trash, cx)
            .danger()
            .disabled(!deletable)
            .on_click(act(Box::new(move |this, window, cx| this.ask_delete_of(&keys, window, cx)))),
    )
}

fn copy(text: String) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
}

/// The item that copies an address or number, given as what it shows and
/// what it copies: nothing without any, a submenu to choose with several.
fn copy_items(
    menu: PopupMenu,
    key: &str,
    values: Vec<(String, String)>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let icon = Icon::new(IconName::Copy);
    match values.as_slice() {
        [] => menu,
        [(_, value)] => menu.item(PopupMenuItem::new(t(cx, key)).icon(icon).on_click(copy(value.clone()))),
        _ => menu.submenu_with_icon(Some(icon), t(cx, key), window, cx, move |submenu, _, _| {
            values.iter().fold(submenu, |submenu, (label, value)| {
                submenu.item(PopupMenuItem::new(label.clone()).on_click(copy(value.clone())))
            })
        }),
    }
}

impl ContactsView {
    /// What an action from the context menu of a contact works on: every
    /// chosen contact if it is one of them, else that contact alone.
    pub fn menu_targets(&self, key: &str) -> Vec<String> {
        if self.checked.contains(key) { self.checked.ids().to_vec() } else { vec![key.to_owned()] }
    }

    /// Opens the form for a contact. Those chosen stay chosen.
    pub fn edit_contact(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        // A form that is open already may hold unsaved changes.
        if self.editor.is_some() {
            return;
        }
        let Some(contact) = self.contacts.iter().find(|c| contact_key(c) == key) else { return };
        let draft = ContactDraft::from_contact(contact);
        if self.checked.is_empty() {
            self.selected = Some(key.to_owned());
        }
        self.open_editor(draft, Some(key.to_owned()), window, cx);
    }

    /// Asks in a dialog whether to delete those of the contacts the user may
    /// change.
    pub fn ask_delete_of(&mut self, keys: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let contacts: Vec<&Contact> = self.contacts_of(keys).into_iter().filter(|c| self.may_edit(c)).collect();
        let name = match contacts.as_slice() {
            [] => return,
            [contact] => Some(contact.display_name()).filter(|name| !name.is_empty()),
            _ => None,
        };
        let keys = contacts.into_iter().map(contact_key).collect();
        let cancel = cx.focus_handle();
        window.focus(&cancel, cx);
        self.delete_question = Some(DeleteQuestion { keys, name, cancel });
        self.confirm_delete = false;
        cx.notify();
    }

    /// Closes the question; with `delete`, the contacts are deleted.
    pub fn answer_delete(&mut self, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        if delete && self.busy {
            return;
        }
        let Some(question) = self.delete_question.take() else { return };
        // Shortcuts keep working after the dialog is gone.
        window.focus(&self.focus_handle, cx);
        if delete {
            self.delete_keys(question.keys, cx);
        }
        cx.notify();
    }

    pub(super) fn render_delete_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let question = self.delete_question.as_ref()?;
        let theme = cx.theme().clone();
        let count = question.keys.len();
        let title = t(cx, if count == 1 { "contacts-delete" } else { "contacts-selection-delete" });
        let text = match &question.name {
            Some(name) => t_args(cx, "contacts-delete-question", &[("name", name)]),
            None => t_args(cx, "contacts-selection-delete-confirm", &[("count", &count.to_string())]),
        };
        Some(
            crate::modal::backdrop(cx)
                .child(
                    div()
                        .id("contact-delete-dialog")
                        .role(Role::Dialog)
                        .test_support()
                        .aria_label(title.clone())
                        .w(sized(400.))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .p_6()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .shadow_lg()
                        // Escape, which would otherwise end the choice of contacts.
                        .on_action(
                            cx.listener(|this, _: &ClearSelection, window, cx| this.answer_delete(false, window, cx)),
                        )
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                        .child(div().text_sm().text_color(theme.muted_foreground).child(text))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("contact-delete-dialog-cancel")
                                        .ghost()
                                        .track_focus(&question.cancel)
                                        .label(t(cx, "dialog-cancel"))
                                        .on_click(
                                            cx.listener(|this, _, window, cx| this.answer_delete(false, window, cx)),
                                        ),
                                )
                                .child(
                                    Button::new("contact-delete-dialog-confirm")
                                        .danger()
                                        .label(title)
                                        .disabled(self.busy)
                                        .on_click(
                                            cx.listener(|this, _, window, cx| this.answer_delete(true, window, cx)),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
