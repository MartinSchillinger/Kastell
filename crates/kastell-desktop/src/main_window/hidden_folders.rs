//! Folders the user hid. One line below the other folders of an account
//! says how many there are and how much unread mail they hold; opened, it
//! shows them.
//!
//! Hiding is only about the sidebar of this device. Search, moving messages
//! and filter rules know the folders as before.

use super::current_place::CurrentPlace;
use super::sidebar::{folder_rows, unread_badge};
use super::*;

impl MainWindow {
    /// Hides a folder in the sidebar together with its subfolders, or shows
    /// it again. If it is open, it stays open.
    pub fn set_folder_hidden(&mut self, account: AccountId, mailbox: &str, hidden: bool, cx: &mut Context<Self>) {
        update_sidebar_settings(cx, |settings| settings.set_hidden(account, mailbox, hidden));
        // The next folder that is hidden is meant to go out of sight.
        let left = self.accounts.iter().find(|e| e.account.id == account);
        if left.is_none_or(|e| sidebar_settings(cx).hidden_among(account, &e.mailboxes).is_empty()) {
            self.revealed_folders.remove(&account);
        }
        cx.notify();
    }

    /// Shows the hidden folders of an account below the others, or puts them
    /// away again.
    pub fn toggle_hidden_folders(&mut self, account: AccountId, cx: &mut Context<Self>) {
        if !self.revealed_folders.remove(&account) {
            self.revealed_folders.insert(account);
        }
        cx.notify();
    }

    /// The line for the hidden folders of an account, and the folders if it
    /// is open.
    pub(super) fn render_hidden_folders(
        &self,
        entry: &AccountEntry,
        hidden: &[Mailbox],
        current: Option<&CurrentPlace>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if hidden.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let id = entry.account.id;
        let open = self.revealed_folders.contains(&id);
        let selected = current == Some(&CurrentPlace::Hidden(id));
        let rows = folder_rows(id, hidden, true, &sidebar_settings(cx));
        let count = kastell_core::model::mailbox_children(hidden, None).len().to_string();
        let name = t_args(cx, "sidebar-hidden-folders", &[("count", &count)]);
        let text = t_args(cx, "sidebar-hidden-folders-short", &[("count", &count)]);
        // New mail in there must not go unnoticed. Open, each folder says so
        // itself.
        let unread: u64 = if open { 0 } else { hidden.iter().map(|m| m.unread_emails).sum() };
        let label = if unread > 0 {
            format!("{name}, {}", t_args(cx, "sidebar-unread", &[("count", &unread.to_string())])).into()
        } else {
            name
        };
        let color = if selected { theme::current_place_text(&theme) } else { theme.muted_foreground };
        let line = div()
            .id(SharedString::from(format!("hidden-folders-{id}")))
            .pressable(cx)
            .role(Role::Button)
            .test_support()
            .aria_label(label)
            .aria_expanded(open)
            .flex()
            .items_center()
            .gap_2()
            .h(sized(30.))
            .pl(sized(10.))
            .pr_2()
            .rounded(theme.radius)
            .cursor_pointer()
            .text_sm()
            .text_color(color)
            // Only while the open folder is one of them.
            .when(selected, |el| {
                el.aria_selected(true).bg(theme::current_place(&theme)).font_weight(FontWeight::MEDIUM)
            })
            .when(!selected, |el| el.hover(|el| el.bg(theme.secondary)))
            .child(div().flex_none().size(sized(16.)).flex().items_center().justify_center().child(
                Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(color),
            ))
            .child(Icon::new(IconName::EyeOff).small().text_color(color))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .children(unread_badge(format!("hidden-unread-{id}").into(), unread, selected, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_hidden_folders(id, cx)));
        let folders = open.then(|| {
            let rows: Vec<AnyElement> = rows
                .into_iter()
                .map(|(mailbox, spot)| self.render_folder_row(entry, mailbox, Some(spot), current, cx))
                .collect();
            div()
                .id(SharedString::from(format!("hidden-folders-list-{id}")))
                .role(Role::Tree)
                .test_support()
                .aria_label(t_args(cx, "sidebar-hidden-folders-of", &[("account", &entry.account.display_name)]))
                .flex()
                .flex_col()
                .gap_0p5()
                .children(rows)
        });
        Some(div().flex().flex_col().gap_0p5().child(line).children(folders).into_any_element())
    }
}

/// A folder's name with the folders it is in, such as "Projects / Old".
pub(super) fn path_name(mailbox: &Mailbox, all: &[Mailbox], cx: &App) -> SharedString {
    let above = |m: &&Mailbox| m.parent_id.as_deref().and_then(|parent| all.iter().find(|m| m.id == parent));
    // The server's list may go in circles.
    let mut path: Vec<SharedString> =
        std::iter::successors(Some(mailbox), above).take(all.len()).map(|m| folder_name(m, all, cx)).collect();
    path.reverse();
    path.join(" / ").into()
}
