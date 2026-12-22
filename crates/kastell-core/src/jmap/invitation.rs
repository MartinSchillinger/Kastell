//! Meeting invitations (iTIP over email, RFC 6047).
//!
//! The server reads the iCalendar attachment (`CalendarEvent/parse`) and
//! sends the answer to the organizer itself (`sendSchedulingMessages`), so
//! Kastell never writes iCalendar.

use serde_json::{Value, json};

use super::calendar::set_error;
use super::client::response_args;
use super::{Event, JmapClient, MethodCall, capability};
use crate::model::invitation::*;
use crate::{Error, Result};

const USING: &[&str] = &[capability::CORE, capability::CALENDARS];
const USING_PARSE: &[&str] = &[capability::CORE, capability::CALENDARS, capability::CALENDARS_PARSE];

impl JmapClient {
    /// Reads the invitation in a blob. `None` if the server cannot parse
    /// calendars or the blob holds no event.
    pub async fn invitation(&self, blob_id: &str, fallback_address: &str) -> Result<Option<Invitation>> {
        if !self.session().has_capability(capability::CALENDARS_PARSE) {
            return Ok(None);
        }
        let account = self.calendars_account_id()?;
        let calls = [
            MethodCall("CalendarEvent/parse".into(), json!({"accountId": account, "blobIds": [blob_id]}), "p".into()),
            MethodCall("ParticipantIdentity/get".into(), json!({"accountId": account}), "i".into()),
        ];
        let responses = self.call(USING_PARSE, &calls).await?;
        let parsed = &response_args(&responses, "p")?["parsed"][blob_id];
        let Some(mut data) = parsed.as_array().and_then(|events| events.first()).and_then(Value::as_object).cloned()
        else {
            return Ok(None);
        };
        let method = match data.get("method").and_then(Value::as_str).map(str::to_ascii_lowercase).as_deref() {
            Some("request") => Method::Request,
            Some("cancel") => Method::Cancel,
            _ => Method::Other,
        };
        data.remove("id");
        data.remove("calendarIds");
        let mut addresses: Vec<String> = response_args(&responses, "i")
            .ok()
            .and_then(|args| args["list"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|identity| identity["calendarAddress"].as_str().map(str::to_owned))
            .collect();
        addresses.push(format!("mailto:{fallback_address}"));
        let event =
            Event { id: String::new(), calendar_ids: Default::default(), owner: String::new(), etag: None, data };
        let mut invitation = Invitation { method, event, existing: None, addresses };
        let uid = invitation.uid().to_owned();
        if !uid.is_empty() {
            invitation.existing = self.event_by_uid(&uid).await?;
        }
        Ok(Some(invitation))
    }

    /// The event with this iCalendar UID, if the user has it.
    pub async fn event_by_uid(&self, uid: &str) -> Result<Option<Event>> {
        let account = self.calendars_account_id()?;
        let calls = [
            MethodCall("CalendarEvent/query".into(), json!({"accountId": account, "filter": {"uid": uid}}), "q".into()),
            MethodCall(
                "CalendarEvent/get".into(),
                json!({"accountId": account, "#ids": {"resultOf": "q", "name": "CalendarEvent/query", "path": "/ids"}}),
                "g".into(),
            ),
        ];
        let responses = self.call(USING, &calls).await?;
        let list = response_args(&responses, "g")?["list"].clone();
        let mut events: Vec<Event> = serde_json::from_value(list)?;
        // Only the master event, not overrides that some servers list apart.
        events.retain(|e| e.data.get("uid").and_then(Value::as_str) == Some(uid));
        Ok(events.into_iter().next())
    }

    /// Answers an invitation: sets the user's status on the event in the
    /// calendar (adding the event to `calendar_id` first if needed), and lets
    /// the server tell the organizer. Returns the event's id.
    pub async fn answer_invitation(&self, invitation: &Invitation, reply: Reply, calendar_id: &str) -> Result<String> {
        let account = self.calendars_account_id()?;
        let (args, key) = match &invitation.existing {
            Some(event) => {
                let me = invitation.my_key(event).ok_or_else(not_invited)?;
                let patch = json!({ format!("participants/{me}/participationStatus"): reply.as_str() });
                (
                    json!({"accountId": account, "update": {event.id.clone(): patch}, "sendSchedulingMessages": true}),
                    event.id.clone(),
                )
            }
            None => {
                if !invitation.invites_me() {
                    return Err(not_invited());
                }
                let event = invitation.new_event(calendar_id, reply);
                (json!({"accountId": account, "create": {"new": event}, "sendSchedulingMessages": true}), "new".into())
            }
        };
        let responses = self.call(USING, &[MethodCall("CalendarEvent/set".into(), args, "s".into())]).await?;
        let args = response_args(&responses, "s")?;
        if let Some(error) = args["notUpdated"].get(&key).or_else(|| args["notCreated"].get(&key)) {
            return Err(set_error(error));
        }
        match &invitation.existing {
            Some(event) => Ok(event.id.clone()),
            None => args["created"]["new"]["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::Jmap { kind: "serverFail".into(), description: "no id for new event".into() }),
        }
    }
}

fn not_invited() -> Error {
    Error::Jmap { kind: "forbidden".into(), description: "the invitation is not addressed to this account".into() }
}
