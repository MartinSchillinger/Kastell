//! Deleting, moving and reporting conversations, and the notice at the
//! bottom that brings deleted ones back.
//!
//! The mail list hides the conversations at once. The main window waits for
//! the server, since the user may open another folder meanwhile, and says
//! what became of it.

use kastell_core::model::RenamedMailboxes;
use kastell_core::service::{Deleted, LeavingFolder, Trashed};

use super::*;
use crate::mail_view::{ThreadAction, ThreadActionKind};

/// How long deleted messages can be brought back with one click.
pub const UNDO_DELETE: Duration = Duration::from_secs(10);

/// How long the other messages at the bottom stay.
const SHORT: Duration = Duration::from_secs(5);

/// The notice about deleted messages.
pub(super) struct DeletedNotice {
    /// What "Undo" brings back: everything deleted since the notice came up.
    undo: Vec<(Account, Trashed)>,
    text: SharedString,
    shown: u64,
    _timer: Option<Task<()>>,
}

impl DeletedNotice {
    /// When it came up, if it has something to undo.
    pub(super) fn can_undo(&self) -> Option<u64> {
        (!self.undo.is_empty()).then_some(self.shown)
    }
}

/// What bringing messages back came to.
#[derive(Default)]
struct Restored {
    count: usize,
    /// How many were no longer in the trash.
    missing: usize,
    /// What went wrong, and what is still to be brought back.
    failed: Option<(kastell_core::Error, Vec<(Account, Trashed)>)>,
}

impl MainWindow {
    /// Runs an action of the mail list on the server. The list no longer
    /// shows the conversations; if the action fails, they come back.
    pub(super) fn run_thread_action(&mut self, account: Account, action: ThreadAction, cx: &mut Context<Self>) {
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let ThreadAction { kind, groups } = action;
        // One of several accounts may fail while the others are done.
        let named = self.shows_all_inboxes(cx).then(|| account.clone());
        // Noted before anything else can load the list again.
        let groups: Vec<(LeavingFolder, String, Vec<String>)> =
            groups.into_iter().map(|(from, ids)| (core.begin_leaving(account.id, &from, &ids), from, ids)).collect();
        let task = state.run({
            let account = account.clone();
            async move {
                let mut deleted = Vec::new();
                for (leaving, from, ids) in groups {
                    let result = match &kind {
                        ThreadActionKind::Move { to } => core.move_threads(&account, &ids, &from, to).await,
                        ThreadActionKind::Junk(junk) => core.mark_junk(&account, &ids, &from, *junk).await,
                        ThreadActionKind::Delete => {
                            core.delete_threads(&account, &ids, &from).await.map(|done| deleted.push(done))
                        }
                    };
                    // What is done stays done, and can be undone.
                    if let Err(error) = result {
                        return (deleted, Some(error));
                    }
                    leaving.done();
                }
                (deleted, None)
            }
        });
        cx.spawn(async move |this, cx| {
            let (deleted, error) = task.await;
            let failed = error.is_some();
            // The user hears about it even if the window is gone by now.
            if let Some(error) = error {
                cx.update(|cx| toast::account_error("mail action", named.as_ref(), &error, cx));
            }
            this.update(cx, |this, cx| {
                this.show_deleted(&account, deleted, cx);
                // After several quick actions the last one loads the list.
                if failed || !cx.global::<AppState>().core.is_leaving(account.id) {
                    this.refresh_mail_of(account.id, failed, cx);
                    this.request_sync(account.id, SyncPart::Mail, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Loads the mail list again if it shows this account. What it hid comes
    /// back at once if the action failed, even without a connection.
    pub(super) fn refresh_mail_of(&self, account: AccountId, failed: bool, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.mail_view {
            view.update(
                cx,
                |view, cx| {
                    if failed { view.bring_back(account, cx) } else { view.refresh_account(account, cx) }
                },
            );
        }
    }

    /// Says how many messages were deleted. Those that can be brought back
    /// are counted together while the notice is shown.
    fn show_deleted(&mut self, account: &Account, deleted: Vec<Deleted>, cx: &mut Context<Self>) {
        let mut undo = Vec::new();
        let mut for_good = 0;
        for deleted in deleted.into_iter().filter(|deleted| deleted.count() > 0) {
            match deleted {
                Deleted::ToTrash(trashed) => undo.push((account.clone(), trashed)),
                Deleted::ForGood(count) => for_good += count,
            }
        }
        if !undo.is_empty() {
            let before = self.deleted.take().map(|notice| notice.undo).unwrap_or_default();
            undo.splice(0..0, before);
            self.offer_undo(undo, cx);
        } else if for_good > 0 {
            self.show_deleted_notice(counted("deleted-for-good", for_good, cx), Vec::new(), Some(SHORT), cx);
        }
    }

    fn offer_undo(&mut self, undo: Vec<(Account, Trashed)>, cx: &mut Context<Self>) {
        let count = undo.iter().map(|(_, trashed)| trashed.count()).sum();
        self.show_deleted_notice(counted("deleted-notice", count, cx), undo, Some(UNDO_DELETE), cx);
    }

    /// "Undo" finds the folders of an account by their new ids.
    pub(super) fn follow_deleted(&mut self, account: AccountId, ids: &RenamedMailboxes) {
        let undo = self.deleted.iter_mut().flat_map(|notice| &mut notice.undo);
        undo.filter(|(a, _)| a.id == account).for_each(|(_, trashed)| trashed.follow(ids));
    }

    fn show_deleted_notice(
        &mut self,
        text: SharedString,
        undo: Vec<(Account, Trashed)>,
        duration: Option<Duration>,
        cx: &mut Context<Self>,
    ) {
        let _timer = duration.map(|duration| {
            let timer = cx.background_executor().timer(duration);
            cx.spawn(async move |this, cx| {
                timer.await;
                this.update(cx, |this, cx| {
                    this.deleted = None;
                    cx.notify();
                })
                .ok();
            })
        });
        let shown = self.next_notice();
        self.deleted = Some(DeletedNotice { undo, text, shown, _timer });
        cx.notify();
    }

    /// Brings back what the notice says was deleted.
    pub fn undo_delete(&mut self, cx: &mut Context<Self>) {
        let Some(undo) = self.deleted.as_mut().map(|notice| std::mem::take(&mut notice.undo)) else { return };
        if undo.is_empty() {
            return;
        }
        self.show_deleted_notice(t(cx, "restoring-deleted"), Vec::new(), None, cx);
        let accounts: BTreeSet<AccountId> = undo.iter().map(|(account, _)| account.id).collect();
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move {
            let mut restored = Restored::default();
            let mut rest = undo.into_iter();
            while let Some((account, trashed)) = rest.next() {
                match core.restore(&account, &trashed).await {
                    Ok(count) => {
                        restored.count += count;
                        restored.missing += trashed.count() - count;
                    }
                    Err(error) => {
                        restored.failed = Some((error, std::iter::once((account, trashed)).chain(rest).collect()));
                        break;
                    }
                }
            }
            restored
        });
        cx.spawn(async move |this, cx| {
            let restored = task.await;
            cx.update(|cx| {
                if let Some((error, _)) = &restored.failed {
                    toast::failed("restore-failed", error, cx);
                }
                if restored.missing > 0 {
                    toast::error(counted("restore-missing", restored.missing, cx), cx);
                }
            });
            this.update(cx, |this, cx| {
                this.show_restored(restored, cx);
                for account in accounts {
                    this.refresh_mail_of(account, false, cx);
                    this.request_sync(account, SyncPart::Mail, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Says how many messages are back. After an error the user can try
    /// again.
    fn show_restored(&mut self, restored: Restored, cx: &mut Context<Self>) {
        // More was deleted meanwhile: that notice stays.
        let newer = self.deleted.as_mut().filter(|notice| !notice.undo.is_empty());
        if let Some((_, mut undo)) = restored.failed {
            undo.extend(newer.map(|notice| std::mem::take(&mut notice.undo)).unwrap_or_default());
            self.offer_undo(undo, cx);
        } else if newer.is_some() {
        } else if restored.count > 0 {
            self.show_deleted_notice(counted("deleted-restored", restored.count, cx), Vec::new(), Some(SHORT), cx);
        } else {
            self.deleted = None;
            cx.notify();
        }
    }

    pub(super) fn render_deleted(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.deleted.as_ref()?;
        let undo = notice.undo.iter().any(|(_, trashed)| trashed.can_be_restored()).then(|| {
            Button::new("undo-delete")
                .label(t(cx, "undo-delete"))
                .on_click(cx.listener(|this, _, _, cx| this.undo_delete(cx)))
                .access_key(t(cx, "undo-delete"))
        });
        Some(bottom_notice("deleted-notice", notice.text.clone(), undo, cx))
    }
}

fn counted(key: &str, count: usize, cx: &App) -> SharedString {
    t_args(cx, key, &[("count", &count.to_string())])
}
