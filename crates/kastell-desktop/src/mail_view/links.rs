//! The context menu of the links in a message.

use std::sync::Arc;

use gpui_kit::{
    ClickEvent, ClipboardItem, InteractiveElement, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, WeakEntity,
};
use kastell_core::html::{phone_number, safe_link};
use kastell_core::mailto::MailtoLink;
use kastell_core::richtext::link_text;

use super::*;
use crate::message_body::LinkEvents;
use crate::{clipboard, incoming};

/// The link under the pointer in the body of a message.
///
/// The text view tells of the pointer only for links in text, and of clicks
/// only while nothing is selected, but also for linked images. Each fills
/// the gap of the other.
#[derive(Default)]
pub(super) struct PointedLink {
    hovered: Option<SharedString>,
    clicked: Option<SharedString>,
}

/// A link the menu has actions for.
pub(super) struct MenuLink {
    /// The address as [`safe_link`] reads it.
    url: String,
    /// What the link says in the message, or the address.
    text: String,
}

/// Notes which link of a message the pointer is on.
pub(super) fn link_events(cx: &Context<MailView>) -> LinkEvents {
    let (hovering, clicking) = (cx.entity().downgrade(), cx.entity().downgrade());
    LinkEvents {
        on_right_click: Arc::new(move |link, cx| {
            clicking.update(cx, |this, _| this.pointed_link.clicked = Some(link.clone())).ok();
        }),
        on_hover: Arc::new(move |link, cx| {
            hovering.update(cx, |this, _| this.pointed_link.hovered = link.cloned()).ok();
        }),
    }
}

/// The body of a message whose links have a menu of their own.
pub(super) fn with_link_menu(body: AnyElement, cx: &mut Context<MailView>) -> AnyElement {
    div()
        .child(body)
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                this.pointed_link.clicked = None;
                // The menu opens on the press, but links hear of a click on
                // the release only. This one comes before the menu is built.
                let release = MouseUpEvent {
                    button: event.button,
                    position: event.position,
                    modifiers: event.modifiers,
                    click_count: event.click_count,
                };
                window.defer(cx, move |window, cx| {
                    window.dispatch_event(PlatformInput::MouseUp(release), cx);
                });
            }),
        )
        .into_any_element()
}

impl MailView {
    /// The link a menu that opens now in a message is for.
    pub(super) fn link_for_menu(&self, message: usize, window: &Window) -> Option<MenuLink> {
        // Opened with the keyboard, the menu is for the message, wherever
        // the pointer happens to be.
        if window.last_input_was_keyboard() {
            return None;
        }
        let link = self.pointed_link.clicked.as_ref().or(self.pointed_link.hovered.as_ref())?;
        let url = safe_link(link)?.to_string();
        let text = self
            .shown_at(message)
            .and_then(|email| email.html())
            .and_then(|html| link_text(&html, link))
            .unwrap_or_else(|| url.clone());
        Some(MenuLink { url, text })
    }
}

/// The context menu of a link. `selected` is the selected text.
pub(super) fn link_menu(
    menu: PopupMenu,
    view: &WeakEntity<MailView>,
    link: MenuLink,
    selected: String,
    cx: &App,
) -> PopupMenu {
    let item = |key: &str, icon: IconName| PopupMenuItem::new(t(cx, key)).icon(Icon::new(icon));
    let copy = |key: &str, text: String| {
        item(key, IconName::Copy).disabled(text.is_empty()).on_click(move |_: &ClickEvent, _: &mut Window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        })
    };
    let open = |key: &str, icon: IconName, url: String| {
        item(key, icon).on_click(move |_: &ClickEvent, _: &mut Window, cx| incoming::open_link(&url, cx))
    };
    let MenuLink { url, text } = link;
    let menu = menu.accessibility_label(t(cx, "link-menu"));
    let menu = if let Some(mail) = MailtoLink::parse(&url) {
        let addresses = mail.to.iter().map(|a| a.email.as_str()).collect::<Vec<_>>().join(", ");
        let view = view.clone();
        menu.item(item("link-write", IconName::SquarePen).on_click(move |_: &ClickEvent, _: &mut Window, cx| {
            view.update(cx, |this, cx| this.compose(ComposeMode::Mailto(mail.clone()), cx)).ok();
        }))
        .item(copy("link-copy-email", addresses))
    } else if let Some(number) = phone_number(&url) {
        menu.item(open("link-call", IconName::Phone, url)).item(copy("link-copy-phone", number))
    } else {
        let address = url.clone();
        menu.item(open("link-open", IconName::Globe, url.clone()))
            .separator()
            .item(item("link-copy", IconName::Link).on_click(move |_: &ClickEvent, _: &mut Window, cx| {
                clipboard::copy_link(&url, &text, cx);
            }))
            .item(copy("link-copy-address", address))
    };
    if selected.is_empty() { menu } else { menu.separator().item(copy("menu-copy", selected)) }
}
