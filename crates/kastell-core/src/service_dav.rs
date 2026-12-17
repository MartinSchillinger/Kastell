//! Calendars and contacts of accounts that don't speak JMAP, over CalDAV
//! and CardDAV. Read-only for now: the calendars and address books show up
//! without write rights.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use url::Url;

use super::Kastell;
use crate::account::{Account, MailServer};
use crate::dav::{self, Changes, Collection, DavClient, Kind};
use crate::jmap::{AddressBook, AddressBookRights, Calendar, CalendarRights, Contact, Event};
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

/// Where to look for the DAV server: the mail domain, then the IMAP host.
fn starts(account: &Account) -> Vec<Url> {
    let mut hosts = vec![account.email.domain().to_owned()];
    if let Some(MailServer::Imap { imap, .. }) = &account.mail_server
        && !hosts.contains(&imap.host)
    {
        hosts.push(imap.host.clone());
    }
    hosts.iter().filter_map(|host| Url::parse(&format!("https://{host}/")).ok()).collect()
}

/// Whether a resource id belongs to the resource at `url` (a resource with
/// several events gives them ids `url#n`).
fn of_resource(id: &str, url: &str) -> bool {
    id.strip_prefix(url).is_some_and(|rest| rest.is_empty() || rest.starts_with('#'))
}

impl Kastell {
    async fn dav_client(&self, account: &Account) -> Result<DavClient> {
        Ok(DavClient::new(self.http.clone(), self.credentials(account).await?))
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
        for start in starts(account) {
            match client.home(&start, kind).await {
                Ok(home) => {
                    self.store().set_sync_state(account.id, key, Some(home.as_str()))?;
                    return Ok(Some(home));
                }
                Err(Error::Unauthorized) => return Err(Error::Unauthorized),
                Err(error) => tracing::debug!("no {kind:?} at {start}: {error}"),
            }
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

    /// Changes a CalDAV calendar in the cache only: whether it is shown or
    /// synced, its colour, name and order are Kastell's own settings there.
    pub(super) fn update_dav_calendars(
        &self,
        account: &Account,
        changes: &[(String, crate::jmap::CalendarChange)],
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

/// A calendar as Kastell keeps it. What the user set in Kastell (shown,
/// synced, order, and colour or name where the server has none) stays.
fn calendar_of(collection: &Collection, position: usize, old: Option<&Calendar>) -> Calendar {
    Calendar {
        id: collection.url.to_string(),
        name: old.filter(|_| collection.name.is_empty()).map_or_else(|| collection.name.clone(), |o| o.name.clone()),
        color: collection.color.clone().or_else(|| old.and_then(|o| o.color.clone())),
        is_default: position == 0,
        sort_order: old.map_or(position as u32, |o| o.sort_order),
        is_visible: old.is_none_or(|o| o.is_visible),
        is_subscribed: old.is_none_or(|o| o.is_subscribed),
        my_rights: Some(CalendarRights { may_write_all: false, may_write_own: false, may_delete: false }),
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
        my_rights: Some(AddressBookRights { may_write: false }),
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
}
