//! The folders whose messages the list shows: the one that is open, or the
//! inboxes of several accounts at once, or what is snoozed in them. How they
//! are loaded, and how the list keeps their messages apart.
//!
//! Ids of conversations and messages are only unique within an account. The
//! mail view therefore works with keys: in the unified inbox and the list of
//! what is snoozed the account stands in front of the id. The list of a single folder has nothing to mix
//! up, and its keys are the ids themselves.

use jiff::civil::DateTime;
use kastell_core::list_view::{ListPart, ReturnedEntry, merged, parts_to_continue};
use kastell_core::model::RenamedMailboxes;
use kastell_core::service::Kastell;

use super::*;

/// Separates the account from the id in a key of the unified inbox.
const KEY_SEPARATOR: char = '/';

/// A folder whose messages the list shows. There is at most one of each
/// account.
pub(super) struct ShownFolder {
    pub account: Account,
    /// Whether the account keeps files on the server to save attachments in.
    pub files: bool,
    /// Empty for the inbox of an account whose folders are not known yet.
    pub mailbox_id: String,
    pub mailboxes: Vec<Mailbox>,
    /// The account's contacts, for the details over a sender.
    pub contacts: Vec<Contact>,
    /// The conversations of the folder, or of the account that match the
    /// search.
    pub listing: Vec<ListingEntry>,
    /// The pinned conversations of the folder (or pinned messages, when the
    /// list shows every message on its own), shown above all others.
    pub pinned: Vec<ListingEntry>,
    /// What was snoozed in the folder and came back.
    pub returned: Vec<ReturnedEntry>,
    /// The ids of the messages that would be among those of the listing if
    /// they were not snoozed.
    hidden: HashSet<String>,
    /// Set in the list of what is snoozed: when each conversation comes back.
    /// The listing has these conversations then.
    waiting: Option<HashMap<String, DateTime>>,
    pub loading: bool,
    /// How many conversations the list asks for: a page more each time it
    /// is scrolled to its end.
    pub limit: usize,
    pub older: Older,
    /// Counts pages added at the end, so that a refresh that started
    /// before one of them does not cut the list back.
    pub older_pages: u64,
    /// Why the list could not be loaded, in the user's words.
    pub error: Option<String>,
}

/// A row of the list.
#[derive(Clone, Copy)]
pub(super) struct ListRow<'a> {
    pub folder: &'a ShownFolder,
    pub entry: &'a ListingEntry,
    pub pinned: bool,
    pub snooze: Option<Snooze>,
}

/// What a row says about being snoozed.
#[derive(Debug, Clone, Copy)]
pub(super) enum Snooze {
    /// It comes back when the clock shows this.
    Until(DateTime),
    /// It came back `at` that moment and stands in the list where a message
    /// received then would.
    Returned { until: DateTime, at: Timestamp },
}

impl Snooze {
    pub fn until(self) -> DateTime {
        match self {
            Self::Until(until) | Self::Returned { until, .. } => until,
        }
    }
}

fn inbox(mailboxes: &[Mailbox]) -> Option<&Mailbox> {
    mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox))
}

fn newest_first(list: &mut [ListingEntry]) {
    list.sort_by(|a, b| b.email.received_at.cmp(&a.email.received_at));
}

impl ShownFolder {
    /// A folder as the cache has it. `None` stands for the inbox. `snoozed`
    /// shows only what is snoozed there.
    pub fn new(
        account: Account,
        mailbox_id: Option<String>,
        snoozed: bool,
        options: ListOptions,
        cx: &mut App,
    ) -> Self {
        let core = cx.global::<AppState>().core.clone();
        let mailboxes = toast::stored(core.cached_mailboxes(account.id), cx).unwrap_or_default();
        let contacts = toast::stored(core.cached_contacts(account.id), cx).unwrap_or_default();
        let mailbox_id =
            mailbox_id.unwrap_or_else(|| inbox(&mailboxes).map(|inbox| inbox.id.clone()).unwrap_or_default());
        let mut folder = Self {
            account,
            files: false,
            mailbox_id,
            mailboxes,
            contacts,
            listing: Vec::new(),
            pinned: Vec::new(),
            returned: Vec::new(),
            hidden: HashSet::new(),
            waiting: snoozed.then(HashMap::new),
            loading: false,
            limit: PAGE_SIZE,
            older: Older::None,
            older_pages: 0,
            error: None,
        };
        folder.read_cache(options, cx);
        if !snoozed {
            folder.loading = folder.listing.is_empty();
            folder.older = if folder.position() >= PAGE_SIZE { Older::Maybe } else { Older::None };
        }
        folder
    }

    /// Shows what the cache has in the view shown, to have something right
    /// away while the server is asked.
    pub fn read_cache(&mut self, options: ListOptions, cx: &mut App) {
        if self.waiting.is_some() {
            return self.read_snoozed(cx);
        }
        let core = cx.global::<AppState>().core.clone();
        let (account, mailbox) = (self.account.id, self.mailbox_id.as_str());
        let listing = toast::stored(core.cached_view(account, mailbox, options, self.limit), cx);
        let mut listing = listing.unwrap_or_default();
        // The cache keeps pages one after the other: see `MailView::sort_older`.
        newest_first(&mut listing);
        let pinned = toast::stored(core.cached_pinned(account, mailbox, options.grouped), cx).unwrap_or_default();
        let listing = core.without_leaving(account, Some(mailbox), Instant::now(), listing);
        self.pinned = core.without_leaving(account, Some(mailbox), Instant::now(), pinned);
        self.set_listing(listing, usize::MAX, cx);
        self.apply_snoozes(options, cx);
    }

    /// Shows what is snoozed in the inbox. Only this device knows, so there
    /// is nothing to ask the server for.
    fn read_snoozed(&mut self, cx: &mut App) {
        let core = cx.global::<AppState>().core.clone();
        let account = self.account.id;
        let read = |core: &Kastell| {
            let snoozed = core.snoozed(account)?;
            let entries = snoozed.iter().map(|s| core.snoozed_entry(s)).collect::<kastell_core::Result<Vec<_>>>()?;
            let times = snoozed.iter().map(|s| (s.thread_id().to_owned(), s.until)).collect();
            Ok((entries, times))
        };
        // What is shown stays if it cannot be read.
        let Some((entries, times)) = toast::stored(read(&core), cx) else { return };
        self.listing = core.without_leaving(account, Some(&self.mailbox_id), Instant::now(), entries);
        self.waiting = Some(times);
    }

    /// Takes over a list of the server or the cache without what is snoozed,
    /// up to `limit`, and returns whether it has more.
    fn set_listing(&mut self, mut listing: Vec<ListingEntry>, limit: usize, cx: &mut App) -> bool {
        let order: Vec<String> = listing.iter().map(|entry| entry.email.id.clone()).collect();
        let hidden = self.hide_snoozed(&mut listing, cx);
        let more = listing.len() > limit;
        listing.truncate(limit);
        let end = listing.last().filter(|_| more).and_then(|last| order.iter().position(|id| *id == last.email.id));
        let before_end = order.into_iter().take(end.unwrap_or(usize::MAX));
        self.hidden = before_end.filter(|id| hidden.contains(id)).collect();
        self.listing = listing;
        more
    }

    /// Takes what is snoozed out of a list of the folder, and returns the ids
    /// of those messages.
    fn hide_snoozed(&self, list: &mut Vec<ListingEntry>, cx: &mut App) -> HashSet<String> {
        let core = cx.global::<AppState>().core.clone();
        let hidden = core.hide_snoozed(self.account.id, &self.mailbox_id, list);
        toast::stored(hidden, cx).unwrap_or_default().into_iter().collect()
    }

    /// Follows what was snoozed or came back since the lists were loaded.
    fn apply_snoozes(&mut self, options: ListOptions, cx: &mut App) {
        let core = cx.global::<AppState>().core.clone();
        let (mut listing, mut pinned) = (std::mem::take(&mut self.listing), std::mem::take(&mut self.pinned));
        let hidden = self.hide_snoozed(&mut listing, cx);
        self.hidden.extend(hidden);
        self.hide_snoozed(&mut pinned, cx);
        (self.listing, self.pinned) = (listing, pinned);
        let returned = core.returned(self.account.id, &self.mailbox_id, options.grouped);
        let Some(mut returned) = toast::stored(returned, cx) else { return };
        // Those that are leaving the folder are not shown any more.
        let entries = returned.iter().map(|returned| returned.entry.clone()).collect();
        let left = core.without_leaving(self.account.id, Some(&self.mailbox_id), Instant::now(), entries);
        returned.retain(|returned| left.iter().any(|entry| entry.email.id == returned.entry.email.id));
        self.returned = returned;
    }

    /// The rows of what is snoozed, each with the time it comes back.
    fn snoozed_rows(&self) -> impl Iterator<Item = (DateTime, ListRow<'_>)> {
        self.listing.iter().filter_map(|entry| {
            let until = *self.waiting.as_ref()?.get(&entry.email.thread_id)?;
            Some((until, ListRow { folder: self, entry, pinned: false, snooze: Some(Snooze::Until(until)) }))
        })
    }

    /// Where the listing ends in the list of the server.
    fn position(&self) -> usize {
        self.listing.len() + self.hidden.len()
    }

    /// Takes conversations out of the lists.
    pub fn remove(&mut self, thread_ids: &HashSet<String>) {
        self.listing.retain(|e| !thread_ids.contains(&e.email.thread_id));
        self.pinned.retain(|e| !thread_ids.contains(&e.email.thread_id));
        self.returned.retain(|e| !thread_ids.contains(&e.entry.email.thread_id));
    }

    /// Every message the lists show, some of them twice.
    pub fn emails_mut(&mut self) -> impl Iterator<Item = &mut Email> {
        let returned = self.returned.iter_mut().map(|returned| &mut returned.entry);
        self.listing.iter_mut().chain(&mut self.pinned).chain(returned).map(|entry| &mut entry.email)
    }

    pub fn inbox(&self) -> Option<&Mailbox> {
        inbox(&self.mailboxes)
    }

    pub fn mailbox_with_role(&self, role: MailboxRole) -> Option<&Mailbox> {
        self.mailboxes.iter().find(|m| m.role == Some(role))
    }

    /// Whether `mailbox` is the junk folder.
    pub fn is_junk(&self, mailbox: &str) -> bool {
        self.mailbox_with_role(MailboxRole::Junk).is_some_and(|m| m.id == mailbox)
    }

    /// Whether `mailbox` is the trash.
    pub fn is_trash(&self, mailbox: &str) -> bool {
        self.mailbox_with_role(MailboxRole::Trash).is_some_and(|m| m.id == mailbox)
    }

    /// The name of one of the account's folders as the user sees it.
    pub fn name_of(&self, mailbox: &Mailbox, cx: &App) -> SharedString {
        folder_name(mailbox, &self.mailboxes, cx)
    }

    /// Adds a page of older messages below the others.
    fn add_page(&mut self, page: Vec<ListingEntry>, grouped: bool) {
        for entry in page {
            let same = |e: &ListingEntry| {
                if grouped { e.email.thread_id == entry.email.thread_id } else { e.email.id == entry.email.id }
            };
            if !self.listing.iter().any(same) {
                self.listing.push(entry);
            }
        }
        // An IMAP server lists what was moved to the folder last first, so
        // the page may have messages that are newer than some above it.
        newest_first(&mut self.listing);
    }
}

impl MailView {
    /// Whether the list shows the inboxes of several accounts.
    pub fn is_unified(&self) -> bool {
        self.unified && !self.snoozed
    }

    /// Whether the list shows what is snoozed in all accounts.
    pub fn is_snoozed(&self) -> bool {
        self.snoozed
    }

    /// The accounts whose messages the list shows.
    pub fn accounts(&self) -> impl Iterator<Item = &Account> {
        self.folders.iter().map(|folder| &folder.account)
    }

    /// Whether the list shows messages of this account.
    pub fn shows(&self, account: AccountId) -> bool {
        self.folder(account).is_some()
    }

    /// The folder that is open; empty in the unified inbox, which is none.
    pub fn mailbox_id(&self) -> &str {
        self.folders.first().filter(|_| !self.unified).map_or("", |folder| &folder.mailbox_id)
    }

    /// The conversations loaded so far of the folder that is open; see
    /// [`Self::rows`] for the unified inbox.
    pub fn listing(&self) -> &[ListingEntry] {
        self.folders.first().filter(|_| !self.unified).map_or(&[], |folder| &folder.listing)
    }

    /// The folder of this account whose messages the list shows.
    pub fn mailbox_of(&self, account: AccountId) -> Option<&str> {
        self.folder(account).map(|folder| folder.mailbox_id.as_str())
    }

    pub(super) fn folder(&self, account: AccountId) -> Option<&ShownFolder> {
        self.folders.iter().find(|folder| folder.account.id == account)
    }

    pub(super) fn folder_mut(&mut self, account: AccountId) -> Option<&mut ShownFolder> {
        self.folders.iter_mut().find(|folder| folder.account.id == account)
    }

    /// Names a conversation or message apart from all others of the list.
    pub fn key(&self, account: AccountId, id: &str) -> String {
        if self.unified { format!("{account}{KEY_SEPARATOR}{id}") } else { id.to_owned() }
    }

    /// The folder and the id a key stands for. `None` if the account is not
    /// shown (any more).
    pub(super) fn resolve<'a>(&self, key: &'a str) -> Option<(&ShownFolder, &'a str)> {
        if !self.unified {
            return self.folders.first().map(|folder| (folder, key));
        }
        let (account, id) = key.split_once(KEY_SEPARATOR)?;
        self.folders.iter().find(|folder| folder.account.id.to_string() == account).map(|folder| (folder, id))
    }

    /// The ids behind the keys by their account.
    pub(super) fn by_account(&self, keys: &[String]) -> Vec<(Account, Vec<String>)> {
        let mut accounts: Vec<(Account, Vec<String>)> = Vec::new();
        for (folder, id) in keys.iter().filter_map(|key| self.resolve(key)) {
            match accounts.iter_mut().find(|(account, _)| account.id == folder.account.id) {
                Some((_, ids)) => ids.push(id.to_owned()),
                None => accounts.push((folder.account.clone(), vec![id.to_owned()])),
            }
        }
        accounts
    }

    /// The key of the conversation a row belongs to.
    pub(super) fn thread_key(&self, row: &ListRow) -> String {
        self.key(row.folder.account.id, &row.entry.email.thread_id)
    }

    /// The key of the row itself: of its conversation, or of its message
    /// when the list shows every message on its own.
    pub(super) fn row_key(&self, row: &ListRow) -> String {
        let email = &row.entry.email;
        self.key(row.folder.account.id, if self.single_messages() { &email.id } else { &email.thread_id })
    }

    fn parts(&self) -> Vec<ListPart<'_>> {
        let searching = self.searching.is_some();
        let parts = self.folders.iter().map(|folder| ListPart {
            pinned: if searching { &[] } else { &folder.pinned },
            returned: if searching { &[] } else { &folder.returned },
            listing: &folder.listing,
            // An account that fails is named above the list, and does not
            // keep the others from going on.
            more: !searching && folder.older != Older::None && folder.error.is_none(),
        });
        parts.collect()
    }

    /// The rows of the list in the order shown: pinned ones first, unless
    /// the list shows a search. What is snoozed is in the order it comes back.
    pub(super) fn list_rows(&self) -> Vec<ListRow<'_>> {
        if self.snoozed && self.searching.is_none() {
            let mut rows: Vec<(DateTime, ListRow)> = self.folders.iter().flat_map(ShownFolder::snoozed_rows).collect();
            rows.sort_by_key(|(until, _)| *until);
            return rows.into_iter().map(|(_, row)| row).collect();
        }
        let rows = merged(&self.parts(), self.options).into_iter();
        rows.map(|row| ListRow {
            folder: &self.folders[row.part],
            entry: row.entry,
            pinned: row.pinned,
            snooze: row.returned.map(|returned| Snooze::Returned { until: returned.until, at: returned.at }),
        })
        .collect()
    }

    /// The rows of the list in the order shown, each with whether it is
    /// pinned.
    pub fn rows(&self) -> Vec<(&ListingEntry, bool)> {
        self.list_rows().into_iter().map(|row| (row.entry, row.pinned)).collect()
    }

    /// The rows of the list in the order shown, each with its account.
    pub fn rows_by_account(&self) -> Vec<(&Account, &ListingEntry)> {
        self.list_rows().into_iter().map(|row| (&row.folder.account, row.entry)).collect()
    }

    pub fn is_loading(&self) -> bool {
        self.folders.iter().any(|folder| folder.loading)
    }

    /// What the banner above the list says went wrong. The unified inbox
    /// names every account that is missing or not up to date.
    pub(super) fn problems(&self, cx: &App) -> Vec<SharedString> {
        let failed = self.folders.iter().filter_map(|folder| Some((folder, folder.error.as_ref()?)));
        let same = failed.clone().map(|(_, details)| details).collect::<HashSet<_>>().len() == 1;
        // Without a connection every account fails in the same way, which
        // needs to be said only once.
        if self.unified && !(same && failed.clone().count() == self.folders.len()) {
            let failed = failed.map(|(folder, details)| {
                let name = &folder.account.display_name;
                t_args(cx, "error-account", &[("account", name), ("details", details)])
            });
            let own = self.error.iter().map(|details| t_args(cx, "error-load", &[("details", details)]));
            return own.chain(failed).collect();
        }
        let details = self.error.as_ref().or(failed.map(|(_, details)| details).next());
        details.map(|details| t_args(cx, "error-load", &[("details", details)])).into_iter().collect()
    }

    /// The accounts whose messages could not be loaded.
    pub fn failed_accounts(&self) -> Vec<AccountId> {
        self.folders.iter().filter(|folder| folder.error.is_some()).map(|folder| folder.account.id).collect()
    }

    /// The last sync of an account failed. The unified inbox says so, as its
    /// rows alone do not show that some are missing.
    pub fn sync_failed(&mut self, account: AccountId, error: &kastell_core::Error, cx: &mut Context<Self>) {
        // What is snoozed is all there without a connection.
        if !self.is_unified() {
            return;
        }
        let details = toast::error_text(error, cx).to_string();
        if let Some(folder) = self.folder_mut(account) {
            folder.error = Some(details);
            cx.notify();
        }
    }

    /// The user changed the account, for example its name.
    pub fn set_account(&mut self, account: &Account, cx: &mut Context<Self>) {
        if let Some(folder) = self.folder_mut(account.id) {
            folder.account = account.clone();
            cx.notify();
        }
    }

    /// The shown folder may have a new id, after it or one above it was
    /// moved or renamed.
    pub fn follow_mailbox(&mut self, account: AccountId, ids: &RenamedMailboxes, cx: &mut Context<Self>) {
        let Some(folder) = self.folder_mut(account) else { return };
        if let Some(new) = ids.get(&folder.mailbox_id) {
            folder.mailbox_id.clone_from(new);
            // The messages have new ids, too.
            self.refresh_account(account, cx);
        }
    }

    /// New folder data from a sync, for the unread count and move targets.
    pub fn set_mailboxes(&mut self, account: AccountId, mailboxes: Vec<Mailbox>, cx: &mut Context<Self>) {
        let (unified, options, searching) = (self.unified, self.options, self.searching.is_some());
        let Some(folder) = self.folder_mut(account) else { return };
        folder.mailboxes = mailboxes;
        // The folders of an account that was just added come after it.
        let inbox = inbox(&folder.mailboxes).map(|inbox| inbox.id.clone()).unwrap_or_default();
        if unified && inbox != folder.mailbox_id {
            folder.mailbox_id = inbox;
            if !searching {
                folder.read_cache(options, cx);
                self.refresh_account(account, cx);
            }
        }
        cx.notify();
    }

    /// Something in the account was snoozed, or came back. The rest of the
    /// list stays.
    pub fn follow_snoozes(&mut self, account: AccountId, cx: &mut Context<Self>) {
        let (options, searching) = (self.options, self.searching.is_some());
        if let Some(folder) = self.folder_mut(account).filter(|_| !searching) {
            if folder.waiting.is_some() { folder.read_snoozed(cx) } else { folder.apply_snoozes(options, cx) }
        }
        cx.notify();
    }

    /// Shows the list as the cache has it, for conversations that did not
    /// leave the folder after all, and loads it again.
    pub fn bring_back(&mut self, account: AccountId, cx: &mut Context<Self>) {
        let (options, searching) = (self.options, self.searching.is_some());
        if let Some(folder) = self.folder_mut(account).filter(|_| !searching) {
            folder.read_cache(options, cx);
        }
        self.refresh_account(account, cx);
    }

    /// Fetches the newest conversations from the server.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let accounts: Vec<AccountId> = self.accounts().map(|account| account.id).collect();
        for account in accounts {
            self.refresh_account(account, cx);
        }
    }

    /// Loads the list of the accounts again where that failed.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        for account in self.failed_accounts() {
            self.refresh_account(account, cx);
        }
    }

    /// Fetches the newest conversations of one account from its server.
    pub fn refresh_account(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let contacts = cx.global::<AppState>().core.cached_contacts(id);
        let contacts = toast::stored(contacts, cx);
        let Some(folder) = self.folder_mut(id) else { return };
        if let Some(contacts) = contacts {
            folder.contacts = contacts;
        }
        if self.searching.is_some() {
            self.search_account(id, false, cx);
            return;
        }
        if self.snoozed {
            return self.follow_snoozes(id, cx);
        }
        self.refresh_pinned(id, cx);
        let options = self.options;
        let Some(folder) = self.folder_mut(id) else { return };
        if folder.mailbox_id.is_empty() {
            self.find_inbox(id, cx);
            return;
        }
        let (account, mailbox) = (folder.account.clone(), folder.mailbox_id.clone());
        let limit = folder.limit.min(MAX_REFRESH);
        let older_pages = folder.older_pages;
        let asked = Instant::now();
        // One more than shown tells whether older ones follow. Those that are
        // leaving the folder may still be among them, and what is snoozed is.
        let core = cx.global::<AppState>().core.clone();
        let snoozed = toast::stored(core.snoozed_count(id, &mailbox), cx).unwrap_or_default();
        let hidden = core.leaving_count(id, &mailbox) + snoozed;
        let shown = mailbox.clone();
        cx.core_task(
            move |core| async move { core.list_mailbox(&account, &mailbox, options, limit + 1 + hidden).await },
            move |this, result, cx| {
                // Ignore a listing for a search or for other options, or one
                // older than the last page loaded at the end.
                if this.searching.is_some() || this.options != options {
                    return;
                }
                let current =
                    |folder: &&mut ShownFolder| folder.older_pages == older_pages && folder.mailbox_id == shown;
                let Some(folder) = this.folder_mut(id).filter(current) else { return };
                folder.loading = false;
                match result {
                    Ok(listing) => {
                        let core = &cx.global::<AppState>().core;
                        if options.filter == QuickFilter::All {
                            core.note_gone(id, &shown, asked, &listing);
                        }
                        let listing = core.without_leaving(id, Some(&shown), asked, listing);
                        let more = folder.set_listing(listing, limit, cx);
                        folder.apply_snoozes(options, cx);
                        // A page loading at the end goes on and is added
                        // below this listing when it comes.
                        if folder.older != Older::Loading {
                            folder.older = if more { Older::Maybe } else { Older::None };
                        }
                        folder.limit = limit.max(PAGE_SIZE);
                        folder.error = None;
                        this.error = None;
                    }
                    Err(error) => folder.error = Some(load_error("mail list", &error, cx)),
                }
                cx.notify();
            },
        );
    }

    /// Asks for the folders of an account whose inbox is not known yet.
    fn find_inbox(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let Some(folder) = self.folder_mut(id) else { return };
        let account = folder.account.clone();
        cx.core_task(
            move |core| async move { core.sync_mailboxes(&account).await },
            move |this, result, cx| {
                let Some(folder) = this.folder_mut(id) else { return };
                match result {
                    Ok(mailboxes) => {
                        folder.error = None;
                        // Without an inbox there is nothing to wait for.
                        folder.loading = inbox(&mailboxes).is_some();
                        this.set_mailboxes(id, mailboxes, cx);
                    }
                    Err(error) => {
                        folder.loading = false;
                        folder.error = Some(load_error("folders", &error, cx));
                    }
                }
                cx.notify();
            },
        );
    }

    /// Asks the server for the pinned conversations of the mailbox,
    /// however old they are.
    fn refresh_pinned(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let grouped = self.options.grouped;
        let Some(folder) = self.folder_mut(id).filter(|folder| !folder.mailbox_id.is_empty()) else { return };
        let (account, mailbox) = (folder.account.clone(), folder.mailbox_id.clone());
        let shown = mailbox.clone();
        let asked = Instant::now();
        cx.core_task(
            move |core| async move { core.list_pinned(&account, &mailbox, grouped).await },
            move |this, result, cx| {
                if this.searching.is_some() || this.options.grouped != grouped {
                    return;
                }
                let Some(folder) = this.folder_mut(id).filter(|folder| folder.mailbox_id == shown) else { return };
                match result {
                    Ok(pinned) => {
                        let core = &cx.global::<AppState>().core;
                        let mut pinned = core.without_leaving(id, Some(&shown), asked, pinned);
                        folder.hide_snoozed(&mut pinned, cx);
                        folder.pinned = pinned;
                    }
                    // The list itself reports what fails; the pinned ones
                    // stay as the cache had them.
                    Err(error) => tracing::debug!(%error, "could not list the pinned conversations"),
                }
                cx.notify();
            },
        );
    }

    /// The accounts whose older conversations come next in the list.
    fn next_older(&self) -> Vec<&ShownFolder> {
        if self.unified {
            return parts_to_continue(&self.parts()).into_iter().map(|part| &self.folders[part]).collect();
        }
        self.folders.iter().filter(|folder| folder.older != Older::None).collect()
    }

    /// Whether older conversations can be loaded below the list.
    pub fn older(&self) -> Older {
        let next = self.next_older();
        if next.iter().any(|folder| folder.older == Older::Loading) {
            Older::Loading
        } else if next.is_empty() {
            Older::None
        } else {
            Older::Maybe
        }
    }

    /// Loads the next page of older conversations below the list, once
    /// it is scrolled to its end.
    pub fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.searching.is_some() {
            return;
        }
        let next = self.next_older().into_iter().filter(|folder| folder.older == Older::Maybe && !folder.loading);
        let next: Vec<AccountId> = next.map(|folder| folder.account.id).collect();
        for account in next {
            self.load_older_of(account, cx);
        }
    }

    fn load_older_of(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let options = self.options;
        let Some(folder) = self.folder_mut(id) else { return };
        folder.older = Older::Loading;
        let (account, mailbox) = (folder.account.clone(), folder.mailbox_id.clone());
        let (shown, position) = (mailbox.clone(), folder.position());
        let asked = Instant::now();
        cx.notify();
        cx.core_task(
            move |core| async move { core.list_more(&account, &mailbox, options, position, PAGE_SIZE).await },
            move |this, result, cx| {
                // The list changed meanwhile (search, other options, refresh).
                if this.options != options || this.searching.is_some() {
                    return;
                }
                let last = this.last_row();
                let waiting = |folder: &&mut ShownFolder| folder.older == Older::Loading && folder.mailbox_id == shown;
                let Some(folder) = this.folder_mut(id).filter(waiting) else { return };
                match result {
                    Ok(page) => {
                        folder.older = if page.len() >= PAGE_SIZE { Older::Maybe } else { Older::None };
                        let core = &cx.global::<AppState>().core;
                        let mut page = core.without_leaving(id, Some(&shown), asked, page);
                        let hidden = folder.hide_snoozed(&mut page, cx);
                        folder.hidden.extend(hidden);
                        folder.add_page(page, options.grouped);
                        folder.limit = folder.listing.len().max(PAGE_SIZE);
                        folder.older_pages += 1;
                        this.keep_last_row(last);
                    }
                    Err(error) => {
                        folder.older = Older::Maybe;
                        folder.error = Some(load_error("mail list", &error, cx));
                    }
                }
                cx.notify();
            },
        );
    }

    /// The row the list ends with, and its place.
    fn last_row(&self) -> Option<(usize, String)> {
        let rows = self.list_rows();
        rows.last().filter(|row| !row.pinned).map(|row| (rows.len() - 1, self.row_key(row)))
    }

    /// A page added at the end may have messages that belong above some that
    /// were there. The row the list ended with stays where it is on screen.
    fn keep_last_row(&mut self, last: Option<(usize, String)>) {
        let Some((before, key)) = last else { return };
        let at = self.list_rows().iter().position(|row| self.row_key(row) == key);
        if at.is_some_and(|at| at != before)
            && let Some(rows) = self.list_scroll.bounds_for_item(0)
        {
            self.keep_place = Some((key, rows.size.height));
        }
    }
}
