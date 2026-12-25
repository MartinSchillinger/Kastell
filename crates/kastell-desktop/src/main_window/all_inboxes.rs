//! "All inboxes" at the top of the sidebar: the mail of all accounts in one
//! list.

use super::current_place::CurrentPlace;
use super::sidebar::unread_badge;
use super::*;
use crate::sidebar_settings::{sidebar_settings, update_sidebar_settings};

impl MainWindow {
    /// The accounts whose inboxes stand in one list. Folders someone else
    /// shares are not the user's own mail and stay out of it.
    fn inbox_accounts(&self) -> impl Iterator<Item = &AccountEntry> {
        self.accounts.iter().filter(|entry| entry.account.has_mail() && !entry.account.is_shared())
    }

    /// Whether there are several inboxes to put in one list.
    pub fn has_all_inboxes(&self) -> bool {
        self.inbox_accounts().nth(1).is_some()
    }

    /// Whether the mail view shows the inboxes of all accounts.
    pub fn shows_all_inboxes(&self, cx: &App) -> bool {
        self.mail_view.as_ref().is_some_and(|(view, _)| view.read(cx).is_unified())
    }

    /// The user opened all inboxes, or a folder. Kastell starts with it.
    pub(super) fn prefer_all_inboxes(&self, all: bool, cx: &mut Context<Self>) {
        if sidebar_settings(cx).all_inboxes != all {
            update_sidebar_settings(cx, |settings| settings.all_inboxes = all);
        }
    }

    /// Shows the inboxes of all accounts in one list.
    pub fn open_all_inboxes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_all_inboxes() {
            return;
        }
        let accounts: Vec<Account> = self.inbox_accounts().map(|entry| entry.account.clone()).collect();
        // Contacts, calendar and new messages stay with the account they
        // were with. None of its folders is open.
        let current = self.selected.as_ref().map(|(id, _)| *id).filter(|id| self.account(*id).is_some());
        let current = current.or_else(|| accounts.first().map(|account| account.id));
        self.selected = current.map(|id| (id, String::new()));
        self.opened_by_favorite = false;
        self.prefer_all_inboxes(true, cx);
        let view = cx.new(|cx| MailView::unified(accounts, window, cx));
        self.show_mail_view(view, window, cx);
    }

    /// Accounts came or went. Their inboxes are put together again when the
    /// mail is shown.
    pub(super) fn follow_inboxes(&mut self, cx: &mut Context<Self>) {
        let Some((view, _)) = self.mail_view.as_ref().filter(|(view, _)| view.read(cx).is_unified()) else { return };
        let shown: BTreeSet<AccountId> = view.read(cx).accounts().map(|account| account.id).collect();
        let now: BTreeSet<AccountId> = self.inbox_accounts().map(|entry| entry.account.id).collect();
        if shown != now {
            self.mail_view = None;
            cx.notify();
        }
    }

    pub(super) fn render_all_inboxes(
        &self,
        current: Option<&CurrentPlace>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.has_all_inboxes() {
            return None;
        }
        let theme = cx.theme().clone();
        let name = t(cx, "sidebar-all-inboxes");
        let selected = current == Some(&CurrentPlace::AllInboxes);
        let color = if selected { theme::current_place_text(&theme) } else { theme.muted_foreground };
        let unread = self
            .inbox_accounts()
            .filter_map(|entry| entry.mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox)))
            .map(|inbox| inbox.unread_emails)
            .sum();
        Some(
            div()
                .id("all-inboxes")
                .pressable(cx)
                .role(Role::Button)
                .test_support()
                .aria_label(name.clone())
                .aria_selected(selected)
                .flex()
                .items_center()
                .gap_2()
                .flex_none()
                .h(sized(34.))
                .pl(sized(12.))
                .pr_2()
                .rounded(theme.radius)
                .cursor_pointer()
                .when(selected, |el| {
                    el.bg(theme::current_place(&theme)).text_color(color).font_weight(FontWeight::MEDIUM)
                })
                .when(!selected, |el| el.hover(|el| el.bg(theme.secondary)))
                .child(Icon::new(IconName::Inbox).small().text_color(color))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .children(unread_badge("all-inboxes-unread".into(), unread, selected, cx))
                .on_click(cx.listener(|this, _, window, cx| this.open_all_inboxes(window, cx)))
                .into_any_element(),
        )
    }
}
