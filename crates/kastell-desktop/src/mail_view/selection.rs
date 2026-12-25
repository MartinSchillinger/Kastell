//! Choosing several conversations and acting on all of them at once.
//!
//! The list shows a checkbox on each row (in place of the avatar while the
//! mouse is over it or while anything is chosen) and one to choose all.
//! What a click chooses is decided in [`crate::list_selection`].
//! While conversations are chosen, a bar over the list offers the actions
//! for all of them. The bar is built from [`BulkAction`], so the same
//! actions can move into a toolbar elsewhere.

use crate::access_keys::AccessKeys;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use gpui_kit::{
    AnyElement, ClickEvent, Context, FontWeight, IntoElement, ParentElement, Rems, Role, SharedString, Styled,
    TestSupportExt, div, prelude::*,
};

use kastell_core::model::keyword;

use super::{ListRow, MailView, MailViewEvent};
use crate::i18n::{t, t_args};
use crate::list_selection::{Row, RowClick, check_area};
use crate::text_size::sized;

/// An action on every chosen conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Read,
    Unread,
    Flag,
    Unflag,
    Pin,
    Unpin,
    Snooze,
    Archive,
    Junk,
    NotJunk,
    Delete,
}

impl BulkAction {
    /// The element id of its button.
    pub fn id(self) -> &'static str {
        match self {
            Self::Read => "bulk-read",
            Self::Unread => "bulk-unread",
            Self::Flag => "bulk-flag",
            Self::Unflag => "bulk-unflag",
            Self::Pin => "bulk-pin",
            Self::Unpin => "bulk-unpin",
            Self::Snooze => "bulk-snooze",
            Self::Archive => "bulk-archive",
            Self::Junk => "bulk-junk",
            Self::NotJunk => "bulk-not-junk",
            Self::Delete => "bulk-delete",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Read => IconName::MailOpen,
            Self::Unread => IconName::Mail,
            Self::Flag => IconName::Star,
            Self::Unflag => IconName::StarFill,
            Self::Pin => IconName::Pin,
            Self::Unpin => IconName::PinOff,
            Self::Snooze => IconName::Clock,
            Self::Archive => IconName::Archive,
            Self::Junk => IconName::ShieldAlert,
            Self::NotJunk => IconName::ShieldCheck,
            Self::Delete => IconName::Trash,
        }
    }

    /// The translation key of its label.
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Read => "selection-read",
            Self::Unread => "action-unread",
            Self::Flag => "action-flag",
            Self::Unflag => "action-unflag",
            Self::Pin => "action-pin",
            Self::Unpin => "action-unpin",
            Self::Snooze => "action-snooze",
            Self::Archive => "action-archive",
            Self::Junk => "action-junk",
            Self::NotJunk => "action-not-junk",
            Self::Delete => "action-delete",
        }
    }
}

/// What a click on a row passes on: the keys of its conversation and of its
/// message.
#[derive(Clone)]
pub(super) struct RowKeys {
    pub thread: String,
    pub email: String,
}

impl MailView {
    /// The actions that fit the chosen conversations, in the order shown:
    /// read or unread and star or no star depending on what is chosen.
    pub fn bulk_actions(&self) -> Vec<BulkAction> {
        let rows = self.list_rows();
        let chosen = rows.iter().filter(|row| self.checked.contains(&self.thread_key(row))).map(|row| row.entry);
        let (mut any_unread, mut all_flagged, mut any) = (false, true, false);
        for entry in chosen {
            any = true;
            any_unread |= entry.email.is_unread();
            all_flagged &= entry.email.is_flagged();
        }
        let mut actions = vec![
            if any_unread { BulkAction::Read } else { BulkAction::Unread },
            if any && all_flagged { BulkAction::Unflag } else { BulkAction::Flag },
        ];
        if self.searching.is_none() && !self.snoozed {
            let all_pinned = self.checked.ids().iter().all(|id| self.is_pinned(id));
            actions.push(if all_pinned { BulkAction::Unpin } else { BulkAction::Pin });
        }
        if self.can_snooze(self.checked.ids()) {
            actions.push(BulkAction::Snooze);
        }
        if self.can_archive(self.checked.ids()) {
            actions.push(BulkAction::Archive);
        }
        actions.push(if self.in_junk() { BulkAction::NotJunk } else { BulkAction::Junk });
        actions.push(BulkAction::Delete);
        actions
    }

    /// Runs an action on every chosen conversation.
    pub fn run_bulk_action(&mut self, action: BulkAction, cx: &mut Context<Self>) {
        let ids = self.checked.ids().to_vec();
        if ids.is_empty() {
            return;
        }
        match action {
            BulkAction::Read => self.set_threads_keyword(ids, keyword::SEEN, true, cx),
            BulkAction::Unread => self.set_threads_keyword(ids, keyword::SEEN, false, cx),
            BulkAction::Flag => self.set_threads_keyword(ids, keyword::FLAGGED, true, cx),
            BulkAction::Unflag => self.set_threads_keyword(ids, keyword::FLAGGED, false, cx),
            BulkAction::Pin => self.set_threads_keyword(ids, keyword::PINNED, true, cx),
            BulkAction::Unpin => self.set_threads_keyword(ids, keyword::PINNED, false, cx),
            BulkAction::Snooze => cx.emit(MailViewEvent::Snooze(ids)),
            BulkAction::Archive => self.archive_threads(&ids, cx),
            BulkAction::Junk => self.mark_junk(ids, true, cx),
            BulkAction::NotJunk => self.mark_junk(ids, false, cx),
            BulkAction::Delete => self.delete_threads(ids, cx),
        }
    }

    /// What a shortcut acts on: the chosen conversations, else the open one.
    pub fn command_targets(&self) -> Vec<String> {
        if !self.checked.is_empty() {
            self.checked.ids().to_vec()
        } else {
            self.thread.iter().map(|t| t.key.clone()).collect()
        }
    }

    /// Reports the targets of a shortcut as spam, or in the junk folder as
    /// no spam.
    pub fn toggle_junk(&mut self, cx: &mut Context<Self>) {
        if self.checked.is_empty() {
            self.toggle_open_thread_junk(cx);
        } else {
            let junk = self.bulk_actions().contains(&BulkAction::Junk);
            self.run_bulk_action(if junk { BulkAction::Junk } else { BulkAction::NotJunk }, cx);
        }
    }

    /// The rows of the list. A row is a conversation, or a message when the
    /// list shows every message on its own.
    fn listed_rows(&self) -> Vec<Row> {
        let row = |row: &ListRow| Row { key: self.row_key(row), id: self.thread_key(row) };
        self.list_rows().iter().map(row).collect()
    }

    /// The row of the conversation being read (or loaded).
    fn open_row(&self, rows: &[Row]) -> Option<String> {
        let thread = self.opening.as_ref().or(self.thread.as_ref().map(|t| &t.key))?;
        let email = self.selected_email.as_ref().filter(|_| self.single_messages());
        let mut of_thread = rows.iter().filter(|row| row.id == *thread);
        let first = of_thread.clone().next()?;
        Some(of_thread.find(|row| Some(&row.key) == email).unwrap_or(first).key.clone())
    }

    /// A click on a row: opens the conversation, or chooses it, as
    /// [`ListSelection::click`](crate::list_selection::ListSelection::click)
    /// says. The row is named by the keys of its conversation and message.
    pub fn click_row(&mut self, thread: String, email: String, click: RowClick, cx: &mut Context<Self>) {
        let rows = self.listed_rows();
        let key = if self.single_messages() { &email } else { &thread };
        let row = Row { key: key.clone(), id: thread.clone() };
        let open = self.open_row(&rows);
        if self.checked.click(&row, click, &rows, open.as_deref()) {
            self.selected_email = Some(email);
            self.select_thread(thread, cx);
        } else {
            cx.notify();
        }
    }

    /// Chooses every conversation the list has loaded.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.checked.select_all(&self.listed_rows());
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.checked.clear();
        cx.notify();
    }

    /// The checkbox over the list: chooses all, or none once all are chosen.
    pub fn toggle_select_all(&mut self, cx: &mut Context<Self>) {
        if self.all_checked() { self.clear_selection(cx) } else { self.select_all(cx) }
    }

    fn all_checked(&self) -> bool {
        let rows = self.list_rows();
        !rows.is_empty() && rows.iter().all(|row| self.checked.contains(&self.thread_key(row)))
    }

    /// The checkbox of a row, shown in place of the avatar (or in front of
    /// the row when the list is compact).
    pub(super) fn render_row_check(&self, row: &RowKeys, row_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let RowKeys { thread, email } = row.clone();
        let label = t(cx, "selection-choose");
        Checkbox::new(SharedString::from(format!("check-{row_id}")))
            .checked(self.checked.contains(&thread))
            .accessibility_label(label)
            .on_click(move |_, window, cx| {
                // The row itself must not open the conversation.
                cx.stop_propagation();
                let click = RowClick::checkbox(window.modifiers(), cx);
                view.update(cx, |view, cx| view.click_row(thread.clone(), email.clone(), click, cx)).ok();
            })
            .into_any_element()
    }

    /// The left end of a row, up to its text: a click there counts as one
    /// on the checkbox, so that a near miss does not open the conversation.
    /// Only for the mouse; the checkbox is the control.
    pub(super) fn render_check_area(
        &self,
        row: &RowKeys,
        row_id: &str,
        width: Rems,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let RowKeys { thread, email } = row.clone();
        check_area(row_id, width)
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                let click = RowClick::checkbox(event.modifiers(), cx);
                this.click_row(thread.clone(), email.clone(), click, cx);
            }))
            .into_any_element()
    }

    /// The checkbox that chooses every conversation of the list.
    pub(super) fn render_select_all(&self, cx: &mut Context<Self>) -> AnyElement {
        let all = self.all_checked();
        let some = !all && !self.checked.is_empty();
        let view = cx.entity().downgrade();
        let label = t(cx, "selection-all");
        Checkbox::new("select-all")
            .checked(all)
            .indeterminate(some)
            .accessibility_label(label.clone())
            .tooltip(label.clone())
            .on_click(move |_, _, cx| {
                view.update(cx, |view, cx| view.toggle_select_all(cx)).ok();
            })
            .access_key(label)
            .minor()
            .into_any_element()
    }

    /// The bar over the list while conversations are chosen: how many, the
    /// actions for all of them, and a way out.
    pub(super) fn render_selection_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let count = self.checked.len().to_string();
        let title = t_args(cx, "selection-count", &[("count", &count)]);
        let mut actions = div()
            .id("selection-actions")
            .role(Role::Toolbar)
            .test_support()
            .aria_label(t(cx, "selection-actions"))
            .flex()
            .items_center()
            .gap_0p5();
        for action in self.bulk_actions() {
            let key = if action == BulkAction::Snooze { self.snooze_label() } else { action.label_key() };
            let label = t(cx, key);
            actions = actions.child(
                Button::new(action.id())
                    .ghost()
                    .small()
                    .icon(Icon::new(action.icon()))
                    .accessibility_label(label.clone())
                    .tooltip(label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.run_bulk_action(action, cx)))
                    .access_key(label),
            );
        }
        let clear = t(cx, "selection-clear");
        div()
            .id("selection-bar")
            .role(Role::Group)
            .test_support()
            .aria_label(title.clone())
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_1p5()
            .min_h(sized(41.))
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.list_active)
            .child(self.render_select_all(cx))
            .child(div().flex_1().min_w_0().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(title))
            .child(actions)
            .child(
                Button::new("selection-bar-clear")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Close))
                    .accessibility_label(clear.clone())
                    .tooltip(clear.clone())
                    .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx)))
                    .access_key(clear),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_its_own_button() {
        let all = [
            BulkAction::Read,
            BulkAction::Unread,
            BulkAction::Flag,
            BulkAction::Unflag,
            BulkAction::Pin,
            BulkAction::Unpin,
            BulkAction::Snooze,
            BulkAction::Archive,
            BulkAction::Junk,
            BulkAction::NotJunk,
            BulkAction::Delete,
        ];
        let mut ids: Vec<_> = all.iter().map(|a| a.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len());
    }
}
