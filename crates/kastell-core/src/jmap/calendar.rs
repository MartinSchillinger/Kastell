//! Calendars and events over JMAP for Calendars. The types are in
//! [`crate::model`].

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::client::{GetResponse, response_args};
use super::{JmapClient, MethodCall, capability};
use crate::model::calendar::*;
use crate::{Error, Result};

const USING: &[&str] = &[capability::CORE, capability::CALENDARS];

impl JmapClient {
    /// The same connection, with mail, calendar and contact calls going to
    /// the account `owner` (another user's, shared with this one). Empty
    /// means the own account.
    pub fn owned_by(&self, owner: &str) -> Self {
        let mut client = self.clone();
        client.shared_owner = (!owner.is_empty()).then(|| owner.to_owned());
        client
    }

    pub fn calendars_account_id(&self) -> Result<String> {
        if let Some(owner) = &self.shared_owner {
            return Ok(owner.clone());
        }
        self.session()
            .primary_account(capability::CALENDARS)
            .map(str::to_owned)
            .ok_or_else(|| Error::MissingCapability(capability::CALENDARS.into()))
    }

    pub async fn calendars(&self) -> Result<Vec<Calendar>> {
        let account = self.calendars_account_id()?;
        let mut list: Vec<Calendar> = self.get_all(USING, "Calendar/get", &account).await?;
        list.sort_by(|a, b| {
            b.is_default.cmp(&a.is_default).then(a.sort_order.cmp(&b.sort_order)).then(a.name.cmp(&b.name))
        });
        Ok(list)
    }

    async fn calendar_set(&self, mut args: Value) -> Result<Value> {
        args["accountId"] = json!(self.calendars_account_id()?);
        let responses = self.call(USING, &[MethodCall("Calendar/set".into(), args, "s".into())]).await?;
        Ok(response_args(&responses, "s")?.clone())
    }

    /// Creates a calendar and returns its id. With `default`, it becomes the
    /// calendar new events go to.
    pub async fn create_calendar(&self, name: &str, color: Option<&str>, default: bool) -> Result<String> {
        let mut calendar = json!({"name": name});
        if let Some(color) = color {
            calendar["color"] = json!(color);
        }
        let mut args = json!({"create": {"new": calendar}});
        if default {
            args["onSuccessSetIsDefault"] = json!("#new");
        }
        let response = self.calendar_set(args).await?;
        if let Some(error) = response["notCreated"].get("new") {
            return Err(set_error(error));
        }
        response["created"]["new"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Jmap { kind: "serverFail".into(), description: "no id for new calendar".into() })
    }

    pub async fn update_calendar(&self, id: &str, change: &CalendarChange) -> Result<()> {
        let response = self.calendar_set(json!({"update": { id: change.patch() }})).await?;
        match response["notUpdated"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    /// Makes a calendar the one new events go to.
    pub async fn set_default_calendar(&self, id: &str) -> Result<()> {
        self.calendar_set(json!({"onSuccessSetIsDefault": id})).await.map(drop)
    }

    /// The principal (user) with an address. Servers may forbid looking up
    /// users; Stalwart does unless its admin allows directory queries.
    pub async fn find_principal(&self, email: &str) -> Result<String> {
        let account = self.calendars_account_id()?;
        let using = [capability::CORE, capability::PRINCIPALS];
        let call = MethodCall(
            "Principal/query".into(),
            json!({"accountId": account, "filter": {"email": email.trim()}}),
            "q".into(),
        );
        let responses = self.call(&using, &[call]).await?;
        response_args(&responses, "q")?["ids"]
            .as_array()
            .and_then(|ids| ids.first())
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| Error::Jmap { kind: "notFound".into(), description: format!("no user {email}") })
    }

    /// Names (addresses where known) of principals by id.
    pub async fn principal_names(&self, ids: &[String]) -> Result<BTreeMap<String, String>> {
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let account = self.calendars_account_id()?;
        let using = [capability::CORE, capability::PRINCIPALS];
        let call = MethodCall(
            "Principal/get".into(),
            json!({"accountId": account, "ids": ids, "properties": ["name", "email"]}),
            "g".into(),
        );
        let responses = self.call(&using, &[call]).await?;
        let mut names = BTreeMap::new();
        for principal in response_args(&responses, "g")?["list"].as_array().into_iter().flatten() {
            let id = principal["id"].as_str().unwrap_or_default().to_owned();
            let name = principal["email"].as_str().or_else(|| principal["name"].as_str()).unwrap_or(&id).to_owned();
            names.insert(id, name);
        }
        Ok(names)
    }

    /// Shares a calendar with a principal, changes their rights, or stops
    /// sharing with `None`.
    pub async fn share_calendar(&self, id: &str, principal: &str, rights: Option<ShareRights>) -> Result<()> {
        let value = rights.map_or(Value::Null, ShareRights::to_json);
        let path = format!("shareWith/{}", principal.replace('~', "~0").replace('/', "~1"));
        let response = self.calendar_set(json!({"update": { id: { path: value } }})).await?;
        match response["notUpdated"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    /// Deletes a calendar with all its events.
    pub async fn destroy_calendar(&self, id: &str) -> Result<()> {
        let response = self.calendar_set(json!({"destroy": [id], "onDestroyRemoveEvents": true})).await?;
        match response["notDestroyed"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    /// Every event and the state to sync on from.
    pub async fn all_events(&self) -> Result<(String, Vec<Event>)> {
        let account = self.calendars_account_id()?;
        let calls = [MethodCall("CalendarEvent/get".into(), json!({"accountId": account, "ids": null}), "g".into())];
        let responses = self.call(USING, &calls).await?;
        let args = response_args(&responses, "g")?;
        let state = args["state"].as_str().unwrap_or_default().to_owned();
        let events: GetResponse<Event> = serde_json::from_value(args.clone())?;
        Ok((state, events.list))
    }

    pub async fn events(&self, ids: &[String]) -> Result<Vec<Event>> {
        let account = self.calendars_account_id()?;
        let calls = [MethodCall("CalendarEvent/get".into(), json!({"accountId": account, "ids": ids}), "g".into())];
        let responses = self.call(USING, &calls).await?;
        let events: GetResponse<Event> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        Ok(events.list)
    }

    pub async fn event_changes(&self, since_state: &str, max_changes: u64) -> Result<EventChanges> {
        let account = self.calendars_account_id()?;
        let get = |path: &str, id: &str| {
            MethodCall(
                "CalendarEvent/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "c", "name": "CalendarEvent/changes", "path": path}
                }),
                id.into(),
            )
        };
        let calls = [
            MethodCall(
                "CalendarEvent/changes".into(),
                json!({"accountId": account, "sinceState": since_state, "maxChanges": max_changes}),
                "c".into(),
            ),
            get("/created", "n"),
            get("/updated", "u"),
        ];
        let responses = self.call(USING, &calls).await?;
        let changes = response_args(&responses, "c")?;
        let created: GetResponse<Event> = serde_json::from_value(response_args(&responses, "n")?.clone())?;
        let updated: GetResponse<Event> = serde_json::from_value(response_args(&responses, "u")?.clone())?;
        Ok(EventChanges {
            new_state: changes["newState"].as_str().unwrap_or_default().to_owned(),
            has_more: changes["hasMoreChanges"].as_bool().unwrap_or(false),
            changed: created.list.into_iter().chain(updated.list).collect(),
            destroyed: serde_json::from_value(changes["destroyed"].clone()).unwrap_or_default(),
        })
    }

    pub async fn create_event(&self, draft: &EventDraft) -> Result<String> {
        self.create_event_from(draft.new_event()).await
    }

    /// Creates an event from its whole JSCalendar object, `calendarIds`
    /// included, and returns its id.
    pub async fn create_event_from(&self, event: Value) -> Result<String> {
        let account = self.calendars_account_id()?;
        let call =
            MethodCall("CalendarEvent/set".into(), json!({"accountId": account, "create": {"new": event}}), "s".into());
        let responses = self.call(USING, &[call]).await?;
        let args = response_args(&responses, "s")?;
        if let Some(error) = args["notCreated"].get("new") {
            return Err(set_error(error));
        }
        args["created"]["new"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Jmap { kind: "serverFail".into(), description: "no id for new event".into() })
    }

    /// Updates the edited properties, and moves the event if its calendar changed.
    pub async fn update_event(&self, event: &Event, draft: &EventDraft) -> Result<()> {
        let account = self.calendars_account_id()?;
        let mut patch = draft.properties();
        if event.calendar_id() != draft.calendar_id && !draft.calendar_id.is_empty() {
            patch.insert("calendarIds".into(), json!({ draft.calendar_id.clone(): true }));
        }
        let call = MethodCall(
            "CalendarEvent/set".into(),
            json!({"accountId": account, "update": { event.id.clone(): patch }}),
            "s".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        match response_args(&responses, "s")?["notUpdated"].get(&event.id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    pub async fn destroy_event(&self, id: &str) -> Result<()> {
        let account = self.calendars_account_id()?;
        let call = MethodCall("CalendarEvent/set".into(), json!({"accountId": account, "destroy": [id]}), "s".into());
        let responses = self.call(USING, &[call]).await?;
        match response_args(&responses, "s")?["notDestroyed"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }
}

pub(super) fn set_error(error: &Value) -> Error {
    Error::Jmap {
        kind: error["type"].as_str().unwrap_or("serverFail").to_owned(),
        description: error["description"].as_str().unwrap_or_default().to_owned(),
    }
}
