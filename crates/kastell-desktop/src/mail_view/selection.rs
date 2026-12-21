//! Choosing several conversations and acting on all of them at once.
//!
//! The list shows a checkbox on each row (in place of the avatar while the
//! mouse is over it or while anything is chosen) and one to choose all.
//! While conversations are chosen, a bar over the list offers the actions
//! for all of them. The bar is built from [`BulkAction`], so the same
//! actions can move into a toolbar elsewhere.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, Role, SharedString, Styled, TestSupportExt, div,
    prelude::*, px,
};

use kastell_core::model::keyword;

use super::MailView;
use crate::i18n::{t, t_args};

/// An action on every chosen conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Read,
    Unread,
    Flag,
    Unflag,
    Pin,
    Unpin,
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
            Self::Archive => "action-archive",
            Self::Junk => "action-junk",
            Self::NotJunk => "action-not-junk",
            Self::Delete => "action-delete",
        }
    }
}

impl MailView {
    /// The actions that fit the chosen conversations, in the order shown:
    /// read or unread and star or no star depending on what is chosen.
    pub fn bulk_actions(&self) -> Vec<BulkAction> {
        let rows = self.rows();
        let chosen = rows.iter().map(|(e, _)| e).filter(|e| self.checked.contains(&e.email.thread_id));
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
        if self.searching.is_none() {
            let all_pinned = self.checked.iter().all(|id| self.is_pinned(id));
            actions.push(if all_pinned { BulkAction::Unpin } else { BulkAction::Pin });
        }
        if self.quick_archive().is_some() {
            actions.push(BulkAction::Archive);
        }
        let in_junk = self.searching.is_none() && self.is_junk(&self.mailbox_id);
        actions.push(if in_junk { BulkAction::NotJunk } else { BulkAction::Junk });
        actions.push(BulkAction::Delete);
        actions
    }

    /// Runs an action on every chosen conversation.
    pub fn run_bulk_action(&mut self, action: BulkAction, cx: &mut Context<Self>) {
        let ids = self.checked.clone();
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
            BulkAction::Archive => {
                if let Some(archive) = self.quick_archive() {
                    self.move_threads(ids, archive, cx);
                }
            }
            BulkAction::Junk => self.mark_junk(ids, true, cx),
            BulkAction::NotJunk => self.mark_junk(ids, false, cx),
            BulkAction::Delete => self.delete_threads(ids, cx),
        }
    }

    /// What a shortcut acts on: the chosen conversations, else the open one.
    pub fn command_targets(&self) -> Vec<String> {
        if !self.checked.is_empty() {
            self.checked.clone()
        } else {
            self.thread.iter().map(|t| t.thread_id.clone()).collect()
        }
    }

    /// The conversations of the list, each once, in list order.
    fn listed_threads(&self) -> Vec<String> {
        let rows = self.rows();
        let mut ids: Vec<String> = Vec::with_capacity(rows.len());
        for (entry, _) in rows {
            if !ids.contains(&entry.email.thread_id) {
                ids.push(entry.email.thread_id.clone());
            }
        }
        ids
    }

    /// Chooses every conversation the list has loaded.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.checked = self.listed_threads();
        self.anchor = self.checked.last().cloned();
        cx.notify();
    }

    /// The checkbox over the list: chooses all, or none once all are chosen.
    pub fn toggle_select_all(&mut self, cx: &mut Context<Self>) {
        if self.all_checked() { self.clear_selection(cx) } else { self.select_all(cx) }
    }

    fn all_checked(&self) -> bool {
        let rows = self.rows();
        !rows.is_empty() && rows.iter().all(|(e, _)| self.checked.contains(&e.email.thread_id))
    }

    /// The checkbox of a row: adds the conversation to the choice or takes
    /// it out, without opening it and without adding the open one.
    pub fn check_row(&mut self, thread_id: String, cx: &mut Context<Self>) {
        if let Some(position) = self.checked.iter().position(|id| *id == thread_id) {
            self.checked.remove(position);
        } else {
            self.checked.push(thread_id.clone());
        }
        self.anchor = Some(thread_id);
        cx.notify();
    }

    /// The checkbox of a row, shown in place of the avatar (or in front of
    /// the row when the list is compact).
    pub(super) fn render_row_check(&self, thread_id: &str, row_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let checked = self.checked.iter().any(|id| id == thread_id);
        let view = cx.entity().downgrade();
        let thread_id = thread_id.to_owned();
        let label = t(cx, "selection-choose");
        Checkbox::new(SharedString::from(format!("check-{row_id}")))
            .checked(checked)
            .accessibility_label(label)
            .on_click(move |_, _, cx| {
                // The row itself must not open the conversation.
                cx.stop_propagation();
                view.update(cx, |view, cx| view.check_row(thread_id.clone(), cx)).ok();
            })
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
            .tooltip(label)
            .on_click(move |_, _, cx| {
                view.update(cx, |view, cx| view.toggle_select_all(cx)).ok();
            })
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
            let label = t(cx, action.label_key());
            actions = actions.child(
                Button::new(action.id())
                    .ghost()
                    .small()
                    .icon(Icon::new(action.icon()))
                    .accessibility_label(label.clone())
                    .tooltip(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.run_bulk_action(action, cx))),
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
            .min_h(px(41.))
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
                    .tooltip(clear)
                    .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx))),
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
