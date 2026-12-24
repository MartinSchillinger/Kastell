//! Calendars, events and meeting invitations.
//!
//! A JMAP account keeps them on its JMAP server, a Microsoft account behind
//! Graph, and all others on a CalDAV server. Only JMAP has calendars of other
//! owners; elsewhere `owner` is always `""`.

use super::*;
use serde_json::{Value, json};

impl Kastell {
    pub fn cached_calendars(&self, account: AccountId) -> Result<Vec<Calendar>> {
        self.reads().calendars(account)
    }

    /// The cached events of an account; recurring ones once each.
    pub fn cached_events(&self, account: AccountId) -> Result<Vec<Event>> {
        self.reads().events(account)
    }

    /// Brings the calendar cache up to date, like [`Self::sync_contacts`]:
    /// the user's own calendars and those other users share with them.
    pub async fn sync_calendars(&self, account: &Account) -> Result<bool> {
        if account.is_shared() {
            // Shared folders are mail only; their owner's calendars and
            // contacts come through the parent account, if shared.
            return Ok(false);
        }
        match &account.server {
            Server::Jmap { .. } => self.sync_jmap_calendars(account).await,
            Server::Imap(_) | Server::Dav(_) => {
                self.sync_dav_calendars(account).await.map_err(|error| dav::dav_error(account, error))
            }
            Server::Graph { .. } => self.sync_graph_calendars(account).await,
        }
    }

    /// [`Self::sync_calendars`] over JMAP.
    pub(super) async fn sync_jmap_calendars(&self, account: &Account) -> Result<bool> {
        let mut client = self.connect(account).await?;
        if client.calendars_account_id().is_err() {
            return Ok(false);
        }
        let mut changed = self.sync_calendars_of(account, &client, "", "").await?;
        // A calendar shared since the session was fetched shows up as a new
        // account in a fresh session.
        if client.session_is_stale() {
            client = self.connect(account).await?;
        }
        let mut owners = Vec::new();
        for (owner, name) in client.session().shared_accounts(capability::CALENDARS) {
            match self.sync_calendars_of(account, &client.owned_by(&owner), &owner, &name).await {
                Ok(owner_changed) => {
                    changed |= owner_changed;
                    owners.push(owner);
                }
                Err(error) if shares_nothing(&error) => {}
                Err(error) => return Err(error),
            }
        }
        self.store().keep_calendar_owners(account.id, &owners)?;
        Ok(changed)
    }

    /// Syncs the calendars of one owner, `""` for the user's own.
    pub(super) async fn sync_calendars_of(
        &self,
        account: &Account,
        client: &JmapClient,
        owner: &str,
        name: &str,
    ) -> Result<bool> {
        let mark = |mut event: Event| {
            event.owner = owner.to_owned();
            event
        };
        let mut calendars = client.calendars().await?;
        for calendar in &mut calendars {
            calendar.owner = owner.to_owned();
            calendar.owner_name = name.to_owned();
        }
        let cached: Vec<Calendar> =
            self.store().calendars(account.id)?.into_iter().filter(|c| c.owner == owner).collect();
        let calendars_changed = cached != calendars;
        if calendars_changed {
            self.store().replace_calendars(account.id, owner, &calendars)?;
        }
        let state_key = if owner.is_empty() { EVENT_STATE.to_owned() } else { format!("{EVENT_STATE}:{owner}") };
        // When someone shares another calendar, or stops sharing one, its
        // events come or go without showing up as changes: fetch them all.
        let ids = |list: &[Calendar]| list.iter().map(|c| c.id.clone()).collect::<std::collections::BTreeSet<_>>();
        if !owner.is_empty() && ids(&cached) != ids(&calendars) {
            self.store().set_sync_state(account.id, &state_key, None)?;
        }
        let Some(mut state) = self.store().sync_state(account.id, &state_key)? else {
            let (state, events) = client.all_events().await?;
            let events: Vec<Event> = events.into_iter().map(mark).collect();
            let store = self.store();
            store.replace_events(account.id, owner, &events)?;
            store.set_sync_state(account.id, &state_key, Some(&state))?;
            return Ok(true);
        };
        let mut changed = calendars_changed;
        loop {
            let changes = match client.event_changes(&state, 500).await {
                Err(Error::Jmap { kind, .. }) if kind == "cannotCalculateChanges" => {
                    self.store().set_sync_state(account.id, &state_key, None)?;
                    return Box::pin(self.sync_calendars_of(account, client, owner, name)).await;
                }
                other => other?,
            };
            let store = self.store();
            let updated: Vec<Event> = changes.changed.into_iter().map(mark).collect();
            store.save_events(account.id, &updated)?;
            store.delete_events(account.id, owner, &changes.destroyed)?;
            store.set_sync_state(account.id, &state_key, Some(&changes.new_state))?;
            changed |= !updated.is_empty() || !changes.destroyed.is_empty();
            state = changes.new_state;
            if !changes.has_more {
                return Ok(changed);
            }
        }
    }

    /// The user's own calendars, from the cache or else the server.
    pub(super) async fn own_calendars(&self, account: &Account, client: &JmapClient) -> Result<Vec<Calendar>> {
        let calendars: Vec<Calendar> =
            self.store().calendars(account.id)?.into_iter().filter(|c| c.owner.is_empty()).collect();
        if !calendars.is_empty() {
            return Ok(calendars);
        }
        let calendars = client.calendars().await?;
        self.store().replace_calendars(account.id, "", &calendars)?;
        Ok(calendars)
    }

    /// Creates an event (`existing` is `None`) or updates one, and caches the
    /// event as the server now has it. A new event without a calendar goes
    /// to the default one.
    pub async fn save_event(&self, account: &Account, existing: Option<&Event>, draft: &EventDraft) -> Result<Event> {
        let owner = existing.map(|e| e.owner.clone()).unwrap_or_default();
        self.save_event_in(account, &owner, existing, draft).await
    }

    /// Like [`Self::save_event`], in the calendars of `owner` (`""` for the
    /// user's own, else another user's account that shares them).
    pub async fn save_event_in(
        &self,
        account: &Account,
        owner: &str,
        existing: Option<&Event>,
        draft: &EventDraft,
    ) -> Result<Event> {
        match &account.server {
            Server::Jmap { .. } => self.save_jmap_event(account, owner, existing, draft).await,
            Server::Imap(_) | Server::Dav(_) => self.save_dav_event(account, existing, draft).await,
            Server::Graph { .. } => self.save_graph_event(account, existing, draft).await,
        }
    }

    /// Moves an event to a calendar of another account, or of another owner
    /// in the same account (`to_owner`, as in [`Self::save_event_in`]): it
    /// is created in `draft.calendar_id` from the draft and what else the
    /// original has that means the same everywhere (see
    /// [`EventDraft::copy_of`]), then deleted where it was. A Microsoft
    /// series moves as a whole. If the original can't be deleted, the copy
    /// stays and the error says so ([`Error::NotMoved`]).
    pub async fn move_event(
        &self,
        from: &Account,
        event: &Event,
        to: &Account,
        to_owner: &str,
        draft: &EventDraft,
    ) -> Result<Event> {
        if matches!(from.server, Server::Imap(_) | Server::Dav(_)) && event.id.contains('#') {
            // Deleting it would delete the others in its file too.
            return Err(Error::Dav("events that share a file with others can't be moved yet".into()));
        }
        let mut draft = draft.clone();
        let series = event.data.get(crate::backend::graph::pim::SERIES_ID).and_then(Value::as_str);
        if let Some(series) = series {
            // Graph's events are the occurrences: the copy starts where the
            // series does.
            if let Some(first) = self.graph_series_start(from, series).await?
                && let Some(this) = event.local_start()
                && let Ok(shift) = this.date().until(first)
            {
                draft.start = draft.start.checked_add(shift).unwrap_or(draft.start);
                draft.end = draft.end.checked_add(shift).unwrap_or(draft.end);
            }
        }
        let copy = match &to.server {
            Server::Jmap { .. } => self.copy_jmap_event(to, to_owner, event, &draft).await?,
            Server::Imap(_) | Server::Dav(_) => self.copy_dav_event(to, event, &draft).await?,
            Server::Graph { .. } => self.copy_graph_event(to, event, &draft).await?,
        };
        let original = series.unwrap_or(&event.id);
        if let Err(error) = self.delete_event_in(from, &event.owner, original).await {
            return Err(Error::NotMoved { copy_id: copy.id, source: Box::new(error) });
        }
        if series.is_some() {
            // The other occurrences go with the next sync; until then they
            // would show twice.
            let gone: Vec<String> = self
                .store()
                .events(from.id)?
                .into_iter()
                .filter(|e| e.data.get(crate::backend::graph::pim::SERIES_ID).and_then(Value::as_str) == series)
                .map(|e| e.id)
                .collect();
            self.store().delete_events(from.id, "", &gone)?;
        }
        Ok(copy)
    }

    /// The copy of an event from another account or owner over JMAP (see
    /// [`Self::move_event`]).
    pub(super) async fn copy_jmap_event(
        &self,
        account: &Account,
        owner: &str,
        original: &Event,
        draft: &EventDraft,
    ) -> Result<Event> {
        let client = self.connect(account).await?.owned_by(owner);
        let mut data = draft.copy_of(original);
        let calendar = match draft.calendar_id.is_empty() {
            false => draft.calendar_id.clone(),
            true => self.writable_default(account, &client).await?,
        };
        data.insert("calendarIds".into(), json!({ calendar: true }));
        let id = client.create_event_from(Value::Object(data)).await?;
        self.cache_jmap_event(account, &client, owner, &id).await
    }

    /// The default calendar of the client's owner that may be written.
    async fn writable_default(&self, account: &Account, client: &JmapClient) -> Result<String> {
        let calendars = self.own_calendars(account, client).await?;
        Ok(default_calendar(&calendars).ok_or(Error::NotAllowed(NotAllowed::NoWritableCalendar))?.id.clone())
    }

    /// Fetches an event the user just wrote and caches it.
    async fn cache_jmap_event(&self, account: &Account, client: &JmapClient, owner: &str, id: &str) -> Result<Event> {
        let mut event = client
            .events(&[id.to_owned()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::Jmap { kind: "notFound".into(), description: format!("event {id} is gone") })?;
        event.owner = owner.to_owned();
        self.store().save_events(account.id, std::slice::from_ref(&event))?;
        Ok(event)
    }

    /// [`Self::save_event_in`] over JMAP.
    pub(super) async fn save_jmap_event(
        &self,
        account: &Account,
        owner: &str,
        existing: Option<&Event>,
        draft: &EventDraft,
    ) -> Result<Event> {
        let client = self.connect(account).await?.owned_by(owner);
        let id = match existing {
            Some(event) => {
                client.update_event(event, draft).await?;
                event.id.clone()
            }
            None => {
                let mut draft = draft.clone();
                if draft.calendar_id.is_empty() {
                    draft.calendar_id = self.writable_default(account, &client).await?;
                }
                client.create_event(&draft).await?
            }
        };
        self.cache_jmap_event(account, &client, owner, &id).await
    }

    /// The meeting invitation in an email, if it carries one the server
    /// can read.
    pub async fn invitation(&self, account: &Account, email: &Email) -> Result<Option<Invitation>> {
        let Some(blob) = crate::model::invitation_part(email).and_then(|p| p.blob_id.clone()) else { return Ok(None) };
        if !account.features().invitations {
            return Ok(None);
        }
        let client = self.connect(account).await?;
        if client.calendars_account_id().is_err() {
            return Ok(None);
        }
        client.invitation(&blob, &account.email.to_string()).await
    }

    /// Answers an invitation (see [`JmapClient::answer_invitation`]): new
    /// events go to the default calendar. Returns the invitation as it now
    /// stands.
    pub async fn answer_invitation(
        &self,
        account: &Account,
        invitation: &Invitation,
        reply: Reply,
    ) -> Result<Invitation> {
        let client = self.connect(account).await?;
        let calendars = self.own_calendars(account, &client).await?;
        let calendar_id = default_calendar(&calendars).map(|c| c.id.clone()).unwrap_or_default();
        let id = client.answer_invitation(invitation, reply, &calendar_id).await?;
        let event = client.events(std::slice::from_ref(&id)).await?.into_iter().next();
        if let Some(event) = &event {
            self.store().save_events(account.id, std::slice::from_ref(event))?;
        }
        Ok(Invitation { existing: event, ..invitation.clone() })
    }

    /// Removes a cancelled meeting from the calendar.
    pub async fn remove_cancelled_meeting(&self, account: &Account, invitation: &Invitation) -> Result<Invitation> {
        if let Some(event) = &invitation.existing {
            self.delete_event(account, &event.id).await?;
        }
        Ok(Invitation { existing: None, ..invitation.clone() })
    }

    /// Creates a calendar of the user's own and brings the cache up to date.
    pub async fn create_calendar(
        &self,
        account: &Account,
        name: &str,
        color: Option<&str>,
        default: bool,
    ) -> Result<String> {
        let id = self.connect(account).await?.create_calendar(name, color, default).await?;
        self.sync_calendars(account).await?;
        Ok(id)
    }

    /// Changes a calendar (name, colour, shown, switched on, order) and
    /// brings the cache up to date.
    pub async fn update_calendar(
        &self,
        account: &Account,
        owner: &str,
        id: &str,
        change: &CalendarChange,
    ) -> Result<()> {
        self.update_calendars(account, owner, &[(id.to_owned(), change.clone())]).await
    }

    /// Changes several calendars of one owner, for example their order,
    /// and syncs once at the end.
    pub async fn update_calendars(
        &self,
        account: &Account,
        owner: &str,
        changes: &[(String, CalendarChange)],
    ) -> Result<()> {
        match &account.server {
            Server::Jmap { .. } => self.update_jmap_calendars(account, owner, changes).await,
            // Kastell's own settings there; the servers do not know them.
            Server::Imap(_) | Server::Dav(_) | Server::Graph { .. } => self.update_dav_calendars(account, changes),
        }
    }

    /// [`Self::update_calendars`] over JMAP.
    pub(super) async fn update_jmap_calendars(
        &self,
        account: &Account,
        owner: &str,
        changes: &[(String, CalendarChange)],
    ) -> Result<()> {
        let client = self.connect(account).await?.owned_by(owner);
        for (id, change) in changes {
            client.update_calendar(id, change).await?;
        }
        self.sync_calendars(account).await.map(drop)
    }

    pub async fn set_default_calendar(&self, account: &Account, id: &str) -> Result<()> {
        self.connect(account).await?.set_default_calendar(id).await?;
        self.sync_calendars(account).await.map(drop)
    }

    /// Deletes a calendar of the user's own and its events on the server and
    /// in the cache.
    pub async fn delete_calendar(&self, account: &Account, id: &str) -> Result<()> {
        self.connect(account).await?.destroy_calendar(id).await?;
        let gone: Vec<String> = self
            .store()
            .events(account.id)?
            .into_iter()
            .filter(|e| e.owner.is_empty() && e.calendar_id() == id)
            .map(|e| e.id)
            .collect();
        self.store().delete_events(account.id, "", &gone)?;
        self.sync_calendars(account).await.map(drop)
    }

    /// Shares a calendar of the user's own with another user of the server,
    /// found by address, or changes what they may do. `None` stops sharing.
    pub async fn share_calendar(
        &self,
        account: &Account,
        id: &str,
        email: &str,
        rights: Option<ShareRights>,
    ) -> Result<()> {
        let principal = self.connect(account).await?.find_principal(email).await?;
        self.set_calendar_share(account, id, &principal, rights).await
    }

    /// Like [`Self::share_calendar`], for a principal known by id, for
    /// example to stop sharing with someone in the list of shares.
    pub async fn set_calendar_share(
        &self,
        account: &Account,
        id: &str,
        principal: &str,
        rights: Option<ShareRights>,
    ) -> Result<()> {
        self.connect(account).await?.share_calendar(id, principal, rights).await?;
        self.sync_calendars(account).await.map(drop)
    }

    pub async fn delete_event(&self, account: &Account, id: &str) -> Result<()> {
        self.delete_event_in(account, "", id).await
    }

    /// Like [`Self::delete_event`], in the calendars of `owner`.
    pub async fn delete_event_in(&self, account: &Account, owner: &str, id: &str) -> Result<()> {
        match &account.server {
            Server::Jmap { .. } => self.delete_jmap_event(account, owner, id).await,
            Server::Imap(_) | Server::Dav(_) => self.delete_dav_event(account, id).await,
            Server::Graph { .. } => self.delete_graph_event(account, id).await,
        }
    }

    /// [`Self::delete_event_in`] over JMAP.
    pub(super) async fn delete_jmap_event(&self, account: &Account, owner: &str, id: &str) -> Result<()> {
        self.connect(account).await?.owned_by(owner).destroy_event(id).await?;
        self.store().delete_events(account.id, owner, &[id.to_owned()])
    }
}
