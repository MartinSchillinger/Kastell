//! What can be done with conversations: move, delete, junk, flags.

use super::shown::Snooze;
use super::*;
use crate::state::CoreTask;
use jiff::civil::DateTime;

/// Something done with whole conversations that takes them out of the list.
#[derive(Debug, Clone)]
pub struct ThreadAction {
    pub kind: ThreadActionKind,
    /// The conversations by the mailbox they leave.
    pub groups: Vec<(String, Vec<String>)>,
}

#[derive(Debug, Clone)]
pub enum ThreadActionKind {
    Move { to: String },
    Junk(bool),
    Delete,
}

/// Conversations to delete, some or all of them for good.
#[derive(Debug, Clone)]
pub struct DeleteForGood {
    pub actions: Vec<(Account, ThreadAction)>,
    /// How many are deleted for good.
    pub count: usize,
    /// Whether there are others that only go to the trash.
    pub others: bool,
    /// The subject of a conversation on its own.
    pub subject: Option<String>,
}

/// Where conversations can be moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveTo {
    /// A folder of their account.
    Folder(String),
    /// The folder with this role in the account of each conversation.
    Role(MailboxRole),
}

/// An entry of "Move to".
pub struct MoveChoice {
    pub to: MoveTo,
    /// Tells the entries apart, for their elements.
    pub id: String,
    pub name: SharedString,
    pub role: Option<MailboxRole>,
}

/// The standard folders "Move to" offers for conversations of several
/// accounts. The other folders exist in one account only, and drafts and
/// sent messages do not move.
const SHARED_ROLES: [MailboxRole; 4] =
    [MailboxRole::Inbox, MailboxRole::Archive, MailboxRole::Junk, MailboxRole::Trash];

/// The conversations of one account that an action works on.
pub(super) struct Targets<'a> {
    pub folder: &'a ShownFolder,
    /// The ids of the conversations by the mailbox they leave.
    pub groups: Vec<(String, Vec<String>)>,
}

impl Targets<'_> {
    /// Whether the action moves anything if it moves to this mailbox.
    fn can_move_to(&self, mailbox: &Mailbox) -> bool {
        self.groups.iter().any(|(from, _)| *from != mailbox.id)
    }
}

impl MailView {
    /// The mailbox the open conversation is shown from: the folder of the
    /// list, or for search results the mailbox of its newest message.
    fn source_mailbox(&self, thread: &OpenThread) -> String {
        if self.searching.is_none() {
            return self.folder(thread.account.id).map(|folder| folder.mailbox_id.clone()).unwrap_or_default();
        }
        thread.emails.last().and_then(|e| e.mailbox_ids.keys().next().cloned()).unwrap_or_default()
    }

    /// The accounts of these conversations with the ids they have there.
    pub fn conversations(&self, threads: &[String]) -> Vec<(Account, Vec<String>)> {
        self.by_account(threads)
    }

    /// The conversations by their account, and by the mailbox they are shown
    /// from: the folder of the list, or for search results the mailbox of
    /// their message.
    pub(super) fn targets(&self, threads: &[String]) -> Vec<Targets<'_>> {
        let mut targets: Vec<Targets> = Vec::new();
        for (account, ids) in self.by_account(threads) {
            let Some(folder) = self.folder(account.id) else { continue };
            let found: HashMap<&str, &Email> = match self.searching {
                Some(_) => folder.listing.iter().map(|e| (e.email.thread_id.as_str(), &e.email)).collect(),
                None => HashMap::new(),
            };
            let mut groups: Vec<(String, Vec<String>)> = Vec::new();
            for id in ids {
                let source = match (&self.searching, &self.thread) {
                    (None, _) => folder.mailbox_id.clone(),
                    (Some(_), Some(open)) if open.thread_id == id && open.account.id == account.id => {
                        self.source_mailbox(open)
                    }
                    (Some(_), _) => found
                        .get(id.as_str())
                        .and_then(|email| email.mailbox_ids.keys().next().cloned())
                        .unwrap_or_default(),
                };
                match groups.iter_mut().find(|(from, _)| *from == source) {
                    Some((_, ids)) => ids.push(id),
                    None => groups.push((source, vec![id])),
                }
            }
            targets.push(Targets { folder, groups });
        }
        targets
    }

    /// What "Move to" offers for these conversations: the folders of their
    /// account, or the standard folders that all of their accounts have.
    pub(super) fn move_choices(&self, threads: &[String], cx: &App) -> Vec<MoveChoice> {
        self.move_choices_named(threads, |mailbox, all| folder_name(mailbox, all, cx))
    }

    /// The choices of "Move to", with names from `name`. It gets a folder
    /// and all folders of the account.
    pub fn move_choices_named(
        &self,
        threads: &[String],
        name: impl Fn(&Mailbox, &[Mailbox]) -> SharedString,
    ) -> Vec<MoveChoice> {
        let targets = self.targets(threads);
        if let [only] = targets.as_slice() {
            let folder = only.folder;
            let choice = |mailbox: &Mailbox| MoveChoice {
                to: MoveTo::Folder(mailbox.id.clone()),
                id: mailbox.id.clone(),
                name: name(mailbox, &folder.mailboxes),
                role: mailbox.role,
            };
            return folder.mailboxes.iter().filter(|mailbox| only.can_move_to(mailbox)).map(choice).collect();
        }
        let choice = |role: MailboxRole| {
            let mailboxes: Option<Vec<&Mailbox>> =
                targets.iter().map(|target| target.folder.mailbox_with_role(role)).collect();
            let mailboxes = mailboxes?;
            if !targets.iter().zip(&mailboxes).any(|(target, mailbox)| target.can_move_to(mailbox)) {
                return None;
            }
            Some(MoveChoice {
                to: MoveTo::Role(role),
                id: format!("{role:?}").to_lowercase(),
                name: name(mailboxes.first()?, &targets.first()?.folder.mailboxes),
                role: Some(role),
            })
        };
        SHARED_ROLES.into_iter().filter_map(choice).collect()
    }

    /// Moves conversations to a choice of "Move to".
    pub fn move_to(&mut self, threads: &[String], to: &MoveTo, cx: &mut Context<Self>) {
        self.run_thread_action(threads, cx, |target| {
            let to = match to {
                MoveTo::Folder(id) => id.clone(),
                MoveTo::Role(role) => target.folder.mailbox_with_role(*role)?.id.clone(),
            };
            target.groups.retain(|(from, _)| *from != to);
            Some(ThreadActionKind::Move { to })
        });
    }

    /// Whether every one of the accounts has an archive, and any of the
    /// conversations is not there yet.
    pub(super) fn can_archive(&self, threads: &[String]) -> bool {
        let targets = self.targets(threads);
        let archives: Option<Vec<&Mailbox>> =
            targets.iter().map(|target| target.folder.mailbox_with_role(MailboxRole::Archive)).collect();
        archives.is_some_and(|archives| targets.iter().zip(archives).any(|(target, to)| target.can_move_to(to)))
    }

    /// Whether all of the conversations are in an inbox: only from there
    /// they can be snoozed, as that is where they come back to.
    pub fn can_snooze(&self, threads: &[String]) -> bool {
        let targets = self.targets(threads);
        let in_inbox = |target: &Targets| {
            let inbox = target.folder.inbox();
            inbox.is_some_and(|inbox| target.groups.iter().all(|(from, _)| *from == inbox.id))
        };
        !targets.is_empty() && targets.iter().all(in_inbox)
    }

    /// What the action is called: in the list of what is snoozed it changes
    /// the time.
    pub(super) fn snooze_label(&self) -> &'static str {
        if self.snoozed && self.searching.is_none() { "snooze-change" } else { "action-snooze" }
    }

    /// When the first of these conversations comes back, in the list of what
    /// is snoozed.
    pub fn snoozed_until(&self, threads: &[String]) -> Option<DateTime> {
        let rows = self.list_rows();
        let mut chosen = rows.iter().filter(|row| threads.contains(&self.thread_key(row)));
        chosen.find_map(|row| match row.snooze? {
            Snooze::Until(until) => Some(until),
            Snooze::Returned { .. } => None,
        })
    }

    /// Takes conversations that are being snoozed out of the list, unless it
    /// shows such or a search, where they stay.
    pub fn put_aside(&mut self, account: AccountId, thread_ids: &[String], cx: &mut Context<Self>) {
        if !self.snoozed && self.searching.is_none() {
            self.take_out(account, &thread_ids.iter().cloned().collect());
            cx.notify();
        }
    }

    /// Takes conversations of an account out of the list, and closes the
    /// open one if it is among them.
    fn take_out(&mut self, account: AccountId, thread_ids: &HashSet<String>) {
        if let Some(folder) = self.folder_mut(account) {
            folder.remove(thread_ids);
        }
        let keys: HashSet<String> = thread_ids.iter().map(|id| self.key(account, id)).collect();
        if self.thread.as_ref().is_some_and(|open| keys.contains(&open.key)) {
            self.thread = None;
        }
        self.checked.retain(|key| !keys.contains(key));
    }

    /// Moves conversations to the archive of their account.
    pub(super) fn archive_threads(&mut self, threads: &[String], cx: &mut Context<Self>) {
        if self.can_archive(threads) {
            self.move_to(threads, &MoveTo::Role(MailboxRole::Archive), cx);
        }
    }

    /// Moves the open conversation to the trash, or deletes it in the trash.
    pub fn delete_open_thread(&mut self, cx: &mut Context<Self>) {
        let threads = self.command_targets();
        if !threads.is_empty() {
            self.delete_threads(threads, cx);
        }
    }

    /// Moves conversations to another mailbox of their account, such as the
    /// one they were dropped on.
    pub fn move_threads(&mut self, threads: Vec<String>, to: String, cx: &mut Context<Self>) {
        self.move_to(&threads, &MoveTo::Folder(to), cx);
    }

    /// Reports conversations as spam (to the junk folder) or, from the junk
    /// folder, as not spam (back to the inbox). The server learns from it.
    pub fn mark_junk(&mut self, threads: Vec<String>, junk: bool, cx: &mut Context<Self>) {
        self.run_thread_action(&threads, cx, |_| Some(ThreadActionKind::Junk(junk)));
    }

    /// Whether the list shows a junk folder.
    pub(super) fn in_junk(&self) -> bool {
        self.searching.is_none() && self.folders.iter().any(|folder| folder.is_junk(&folder.mailbox_id))
    }

    /// Whether the open conversation is shown from a junk folder.
    pub(super) fn is_open_thread_junk(&self) -> bool {
        let Some(thread) = &self.thread else { return false };
        self.folder(thread.account.id).is_some_and(|folder| folder.is_junk(&self.source_mailbox(thread)))
    }

    /// Reports the open conversation as spam, or as not spam in the junk folder.
    pub fn toggle_open_thread_junk(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let threads = vec![thread.key.clone()];
        let junk = !self.is_open_thread_junk();
        self.mark_junk(threads, junk, cx);
    }

    /// Moves conversations to the trash. Those in the trash are deleted for
    /// good, but only after the main window has asked the user.
    pub fn delete_threads(&mut self, threads: Vec<String>, cx: &mut Context<Self>) {
        let count = |in_trash: bool| -> usize {
            let targets = self.targets(&threads);
            let groups = targets.iter().flat_map(|target| target.groups.iter().map(|group| (target.folder, group)));
            groups.filter(|(folder, (from, _))| folder.is_trash(from) == in_trash).map(|(_, (_, ids))| ids.len()).sum()
        };
        let (for_good, others) = (count(true), count(false) > 0);
        if for_good == 0 {
            self.run_thread_action(&threads, cx, |_| Some(ThreadActionKind::Delete));
            return;
        }
        let subject = match threads.as_slice() {
            [only] => {
                let rows = self.list_rows();
                let row = rows.iter().find(|row| self.thread_key(row) == *only).map(|row| &row.entry.email);
                let open = self.thread.as_ref().filter(|open| open.key == *only).and_then(|open| open.emails.first());
                row.or(open).and_then(|email| email.subject.clone()).filter(|subject| !subject.trim().is_empty())
            }
            _ => None,
        };
        let actions = self.actions(&threads, |_| Some(ThreadActionKind::Delete));
        self.choosing_folder = false;
        cx.emit(MailViewEvent::DeleteForGood(DeleteForGood { actions, count: for_good, others, subject }));
        cx.notify();
    }

    /// What `kind` comes to for each account of these conversations.
    fn actions(
        &self,
        threads: &[String],
        kind: impl Fn(&mut Targets) -> Option<ThreadActionKind>,
    ) -> Vec<(Account, ThreadAction)> {
        let targets = self.targets(threads).into_iter();
        targets
            .filter_map(|mut target| {
                let kind = kind(&mut target)?;
                let account = target.folder.account.clone();
                (!target.groups.is_empty()).then_some((account, ThreadAction { kind, groups: target.groups }))
            })
            .collect()
    }

    /// Removes the conversations from the list right away. The main window
    /// runs the action in each account, since the user may open another
    /// folder meanwhile. `kind` says what to do with those of an account.
    fn run_thread_action(
        &mut self,
        threads: &[String],
        cx: &mut Context<Self>,
        kind: impl Fn(&mut Targets) -> Option<ThreadActionKind>,
    ) {
        let actions = self.actions(threads, kind);
        if actions.is_empty() {
            return;
        }
        for (account, action) in actions {
            self.hide_leaving(account.id, &action, cx);
            cx.emit(MailViewEvent::Act(account, action));
        }
        self.choosing_folder = false;
        cx.notify();
    }

    /// Takes the conversations of an action out of the list.
    pub fn hide_leaving(&mut self, account: AccountId, action: &ThreadAction, cx: &mut Context<Self>) {
        self.take_out(account, &action.groups.iter().flat_map(|(_, ids)| ids).cloned().collect());
        cx.notify();
    }

    /// Sets or clears a keyword on the open conversation, such as unread or flagged.
    pub fn set_open_thread_keyword(&mut self, keyword: &'static str, value: bool, cx: &mut Context<Self>) {
        let threads = self.command_targets();
        if !threads.is_empty() {
            self.set_threads_keyword(threads, keyword, value, cx);
        }
    }

    /// Moves conversations of an account to the top of the list once pinned,
    /// and back to their place once no longer pinned.
    fn update_pinned(&mut self, account: AccountId, thread_ids: &[String], pinned: bool) {
        let grouped = self.options.grouped;
        let Some(folder) = self.folder_mut(account) else { return };
        if !pinned {
            folder.pinned.retain(|e| !thread_ids.contains(&e.email.thread_id));
            return;
        }
        let shown: Vec<ListingEntry> = folder
            .listing
            .iter()
            .filter(|e| thread_ids.contains(&e.email.thread_id))
            .filter(|e| {
                !folder
                    .pinned
                    .iter()
                    .any(|p| if grouped { p.email.thread_id == e.email.thread_id } else { p.email.id == e.email.id })
            })
            .cloned()
            .collect();
        folder.pinned.extend(shown);
    }

    /// Sets or clears a keyword on every message of conversations.
    pub fn set_threads_keyword(
        &mut self,
        threads: Vec<String>,
        keyword: &'static str,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        for (account, ids) in self.by_account(&threads) {
            self.set_keyword_in(account, ids, keyword, value, cx);
        }
    }

    fn set_keyword_in(
        &mut self,
        account: Account,
        thread_ids: Vec<String>,
        keyword: &'static str,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        let ids = thread_ids.clone();
        let of = account.clone();
        cx.core_task(
            move |core| async move { core.set_threads_keyword(&of, &ids, keyword, value).await },
            move |this, result, cx| {
                match result {
                    Ok(changed) => {
                        let apply = |email: &mut Email| {
                            if changed.contains(&email.id) {
                                if value {
                                    email.keywords.insert(keyword.into(), true);
                                } else {
                                    email.keywords.remove(keyword);
                                }
                            }
                        };
                        let open = this
                            .thread
                            .as_ref()
                            .is_some_and(|t| t.account.id == account.id && thread_ids.contains(&t.thread_id));
                        if let Some(thread) = this.thread.as_mut().filter(|_| open) {
                            thread.emails.iter_mut().for_each(apply);
                            if keyword == keyword::SEEN && value && account.graph_api().is_some() {
                                // Marked as read without an answer: that took
                                // the requests for receipts back.
                                let open = |state| matches!(state, ReceiptState::Asked | ReceiptState::Failed);
                                thread.receipts.retain(|id, receipt| !(changed.contains(id) && open(receipt.state)));
                            }
                        }
                        if let Some(folder) = this.folder_mut(account.id) {
                            folder.emails_mut().for_each(apply);
                        }
                        if keyword == keyword::PINNED {
                            this.update_pinned(account.id, &thread_ids, value);
                        }
                        // Marking unread closes the conversation, like in other mail apps.
                        if open && keyword == keyword::SEEN && !value {
                            this.thread = None;
                        }
                        cx.emit(MailViewEvent::Changed(account.id));
                    }
                    Err(error) => {
                        toast::account_error("set keyword", this.unified.then_some(&account), &error, cx);
                        // The messages have new ids now, or some did change.
                        use kastell_core::Error::{FolderRecreated, PartlyDone};
                        if matches!(error, FolderRecreated(_) | PartlyDone { .. }) {
                            this.refresh_account(account.id, cx);
                        }
                    }
                }
                cx.notify();
            },
        );
    }
}
