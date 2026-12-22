//! Calendars and contacts of accounts that don't speak JMAP, over CalDAV
//! and CardDAV. Each event or card is one resource on the server, and its
//! URL is its id.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use url::Url;

use super::{Kastell, OAUTH_TIMEOUT};
use crate::account::{Account, DavAccess};
use crate::dav::{self, Changes, Collection, DavClient, Expected, Kind};
use crate::google::{self, GoogleOAuth};
use crate::model::{
    AddressBook, AddressBookRights, Calendar, CalendarRights, Contact, ContactDraft, Event, EventDraft,
    default_address_book, default_calendar,
};
use crate::oauth::{self, LoopbackRedirect, Tokens};
use crate::secrets::SecretKind;
use crate::{Error, Result};

/// How long to wait before looking for a DAV server again where none was found.
const RETRY_DISCOVERY: Duration = Duration::from_secs(24 * 3600);

fn home_key(kind: Kind) -> &'static str {
    match kind {
        Kind::Calendars => "dav-home:calendars",
        Kind::Contacts => "dav-home:contacts",
    }
}

fn state_key(collection: &str) -> String {
    format!("dav:{collection}")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}

/// Where to look for the DAV server: where the account's own DAV sign-in
/// says, else the server in the account's settings (typed in, or found by
/// [`crate::discovery`] when the account was added), else the IMAP host.
///
/// Looking means signing in, so only servers that are meant to know the
/// password are asked. The mail domain is not one of them: its web site is
/// often run by someone else.
fn starts(account: &Account, kind: Kind) -> Vec<Url> {
    if let Some(access) = &account.dav {
        let start = match kind {
            Kind::Calendars => &access.calendars,
            Kind::Contacts => &access.contacts,
        };
        return start.iter().cloned().collect();
    }
    if let Some(servers) = account.dav_servers() {
        let start = match kind {
            Kind::Calendars => &servers.calendars,
            Kind::Contacts => &servers.contacts,
        };
        return start.iter().cloned().collect();
    }
    let typed = match kind {
        Kind::Calendars => &account.extra.caldav,
        Kind::Contacts => &account.extra.carddav,
    };
    if let Some(url) = typed {
        return vec![url.clone()];
    }
    let host = account.imap_servers().map(|servers| &servers.imap.host);
    host.and_then(|host| Url::parse(&format!("https://{host}/")).ok()).into_iter().collect()
}

/// A failed sign-in to calendars and contacts of their own is told apart
/// from one to the mail server.
pub(super) fn dav_error(account: &Account, error: Error) -> Error {
    match error {
        Error::Unauthorized if account.dav.is_some() => Error::DavUnauthorized,
        other => other,
    }
}

/// Whether a resource id belongs to the resource at `url` (a resource with
/// several events gives them ids `url#n`).
fn of_resource(id: &str, url: &str) -> bool {
    id.strip_prefix(url).is_some_and(|rest| rest.is_empty() || rest.starts_with('#'))
}

impl Kastell {
    async fn dav_client(&self, account: &Account) -> Result<DavClient> {
        match &account.dav {
            Some(access) => {
                let (credentials, _) = self
                    .oauth_credentials(account.id, &access.auth, SecretKind::DavOAuthTokens)
                    .await
                    .map_err(|e| dav_error(account, e))?;
                // Google takes no `If-None-Match` (only `If-Match`).
                Ok(DavClient::new(self.http.clone(), credentials).without_create_guard())
            }
            None => Ok(DavClient::new(self.http.clone(), self.credentials(account).await?)),
        }
    }

    /// Signs in to the CalDAV and CardDAV servers of an account without
    /// mail and finds each home, without caching anything: the account may
    /// not be saved yet.
    pub(super) async fn check_dav(&self, account: &Account) -> Result<()> {
        let client = self.dav_client(account).await?;
        let mut found = false;
        for kind in [Kind::Calendars, Kind::Contacts] {
            for start in starts(account, kind) {
                client.home(&start, kind).await?;
                found = true;
            }
        }
        if found { Ok(()) } else { Err(Error::ServerNotFound(account.email.domain().to_owned())) }
    }

    /// Whether Kastell can sign in to Google for the account's calendars
    /// and contacts: its mail is at Google and this build has a client.
    pub fn offers_google_dav(&self, account: &Account) -> bool {
        google::is_google(account) && GoogleOAuth::configured().is_some()
    }

    /// Signs in to Google in the browser for the calendars and contacts of
    /// an account whose mail is at Google, and saves the account with that
    /// sign-in. `open_browser` gets the URL the user must visit.
    pub async fn connect_google_dav(
        &self,
        account: &Account,
        google: &GoogleOAuth,
        open_browser: impl FnOnce(&Url),
    ) -> Result<Account> {
        let redirect = LoopbackRedirect::bind().await?;
        let mut request = oauth::authorization_request_for(
            &google.authorization_endpoint,
            &google.client_id,
            redirect.redirect_uri(),
            google::SCOPES,
            // A refresh token, and a new one even after an earlier sign-in.
            &[("access_type", "offline"), ("prompt", "consent")],
            Some(&account.email.to_string()),
        );
        request.client_secret = google.client_secret.clone();
        open_browser(&request.url);
        let code = tokio::time::timeout(OAUTH_TIMEOUT, redirect.wait_for_code(&request.state))
            .await
            .map_err(|_| Error::OAuth("no sign-in within 10 minutes".into()))??;
        let tokens = oauth::exchange_code(&self.http, &google.token_endpoint, &request, &code).await?;
        if tokens.refresh_token.is_none() {
            return Err(Error::OAuth("Google gave no refresh token".into()));
        }
        self.finish_dav_sign_in(account, google.access(account), tokens)
    }

    /// Saves the DAV sign-in of an account once tokens are known. Split
    /// from [`Self::connect_google_dav`] so it can be tested without a
    /// browser.
    pub fn finish_dav_sign_in(&self, account: &Account, access: DavAccess, tokens: Tokens) -> Result<Account> {
        let mut account = account.clone();
        account.dav = Some(access);
        self.secrets.set(account.id, SecretKind::DavOAuthTokens, &serde_json::to_string(&tokens)?)?;
        self.forget_dav(&account)?;
        self.store().save_account(&account)?;
        Ok(account)
    }

    /// Signs out of the account's own DAV sign-in: revokes the tokens where
    /// the provider allows it, and forgets its calendars and contacts.
    pub async fn disconnect_dav(&self, account: &Account) -> Result<Account> {
        let Some(access) = &account.dav else { return Ok(account.clone()) };
        if let crate::account::AuthMethod::OAuth { revocation_endpoint: Some(endpoint), .. } = &access.auth
            && let Some(stored) = self.secrets.get(account.id, SecretKind::DavOAuthTokens)?
            && let Ok(tokens) = serde_json::from_str::<Tokens>(&stored)
        {
            let token = tokens.refresh_token.unwrap_or(tokens.access_token);
            if let Err(error) = self.http.post(endpoint.clone()).form(&[("token", token)]).send().await {
                tracing::warn!(%error, "could not revoke the calendar and contacts sign-in");
            }
        }
        let mut account = account.clone();
        account.dav = None;
        self.secrets.delete(account.id, SecretKind::DavOAuthTokens)?;
        self.forget_dav(&account)?;
        self.store().save_account(&account)?;
        Ok(account)
    }

    /// Forgets where the account's calendars and contacts were and what
    /// was cached from there, so the next sync starts over.
    fn forget_dav(&self, account: &Account) -> Result<()> {
        let store = self.store();
        for collection in store
            .calendars(account.id)?
            .iter()
            .map(|c| c.id.clone())
            .chain(store.address_books(account.id)?.iter().map(|b| b.id.clone()))
        {
            store.set_sync_state(account.id, &state_key(&collection), None)?;
        }
        let events: Vec<String> = store.events(account.id)?.into_iter().map(|e| e.id).collect();
        store.delete_events(account.id, "", &events)?;
        let contacts: Vec<String> = store.contacts(account.id)?.into_iter().map(|c| c.id).collect();
        store.delete_contacts(account.id, "", &contacts)?;
        store.replace_calendars(account.id, "", &[])?;
        store.replace_address_books(account.id, "", &[])?;
        for kind in [Kind::Calendars, Kind::Contacts] {
            store.set_sync_state(account.id, home_key(kind), None)?;
        }
        Ok(())
    }

    /// The account's calendar or address book home, found once and then
    /// remembered. `None` where the provider has no DAV server.
    async fn dav_home(&self, account: &Account, client: &DavClient, kind: Kind) -> Result<Option<Url>> {
        let key = home_key(kind);
        let known = self.store().sync_state(account.id, key)?;
        if let Some(known) = &known {
            if let Some(since) = known.strip_prefix("none:") {
                if now().saturating_sub(since.parse().unwrap_or_default()) < RETRY_DISCOVERY.as_secs() {
                    return Ok(None);
                }
            } else {
                return Ok(Some(Url::parse(known)?));
            }
        }
        let mut refused = false;
        for start in starts(account, kind) {
            match client.home(&start, kind).await {
                Ok(home) => {
                    self.store().set_sync_state(account.id, key, Some(home.as_str()))?;
                    return Ok(Some(home));
                }
                Err(Error::Unauthorized) => refused = true,
                Err(error) => tracing::debug!("no {kind:?} at {start}: {error}"),
            }
        }
        if refused {
            return Err(Error::Unauthorized);
        }
        self.store().set_sync_state(account.id, key, Some(&format!("none:{}", now())))?;
        Ok(None)
    }

    /// Brings the calendars of a CalDAV account up to date.
    pub(super) async fn sync_dav_calendars(&self, account: &Account) -> Result<bool> {
        let client = self.dav_client(account).await?;
        let Some(home) = self.dav_home(account, &client, Kind::Calendars).await? else { return Ok(false) };
        let collections = client.collections(&home, Kind::Calendars).await?;
        let cached = self.store().calendars(account.id)?;
        let calendars: Vec<Calendar> = collections
            .iter()
            .enumerate()
            .map(|(n, c)| {
                let old = cached.iter().find(|old| old.id == c.url.as_str());
                calendar_of(c, n, old)
            })
            .collect();
        let mut changed = calendars != cached;
        if changed {
            self.store().replace_calendars(account.id, "", &calendars)?;
        }
        let ids: BTreeSet<&str> = collections.iter().map(|c| c.url.as_str()).collect();
        let gone: Vec<String> = self
            .store()
            .events(account.id)?
            .into_iter()
            .filter(|e| !ids.contains(e.calendar_id().as_str()))
            .map(|e| e.id)
            .collect();
        if !gone.is_empty() {
            self.store().delete_events(account.id, "", &gone)?;
            changed = true;
        }
        for collection in
            collections.iter().filter(|c| calendars.iter().any(|k| k.id == c.url.as_str() && k.is_subscribed))
        {
            let changes = self.dav_changes(account, &client, &collection.url, Kind::Calendars).await?;
            let events: Vec<Event> =
                changes.changed.iter().flat_map(|r| dav::events_from_ical(r, &collection.url)).collect();
            let fetched: Vec<&str> = changes.changed.iter().map(|r| r.url.as_str()).collect();
            let removed = self
                .store()
                .events(account.id)?
                .into_iter()
                .filter(|e| e.calendar_id() == collection.url.as_str())
                .filter(|e| {
                    let id = e.id.as_str();
                    changes.removed.iter().any(|url| of_resource(id, url.as_str()))
                        || (changes.complete || fetched.iter().any(|url| of_resource(id, url)))
                            && !events.iter().any(|n| n.id == id)
                })
                .map(|e| e.id)
                .collect::<Vec<_>>();
            let store = self.store();
            store.save_events(account.id, &events)?;
            store.delete_events(account.id, "", &removed)?;
            store.set_sync_state(account.id, &state_key(collection.url.as_str()), Some(&changes.state))?;
            changed |= !events.is_empty() || !removed.is_empty();
        }
        Ok(changed)
    }

    /// Brings the address books of a CardDAV account up to date.
    pub(super) async fn sync_dav_contacts(&self, account: &Account) -> Result<bool> {
        let client = self.dav_client(account).await?;
        let Some(home) = self.dav_home(account, &client, Kind::Contacts).await? else { return Ok(false) };
        let collections = client.collections(&home, Kind::Contacts).await?;
        let books: Vec<AddressBook> = collections.iter().enumerate().map(|(n, c)| address_book_of(c, n)).collect();
        let cached = self.store().address_books(account.id)?;
        let mut changed = books != cached;
        if changed {
            self.store().replace_address_books(account.id, "", &books)?;
        }
        let ids: BTreeSet<&str> = collections.iter().map(|c| c.url.as_str()).collect();
        let in_book = |c: &Contact, book: &str| c.address_book_ids.iter().any(|(id, on)| *on && id == book);
        let gone: Vec<String> = self
            .store()
            .contacts(account.id)?
            .into_iter()
            .filter(|c| !ids.iter().any(|book| in_book(c, book)))
            .map(|c| c.id)
            .collect();
        if !gone.is_empty() {
            self.store().delete_contacts(account.id, "", &gone)?;
            changed = true;
        }
        for collection in &collections {
            let changes = self.dav_changes(account, &client, &collection.url, Kind::Contacts).await?;
            let contacts: Vec<Contact> =
                changes.changed.iter().filter_map(|r| dav::contact_from_vcard(r, &collection.url)).collect();
            let mut removed: Vec<String> = changes.removed.iter().map(Url::to_string).collect();
            if changes.complete {
                removed.extend(
                    self.store()
                        .contacts(account.id)?
                        .into_iter()
                        .filter(|c| in_book(c, collection.url.as_str()) && !contacts.iter().any(|n| n.id == c.id))
                        .map(|c| c.id),
                );
            }
            {
                let store = self.store();
                store.save_contacts(account.id, &contacts)?;
                store.delete_contacts(account.id, "", &removed)?;
                store.set_sync_state(account.id, &state_key(collection.url.as_str()), Some(&changes.state))?;
            }
            self.learn_contact_keys(&contacts);
            changed |= !contacts.is_empty() || !removed.is_empty();
        }
        Ok(changed)
    }

    async fn dav_changes(&self, account: &Account, client: &DavClient, url: &Url, kind: Kind) -> Result<Changes> {
        let state = self.store().sync_state(account.id, &state_key(url.as_str()))?.unwrap_or_default();
        client.changes(url, kind, &state).await
    }

    /// Creates or updates an event on the CalDAV server and caches it. An
    /// event moved to another calendar is written there and deleted from
    /// the old one.
    pub(super) async fn save_dav_event(
        &self,
        account: &Account,
        existing: Option<&Event>,
        draft: &EventDraft,
    ) -> Result<Event> {
        if existing.is_some_and(|e| e.id.contains('#')) {
            return Err(Error::Dav("events that share a file with others can't be changed yet".into()));
        }
        let calendars: Vec<Calendar> =
            self.store().calendars(account.id)?.into_iter().filter(|c| c.owner.is_empty()).collect();
        let calendar_id = if !draft.calendar_id.is_empty() {
            draft.calendar_id.clone()
        } else if let Some(event) = existing {
            event.calendar_id()
        } else {
            default_calendar(&calendars).ok_or_else(|| Error::Dav("no calendar that may be written".into()))?.id.clone()
        };
        let mut data = existing.map(|e| e.data.clone()).unwrap_or_default();
        for (key, value) in draft.properties() {
            if value.is_null() {
                data.remove(&key);
            } else {
                data.insert(key, value);
            }
        }
        let name = uuid::Uuid::new_v4().to_string();
        data.entry("uid").or_insert_with(|| name.clone().into());
        let old = existing.map(|e| Url::parse(&e.id)).transpose()?;
        let moved = existing.is_some_and(|e| e.calendar_id() != calendar_id);
        let url = match &old {
            Some(url) if !moved => url.clone(),
            _ => Url::parse(&calendar_id)?.join(&format!("{name}.ics"))?,
        };
        let collection = Url::parse(&calendar_id)?;
        let mut event = Event {
            id: url.to_string(),
            calendar_ids: [(calendar_id, true)].into(),
            owner: String::new(),
            etag: None,
            data,
        };
        let client = self.dav_client(account).await?;
        // Checked before a move writes anything.
        let version = match existing {
            Some(existing) => Some(self.dav_event_version(account, &client, existing).await?),
            None => None,
        };
        let expected = match &version {
            Some(version) if !moved => Expected::Version(version),
            _ => Expected::Nothing,
        };
        event.etag = match client.put(&url, Kind::Calendars, dav::event_to_ical(&event)?, expected).await {
            Ok(etag) => self.dav_version_after(&client, Kind::Calendars, &collection, &url, etag).await,
            Err(Error::ChangedElsewhere) => {
                return Err(self.reload_dav_event(account, &client, &collection, &url).await);
            }
            Err(error) => return Err(error),
        };
        if let (Some(old), Some(version), true) = (old, version, moved) {
            match client.delete(&old, &version).await {
                Err(Error::ChangedElsewhere) => {
                    // The old one stays as it is now; the copy goes again.
                    if let Some(copy) = &event.etag {
                        client.delete(&url, copy).await?;
                    }
                    let collection = Url::parse(&existing.map(Event::calendar_id).unwrap_or_default())?;
                    return Err(self.reload_dav_event(account, &client, &collection, &old).await);
                }
                other => other?,
            }
            self.store().delete_events(account.id, "", &[old.to_string()])?;
        }
        self.store().save_events(account.id, std::slice::from_ref(&event))?;
        Ok(event)
    }

    /// The copy of an event from another account on the CalDAV server (see
    /// [`Self::move_event`]).
    pub(super) async fn copy_dav_event(
        &self,
        account: &Account,
        original: &Event,
        draft: &EventDraft,
    ) -> Result<Event> {
        let calendar_id = match draft.calendar_id.is_empty() {
            false => draft.calendar_id.clone(),
            true => {
                let calendars: Vec<Calendar> =
                    self.store().calendars(account.id)?.into_iter().filter(|c| c.owner.is_empty()).collect();
                default_calendar(&calendars)
                    .ok_or_else(|| Error::Dav("no calendar that may be written".into()))?
                    .id
                    .clone()
            }
        };
        let mut data = draft.copy_of(original);
        let name = uuid::Uuid::new_v4().to_string();
        data.insert("uid".into(), name.clone().into());
        let url = Url::parse(&calendar_id)?.join(&format!("{name}.ics"))?;
        let collection = Url::parse(&calendar_id)?;
        let mut event = Event {
            id: url.to_string(),
            calendar_ids: [(calendar_id, true)].into(),
            owner: String::new(),
            etag: None,
            data,
        };
        let client = self.dav_client(account).await?;
        let etag = client.put(&url, Kind::Calendars, dav::event_to_ical(&event)?, Expected::Nothing).await?;
        event.etag = self.dav_version_after(&client, Kind::Calendars, &collection, &url, etag).await;
        self.store().save_events(account.id, std::slice::from_ref(&event))?;
        Ok(event)
    }

    /// The version of an event a change starts from. Events cached before
    /// Kastell kept versions have none: they are compared with what the
    /// server has now.
    async fn dav_event_version(&self, account: &Account, client: &DavClient, event: &Event) -> Result<String> {
        if let Some(etag) = &event.etag {
            return Ok(etag.clone());
        }
        let collection = Url::parse(&event.calendar_id())?;
        let url = Url::parse(event.id.split('#').next().unwrap_or(&event.id))?;
        if let Some(resource) = client.resource(&collection, Kind::Calendars, &url).await?
            && dav::events_from_ical(&resource, &collection).iter().any(|e| e.id == event.id && e.data == event.data)
        {
            return Ok(resource.etag);
        }
        Err(self.reload_dav_event(account, client, &collection, &url).await)
    }

    /// Like [`Self::dav_event_version`], for a contact card.
    async fn dav_contact_version(&self, account: &Account, client: &DavClient, contact: &Contact) -> Result<String> {
        if let Some(etag) = &contact.etag {
            return Ok(etag.clone());
        }
        let collection = Url::parse(contact.address_book_ids.keys().next().map_or("", String::as_str))?;
        let url = Url::parse(&contact.id)?;
        if let Some(resource) = client.resource(&collection, Kind::Contacts, &url).await?
            && dav::contact_from_vcard(&resource, &collection).is_some_and(|c| c.card == contact.card)
        {
            return Ok(resource.etag);
        }
        Err(self.reload_dav_contact(account, client, &collection, &url).await)
    }

    /// The version a resource has after it was written: many servers say
    /// so in the answer, others have to be asked.
    async fn dav_version_after(
        &self,
        client: &DavClient,
        kind: Kind,
        collection: &Url,
        url: &Url,
        etag: Option<String>,
    ) -> Option<String> {
        if etag.is_some() {
            return etag;
        }
        match client.resource(collection, kind, url).await {
            Ok(resource) => resource.map(|r| r.etag),
            Err(error) => {
                // The next change compares with the server instead.
                tracing::debug!(%error, "no version for {url}");
                None
            }
        }
    }

    /// Caches an event resource as the server has it now, after a change
    /// was refused because someone else was faster. Returns the error to
    /// report.
    async fn reload_dav_event(&self, account: &Account, client: &DavClient, collection: &Url, url: &Url) -> Error {
        let current = match client.resource(collection, Kind::Calendars, url).await {
            Ok(resource) => resource.map(|r| dav::events_from_ical(&r, collection)).unwrap_or_default(),
            Err(error) => return error,
        };
        let reload = || -> Result<()> {
            let store = self.store();
            let gone: Vec<String> = store
                .events(account.id)?
                .into_iter()
                .filter(|e| of_resource(&e.id, url.as_str()) && !current.iter().any(|c| c.id == e.id))
                .map(|e| e.id)
                .collect();
            store.save_events(account.id, &current)?;
            store.delete_events(account.id, "", &gone)
        };
        reload().err().unwrap_or(Error::ChangedElsewhere)
    }

    /// Like [`Self::reload_dav_event`], for a contact card.
    async fn reload_dav_contact(&self, account: &Account, client: &DavClient, collection: &Url, url: &Url) -> Error {
        let current = match client.resource(collection, Kind::Contacts, url).await {
            Ok(resource) => resource.and_then(|r| dav::contact_from_vcard(&r, collection)),
            Err(error) => return error,
        };
        let saved = match &current {
            Some(contact) => self.store().save_contacts(account.id, std::slice::from_ref(contact)),
            None => self.store().delete_contacts(account.id, "", &[url.to_string()]),
        };
        saved.err().unwrap_or(Error::ChangedElsewhere)
    }

    pub(super) async fn delete_dav_event(&self, account: &Account, id: &str) -> Result<()> {
        let url = Url::parse(id.split('#').next().unwrap_or(id))?;
        let cached = self.store().events(account.id)?.into_iter().find(|e| e.id == id);
        if let Some(event) = cached {
            let client = self.dav_client(account).await?;
            let version = self.dav_event_version(account, &client, &event).await?;
            match client.delete(&url, &version).await {
                Err(Error::ChangedElsewhere) => {
                    let collection = Url::parse(&event.calendar_id())?;
                    return Err(self.reload_dav_event(account, &client, &collection, &url).await);
                }
                other => other?,
            }
        }
        let ids: Vec<String> = self
            .store()
            .events(account.id)?
            .into_iter()
            .filter(|e| of_resource(&e.id, url.as_str()))
            .map(|e| e.id)
            .collect();
        self.store().delete_events(account.id, "", &ids)
    }

    /// Creates a card in the default address book (`id` is `None`) or
    /// updates one, on the CardDAV server, and caches it.
    pub(super) async fn save_dav_contact(
        &self,
        account: &Account,
        id: Option<&str>,
        draft: &ContactDraft,
    ) -> Result<Contact> {
        let existing = match id {
            Some(id) => Some(
                self.store()
                    .contacts(account.id)?
                    .into_iter()
                    .find(|c| c.id == id)
                    .ok_or_else(|| Error::Dav(format!("contact {id} is not known")))?,
            ),
            None => None,
        };
        let client = self.dav_client(account).await?;
        let version = match &existing {
            // What the user saw while editing counts, not what a sync
            // brought since.
            Some(_) if draft.etag.is_some() => draft.etag.clone(),
            Some(contact) => Some(self.dav_contact_version(account, &client, contact).await?),
            None => None,
        };
        let (url, book, mut card) = match existing {
            Some(contact) => {
                let book = contact.address_book_ids.keys().next().cloned().unwrap_or_default();
                (Url::parse(&contact.id)?, book, contact.card)
            }
            None => {
                let books = self.store().address_books(account.id)?;
                let book = default_address_book(&books)
                    .ok_or_else(|| Error::Dav("no address book that may be written".into()))?
                    .id
                    .clone();
                let name = uuid::Uuid::new_v4().to_string();
                let mut card = serde_json::Map::new();
                card.insert("uid".into(), name.clone().into());
                (Url::parse(&book)?.join(&format!("{name}.vcf"))?, book, card)
            }
        };
        for (key, value) in draft.properties() {
            if value.is_null() {
                card.remove(&key);
            } else {
                card.insert(key, value);
            }
        }
        let collection = Url::parse(&book)?;
        let mut contact = Contact {
            id: url.to_string(),
            address_book_ids: [(book, true)].into(),
            owner: String::new(),
            etag: None,
            card,
        };
        let expected = version.as_deref().map_or(Expected::Nothing, Expected::Version);
        contact.etag = match client.put(&url, Kind::Contacts, dav::contact_to_vcard(&contact)?, expected).await {
            Ok(etag) => self.dav_version_after(&client, Kind::Contacts, &collection, &url, etag).await,
            Err(Error::ChangedElsewhere) => {
                return Err(self.reload_dav_contact(account, &client, &collection, &url).await);
            }
            Err(error) => return Err(error),
        };
        self.store().save_contacts(account.id, std::slice::from_ref(&contact))?;
        self.learn_contact_keys(std::slice::from_ref(&contact));
        Ok(contact)
    }

    pub(super) async fn delete_dav_contact(&self, account: &Account, id: &str) -> Result<()> {
        let cached = self.store().contacts(account.id)?.into_iter().find(|c| c.id == id);
        if let Some(contact) = cached {
            let client = self.dav_client(account).await?;
            let version = self.dav_contact_version(account, &client, &contact).await?;
            let url = Url::parse(id)?;
            match client.delete(&url, &version).await {
                Err(Error::ChangedElsewhere) => {
                    let collection = Url::parse(contact.address_book_ids.keys().next().map_or("", String::as_str))?;
                    return Err(self.reload_dav_contact(account, &client, &collection, &url).await);
                }
                other => other?,
            }
        }
        self.store().delete_contacts(account.id, "", &[id.to_owned()])
    }

    /// Changes a CalDAV calendar in the cache only: whether it is shown or
    /// synced, its colour, name and order are Kastell's own settings there.
    pub(super) fn update_dav_calendars(
        &self,
        account: &Account,
        changes: &[(String, crate::model::CalendarChange)],
    ) -> Result<()> {
        let mut calendars: Vec<Calendar> =
            self.store().calendars(account.id)?.into_iter().filter(|c| c.owner.is_empty()).collect();
        for (id, change) in changes {
            let Some(calendar) = calendars.iter_mut().find(|c| &c.id == id) else { continue };
            if let Some(name) = &change.name {
                calendar.name = name.clone();
            }
            if let Some(color) = &change.color {
                calendar.color = Some(color.clone());
            }
            if let Some(visible) = change.is_visible {
                calendar.is_visible = visible;
            }
            if let Some(subscribed) = change.is_subscribed {
                calendar.is_subscribed = subscribed;
            }
            if let Some(order) = change.sort_order {
                calendar.sort_order = order;
            }
        }
        self.store().replace_calendars(account.id, "", &calendars)
    }
}

/// A calendar as Kastell keeps it. What the user set in Kastell (name,
/// colour, shown, synced, order) stays; the server's values are only the
/// starting point.
fn calendar_of(collection: &Collection, position: usize, old: Option<&Calendar>) -> Calendar {
    Calendar {
        id: collection.url.to_string(),
        name: old.map_or_else(|| collection.name.clone(), |o| o.name.clone()),
        color: old.and_then(|o| o.color.clone()).or_else(|| collection.color.clone()),
        is_default: position == 0,
        sort_order: old.map_or(position as u32, |o| o.sort_order),
        is_visible: old.is_none_or(|o| o.is_visible),
        is_subscribed: old.is_none_or(|o| o.is_subscribed),
        my_rights: Some(CalendarRights {
            may_write_all: collection.writable,
            may_write_own: collection.writable,
            may_delete: false,
        }),
        share_with: None,
        owner: String::new(),
        owner_name: String::new(),
    }
}

fn address_book_of(collection: &Collection, position: usize) -> AddressBook {
    AddressBook {
        id: collection.url.to_string(),
        name: collection.name.clone(),
        is_default: position == 0,
        sort_order: position as u32,
        my_rights: Some(AddressBookRights { may_write: collection.writable }),
        share_with: None,
        owner: String::new(),
        owner_name: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_events_to_their_resource() {
        assert!(of_resource("https://d/cal/a.ics", "https://d/cal/a.ics"));
        assert!(of_resource("https://d/cal/a.ics#1", "https://d/cal/a.ics"));
        assert!(!of_resource("https://d/cal/a.ics2", "https://d/cal/a.ics"));
    }

    #[test]
    fn asks_only_servers_that_know_the_password() {
        use crate::account::{AuthMethod, EmailAddress, Endpoint, ImapServers, Security, Server};
        let endpoint = |host: &str, port| Endpoint { host: host.into(), port, security: Security::Tls };
        let mut account = Account::new(
            EmailAddress::parse("ada@company.example").unwrap(),
            Server::Imap(ImapServers {
                imap: endpoint("imap.provider.example", 993),
                smtp: endpoint("smtp.provider.example", 465),
            }),
            AuthMethod::Password { username: "ada@company.example".into() },
        );
        for kind in [Kind::Calendars, Kind::Contacts] {
            let starts = starts(&account, kind);
            assert_eq!(starts.iter().map(Url::as_str).collect::<Vec<_>>(), ["https://imap.provider.example/"]);
        }
        let dav = Url::parse("https://dav.company.example/").unwrap();
        account.extra.caldav = Some(dav.clone());
        assert_eq!(starts(&account, Kind::Calendars), [dav]);
        assert_eq!(starts(&account, Kind::Contacts).len(), 1);
    }

    /// Two devices change the same event or contact.
    mod changed_elsewhere {
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};

        use jiff::tz::TimeZone;
        use wiremock::matchers::any;
        use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

        use super::*;
        use crate::account::{AuthMethod, EmailAddress, Endpoint, ImapServers, Security, Server};
        use crate::secrets::{MemoryStore, SecretStore};
        use crate::store::Store;

        /// The resources of a server, by path: version and content.
        #[derive(Clone, Default)]
        struct Files {
            files: Arc<Mutex<BTreeMap<String, (u32, String)>>>,
            /// Whether a `PUT` is answered with the new ETag.
            tells_etag: bool,
        }

        impl Files {
            fn put(&self, path: &str, data: &str) {
                let mut files = self.files.lock().unwrap();
                let version = files.get(path).map_or(1, |(version, _)| version + 1);
                files.insert(path.into(), (version, data.into()));
            }

            fn get(&self, path: &str) -> Option<String> {
                self.files.lock().unwrap().get(path).map(|(_, data)| data.clone())
            }

            fn remove(&self, path: &str) {
                self.files.lock().unwrap().remove(path);
            }

            fn paths(&self) -> Vec<String> {
                self.files.lock().unwrap().keys().cloned().collect()
            }
        }

        fn etag(version: u32) -> String {
            format!("\"v{version}\"")
        }

        impl Respond for Files {
            fn respond(&self, request: &Request) -> ResponseTemplate {
                let path = request.url.path().to_owned();
                let current = self.files.lock().unwrap().get(&path).map(|(version, _)| etag(*version));
                let header = |name: &str| request.headers.get(name).map(|v| v.to_str().unwrap().to_owned());
                let refused = header("If-Match").is_some_and(|wanted| current.as_ref() != Some(&wanted))
                    || header("If-None-Match").is_some() && current.is_some();
                match request.method.as_str() {
                    "PUT" | "DELETE" if refused => ResponseTemplate::new(412),
                    "PUT" => {
                        self.put(&path, &String::from_utf8_lossy(&request.body));
                        let answer = ResponseTemplate::new(204);
                        match self.tells_etag {
                            true => answer.insert_header("ETag", etag(self.files.lock().unwrap()[&path].0)),
                            false => answer,
                        }
                    }
                    "DELETE" => {
                        self.remove(&path);
                        ResponseTemplate::new(204)
                    }
                    "REPORT" => {
                        let asked = String::from_utf8_lossy(&request.body).into_owned();
                        let files = self.files.lock().unwrap();
                        let answers: String = files
                            .iter()
                            .filter(|(path, _)| asked.contains(path.as_str()))
                            .map(|(path, (version, data))| {
                                let kind = if path.ends_with(".ics") { "c:calendar-data" } else { "a:address-data" };
                                format!(
                                    "<d:response><d:href>{path}</d:href><d:propstat><d:prop><d:getetag>{}</d:getetag>\
                                     <{kind}>{data}</{kind}></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>\
                                     </d:response>",
                                    etag(*version)
                                )
                            })
                            .collect();
                        ResponseTemplate::new(207).set_body_raw(
                            format!(
                                r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="urn:ietf:params:xml:ns:carddav">{answers}</d:multistatus>"#
                            ),
                            "application/xml",
                        )
                    }
                    _ => ResponseTemplate::new(405),
                }
            }
        }

        const EVENT: &str = "/cal/home/e1.ics";
        const CARD: &str = "/card/home/c1.vcf";

        fn event(title: &str) -> String {
            format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Other//EN\r\nBEGIN:VEVENT\r\nUID:e1\r\nDTSTAMP:20261201T000000Z\r\n\
                 DTSTART:20261220T100000Z\r\nDTEND:20261220T110000Z\r\nSUMMARY:{title}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            )
        }

        fn card(name: &str) -> String {
            format!("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:c1\r\nFN:{name}\r\nEND:VCARD\r\n")
        }

        struct Setup {
            files: Files,
            kastell: Kastell,
            account: Account,
            server: MockServer,
        }

        /// An account whose cache holds what the server has at first.
        async fn setup(tells_etag: bool) -> Setup {
            let files = Files { tells_etag, ..Files::default() };
            files.put(EVENT, &event("Zahnarzt"));
            files.put(CARD, &card("Bea Beispiel"));
            let server = MockServer::start().await;
            Mock::given(any()).respond_with(files.clone()).mount(&server).await;
            let endpoint = |port| Endpoint { host: "mail.test".into(), port, security: Security::Tls };
            let account = Account::new(
                EmailAddress::parse("ada@mail.test").unwrap(),
                Server::Imap(ImapServers { imap: endpoint(993), smtp: endpoint(465) }),
                AuthMethod::Password { username: "ada".into() },
            );
            let store = Store::open_in_memory().unwrap();
            store.save_account(&account).unwrap();
            let secrets = Arc::new(MemoryStore::default());
            secrets.set(account.id, SecretKind::Password, &uuid::Uuid::new_v4().to_string()).unwrap();
            let setup = Setup { files, kastell: Kastell::new(reqwest::Client::new(), store, secrets), account, server };
            let client = setup.kastell.dav_client(&setup.account).await.unwrap();
            let (home, url) = (setup.url("/cal/home/"), setup.url(EVENT));
            let resource = client.resource(&home, Kind::Calendars, &url).await.unwrap().unwrap();
            let events = dav::events_from_ical(&resource, &home);
            setup.kastell.store().save_events(setup.account.id, &events).unwrap();
            let (home, url) = (setup.url("/card/home/"), setup.url(CARD));
            let resource = client.resource(&home, Kind::Contacts, &url).await.unwrap().unwrap();
            let contact = dav::contact_from_vcard(&resource, &home).unwrap();
            setup.kastell.store().save_contacts(setup.account.id, &[contact]).unwrap();
            setup
        }

        impl Setup {
            fn url(&self, path: &str) -> Url {
                Url::parse(&self.server.uri()).unwrap().join(path).unwrap()
            }

            fn event(&self) -> Event {
                let events = self.kastell.cached_events(self.account.id).unwrap();
                assert_eq!(events.len(), 1);
                events[0].clone()
            }

            fn contact(&self) -> Contact {
                let contacts = self.kastell.cached_contacts(self.account.id).unwrap();
                assert_eq!(contacts.len(), 1);
                contacts[0].clone()
            }

            async fn rename_event(&self, event: &Event, title: &str) -> Result<Event> {
                let draft = EventDraft { title: title.into(), ..EventDraft::from_event(event, &TimeZone::UTC) };
                self.kastell.save_dav_event(&self.account, Some(event), &draft).await
            }

            async fn rename_contact(&self, contact: &Contact, name: &str) -> Result<Contact> {
                let draft = ContactDraft { given: name.into(), ..ContactDraft::from_contact(contact) };
                self.kastell.save_dav_contact(&self.account, Some(&contact.id), &draft).await
            }
        }

        fn title(event: &Event) -> &str {
            event.data.get("title").and_then(|t| t.as_str()).unwrap_or_default()
        }

        #[tokio::test]
        async fn one_change_after_the_other_is_saved() {
            for tells_etag in [true, false] {
                let setup = setup(tells_etag).await;
                let first = setup.rename_event(&setup.event(), "Zahnarzt um elf").await.unwrap();
                assert!(first.etag.is_some());
                setup.rename_event(&first, "Zahnarzt um zwölf").await.unwrap();
                assert!(setup.files.get(EVENT).unwrap().contains("Zahnarzt um zwölf"));
                assert!(!setup.files.get(EVENT).unwrap().contains("kastellEtag"));
                setup.kastell.delete_dav_event(&setup.account, &first.id).await.unwrap();
                let first = setup.rename_contact(&setup.contact(), "Bea Eins").await.unwrap();
                setup.rename_contact(&first, "Bea Zwei").await.unwrap();
                assert!(setup.files.get(CARD).unwrap().contains("Bea Zwei"));
                setup.kastell.delete_dav_contact(&setup.account, &first.id).await.unwrap();
                assert!(setup.files.paths().is_empty());
            }
        }

        #[tokio::test]
        async fn an_event_changed_on_another_device_is_not_overwritten() {
            let setup = setup(true).await;
            let mine = setup.event();
            setup.files.put(EVENT, &event("Zahnarzt fällt aus"));
            let error = setup.rename_event(&mine, "Zahnarzt um elf").await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");
            assert!(setup.files.get(EVENT).unwrap().contains("fällt aus"));
            assert_eq!(title(&setup.event()), "Zahnarzt fällt aus", "the cache has the current version");
            // The user has seen it and saves again.
            setup.rename_event(&setup.event(), "Zahnarzt um elf").await.unwrap();
            assert!(setup.files.get(EVENT).unwrap().contains("um elf"));

            let mine = setup.event();
            setup.files.put(EVENT, &event("Doch wieder"));
            let error = setup.kastell.delete_dav_event(&setup.account, &mine.id).await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");
            assert_eq!(title(&setup.event()), "Doch wieder");
        }

        #[tokio::test]
        async fn an_event_deleted_on_another_device_does_not_come_back() {
            let setup = setup(true).await;
            let mine = setup.event();
            setup.files.remove(EVENT);
            let error = setup.rename_event(&mine, "Zahnarzt um elf").await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");
            assert!(setup.kastell.cached_events(setup.account.id).unwrap().is_empty());
            assert_eq!(setup.files.get(EVENT), None);
        }

        #[tokio::test]
        async fn moving_a_changed_event_leaves_it_where_it_is() {
            let setup = setup(true).await;
            let mine = setup.event();
            setup.files.put(EVENT, &event("Zahnarzt fällt aus"));
            let mut draft = EventDraft::from_event(&mine, &TimeZone::UTC);
            draft.calendar_id = setup.url("/cal/work/").to_string();
            let error = setup.kastell.save_dav_event(&setup.account, Some(&mine), &draft).await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");
            assert_eq!(setup.files.paths(), [EVENT, CARD], "no second copy");
            assert_eq!(title(&setup.event()), "Zahnarzt fällt aus");
        }

        #[tokio::test]
        async fn a_contact_changed_on_another_device_is_not_overwritten() {
            let setup = setup(true).await;
            let mine = setup.contact();
            setup.files.put(CARD, &card("Bea Neumann"));
            let error = setup.rename_contact(&mine, "Bea Eins").await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");
            assert!(setup.files.get(CARD).unwrap().contains("Bea Neumann"));
            // A form that was open before the cache got the new version
            // still counts as old.
            let error = setup.rename_contact(&mine, "Bea Eins").await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");
            setup.files.put(CARD, &card("Bea Altmann"));
            let error = setup.kastell.delete_dav_contact(&setup.account, &mine.id).await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");
            setup.rename_contact(&setup.contact(), "Bea Eins").await.unwrap();
            assert!(setup.files.get(CARD).unwrap().contains("Bea Eins"));
        }

        /// Caches from before Kastell kept versions.
        #[tokio::test]
        async fn without_a_known_version_the_content_decides() {
            let setup = setup(true).await;
            let old = |event: Event| Event { etag: None, ..event };
            setup.rename_event(&old(setup.event()), "Zahnarzt um elf").await.unwrap();
            let mine = old(setup.event());
            setup.files.put(EVENT, &event("Zahnarzt fällt aus"));
            let error = setup.rename_event(&mine, "Zahnarzt um zwölf").await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");

            let contact = Contact { etag: None, ..setup.contact() };
            setup.kastell.store().save_contacts(setup.account.id, std::slice::from_ref(&contact)).unwrap();
            setup.rename_contact(&contact, "Bea Eins").await.unwrap();
            let contact = Contact { etag: None, ..setup.contact() };
            setup.kastell.store().save_contacts(setup.account.id, std::slice::from_ref(&contact)).unwrap();
            setup.files.put(CARD, &card("Bea Neumann"));
            let error = setup.kastell.delete_dav_contact(&setup.account, &contact.id).await.unwrap_err();
            assert!(matches!(error, Error::ChangedElsewhere), "{error:?}");
        }
    }

    mod google_sign_in {
        use std::sync::Arc;

        use serde_json::json;
        use wiremock::matchers::{body_string_contains, header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use super::*;
        use crate::account::{AuthMethod, EmailAddress, Endpoint, ImapServers, Security, Server};
        use crate::secrets::{MemoryStore, SecretStore};
        use crate::store::Store;

        const EMAIL: &str = "martin@gmail.com";

        fn gmail_account() -> Account {
            let endpoint = |host: &str, port| Endpoint { host: host.into(), port, security: Security::Tls };
            Account::new(
                EmailAddress::parse(EMAIL).unwrap(),
                Server::Imap(ImapServers {
                    imap: endpoint("imap.gmail.com", 993),
                    smtp: endpoint("smtp.gmail.com", 465),
                }),
                AuthMethod::Password { username: EMAIL.into() },
            )
        }

        fn multistatus(body: String) -> ResponseTemplate {
            ResponseTemplate::new(207).set_body_raw(
                format!(
                    r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="urn:ietf:params:xml:ns:carddav">{body}</d:multistatus>"#
                ),
                "application/xml",
            )
        }

        fn entry(href: &str, props: &str) -> String {
            format!(
                "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
            )
        }

        /// Google's token endpoint and CalDAV/CardDAV servers, as far as
        /// Kastell uses them. Only the token `at-2` opens them.
        async fn google_server() -> MockServer {
            let server = MockServer::start().await;
            let bearer = || header("authorization", "Bearer at-2");
            Mock::given(method("POST"))
                .and(path("/token"))
                .and(body_string_contains("grant_type=refresh_token"))
                .and(body_string_contains("client_secret=the-secret"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({"access_token": "at-2", "expires_in": 3600})),
                )
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/revoke"))
                .respond_with(ResponseTemplate::new(200))
                .mount(&server)
                .await;
            let cal = format!("/caldav/v2/{EMAIL}");
            let card = format!("/carddav/v1/principals/{EMAIL}");
            Mock::given(method("PROPFIND"))
                .and(path(format!("{cal}/user")))
                .and(bearer())
                .respond_with(multistatus(entry(
                    &format!("{cal}/user"),
                    &format!("<c:calendar-home-set><d:href>{cal}/</d:href></c:calendar-home-set>"),
                )))
                .mount(&server)
                .await;
            Mock::given(method("PROPFIND"))
                .and(path(format!("{cal}/")))
                .and(bearer())
                .respond_with(multistatus(
                    entry(&format!("{cal}/"), "<d:resourcetype><d:collection/></d:resourcetype>")
                        + &entry(
                            &format!("{cal}/events/"),
                            "<d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Martin</d:displayname>",
                        ),
                ))
                .mount(&server)
                .await;
            Mock::given(method("REPORT"))
                .and(path(format!("{cal}/events/")))
                .and(body_string_contains("sync-collection"))
                .and(bearer())
                .respond_with(multistatus(
                    entry(&format!("{cal}/events/e1.ics"), "<d:getetag>\"1\"</d:getetag>")
                        + "<d:sync-token>t1</d:sync-token>",
                ))
                .mount(&server)
                .await;
            Mock::given(method("REPORT"))
                .and(path(format!("{cal}/events/")))
                .and(body_string_contains("calendar-multiget"))
                .and(bearer())
                .respond_with(multistatus(entry(
                    &format!("{cal}/events/e1.ics"),
                    "<d:getetag>\"1\"</d:getetag><c:calendar-data>BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Google//EN\r\nBEGIN:VEVENT\r\nUID:e1\r\nDTSTAMP:20261201T000000Z\r\nDTSTART:20261220T100000Z\r\nDTEND:20261220T110000Z\r\nSUMMARY:Zahnarzt\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n</c:calendar-data>",
                )))
                .mount(&server)
                .await;
            Mock::given(method("PROPFIND"))
                .and(path(card.clone()))
                .and(bearer())
                .respond_with(multistatus(entry(
                    &card,
                    &format!("<a:addressbook-home-set><d:href>{card}/lists/</d:href></a:addressbook-home-set>"),
                )))
                .mount(&server)
                .await;
            Mock::given(method("PROPFIND"))
                .and(path(format!("{card}/lists/")))
                .and(bearer())
                .respond_with(multistatus(
                    entry(&format!("{card}/lists/"), "<d:resourcetype><d:collection/></d:resourcetype>")
                        + &entry(
                            &format!("{card}/lists/default/"),
                            "<d:resourcetype><d:collection/><a:addressbook/></d:resourcetype><d:displayname>Address Book</d:displayname>",
                        ),
                ))
                .mount(&server)
                .await;
            Mock::given(method("REPORT"))
                .and(path(format!("{card}/lists/default/")))
                .and(body_string_contains("sync-collection"))
                .and(bearer())
                .respond_with(multistatus(
                    entry(&format!("{card}/lists/default/c1"), "<d:getetag>\"1\"</d:getetag>")
                        + "<d:sync-token>t1</d:sync-token>",
                ))
                .mount(&server)
                .await;
            Mock::given(method("REPORT"))
                .and(path(format!("{card}/lists/default/")))
                .and(body_string_contains("addressbook-multiget"))
                .and(bearer())
                .respond_with(multistatus(entry(
                    &format!("{card}/lists/default/c1"),
                    "<d:getetag>\"1\"</d:getetag><a:address-data>BEGIN:VCARD\r\nVERSION:3.0\r\nUID:c1\r\nFN:Bea Beispiel\r\nEMAIL:bea@example.org\r\nEND:VCARD\r\n</a:address-data>",
                )))
                .mount(&server)
                .await;
            server
        }

        fn google_at(server: &MockServer) -> GoogleOAuth {
            let base = Url::parse(&server.uri()).unwrap();
            let mut google = GoogleOAuth::new("the-client", Some("the-secret".into()));
            google.authorization_endpoint = base.join("/auth").unwrap();
            google.token_endpoint = base.join("/token").unwrap();
            google.revocation_endpoint = base.join("/revoke").unwrap();
            google.caldav = base.join("/caldav/v2/").unwrap();
            google.carddav = base.join("/carddav/v1/principals/").unwrap();
            google
        }

        /// Tokens whose access token ran out, so the first sync refreshes.
        fn expired_tokens() -> Tokens {
            Tokens { access_token: "at-1".into(), refresh_token: Some("rt-1".into()), expires_at: Some(1) }
        }

        fn kastell(account: &Account) -> (Kastell, Arc<MemoryStore>) {
            let store = Store::open_in_memory().unwrap();
            store.save_account(account).unwrap();
            let secrets = Arc::new(MemoryStore::default());
            (Kastell::new(reqwest::Client::new(), store, secrets.clone()), secrets)
        }

        #[tokio::test]
        async fn syncs_google_calendars_and_contacts_with_their_own_sign_in() {
            let server = google_server().await;
            let google = google_at(&server);
            let account = gmail_account();
            let (kastell, secrets) = kastell(&account);
            // Before the sign-in, Kastell finds nothing at gmail.com and
            // remembers that; the sign-in must make it look again.
            kastell
                .store()
                .set_sync_state(account.id, home_key(Kind::Calendars), Some(&format!("none:{}", now())))
                .unwrap();

            let account = kastell.finish_dav_sign_in(&account, google.access(&account), expired_tokens()).unwrap();
            assert!(account.dav.is_some());
            assert_eq!(kastell.store().account(account.id).unwrap().unwrap().dav, account.dav, "saved");

            assert!(kastell.sync_calendars(&account).await.unwrap());
            let calendars = kastell.store().calendars(account.id).unwrap();
            assert_eq!(calendars.len(), 1);
            assert_eq!(calendars[0].name, "Martin");
            let events = kastell.store().events(account.id).unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].data.get("title").and_then(|t| t.as_str()), Some("Zahnarzt"));

            assert!(kastell.sync_contacts(&account).await.unwrap());
            let contacts = kastell.store().contacts(account.id).unwrap();
            assert_eq!(contacts.len(), 1);

            let stored: Tokens =
                serde_json::from_str(&secrets.get(account.id, SecretKind::DavOAuthTokens).unwrap().unwrap()).unwrap();
            assert_eq!(stored.access_token, "at-2", "refreshed tokens are kept");
            assert_eq!(stored.refresh_token.as_deref(), Some("rt-1"));
            assert_eq!(secrets.get(account.id, SecretKind::OAuthTokens).unwrap(), None, "mail sign-in untouched");

            let account = kastell.disconnect_dav(&account).await.unwrap();
            assert!(account.dav.is_none());
            assert_eq!(secrets.get(account.id, SecretKind::DavOAuthTokens).unwrap(), None);
            assert!(kastell.store().calendars(account.id).unwrap().is_empty());
            assert!(kastell.store().events(account.id).unwrap().is_empty());
            assert!(kastell.store().contacts(account.id).unwrap().is_empty());
            let revoked = server.received_requests().await.unwrap();
            assert!(
                revoked
                    .iter()
                    .any(|r| r.url.path() == "/revoke" && String::from_utf8_lossy(&r.body).contains("token=rt-1"))
            );
        }

        #[tokio::test]
        async fn a_revoked_google_sign_in_asks_to_sign_in_again() {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/token"))
                .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                    "error": "invalid_grant", "error_description": "Token has been expired or revoked."
                })))
                .mount(&server)
                .await;
            let google = google_at(&server);
            let account = gmail_account();
            let (kastell, _) = kastell(&account);
            let account = kastell.finish_dav_sign_in(&account, google.access(&account), expired_tokens()).unwrap();
            assert!(matches!(kastell.sync_calendars(&account).await, Err(Error::DavUnauthorized)));
            assert!(matches!(kastell.sync_contacts(&account).await, Err(Error::DavUnauthorized)));
        }
    }
}
