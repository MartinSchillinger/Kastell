//! Mail: folders, lists, conversations, sending, search and push.

use std::path::PathBuf;

use super::*;
use crate::backend::MailboxMove;
use crate::backend::imap::convert::MessageRef;
use crate::model::{MailboxPlace, MailboxSpot, RenamedMailboxes, check_place, mailbox};
use crate::richtext::{Image, MAX_IMAGE_WIDTH};

/// How many conversations of a folder are loaded after it was created again.
const RELOAD: usize = 50;

/// How long writing waits for the server's sender identities if those of the
/// last time are known.
const IDENTITIES_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The folders of an account after one was renamed or moved.
#[derive(Debug, Clone)]
pub struct ChangedMailboxes {
    pub mailboxes: Vec<Mailbox>,
    /// The ids that changed with it.
    pub ids: RenamedMailboxes,
}

/// What a search of the messages of an account found.
#[derive(Debug, Default)]
pub struct MailSearch {
    /// Newest first.
    pub entries: Vec<ListingEntry>,
    /// Why the entries are only those on this device, if they are.
    pub incomplete: Option<Error>,
}

impl Kastell {
    /// The cached folders. The unread count of the inbox leaves out what is
    /// snoozed.
    pub fn cached_mailboxes(&self, account: AccountId) -> Result<Vec<Mailbox>> {
        let mailboxes = self.reads().mailboxes(account)?;
        self.without_snoozed_unread(account, mailboxes)
    }

    /// Fetches the mailboxes from the server and updates the cache.
    pub async fn sync_mailboxes(&self, account: &Account) -> Result<Vec<Mailbox>> {
        if !account.has_mail() {
            return Ok(Vec::new());
        }
        /// So that a user who moves one folder after the other does not
        /// keep a sync from ever ending.
        const ATTEMPTS: usize = 3;
        let mut attempt = 1;
        loop {
            let before = self.folder_changes(account.id);
            let mailboxes = self.mail(account).await?.mailboxes().await?;
            let store = self.store();
            // The list may be from before a change that is done by now.
            if self.folder_changes(account.id) == before || attempt == ATTEMPTS {
                store.replace_mailboxes(account.id, &mailboxes)?;
                drop(store);
                return self.cached_mailboxes(account.id);
            }
            drop(store);
            attempt += 1;
        }
    }

    /// Read and counted up while holding the store, like the list itself.
    fn folder_changes(&self, account: AccountId) -> u64 {
        self.folder_changes.lock().expect("folder changes").get(&account).copied().unwrap_or_default()
    }

    /// The cached conversations of a mailbox, for instant display.
    pub fn cached_listing(&self, account: AccountId, mailbox_id: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        self.reads().listing(account, mailbox_id, limit)
    }

    /// The cached list of a mailbox in a view (quick filter, grouping), for
    /// showing it at once while [`Self::list_mailbox`] asks the server: the
    /// view's own list as last loaded, or else the default list narrowed to
    /// the view.
    pub fn cached_view(
        &self,
        account: AccountId,
        mailbox_id: &str,
        options: crate::list_view::ListOptions,
        limit: usize,
    ) -> Result<Vec<ListingEntry>> {
        let reads = self.reads();
        let mut listing = match options.cache_key(mailbox_id) {
            Some(key) if !options.is_default() => reads.listing(account, &key, limit)?,
            _ => Vec::new(),
        };
        if listing.is_empty() {
            listing = reads.listing(account, mailbox_id, limit)?;
        }
        // Messages read or unflagged since the list was saved leave it.
        listing.retain(|e| options.matches(&e.email));
        if !options.grouped {
            listing.iter_mut().for_each(|e| e.thread_size = 1);
        }
        Ok(listing)
    }

    /// Fetches the newest conversations of a mailbox and updates the cache.
    pub async fn sync_listing(&self, account: &Account, mailbox_id: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        let options = crate::list_view::ListOptions::default();
        let page = self.mail(account).await?.list(mailbox_id, &options, limit).await?;
        self.save_page(account.id, mailbox_id, &page).await?;
        self.reads().listing(account.id, mailbox_id, limit)
    }

    /// Creates a folder, at the top or inside another one, and returns the
    /// updated folders with the id of the new one.
    pub async fn create_mailbox(
        &self,
        account: &Account,
        name: &str,
        parent_id: Option<&str>,
    ) -> Result<(String, Vec<Mailbox>)> {
        let id = self.mail(account).await?.create_mailbox(name.trim(), parent_id).await?;
        Ok((id, self.sync_mailboxes(account).await?))
    }

    /// Renames a folder. Folders with a role (inbox, trash, …) keep their name.
    pub async fn rename_mailbox(&self, account: &Account, id: &str, name: &str) -> Result<ChangedMailboxes> {
        self.check_user_mailbox(account, id)?;
        let name = name.trim();
        let ids = self.mail(account).await?.rename_mailbox(id, name).await?;
        let new = ids.get(id).map_or(id, String::as_str).to_owned();
        self.mailboxes_changed(account, ids, &[], |mailboxes| {
            if let Some(mailbox) = mailboxes.iter_mut().find(|m| m.id == new) {
                mailbox.name = name.to_owned();
            }
        })
    }

    /// Moves a folder with everything in it into another one or to the top,
    /// or changes its place among the folders next to it. The order is kept
    /// on the server if it can, and else on this device.
    pub async fn move_mailbox(&self, account: &Account, id: &str, place: &MailboxPlace) -> Result<ChangedMailboxes> {
        let before = self.cached_mailboxes(account.id)?;
        check_place(&before, id, place)?;
        let mut after = before.clone();
        mailbox::place(&mut after, id, place);
        let find = |list: &[Mailbox]| list.iter().find(|m| m.id == id).cloned();
        let (Some(old), Some(new)) = (find(&before), find(&after)) else {
            return Err(Error::MissingMailbox(id.to_owned()));
        };
        let moves = old.parent_id != new.parent_id;
        let ids = |list: &[Mailbox]| list.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        if !moves && ids(&before) == ids(&after) {
            return Ok(ChangedMailboxes { mailboxes: before, ids: RenamedMailboxes::new() });
        }
        let places = |list: &[Mailbox]| list.iter().map(|m| (m.id.clone(), m.placed)).collect::<BTreeMap<_, _>>();
        let old_places = places(&before);
        let order: Vec<(String, Option<u32>)> =
            places(&after).into_iter().filter(|(id, place)| old_places.get(id) != Some(place)).collect();

        let mut ids = RenamedMailboxes::new();
        let mut kept_here = order;
        // Without a connection the order can still change where Kastell
        // keeps it itself.
        if moves || (account.is_jmap() && !account.is_shared()) {
            let mail = self.mail(account).await?;
            let on_server = if mail.capabilities().folder_order { std::mem::take(&mut kept_here) } else { Vec::new() };
            let parent = moves.then_some((old.parent_id.as_deref(), new.parent_id.as_deref()));
            ids = mail.move_mailbox(MailboxMove { id, parent, order: &on_server }).await?;
        }
        let new_id = |id: &String| ids.get(id).unwrap_or(id).clone();
        let kept_here: Vec<_> = kept_here.iter().map(|(id, place)| (new_id(id), *place)).collect();
        let place = MailboxPlace {
            parent: place.parent.as_ref().map(new_id),
            spot: match &place.spot {
                MailboxSpot::Before(next) => MailboxSpot::Before(new_id(next)),
                spot => spot.clone(),
            },
        };
        let id = new_id(&id.to_owned());
        self.mailboxes_changed(account, ids, &kept_here, |mailboxes| mailbox::place(mailboxes, &id, &place))
    }

    /// Brings the cache up to date after the server renamed or moved a
    /// folder, without asking it for all of them again.
    fn mailboxes_changed(
        &self,
        account: &Account,
        ids: RenamedMailboxes,
        order: &[(String, Option<u32>)],
        change: impl FnOnce(&mut Vec<Mailbox>),
    ) -> Result<ChangedMailboxes> {
        // Messages have the name of their folder in their id where the
        // folder has a new one. They are loaded again when they are needed.
        let gone: Vec<String> = if ids.is_empty() {
            Vec::new()
        } else {
            let known = self.reads().email_ids(account.id)?;
            known.into_iter().filter(|id| MessageRef::parse(id).is_some_and(|m| ids.contains_key(&m.mailbox))).collect()
        };
        self.write_large(|store| {
            *self.folder_changes.lock().expect("folder changes").entry(account.id).or_default() += 1;
            store.change_mailboxes(account.id, &ids, order, change)?;
            store.delete_emails(account.id, &gone)
        })?;
        Ok(ChangedMailboxes { mailboxes: self.cached_mailboxes(account.id)?, ids })
    }

    /// Points the filter rules at the new ids of folders, on servers where
    /// rules name them by their path. Otherwise the mail for them would go
    /// to the old place.
    pub async fn follow_in_filters(&self, account: &Account, ids: &RenamedMailboxes) -> Result<()> {
        if ids.is_empty() || !account.features().filters {
            return Ok(());
        }
        let filters = match self.filters(account).await {
            Ok(filters) => filters,
            // The server has no rules.
            Err(Error::MissingCapability(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let mailboxes = self.cached_mailboxes(account.id)?;
        let mut rules = filters.rules.clone();
        let mut changed = false;
        for target in rules.iter_mut().filter_map(|rule| rule.move_to.as_mut()) {
            if let Some(new) = ids.get(&target.id) {
                target.id.clone_from(new);
                if let Some(mailbox) = mailboxes.iter().find(|m| m.id == *new) {
                    target.name.clone_from(&mailbox.name);
                }
                changed = true;
            }
        }
        // Saving rules also turns them on, which is not wanted for those
        // the user or another program turned off.
        if changed && filters.active {
            self.save_filters(account, &rules, &filters).await?;
        }
        Ok(())
    }

    /// Deletes a folder without subfolders. Its messages go to the trash
    /// first, like messages deleted one by one.
    pub async fn delete_mailbox(&self, account: &Account, id: &str) -> Result<Vec<Mailbox>> {
        let mailboxes = self.check_user_mailbox(account, id)?;
        if mailboxes.iter().any(|m| m.parent_id.as_deref() == Some(id)) {
            return Err(Error::NotAllowed(NotAllowed::HasSubfolders));
        }
        let trash = self.mailbox_with_role(account, MailboxRole::Trash).await?;
        self.mail(account).await?.delete_mailbox(id, &trash).await?;
        self.sync_mailboxes(account).await
    }

    /// Marks every unread message of a folder as read; returns how many.
    pub async fn mark_mailbox_read(&self, account: &Account, id: &str) -> Result<usize> {
        let ids = self.mail(account).await?.mark_mailbox_read(id).await?;
        if !ids.is_empty() {
            let store = self.store();
            for email in &ids {
                store.update_email(account.id, email, |e| {
                    e.keywords.insert(keyword::SEEN.into(), true);
                })?;
            }
        }
        Ok(ids.len())
    }

    /// The cached folders, if `id` is one the user made (no role).
    pub(super) fn check_user_mailbox(&self, account: &Account, id: &str) -> Result<Vec<Mailbox>> {
        let mailboxes = self.cached_mailboxes(account.id)?;
        match mailboxes.iter().find(|m| m.id == id) {
            Some(m) if m.role.is_none() => Ok(mailboxes),
            Some(_) => Err(Error::NotAllowed(NotAllowed::SystemFolder)),
            None => Err(Error::MissingMailbox(id.to_owned())),
        }
    }

    /// The content of an attachment.
    pub async fn download_attachment(
        &self,
        account: &Account,
        blob_id: &str,
        media_type: &str,
        name: &str,
    ) -> Result<Vec<u8>> {
        self.mail(account).await?.download(blob_id, media_type, name).await
    }

    /// The source of a message: its raw form, header fields and HTML.
    pub async fn message_source(&self, account: &Account, email: &Email) -> Result<crate::source::MessageSource> {
        let raw = self.mail(account).await?.download(&email.blob_id, "message/rfc822", "message.eml").await?;
        Ok(crate::source::MessageSource::parse(&raw))
    }

    /// A mailbox listed with quick filter or without grouping. Every view
    /// keeps its list in the cache, for [`Self::cached_view`]; the pinned
    /// messages only keep the messages.
    pub async fn list_mailbox(
        &self,
        account: &Account,
        mailbox_id: &str,
        options: crate::list_view::ListOptions,
        limit: usize,
    ) -> Result<Vec<ListingEntry>> {
        if options.is_default() {
            return self.sync_listing(account, mailbox_id, limit).await;
        }
        let page = self.mail(account).await?.list(mailbox_id, &options, limit).await?;
        match options.cache_key(mailbox_id) {
            Some(key) => self.save_page(account.id, &key, &page).await?,
            None => self.save_emails(account.id, &page.emails, false).await?,
        }
        Ok(page
            .emails
            .into_iter()
            .map(|email| {
                let thread_size =
                    if options.grouped { page.thread_sizes.get(&email.thread_id).copied().unwrap_or(1) } else { 1 };
                ListingEntry { email, thread_size }
            })
            .collect())
    }

    /// The cached pinned conversations of a mailbox (or pinned messages,
    /// when the list shows every message on its own), newest first, for
    /// showing them at once while [`Self::list_pinned`] asks the server.
    pub fn cached_pinned(&self, account: AccountId, mailbox_id: &str, grouped: bool) -> Result<Vec<ListingEntry>> {
        let mut entries = self.reads().pinned(account, mailbox_id)?;
        if grouped {
            let mut seen = std::collections::HashSet::new();
            entries.retain(|e| seen.insert(e.email.thread_id.clone()));
        } else {
            entries.iter_mut().for_each(|e| e.thread_size = 1);
        }
        Ok(entries)
    }

    /// The pinned conversations of a mailbox (or pinned messages, when the
    /// list shows every message on its own), newest first, however old.
    pub async fn list_pinned(&self, account: &Account, mailbox_id: &str, grouped: bool) -> Result<Vec<ListingEntry>> {
        let options = crate::list_view::ListOptions { filter: crate::list_view::QuickFilter::Pinned, grouped };
        self.list_mailbox(account, mailbox_id, options, crate::list_view::PINNED_LIMIT).await
    }

    /// The cached conversation with all its bodies, for showing it at once
    /// while [`Self::open_thread`] asks the server. Empty if any message of
    /// it is only known by its summary.
    pub fn cached_thread(&self, account: AccountId, thread_id: &str) -> Result<Vec<Email>> {
        self.reads().thread(account, thread_id)
    }

    /// The next page of a mailbox listing, from `position` on, for a list
    /// scrolled to its end. The cached list of the view keeps it.
    pub async fn list_more(
        &self,
        account: &Account,
        mailbox_id: &str,
        options: crate::list_view::ListOptions,
        position: usize,
        limit: usize,
    ) -> Result<Vec<ListingEntry>> {
        let page = self.mail(account).await?.list_from(mailbox_id, &options, position, limit).await?;
        match options.cache_key(mailbox_id) {
            Some(key) => self.save_page(account.id, &key, &page).await?,
            None => self.save_emails(account.id, &page.emails, false).await?,
        }
        Ok(page
            .emails
            .into_iter()
            .map(|email| {
                let thread_size =
                    if options.grouped { page.thread_sizes.get(&email.thread_id).copied().unwrap_or(1) } else { 1 };
                ListingEntry { email, thread_size }
            })
            .collect())
    }

    /// Loads a conversation with bodies. Falls back to the cache when the
    /// server cannot be reached.
    pub async fn open_thread(&self, account: &Account, thread_id: &str) -> Result<Vec<Email>> {
        let fetched = match self.mail(account).await {
            Ok(mail) => mail.thread(thread_id).await,
            Err(e) => Err(e),
        };
        match fetched {
            Ok(emails) => {
                self.save_emails(account.id, &emails, true).await?;
                self.learn_autocrypt(&emails);
                Ok(emails)
            }
            Err(error) => {
                let cached = self.reads().thread(account.id, thread_id)?;
                if cached.is_empty() { Err(error) } else { Ok(cached) }
            }
        }
    }

    /// Marks emails as read or unread on the server and in the cache.
    pub async fn set_read(&self, account: &Account, email_ids: &[String], read: bool) -> Result<()> {
        let changed = self.mail(account).await?.set_keyword(email_ids, keyword::SEEN, read).await;
        self.or_reload(account, changed).await?;
        let store = self.store();
        for id in email_ids {
            store.update_email(account.id, id, |email| {
                if read {
                    email.keywords.insert(keyword::SEEN.into(), true);
                } else {
                    email.keywords.remove(keyword::SEEN);
                }
            })?;
        }
        Ok(())
    }

    /// The sender identities of an account. Stalwart creates one per
    /// address. IMAP servers keep none, so Kastell keeps them on this device,
    /// starting with one for the account's address; whether the SMTP server
    /// accepts another address as sender is up to it.
    pub async fn identities(&self, account: &Account) -> Result<Vec<Identity>> {
        if let Some(shared) = &account.shared {
            // Mail from someone else's folders is written as the user.
            let parent = self.reads().account(shared.parent)?.ok_or(Error::Unauthorized)?;
            return Box::pin(self.identities(&parent)).await;
        }
        if account.features().server_identities {
            let identities = self.connect(account).await?.identities().await?;
            if let Err(error) = self.store().save_server_identities(account.id, &identities) {
                // Nothing is lost: they are asked for again.
                tracing::warn!(%error, "could not keep the sender identities");
            }
            return Ok(identities);
        }
        if !account.has_mail() {
            return Ok(Vec::new());
        }
        let store = self.store();
        let mut identities = store.local_identities(account.id)?;
        if identities.is_empty() {
            let default = local_default_identity(account, "");
            store.save_local_identity(account.id, &default)?;
            identities.push(default);
        }
        Ok(identities)
    }

    /// The sender identities to write a message with. Writing also works
    /// without the server: then they are those it had last, or one for the
    /// account's address.
    pub async fn sender_identities(&self, account: &Account) -> Result<Vec<Identity>> {
        if let Some(shared) = &account.shared {
            let parent = self.reads().account(shared.parent)?.ok_or(Error::Unauthorized)?;
            return Box::pin(self.sender_identities(&parent)).await;
        }
        if !account.features().server_identities {
            return self.identities(account).await;
        }
        let known = self.reads().server_identities(account.id)?;
        let asked = self.identities(account);
        let asked = match known.is_empty() {
            true => asked.await,
            // The user waits to write.
            false => tokio::time::timeout(IDENTITIES_WAIT, asked)
                .await
                .unwrap_or_else(|_| Err(Error::Io(std::io::ErrorKind::TimedOut.into()))),
        };
        match asked {
            Ok(identities) => Ok(identities),
            Err(error) => {
                tracing::info!(%error, "writing with the sender identities of this device");
                let unknown = || Identity { id: String::new(), ..local_default_identity(account, "") };
                Ok(if known.is_empty() { vec![unknown()] } else { known })
            }
        }
    }

    /// A draft begun without the server may not know its identity there yet.
    async fn with_identity(&self, account: &Account, draft: &mut Draft) -> Result<()> {
        if !account.features().server_identities || !draft.identity_id.is_empty() {
            return Ok(());
        }
        let own = draft.from.as_ref().map(|from| from.email.to_ascii_lowercase()).unwrap_or_default();
        let identities = self.identities(account).await?;
        let identity = identities.iter().find(|identity| identity.email.to_ascii_lowercase() == own);
        // Without one the server refuses the message, and the user hears why:
        // Kastell does not choose another sender.
        let Some(identity) = identity else { return Ok(()) };
        draft.identity_id = identity.id.clone();
        if let Some(from) = &mut draft.from
            && from.name.is_none()
        {
            *from = identity.address();
        }
        Ok(())
    }

    /// Creates a sender identity; its id is chosen here.
    pub async fn create_identity(&self, account: &Account, identity: &Identity) -> Result<Identity> {
        if account.features().server_identities {
            return self.connect(account).await?.create_identity(identity).await;
        }
        EmailAddress::parse(&identity.email)?;
        // Make sure the default exists before the first added one.
        self.identities(account).await?;
        let saved = Identity { id: uuid::Uuid::new_v4().to_string(), may_delete: true, ..identity.clone() };
        self.store().save_local_identity(account.id, &saved)?;
        Ok(saved)
    }

    /// Updates a sender identity. `seen` is the version the change is based
    /// on: if there is another one by now, nothing is written and the error
    /// is [`Error::ChangedElsewhere`]. Returns the version afterwards, which
    /// is `seen` for the next change.
    pub async fn update_identity(&self, account: &Account, identity: &Identity, seen: &Identity) -> Result<Identity> {
        if account.features().server_identities {
            return self.connect(account).await?.update_identity(identity, seen).await;
        }
        if self.identities(account).await?.iter().find(|i| i.id == identity.id) != Some(seen) {
            return Err(Error::ChangedElsewhere);
        }
        let saved = Identity { may_delete: identity.id != LOCAL_DEFAULT_IDENTITY, ..identity.clone() };
        self.store().save_local_identity(account.id, &saved)?;
        Ok(saved)
    }

    /// Takes a change of a sender identity back, with `seen` and the result
    /// as in [`Self::update_identity`].
    pub async fn undo_identity(&self, account: &Account, before: &Identity, seen: &Identity) -> Result<Identity> {
        match self.update_identity(account, before, seen).await {
            // An earlier try got through, only its answer did not.
            Err(Error::ChangedElsewhere) if self.identities(account).await?.contains(before) => Ok(before.clone()),
            result => result,
        }
    }

    /// Creates a deleted sender identity again, with all it had but its id.
    pub async fn undo_delete_identity(&self, account: &Account, deleted: &Identity) -> Result<Identity> {
        let same = |other: &Identity| Identity { id: deleted.id.clone(), ..other.clone() } == *deleted;
        match self.identities(account).await?.into_iter().find(same) {
            // An earlier try got through, only its answer did not.
            Some(again) => Ok(again),
            None => self.create_identity(account, deleted).await,
        }
    }

    /// Deletes a sender identity. `seen` is the version the user knows: if
    /// there is another one by now, nothing is deleted and the error is
    /// [`Error::ChangedElsewhere`].
    pub async fn delete_identity(&self, account: &Account, seen: &Identity) -> Result<()> {
        if account.features().server_identities {
            return self.connect(account).await?.delete_identity(seen).await;
        }
        if seen.id == LOCAL_DEFAULT_IDENTITY {
            return Err(Error::NotAllowed(NotAllowed::OwnAddress));
        }
        if !self.identities(account).await?.contains(seen) {
            return Err(Error::ChangedElsewhere);
        }
        self.store().delete_local_identity(account.id, &seen.id)
    }

    /// The id of the mailbox with a role, from the cache or the server.
    pub async fn mailbox_with_role(&self, account: &Account, role: MailboxRole) -> Result<String> {
        let find = |list: &[Mailbox]| list.iter().find(|m| m.role.as_ref() == Some(&role)).map(|m| m.id.clone());
        if let Some(id) = find(&self.cached_mailboxes(account.id)?) {
            return Ok(id);
        }
        let synced = self.sync_mailboxes(account).await?;
        find(&synced).ok_or_else(|| Error::MissingMailbox(format!("{role:?}").to_lowercase()))
    }

    /// Saves a draft on the server and returns its new id. The server gets
    /// the draft of an encrypted message encrypted as well.
    pub async fn save_draft(&self, account: &Account, draft: &Draft) -> Result<String> {
        let drafts = self.mailbox_with_role(account, MailboxRole::Drafts).await?;
        if draft.encrypt {
            let raw = self.encrypted_draft(account, draft).await?;
            return self.mail(account).await?.save_raw_draft(raw, draft, &drafts).await;
        }
        let draft = self.with_files_on_server(account, draft).await?;
        let saved = self.mail(account).await?.save_draft(&draft, &drafts).await;
        if saved.is_err() {
            forget_server_copies(&draft);
        }
        saved
    }

    /// The draft for a server that builds the message itself: it gets the
    /// attachments that only this session has so far.
    async fn with_files_on_server(&self, account: &Account, draft: &Draft) -> Result<Draft> {
        let mut draft = draft.clone();
        if !account.is_jmap() {
            return Ok(draft);
        }
        for attachment in &mut draft.attachments {
            // Also files the server had once: it may have deleted them since
            // the draft was saved encrypted.
            let Some(data) = attachment.file.content() else { continue };
            let on_server = match attachment.file.server_copy() {
                Some(blob) => blob,
                None => {
                    let blob = self.mail(account).await?.upload(data.to_vec(), &attachment.media_type).await?.blob_id;
                    attachment.file.set_server_copy(Some(blob.clone()));
                    blob
                }
            };
            attachment.blob_id = on_server;
        }
        Ok(draft)
    }

    /// Deletes a saved draft.
    pub async fn discard_draft(&self, account: &Account, draft_id: &str) -> Result<()> {
        let destroyed = self.mail(account).await?.destroy_emails(&[draft_id.to_owned()]).await;
        self.or_reload(account, destroyed).await
    }

    /// Takes a file as an attachment without giving it to a server: for
    /// messages that are to be encrypted, and for servers without a place
    /// for it. It goes there with the message.
    pub async fn attach_file_here(&self, path: &std::path::Path) -> Result<Attachment> {
        let (data, name, media_type) = read_file(path).await?;
        Ok(Attachment::from_data(data, name, media_type))
    }

    /// Which dropped or chosen files an HTML message can show as images in
    /// its text, by what is in them. Folders are neither: nobody can attach
    /// them.
    pub async fn sort_files(&self, paths: Vec<PathBuf>) -> SortedFiles {
        let mut sorted = SortedFiles::default();
        for path in paths {
            let kind = match file_kind(&path).await {
                Ok(kind) => kind,
                // Attaching it says what is wrong with it.
                Err(_) => FileKind::Other,
            };
            match kind {
                FileKind::Folder => sorted.folders.push(path),
                FileKind::Image => sorted.images.push(path),
                FileKind::Other => sorted.others.push(path),
            }
        }
        sorted
    }

    /// Takes an image as a part of the message that its text shows, with
    /// the [`Image`] to put there. It goes to the server with the message.
    pub async fn embed_file(&self, path: &std::path::Path) -> Result<(Attachment, Image)> {
        let (data, name, _) = read_file(path).await?;
        let media_type = embeddable_type(&data).filter(|_| data.len() as u64 <= crate::html::MAX_INLINE_IMAGE);
        let media_type = media_type.ok_or_else(|| {
            Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{name} is no image for the text")))
        })?;
        let width = imagesize::blob_size(&data).ok().map(|size| size.width.min(MAX_IMAGE_WIDTH as usize) as u32);
        let cid = format!("{}@kastell", uuid::Uuid::new_v4());
        let image = Image { cid: cid.clone(), alt: name.clone(), width: width.filter(|w| *w > 0) };
        Ok((Attachment { cid: Some(cid), ..Attachment::from_data(data, name, media_type) }, image))
    }

    /// Uploads a file from disk as an attachment, if the server can keep it.
    pub async fn attach_file(&self, account: &Account, path: &std::path::Path) -> Result<Attachment> {
        if !account.is_jmap() {
            return self.attach_file_here(path).await;
        }
        let (data, name, media_type) = read_file(path).await?;
        let blob = self.mail(account).await?.upload(data, media_type).await?;
        Ok(Attachment::new(blob.blob_id, name, media_type, blob.size))
    }

    /// Lets a draft share the files that other copies of it have in memory,
    /// for example one that is still being saved. Call it for a draft that
    /// is opened and after adding attachments.
    pub fn share_files(&self, account: &Account, draft: &mut Draft) {
        self.files.share(account.id, draft);
    }

    /// How many bytes of attachments drafts have in memory.
    pub fn attachments_in_memory(&self) -> u64 {
        self.files.bytes()
    }

    /// Sends a message, held back for `undo_secs` seconds: by the server
    /// where it can, or else by Kastell, which has to run a
    /// [`SyncEngine`](crate::sync::SyncEngine) for that. Signed or encrypted
    /// drafts are built locally and sent as they are.
    pub async fn send(&self, account: &Account, draft: &Draft, undo_secs: u32) -> Result<SentMessage> {
        let _busy = self.outbox.begin_sending();
        let drafts = self.mailbox_with_role(account, MailboxRole::Drafts).await?;
        let sent = self.mailbox_with_role(account, MailboxRole::Sent).await?;
        let mut draft = draft.clone();
        self.with_identity(account, &mut draft).await?;
        draft.autocrypt = self.autocrypt_header(account, &draft);
        let draft = &draft;
        let raw = match draft.sign || draft.encrypt {
            true => Some(self.protected_message(account, draft).await?),
            false => None,
        };
        let prepared;
        let draft = match &raw {
            Some(_) => draft,
            None => {
                prepared = self.with_files_on_server(account, draft).await?;
                &prepared
            }
        };
        let mail = self.mail(account).await?;
        if undo_secs > 0 && !mail.capabilities().server_undo_send {
            return self.outbox.hold(account.id, &*mail, raw, draft, &drafts, undo_secs).await;
        }
        match raw {
            Some(raw) => mail.send_raw(raw, draft, &drafts, &sent, undo_secs).await,
            None => {
                let sent = mail.send(draft, &drafts, &sent, undo_secs).await;
                if sent.is_err() {
                    forget_server_copies(draft);
                }
                sent
            }
        }
    }

    /// Undoes sending while the message is still held back. It is back in drafts afterwards.
    pub async fn cancel_send(&self, account: &Account, sent: &SentMessage) -> Result<()> {
        if let Some(taken_back) = self.outbox.take_back(sent) {
            return taken_back;
        }
        let drafts = self.mailbox_with_role(account, MailboxRole::Drafts).await?;
        let sent_box = self.mailbox_with_role(account, MailboxRole::Sent).await?;
        self.mail(account).await?.cancel_send(sent, &drafts, &sent_box).await
    }

    /// Searches the local index of an account: instant and offline, but
    /// only mail Kastell has cached. Conversations come newest first.
    pub fn search_local(&self, account: AccountId, text: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        let query = crate::search::Query::parse(text);
        // Several messages of one conversation may match; ask for more rows.
        let store = self.reads();
        let hits = store.search_emails(&query, Some(&[account]), limit.saturating_mul(4))?;
        let mut entries: Vec<ListingEntry> = Vec::new();
        for hit in hits {
            if entries.len() == limit {
                break;
            }
            if entries.iter().any(|e| e.email.thread_id == hit.email.thread_id) {
                continue;
            }
            let thread_size = store.thread_size(account, &hit.email.thread_id)?.max(1);
            entries.push(ListingEntry { email: hit.email, thread_size });
        }
        Ok(entries)
    }

    /// Searches the whole account: the local index, completed by the
    /// server with mail Kastell has not cached yet. Without a connection
    /// the local results are all there is. Conversations come newest first.
    pub async fn search(&self, account: &Account, text: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        let found = self.search_completely(account, text, limit).await?;
        match found.incomplete {
            Some(error) if found.entries.is_empty() => Err(error),
            Some(error) => {
                tracing::warn!(%error, "server search failed, showing local results only");
                Ok(found.entries)
            }
            None => Ok(found.entries),
        }
    }

    /// Like [`Self::search`], but says when the server could not complete
    /// the local results.
    pub async fn search_completely(&self, account: &Account, text: &str, limit: usize) -> Result<MailSearch> {
        let query = crate::search::Query::parse(text);
        if query.is_empty() {
            return Ok(MailSearch::default());
        }
        let local = self.search_local(account.id, text, limit)?;
        let server = match self.mail(account).await {
            Ok(mail) => mail.search(&query.words(), limit).await,
            Err(error) => Err(error),
        };
        let mut entries: Vec<ListingEntry> = Vec::new();
        let page = match server {
            Ok(page) => page,
            Err(error) => return Ok(MailSearch { entries: local, incomplete: Some(error) }),
        };
        self.save_emails(account.id, &page.emails, false).await?;
        for email in page.emails {
            let thread_size = page.thread_sizes.get(&email.thread_id).copied().unwrap_or(1);
            entries.push(ListingEntry { email, thread_size });
        }
        let mut local_only: Vec<ListingEntry> =
            local.into_iter().filter(|l| !entries.iter().any(|e| e.email.thread_id == l.email.thread_id)).collect();
        // Without an answer what the server found is still worth showing.
        let incomplete = self.forget_gone(account, &mut local_only).await.err();
        entries.extend(local_only);
        entries.sort_by(|a, b| b.email.received_at.cmp(&a.email.received_at));
        entries.truncate(limit);
        Ok(MailSearch { entries, incomplete })
    }

    /// Checks `found`, which only the local index knows (parts of words,
    /// say): what is gone from the server since the last sync is forgotten.
    async fn forget_gone(&self, account: &Account, found: &mut Vec<ListingEntry>) -> Result<()> {
        while !found.is_empty() {
            let ids: Vec<String> = found.iter().map(|e| e.email.id.clone()).collect();
            let present = match self.mail(account).await?.emails_with_bodies(&ids).await {
                // The server search found what is in the folder now.
                Err(Error::FolderRecreated(folder)) => {
                    self.forget_folder(account.id, &folder)?;
                    found.retain(|e| !e.email.is_in(&folder));
                    continue;
                }
                present => present?,
            };
            let gone: Vec<String> = ids.into_iter().filter(|id| !present.iter().any(|e| &e.id == id)).collect();
            self.save_emails(account.id, &present, true).await?;
            self.write_large(|store| store.delete_emails(account.id, &gone))?;
            found.retain(|e| !gone.contains(&e.email.id));
            break;
        }
        Ok(())
    }

    /// Fetches the bodies of cached messages from the last year that the
    /// search index only knows by their summary, so that their text can be
    /// found offline. JMAP accounts are left alone: there the server search
    /// finds what is not cached. At most `max` messages per call; returns
    /// how many were indexed. Does nothing while a call for the account runs.
    pub async fn fill_search_index(&self, account: &Account, max: usize) -> Result<usize> {
        const BATCH: usize = 25;
        if account.features().server_search
            || !account.has_mail()
            || !self.indexing.lock().expect("indexing mutex poisoned").insert(account.id)
        {
            return Ok(0);
        }
        let result = async {
            let since = jiff::Timestamp::now()
                .checked_sub(jiff::SignedDuration::from_hours(24 * SEARCH_INDEX_DAYS))
                .map(|t| t.to_string())
                .unwrap_or_default();
            let mail = self.mail(account).await?;
            let mut done = 0;
            while done < max {
                let ids = self.reads().emails_without_body(account.id, &since, BATCH.min(max - done))?;
                if ids.is_empty() {
                    break;
                }
                let fetched = mail.emails_for_index(&ids).await?;
                let (whole, partial): (Vec<_>, Vec<_>) = fetched.into_iter().partition(|(_, whole)| *whole);
                let whole: Vec<Email> = whole.into_iter().map(|(email, _)| email).collect();
                let partial: Vec<Email> = partial.into_iter().map(|(email, _)| email).collect();
                let emails: Vec<&Email> = whole.iter().chain(&partial).collect();
                // Messages gone from the server do not come back: forget them,
                // or they would be asked for again and again.
                let missing: Vec<String> =
                    ids.iter().filter(|id| !emails.iter().any(|e| &e.id == *id)).cloned().collect();
                self.write_large(|store| {
                    store.save_emails(account.id, &whole, true)?;
                    store.save_indexed_emails(account.id, &partial)?;
                    store.delete_emails(account.id, &missing)
                })?;
                done += ids.len();
            }
            Ok(done)
        }
        .await;
        self.indexing.lock().expect("indexing mutex poisoned").remove(&account.id);
        result
    }

    /// Makes room in the cache of an account: messages older than
    /// [`SEARCH_INDEX_DAYS`] keep only their text, unless they were opened
    /// in the last [`KEEP_OPENED_DAYS`]. The search still finds them, and
    /// opening one fetches it again. At most `max` messages per call;
    /// returns how many.
    pub async fn trim_cache(&self, account: AccountId, max: usize) -> Result<usize> {
        const STEP: usize = 25;
        let now = jiff::Timestamp::now();
        let before = |days: i64| now.checked_sub(jiff::SignedDuration::from_hours(24 * days)).unwrap_or(now);
        let (received, opened) = (before(SEARCH_INDEX_DAYS).to_string(), before(KEEP_OPENED_DAYS).as_second());
        let mut done = 0;
        while done < max {
            self.db.let_others_go_first().await;
            let trimmed = self.write_large(|store| store.trim_bodies(account, &received, opened, STEP))?;
            done += trimmed;
            if trimmed < STEP {
                break;
            }
        }
        Ok(done)
    }

    /// How many conversations in the local index of the other accounts
    /// match `text`, by account, in sidebar order. Accounts without hits
    /// are left out.
    pub fn search_elsewhere(&self, except: &[AccountId], text: &str) -> Result<Vec<(AccountId, usize)>> {
        let query = crate::search::Query::parse(text);
        let others: Vec<AccountId> =
            self.accounts()?.into_iter().map(|a| a.id).filter(|id| !except.contains(id)).collect();
        let counts = self.reads().count_matches(&query, &others)?;
        Ok(others.into_iter().filter_map(|id| counts.get(&id).map(|count| (id, *count))).collect())
    }

    /// Passes on the result of a change to messages. If their folder was
    /// created again on the server, what the cache holds of it is replaced
    /// by what is there now, before the user hears that nothing was changed.
    pub(super) async fn or_reload<T>(&self, account: &Account, result: Result<T>) -> Result<T> {
        if let Err(Error::FolderRecreated(folder)) = &result {
            self.forget_folder(account.id, folder)?;
            if let Err(error) = self.sync_listing(account, folder, RELOAD).await {
                // The list asks again when it is shown.
                tracing::warn!(%error, "could not load a folder that was created again");
            }
        }
        result
    }

    /// Forgets the cached messages of an IMAP folder.
    fn forget_folder(&self, account: AccountId, folder: &str) -> Result<()> {
        let store = self.store();
        let mut ids = store.email_ids(account)?;
        ids.retain(|id| MessageRef::parse(id).is_some_and(|message| message.mailbox == folder));
        store.delete_emails(account, &ids)
    }

    /// Moves the messages of conversations that are in `from` to `to`.
    /// Messages of the conversation in other mailboxes stay where they are.
    pub async fn move_threads(&self, account: &Account, thread_ids: &[String], from: &str, to: &str) -> Result<()> {
        self.move_members(account, thread_ids, from, to).await.map(drop)
    }

    /// Like [`Self::move_threads`]; returns the messages as they were.
    pub(super) async fn move_members(
        &self,
        account: &Account,
        thread_ids: &[String],
        from: &str,
        to: &str,
    ) -> Result<Vec<Email>> {
        let mail = self.mail(account).await?;
        let moved = async {
            let members = mail.thread_members_in(thread_ids, from).await?;
            self.found_leaving(account.id, from, thread_ids, &members);
            mail.move_emails(&members, from, to).await?;
            Ok(members)
        };
        let members = self.or_reload(account, moved.await).await?;
        self.arrived(account.id, to, &members);
        self.store().remove_from_listing(account.id, from, thread_ids)?;
        Ok(members)
    }

    /// Reports conversations as spam (`junk`) or as not spam: marks their
    /// messages in `from` with `$junk` or `$notjunk` and moves them to the
    /// junk folder or the inbox. The server learns from both.
    pub async fn mark_junk(&self, account: &Account, thread_ids: &[String], from: &str, junk: bool) -> Result<()> {
        let to = self.mailbox_with_role(account, if junk { MailboxRole::Junk } else { MailboxRole::Inbox }).await?;
        let mail = self.mail(account).await?;
        let marked = async {
            let members = mail.thread_members_in(thread_ids, from).await?;
            self.found_leaving(account.id, from, thread_ids, &members);
            mail.mark_junk(&members, from, &to, junk).await?;
            Ok(members)
        };
        let members = self.or_reload(account, marked.await).await?;
        if from != to {
            self.arrived(account.id, &to, &members);
            self.store().remove_from_listing(account.id, from, thread_ids)?;
        }
        Ok(())
    }

    /// Sets or clears a keyword on every message of conversations, for
    /// example `$seen` for read/unread or `$flagged`.
    pub async fn set_threads_keyword(
        &self,
        account: &Account,
        thread_ids: &[String],
        keyword: &str,
        value: bool,
    ) -> Result<Vec<String>> {
        let mail = self.mail(account).await?;
        let members = self.or_reload(account, mail.thread_members(thread_ids).await).await?;
        // Unread applies to the newest message of each conversation only,
        // like other mail apps.
        let ids: Vec<String> = if keyword == keyword::SEEN && !value {
            let newest = |id: &String| members.iter().rfind(|e| e.thread_id == *id).map(|e| e.id.clone());
            thread_ids.iter().filter_map(newest).collect()
        } else {
            members.iter().filter(|e| e.has_keyword(keyword) != value).map(|e| e.id.clone()).collect()
        };
        if !ids.is_empty() {
            self.or_reload(account, mail.set_keyword(&ids, keyword, value).await).await?;
        }
        let store = self.store();
        for id in &ids {
            store.update_email(account.id, id, |email| {
                if value {
                    email.keywords.insert(keyword.to_owned(), true);
                } else {
                    email.keywords.remove(keyword);
                }
            })?;
        }
        Ok(ids)
    }

    /// Brings the email cache up to date with `Email/changes`. Returns the
    /// ids of created, updated and destroyed emails. On the first call, or
    /// when the server cannot calculate the changes, only the current state
    /// is recorded and `reset` is set: callers then reload their listings.
    pub async fn sync_changes(&self, account: &Account) -> Result<SyncOutcome> {
        let lock = self.syncing.lock().expect("sync locks").entry(account.id).or_default().clone();
        let _turn = lock.lock().await;
        self.sync_changes_now(account).await
    }

    async fn sync_changes_now(&self, account: &Account) -> Result<SyncOutcome> {
        if !account.has_mail() {
            return Ok(SyncOutcome::default());
        }
        let mail = self.mail(account).await?;
        let mut outcome = SyncOutcome::default();
        let Some(mut state) = self.store().sync_state(account.id, "Email")? else {
            let current = mail.mail_state().await?;
            self.store().set_sync_state(account.id, "Email", Some(&current))?;
            outcome.reset = true;
            return Ok(outcome);
        };
        loop {
            let Some(changes) = mail.mail_changes(&state, 500).await? else {
                self.store().set_sync_state(account.id, "Email", None)?;
                return Box::pin(self.sync_changes_now(account)).await;
            };
            // The state comes last: if something fails, the next sync asks for
            // the same changes again.
            self.save_emails(account.id, &changes.changed, false).await?;
            self.write_large(|store| {
                store.delete_emails(account.id, &changes.destroyed)?;
                store.set_sync_state(account.id, "Email", Some(&changes.new_state))
            })?;
            outcome.created.extend(changes.changed.iter().filter(|e| changes.created.contains(&e.id)).cloned());
            outcome.changed.extend(changes.changed.into_iter().map(|e| e.id));
            outcome.destroyed.extend(changes.destroyed);
            state = changes.new_state;
            if !changes.has_more {
                return Ok(outcome);
            }
        }
    }

    /// Shares a folder of the account with the user who has the address
    /// `email` (`None` stops sharing), and returns the folders as they are now.
    pub async fn share_mailbox(
        &self,
        account: &Account,
        id: &str,
        email: &str,
        rights: Option<MailboxShare>,
    ) -> Result<Vec<Mailbox>> {
        let principal = self.connect(account).await?.find_principal(email).await?;
        self.set_mailbox_share(account, id, &principal, rights).await
    }

    /// Like [`Self::share_mailbox`], for a principal known by id, for
    /// example to change or end a share in the list of shares.
    pub async fn set_mailbox_share(
        &self,
        account: &Account,
        id: &str,
        principal: &str,
        rights: Option<MailboxShare>,
    ) -> Result<Vec<Mailbox>> {
        if account.is_shared() {
            return Err(Error::NotAllowed(NotAllowed::ForeignFolder));
        }
        self.connect(account).await?.share_mailbox(id, principal, rights).await?;
        self.sync_mailboxes(account).await
    }

    /// Listens for push notifications of an account and reports the
    /// account on `notify` whenever mail, mailboxes, contacts or events
    /// change, and every few minutes as its [`SyncSettings`] say.
    /// Reconnects with growing pauses after errors, and at once when the
    /// account's connection settings change. Ends when `notify` is closed
    /// or the account was removed.
    pub async fn watch(&self, account: Account, notify: tokio::sync::mpsc::UnboundedSender<AccountId>) {
        let id = account.id;
        let mut restarts = self.restarts.subscribe();
        let mut pause = PUSH_RETRY_MIN;
        loop {
            if notify.is_closed() {
                return;
            }
            // Settings may have changed since the last round.
            let account = match self.store().account(id) {
                Ok(Some(account)) => Some(account),
                Ok(None) => return,
                Err(error) => {
                    tracing::warn!(%error, account = %id, "could not read the account to listen for changes");
                    None
                }
            };
            let Some(account) = account else {
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(PUSH_RETRY_MAX);
                // The round this starts tells the user.
                let _ = notify.send(id);
                continue;
            };
            let started = std::time::Instant::now();
            let poll = async {
                match account.sync.poll_every() {
                    Some(every) => loop {
                        tokio::time::sleep(every).await;
                        let _ = notify.send(id);
                    },
                    None => std::future::pending().await,
                }
            };
            let restart = async {
                loop {
                    match restarts.recv().await {
                        Ok(changed) if changed == id => return,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => std::future::pending().await,
                        _ => {}
                    }
                }
            };
            let listen = self.listen(&account, &notify);
            let result = tokio::select! {
                result = listen => result,
                () = poll => Ok(()),
                () = restart => {
                    pause = PUSH_RETRY_MIN;
                    let _ = notify.send(id);
                    continue;
                }
                () = notify.closed() => return,
            };
            if let Err(error) = result {
                tracing::info!(%error, account = %id, "push connection ended");
            }
            // A connection that lived for a while was fine: start over with short pauses.
            if started.elapsed() > PUSH_RETRY_MAX {
                pause = PUSH_RETRY_MIN;
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(PUSH_RETRY_MAX);
            // Changes may have been missed while disconnected.
            let _ = notify.send(id);
        }
    }

    /// Push for one account until the connection fails; never ends when
    /// push is off.
    pub(super) async fn listen(
        &self,
        account: &Account,
        notify: &tokio::sync::mpsc::UnboundedSender<AccountId>,
    ) -> Result<()> {
        // CalDAV and CardDAV have no push: accounts with only those are
        // checked in the interval of their sync settings.
        if !account.sync.push || !account.has_mail() {
            return std::future::pending().await;
        }
        if account.graph_api().is_some() {
            // Graph: no push for desktop apps; delta queries every half minute.
            return self.listen_graph(account, notify).await;
        }
        if !account.is_jmap() {
            // IMAP: IDLE on the inbox; the sync finds out what changed.
            let config = self.imap_config(account).await?;
            return ImapBackend::watch(&config, || {
                let _ = notify.send(account.id);
            })
            .await;
        }
        let client = self.connect(account).await?;
        let mail_account = client.mail_account_id().unwrap_or_default();
        let contacts_account = client.contacts_account_id().unwrap_or_default();
        let calendars_account = client.calendars_account_id().unwrap_or_default();
        client
            .listen(|change| {
                if change.touches(&mail_account, &["Email", "Mailbox", "Thread", "EmailDelivery"])
                    || change.touches(&contacts_account, &["ContactCard", "AddressBook"])
                    || change.touches(&calendars_account, &["CalendarEvent", "Calendar"])
                {
                    let _ = notify.send(account.id);
                }
            })
            .await
    }

    /// One email with its body, or `None` if it does not exist.
    pub async fn email(&self, account: &Account, email_id: &str) -> Result<Option<Email>> {
        let mut emails = self.mail(account).await?.emails_with_bodies(&[email_id.to_owned()]).await?;
        self.learn_autocrypt(&emails);
        Ok(emails.pop())
    }

    /// Brings the accounts for folders other users share with `parent` in
    /// line with its server: one per sharing user, added after the
    /// accounts there are, removed when nothing is shared any more.
    /// Returns whether anything changed.
    pub async fn sync_shared_accounts(&self, parent: &Account) -> Result<bool> {
        if !parent.features().folder_sharing {
            return Ok(false);
        }
        let session = self.connect(parent).await?.session().clone();
        let offered = session.shared_accounts(capability::MAIL);
        let existing: Vec<Account> =
            self.accounts()?.into_iter().filter(|a| a.shared.as_ref().is_some_and(|s| s.parent == parent.id)).collect();
        let mut changed = false;
        for old in &existing {
            let shared = old.shared.as_ref().expect("filtered");
            if !offered.iter().any(|(id, _)| *id == shared.account_id) {
                self.forget_connections(old.id);
                self.store().delete_account(old.id)?;
                changed = true;
            }
        }
        for (account_id, owner) in offered {
            if existing.iter().any(|a| a.shared.as_ref().is_some_and(|s| s.account_id == account_id)) {
                continue;
            }
            let mut account = Account::new(parent.email.clone(), parent.server.clone(), parent.auth.clone());
            account.shared = Some(crate::account::SharedMail { parent: parent.id, account_id, owner });
            account.set_name("");
            self.store().save_account(&account)?;
            changed = true;
        }
        Ok(changed)
    }
}

/// Files for a message, by what can be done with them; see
/// [`Kastell::sort_files`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SortedFiles {
    pub images: Vec<PathBuf>,
    pub others: Vec<PathBuf>,
    pub folders: Vec<PathBuf>,
}

enum FileKind {
    Folder,
    Image,
    Other,
}

async fn file_kind(path: &std::path::Path) -> std::io::Result<FileKind> {
    use tokio::io::AsyncReadExt;
    let info = tokio::fs::metadata(path).await?;
    if info.is_dir() {
        return Ok(FileKind::Folder);
    }
    // Nothing but a file: reading a pipe would wait for its other end.
    if !info.is_file() || info.len() > crate::html::MAX_INLINE_IMAGE {
        return Ok(FileKind::Other);
    }
    let mut start = Vec::new();
    tokio::fs::File::open(path).await?.take(16).read_to_end(&mut start).await?;
    Ok(if embeddable_type(&start).is_some() { FileKind::Image } else { FileKind::Other })
}

/// The type of an image as mail programs show them, by its first bytes.
fn embeddable_type(data: &[u8]) -> Option<&'static str> {
    crate::html::images::media_type_of(data)
        .filter(|media_type| matches!(*media_type, "image/png" | "image/jpeg" | "image/gif" | "image/webp"))
}

/// The content, name and media type of a file to attach.
async fn read_file(path: &std::path::Path) -> Result<(Vec<u8>, String, &'static str)> {
    let data = tokio::fs::read(path).await?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
    let media_type = media_type_for(&name);
    Ok((data, name, media_type))
}

/// Servers delete blobs that no message uses after a while: after a
/// failure, the files are uploaded again.
fn forget_server_copies(draft: &Draft) {
    for attachment in &draft.attachments {
        attachment.file.set_server_copy(None);
    }
}

/// The first sender identity of an account whose server keeps none.
pub(super) fn local_default_identity(account: &Account, name: &str) -> Identity {
    Identity {
        id: LOCAL_DEFAULT_IDENTITY.into(),
        name: name.to_owned(),
        email: account.email.to_string(),
        reply_to: None,
        bcc: None,
        text_signature: None,
        html_signature: None,
        may_delete: false,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::backend::imap::test_server::{Folder, TestServer};
    use crate::secrets::MemoryStore;

    /// Kastell with one account on the IMAP test server.
    pub(in crate::service) async fn imap_kastell(server: &TestServer) -> (Kastell, Account) {
        let auth = AuthMethod::Password { username: "ada".into() };
        let email = EmailAddress::parse("ada@example.org").unwrap();
        let account = Account::new(email, Server::Imap(server.servers()), auth);
        let store = Store::open_in_memory().unwrap();
        store.save_account(&account).unwrap();
        let secrets = MemoryStore::default();
        secrets.set(account.id, SecretKind::Password, &uuid::Uuid::new_v4().to_string()).unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, Arc::new(secrets)).accepting_invalid_certs(true);
        kastell.sync_mailboxes(&account).await.unwrap();
        (kastell, account)
    }

    /// A PNG of this size, as far as its header goes.
    fn png(width: u32) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(40u32.to_be_bytes());
        data
    }

    fn local_kastell() -> Kastell {
        let store = Store::open_in_memory().unwrap();
        Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default()))
    }

    /// What is in a file counts, not what it is called.
    #[tokio::test]
    async fn only_real_images_can_be_embedded() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, data: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, data).unwrap();
            path
        };
        let photo = file("foto.png", &png(40));
        let unnamed = file("foto ohne Endung", &png(4000));
        let mut data = png(40);
        data.resize(crate::html::MAX_INLINE_IMAGE as usize + 1, 0);
        let huge = file("riesig.png", &data);
        let fake = file("falsch.png", b"MZ, kein Bild");
        let svg = file("bild.svg", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>");
        let empty = file("leer.png", b"");
        let gone = dir.path().join("weg.png");
        let folder = dir.path().join("ordner.png");
        std::fs::create_dir(&folder).unwrap();

        let kastell = local_kastell();
        let others = vec![huge, fake, svg, empty, gone];
        let mut all = vec![folder.clone(), photo.clone(), unnamed.clone()];
        all.extend(others.clone());
        let sorted = kastell.sort_files(all).await;
        assert_eq!(sorted.images, [photo.clone(), unnamed.clone()]);
        assert_eq!(sorted.others, others, "attaching them says what is wrong");
        assert_eq!(sorted.folders, [folder]);

        let (attachment, image) = kastell.embed_file(&photo).await.unwrap();
        assert_eq!((image.alt.as_str(), image.width), ("foto.png", Some(40)));
        assert_eq!(attachment.cid.as_deref(), Some(image.cid.as_str()));
        assert_eq!((attachment.name.as_str(), attachment.media_type.as_str()), ("foto.png", "image/png"));
        let (attachment, wide) = kastell.embed_file(&unnamed).await.unwrap();
        assert_eq!(attachment.media_type, "image/png");
        assert_eq!(wide.width, Some(MAX_IMAGE_WIDTH));
        assert_ne!(wide.cid, image.cid);
        // They may change after the question was asked.
        for path in &others {
            assert!(kastell.embed_file(path).await.is_err(), "{path:?}");
        }
    }

    fn subjects(entries: &[ListingEntry]) -> Vec<&str> {
        entries.iter().filter_map(|e| e.email.subject.as_deref()).collect()
    }

    /// Everything the interface reads while it draws or while the user types.
    /// None of it may wait for a sync that writes.
    #[test]
    fn the_interface_does_not_wait_for_a_sync() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("kastell.db")).unwrap();
        let account = crate::service::outbox::tests::account("http://127.0.0.1:1");
        store.save_account(&account).unwrap();
        let kastell = Arc::new(Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default())));
        let (done, finished) = std::sync::mpsc::channel();
        let writing = kastell.store();
        let core = kastell.clone();
        let reading = std::thread::spawn(move || {
            let id = account.id;
            let to = |smime| Draft {
                to: vec![Address { name: None, email: "bea@example.org".into() }],
                smime,
                ..Draft::default()
            };
            let reads: [(&str, &dyn Fn() -> Result<()>); 24] = [
                ("accounts", &|| core.accounts().map(drop)),
                ("folders", &|| core.cached_mailboxes(id).map(drop)),
                ("list", &|| core.cached_view(id, "in", Default::default(), 9).map(drop)),
                ("snoozed", &|| {
                    core.snoozed(id)?;
                    core.returned(id, "in", true)?;
                    core.hide_snoozed(id, "in", &mut Vec::new())?;
                    core.snoozed_count(id, "in").map(drop)
                }),
                ("pinned", &|| core.cached_pinned(id, "in", true).map(drop)),
                ("conversation", &|| core.cached_thread(id, "t").map(drop)),
                ("message", &|| core.cached_email(id, "e").map(drop)),
                ("search", &|| core.search_local(id, "Rechnung", 9).map(drop)),
                ("search elsewhere", &|| core.search_elsewhere(&[id], "Rechnung").map(drop)),
                ("contacts", &|| core.cached_contacts(id).map(drop)),
                ("address books", &|| core.cached_address_books(id).map(drop)),
                ("suggestions", &|| core.suggest_recipients("be", 9).map(drop)),
                ("known recipients", &|| core.addresses_in_contacts(&to(false).to).map(drop)),
                ("events", &|| core.cached_events(id).map(drop)),
                ("calendars", &|| core.cached_calendars(id).map(drop)),
                ("files", &|| core.cached_files(id).map(drop)),
                ("missing keys", &|| core.missing_certificates(&to(false)).map(drop)),
                ("missing certificates", &|| core.missing_certificates(&to(true)).map(drop)),
                ("own key", &|| core.openpgp_key(id).map(drop)),
                ("own certificate", &|| core.smime_identity(id).map(drop)),
                ("keys", &|| core.certificates_with_source().map(drop)),
                ("certificates", &|| core.smime_certificates().map(drop)),
                ("assistants", &|| core.mcp_access(id).and(core.pending_mcp_requests()).map(drop)),
                ("kept drafts", &|| core.kept_drafts().and(core.storage_key(&account)).map(drop)),
            ];
            for (name, read) in reads {
                read().unwrap();
                done.send(name).unwrap();
            }
        });
        let mut last = "nothing";
        for _ in 0..24 {
            match finished.recv_timeout(std::time::Duration::from_secs(10)) {
                Ok(name) => last = name,
                Err(_) => panic!("what comes after \"{last}\" waits for the sync"),
            }
        }
        drop(writing);
        reading.join().unwrap();
    }

    /// A draft is saved between two steps of a sync, not after all of them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_large_sync_lets_others_write_in_between() {
        const COUNT: usize = 2_000;
        let account = crate::service::outbox::tests::account("http://127.0.0.1:1");
        let store = Store::open_in_memory().unwrap();
        store.save_account(&account).unwrap();
        let kastell = Arc::new(Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default())));
        let emails: Vec<Email> = (0..COUNT)
            .map(|n| serde_json::from_value(serde_json::json!({"id": format!("e{n}"), "subject": "Rechnung"})).unwrap())
            .collect();
        let (core, id) = (kastell.clone(), account.id);
        let writer = std::thread::spawn(move || {
            loop {
                let saved = core.store().email_ids(id).unwrap().len();
                if saved > 0 {
                    return saved;
                }
            }
        });
        kastell.save_emails(id, &emails, false).await.unwrap();
        assert_eq!(kastell.store().email_ids(id).unwrap().len(), COUNT);
        let saved = writer.join().unwrap();
        assert!(saved < COUNT, "had to wait for all {saved} messages");
    }

    /// Kastell keeps the text of old messages, and the whole ones again once
    /// they are opened.
    #[tokio::test]
    async fn old_messages_are_trimmed_and_come_back_when_opened() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("INBOX", |inbox| inbox.add("old bill", None, &[]));
        let (kastell, account) = imap_kastell(&server).await;
        let list = kastell.sync_listing(&account, "INBOX", 50).await.unwrap();
        let thread = list[0].email.thread_id.clone();
        kastell.open_thread(&account, &thread).await.unwrap();
        // As if it was received and opened long ago, with much HTML.
        let mut old = kastell.cached_thread(account.id, &thread).unwrap().remove(0);
        old.received_at = "2020-01-01T00:00:00Z".into();
        old.html_body = vec![serde_json::from_value(serde_json::json!({"partId": "h", "type": "text/html"})).unwrap()];
        old.text_body.clear();
        let html = format!("<p title=\"{}\">Wintermantel</p>", "x".repeat(20_000));
        old.body_values = [("h".into(), serde_json::from_value(serde_json::json!({"value": html})).unwrap())].into();
        kastell.store().save_indexed_emails(account.id, &[old.clone()]).unwrap();
        kastell.store().save_emails(account.id, &[old], true).unwrap();
        assert_eq!(kastell.trim_cache(account.id, 100).await.unwrap(), 0, "it was opened just now");
        kastell.store().make_bodies_old();
        assert_eq!(kastell.trim_cache(account.id, 100).await.unwrap(), 1);
        assert!(kastell.cached_thread(account.id, &thread).unwrap().is_empty());
        assert_eq!(kastell.search_local(account.id, "Wintermantel", 9).unwrap().len(), 1);
        assert_eq!(kastell.fill_search_index(&account, 100).await.unwrap(), 0, "it is not fetched just for that");

        assert_eq!(kastell.open_thread(&account, &thread).await.unwrap().len(), 1);
        assert_eq!(kastell.cached_thread(account.id, &thread).unwrap().len(), 1);
    }

    /// The trash was emptied by deleting it, and has another message under
    /// the old number: deleting for good must not hit that one.
    #[tokio::test]
    async fn a_recreated_folder_is_loaded_again_instead_of_changed() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("Trash", |trash| trash.add("old bill", None, &[]));
        let (kastell, account) = imap_kastell(&server).await;
        let old = kastell.sync_listing(&account, "Trash", 50).await.unwrap();
        assert_eq!(subjects(&old), ["old bill"]);
        server.change("Trash", |trash| {
            *trash = Folder::new(2);
            trash.add("new bill", None, &[]);
        });

        let threads = [old[0].email.thread_id.clone()];
        let ids = [old[0].email.id.clone()];
        let error = kastell.delete_threads(&account, &threads, "Trash").await.unwrap_err();
        assert!(matches!(error, Error::FolderRecreated(_)), "{error:?}");
        assert_eq!(server.subjects("Trash"), ["new bill"]);
        // The user sees what is there now, and can act on it.
        let now = kastell.cached_listing(account.id, "Trash", 50).unwrap();
        assert_eq!(subjects(&now), ["new bill"]);
        assert_eq!(kastell.cached_email(account.id, &ids[0]).unwrap(), None);
        for result in [
            kastell.move_threads(&account, &threads, "Trash", "INBOX").await,
            kastell.mark_junk(&account, &threads, "Trash", true).await,
            kastell.set_threads_keyword(&account, &threads, keyword::FLAGGED, true).await.map(|_| ()),
            kastell.set_read(&account, &ids, true).await,
            kastell.discard_draft(&account, &ids[0]).await,
        ] {
            assert!(matches!(result, Err(Error::FolderRecreated(_))), "{result:?}");
        }
        assert_eq!(server.state().changes, Vec::<String>::new());
        kastell.delete_threads(&account, &[now[0].email.thread_id.clone()], "Trash").await.unwrap();
        assert_eq!(server.subjects("Trash"), Vec::<String>::new());
    }

    /// Two conversations with an answer in the sent folder.
    async fn two_conversations(server: &TestServer) -> [String; 2] {
        let ids = ["a@example.org", "b@example.org"].map(str::to_owned);
        for id in &ids {
            server.change("INBOX", |inbox| {
                inbox.add(id, Some(id), &["\\Seen"]);
                inbox.add_answer(&format!("Re: {id}"), &format!("answer-{id}"), &format!("References: <{id}>"));
            });
            server.change("Sent", |sent| {
                sent.add_answer(&format!("sent {id}"), &format!("sent-{id}"), &format!("References: <{id}>"));
            });
        }
        ids
    }

    #[tokio::test]
    async fn marking_several_conversations_unread_marks_each() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        let threads = two_conversations(&server).await;
        server.state().folders.values_mut().flat_map(|f| &mut f.mails).for_each(|mail| {
            mail.flags.insert("\\Seen".into());
        });
        let (kastell, account) = imap_kastell(&server).await;
        let changed = kastell.set_threads_keyword(&account, &threads, keyword::SEEN, false).await.unwrap();
        assert_eq!(changed.len(), 2, "the newest message of each: {changed:?}");
        let unread: usize =
            server.state().folders.values().flat_map(|f| &f.mails).filter(|m| m.flags.is_empty()).count();
        assert_eq!(unread, 2);
    }

    #[tokio::test]
    async fn actions_leave_the_other_folders_of_a_conversation_alone() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        let threads = two_conversations(&server).await;
        let (kastell, account) = imap_kastell(&server).await;
        let of_both = ["a@example.org", "Re: a@example.org", "b@example.org", "Re: b@example.org"];
        kastell.move_threads(&account, &threads, "INBOX", "Archive").await.unwrap();
        assert_eq!(server.subjects("Archive"), of_both);
        kastell.mark_junk(&account, &threads, "Archive", true).await.unwrap();
        assert_eq!(server.subjects("Junk"), of_both);
        kastell.delete_threads(&account, &threads, "Junk").await.unwrap();
        assert_eq!(server.subjects("Trash"), of_both);
        kastell.delete_threads(&account, &threads, "Trash").await.unwrap();
        assert!(server.subjects("Trash").is_empty());
        assert_eq!(server.subjects("Sent"), ["sent a@example.org", "sent b@example.org"]);
    }

    /// Search still works when it finds cached messages of a folder that
    /// was created again.
    #[tokio::test]
    async fn search_forgets_messages_of_a_recreated_folder() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        for folder in ["Trash", "Junk"] {
            server.change(folder, |folder| folder.add("bill", None, &[]));
        }
        let (kastell, account) = imap_kastell(&server).await;
        kastell.sync_listing(&account, "Trash", 50).await.unwrap();
        let junk = kastell.sync_listing(&account, "Junk", 50).await.unwrap();
        server.change("Trash", |trash| *trash = Folder::new(2));
        let found = kastell.search(&account, "bill", 50).await.unwrap();
        assert_eq!(found.iter().map(|e| &e.email.id).collect::<Vec<_>>(), [&junk[0].email.id]);
    }

    fn names(mailboxes: &[Mailbox]) -> Vec<&str> {
        mailboxes.iter().map(|m| m.id.as_str()).collect()
    }

    fn before(parent: Option<&str>, next: &str) -> MailboxPlace {
        MailboxPlace { parent: parent.map(Into::into), spot: MailboxSpot::Before(next.into()) }
    }

    /// IMAP has no order of folders, so Kastell keeps it: over a sync, and
    /// when a folder gets another path.
    #[tokio::test]
    async fn keeps_the_order_of_folders_the_server_does_not_know() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        for name in ["Work", "Work/Clients", "Hobby"] {
            server.state().folders.insert(name.into(), Folder::new(7));
        }
        let (kastell, account) = imap_kastell(&server).await;
        let usual = kastell.sync_mailboxes(&account).await.unwrap();
        assert_eq!(names(&usual)[..2], ["INBOX", "Drafts"]);

        server.state().commands.clear();
        kastell.move_mailbox(&account, "Work", &before(None, "INBOX")).await.unwrap();
        let sorted = kastell.move_mailbox(&account, "Hobby", &before(None, "INBOX")).await.unwrap();
        assert!(sorted.ids.is_empty());
        assert_eq!(names(&sorted.mailboxes)[..4], ["Work", "Work/Clients", "Hobby", "INBOX"]);
        assert!(server.state().commands.is_empty(), "works without a connection");
        let synced = kastell.sync_mailboxes(&account).await.unwrap();
        assert_eq!(names(&synced), names(&sorted.mailboxes));

        // The path changes, and the place in the new folder stays as well.
        let moved = kastell.move_mailbox(&account, "Hobby", &before(Some("Work"), "Work/Clients")).await.unwrap();
        assert_eq!(moved.ids, [("Hobby".to_owned(), "Work/Hobby".to_owned())].into());
        assert_eq!(names(&moved.mailboxes)[..4], ["Work", "Work/Hobby", "Work/Clients", "INBOX"]);
        let renamed = kastell.rename_mailbox(&account, "Work", "Job").await.unwrap();
        assert_eq!(renamed.ids.len(), 3);
        assert_eq!(names(&renamed.mailboxes)[..4], ["Job", "Job/Hobby", "Job/Clients", "INBOX"]);
        assert_eq!(names(&kastell.sync_mailboxes(&account).await.unwrap()), names(&renamed.mailboxes));

        // An account that moves to another protocol starts over.
        kastell.store().clear_server_cache(account.id).unwrap();
        let again = kastell.sync_mailboxes(&account).await.unwrap();
        assert_eq!(names(&again)[..2], ["INBOX", "Drafts"]);
    }

    /// The messages of a moved folder have its path in their id. The old
    /// ones must not turn up in a search any more.
    #[tokio::test]
    async fn forgets_the_old_ids_of_messages_in_a_moved_folder() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        for name in ["Work", "Old"] {
            server.state().folders.insert(name.into(), Folder::new(7));
        }
        server.change("Work", |folder| folder.add("offer", None, &[]));
        server.change("INBOX", |folder| folder.add("hello", None, &[]));
        let (kastell, account) = imap_kastell(&server).await;
        for folder in ["Work", "INBOX"] {
            kastell.sync_listing(&account, folder, 10).await.unwrap();
        }
        kastell.move_mailbox(&account, "Work", &MailboxPlace::inside(Some("Old"))).await.unwrap();
        assert_eq!(kastell.reads().email_ids(account.id).unwrap().len(), 1);
        assert_eq!(subjects(&kastell.cached_listing(account.id, "INBOX", 10).unwrap()), ["hello"]);
        assert_eq!(subjects(&kastell.sync_listing(&account, "Old/Work", 10).await.unwrap()), ["offer"]);
    }

    /// What the server refuses changes nothing here either.
    #[tokio::test]
    async fn a_refused_move_leaves_the_folders_alone() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        for name in ["Work", "Old"] {
            server.state().folders.insert(name.into(), Folder::new(7));
        }
        let (kastell, account) = imap_kastell(&server).await;
        // Made elsewhere since the last sync.
        server.state().folders.insert("Old/Work".into(), Folder::new(8));
        let known = kastell.cached_mailboxes(account.id).unwrap();
        let error = kastell.move_mailbox(&account, "Work", &MailboxPlace::inside(Some("Old"))).await.unwrap_err();
        assert!(matches!(error, Error::Imap(_)), "{error}");
        assert_eq!(kastell.cached_mailboxes(account.id).unwrap(), known);
        let error = kastell.move_mailbox(&account, "INBOX", &MailboxPlace::inside(Some("Old"))).await.unwrap_err();
        assert!(matches!(error, Error::NotAllowed(NotAllowed::SystemFolder)), "{error}");
        assert!(server.state().commands.iter().all(|c| !c.contains("RENAME \"INBOX\"")));
    }

    /// The server keeps the order of a JMAP account. Mail that arrives in
    /// between is no conflict, a folder moved elsewhere is one.
    #[tokio::test]
    async fn jmap_folders_get_their_place_on_the_server() {
        use serde_json::{Value, json};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let server = MockServer::start().await;
        let session = json!({
            "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}},
            "accounts": {"m": {"name": "a", "isPersonal": true, "isReadOnly": false, "accountCapabilities": {}}},
            "primaryAccounts": {"urn:ietf:params:jmap:mail": "m"},
            "username": "a", "apiUrl": format!("{}/api", server.uri()),
            "downloadUrl": "", "uploadUrl": "", "eventSourceUrl": "", "state": "1"
        });
        Mock::given(method("GET"))
            .and(path("/session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(session))
            .mount(&server)
            .await;
        let folders = Arc::new(Mutex::new(vec![
            json!({"id": "in", "name": "Inbox", "role": "inbox", "parentId": null, "sortOrder": 0}),
            json!({"id": "a", "name": "Alpha", "parentId": null, "sortOrder": 0}),
            json!({"id": "b", "name": "Beta", "parentId": null, "sortOrder": 0}),
        ]));
        let updates = Arc::new(Mutex::new(Vec::<Value>::new()));
        let (list, sent) = (folders.clone(), updates.clone());
        Mock::given(method("POST"))
            .and(path("/api"))
            .respond_with(move |request: &Request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let call = &body["methodCalls"][0];
                let mut sent = sent.lock().unwrap();
                let answer = if call[0] == "Mailbox/get" {
                    let state = sent.len().to_string();
                    json!(["Mailbox/get", {"accountId": "m", "state": state, "list": *list.lock().unwrap()}, call[2]])
                } else {
                    assert_eq!(call[1]["ifInState"], sent.len().to_string());
                    sent.push(call[1]["update"].clone());
                    if sent.len() == 1 {
                        json!(["error", {"type": "stateMismatch"}, call[2]])
                    } else {
                        for folder in list.lock().unwrap().iter_mut() {
                            let patch = sent.last().unwrap()[folder["id"].as_str().unwrap()].clone();
                            for (key, value) in patch.as_object().into_iter().flatten() {
                                folder[key] = value.clone();
                            }
                        }
                        json!(["Mailbox/set", {"accountId": "m"}, call[2]])
                    }
                };
                ResponseTemplate::new(200).set_body_json(json!({"methodResponses": [answer], "sessionState": "1"}))
            })
            .mount(&server)
            .await;
        let account = Account::jmap(
            EmailAddress::parse("a@example.org").unwrap(),
            Url::parse(&format!("{}/session", server.uri())).unwrap(),
            AuthMethod::Password { username: "a".into() },
        );
        let store = Store::open_in_memory().unwrap();
        store.save_account(&account).unwrap();
        let secrets = MemoryStore::default();
        secrets.set(account.id, SecretKind::Password, &uuid::Uuid::new_v4().to_string()).unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, Arc::new(secrets));
        assert_eq!(names(&kastell.sync_mailboxes(&account).await.unwrap()), ["in", "a", "b"]);

        let sorted = kastell.move_mailbox(&account, "b", &before(None, "a")).await.unwrap();
        assert_eq!(names(&sorted.mailboxes), ["in", "b", "a"]);
        let order = json!({"in": {"sortOrder": 1}, "b": {"sortOrder": 2}, "a": {"sortOrder": 3}});
        assert_eq!(*updates.lock().unwrap(), [order.clone(), order]);
        assert_eq!(names(&kastell.sync_mailboxes(&account).await.unwrap()), ["in", "b", "a"]);

        // Into another folder, where it needs no place of its own.
        let nested = kastell.move_mailbox(&account, "b", &MailboxPlace::inside(Some("a"))).await.unwrap();
        assert_eq!(names(&nested.mailboxes), ["in", "a", "b"]);
        assert_eq!(updates.lock().unwrap()[2], json!({"b": {"parentId": "a", "sortOrder": 0}}));

        // Someone else took it out again: nothing is forced through.
        folders.lock().unwrap()[2]["parentId"] = json!("in");
        let error = kastell.move_mailbox(&account, "b", &MailboxPlace::inside(None)).await.unwrap_err();
        assert!(matches!(error, Error::ChangedElsewhere), "{error}");
        assert_eq!(updates.lock().unwrap().len(), 3);
    }

    /// A list of folders asked for before a move must not undo it here.
    #[tokio::test]
    async fn a_sync_that_began_before_a_move_does_not_undo_it() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        for name in ["Work", "Old"] {
            server.state().folders.insert(name.into(), Folder::new(7));
        }
        let (kastell, account) = imap_kastell(&server).await;
        let place = MailboxPlace::inside(Some("Old"));
        for _ in 0..5 {
            let (synced, moved) =
                tokio::join!(kastell.sync_mailboxes(&account), kastell.move_mailbox(&account, "Work", &place));
            synced.unwrap();
            moved.unwrap();
            assert!(names(&kastell.cached_mailboxes(account.id).unwrap()).contains(&"Old/Work"));
            kastell.move_mailbox(&account, "Old/Work", &MailboxPlace::inside(None)).await.unwrap();
        }
    }

    /// Writing works without the server: with the identities it had last, or
    /// with one that is completed when the message is sent.
    #[tokio::test]
    async fn sender_identities_without_the_server() {
        use serde_json::json;
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let ada = json!({"id": "i7", "name": "Ada", "email": "martin@example.org", "textSignature": "Best, Ada"});
        let session = json!({
            "capabilities": {"urn:ietf:params:jmap:core": {}},
            "accounts": {"b": {"name": "martin@example.org", "isPersonal": true}},
            "primaryAccounts": {"urn:ietf:params:jmap:mail": "b", "urn:ietf:params:jmap:submission": "b"},
            "username": "martin", "apiUrl": "/jmap/", "state": "1"
        });
        let answer = json!({"methodResponses": [
            ["Identity/get", {"accountId": "b", "state": "s", "notFound": [], "list": [ada]}, "i"]
        ], "sessionState": "1"});
        let server = MockServer::builder().start().await;
        let respond = |body: serde_json::Value| ResponseTemplate::new(200).set_body_json(body);
        Mock::given(method("GET")).respond_with(respond(session)).mount(&server).await;
        Mock::given(method("POST")).respond_with(respond(answer)).mount(&server).await;
        let online = Account::jmap(
            EmailAddress::parse("martin@example.org").unwrap(),
            Url::parse(&format!("{}/jmap/session", server.uri())).unwrap(),
            AuthMethod::Password { username: "martin".into() },
        );
        let nowhere = Server::Jmap { session_url: "http://127.0.0.1:1/".parse().unwrap() };
        let offline = Account { server: nowhere, ..online.clone() };
        let store = Store::open_in_memory().unwrap();
        store.save_account(&online).unwrap();
        let secrets = MemoryStore::default();
        secrets.set(online.id, SecretKind::Password, &uuid::Uuid::new_v4().to_string()).unwrap();
        let kastell = Kastell::new(reqwest::Client::new(), store, Arc::new(secrets));

        let unknown = kastell.sender_identities(&offline).await.unwrap();
        assert_eq!((unknown[0].id.as_str(), unknown[0].email.as_str()), ("", "martin@example.org"));
        let mut draft = Draft::new(&unknown[0]);
        assert!(kastell.with_identity(&offline, &mut draft).await.is_err());
        kastell.with_identity(&online, &mut draft).await.unwrap();
        assert_eq!((draft.identity_id.as_str(), draft.from.unwrap().name.as_deref()), ("i7", Some("Ada")));

        kastell.forget_connections(online.id);
        let known = kastell.sender_identities(&offline).await.unwrap();
        assert_eq!((known[0].id.as_str(), known[0].text_signature.as_deref()), ("i7", Some("Best, Ada")));
    }
}
