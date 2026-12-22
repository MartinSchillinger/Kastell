//! Meeting invitations (iTIP over email, RFC 6047).
//!
//! The server reads the iCalendar attachment (`CalendarEvent/parse`) and
//! sends the answer to the organizer itself (`sendSchedulingMessages`), so
//! Kastell never writes iCalendar.

use serde_json::{Map, Value, json};

use super::{BodyPart, Email, Event};

/// What the organizer asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// An invitation, or a change to one.
    Request,
    /// The meeting was cancelled.
    Cancel,
    /// Anything else (a reply to the user's own meeting, say): only shown.
    Other,
}

/// The user's answer to an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Accepted,
    Tentative,
    Declined,
}

impl Reply {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Tentative => "tentative",
            Self::Declined => "declined",
        }
    }

    pub fn parse(status: &str) -> Option<Self> {
        match status {
            "accepted" => Some(Self::Accepted),
            "tentative" => Some(Self::Tentative),
            "declined" => Some(Self::Declined),
            _ => None,
        }
    }
}

/// An invitation read from an email.
#[derive(Debug, Clone, PartialEq)]
pub struct Invitation {
    pub method: Method,
    /// The event as the invitation describes it (without id or calendar).
    pub event: Event,
    /// The same event in the user's calendar, if it is there.
    pub existing: Option<Event>,
    /// The user's calendar addresses (`mailto:` URIs).
    pub addresses: Vec<String>,
}

/// The part of an email that carries an invitation, if any.
pub fn invitation_part(email: &Email) -> Option<&BodyPart> {
    let is_calendar = |part: &&BodyPart| {
        let media_type = part.media_type.to_ascii_lowercase();
        media_type == "text/calendar" || media_type == "application/ics"
    };
    // Prefer the text/calendar part: it carries the method.
    let parts = || email.attachments.iter().filter(is_calendar).filter(|p| p.blob_id.is_some());
    parts().find(|p| p.media_type.eq_ignore_ascii_case("text/calendar")).or_else(|| parts().next())
}

impl Invitation {
    pub fn uid(&self) -> &str {
        self.event.data.get("uid").and_then(Value::as_str).unwrap_or_default()
    }

    /// Name and email address of the organizer.
    pub fn organizer(&self) -> Option<(String, String)> {
        let address = self.event.data.get("organizerCalendarAddress").and_then(Value::as_str)?;
        let participants = self.event.data.get("participants").and_then(Value::as_object);
        let name = participants
            .into_iter()
            .flatten()
            .find(|(_, p)| p.get("calendarAddress").and_then(Value::as_str).is_some_and(|a| same_address(a, address)))
            .and_then(|(_, p)| p.get("name").and_then(Value::as_str))
            .unwrap_or_default();
        Some((name.to_owned(), mail_address(address).to_owned()))
    }

    /// The user's participant key in `event`.
    pub(crate) fn my_key(&self, event: &Event) -> Option<String> {
        let participants = event.data.get("participants")?.as_object()?;
        participants
            .iter()
            .find(|(_, p)| {
                p.get("calendarAddress")
                    .and_then(Value::as_str)
                    .is_some_and(|a| self.addresses.iter().any(|mine| same_address(a, mine)))
            })
            .map(|(key, _)| key.clone())
    }

    /// Whether the user is one of the invited participants.
    pub fn invites_me(&self) -> bool {
        self.my_key(&self.event).is_some()
    }

    /// The user's answer so far, from the calendar if the event is there.
    pub fn reply(&self) -> Option<Reply> {
        let event = self.existing.as_ref().unwrap_or(&self.event);
        let key = self.my_key(event)?;
        let status = event.data["participants"][&key].get("participationStatus")?.as_str()?;
        Reply::parse(status)
    }

    /// Whether the meeting is still to be answered: a request for the user
    /// that the calendar does not show as cancelled.
    pub fn is_open(&self) -> bool {
        self.method == Method::Request && self.invites_me()
    }

    /// The new event for the calendar, with the user's answer.
    pub(crate) fn new_event(&self, calendar_id: &str, reply: Reply) -> Value {
        let mut event: Map<String, Value> =
            self.event.data.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())).collect();
        event.remove("method");
        event.remove("id");
        event.insert("calendarIds".into(), json!({ calendar_id: true }));
        if let Some(key) = self.my_key(&self.event) {
            event["participants"][&key]["participationStatus"] = json!(reply.as_str());
        }
        Value::Object(event)
    }
}

/// `mailto:` addresses compared without scheme and case.
fn same_address(a: &str, b: &str) -> bool {
    mail_address(a).eq_ignore_ascii_case(mail_address(b))
}

fn mail_address(uri: &str) -> &str {
    uri.strip_prefix("mailto:").or_else(|| uri.strip_prefix("MAILTO:")).unwrap_or(uri)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invitation(method: Method, existing: Option<Value>) -> Invitation {
        let event = json!({
            "uid": "u1@example.org",
            "title": "Planung",
            "method": "request",
            "start": "2026-12-21T10:00:00",
            "organizerCalendarAddress": "mailto:bea@example.org",
            "participants": {
                "o": {"calendarAddress": "mailto:bea@example.org", "name": "Bea", "roles": {"owner": true}},
                "m": {"calendarAddress": "mailto:Martin@Example.org", "participationStatus": "needs-action"}
            },
            "id": null,
        });
        Invitation {
            method,
            event: Event {
                id: String::new(),
                calendar_ids: Default::default(),
                owner: String::new(),
                etag: None,
                data: event.as_object().unwrap().clone(),
            },
            existing: existing.map(|e| serde_json::from_value(e).unwrap()),
            addresses: vec!["mailto:martin@example.org".into()],
        }
    }

    fn part(media_type: &str, blob: &str) -> BodyPart {
        BodyPart {
            part_id: None,
            blob_id: Some(blob.into()),
            size: 1,
            name: None,
            media_type: media_type.into(),
            charset: None,
            disposition: None,
            cid: None,
        }
    }

    #[test]
    fn finds_the_calendar_part() {
        let mut email: Email = serde_json::from_value(json!({"id": "e1"})).unwrap();
        email.attachments = vec![part("image/png", "a"), part("application/ics", "b"), part("text/calendar", "c")];
        assert_eq!(invitation_part(&email).unwrap().blob_id.as_deref(), Some("c"));
        email.attachments.pop();
        assert_eq!(invitation_part(&email).unwrap().blob_id.as_deref(), Some("b"));
        email.attachments.pop();
        assert!(invitation_part(&email).is_none());
    }

    #[test]
    fn reads_organizer_and_status() {
        let invitation = invitation(Method::Request, None);
        assert_eq!(invitation.uid(), "u1@example.org");
        assert_eq!(invitation.organizer(), Some(("Bea".into(), "bea@example.org".into())));
        assert!(invitation.invites_me());
        assert!(invitation.is_open());
        assert_eq!(invitation.reply(), None);
        assert!(!self::invitation(Method::Cancel, None).is_open());
    }

    #[test]
    fn the_calendar_has_the_last_word_on_the_status() {
        let existing = json!({
            "id": "e1",
            "calendarIds": {"c": true},
            "uid": "u1@example.org",
            "participants": {"x": {"calendarAddress": "mailto:martin@example.org", "participationStatus": "tentative"}}
        });
        assert_eq!(invitation(Method::Request, Some(existing)).reply(), Some(Reply::Tentative));
    }

    #[test]
    fn new_events_carry_the_answer() {
        let event = invitation(Method::Request, None).new_event("cal", Reply::Accepted);
        assert_eq!(event["calendarIds"], json!({"cal": true}));
        assert_eq!(event["participants"]["m"]["participationStatus"], "accepted");
        assert!(event.get("method").is_none());
        assert!(event.get("id").is_none());
    }

    #[test]
    fn replies_round_trip() {
        for reply in [Reply::Accepted, Reply::Tentative, Reply::Declined] {
            assert_eq!(Reply::parse(reply.as_str()), Some(reply));
        }
        assert_eq!(Reply::parse("needs-action"), None);
    }
}
