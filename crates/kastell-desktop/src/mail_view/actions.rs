//! What can be done with conversations: move, delete, junk, flags.

use super::*;
use crate::state::CoreTask;

impl MailView {
    pub(super) fn mailbox_with_role(&self, role: MailboxRole) -> Option<&Mailbox> {
        self.mailboxes.iter().find(|m| m.role == Some(role))
    }

    /// The mailbox the open conversation is shown from: the current one, or
    /// for search results the mailbox of its newest message.
    pub(super) fn source_mailbox(&self, thread: &OpenThread) -> String {
        if self.searching.is_none() {
            return self.mailbox_id.clone();
        }
        thread.emails.last().and_then(|e| e.mailbox_ids.keys().next().cloned()).unwrap_or_default()
    }

    /// Moves the open conversation to another mailbox.
    pub fn move_open_thread(&mut self, to: String, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let ids = vec![thread.thread_id.clone()];
        self.move_threads(ids, to, cx);
    }

    /// Moves the open conversation to the trash, or deletes it in the trash.
    pub fn delete_open_thread(&mut self, cx: &mut Context<Self>) {
        let ids = self.command_targets();
        if !ids.is_empty() {
            self.delete_threads(ids, cx);
        }
    }

    /// The conversations grouped by the mailbox they are shown from: the
    /// current one, or for search results the mailbox of their message.
    pub(super) fn by_source(&self, thread_ids: &[String]) -> Vec<(String, Vec<String>)> {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for id in thread_ids {
            let source = match (&self.searching, &self.thread) {
                (None, _) => self.mailbox_id.clone(),
                (Some(_), Some(open)) if open.thread_id == *id => self.source_mailbox(open),
                (Some(_), _) => self
                    .listing
                    .iter()
                    .find(|e| e.email.thread_id == *id)
                    .and_then(|e| e.email.mailbox_ids.keys().next().cloned())
                    .unwrap_or_default(),
            };
            match groups.iter_mut().find(|(from, _)| *from == source) {
                Some((_, ids)) => ids.push(id.clone()),
                None => groups.push((source, vec![id.clone()])),
            }
        }
        groups
    }

    /// Moves conversations to another mailbox (toolbar, selection, dragging).
    pub fn move_threads(&mut self, thread_ids: Vec<String>, to: String, cx: &mut Context<Self>) {
        let groups: Vec<_> = self.by_source(&thread_ids).into_iter().filter(|(from, _)| *from != to).collect();
        if groups.is_empty() {
            return;
        }
        self.run_thread_action(thread_ids, cx, move |core, account| async move {
            for (from, ids) in groups {
                core.move_threads(&account, &ids, &from, &to).await?;
            }
            Ok(())
        });
    }

    /// Reports conversations as spam (to the junk folder) or, from the junk
    /// folder, as not spam (back to the inbox). The server learns from it.
    pub fn mark_junk(&mut self, thread_ids: Vec<String>, junk: bool, cx: &mut Context<Self>) {
        let groups = self.by_source(&thread_ids);
        self.run_thread_action(thread_ids, cx, move |core, account| async move {
            for (from, ids) in groups {
                core.mark_junk(&account, &ids, &from, junk).await?;
            }
            Ok(())
        });
    }

    /// Whether `mailbox` is the junk folder.
    pub(super) fn is_junk(&self, mailbox: &str) -> bool {
        self.mailbox_with_role(MailboxRole::Junk).is_some_and(|m| m.id == mailbox)
    }

    /// Reports the open conversation as spam, or as not spam in the junk folder.
    pub fn toggle_open_thread_junk(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.thread else { return };
        let junk = !self.is_junk(&self.source_mailbox(thread));
        let ids = vec![thread.thread_id.clone()];
        self.mark_junk(ids, junk, cx);
    }

    /// Moves conversations to the trash, or deletes them in the trash.
    pub fn delete_threads(&mut self, thread_ids: Vec<String>, cx: &mut Context<Self>) {
        let groups = self.by_source(&thread_ids);
        self.run_thread_action(thread_ids, cx, move |core, account| async move {
            for (from, ids) in groups {
                core.delete_threads(&account, &ids, &from).await?;
            }
            Ok(())
        });
    }

    /// Removes the conversations from the list right away and runs the action.
    pub(super) fn run_thread_action<F, Fut>(&mut self, thread_ids: Vec<String>, cx: &mut Context<Self>, action: F)
    where
        F: FnOnce(std::sync::Arc<kastell_core::service::Kastell>, Account) -> Fut,
        Fut: std::future::Future<Output = kastell_core::Result<()>> + Send + 'static,
    {
        let state = cx.global::<AppState>().clone();
        let task = state.run(action(state.core.clone(), self.account.clone()));
        self.listing.retain(|e| !thread_ids.contains(&e.email.thread_id));
        self.pinned.retain(|e| !thread_ids.contains(&e.email.thread_id));
        if self.thread.as_ref().is_some_and(|t| thread_ids.contains(&t.thread_id)) {
            self.thread = None;
        }
        self.checked.retain(|id| !thread_ids.iter().any(|gone| gone == id));
        self.choosing_folder = false;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    toast::core_error("mail action", &error, cx);
                }
                this.refresh(cx);
                cx.emit(MailViewEvent::Changed);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Sets or clears a keyword on the open conversation, such as unread or flagged.
    pub fn set_open_thread_keyword(&mut self, keyword: &'static str, value: bool, cx: &mut Context<Self>) {
        let ids = self.command_targets();
        if !ids.is_empty() {
            self.set_threads_keyword(ids, keyword, value, cx);
        }
    }

    /// Moves conversations to the top of the list once pinned, and back to
    /// their place once no longer pinned.
    fn update_pinned(&mut self, thread_ids: &[String], pinned: bool) {
        if !pinned {
            self.pinned.retain(|e| !thread_ids.contains(&e.email.thread_id));
            return;
        }
        let grouped = self.options.grouped;
        let shown: Vec<ListingEntry> =
            self.listing
                .iter()
                .filter(|e| thread_ids.contains(&e.email.thread_id))
                .filter(|e| {
                    !self.pinned.iter().any(|p| {
                        if grouped { p.email.thread_id == e.email.thread_id } else { p.email.id == e.email.id }
                    })
                })
                .cloned()
                .collect();
        self.pinned.extend(shown);
    }

    /// Sets or clears a keyword on every message of conversations.
    pub fn set_threads_keyword(
        &mut self,
        thread_ids: Vec<String>,
        keyword: &'static str,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        let account = self.account.clone();
        let ids = thread_ids.clone();
        cx.core_task(
            move |core| async move { core.set_threads_keyword(&account, &ids, keyword, value).await },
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
                        let open = this.thread.as_ref().is_some_and(|t| thread_ids.contains(&t.thread_id));
                        if let Some(thread) = this.thread.as_mut().filter(|_| open) {
                            thread.emails.iter_mut().for_each(apply);
                        }
                        this.listing.iter_mut().chain(&mut this.pinned).for_each(|e| apply(&mut e.email));
                        if keyword == keyword::PINNED {
                            this.update_pinned(&thread_ids, value);
                        }
                        // Marking unread closes the conversation, like in other mail apps.
                        if open && keyword == keyword::SEEN && !value {
                            this.thread = None;
                        }
                        cx.emit(MailViewEvent::Changed);
                    }
                    Err(error) => {
                        toast::core_error("set keyword", &error, cx);
                        // The messages have new ids now, or some did change.
                        use kastell_core::Error::{FolderRecreated, PartlyDone};
                        if matches!(error, FolderRecreated(_) | PartlyDone { .. }) {
                            this.refresh(cx);
                        }
                    }
                }
                cx.notify();
            },
        );
    }
}
