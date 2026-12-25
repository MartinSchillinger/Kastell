//! Opening the search over everything, and showing its results where they
//! belong.

use kastell_core::model::Email;

use super::*;
use crate::commands::COMMANDS;
use crate::global_search::{GlobalSearchEvent, GlobalSearchView, Hit, SearchAccount};

/// Where a message shows best if it is in several folders: lower is better.
fn folder_rank(role: Option<MailboxRole>) -> u8 {
    match role {
        Some(MailboxRole::Inbox) => 0,
        None => 1,
        Some(MailboxRole::Trash | MailboxRole::Junk) => 4,
        // Gmail keeps every message there as well.
        Some(MailboxRole::All | MailboxRole::Important | MailboxRole::Flagged) => 3,
        Some(_) => 2,
    }
}

impl MainWindow {
    /// The open search over everything, if any.
    pub fn global_search(&self) -> Option<&Entity<GlobalSearchView>> {
        self.global_search.as_ref().map(|(view, _)| view)
    }

    /// Opens the search over everything. It starts in the selected account,
    /// or in the first one with mail. All inboxes are of no single account,
    /// so there it starts with all of them.
    pub fn open_global_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let other_dialog = self.add_account.is_some()
            || self.folder_dialog.is_some()
            || self.share_folder.is_some()
            || self.file_picker.is_some()
            || self.move_dialog.is_some()
            || self.shortcuts_dialog.is_some()
            || self.leave_question.is_some()
            || self.close_prompt.is_some();
        if self.accounts.is_empty() || other_dialog || self.global_search.is_some() {
            return;
        }
        self.palette = None;
        let accounts: Vec<SearchAccount> = self
            .accounts
            .iter()
            .map(|entry| SearchAccount {
                account: entry.account.clone(),
                name: entry.account.display_name.clone().into(),
                files: self.has_files(entry.account.id),
            })
            .collect();
        let selected = self.selected.as_ref().map(|(id, _)| *id).filter(|id| self.account(*id).is_some());
        let all = self.section == Section::Mail && self.shows_all_inboxes(cx);
        let one = selected.or_else(|| self.first_mail_account()).or_else(|| Some(accounts[0].account.id));
        let scope = one.filter(|_| !all);
        let view = cx.new(|cx| GlobalSearchView::new(accounts, scope, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event: &GlobalSearchEvent, window, cx| {
            this.close_global_search(window, cx);
            if let GlobalSearchEvent::Open(hit) = event {
                this.open_hit(hit, window, cx);
            }
        });
        window.focus(&view.focus_handle(cx), cx);
        self.global_search = Some((view, subscription));
        cx.notify();
    }

    pub fn close_global_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.global_search.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// While something is searched, the shortcuts must not change the message
    /// behind the dialog, or leave for another part of the app. Only closing
    /// and quitting go on to the window.
    pub(super) fn without_commands(dialog: Div) -> Div {
        COMMANDS
            .iter()
            .filter(|command| !matches!(command.id, "close" | "quit"))
            .fold(dialog, |dialog, command| dialog.on_boxed_action(&*command.action(), |_, _, _| {}))
    }

    fn open_hit(&mut self, hit: &Hit, window: &mut Window, cx: &mut Context<Self>) {
        let shown = match hit {
            Hit::Mail { account, email } => self.open_found_mail(*account, email, window, cx),
            Hit::Contact { account, key } => {
                // What is being written in a form must not get lost.
                if self.contacts.as_ref().is_some_and(|(view, _)| view.read(cx).editor().is_some()) {
                    self.show_section(Section::Contacts, cx);
                    toast::notice(t(cx, "everywhere-contact-open"), cx);
                    return;
                }
                self.show_section_of(Section::Contacts, *account, window, cx);
                let view = self.contacts.as_ref().map(|(view, _)| view.clone());
                view.is_some_and(|view| {
                    view.update(cx, |view, cx| view.account().id == *account && view.show_contact(key, window, cx))
                })
            }
            Hit::Event { account, key, date } => {
                if self.calendar.as_ref().is_some_and(|view| view.read(cx).editor().is_some()) {
                    self.show_section(Section::Calendar, cx);
                    toast::notice(t(cx, "everywhere-event-open"), cx);
                    return;
                }
                self.show_calendar(cx);
                let view = self.calendar.clone();
                view.is_some_and(|view| view.update(cx, |view, cx| view.show_event(*account, key, *date, window, cx)))
            }
            Hit::File { account, file } => {
                self.show_section_of(Section::Files, *account, window, cx);
                let view = self.files.clone().filter(|_| self.section == Section::Files);
                view.is_some_and(|view| {
                    view.update(cx, |view, cx| {
                        let shown = view.account().id == *account;
                        if shown {
                            view.show_file(file, window, cx);
                        }
                        shown
                    })
                })
            }
        };
        // It was deleted, or its account removed, since the search.
        if !shown {
            toast::notice(t(cx, "everywhere-gone"), cx);
        }
    }

    /// Back to a section as it was left.
    fn show_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        self.set_settings_page(None, cx);
        self.leave_compose(cx);
        cx.notify();
    }

    /// Shows a section with an account, which becomes the current one.
    fn show_section_of(&mut self, section: Section, account: AccountId, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        if self.current_account().is_some_and(|current| current.id == account) {
            match section {
                Section::Contacts => self.show_contacts(window, cx),
                Section::Files => self.show_files(window, cx),
                Section::Calendar => self.show_calendar(cx),
                Section::Mail => self.show_mail(cx),
            }
        } else {
            self.switch_account(account, window, cx);
        }
    }

    /// Opens a conversation in a folder its message is in.
    fn open_found_mail(
        &mut self,
        account: AccountId,
        email: &Email,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account) else { return false };
        let shown = self.mail_view.as_ref().and_then(|(view, _)| view.read(cx).mailbox_of(account));
        let selected = self.selected.as_ref().filter(|(id, _)| *id == account).map(|(_, mailbox)| mailbox.as_str());
        let open = shown.or(selected);
        let hidden = sidebar_settings(cx).hidden_among(account, &entry.mailboxes);
        let mailbox = entry
            .mailboxes
            .iter()
            .filter(|mailbox| email.is_in(&mailbox.id))
            .min_by_key(|mailbox| {
                (Some(mailbox.id.as_str()) != open, folder_rank(mailbox.role), hidden.contains(&mailbox.id))
            })
            .map(|mailbox| mailbox.id.clone())
            // A folder that is not known yet: the conversation opens anyway.
            .or_else(|| self.default_mailbox(account));
        let Some(mailbox) = mailbox else { return false };
        if shown == Some(mailbox.as_str()) {
            self.show_section(Section::Mail, cx);
        } else {
            self.select_mailbox(account, mailbox, window, cx);
        }
        let Some((view, _)) = &self.mail_view else { return false };
        view.update(cx, |view, cx| view.select_thread(view.key(account, &email.thread_id), cx));
        true
    }
}
