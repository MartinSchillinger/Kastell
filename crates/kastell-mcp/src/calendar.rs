//! Calendar tools beyond listing, adding and deleting: changing events and
//! answering meeting invitations.

use kastell_core::model::{Event, Method, Reply};

use super::*;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateEventArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of an event from list_events. For a recurring event the whole
    /// series changes.
    pub event_id: String,
    #[serde(default)]
    pub title: Option<String>,
    /// New local start as YYYY-MM-DDTHH:MM, or YYYY-MM-DD for all day. The
    /// event keeps its length unless end is given too.
    #[serde(default)]
    pub start: Option<String>,
    /// New local end as YYYY-MM-DDTHH:MM, or the last day YYYY-MM-DD.
    #[serde(default)]
    pub end: Option<String>,
    /// New place; an empty text removes it.
    #[serde(default)]
    pub location: Option<String>,
    /// New description; an empty text removes it.
    #[serde(default)]
    pub description: Option<String>,
    /// IANA time zone such as "Europe/Berlin" for the new times.
    #[serde(default)]
    pub time_zone: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MoveEventArgs {
    /// Account id or email address of the event, from list_accounts.
    pub account: String,
    /// The id of an event from list_events. A recurring event moves as a
    /// whole series.
    pub event_id: String,
    /// Account id or email address to move it to; defaults to `account`.
    #[serde(default)]
    pub to_account: Option<String>,
    /// A calendar id of that account, from list_calendars.
    pub calendar: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EventMoved {
    /// The event's id in its new account (it changes with the account).
    pub event_id: String,
    pub account: String,
    pub calendar: String,
    pub title: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MessageArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of a message, from list_messages, search or read_thread.
    pub message_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnswerArgs {
    /// Account id or email address, from list_accounts.
    pub account: String,
    /// The id of the message with the invitation.
    pub message_id: String,
    /// "accepted", "tentative" or "declined".
    pub answer: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EventChanged {
    pub event_id: String,
    pub title: String,
    pub start: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InvitationInfo {
    /// "request" (an invitation or a change to one), "cancel" or "other".
    pub method: String,
    pub title: String,
    /// RFC 3339 with offset; for all-day events the date.
    pub start: String,
    /// RFC 3339 with offset; for all-day events the day after the last one.
    pub end: String,
    pub all_day: bool,
    pub location: String,
    pub description: String,
    /// "Name <address>" of who invites.
    pub organizer: String,
    /// The user's answer so far: "accepted", "tentative" or "declined".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// Whether answer_invitation applies: the user is invited and it is not cancelled.
    pub can_answer: bool,
    /// Whether the event is already in one of the user's calendars.
    pub in_calendar: bool,
}

#[tool_router(router = calendar_router, vis = "pub(crate)")]
impl KastellMcp {
    #[tool(description = "Ask to change an event: title, times, place or description. For a recurring event \
        the whole series changes. Needs draft access. The user must confirm in the Kastell window; this waits \
        up to five minutes.")]
    async fn update_event(&self, Parameters(args): Parameters<UpdateEventArgs>) -> Result<Json<EventChanged>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let calendars = self.calendars(&account).await?;
        let event = self.event(&account, &args.event_id)?;
        let key = owned_key(&event.owner, &event.calendar_id());
        if calendars.iter().find(|c| owned_key(&c.owner, &c.id) == key).is_some_and(|c| !c.may_write()) {
            return Err("The event is in a calendar shared for viewing only.".into());
        }
        let zone = TimeZone::system();
        let mut draft = EventDraft::from_event(&event, &zone);
        if let Some(title) = &args.title {
            let title = title.trim();
            if title.is_empty() {
                return Err("The event needs a title.".into());
            }
            title.clone_into(&mut draft.title);
        }
        if let Some(location) = &args.location {
            location.trim().clone_into(&mut draft.location);
        }
        if let Some(description) = &args.description {
            description.trim().clone_into(&mut draft.description);
            draft.description_html = None;
        }
        let start = nonempty(&args.start).map(when).transpose()?;
        let end = nonempty(&args.end).map(when).transpose()?;
        if let Some((all_day, start)) = start {
            // Keep the length; an all-day event that gets a time lasts an hour.
            let length = if all_day == draft.all_day { draft.start.until(draft.end).ok() } else { None };
            let fallback = if all_day { 0.days() } else { 1.hour() };
            draft.end = start.checked_add(length.unwrap_or(fallback)).map_err(|e| e.to_string())?;
            draft.start = start;
            draft.all_day = all_day;
        }
        if let Some((all_day, end)) = end {
            if all_day != draft.all_day {
                return Err("Start and end must both be days, or both times.".into());
            }
            draft.end = end;
        }
        if draft.end < draft.start || (!draft.all_day && draft.end == draft.start) {
            return Err("The event ends before it starts.".into());
        }
        if draft.all_day {
            draft.time_zone = None;
        } else if let Some(name) = nonempty(&args.time_zone) {
            TimeZone::get(name).map_err(|_| format!("Unknown time zone {name}."))?;
            draft.time_zone = Some(name.to_owned());
        } else if draft.time_zone.is_none() && start.is_some() {
            // New times are meant in the computer's zone.
            draft.time_zone = TimeZone::system().iana_name().map(str::to_owned);
        }
        let shown = if draft.all_day {
            draft.start.date().to_string()
        } else {
            draft.start.strftime("%Y-%m-%d %H:%M").to_string()
        };
        let action =
            Action::UpdateEvent { event_id: args.event_id.clone(), title: draft.title.clone(), when: shown.clone() };
        self.confirmed(&account, action).await?;
        let saved = self.core.save_event_in(&account, &event.owner, Some(&event), &draft).await.map_err(error)?;
        Ok(Json(EventChanged { event_id: owned_key(&saved.owner, &saved.id), title: draft.title, start: shown }))
    }

    #[tool(description = "Ask to move an event to another calendar, also one of another account. Moving to \
        another account creates the event there and deletes it here; participants are not taken along, so \
        nobody is invited again. A recurring event moves as a whole series. Needs draft access to both \
        accounts. The user must confirm in the Kastell window; this waits up to five minutes.")]
    async fn move_event(&self, Parameters(args): Parameters<MoveEventArgs>) -> Result<Json<EventMoved>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let target = match nonempty(&args.to_account) {
            Some(key) => self.account(key, Access::Draft)?.0,
            None => account.clone(),
        };
        let event = self.event(&account, &args.event_id)?;
        let calendars = self.calendars(&account).await?;
        let key = owned_key(&event.owner, &event.calendar_id());
        if calendars.iter().find(|c| owned_key(&c.owner, &c.id) == key).is_some_and(|c| !c.may_write()) {
            return Err("The event is in a calendar shared for viewing only.".into());
        }
        let targets = if target.id == account.id { calendars } else { self.calendars(&target).await? };
        let wanted = args.calendar.trim();
        let calendar = targets
            .iter()
            .find(|c| owned_key(&c.owner, &c.id) == wanted)
            .ok_or_else(|| format!("There is no calendar {wanted} in {}. Use list_calendars.", target.email))?;
        if !calendar.may_write() {
            return Err(format!("The calendar {} is shared for viewing only.", calendar.name));
        }
        if target.id == account.id && owned_key(&calendar.owner, &calendar.id) == key {
            return Err(format!("The event is already in {}.", calendar.name));
        }
        let draft =
            EventDraft { calendar_id: calendar.id.clone(), ..EventDraft::from_event(&event, &TimeZone::system()) };
        let action = Action::MoveEvent {
            event_id: args.event_id.clone(),
            title: draft.title.clone(),
            calendar: calendar.name.clone(),
            to: target.email.to_string(),
        };
        self.confirmed(&account, action).await?;
        let moved = if target.id == account.id && calendar.owner == event.owner {
            self.core.save_event_in(&account, &event.owner, Some(&event), &draft).await
        } else {
            self.core.move_event(&account, &event, &target, &calendar.owner, &draft).await
        }
        .map_err(error)?;
        Ok(Json(EventMoved {
            event_id: owned_key(&moved.owner, &moved.id),
            account: target.email.to_string(),
            calendar: calendar.name.clone(),
            title: draft.title,
        }))
    }

    #[tool(description = "Read the meeting invitation a message carries: what, when, who invites and the \
        user's answer so far.")]
    async fn read_invitation(&self, Parameters(args): Parameters<MessageArgs>) -> Result<Json<InvitationInfo>, String> {
        let (account, _) = self.account(&args.account, Access::Read)?;
        let email = self.message(&account, &args.message_id).await?;
        let invitation = self
            .core
            .invitation(&account, &email)
            .await
            .map_err(error)?
            .ok_or("The message carries no invitation Kastell can read.")?;
        let zone = TimeZone::system();
        let (start, end) = span(&invitation.event, &zone);
        let organizer = invitation
            .organizer()
            .map(|(name, address)| if name.is_empty() { address } else { format!("{name} <{address}>") })
            .unwrap_or_default();
        Ok(Json(InvitationInfo {
            method: match invitation.method {
                Method::Request => "request",
                Method::Cancel => "cancel",
                Method::Other => "other",
            }
            .into(),
            title: invitation.event.title(),
            start,
            end,
            all_day: invitation.event.is_all_day(),
            location: invitation.event.location(),
            description: invitation.event.description_text(),
            organizer,
            answer: invitation.reply().map(|r| r.as_str().to_owned()),
            can_answer: invitation.is_open(),
            in_calendar: invitation.existing.is_some(),
        }))
    }

    #[tool(description = "Ask to answer a meeting invitation: accepted, tentative or declined. The server \
        tells the organizer and puts the event in the calendar. Needs draft access. The user must confirm in \
        the Kastell window; this waits up to five minutes.")]
    async fn answer_invitation(&self, Parameters(args): Parameters<AnswerArgs>) -> Result<Json<Done>, String> {
        let (account, _) = self.account(&args.account, Access::Draft)?;
        let reply = match args.answer.trim().to_ascii_lowercase().as_str() {
            "accepted" | "accept" | "yes" => Reply::Accepted,
            "tentative" | "maybe" => Reply::Tentative,
            "declined" | "decline" | "no" => Reply::Declined,
            other => return Err(format!("{other} is not an answer; say accepted, tentative or declined.")),
        };
        let email = self.message(&account, &args.message_id).await?;
        let invitation = self
            .core
            .invitation(&account, &email)
            .await
            .map_err(error)?
            .ok_or("The message carries no invitation Kastell can read.")?;
        if !invitation.is_open() {
            return Err("This invitation cannot be answered (it was cancelled or does not invite the user).".into());
        }
        let title = invitation.event.title();
        let action = Action::AnswerInvitation {
            message_id: args.message_id.clone(),
            title: title.clone(),
            answer: reply.as_str().to_owned(),
        };
        self.confirmed(&account, action).await?;
        self.core.answer_invitation(&account, &invitation, reply).await.map_err(error)?;
        Ok(Json(Done { result: format!("Answered \"{title}\": {}.", reply.as_str()) }))
    }
}

impl KastellMcp {
    /// An event of the account by its key from list_events.
    pub(crate) fn event(&self, account: &Account, key: &str) -> Result<Event, String> {
        let (owner, id) = split_key(key.trim());
        self.core
            .cached_events(account.id)
            .map_err(error)?
            .into_iter()
            .find(|e| e.owner == owner && e.id == id)
            .ok_or_else(|| format!("There is no event {key}. Use list_events."))
    }
}

/// Start and end of an event's first occurrence, as list_events gives them.
fn span(event: &Event, zone: &TimeZone) -> (String, String) {
    let all_day = event.is_all_day();
    let Some(start) = event.local_start() else { return Default::default() };
    let tz = if all_day { zone.clone() } else { event.time_zone(zone) };
    let Ok(start) = start.to_zoned_datetime(tz) else { return Default::default() };
    let end = start.checked_add(event.duration()).unwrap_or_else(|_| start.clone());
    (moment(start.timestamp(), all_day, zone), moment(end.timestamp(), all_day, zone))
}
