//! Microsoft accounts: signing in, and their calendars, contacts and
//! vacation reply over Microsoft Graph. Mail goes through
//! [`GraphBackend`] like any other [`MailBackend`].

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};

use super::mail::local_default_identity;
use super::*;
use crate::backend::graph::client::{GraphClient, Page, TokenSource, is_not_found};
use crate::backend::graph::convert::id_path;
use crate::backend::graph::pim;
use crate::microsoft::{self, MicrosoftOAuth};

/// How often a Microsoft account is checked for changes while Kastell
/// runs: Graph has no push for desktop apps.
pub const GRAPH_POLL: Duration = Duration::from_secs(30);

/// The id Kastell gives the default contacts folder, which Graph does not
/// list among the contact folders.
const DEFAULT_CONTACTS: &str = "contacts";

/// How far the calendars reach: a year back, two ahead.
const CALENDAR_PAST_DAYS: i64 = 365;
const CALENDAR_FUTURE_DAYS: i64 = 730;

/// How often a calendar starts over with a new range: a delta link keeps
/// the range it began with, however long it is followed.
const CALENDAR_RANGE_DAYS: i64 = 90;

/// The delta link of a calendar. Version 2 since 0.9.2: occurrences of
/// series synced before came without their title, so they sync again.
/// Version 3 since 0.10.1: events synced before kept their HTML
/// description without its content type.
fn calendar_state(id: &str) -> String {
    format!("graph-calendar-v3:{id}")
}

/// Delta links of earlier versions, dropped on the next complete sync.
fn old_calendar_states(id: &str) -> [String; 2] {
    [format!("graph-calendar:{id}"), format!("graph-calendar-v2:{id}")]
}

/// When the range of a calendar's delta link was chosen, as a timestamp.
fn range_state(id: &str) -> String {
    format!("graph-calendar-range:{id}")
}

/// Whether a range chosen at `chosen` is due for a new one at `now`. Ranges
/// from before Kastell 0.11.5 have no date, and one from the future comes
/// from a clock that was wrong.
fn range_is_old(chosen: Option<&str>, now: jiff::Timestamp) -> bool {
    let age = chosen.and_then(|c| c.parse::<jiff::Timestamp>().ok()).map(|chosen| now.duration_since(chosen));
    age.is_none_or(|age| age.is_negative() || age >= jiff::SignedDuration::from_hours(24 * CALENDAR_RANGE_DAYS))
}

/// Whether an event was over at `time`.
fn is_over(event: &Event, time: jiff::Timestamp, zone: &jiff::tz::TimeZone) -> bool {
    let end = event.local_start().and_then(|start| start.checked_add(event.duration()).ok());
    end.and_then(|end| event.time_zone(zone).to_timestamp(end).ok()).is_some_and(|end| end <= time)
}

/// The series masters of a calendar (see [`pim::series_summary`]), as a
/// JSON object by id: later deltas send occurrences without their master.
fn series_state(id: &str) -> String {
    format!("graph-series:{id}")
}

fn contacts_state(id: &str) -> String {
    format!("graph-contacts:{id}")
}

/// Whether a contact is in an address book.
fn in_book(contact: &Contact, book: &str) -> bool {
    contact.address_book_ids.iter().any(|(id, on)| *on && id == book)
}

/// The access token of a Microsoft account, refreshed shortly before it
/// runs out.
struct AccountTokens {
    sign_ins: Arc<SignIns>,
    owner: AccountId,
    auth: AuthMethod,
    current: tokio::sync::Mutex<Option<(String, Option<SystemTime>)>>,
}

impl TokenSource for AccountTokens {
    fn token(&self) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move {
            let mut current = self.current.lock().await;
            let soon = SystemTime::now() + Duration::from_secs(60);
            if let Some((token, expires)) = current.as_ref()
                && expires.is_none_or(|e| soon < e)
            {
                return Ok(token.clone());
            }
            let fresh = self.sign_ins.token(self.owner, &self.auth, SecretKind::OAuthTokens).await?;
            *current = Some(fresh.clone());
            Ok(fresh.0)
        })
    }
}

/// A sign-in error from Microsoft, made clear where an admin must act.
fn sign_in_error(microsoft: &MicrosoftOAuth, error: Error) -> Error {
    match error {
        Error::OAuth(message) if microsoft::needs_admin_consent(&message) => {
            Error::AdminConsentRequired { url: microsoft.admin_consent_url().to_string() }
        }
        other => other,
    }
}

impl Kastell {
    /// The Graph backend of a Microsoft account, connected.
    pub(crate) async fn graph(&self, account: &Account) -> Result<Arc<GraphBackend>> {
        let Some(api) = account.graph_api() else { return Err(Error::MissingCapability("Microsoft Graph".into())) };
        if let Some(backend) = self.graph.lock().expect("graph mutex").get(&account.id) {
            return Ok(backend.clone());
        }
        let tokens = AccountTokens {
            sign_ins: self.sign_ins.clone(),
            owner: account.sign_in_account(),
            auth: account.auth.clone(),
            current: tokio::sync::Mutex::new(None),
        };
        let client = GraphClient::new(self.http.clone(), api.clone(), Arc::new(tokens));
        let backend = Arc::new(GraphBackend::new(client));
        self.graph.lock().expect("graph mutex").insert(account.id, backend.clone());
        Ok(backend)
    }

    async fn graph_client(&self, account: &Account) -> Result<GraphClient> {
        Ok(self.graph(account).await?.client().clone())
    }

    /// Signs in to Microsoft in the browser and saves the account.
    ///
    /// `open_browser` is called with the URL the user must visit. Where the
    /// organisation lets only admins allow apps, the error is
    /// [`Error::AdminConsentRequired`] with the page for the admin.
    pub async fn add_microsoft_account(
        &self,
        email: EmailAddress,
        microsoft: &MicrosoftOAuth,
        open_browser: impl FnOnce(&Url),
    ) -> Result<Account> {
        let redirect = LoopbackRedirect::bind_localhost().await?;
        let address = email.to_string();
        let request = oauth::authorization_request_for(
            &microsoft.authorization_endpoint,
            &microsoft.client_id,
            redirect.redirect_uri(),
            microsoft::SCOPES,
            &[("prompt", "select_account")],
            Some(&address),
        );
        open_browser(&request.url);
        let code = tokio::time::timeout(OAUTH_TIMEOUT, redirect.wait_for_code(&request.state))
            .await
            .map_err(|_| Error::OAuth("no sign-in within 10 minutes".into()))?
            .map_err(|e| sign_in_error(microsoft, e))?;
        let tokens = oauth::exchange_code(&self.http, &microsoft.token_endpoint, &request, &code)
            .await
            .map_err(|e| sign_in_error(microsoft, e))?;
        self.finish_microsoft_account(email, microsoft, tokens).await
    }

    /// Saves a Microsoft account once tokens are known: checks them with
    /// Graph and caches the folders. Split from
    /// [`Self::add_microsoft_account`] so it can be tested without a
    /// browser. Nothing is saved if Graph refuses.
    pub async fn finish_microsoft_account(
        &self,
        email: EmailAddress,
        microsoft: &MicrosoftOAuth,
        tokens: Tokens,
    ) -> Result<Account> {
        let account = Account::new(email, microsoft.server(), microsoft.auth());
        self.secrets.set(account.id, SecretKind::OAuthTokens, &serde_json::to_string(&tokens)?)?;
        let saved = async {
            let backend = self.graph(&account).await?;
            // The owner's name is what recipients see, not what the account
            // is called.
            let (owner, _) = backend.me().await?;
            let identity = local_default_identity(&account, owner.as_deref().unwrap_or_default().trim());
            // Graph has no push: Kastell asks every half minute instead.
            let mailboxes = backend.mailboxes().await?;
            let store = self.store();
            store.save_account(&account)?;
            store.save_local_identity(account.id, &identity)?;
            store.replace_mailboxes(account.id, &mailboxes)
        }
        .await;
        if let Err(error) = saved {
            self.forget_connections(account.id);
            self.secrets.delete_all(account.id).ok();
            return Err(error);
        }
        Ok(account)
    }

    /// Reports the account every [`GRAPH_POLL`] while push is on: the
    /// delta queries find out what changed.
    pub(super) async fn listen_graph(
        &self,
        account: &Account,
        notify: &tokio::sync::mpsc::UnboundedSender<AccountId>,
    ) -> Result<()> {
        loop {
            tokio::time::sleep(GRAPH_POLL).await;
            if notify.send(account.id).is_err() {
                return Ok(());
            }
        }
    }

    /// Brings the calendars of a Microsoft account up to date.
    pub(super) async fn sync_graph_calendars(&self, account: &Account) -> Result<bool> {
        let client = self.graph_client(account).await?;
        let listed: Vec<Value> =
            client.get_all("me/calendars?$top=100&$select=id,name,hexColor,isDefaultCalendar,canEdit").await?;
        let cached = self.store().calendars(account.id)?;
        let calendars: Vec<Calendar> = listed
            .iter()
            .enumerate()
            .filter_map(|(position, value)| {
                let id = value["id"].as_str()?;
                let old = cached.iter().find(|c| c.id == id);
                let writable = value["canEdit"].as_bool().unwrap_or(true);
                let color = value["hexColor"].as_str().filter(|c| !c.is_empty()).map(str::to_owned);
                Some(Calendar {
                    id: id.to_owned(),
                    name: old.map_or_else(|| value["name"].as_str().unwrap_or_default().to_owned(), |o| o.name.clone()),
                    color: old.and_then(|o| o.color.clone()).or(color),
                    is_default: value["isDefaultCalendar"].as_bool().unwrap_or(position == 0),
                    sort_order: old.map_or(position as u32, |o| o.sort_order),
                    is_visible: old.is_none_or(|o| o.is_visible),
                    is_subscribed: old.is_none_or(|o| o.is_subscribed),
                    my_rights: Some(crate::model::CalendarRights {
                        may_write_all: writable,
                        may_write_own: writable,
                        may_delete: false,
                    }),
                    share_with: None,
                    owner: String::new(),
                    owner_name: String::new(),
                })
            })
            .collect();
        let mut changed = calendars != cached;
        if changed {
            self.store().replace_calendars(account.id, "", &calendars)?;
        }
        let ids: BTreeSet<&str> = calendars.iter().map(|c| c.id.as_str()).collect();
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
        let zone = jiff::tz::TimeZone::system();
        for calendar in calendars.iter().filter(|c| c.is_subscribed) {
            changed |= self.sync_graph_calendar(account, &client, &calendar.id, &zone).await?;
        }
        Ok(changed)
    }

    /// One calendar's delta; starts over if Graph forgot the state or the
    /// range is old. The cached events stay until the new ones are here.
    async fn sync_graph_calendar(
        &self,
        account: &Account,
        client: &GraphClient,
        calendar: &str,
        zone: &jiff::tz::TimeZone,
    ) -> Result<bool> {
        let key = calendar_state(calendar);
        let now = jiff::Timestamp::now();
        let range_start = now - jiff::SignedDuration::from_hours(24 * CALENDAR_PAST_DAYS);
        let chosen = self.store().sync_state(account.id, &range_state(calendar))?;
        let stored = self.store().sync_state(account.id, &key)?.filter(|_| !range_is_old(chosen.as_deref(), now));
        let complete = stored.is_none();
        if complete {
            for old in old_calendar_states(calendar) {
                self.store().set_sync_state(account.id, &old, None)?;
            }
        }
        let mut series = match complete {
            true => Map::new(),
            false => self.graph_series(account, calendar)?,
        };
        let mut link = match stored {
            Some(link) => link,
            None => {
                let format = |t: jiff::Timestamp| t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
                let start = format(range_start);
                let end = format(now + jiff::SignedDuration::from_hours(24 * CALENDAR_FUTURE_DAYS));
                format!("me/calendars/{}/calendarView/delta?startDateTime={start}&endDateTime={end}", id_path(calendar))
            }
        };
        let mut values = Vec::new();
        let mut removed = Vec::new();
        let mut changed_series = BTreeSet::new();
        let delta = loop {
            let page: Page<Value> = match client.get_page(&link, Some(200)).await {
                Ok(page) => page,
                Err(Error::Graph { code, .. })
                    if !complete
                        && (code == "SyncStateNotFound" || code == "SyncStateInvalid" || code == "HTTP 410") =>
                {
                    self.store().set_sync_state(account.id, &key, None)?;
                    return Box::pin(self.sync_graph_calendar(account, client, calendar, zone)).await;
                }
                Err(error) => return Err(error),
            };
            for value in page.value {
                match (value.get("@removed"), value["id"].as_str()) {
                    (Some(_), Some(id)) => {
                        series.remove(id);
                        removed.push(id.to_owned());
                    }
                    // A series is shown through its occurrences, which
                    // Graph lists one by one; it only lends them its title.
                    (None, Some(id)) if value["type"].as_str() == Some("seriesMaster") => {
                        series.insert(id.to_owned(), pim::series_summary(&value));
                        changed_series.insert(id.to_owned());
                    }
                    _ => values.push(value),
                }
            }
            match (page.delta_link, page.next_link) {
                (Some(delta), _) => break delta,
                (None, Some(next)) => link = next,
                (None, None) => break link,
            }
        };
        // Occurrences whose series was not in this delta, such as a series
        // that started before the synced range.
        let missing: BTreeSet<&str> =
            values.iter().filter_map(|v| v["seriesMasterId"].as_str()).filter(|id| !series.contains_key(*id)).collect();
        for id in missing {
            match client.get::<Value>(&format!("me/events/{}", id_path(id))).await {
                Ok(master) => {
                    series.insert(id.to_owned(), pim::series_summary(&master));
                }
                Err(error) if is_not_found(&error) => {}
                Err(error) => return Err(error),
            }
        }
        let mut events: Vec<Event> = values
            .iter()
            .filter_map(|v| {
                let master = v["seriesMasterId"].as_str().and_then(|id| series.get(id));
                pim::event_in_series(v, master, calendar, zone)
            })
            .collect();
        let cached: Vec<Event> =
            self.store().events(account.id)?.into_iter().filter(|e| e.calendar_id() == calendar).collect();
        // A changed series changes the occurrences Graph did not send again.
        for event in &cached {
            let Some(id) = event.data.get(pim::SERIES_ID).and_then(Value::as_str) else { continue };
            if changed_series.contains(id)
                && !events.iter().any(|e| e.id == event.id)
                && let Some(master) = series.get(id)
            {
                let mut event = event.clone();
                pim::apply_series(&mut event, master);
                events.push(event);
            }
        }
        // Series Kastell created itself come back as their occurrences.
        removed.extend(cached.iter().filter(|e| e.data.contains_key(pim::SERIES_MASTER)).map(|e| e.id.clone()));
        if complete {
            // Graph says nothing about events before the range: they stay as
            // they were last seen.
            let gone = cached.iter().filter(|e| !events.iter().any(|n| n.id == e.id) && !is_over(e, range_start, zone));
            removed.extend(gone.map(|e| e.id.clone()));
        }
        let store = self.store();
        store.save_events(account.id, &events)?;
        store.delete_events(account.id, "", &removed)?;
        store.set_sync_state(account.id, &series_state(calendar), Some(&Value::Object(series).to_string()))?;
        store.set_sync_state(account.id, &key, Some(&delta))?;
        if complete {
            store.set_sync_state(account.id, &range_state(calendar), Some(&now.to_string()))?;
        }
        Ok(!events.is_empty() || !removed.is_empty())
    }

    /// The series masters known for a calendar (see [`series_state`]).
    fn graph_series(&self, account: &Account, calendar: &str) -> Result<Map<String, Value>> {
        let stored = self.store().sync_state(account.id, &series_state(calendar))?;
        Ok(stored.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
    }

    /// Creates or changes an event at Microsoft and caches it. An event
    /// moved to another calendar is created there and deleted where it was.
    pub(super) async fn save_graph_event(
        &self,
        account: &Account,
        existing: Option<&Event>,
        draft: &EventDraft,
    ) -> Result<Event> {
        let calendars = self.store().calendars(account.id)?;
        let calendar = if !draft.calendar_id.is_empty() {
            draft.calendar_id.clone()
        } else if let Some(event) = existing {
            event.calendar_id()
        } else {
            default_calendar(&calendars)
                .ok_or_else(|| Error::MissingCapability("a writable calendar".into()))?
                .id
                .clone()
        };
        let client = self.graph_client(account).await?;
        let moved = existing.filter(|e| e.calendar_id() != calendar);
        let saved = match existing {
            Some(event) if moved.is_none() => {
                client.patch(&format!("me/events/{}", id_path(&event.id)), pim::event_to_graph(draft, false)).await?
            }
            _ => {
                client
                    .post(&format!("me/calendars/{}/events", id_path(&calendar)), pim::event_to_graph(draft, true))
                    .await?
            }
        };
        if let Some(old) = moved {
            client.delete(&format!("me/events/{}", id_path(&old.id))).await?;
            self.store().delete_events(account.id, "", std::slice::from_ref(&old.id))?;
        }
        self.cache_graph_event(account, &calendar, &saved)
    }

    /// The copy of an event from another account at Microsoft (see
    /// [`Self::move_event`]).
    pub(super) async fn copy_graph_event(
        &self,
        account: &Account,
        original: &Event,
        draft: &EventDraft,
    ) -> Result<Event> {
        let calendar = match draft.calendar_id.is_empty() {
            false => draft.calendar_id.clone(),
            true => default_calendar(&self.store().calendars(account.id)?)
                .ok_or_else(|| Error::MissingCapability("a writable calendar".into()))?
                .id
                .clone(),
        };
        let body = pim::event_copy_to_graph(draft, &draft.copy_of(original)).ok_or_else(|| Error::Graph {
            code: "unsupportedRecurrence".into(),
            message: "Microsoft can't repeat an event like this".into(),
        })?;
        let client = self.graph_client(account).await?;
        let saved = client.post(&format!("me/calendars/{}/events", id_path(&calendar)), body).await?;
        self.cache_graph_event(account, &calendar, &saved)
    }

    /// Where a Microsoft series starts (local time), if `account` is a
    /// Microsoft account and the series is still there.
    pub(super) async fn graph_series_start(
        &self,
        account: &Account,
        series: &str,
    ) -> Result<Option<jiff::civil::DateTime>> {
        if !matches!(account.server, Server::Graph { .. }) {
            return Ok(None);
        }
        let client = self.graph_client(account).await?;
        match client.get::<Value>(&format!("me/events/{}", id_path(series))).await {
            Ok(master) => {
                Ok(pim::event_from_graph(&master, "", &jiff::tz::TimeZone::system()).and_then(|e| e.local_start()))
            }
            Err(error) if is_not_found(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Caches an event Graph gave back after it was written.
    fn cache_graph_event(&self, account: &Account, calendar: &str, saved: &Value) -> Result<Event> {
        let zone = jiff::tz::TimeZone::system();
        let series = self.graph_series(account, calendar)?;
        let master = saved["seriesMasterId"].as_str().and_then(|id| series.get(id));
        let event = pim::event_in_series(saved, master, calendar, &zone)
            .ok_or_else(|| Error::Graph { code: "noEvent".into(), message: "Graph gave no event back".into() })?;
        self.store().save_events(account.id, std::slice::from_ref(&event))?;
        Ok(event)
    }

    pub(super) async fn delete_graph_event(&self, account: &Account, id: &str) -> Result<()> {
        match self.graph_client(account).await?.delete(&format!("me/events/{}", id_path(id))).await {
            Ok(()) => {}
            Err(error) if is_not_found(&error) => {}
            Err(error) => return Err(error),
        }
        self.store().delete_events(account.id, "", &[id.to_owned()])
    }

    /// Brings the contact folders of a Microsoft account up to date. The
    /// default folder comes first.
    pub(super) async fn sync_graph_contacts(&self, account: &Account) -> Result<bool> {
        let client = self.graph_client(account).await?;
        let folders: Vec<Value> = client.get_all("me/contactFolders?$top=100&$select=id,displayName").await?;
        let mut books = vec![AddressBook {
            id: DEFAULT_CONTACTS.into(),
            name: "Contacts".into(),
            is_default: true,
            sort_order: 0,
            my_rights: Some(crate::model::AddressBookRights { may_write: true }),
            share_with: None,
            owner: String::new(),
            owner_name: String::new(),
        }];
        for folder in &folders {
            let Some(id) = folder["id"].as_str() else { continue };
            books.push(AddressBook {
                id: id.to_owned(),
                name: folder["displayName"].as_str().unwrap_or_default().to_owned(),
                is_default: false,
                sort_order: books.len() as u32,
                my_rights: Some(crate::model::AddressBookRights { may_write: true }),
                share_with: None,
                owner: String::new(),
                owner_name: String::new(),
            });
        }
        let cached = self.store().address_books(account.id)?;
        let mut changed = books != cached;
        if changed {
            self.store().replace_address_books(account.id, "", &books)?;
        }
        let gone: Vec<String> = self
            .store()
            .contacts(account.id)?
            .into_iter()
            .filter(|c| !books.iter().any(|b| in_book(c, &b.id)))
            .map(|c| c.id)
            .collect();
        if !gone.is_empty() {
            self.store().delete_contacts(account.id, "", &gone)?;
            changed = true;
        }
        for book in &books {
            changed |= self.sync_graph_contact_folder(account, &client, &book.id).await?;
        }
        Ok(changed)
    }

    async fn sync_graph_contact_folder(&self, account: &Account, client: &GraphClient, book: &str) -> Result<bool> {
        let key = contacts_state(book);
        let stored = self.store().sync_state(account.id, &key)?;
        let complete = stored.is_none();
        let mut link = stored.unwrap_or_else(|| match book {
            DEFAULT_CONTACTS => "me/contacts/delta".to_owned(),
            folder => format!("me/contactFolders/{}/contacts/delta", id_path(folder)),
        });
        let mut contacts = Vec::new();
        let mut removed = Vec::new();
        let delta = loop {
            let page: Page<Value> = match client.get_page(&link, Some(200)).await {
                Ok(page) => page,
                Err(Error::Graph { code, .. })
                    if !complete
                        && (code == "SyncStateNotFound" || code == "SyncStateInvalid" || code == "HTTP 410") =>
                {
                    self.store().set_sync_state(account.id, &key, None)?;
                    return Box::pin(self.sync_graph_contact_folder(account, client, book)).await;
                }
                Err(error) => return Err(error),
            };
            for value in &page.value {
                match (value.get("@removed"), value["id"].as_str()) {
                    (Some(_), Some(id)) => removed.push(id.to_owned()),
                    _ => contacts.extend(pim::contact_from_graph(value, book)),
                }
            }
            match (page.delta_link, page.next_link) {
                (Some(delta), _) => break delta,
                (None, Some(next)) => link = next,
                (None, None) => break link,
            }
        };
        if complete {
            removed.extend(
                self.store()
                    .contacts(account.id)?
                    .into_iter()
                    .filter(|c| in_book(c, book) && !contacts.iter().any(|n| n.id == c.id))
                    .map(|c| c.id),
            );
        }
        {
            let store = self.store();
            store.save_contacts(account.id, &contacts)?;
            store.delete_contacts(account.id, "", &removed)?;
            store.set_sync_state(account.id, &key, Some(&delta))?;
        }
        self.learn_contact_keys(&contacts);
        Ok(!contacts.is_empty() || !removed.is_empty())
    }

    /// Creates a contact in the default folder (`id` is `None`) or changes
    /// one, at Microsoft, and caches it.
    pub(super) async fn save_graph_contact(
        &self,
        account: &Account,
        id: Option<&str>,
        draft: &ContactDraft,
    ) -> Result<Contact> {
        let client = self.graph_client(account).await?;
        let body = pim::contact_to_graph(draft);
        let (saved, book) = match id {
            Some(id) => {
                let book = self
                    .store()
                    .contacts(account.id)?
                    .into_iter()
                    .find(|c| c.id == id)
                    .and_then(|c| c.address_book_ids.keys().next().cloned())
                    .unwrap_or_else(|| DEFAULT_CONTACTS.to_owned());
                (client.patch(&format!("me/contacts/{}", id_path(id)), body).await?, book)
            }
            None => (client.post("me/contacts", body).await?, DEFAULT_CONTACTS.to_owned()),
        };
        let contact = pim::contact_from_graph(&saved, &book)
            .ok_or_else(|| Error::Graph { code: "noContact".into(), message: "Graph gave no contact back".into() })?;
        self.store().save_contacts(account.id, std::slice::from_ref(&contact))?;
        self.learn_contact_keys(std::slice::from_ref(&contact));
        Ok(contact)
    }

    pub(super) async fn delete_graph_contact(&self, account: &Account, id: &str) -> Result<()> {
        match self.graph_client(account).await?.delete(&format!("me/contacts/{}", id_path(id))).await {
            Ok(()) => {}
            Err(error) if is_not_found(&error) => {}
            Err(error) => return Err(error),
        }
        self.store().delete_contacts(account.id, "", &[id.to_owned()])
    }

    pub(super) async fn graph_vacation(&self, account: &Account) -> Result<Vacation> {
        let setting: Value =
            self.graph_client(account).await?.get("me/mailboxSettings/automaticRepliesSetting").await?;
        Ok(pim::vacation_from_graph(&setting))
    }

    /// Graph has no versions of the settings, so there is a moment between
    /// the check and the change in which another device can still be faster.
    pub(super) async fn save_graph_vacation(
        &self,
        account: &Account,
        vacation: &Vacation,
        seen: &Vacation,
    ) -> Result<Vacation> {
        if self.graph_vacation(account).await? != *seen {
            return Err(Error::ChangedElsewhere);
        }
        let change = pim::vacation_to_graph(vacation);
        let sent = pim::vacation_from_graph(&change["automaticRepliesSetting"]);
        self.graph_client(account).await?.patch("me/mailboxSettings", change).await?;
        // Exchange rewrites the HTML, which must not count as a change of
        // someone else next time.
        let words = |v: &Vacation| -> Vec<String> {
            v.text_body.iter().flat_map(|text| text.split_whitespace()).map(str::to_owned).collect()
        };
        let same = |a: &Vacation, b: &Vacation| {
            (a.is_enabled, &a.from_date, &a.to_date) == (b.is_enabled, &b.from_date, &b.to_date) && words(a) == words(b)
        };
        match self.graph_vacation(account).await {
            Ok(stored) if same(&stored, &sent) => Ok(stored),
            // Someone else's change. The next one will be refused.
            Ok(_) => Ok(sent),
            Err(error) => {
                // At worst the next change is refused without need.
                tracing::warn!(%error, "the vacation reply was saved, but could not be read back");
                Ok(sent)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Repeat;
    use crate::secrets::MemoryStore;
    use serde_json::json;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    /// A stand-in for Microsoft's sign-in and Graph on one server.
    async fn microsoft() -> (MockServer, MicrosoftOAuth) {
        let server = MockServer::start().await;
        let base = Url::parse(&server.uri()).unwrap();
        let microsoft = MicrosoftOAuth {
            graph: base.join("/v1.0/").unwrap(),
            token_endpoint: base.join("/common/oauth2/v2.0/token").unwrap(),
            ..MicrosoftOAuth::new("app-1")
        };
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "displayName": "Ada Lovelace", "mail": null, "userPrincipalName": "ada@outlook.com"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1.0/$batch"))
            .respond_with(|request: &Request| {
                let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                let responses: Vec<_> = body["requests"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| match r["url"].as_str().unwrap() {
                        "/me/mailFolders/inbox?$select=id" => {
                            json!({"id": r["id"], "status": 200, "body": {"id": "inbox-id"}})
                        }
                        _ => json!({"id": r["id"], "status": 404, "body": {"error": {"code": "ErrorItemNotFound"}}}),
                    })
                    .collect();
                ResponseTemplate::new(200).set_body_json(json!({"responses": responses}))
            })
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/mailFolders"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
                {"id": "inbox-id", "displayName": "Posteingang", "parentFolderId": "root"}
            ]})))
            .mount(&server)
            .await;
        (server, microsoft)
    }

    fn kastell() -> (Kastell, Arc<MemoryStore>) {
        let secrets = Arc::new(MemoryStore::default());
        let kastell = Kastell::new(reqwest::Client::new(), Store::open_in_memory().unwrap(), secrets.clone());
        (kastell, secrets)
    }

    fn tokens(expires_at: Option<u64>) -> Tokens {
        Tokens { access_token: "at-1".into(), refresh_token: Some("rt-1".into()), expires_at }
    }

    #[tokio::test]
    async fn adds_a_microsoft_account_with_its_folders() {
        let (_server, microsoft) = microsoft().await;
        let (kastell, secrets) = kastell();
        let email = EmailAddress::parse("ada@outlook.com").unwrap();
        let account = kastell.finish_microsoft_account(email, &microsoft, tokens(None)).await.unwrap();
        assert_eq!(account.display_name, "ada@outlook.com", "named after the address, like every account");
        let identities = kastell.identities(&account).await.unwrap();
        assert_eq!(identities.len(), 1);
        assert_eq!((identities[0].name.as_str(), identities[0].email.as_str()), ("Ada Lovelace", "ada@outlook.com"));
        assert_eq!(account.graph_api(), Some(&microsoft.graph));
        assert_eq!(kastell.accounts().unwrap(), vec![account.clone()]);
        assert!(secrets.get(account.id, SecretKind::OAuthTokens).unwrap().is_some());
        let mailboxes = kastell.cached_mailboxes(account.id).unwrap();
        assert_eq!(mailboxes[0].role, Some(MailboxRole::Inbox));
        assert!(kastell.capabilities(&account).await.unwrap().vacation);
    }

    #[tokio::test]
    async fn a_refused_sign_in_saves_nothing() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/v1.0/me")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let microsoft = MicrosoftOAuth {
            graph: Url::parse(&format!("{}/v1.0/", server.uri())).unwrap(),
            ..MicrosoftOAuth::new("a")
        };
        let (kastell, _) = kastell();
        let email = EmailAddress::parse("ada@outlook.com").unwrap();
        let result = kastell.finish_microsoft_account(email, &microsoft, tokens(None)).await;
        assert!(matches!(result, Err(Error::Unauthorized)));
        assert!(kastell.accounts().unwrap().is_empty());
    }

    #[test]
    fn admin_consent_errors_carry_the_admin_page() {
        let microsoft = MicrosoftOAuth::new("app-1");
        let error = sign_in_error(&microsoft, Error::OAuth("access_denied: AADSTS90094: admin needed".into()));
        let Error::AdminConsentRequired { url } = error else { panic!("admin consent expected") };
        assert!(url.contains("adminconsent") && url.contains("app-1"));
        assert!(matches!(sign_in_error(&microsoft, Error::Unauthorized), Error::Unauthorized));
    }

    #[tokio::test]
    async fn calendars_contacts_and_vacation_sync_over_graph() {
        let (server, microsoft) = microsoft().await;
        // The token ran out: it is refreshed once, for all requests.
        Mock::given(method("POST"))
            .and(path("/common/oauth2/v2.0/token"))
            .and(body_string_contains("refresh_token=rt-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "at-2", "refresh_token": "rt-2", "expires_in": 3600
            })))
            .expect(1)
            .mount(&server)
            .await;
        let base = server.uri();
        Mock::given(method("GET"))
            .and(path("/v1.0/me/calendars"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
                {"id": "cal-1", "name": "Kalender", "hexColor": "#336699", "isDefaultCalendar": true, "canEdit": true}
            ]})))
            .mount(&server)
            .await;
        let calendar_base = base.clone();
        Mock::given(method("GET"))
            .and(path("/v1.0/me/calendars/cal-1/calendarView/delta"))
            .respond_with(move |request: &Request| {
                assert_eq!(request.headers["authorization"], "Bearer at-2");
                if request.url.query().is_some_and(|q| q.contains("deltatoken")) {
                    return ResponseTemplate::new(200).set_body_json(json!({
                        "value": [
                            {"id": "ev-1", "@removed": {"reason": "deleted"}},
                            // The series was renamed; its occurrence is not sent again.
                            {"id": "m-1", "type": "seriesMaster", "subject": "Daily", "isAllDay": false,
                             "start": {"dateTime": "2026-12-01T07:00:00.0000000", "timeZone": "UTC"},
                             "end": {"dateTime": "2026-12-01T07:15:00.0000000", "timeZone": "UTC"},
                             "recurrence": {"pattern": {"type": "daily", "interval": 1}}}
                        ],
                        "@odata.deltaLink": format!("{calendar_base}/v1.0/me/calendars/cal-1/calendarView/delta?$deltatoken=2"),
                    }));
                }
                assert!(request.url.query().unwrap().contains("startDateTime"));
                ResponseTemplate::new(200).set_body_json(json!({
                    "value": [{
                        "id": "ev-1", "subject": "Planung", "isAllDay": false, "type": "singleInstance",
                        "start": {"dateTime": "2026-12-21T09:00:00.0000000", "timeZone": "UTC"},
                        "end": {"dateTime": "2026-12-21T10:00:00.0000000", "timeZone": "UTC"}
                    }, {
                        "id": "m-1", "type": "seriesMaster", "subject": "Stand-up", "isAllDay": false,
                        "start": {"dateTime": "2026-12-01T07:00:00.0000000", "timeZone": "UTC"},
                        "end": {"dateTime": "2026-12-01T07:15:00.0000000", "timeZone": "UTC"},
                        "recurrence": {"pattern": {"type": "daily", "interval": 1}}
                    }, {
                        // Occurrences come with little more than their times.
                        "id": "o-1", "type": "occurrence", "seriesMasterId": "m-1",
                        "start": {"dateTime": "2026-12-22T07:00:00.0000000", "timeZone": "UTC"},
                        "end": {"dateTime": "2026-12-22T07:15:00.0000000", "timeZone": "UTC"}
                    }, {
                        // Of a series that started before the synced range.
                        "id": "o-2", "type": "occurrence", "seriesMasterId": "m-2",
                        "start": {"dateTime": "2026-12-24T00:00:00.0000000", "timeZone": "UTC"},
                        "end": {"dateTime": "2026-12-25T00:00:00.0000000", "timeZone": "UTC"}
                    }],
                    "@odata.deltaLink": format!("{calendar_base}/v1.0/me/calendars/cal-1/calendarView/delta?$deltatoken=1"),
                }))
            })
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/events/m-2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "m-2", "type": "seriesMaster", "subject": "Heiligabend", "isAllDay": true,
                "start": {"dateTime": "2020-12-24T00:00:00.0000000", "timeZone": "UTC"},
                "end": {"dateTime": "2020-12-25T00:00:00.0000000", "timeZone": "UTC"},
                "recurrence": {"pattern": {"type": "absoluteYearly", "interval": 1, "month": 12, "dayOfMonth": 24}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/contactFolders"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
            .mount(&server)
            .await;
        let contacts_base = base.clone();
        Mock::given(method("GET"))
            .and(path("/v1.0/me/contacts/delta"))
            .respond_with(move |_: &Request| {
                ResponseTemplate::new(200).set_body_json(json!({
                    "value": [{"id": "c-1", "givenName": "Bea", "surname": "Beispiel",
                               "emailAddresses": [{"address": "bea@example.org"}]}],
                    "@odata.deltaLink": format!("{contacts_base}/v1.0/me/contacts/delta?$deltatoken=1"),
                }))
            })
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/mailboxSettings/automaticRepliesSetting"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "status": "alwaysEnabled", "internalReplyMessage": "Bin weg."
            })))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/v1.0/me/mailboxSettings"))
            .and(body_string_contains("\"status\":\"disabled\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;

        let (kastell, secrets) = kastell();
        let email = EmailAddress::parse("ada@outlook.com").unwrap();
        let account = kastell.finish_microsoft_account(email, &microsoft, tokens(None)).await.unwrap();
        let expired = serde_json::to_string(&tokens(Some(1))).unwrap();
        secrets.set(account.id, SecretKind::OAuthTokens, &expired).unwrap();
        kastell.forget_connections(account.id);

        assert!(kastell.sync_calendars(&account).await.unwrap());
        let event = |id: &str| kastell.store().events(account.id).unwrap().into_iter().find(|e| e.id == id);
        assert_eq!(kastell.store().events(account.id).unwrap().len(), 3, "series are shown through their occurrences");
        assert_eq!(event("ev-1").unwrap().title(), "Planung");
        let standup = event("o-1").unwrap();
        assert_eq!((standup.title(), standup.repeat()), ("Stand-up".to_owned(), Repeat::Daily));
        let christmas = event("o-2").unwrap();
        assert_eq!((christmas.title(), christmas.repeat()), ("Heiligabend".to_owned(), Repeat::Yearly));
        assert!(christmas.is_all_day());
        assert_eq!(kastell.store().calendars(account.id).unwrap()[0].color.as_deref(), Some("#336699"));
        // The next round follows the delta link: the event was deleted,
        // the series renamed.
        assert!(kastell.sync_calendars(&account).await.unwrap());
        assert!(event("ev-1").is_none());
        assert_eq!(event("o-1").unwrap().title(), "Daily");
        assert_eq!(event("o-2").unwrap().title(), "Heiligabend");

        assert!(kastell.sync_contacts(&account).await.unwrap());
        let contacts = kastell.store().contacts(account.id).unwrap();
        assert_eq!(contacts[0].name_parts(), ("Bea".to_owned(), "Beispiel".to_owned()));

        let vacation = kastell.vacation(&account).await.unwrap();
        assert!(vacation.is_enabled);
        assert_eq!(vacation.text_body.as_deref(), Some("Bin weg."));
        let off = Vacation { is_enabled: false, ..vacation.clone() };
        kastell.save_vacation(&account, &off, &vacation).await.unwrap();
        assert!(kastell.filters(&account).await.is_err(), "no inbox rules over Graph yet");

        let stored: Tokens =
            serde_json::from_str(&secrets.get(account.id, SecretKind::OAuthTokens).unwrap().unwrap()).unwrap();
        assert_eq!(stored.refresh_token.as_deref(), Some("rt-2"));
    }

    #[tokio::test]
    async fn a_vacation_reply_changed_elsewhere_stays() {
        use std::sync::Mutex;
        let (server, microsoft) = microsoft().await;
        let settings = Arc::new(Mutex::new(json!({"status": "alwaysEnabled", "internalReplyMessage": "Bin weg."})));
        let shown = settings.clone();
        Mock::given(method("GET"))
            .and(path("/v1.0/me/mailboxSettings/automaticRepliesSetting"))
            .respond_with(move |_: &Request| ResponseTemplate::new(200).set_body_json(&*shown.lock().unwrap()))
            .mount(&server)
            .await;
        let kept = settings.clone();
        Mock::given(method("PATCH"))
            .and(path("/v1.0/me/mailboxSettings"))
            .respond_with(move |request: &Request| {
                let mut new = request.body_json::<Value>().unwrap()["automaticRepliesSetting"].clone();
                // Exchange makes a whole page of every text.
                let text = new["internalReplyMessage"].as_str().unwrap().to_owned();
                new["internalReplyMessage"] =
                    json!(format!("<html>\r\n<body>\r\n<div>{text}</div>\r\n</body>\r\n</html>"));
                *kept.lock().unwrap() = new;
                ResponseTemplate::new(200).set_body_json(json!({}))
            })
            .mount(&server)
            .await;
        let (kastell, _) = kastell();
        let email = EmailAddress::parse("ada@outlook.com").unwrap();
        let account = kastell.finish_microsoft_account(email, &microsoft, tokens(None)).await.unwrap();

        // Two changes in a row: what Exchange makes of the first one is not
        // someone else's change.
        let mut seen = kastell.vacation(&account).await.unwrap();
        for text in ["Bin im Urlaub.", "Bin am Meer."] {
            let vacation = Vacation { text_body: Some(text.into()), html_body: None, ..seen.clone() };
            seen = kastell.save_vacation(&account, &vacation, &seen).await.unwrap();
            assert_eq!(seen, kastell.vacation(&account).await.unwrap());
        }
        let theirs = json!({"status": "alwaysEnabled", "internalReplyMessage": "Bin bei Oma."});
        *settings.lock().unwrap() = theirs.clone();
        let off = Vacation { is_enabled: false, ..seen.clone() };
        let error = kastell.save_vacation(&account, &off, &seen).await.unwrap_err();
        assert!(matches!(error, Error::ChangedElsewhere), "{error}");
        assert_eq!(*settings.lock().unwrap(), theirs);
    }

    #[tokio::test]
    async fn the_calendar_range_moves_along() {
        use std::sync::Mutex;
        let (server, microsoft) = microsoft().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/calendars"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [{"id": "cal-1", "name": "K"}]})))
            .mount(&server)
            .await;
        let days_ahead = |days: i64| jiff::Timestamp::now() + jiff::SignedDuration::from_hours(24 * days);
        let event = |id: &str, days: i64| {
            let time = |hours| {
                let time = days_ahead(days) + jiff::SignedDuration::from_hours(hours);
                json!({"dateTime": time.strftime("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": "UTC"})
            };
            json!({"id": id, "subject": id, "isAllDay": false, "type": "singleInstance", "start": time(0), "end": time(1)})
        };
        // What a new range finds; `None` fails. Delta links find nothing new.
        let found = Arc::new(Mutex::new(Some(vec![event("old", -360), event("gone", 5), event("soon", 10)])));
        // Up to when each new range reached.
        let ends = Arc::new(Mutex::new(Vec::new()));
        let (base, answer, seen) = (server.uri(), found.clone(), ends.clone());
        Mock::given(method("GET"))
            .and(path("/v1.0/me/calendars/cal-1/calendarView/delta"))
            .respond_with(move |request: &Request| {
                let end = request.url.query_pairs().find(|(k, _)| k == "endDateTime").map(|(_, v)| v.into_owned());
                let value = match &end {
                    Some(_) => answer.lock().unwrap().clone(),
                    None => Some(vec![]),
                };
                seen.lock().unwrap().extend(end);
                let link = format!("{base}/v1.0/me/calendars/cal-1/calendarView/delta?$deltatoken=1");
                match value {
                    Some(value) => {
                        ResponseTemplate::new(200).set_body_json(json!({"value": value, "@odata.deltaLink": link}))
                    }
                    None => ResponseTemplate::new(500),
                }
            })
            .mount(&server)
            .await;
        let (kastell, _) = kastell();
        let email = EmailAddress::parse("ada@outlook.com").unwrap();
        let account = kastell.finish_microsoft_account(email, &microsoft, tokens(None)).await.unwrap();
        let ids = || {
            let mut ids: Vec<_> = kastell.store().events(account.id).unwrap().into_iter().map(|e| e.id).collect();
            ids.sort();
            ids
        };
        let chosen = |days: Option<i64>| {
            let time = days.map(|days| days_ahead(-days).to_string());
            kastell.store().set_sync_state(account.id, &range_state("cal-1"), time.as_deref()).unwrap();
        };
        kastell.sync_calendars(&account).await.unwrap();
        assert_eq!(ids(), ["gone", "old", "soon"]);
        kastell.sync_calendars(&account).await.unwrap();
        chosen(Some(89));
        kastell.sync_calendars(&account).await.unwrap();
        assert_eq!(ends.lock().unwrap().len(), 1, "the delta link is followed as long as the range is recent");

        // Three months later, "old" is further back than a new range reaches.
        let mut old = kastell.store().events(account.id).unwrap().into_iter().find(|e| e.id == "old").unwrap();
        old.data.insert("start".into(), json!(days_ahead(-400).strftime("%Y-%m-%dT%H:%M:%S").to_string()));
        kastell.store().save_events(account.id, &[old]).unwrap();
        chosen(Some(91));
        // The server fails at first: nothing is lost, and Kastell tries again.
        *found.lock().unwrap() = None;
        assert!(kastell.sync_calendars(&account).await.is_err());
        assert_eq!(ids(), ["gone", "old", "soon"]);
        *found.lock().unwrap() = Some(vec![event("soon", 10), event("far", 725)]);
        assert!(kastell.sync_calendars(&account).await.unwrap());
        assert_eq!(ids(), ["far", "old", "soon"], "deleted events go, those before the range stay");
        kastell.sync_calendars(&account).await.unwrap();
        assert_eq!(ends.lock().unwrap().len(), 3);

        // A range from before Kastell wrote down its date.
        chosen(None);
        kastell.sync_calendars(&account).await.unwrap();
        let ends = ends.lock().unwrap().clone();
        assert_eq!(ends.len(), 4);
        assert!(ends[3].parse::<jiff::Timestamp>().unwrap() > days_ahead(CALENDAR_FUTURE_DAYS - 1));
    }

    #[test]
    fn ranges_get_old() {
        let now: jiff::Timestamp = "2026-12-23T12:00:00Z".parse().unwrap();
        assert!(!range_is_old(Some("2026-12-23T12:00:00Z"), now));
        assert!(!range_is_old(Some("2026-09-25T12:00:00Z"), now));
        assert!(range_is_old(Some("2026-09-24T12:00:00Z"), now));
        for wrong in [None, Some(""), Some("2027-12-23T12:00:00Z")] {
            assert!(range_is_old(wrong, now), "{wrong:?}");
        }
    }

    #[tokio::test]
    async fn every_list_view_is_cached_for_the_next_visit() {
        use crate::list_view::{ListOptions, QuickFilter};
        let (server, microsoft) = microsoft().await;
        let message = |id: &str, conversation: &str, received: &str, read: bool| {
            json!({"id": id, "conversationId": conversation, "parentFolderId": "inbox-id",
                   "receivedDateTime": received, "subject": format!("Betreff {id}"),
                   "from": {"emailAddress": {"name": "Bea", "address": "bea@example.org"}},
                   "isRead": read, "bodyPreview": "Hallo"})
        };
        let all = json!([
            message("m3", "c1", "2026-12-20T12:00:00Z", false),
            message("m2", "c2", "2026-12-20T11:00:00Z", true),
            message("m1", "c1", "2026-12-20T10:00:00Z", true),
        ]);
        Mock::given(method("GET"))
            .and(path("/v1.0/me/mailFolders/inbox-id/messages"))
            .respond_with(move |request: &Request| {
                let unread = request.url.query_pairs().any(|(k, v)| k == "$filter" && v.contains("isRead eq false"));
                let value: Vec<_> =
                    all.as_array().unwrap().iter().filter(|m| !unread || m["isRead"] == false).cloned().collect();
                ResponseTemplate::new(200).set_body_json(json!({"value": value}))
            })
            .mount(&server)
            .await;
        let (kastell, _) = kastell();
        let email = EmailAddress::parse("ada@outlook.com").unwrap();
        let account = kastell.finish_microsoft_account(email, &microsoft, tokens(None)).await.unwrap();
        let messages = ListOptions { filter: QuickFilter::All, grouped: false };
        let unread = ListOptions { filter: QuickFilter::Unread, grouped: true };
        let ids = |listing: Vec<ListingEntry>| -> Vec<String> { listing.into_iter().map(|e| e.email.id).collect() };

        // Seen only with every message on its own: nothing of the default
        // list is cached, the view itself is.
        assert!(kastell.cached_view(account.id, "inbox-id", messages, 50).unwrap().is_empty());
        kastell.list_mailbox(&account, "inbox-id", messages, 50).await.unwrap();
        assert!(kastell.cached_listing(account.id, "inbox-id", 50).unwrap().is_empty());
        let cached = kastell.cached_view(account.id, "inbox-id", messages, 50).unwrap();
        assert!(cached.iter().all(|e| e.thread_size == 1));
        assert_eq!(ids(cached), ["m3", "m2", "m1"]);

        // Before the unread view was ever loaded, the default list stands in
        // for it, narrowed to unread messages; then its own list.
        kastell.list_mailbox(&account, "inbox-id", ListOptions::default(), 50).await.unwrap();
        assert_eq!(ids(kastell.cached_view(account.id, "inbox-id", unread, 50).unwrap()), ["m3"]);
        kastell.list_mailbox(&account, "inbox-id", unread, 50).await.unwrap();
        assert_eq!(ids(kastell.cached_view(account.id, "inbox-id", unread, 50).unwrap()), ["m3"]);
        assert_eq!(ids(kastell.cached_view(account.id, "inbox-id", ListOptions::default(), 50).unwrap()), ["m3", "m2"]);

        // A message read since leaves the cached unread list.
        kastell
            .store()
            .update_email(account.id, "m3", |e| {
                e.keywords.insert(crate::model::keyword::SEEN.into(), true);
            })
            .unwrap();
        assert!(kastell.cached_view(account.id, "inbox-id", unread, 50).unwrap().is_empty());
    }
}
