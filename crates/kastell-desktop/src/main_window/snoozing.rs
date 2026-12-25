//! Snoozing conversations: the list of them, saving and undoing it, and
//! telling the user when they are back.
//!
//! The core brings them back while Kastell runs, with or without a window
//! (see `kastell_core::service::Kastell::snooze`).

use std::time::Duration;

use jiff::{civil::DateTime, tz::TimeZone};
use kastell_core::service::SnoozeChange;

use super::current_place::CurrentPlace;
use super::sidebar::count_badge;
use super::*;
use crate::format;
use crate::i18n::I18n;
use crate::state::CoreTask;

/// How long snoozing can be undone with one click.
pub const UNDO_SNOOZE: Duration = Duration::from_secs(10);

/// Conversations by their account.
pub(super) type Conversations = Vec<(Account, Vec<String>)>;

/// The notice that conversations were snoozed.
pub(super) struct SnoozedNotice {
    undo: Vec<SnoozeChange>,
    text: SharedString,
    /// Whether nothing was deleted since: the shortcut undoes what was last.
    newest: bool,
    _timer: Task<()>,
}

impl MainWindow {
    /// Saves when conversations come back. The list no longer shows them; if
    /// that cannot be saved, they show again.
    pub(super) fn snooze(&mut self, conversations: Conversations, until: DateTime, cx: &mut Context<Self>) {
        self.put_aside(&conversations, cx);
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move {
            let (mut changes, mut failed) = (Vec::new(), Vec::new());
            for (account, threads) in conversations {
                match core.snooze(&account, &threads, until) {
                    Ok(change) => changes.push((change, account, threads)),
                    Err(error) => failed.push((account.id, error)),
                }
            }
            (changes, failed)
        });
        cx.spawn(async move |this, cx| {
            let (changes, failed) = task.await;
            // The user hears about it even if the window is gone by now.
            cx.update(|cx| failed.iter().for_each(|(_, error)| toast::failed("snooze-failed", error, cx)));
            this.update(cx, |this, cx| {
                let mut undo = Vec::new();
                for (change, account, threads) in changes {
                    undo.push(change);
                    // A list that was loading may have brought them back.
                    this.put_aside(&[(account.clone(), threads)], cx);
                    this.follow_snoozes(account.id, cx);
                    // The server is asked whether these are all messages.
                    this.request_sync(account.id, SyncPart::Mail, cx);
                }
                if !undo.is_empty() {
                    this.show_snoozed_notice(undo, until, cx);
                }
                for (account, _) in failed {
                    this.refresh_mail_of(account, true, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn put_aside(&self, conversations: &[(Account, Vec<String>)], cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.mail_view {
            view.update(cx, |view, cx| {
                for (account, threads) in conversations {
                    view.put_aside(account.id, threads, cx);
                }
            });
        }
    }

    fn show_snoozed_notice(&mut self, undo: Vec<SnoozeChange>, until: DateTime, cx: &mut Context<Self>) {
        let time = format::return_time(until, cx.global::<I18n>(), crate::clock::now(cx), &TimeZone::system());
        let text = t_args(cx, "snoozed-notice", &[("time", &time)]);
        let timer = cx.background_executor().timer(UNDO_SNOOZE);
        let _timer = cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |this, cx| {
                this.snoozed_notice = None;
                cx.notify();
            })
            .ok();
        });
        self.snoozed_notice = Some(SnoozedNotice { undo, text, newest: true, _timer });
        cx.notify();
    }

    /// Something was deleted after the last conversations were snoozed.
    pub(super) fn snoozed_before(&mut self) {
        if let Some(notice) = &mut self.snoozed_notice {
            notice.newest = false;
        }
    }

    /// Whether the shortcut brings back what was snoozed, not what was
    /// deleted.
    pub(super) fn undoes_snooze(&self) -> bool {
        self.snoozed_notice.as_ref().is_some_and(|notice| notice.newest || self.deleted.is_none())
    }

    /// Takes back what the notice says was snoozed.
    pub fn undo_snooze(&mut self, cx: &mut Context<Self>) {
        let Some(notice) = self.snoozed_notice.take() else { return };
        cx.notify();
        for change in notice.undo {
            let account = change.account;
            cx.core_try(
                move |core| async move { core.undo_snooze(&change) },
                "snooze-undo-failed",
                move |this, (), cx| {
                    this.follow_snoozes(account, cx);
                    this.refresh_mail_of(account, true, cx);
                },
            );
        }
    }

    /// Brings snoozed conversations back before their time.
    pub(super) fn return_now(&mut self, conversations: Conversations, cx: &mut Context<Self>) {
        for (account, threads) in conversations {
            let id = account.id;
            cx.core_try(
                move |core| async move { core.return_now(id, &threads) },
                "snooze-undo-failed",
                move |this, (), cx| {
                    this.follow_snoozes(id, cx);
                    toast::success(t(cx, "snooze-returned-now"), cx);
                },
            );
        }
    }

    /// Something in the account was snoozed or came back: the list and the
    /// counts follow.
    fn follow_snoozes(&mut self, account: AccountId, cx: &mut Context<Self>) {
        self.count_snoozed(cx);
        let core = cx.global::<AppState>().core.clone();
        let Some(mailboxes) = toast::stored(core.cached_mailboxes(account), cx) else { return };
        if let Some(entry) = self.accounts.iter_mut().find(|entry| entry.account.id == account) {
            entry.mailboxes.clone_from(&mailboxes);
        }
        tray::set_mailboxes(account, &mailboxes, cx);
        if let Some((view, _)) = &self.mail_view {
            view.update(cx, |view, cx| {
                view.set_mailboxes(account, mailboxes, cx);
                view.follow_snoozes(account, cx);
            });
        }
        cx.notify();
    }

    /// Counts what is snoozed, for the sidebar.
    pub(super) fn count_snoozed(&mut self, cx: &mut Context<Self>) {
        let core = cx.global::<AppState>().core.clone();
        let counts = self.accounts.iter().map(|entry| core.snoozed(entry.account.id).map(|list| list.len()));
        // The last count stays if they cannot be read.
        if let Some(count) = toast::stored(counts.sum(), cx) {
            self.snoozed_count = count;
        }
    }

    /// Conversations of an account came back: the list shows them, and the
    /// user hears about it.
    pub(super) fn on_returned(&mut self, account: AccountId, cx: &mut Context<Self>) {
        self.follow_snoozes(account, cx);
        self.refresh_mail_of(account, false, cx);
        self.announce_returned(cx);
    }

    /// Tells the user what came back since they last heard of it: in the
    /// window if it is in front, else with system notifications.
    pub(super) fn announce_returned(&self, cx: &mut Context<Self>) {
        let returned = cx.global::<AppState>().core.take_returned();
        let returned = toast::stored(returned, cx).unwrap_or_default();
        if cx.active_window() != Some(self.window) {
            notifications::announce_returned(&returned, cx);
        } else if let [only] = returned.as_slice() {
            let subject = notifications::subject(only.latest(), cx);
            toast::info(t_args(cx, "snooze-returned", &[("subject", &subject)]), cx);
        } else if !returned.is_empty() {
            toast::info(t_args(cx, "notify-returned-many", &[("count", &returned.len().to_string())]), cx);
        }
    }

    pub(super) fn render_snoozed_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.snoozed_notice.as_ref()?;
        let undo = Button::new("undo-snooze")
            .label(t(cx, "undo-delete"))
            .on_click(cx.listener(|this, _, _, cx| this.undo_snooze(cx)))
            .access_key(t(cx, "undo-delete"));
        Some(bottom_notice("snoozed-notice", notice.text.clone(), Some(undo), cx))
    }

    /// Whether the mail view shows what is snoozed.
    pub fn shows_snoozed(&self, cx: &App) -> bool {
        self.mail_view.as_ref().is_some_and(|(view, _)| view.read(cx).is_snoozed())
    }

    /// Shows what is snoozed in all accounts, with the time it comes back.
    pub fn open_snoozed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let accounts: Vec<Account> =
            self.accounts.iter().map(|entry| &entry.account).filter(|a| a.has_mail()).cloned().collect();
        self.open_across_accounts(accounts, MailView::snoozed, window, cx);
    }

    /// The entry of the sidebar for what is snoozed, while there is any.
    pub(super) fn render_snoozed_entry(
        &self,
        current: Option<&CurrentPlace>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let selected = current == Some(&CurrentPlace::Snoozed);
        if self.snoozed_count == 0 && !selected {
            return None;
        }
        let count = self.snoozed_count.to_string();
        let label = t_args(cx, "snoozed-count", &[("count", &count)]);
        let badge = (self.snoozed_count > 0).then(|| count_badge("snoozed-count".into(), count, label, selected, cx));
        let row = super::all_inboxes::place("snoozed", IconName::Clock, t(cx, "sidebar-snoozed"), selected, cx);
        let row = row.children(badge).on_click(cx.listener(|this, _, window, cx| this.open_snoozed(window, cx)));
        Some(row.access_number("snoozed").into_any_element())
    }
}
