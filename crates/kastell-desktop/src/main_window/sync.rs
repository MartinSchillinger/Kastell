//! Following the sync engine: folders, new mail, calendars and contacts
//! as the servers report them, and the storage checks.

use std::sync::Arc;

use kastell_core::Error;

use super::*;

/// The error of a sync round that does not go away by itself, because the
/// user has to sign in again.
pub(crate) fn sign_in_problem(errors: &[(SyncPart, Arc<Error>)]) -> Option<&Error> {
    let problem = errors.iter().find(|(part, error)| match part {
        SyncPart::Mail => matches!(**error, Error::Unauthorized | Error::SecondFactorRequired),
        SyncPart::Calendars | SyncPart::Contacts => matches!(**error, Error::DavUnauthorized),
    });
    problem.map(|(_, error)| &**error)
}

/// What is wrong with an account, and what to do about it.
pub(crate) fn account_problem(account: &Account, error: &Error, cx: &App) -> SharedString {
    let details = toast::error_text(error, cx);
    t_args(cx, "error-account", &[("account", &account.email.to_string()), ("details", &details)])
}

impl MainWindow {
    /// Keeps an account in sync from now on: the engine catches up first,
    /// then follows push or polls.
    pub(super) fn watch(&self, account: &Account, cx: &mut Context<Self>) {
        cx.global::<AppState>().sync.start(account);
    }

    /// Asks the sync engine for one part of an account, after Kastell
    /// changed something there.
    pub(super) fn request_sync(&self, id: AccountId, part: SyncPart, cx: &mut Context<Self>) {
        cx.global::<AppState>().sync.request(id, part);
    }

    /// What the sync engine found: new folders and counts, new mail to
    /// announce, calendars and contacts to show again, errors to explain.
    pub(super) fn on_sync_event(&mut self, event: SyncEvent, cx: &mut Context<Self>) {
        if let SyncEvent::Undelivered { .. } = event {
            crate::undelivered::show(cx);
            return;
        }
        let id = event.account();
        let Some(account) = self.accounts.iter().find(|e| e.account.id == id).map(|e| e.account.clone()) else {
            return;
        };
        match event {
            SyncEvent::Started { .. } | SyncEvent::Undelivered { .. } => {}
            SyncEvent::Mail { mailboxes, created, announce, changed, reset: _, shared_changed, .. } => {
                if shared_changed {
                    self.load_cached(cx);
                    let children: Vec<Account> = self
                        .accounts
                        .iter()
                        .filter(|e| e.account.shared.as_ref().is_some_and(|s| s.parent == id))
                        .map(|e| e.account.clone())
                        .collect();
                    for child in &children {
                        self.watch(child, cx);
                    }
                }
                // An answer or another program may have ended a snooze.
                self.count_snoozed(cx);
                tray::set_mailboxes(id, &mailboxes, cx);
                if let Some(entry) = self.accounts.iter_mut().find(|e| e.account.id == id) {
                    entry.mailboxes = mailboxes.clone();
                }
                if announce {
                    self.announce(&account, &created, cx);
                }
                if let Some((view, _)) = &self.mail_view {
                    view.update(cx, |view, cx| {
                        view.set_mailboxes(id, mailboxes, cx);
                        // A round without changes leaves the list alone, so
                        // that it does not undo pages scrolled in meanwhile.
                        if changed || view.failed_accounts().contains(&id) {
                            view.refresh_account(id, cx);
                        }
                    });
                }
                if let Some(view) = self.files.as_ref().filter(|view| view.read(cx).account().id == id) {
                    view.update(cx, |view, cx| view.sync(cx));
                }
                self.check_storage(account, cx);
                self.refresh_kept_drafts(cx);
            }
            SyncEvent::Returned { .. } => self.on_returned(id, cx),
            SyncEvent::Calendars { changed, .. } => {
                if changed && let Some(view) = self.calendar.as_ref().filter(|view| view.read(cx).has_account(id)) {
                    view.update(cx, |view, cx| view.reload_account(id, cx));
                }
            }
            SyncEvent::Contacts { changed, .. } => {
                if changed
                    && let Some((view, _)) = self.contacts.as_ref().filter(|(view, _)| view.read(cx).account().id == id)
                {
                    view.update(cx, |view, cx| view.reload_cached(cx));
                }
            }
            SyncEvent::Finished { errors, .. } => {
                let mail = errors.iter().find(|(part, _)| *part == SyncPart::Mail);
                if let Some(((_, error), (view, _))) = mail.zip(self.mail_view.as_ref()) {
                    view.update(cx, |view, cx| view.sync_failed(id, error, cx));
                }
                if let Some(error) = sign_in_problem(&errors) {
                    toast::error(account_problem(&account, error, cx), cx);
                }
            }
        }
        // The "Sync now" button turns while a round runs.
        if let Some((view, _)) = self.mail_view.as_ref().filter(|(view, _)| view.read(cx).shows(id)) {
            view.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    /// Shows system notifications for new unread mail in the inbox, unless
    /// Kastell is in front.
    pub(super) fn announce(&self, account: &Account, created: &[kastell_core::model::Email], cx: &mut Context<Self>) {
        if created.is_empty() || cx.active_window() == Some(self.window) {
            return;
        }
        let Some(entry) = self.accounts.iter().find(|e| e.account.id == account.id) else { return };
        notifications::announce(account, &entry.mailboxes, created, cx);
    }

    /// Syncs every account now, or only one, as the user asked ("Sync
    /// now", F5): new mail is announced like after a push.
    pub fn sync_now(&mut self, account: Option<AccountId>, cx: &mut Context<Self>) {
        let sync = cx.global::<AppState>().sync.clone();
        match account {
            Some(id) => sync.sync_now(id),
            None => {
                for entry in &self.accounts {
                    sync.start(&entry.account);
                }
                sync.sync_all_now();
                if let Some((view, _)) = &self.mail_view {
                    view.update(cx, |view, cx| view.retry(cx));
                }
            }
        }
        cx.notify();
    }

    /// Where the sync of an account stands, for the button and its tooltip.
    pub fn sync_status(&self, account: AccountId, cx: &App) -> kastell_core::sync::SyncStatus {
        cx.global::<AppState>().sync.status(account)
    }

    /// Syncs every account now. Kept for tests and the tray.
    pub fn sync_all(&mut self, cx: &mut Context<Self>) {
        self.sync_now(None, cx);
    }

    /// Every half hour at most: how full the account is, with a warning
    /// once a day from 90 % on, and whether the server stopped encrypting
    /// stored mail although Kastell had turned that on.
    pub(super) fn check_storage(&mut self, account: Account, cx: &mut Context<Self>) {
        if account.is_shared() {
            return;
        }
        let check = self.storage.entry(account.id).or_default();
        if check.checked.is_some_and(|at| at.elapsed() < STORAGE_CHECK_EVERY) {
            return;
        }
        check.checked = Some(std::time::Instant::now());
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run({
            let account = account.clone();
            async move {
                let quotas = core.quotas(&account).await;
                let encryption = if account.features().account_security {
                    core.storage_encryption(&account).await.ok()
                } else {
                    None
                };
                let files = core.has_files(&account).await;
                (quotas, encryption, files)
            }
        });
        cx.spawn(async move |this, cx| {
            let (quotas, encryption, files) = task.await;
            this.update(cx, |this, cx| {
                // While the server does not answer, what was known stays.
                let files = files.unwrap_or_else(|error| {
                    tracing::debug!(%error, "could not ask whether the account has files");
                    this.file_accounts.contains(&account.id)
                });
                if files {
                    this.file_accounts.insert(account.id);
                } else {
                    this.file_accounts.remove(&account.id);
                }
                if let Some((view, _)) = &this.mail_view {
                    view.update(cx, |view, cx| view.set_files(account.id, files, cx));
                }
                if let Some((view, _)) = &this.compose
                    && view.read(cx).account().id == account.id
                    && view.read(cx).has_files() != files
                {
                    view.update(cx, |view, cx| view.set_files(files, cx));
                }
                let label = account_label(&account, cx).to_string();
                let Some(check) = this.storage.get_mut(&account.id) else { return };
                match quotas {
                    Ok(quotas) => {
                        check.quota = quotas
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|q| q.limit().is_some())
                            .max_by(|a, b| a.share().total_cmp(&b.share()));
                    }
                    Err(error) => tracing::debug!(%error, "could not read the storage quota"),
                }
                if let Some(quota) = &check.quota
                    && quota.is_nearly_full()
                    && check.warned_full != Some(today())
                {
                    check.warned_full = Some(today());
                    let percent = format!("{:.0}", (quota.share() * 100.).floor());
                    toast::error(t_args(cx, "storage-toast", &[("account", &label), ("percent", &percent)]), cx);
                }
                if matches!(encryption, Some(kastell_core::jmap::StorageEncryption::TurnedOff))
                    && !check.warned_encryption
                {
                    check.warned_encryption = true;
                    toast::error(t_args(cx, "storage-turned-off-toast", &[("account", &label)]), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sets what Kastell knows about an account's storage, for tests.
    #[doc(hidden)]
    pub fn set_storage_quota(&mut self, account: AccountId, quota: kastell_core::model::Quota, cx: &mut Context<Self>) {
        let check = self.storage.entry(account).or_default();
        check.checked = Some(std::time::Instant::now());
        check.quota = Some(quota);
        cx.notify();
    }

    /// The fullest storage limit of an account, once known.
    pub fn storage_quota(&self, account: AccountId) -> Option<&kastell_core::model::Quota> {
        self.storage.get(&account).and_then(|check| check.quota.as_ref())
    }
}
