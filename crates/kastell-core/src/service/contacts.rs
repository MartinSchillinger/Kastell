//! Contacts and address books, and recipient suggestions from them.
//!
//! A JMAP account keeps them on its JMAP server, a Microsoft account behind
//! Graph, and all others on a CardDAV server. Only JMAP has address books of
//! other owners; elsewhere `owner` is always `""`.

use super::*;

impl Kastell {
    /// The cached contacts of an account, sorted by name.
    pub fn cached_contacts(&self, account: AccountId) -> Result<Vec<Contact>> {
        self.reads().contacts(account)
    }

    pub fn cached_address_books(&self, account: AccountId) -> Result<Vec<AddressBook>> {
        self.reads().address_books(account)
    }

    /// Brings the contacts cache up to date. The first sync loads every
    /// card; later ones fetch only what changed. Returns whether anything
    /// changed. Servers without contacts have none, which is no error.
    pub async fn sync_contacts(&self, account: &Account) -> Result<bool> {
        if account.is_shared() {
            // Shared folders are mail only; their owner's calendars and
            // contacts come through the parent account, if shared.
            return Ok(false);
        }
        match &account.server {
            Server::Jmap { .. } => self.sync_jmap_contacts(account).await,
            Server::Imap(_) | Server::Dav(_) => {
                self.sync_dav_contacts(account).await.map_err(|error| dav::dav_error(account, error))
            }
            Server::Graph { .. } => self.sync_graph_contacts(account).await,
        }
    }

    /// [`Self::sync_contacts`] over JMAP.
    pub(super) async fn sync_jmap_contacts(&self, account: &Account) -> Result<bool> {
        let mut client = self.connect(account).await?;
        if client.contacts_account_id().is_err() {
            return Ok(false);
        }
        let mut changed = self.sync_contacts_of(account, &client, "", "").await?;
        // An address book shared since the session was fetched shows up as
        // a new account in a fresh session.
        if client.session_is_stale() {
            client = self.connect(account).await?;
        }
        let mut owners = Vec::new();
        for (owner, name) in client.session().shared_accounts(capability::CONTACTS) {
            match self.sync_contacts_of(account, &client.owned_by(&owner), &owner, &name).await {
                Ok(owner_changed) => {
                    changed |= owner_changed;
                    owners.push(owner);
                }
                Err(error) if shares_nothing(&error) => {}
                Err(error) => return Err(error),
            }
        }
        self.store().keep_contact_owners(account.id, &owners)?;
        Ok(changed)
    }

    /// Syncs the address books and cards of one owner, `""` for the
    /// user's own.
    pub(super) async fn sync_contacts_of(
        &self,
        account: &Account,
        client: &JmapClient,
        owner: &str,
        name: &str,
    ) -> Result<bool> {
        let mark = |mut contact: Contact| {
            contact.owner = owner.to_owned();
            contact
        };
        let mut books = client.address_books().await?;
        for book in &mut books {
            book.owner = owner.to_owned();
            book.owner_name = name.to_owned();
        }
        let cached: Vec<AddressBook> =
            self.store().address_books(account.id)?.into_iter().filter(|b| b.owner == owner).collect();
        let books_changed = cached != books;
        if books_changed {
            self.store().replace_address_books(account.id, owner, &books)?;
        }
        let state_key = if owner.is_empty() { CONTACT_STATE.to_owned() } else { format!("{CONTACT_STATE}:{owner}") };
        // Cards of an address book shared or unshared since the last sync
        // come or go without showing up as changes: fetch them all.
        let ids = |list: &[AddressBook]| list.iter().map(|b| b.id.clone()).collect::<std::collections::BTreeSet<_>>();
        if !owner.is_empty() && ids(&cached) != ids(&books) {
            self.store().set_sync_state(account.id, &state_key, None)?;
        }
        let Some(mut state) = self.store().sync_state(account.id, &state_key)? else {
            let (state, contacts) = client.all_contacts().await?;
            let contacts: Vec<Contact> = contacts.into_iter().map(mark).collect();
            {
                let store = self.store();
                store.replace_contacts(account.id, owner, &contacts)?;
                store.set_sync_state(account.id, &state_key, Some(&state))?;
            }
            self.learn_contact_keys(&contacts);
            return Ok(true);
        };
        let mut changed = books_changed;
        loop {
            let changes = match client.contact_changes(&state, 500).await {
                Err(Error::Jmap { kind, .. }) if kind == "cannotCalculateChanges" => {
                    self.store().set_sync_state(account.id, &state_key, None)?;
                    return Box::pin(self.sync_contacts_of(account, client, owner, name)).await;
                }
                other => other?,
            };
            let updated: Vec<Contact> = changes.changed.into_iter().map(mark).collect();
            {
                let store = self.store();
                store.save_contacts(account.id, &updated)?;
                store.delete_contacts(account.id, owner, &changes.destroyed)?;
                store.set_sync_state(account.id, &state_key, Some(&changes.new_state))?;
            }
            self.learn_contact_keys(&updated);
            changed |= !updated.is_empty() || !changes.destroyed.is_empty();
            state = changes.new_state;
            if !changes.has_more {
                return Ok(changed);
            }
        }
    }

    /// Creates a contact (`id` is `None`) or updates one, and caches the
    /// card as the server now has it.
    pub async fn save_contact(&self, account: &Account, id: Option<&str>, draft: &ContactDraft) -> Result<Contact> {
        self.save_contact_in(account, "", id, draft).await
    }

    /// Like [`Self::save_contact`], for a card in the address books of
    /// `owner` (someone who shares them; empty for the user's own).
    pub async fn save_contact_in(
        &self,
        account: &Account,
        owner: &str,
        id: Option<&str>,
        draft: &ContactDraft,
    ) -> Result<Contact> {
        match &account.server {
            Server::Jmap { .. } => self.save_jmap_contact(account, owner, id, draft).await,
            Server::Imap(_) | Server::Dav(_) => self.save_dav_contact(account, id, draft).await,
            Server::Graph { .. } => self.save_graph_contact(account, id, draft).await,
        }
    }

    /// [`Self::save_contact_in`] over JMAP.
    pub(super) async fn save_jmap_contact(
        &self,
        account: &Account,
        owner: &str,
        id: Option<&str>,
        draft: &ContactDraft,
    ) -> Result<Contact> {
        let client = self.connect(account).await?.owned_by(owner);
        let id = match id {
            Some(id) => {
                client.update_contact(id, draft).await?;
                id.to_owned()
            }
            None => {
                let mut books: Vec<AddressBook> =
                    self.store().address_books(account.id)?.into_iter().filter(|b| b.owner == owner).collect();
                if books.is_empty() {
                    books = client.address_books().await?;
                    if owner.is_empty() {
                        self.store().replace_address_books(account.id, "", &books)?;
                    }
                }
                let book = default_address_book(&books).ok_or(Error::NotAllowed(NotAllowed::NoWritableAddressBook))?;
                client.create_contact(&book.id, draft).await?
            }
        };
        let mut contact = client
            .contacts(std::slice::from_ref(&id))
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::Jmap { kind: "notFound".into(), description: format!("contact {id} is gone") })?;
        contact.owner = owner.to_owned();
        self.store().save_contacts(account.id, std::slice::from_ref(&contact))?;
        Ok(contact)
    }

    pub async fn delete_contact(&self, account: &Account, id: &str) -> Result<()> {
        self.delete_contact_in(account, "", id).await
    }

    /// Like [`Self::delete_contact`], in the address books of `owner`.
    pub async fn delete_contact_in(&self, account: &Account, owner: &str, id: &str) -> Result<()> {
        match &account.server {
            Server::Jmap { .. } => self.delete_jmap_contact(account, owner, id).await,
            Server::Imap(_) | Server::Dav(_) => self.delete_dav_contact(account, id).await,
            Server::Graph { .. } => self.delete_graph_contact(account, id).await,
        }
    }

    /// [`Self::delete_contact_in`] over JMAP.
    pub(super) async fn delete_jmap_contact(&self, account: &Account, owner: &str, id: &str) -> Result<()> {
        self.connect(account).await?.owned_by(owner).destroy_contact(id).await?;
        self.store().delete_contacts(account.id, owner, &[id.to_owned()])
    }

    /// Shares an address book of the user's own with another user of the
    /// server, found by address. `None` stops sharing.
    pub async fn share_address_book(
        &self,
        account: &Account,
        id: &str,
        email: &str,
        rights: Option<ShareRights>,
    ) -> Result<()> {
        let principal = self.connect(account).await?.find_principal(email).await?;
        self.set_address_book_share(account, id, &principal, rights).await
    }

    /// Like [`Self::share_address_book`], for a principal known by id.
    pub async fn set_address_book_share(
        &self,
        account: &Account,
        id: &str,
        principal: &str,
        rights: Option<ShareRights>,
    ) -> Result<()> {
        self.connect(account).await?.share_address_book(id, principal, rights).await?;
        self.sync_contacts(account).await.map(drop)
    }

    /// Addresses from the contacts of all accounts whose name or address
    /// contains the text, for completing recipients. Each address once.
    pub fn suggest_recipients(&self, text: &str, limit: usize) -> Result<Vec<Address>> {
        let text = text.trim().to_lowercase();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = std::collections::HashSet::new();
        let mut starts = Vec::new();
        let mut contains = Vec::new();
        for contact in self.reads().all_contacts()? {
            let name = contact.display_name();
            let name_lower = name.to_lowercase();
            for email in contact.emails() {
                let address = email.address.to_lowercase();
                if !(name_lower.contains(&text) || address.contains(&text)) || !seen.insert(address.clone()) {
                    continue;
                }
                let starts_with =
                    address.starts_with(&text) || name_lower.split_whitespace().any(|word| word.starts_with(&text));
                let suggestion = Address { name: (name != email.address).then(|| name.clone()), email: email.address };
                if starts_with { starts.push(suggestion) } else { contains.push(suggestion) }
            }
        }
        starts.extend(contains);
        starts.truncate(limit);
        Ok(starts)
    }

    /// Which of these addresses are in the contacts of any account, in lower
    /// case.
    pub fn addresses_in_contacts(&self, addresses: &[Address]) -> Result<std::collections::HashSet<String>> {
        let wanted: std::collections::HashSet<String> = addresses.iter().map(|a| a.email.to_lowercase()).collect();
        if wanted.is_empty() {
            return Ok(wanted);
        }
        let contacts = self.reads().all_contacts()?;
        let known = contacts.iter().flat_map(|contact| contact.emails()).map(|email| email.address.to_lowercase());
        Ok(known.filter(|address| wanted.contains(address)).collect())
    }
}
